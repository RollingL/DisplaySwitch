use std::fmt;

use crate::Error;

/// Stable identity of a display as seen on one cable, derived from its EDID
/// (`MFG-PRODUCT-SERIAL`, e.g. `DEL-427A-0012ABCD`). It survives reboots and
/// is built the same way on every platform, but a display can present a
/// different product code on each of its inputs, so two computers sharing a
/// display may know it by different ids.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DisplayId(pub String);

impl fmt::Display for DisplayId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayInfo {
    pub id: DisplayId,
    /// Product name from the EDID, or a placeholder when the EDID has none.
    pub name: String,
    /// Three-letter PNP manufacturer id, e.g. `DEL`.
    pub manufacturer: String,
    pub product_code: u16,
    pub serial_number: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VcpValue {
    pub current: u16,
    pub maximum: u16,
}

/// A platform's way of reaching displays over DDC/CI.
///
/// The interface is at the VCP level (not raw I2C) so that it maps onto both
/// IOAVService on macOS and the Monitor Configuration API on Windows.
///
/// `enumerate` may be called from any thread while channels are open, so an
/// implementation whose enumeration touches the DDC bus must serialize that
/// against its own channels.
pub trait DdcBackend: Send + Sync + 'static {
    fn enumerate(&self) -> Result<Vec<DisplayInfo>, Error>;

    /// Opens the DDC channel of one display. The channel is used from the
    /// thread that opened it and is never shared.
    fn open(&self, id: &DisplayId) -> Result<Box<dyn DdcChannel>, Error>;

    /// Free-form lines describing what the platform reports about its
    /// displays, for a diagnostic tool to print. Touches nothing.
    fn diagnostics(&self) -> Vec<String> {
        Vec::new()
    }
}

/// One display's DDC channel. Every method blocks until the display answers
/// or the transport gives up; callers go through [`crate::Worker`] so that
/// nothing else waits on it.
pub trait DdcChannel {
    fn get_vcp(&mut self, code: u8) -> Result<VcpValue, Error>;
    fn set_vcp(&mut self, code: u8, value: u16) -> Result<(), Error>;
    /// The display's MCCS capabilities string.
    fn capabilities(&mut self) -> Result<String, Error>;
}
