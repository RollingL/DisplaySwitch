//! Apple Silicon backend: DDC/CI over the private `IOAVService` I2C calls.
//!
//! Displays are found by walking every external `DCPAVServiceProxy` in the
//! IORegistry and reading its EDID over I2C, rather than by asking
//! CoreGraphics. A display that is showing another computer's input is no
//! longer a CoreGraphics display but still answers here, which is exactly the
//! case an input switcher has to handle.
//!
//! Not handled: Intel Macs, and adapters whose DDC lives at another I2C
//! address (MCDP29xx bridges).

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::sleep;
use std::time::Duration;

use crate::ddcci::{self, CAPS_REPLY_LEN, VCP_REPLY_LEN};
use crate::edid::{self, EDID_BLOCK_LEN};
use crate::{DdcBackend, DdcChannel, DisplayId, DisplayInfo, Error, VcpValue};

type CFTypeRef = *const c_void;
type IoObject = u32;

const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(cf: CFTypeRef);
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFStringCreateWithCString(allocator: CFTypeRef, c_str: *const c_char, encoding: u32) -> CFTypeRef;
    fn CFStringGetCString(string: CFTypeRef, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
}

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOServiceMatching(name: *const c_char) -> CFTypeRef;
    // Consumes one reference to `matching`.
    fn IOServiceGetMatchingServices(main_port: u32, matching: CFTypeRef, existing: *mut IoObject) -> i32;
    fn IOIteratorNext(iterator: IoObject) -> IoObject;
    fn IOObjectRelease(object: IoObject) -> i32;
    fn IORegistryEntryGetRegistryEntryID(entry: IoObject, id: *mut u64) -> i32;
    // `path` must hold 512 bytes (io_string_t).
    fn IORegistryEntryGetPath(entry: IoObject, plane: *const c_char, path: *mut c_char) -> i32;
    fn IORegistryEntryCreateCFProperty(
        entry: IoObject,
        key: CFTypeRef,
        allocator: CFTypeRef,
        options: u32,
    ) -> CFTypeRef;
    // Private, but stable since the first Apple Silicon Macs.
    fn IOAVServiceCreateWithService(allocator: CFTypeRef, service: IoObject) -> CFTypeRef;
    fn IOAVServiceReadI2C(service: CFTypeRef, chip: u32, offset: u32, buffer: *mut c_void, len: u32) -> i32;
    fn IOAVServiceWriteI2C(service: CFTypeRef, chip: u32, address: u32, buffer: *mut c_void, len: u32) -> i32;
}

const DDC_CHIP: u32 = 0x37;
const DDC_HOST: u32 = 0x51;
const EDID_CHIP: u32 = 0x50;

/// DDC/CI asks for 40 ms between a request and reading its reply.
const REPLY_WAIT: Duration = Duration::from_millis(50);
/// Pause between the round trips of one multi-part exchange.
const COMMAND_GAP: Duration = Duration::from_millis(50);
/// A Set VCP is sent twice, 10 ms apart, as m1ddc does: some displays drop a
/// single write, and the command is idempotent.
const SET_REPEATS: usize = 2;
const SET_REPEAT_GAP: Duration = Duration::from_millis(10);
const FRAGMENT_ATTEMPTS: usize = 3;
const MAX_CAPABILITIES_LEN: usize = 8192;

/// Owned IOAVService reference.
struct AvService(CFTypeRef);

