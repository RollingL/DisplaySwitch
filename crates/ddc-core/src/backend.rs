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
    /// Where the display is plugged in, in the platform's own terms; stays
    /// the same across reboots as long as the cabling does. `None` when the
    /// platform cannot say.
    pub location: Option<String>,
    /// A second id this display also answers to: its EDID identity plus its
    /// location. It becomes the display's id when another display with the
    /// same EDID identity appears, so a config that uses it keeps meaning
    /// this very display.
    pub alias: Option<DisplayId>,
    /// Another display has the same EDID identity and the two cannot be
    /// told apart. Such a display must not be controlled: a command meant
    /// for one could reach the other.
    pub ambiguous: bool,
}

/// Picks the display that answers to `id` out of a scan, refusing one that
/// is ambiguous. For backends' `open`.
pub fn pick<T>(found: Vec<(DisplayInfo, T)>, id: &DisplayId) -> Result<T, Error> {
    match found.into_iter().find(|(info, _)| info.answers_to(id)) {
        Some((info, _)) if info.ambiguous => Err(Error::AmbiguousDisplay(info.id)),
        Some((_, channel)) => Ok(channel),
        None => Err(Error::DisplayNotFound(id.clone())),
    }
}

impl DisplayInfo {
    /// Whether `id` names this display, by its id or its alias.
    pub fn answers_to(&self, id: &DisplayId) -> bool {
        &self.id == id || self.alias.as_ref() == Some(id)
    }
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

    /// Opens the DDC channel of the display that answers to `id`. The channel
    /// is used from the thread that opened it and is never shared. An
    /// ambiguous display is refused with [`Error::AmbiguousDisplay`].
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
