//! Scriptable in-memory backend for tests.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::{DdcBackend, DdcChannel, DisplayId, DisplayInfo, Error, Request, VcpValue};

#[derive(Debug, Clone)]
pub struct Call {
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
    /// Errors handed out to the next commands, one each, before they succeed again.
    pub failures: Mutex<VecDeque<Error>>,
    pub values: Mutex<HashMap<u8, u16>>,
    pub capabilities: Mutex<String>,
    /// Every command that reached the display, failed ones included.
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
        self.displays.lock().unwrap().push(DisplayInfo {
            id: DisplayId(id.into()),
            name: id.into(),
            manufacturer: "TST".into(),
            product_code: 1,
            serial_number: 1,
        });
    }

    pub fn set_delay(&self, delay: Duration) {
        *self.delay.lock().unwrap() = delay;
    }

    pub fn fail_next(&self, errors: impl IntoIterator<Item = Error>) {
        self.failures.lock().unwrap().extend(errors);
    }

    pub fn requests(&self) -> Vec<Request> {
        self.calls.lock().unwrap().iter().map(|c| c.request).collect()
    }
}

impl DdcBackend for Mock {
    fn enumerate(&self) -> Result<Vec<DisplayInfo>, Error> {
        Ok(self.displays.lock().unwrap().clone())
    }

    fn open(&self, id: &DisplayId) -> Result<Box<dyn DdcChannel>, Error> {
        if !self.displays.lock().unwrap().iter().any(|d| &d.id == id) {
            return Err(Error::DisplayNotFound(id.clone()));
        }
        self.opens.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(MockChannel {
            mock: self.state.clone(),
        }))
    }
}

struct MockChannel {
    mock: Arc<MockState>,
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
        let current = self.mock.values.lock().unwrap().get(&code).copied().unwrap_or(0);
        Ok(VcpValue {
            current,
            maximum: 0xFFFF,
        })
    }

    fn set_vcp(&mut self, code: u8, value: u16) -> Result<(), Error> {
        self.command(Request::SetVcp { code, value })?;
        self.mock.values.lock().unwrap().insert(code, value);
        Ok(())
    }

    fn capabilities(&mut self) -> Result<String, Error> {
        self.command(Request::Capabilities)?;
        Ok(self.mock.capabilities.lock().unwrap().clone())
    }
}