impl Drop for AvService {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

impl AvService {
    fn read(&self, chip: u32, offset: u32, buffer: &mut [u8], op: &'static str) -> Result<(), Error> {
        let code = unsafe { IOAVServiceReadI2C(self.0, chip, offset, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
        if code == 0 {
            Ok(())
        } else {
            Err(Error::Io {
                op,
                code: code as u32 as i64,
            })
        }
    }

    fn write(&self, data: &[u8], op: &'static str) -> Result<(), Error> {
        let mut data = data.to_vec();
        let code =
            unsafe { IOAVServiceWriteI2C(self.0, DDC_CHIP, DDC_HOST, data.as_mut_ptr().cast(), data.len() as u32) };
        if code == 0 {
            Ok(())
        } else {
            Err(Error::Io {
                op,
                code: code as u32 as i64,
            })
        }
    }
}

type BusLock = Arc<Mutex<()>>;

fn hold(lock: &BusLock) -> MutexGuard<'_, ()> {
    lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// One lock per I2C bus (per registry entry), shared by enumeration and by
/// that display's channel, so an EDID read never lands inside a DDC exchange.
#[derive(Default)]
pub struct MacBackend {
    buses: Mutex<HashMap<u64, BusLock>>,
}

impl MacBackend {
    pub fn new() -> Self {
        Self::default()
    }

    fn bus(&self, registry_id: u64) -> BusLock {
        let mut buses = self.buses.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        buses.entry(registry_id).or_default().clone()
    }

    /// Every external display that returns a valid EDID, with ids made unique.
    fn scan(&self) -> Result<Vec<(DisplayInfo, AvService, BusLock)>, Error> {
        let mut found = Vec::new();
        let mut iterator: IoObject = 0;
        let kr =
            unsafe { IOServiceGetMatchingServices(0, IOServiceMatching(c"DCPAVServiceProxy".as_ptr()), &mut iterator) };
        if kr != 0 {
            return Err(Error::Io {
                op: "IOServiceGetMatchingServices",
                code: kr as u32 as i64,
            });
        }
        loop {
            let proxy = unsafe { IOIteratorNext(iterator) };
            if proxy == 0 {
                break;
            }
            if let Some(entry) = self.probe(proxy) {
                found.push(entry);
            }
            unsafe { IOObjectRelease(proxy) };
        }
        unsafe { IOObjectRelease(iterator) };

        let mut infos: Vec<DisplayInfo> = found.iter().map(|(info, ..)| info.clone()).collect();
        edid::finalize(&mut infos);
        for ((info, ..), unique) in found.iter_mut().zip(infos) {
            *info = unique;
        }
        Ok(found)
    }

    fn probe(&self, proxy: IoObject) -> Option<(DisplayInfo, AvService, BusLock)> {
        if string_property(proxy, c"Location").as_deref() != Some("External") {
            return None;
        }
        let mut registry_id = 0u64;
        if unsafe { IORegistryEntryGetRegistryEntryID(proxy, &mut registry_id) } != 0 {
            return None;
        }
        let service = unsafe { IOAVServiceCreateWithService(std::ptr::null(), proxy) };
        if service.is_null() {
            return None;
        }
        let service = AvService(service);
        let bus = self.bus(registry_id);
        let mut block = [0u8; EDID_BLOCK_LEN];
        {
            let _guard = hold(&bus);
            service.read(EDID_CHIP, 0, &mut block, "read EDID").ok()?;
        }
        let mut info = edid::parse(&block)?;
        // The proxy's place in the registry names the port it serves, and
        // is the same after a reboot; its entry id is not.
        info.location = registry_path(proxy);
        Some((info, service, bus))
    }
}

impl DdcBackend for MacBackend {
    fn enumerate(&self) -> Result<Vec<DisplayInfo>, Error> {
        Ok(self.scan()?.into_iter().map(|(info, ..)| info).collect())
    }

    fn open(&self, id: &DisplayId) -> Result<Box<dyn DdcChannel>, Error> {
        let found = self
            .scan()?
            .into_iter()
            .map(|(info, service, bus)| (info, (service, bus)))
            .collect();
        let (service, bus) = crate::backend::pick(found, id)?;
        Ok(Box::new(MacChannel { service, bus }))
    }
}

struct MacChannel {
    service: AvService,
    bus: BusLock,
}

impl DdcChannel for MacChannel {
    fn get_vcp(&mut self, code: u8) -> Result<VcpValue, Error> {
        let _guard = hold(&self.bus);
        self.service.write(&ddcci::get_vcp_request(code), "write VCP request")?;
        sleep(REPLY_WAIT);
        let mut reply = [0u8; VCP_REPLY_LEN];
        self.service.read(DDC_CHIP, DDC_HOST, &mut reply, "read VCP reply")?;
        ddcci::parse_vcp_reply(&reply, code)
    }

    fn set_vcp(&mut self, code: u8, value: u16) -> Result<(), Error> {
        let _guard = hold(&self.bus);
        let request = ddcci::set_vcp_request(code, value);
        for i in 0..SET_REPEATS {
            if i > 0 {
                sleep(SET_REPEAT_GAP);
            }
            self.service.write(&request, "write VCP value")?;
        }
        Ok(())
    }

    fn capabilities(&mut self) -> Result<String, Error> {
        let _guard = hold(&self.bus);
        let mut text: Vec<u8> = Vec::new();
        loop {
            let offset = text.len() as u16;
            let mut attempt = 0;
            let fragment = loop {
                attempt += 1;
                if !text.is_empty() || attempt > 1 {
                    sleep(COMMAND_GAP);
                }
                match self.read_capabilities_fragment(offset) {
                    Err(error) if error.is_retryable() && attempt < FRAGMENT_ATTEMPTS => continue,
                    other => break other?,
                }
            };
            if fragment.is_empty() {
                break;
            }
            text.extend_from_slice(&fragment);
            if text.len() > MAX_CAPABILITIES_LEN {
                return Err(Error::InvalidReply("capabilities string does not end"));
            }
        }
        while text.last() == Some(&0) {
            text.pop();
        }
        Ok(text.iter().map(|b| *b as char).collect())
    }
}

impl MacChannel {
    fn read_capabilities_fragment(&self, offset: u16) -> Result<Vec<u8>, Error> {
        self.service
            .write(&ddcci::capabilities_request(offset), "write capabilities request")?;
        sleep(REPLY_WAIT);
        let mut reply = [0u8; CAPS_REPLY_LEN];
        self.service
            .read(DDC_CHIP, DDC_HOST, &mut reply, "read capabilities reply")?;
        ddcci::parse_capabilities_reply(&reply, offset).map(<[u8]>::to_vec)
    }
}

fn registry_path(entry: IoObject) -> Option<String> {
    let mut path = [0 as c_char; 512];
    let kr = unsafe { IORegistryEntryGetPath(entry, c"IOService".as_ptr(), path.as_mut_ptr()) };
    (kr == 0).then(|| unsafe { CStr::from_ptr(path.as_ptr()) }.to_string_lossy().into_owned())
}

fn string_property(entry: IoObject, key: &CStr) -> Option<String> {
    unsafe {
        let key = CFStringCreateWithCString(std::ptr::null(), key.as_ptr(), CF_STRING_ENCODING_UTF8);
        if key.is_null() {
            return None;
        }
        let value = IORegistryEntryCreateCFProperty(entry, key, std::ptr::null(), 0);
        CFRelease(key);
        if value.is_null() {
            return None;
        }
        let mut buffer = [0 as c_char; 64];
        let ok = CFGetTypeID(value) == CFStringGetTypeID()
            && CFStringGetCString(
                value,
                buffer.as_mut_ptr(),
                buffer.len() as isize,
                CF_STRING_ENCODING_UTF8,
            ) != 0;
        CFRelease(value);
        ok.then(|| CStr::from_ptr(buffer.as_ptr()).to_string_lossy().into_owned())
    }
}
