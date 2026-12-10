//! Scriptable in-memory backend for tests.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::{DdcBackend, DdcChannel, DisplayId, DisplayInfo, Error, Request, VcpValue};

#[derive(Debug, Clone)]
pub struct Call {
    pub display: DisplayId,
    pub request: Request,
    pub start: Instant,
    pub end: Instant,
}

#[derive(Default)]
pub struct Mock {
    state: Arc<MockState>,
}

impl std::ops::Deref for Mock {
    type Target = MockState;
    fn deref(&self) -> &MockState {
        &self.state
    }
}

#[derive(Default)]
pub struct MockState {
    pub displays: Mutex<Vec<DisplayInfo>>,
    /// How long every command takes.
    pub delay: Mutex<Duration>,
    /// How long opening a channel takes.
    pub open_delay: Mutex<Duration>,
    /// Errors handed out to the next commands, one each, before they succeed again.
    pub failures: Mutex<VecDeque<Error>>,
    /// What every display reads for a VCP code, unless it has its own value.
    pub values: Mutex<HashMap<u8, u16>>,
    /// Per-display values. A write lands here as well as in `values`.
    pub display_values: Mutex<HashMap<(DisplayId, u8), u16>>,
    pub capabilities: Mutex<String>,
    /// Every command that reached a display, failed ones included.
    pub calls: Mutex<Vec<Call>>,
    pub opens: AtomicUsize,
    active: AtomicUsize,
    pub max_active: AtomicUsize,
}

impl Mock {
    pub fn with_display(id: &str) -> Arc<Mock> {
        let mock = Mock::default();
        mock.add_display(id);
        Arc::new(mock)
    }

    pub fn add_display(&self, id: &str) {
        self.add_display_at(id, None);
    }

    /// Adds a display with the EDID identity `identity`, plugged in at
    /// `location`. Two displays may share an identity.
    pub fn add_display_at(&self, identity: &str, location: Option<&str>) {
        self.displays.lock().unwrap().push(DisplayInfo {
            id: DisplayId(identity.into()),
            name: identity.into(),
            manufacturer: "TST".into(),
            product_code: 1,
            serial_number: 1,
            location: location.map(str::to_string),
            alias: None,
            ambiguous: false,
        });
    }

    fn listed(&self) -> Vec<DisplayInfo> {
        let mut displays = self.displays.lock().unwrap().clone();
        crate::edid::finalize(&mut displays);
        displays
    }

    pub fn set_delay(&self, delay: Duration) {
        *self.delay.lock().unwrap() = delay;
    }

    pub fn fail_next(&self, errors: impl IntoIterator<Item = Error>) {
        self.failures.lock().unwrap().extend(errors);
    }

    /// Makes one display read `value` for a VCP code.
    pub fn set_value(&self, display: &str, code: u8, value: u16) {
        self.display_values
            .lock()
            .unwrap()
            .insert((DisplayId(display.into()), code), value);
    }

    pub fn requests(&self) -> Vec<Request> {
        self.calls.lock().unwrap().iter().map(|c| c.request).collect()
    }
}

impl DdcBackend for Mock {
    fn enumerate(&self) -> Result<Vec<DisplayInfo>, Error> {
        Ok(self.listed())
    }

    fn open(&self, id: &DisplayId) -> Result<Box<dyn DdcChannel>, Error> {
        // Commands are logged under the id the display was opened by.
        crate::backend::pick(self.listed().into_iter().map(|d| (d, ())).collect(), id)?;
        self.opens.fetch_add(1, Ordering::SeqCst);
        let open_delay = *self.open_delay.lock().unwrap();
        sleep(open_delay);
        Ok(Box::new(MockChannel {
            mock: self.state.clone(),
            id: id.clone(),
        }))
    }
}

struct MockChannel {
    mock: Arc<MockState>,
    id: DisplayId,
}

impl MockChannel {
    fn command(&mut self, request: Request) -> Result<(), Error> {
        let mock = &self.mock;
        let start = Instant::now();
        let active = mock.active.fetch_add(1, Ordering::SeqCst) + 1;
        mock.max_active.fetch_max(active, Ordering::SeqCst);
        let delay = *mock.delay.lock().unwrap();
        sleep(delay);
        let failure = mock.failures.lock().unwrap().pop_front();
        mock.active.fetch_sub(1, Ordering::SeqCst);
        mock.calls.lock().unwrap().push(Call {
            display: self.id.clone(),
            request,
            start,
            end: Instant::now(),
        });
        failure.map_or(Ok(()), Err)
    }
}

impl DdcChannel for MockChannel {
    fn get_vcp(&mut self, code: u8) -> Result<VcpValue, Error> {
        self.command(Request::GetVcp(code))?;
        let own = self
            .mock
            .display_values
            .lock()
            .unwrap()
            .get(&(self.id.clone(), code))
            .copied();
        let shared = self.mock.values.lock().unwrap().get(&code).copied();
        Ok(VcpValue {
            current: own.or(shared).unwrap_or(0),
            maximum: 0xFFFF,
        })
    }

    fn set_vcp(&mut self, code: u8, value: u16) -> Result<(), Error> {
        self.command(Request::SetVcp { code, value })?;
        self.mock.values.lock().unwrap().insert(code, value);
        self.mock
            .display_values
            .lock()
            .unwrap()
            .insert((self.id.clone(), code), value);
        Ok(())
    }

    fn capabilities(&mut self) -> Result<String, Error> {
        self.command(Request::Capabilities)?;
        Ok(self.mock.capabilities.lock().unwrap().clone())
    }
}
