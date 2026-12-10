//! Windows backend: the Monitor Configuration API (dxva2) on physical
//! monitor handles.
//!
//! Windows does the DDC/CI framing and timing itself, so this only maps the
//! calls. Display ids are built from the EDID that Windows keeps in the
//! registry for each monitor, by the same rule as on macOS. When the EDID
//! cannot be found the id falls back to the adapter name and index, which is
//! only stable while the cabling stays the same.
//!
//! The id is that of the display as seen on this cable, not of the physical
//! display: many displays present a different EDID product code on each
//! input (a Dell U3223QE is 427B on DisplayPort and 427A on HDMI). Two
//! computers sharing a display therefore know it by different ids. That is
//! harmless, since each computer keeps its own config, but ids must not be
//! compared across machines.
//!
//! Observed with a Dell U3223QE on DisplayPort: Windows
//! keeps the monitor handle and DDC keeps working while the display shows
//! another computer's input, so it can be switched back from here. Displays
//! and drivers that drop the monitor instead cannot be reached until the
//! display comes back.

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use windows_sys::core::BOOL;
use windows_sys::Win32::Devices::Display::{
    CapabilitiesRequestAndCapabilitiesReply, DestroyPhysicalMonitor, GetCapabilitiesStringLength,
    GetNumberOfPhysicalMonitorsFromHMONITOR, GetPhysicalMonitorsFromHMONITOR, GetVCPFeatureAndVCPFeatureReply,
    SetVCPFeature, PHYSICAL_MONITOR,
};
use windows_sys::Win32::Foundation::{GetLastError, HANDLE, LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, DISPLAY_DEVICEW, HDC, HMONITOR, MONITORINFO,
    MONITORINFOEXW,
};
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_BINARY};

use crate::{edid, DdcBackend, DdcChannel, DisplayId, DisplayInfo, Error, VcpValue};

const DISPLAY_DEVICE_ACTIVE: u32 = 0x1;
const EDD_GET_DEVICE_INTERFACE_NAME: u32 = 0x1;
/// The display answered that it does not implement the VCP code.
const ERROR_GRAPHICS_DDCCI_VCP_NOT_SUPPORTED: u32 = 0xC026_2584;

#[derive(Default)]
pub struct WindowsBackend;

impl WindowsBackend {
    pub fn new() -> Self {
        WindowsBackend
    }
}

/// An open physical monitor handle, closed on drop.
struct Physical(HANDLE);

impl Drop for Physical {
    fn drop(&mut self) {
        unsafe { DestroyPhysicalMonitor(self.0) };
    }
}

struct Found {
    info: DisplayInfo,
    monitor: Physical,
}

fn last_error(op: &'static str) -> Error {
    Error::Io {
        op,
        code: unsafe { GetLastError() } as i64,
    }
}

fn wide_to_string(wide: &[u16]) -> String {
    let len = wide.iter().position(|c| *c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..len])
}

fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn collect_monitor(monitor: HMONITOR, _dc: HDC, _rect: *mut RECT, list: LPARAM) -> BOOL {
    (*(list as *mut Vec<HMONITOR>)).push(monitor);
    1
}

/// `\\.\DISPLAY1`-style name of the adapter output a monitor handle is on.
fn adapter_name(monitor: HMONITOR) -> Option<[u16; 32]> {
    let mut info: MONITORINFOEXW = unsafe { std::mem::zeroed() };
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    let ok = unsafe { GetMonitorInfoW(monitor, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO) };
    (ok != 0).then_some(info.szDevice)
}

/// Device interface paths of the active monitors on an adapter output, in
/// the order Windows lists them.
fn monitor_interfaces(adapter: &[u16; 32]) -> Vec<String> {
    let mut interfaces = Vec::new();
    for index in 0.. {
        let mut device: DISPLAY_DEVICEW = unsafe { std::mem::zeroed() };
        device.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
        let ok = unsafe { EnumDisplayDevicesW(adapter.as_ptr(), index, &mut device, EDD_GET_DEVICE_INTERFACE_NAME) };
        if ok == 0 {
            break;
        }
        if device.StateFlags & DISPLAY_DEVICE_ACTIVE != 0 {
            interfaces.push(wide_to_string(&device.DeviceID));
        }
    }
    interfaces
}

