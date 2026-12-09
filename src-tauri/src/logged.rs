//! A backend wrapper that logs every DDC call with its duration and result.
//! Only installed when the diagnostic log is on.

use std::sync::Arc;
use std::time::Instant;

use ddc_core::{DdcBackend, DdcChannel, DisplayId, DisplayInfo, Error, VcpValue};

use crate::debug;

pub struct Logged(pub Arc<dyn DdcBackend>);

impl DdcBackend for Logged {
    fn enumerate(&self) -> Result<Vec<DisplayInfo>, Error> {
        let started = Instant::now();
        let result = self.0.enumerate();
        match &result {
            Ok(list) => debug!(
                "ddc enumerate: {} display(s) {:?} in {:.1?}",
                list.len(),
                list.iter().map(|d| d.id.0.as_str()).collect::<Vec<_>>(),
                started.elapsed()
            ),
            Err(error) => debug!("ddc enumerate: FAILED {error} in {:.1?}", started.elapsed()),
        }
        result
    }

    fn open(&self, id: &DisplayId) -> Result<Box<dyn DdcChannel>, Error> {
        let started = Instant::now();
        let result = self.0.open(id);
        match &result {
            Ok(_) => debug!("ddc open {id}: ok in {:.1?}", started.elapsed()),
            Err(error) => debug!("ddc open {id}: FAILED {error} in {:.1?}", started.elapsed()),
        }
        Ok(Box::new(LoggedChannel(result?, id.clone())))
    }

    fn diagnostics(&self) -> Vec<String> {
        self.0.diagnostics()
    }
}

struct LoggedChannel(Box<dyn DdcChannel>, DisplayId);

impl DdcChannel for LoggedChannel {
    fn get_vcp(&mut self, code: u8) -> Result<VcpValue, Error> {
        let started = Instant::now();
        let result = self.0.get_vcp(code);
        match &result {
            Ok(value) => debug!(
                "ddc get {} vcp {code:#04x}: {:#06x} (max {:#06x}) in {:.1?}",
                self.1,
                value.current,
                value.maximum,
                started.elapsed()
            ),
            Err(error) => debug!(
                "ddc get {} vcp {code:#04x}: FAILED {error} in {:.1?}",
                self.1,
                started.elapsed()
            ),
        }
        result
    }

    fn set_vcp(&mut self, code: u8, value: u16) -> Result<(), Error> {
        let started = Instant::now();
        let result = self.0.set_vcp(code, value);
        match &result {
            Ok(()) => debug!(
                "ddc set {} vcp {code:#04x} = {value}: ok in {:.1?}",
                self.1,
                started.elapsed()
            ),
            Err(error) => debug!(
                "ddc set {} vcp {code:#04x} = {value}: FAILED {error} in {:.1?}",
                self.1,
                started.elapsed()
            ),
        }
        result
    }

    fn capabilities(&mut self) -> Result<String, Error> {
        let started = Instant::now();
        let result = self.0.capabilities();
        match &result {
            Ok(text) => debug!(
                "ddc capabilities {}: {} bytes in {:.1?}: {text}",
                self.1,
                text.len(),
                started.elapsed()
            ),
            Err(error) => debug!(
                "ddc capabilities {}: FAILED {error} in {:.1?}",
                self.1,
                started.elapsed()
            ),
        }
        result
    }
}
