//! A backend wrapper that reads for real but only logs writes. Enabled with
//! `DISPLAYSWITCH_DRY_RUN=1`, for exercising the app without switching a display.

use std::sync::Arc;

use ddc_core::{DdcBackend, DdcChannel, DisplayId, DisplayInfo, Error, VcpValue};

pub struct DryRun(pub Arc<dyn DdcBackend>);

impl DdcBackend for DryRun {
    fn enumerate(&self) -> Result<Vec<DisplayInfo>, Error> {
        self.0.enumerate()
    }

    fn open(&self, id: &DisplayId) -> Result<Box<dyn DdcChannel>, Error> {
        Ok(Box::new(DryChannel(self.0.open(id)?)))
    }
}

struct DryChannel(Box<dyn DdcChannel>);

impl DdcChannel for DryChannel {
    fn get_vcp(&mut self, code: u8) -> Result<VcpValue, Error> {
        self.0.get_vcp(code)
    }

    fn set_vcp(&mut self, code: u8, value: u16) -> Result<(), Error> {
        eprintln!("[displayswitch] dry run: not writing VCP {code:#04x} = {value}");
        Ok(())
    }

    fn capabilities(&mut self) -> Result<String, Error> {
        self.0.capabilities()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ddc_core::mock::Mock;
    use ddc_core::Request;

    #[test]
    fn reads_pass_through_and_writes_do_not() {
        let mock = Mock::with_display("A");
        mock.values.lock().unwrap().insert(0x60, 0x1111);
        let mut channel = DryRun(mock.clone()).open(&DisplayId("A".into())).unwrap();
        assert_eq!(channel.get_vcp(0x60).unwrap().current, 0x1111);
        assert_eq!(channel.set_vcp(0x60, 15), Ok(()));
        assert_eq!(mock.requests(), [Request::GetVcp(0x60)]);
        assert_eq!(mock.values.lock().unwrap()[&0x60], 0x1111);
    }
}
