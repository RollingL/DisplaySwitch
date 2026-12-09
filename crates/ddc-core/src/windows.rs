//! Windows backend placeholder.
//!
//! Planned mapping onto the Monitor Configuration API (dxva2):
//! `enumerate` -> EnumDisplayMonitors + GetPhysicalMonitorsFromHMONITOR, with the
//! EDID taken from the monitor's registry key so ids match the other platforms;
//! `get_vcp` -> GetVCPFeatureAndVCPFeatureReply; `set_vcp` -> SetVCPFeature;
//! `capabilities` -> GetCapabilitiesStringLength + CapabilitiesRequestAndCapabilitiesReply.

use crate::{DdcBackend, DdcChannel, DisplayId, DisplayInfo, Error};

#[derive(Default)]
pub struct WindowsBackend;

impl WindowsBackend {
    pub fn new() -> Self {
        WindowsBackend
    }
}

impl DdcBackend for WindowsBackend {
    fn enumerate(&self) -> Result<Vec<DisplayInfo>, Error> {
        Err(Error::NotImplemented("Windows display enumeration"))
    }

    fn open(&self, _id: &DisplayId) -> Result<Box<dyn DdcChannel>, Error> {
        Err(Error::NotImplemented("Windows DDC channel"))
    }
}
