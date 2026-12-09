//! DDC/CI monitor control, independent of any UI framework.
//!
//! [`DdcBackend`] is the per-platform transport. [`Worker`] gives each display
//! its own thread so that DDC traffic is serialized per display and never
//! blocks the caller. [`Manager`] ties the two together.

mod backend;
mod caps;
pub mod ddcci;
pub mod edid;
mod error;
mod input;
mod manager;
mod worker;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(test, feature = "mock"))]
pub mod mock;
#[cfg(windows)]
mod windows;

use std::sync::Arc;

pub use backend::{DdcBackend, DdcChannel, DisplayId, DisplayInfo, VcpValue};
pub use caps::Capabilities;
pub use error::Error;
pub use input::{
    default_fallback, input_value, resolve_inputs, standard_name, InputList, InputListOrigin, InputSource,
    VCP_INPUT_SOURCE,
};
pub use manager::Manager;
pub use worker::{Outcome, Reply, Request, Ticket, Worker, WorkerConfig};

/// The DDC backend for the operating system this was built for.
pub fn default_backend() -> Result<Arc<dyn DdcBackend>, Error> {
    #[cfg(target_os = "macos")]
    return Ok(Arc::new(macos::MacBackend::new()));
    #[cfg(windows)]
    return Ok(Arc::new(windows::WindowsBackend::new()));
    #[cfg(not(any(target_os = "macos", windows)))]
    Err(Error::UnsupportedPlatform)
}