/// Registry key (under HKLM) holding a monitor's device parameters, from its
/// interface path: `\\?\DISPLAY#DELA0EC#5&abc&0&UID4352#{guid}` becomes
/// `SYSTEM\CurrentControlSet\Enum\DISPLAY\DELA0EC\5&abc&0&UID4352\Device Parameters`.
fn device_parameters_key(interface: &str) -> Option<String> {
    let path = interface.strip_prefix(r"\\?\")?;
    let instance = path.split_once("#{").map_or(path, |(instance, _)| instance);
    if instance.is_empty() {
        return None;
    }
    Some(format!(
        r"SYSTEM\CurrentControlSet\Enum\{}\Device Parameters",
        instance.replace('#', r"\")
    ))
}

fn read_edid(interface: &str) -> Option<Vec<u8>> {
    let key = to_wide(&device_parameters_key(interface)?);
    let value = to_wide("EDID");
    let mut buffer = vec![0u8; 4096];
    let mut size = buffer.len() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_BINARY,
            null_mut(),
            buffer.as_mut_ptr() as *mut c_void,
            &mut size,
        )
    };
    (status == 0).then(|| {
        buffer.truncate(size as usize);
        buffer
    })
}

/// Opens every physical monitor. `notes`, when given, receives a line for
/// each thing found or failed, for the diagnostic tool.
fn scan(mut notes: Option<&mut Vec<String>>) -> Result<Vec<Found>, Error> {
    let mut note = |line: String| {
        if let Some(notes) = notes.as_deref_mut() {
            notes.push(line);
        }
    };
    let mut monitors: Vec<HMONITOR> = Vec::new();
    let list = &mut monitors as *mut Vec<HMONITOR> as LPARAM;
    if unsafe { EnumDisplayMonitors(null_mut(), null(), Some(collect_monitor), list) } == 0 {
        return Err(last_error("EnumDisplayMonitors"));
    }
    note(format!("EnumDisplayMonitors: {} monitor handle(s)", monitors.len()));

    let mut found = Vec::new();
    for monitor in monitors {
        let adapter = adapter_name(monitor);
        let adapter_text = adapter.map_or_else(|| "?".to_string(), |name| wide_to_string(&name));
        let interfaces = adapter.map(|name| monitor_interfaces(&name)).unwrap_or_default();
        note(format!("{adapter_text}: active monitor devices: {interfaces:?}"));

        let mut count = 0u32;
        if unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(monitor, &mut count) } == 0 || count == 0 {
            note(format!(
                "{adapter_text}: no physical monitors ({})",
                last_error("GetNumberOfPhysicalMonitorsFromHMONITOR")
            ));
            continue;
        }
        let mut physical: Vec<PHYSICAL_MONITOR> = vec![unsafe { std::mem::zeroed() }; count as usize];
        if unsafe { GetPhysicalMonitorsFromHMONITOR(monitor, count, physical.as_mut_ptr()) } == 0 {
            note(format!(
                "{adapter_text}: {}",
                last_error("GetPhysicalMonitorsFromHMONITOR")
            ));
            continue;
        }
        for (index, entry) in physical.iter().enumerate() {
            // PHYSICAL_MONITOR is packed: copy the fields out before use.
            let handle = entry.hPhysicalMonitor;
            let description = entry.szPhysicalMonitorDescription;
            let description = wide_to_string(&description);
            let monitor = Physical(handle);

            let interface = interfaces.get(index);
            let edid = interface.and_then(|interface| read_edid(interface));
            let parsed = edid.as_deref().and_then(edid::parse);
            note(format!(
                "{adapter_text} #{index}: \"{description}\", EDID {}",
                match (&edid, &parsed) {
                    (_, Some(info)) => format!("ok -> {}", info.id),
                    (Some(bytes), None) => format!("found ({} bytes) but not valid", bytes.len()),
                    (None, None) => "not found in the registry".to_string(),
                }
            ));
            let mut info = parsed.unwrap_or_else(|| DisplayInfo {
                id: DisplayId(format!("WIN-{}-{index}", adapter_text.trim_start_matches(r"\\.\"))),
                name: if description.is_empty() {
                    adapter_text.clone()
                } else {
                    description
                },
                manufacturer: String::new(),
                product_code: 0,
                serial_number: 0,
                location: None,
                alias: None,
                ambiguous: false,
            });
            // The interface path names the connector, e.g.
            // `...#5&3aff4e16&1&UID4357#{...}`, and survives reboots.
            info.location = interface.cloned();
            found.push(Found { info, monitor });
        }
    }

    let mut infos: Vec<DisplayInfo> = found.iter().map(|f| f.info.clone()).collect();
    edid::finalize(&mut infos);
    for (entry, unique) in found.iter_mut().zip(infos) {
        entry.info = unique;
    }
    Ok(found)
}

impl DdcBackend for WindowsBackend {
    fn enumerate(&self) -> Result<Vec<DisplayInfo>, Error> {
        Ok(scan(None)?.into_iter().map(|found| found.info).collect())
    }

    fn open(&self, id: &DisplayId) -> Result<Box<dyn DdcChannel>, Error> {
        let found = scan(None)?
            .into_iter()
            .map(|found| (found.info, found.monitor))
            .collect();
        Ok(Box::new(WinChannel(crate::backend::pick(found, id)?)))
    }

    fn diagnostics(&self) -> Vec<String> {
        let mut notes = Vec::new();
        if let Err(error) = scan(Some(&mut notes)) {
            notes.push(format!("scan failed: {error}"));
        }
        notes
    }
}

struct WinChannel(Physical);

fn vcp_error(op: &'static str, code: u8) -> Error {
    match unsafe { GetLastError() } {
        ERROR_GRAPHICS_DDCCI_VCP_NOT_SUPPORTED => Error::UnsupportedVcp(code),
        other => Error::Io { op, code: other as i64 },
    }
}

impl DdcChannel for WinChannel {
    fn get_vcp(&mut self, code: u8) -> Result<VcpValue, Error> {
        let (mut current, mut maximum) = (0u32, 0u32);
        let ok = unsafe { GetVCPFeatureAndVCPFeatureReply(self.0 .0, code, null_mut(), &mut current, &mut maximum) };
        if ok == 0 {
            return Err(vcp_error("GetVCPFeatureAndVCPFeatureReply", code));
        }
        Ok(VcpValue {
            current: current as u16,
            maximum: maximum as u16,
        })
    }

    fn set_vcp(&mut self, code: u8, value: u16) -> Result<(), Error> {
        if unsafe { SetVCPFeature(self.0 .0, code, value as u32) } == 0 {
            return Err(vcp_error("SetVCPFeature", code));
        }
        Ok(())
    }

    fn capabilities(&mut self) -> Result<String, Error> {
        let mut length = 0u32;
        if unsafe { GetCapabilitiesStringLength(self.0 .0, &mut length) } == 0 {
            return Err(last_error("GetCapabilitiesStringLength"));
        }
        let mut buffer = vec![0u8; length as usize];
        if unsafe { CapabilitiesRequestAndCapabilitiesReply(self.0 .0, buffer.as_mut_ptr(), length) } == 0 {
            return Err(last_error("CapabilitiesRequestAndCapabilitiesReply"));
        }
        let end = buffer.iter().position(|b| *b == 0).unwrap_or(buffer.len());
        Ok(buffer[..end].iter().map(|b| *b as char).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_interface_paths_to_registry_keys() {
        assert_eq!(
            device_parameters_key(r"\\?\DISPLAY#DELA0EC#5&1a2b3c&0&UID4352#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}")
                .as_deref(),
            Some(r"SYSTEM\CurrentControlSet\Enum\DISPLAY\DELA0EC\5&1a2b3c&0&UID4352\Device Parameters")
        );
        assert_eq!(device_parameters_key(r"MONITOR\DELA0EC\{4d36e96e}\0001"), None);
        assert_eq!(device_parameters_key(r"\\?\"), None);
    }

    #[test]
    fn converts_wide_strings() {
        assert_eq!(wide_to_string(&to_wide(r"\\.\DISPLAY1")), r"\\.\DISPLAY1");
        assert_eq!(wide_to_string(&[0x44, 0x45, 0x4C, 0, 0x58]), "DEL");
    }

    /// Runs against whatever the machine has (often nothing with DDC): it
    /// must not crash or leak, whatever it finds.
    #[test]
    fn scanning_this_machine_does_not_fail_badly() {
        let backend = WindowsBackend::new();
        let notes = backend.diagnostics();
        assert!(!notes.is_empty());
        if let Ok(displays) = backend.enumerate() {
            for display in displays {
                if let Ok(mut channel) = backend.open(&display.id) {
                    let _ = channel.get_vcp(0x60);
                }
            }
        }
    }
}
