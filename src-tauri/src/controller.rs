//! The app's logic, independent of Tauri: one thread that reacts to events
//! (menu opened, menu item chosen, hotkey pressed, worker finished) and keeps
//! a model of the menu. It blocks on its channel, so it costs nothing idle.
//!
//! Nothing here polls a display. State is read when the menu is about to be
//! shown and when a hotkey needs the current input.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ddc_core::{
    default_fallback, input_value, resolve_inputs, DisplayId, DisplayInfo, Error, InputList, InputListOrigin,
    InputSource, Manager, Reply, Request, VcpValue, VCP_INPUT_SOURCE,
};

use crate::config::{self, Action, Config};
use crate::debug;
use crate::i18n::Lang;

/// Opening the menu fires both a hover and a click; one refresh serves both.
const REFRESH_THROTTLE: Duration = Duration::from_millis(500);

pub enum Event {
    /// Re-enumerate displays and re-read their current input.
    Refresh,
    /// The hotkey at this index of `Config::hotkeys` was pressed at `at`.
    Hotkey {
        binding: usize,
        at: Instant,
    },
    /// The hotkey bindings were edited; indexes in later `Hotkey` events
    /// refer to this list.
    SetHotkeys(Vec<config::Hotkey>),
    /// An input was chosen from the menu.
    Select {
        display: DisplayId,
        input: u8,
    },
    /// A worker began executing the request a hotkey pressed at `at` led to.
    Started {
        at: Instant,
    },
    Read {
        display: DisplayId,
        result: Result<VcpValue, Error>,
        /// Set when the read is the first half of a hotkey toggle.
        toggle: Option<(Vec<u8>, Instant)>,
    },
    Capabilities {
        display: DisplayId,
        result: Result<Arc<str>, Error>,
    },
    Switched {
        display: DisplayId,
        input: u8,
        result: Result<(), Error>,
    },
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MenuModel {
    pub displays: Vec<DisplayMenu>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayMenu {
    pub id: DisplayId,
    pub name: String,
    /// The input list is still being read from the display.
    pub loading: bool,
    pub inputs: Vec<InputItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputItem {
    pub value: u8,
    pub name: String,
    pub current: bool,
}

/// Where the model is shown. Called from the controller thread.
pub trait Ui: Send {
    fn render(&self, model: &MenuModel);
}

struct DisplayState {
    info: DisplayInfo,
    inputs: Option<InputList>,
    current: Option<u8>,
}

pub struct Controller {
    manager: Result<Manager, Error>,
    config: Config,
    lang: Lang,
    tx: Sender<Event>,
    ui: Box<dyn Ui>,
    cache_path: Option<PathBuf>,
    cache: HashMap<String, String>,
    displays: Vec<DisplayState>,
    /// Why the display list is unavailable, if it is.
    list_error: Option<String>,
    /// The last thing the user asked for that failed. Stays until a switch succeeds.
    action_error: Option<String>,
    last_refresh: Option<Instant>,
    rendered: Option<MenuModel>,
    /// Displays found by a hotkey press whose input list still has to be
    /// read. That read waits until the switch the hotkey asked for is done.
    pending_capabilities: Vec<DisplayId>,
    /// Time from the most recent hotkey press to its request starting on a worker.
    pub last_latency: Option<Duration>,
}

impl Controller {
    /// `tx` is the sending side of the channel this controller is run on;
    /// workers use it to report back.
    pub fn new(
        manager: Result<Manager, Error>,
        config: Config,
        lang: Lang,
        startup_error: Option<String>,
        cache_path: Option<PathBuf>,
        tx: Sender<Event>,
        ui: Box<dyn Ui>,
    ) -> Self {
        let cache = cache_path.as_deref().map(config::load_cache).unwrap_or_default();
        Controller {
            manager,
            config,
            lang,
            tx,
            ui,
            cache_path,
            cache,
            displays: Vec::new(),
            list_error: None,
            action_error: startup_error,
            last_refresh: None,
            rendered: None,
            pending_capabilities: Vec::new(),
            last_latency: None,
        }
    }

    pub fn run(mut self, rx: Receiver<Event>) {
        for event in rx {
            if matches!(event, Event::Shutdown) {
                break;
            }
            self.handle(event);
        }
    }

    pub fn handle(&mut self, event: Event) {
        match event {
            Event::Refresh => {
                if self.last_refresh.is_some_and(|t| t.elapsed() < REFRESH_THROTTLE) {
                    return;
                }
                let new = self.enumerate();
                for id in self.display_ids(None) {
                    self.read(&id, None);
                }
                self.pending_capabilities.extend(new);
                self.flush_capabilities();
                self.render(false);
            }
            Event::SetHotkeys(hotkeys) => self.config.hotkeys = hotkeys,
            Event::Hotkey { binding, at } => self.hotkey(binding, at),
            Event::Select { display, input } => self.switch(&display, input, None),
            Event::Started { at } => {
                let latency = at.elapsed();
                self.last_latency = Some(latency);
                debug!("hotkey -> worker start: {latency:.1?}");
            }
            Event::Read {
                display,
                result,
                toggle,
            } => self.on_read(display, result, toggle),
            Event::Capabilities { display, result } => self.on_capabilities(display, result),
            Event::Switched { display, input, result } => {
                let name = self.display_name(&display);
                match result {
                    Ok(()) => {
                        if let Some(state) = self.state_mut(&display) {
                            state.current = Some(input);
                        }
                        self.action_error = None;
                        debug!("switched {name} to {input}");
                    }
                    // A newer request for the same display took its place.
                    Err(Error::Superseded) => {}
                    Err(error) => {
                        let input = InputSource::from_value(input).name;
                        self.fail(self.lang.switch_failed(&name, &input, &error), &error);
                    }
                }
                self.flush_capabilities();
                // The clicked item toggled its own check mark; put the truth back.
                self.render(true);
            }
            Event::Shutdown => {}
        }
    }

    pub fn model(&self) -> MenuModel {
        let displays = self
            .displays
            .iter()
            .map(|state| DisplayMenu {
                id: state.info.id.clone(),
                name: state.info.name.clone(),
                loading: state.inputs.is_none(),
                inputs: state
                    .inputs
                    .iter()
                    .flat_map(|list| &list.inputs)
                    .map(|input| InputItem {
                        value: input.value,
                        name: input.name.clone(),
                        current: state.current == Some(input.value),
                    })
                    .collect(),
            })
            .collect();
        MenuModel {
            displays,
            error: self.list_error.clone().or_else(|| self.action_error.clone()),
        }
    }

    fn render(&mut self, force: bool) {
        let model = self.model();
        if force || self.rendered.as_ref() != Some(&model) {
            debug!("menu: {model:?}");
            self.ui.render(&model);
            self.rendered = Some(model);
        }
    }

    fn fallback(&self) -> Vec<InputSource> {
        match &self.config.fallback_inputs {
            Some(entries) => entries
                .iter()
                .map(|e| InputSource::new(e.value, e.name.clone()))
                .collect(),
            None => default_fallback(),
        }
    }

    /// Updates the display list, keeping what is known about displays that
    /// are still there. Returns the new displays whose input list is not in
    /// the cache. Reading it takes about two seconds on the display's worker,
    /// so it must be queued after whatever the user is waiting for.
    #[must_use]
    fn enumerate(&mut self) -> Vec<DisplayId> {
        self.last_refresh = Some(Instant::now());
        let listed = match &self.manager {
            Ok(manager) => manager.enumerate().map_err(|e| self.lang.list_failed(e)),
            Err(error) => Err(self.lang.ddc_unavailable(error)),
        };
        let listed = match listed {
            Ok(listed) => listed,
            Err(message) => {
                self.list_error = Some(message);
                self.displays.clear();
                return Vec::new();
            }
        };
        self.list_error = None;
        let mut previous: Vec<DisplayState> = std::mem::take(&mut self.displays);
        let fallback = self.fallback();
        let mut uncached = Vec::new();
        for info in listed {
            let state = match previous.iter().position(|s| s.info.id == info.id) {
                Some(pos) => previous.swap_remove(pos),
                None => {
                    let cached = self
                        .cache
                        .get(&info.id.0)
                        .map(|text| resolve_inputs(Some(text), &fallback))
                        .filter(|list| list.origin == InputListOrigin::Capabilities);
                    if cached.is_none() {
                        uncached.push(info.id.clone());
                    }
                    DisplayState {
                        info,
                        inputs: cached,
                        current: None,
                    }
                }
            };
            self.displays.push(state);
        }
        uncached
    }

    fn hotkey(&mut self, binding: usize, at: Instant) {
        let Some(hotkey) = self.config.hotkeys.get(binding).cloned() else {
            return;
        };
        if self.displays.is_empty() {
            let new = self.enumerate();
            self.pending_capabilities.extend(new);
        }
        let targets = self.display_ids(hotkey.display.as_deref());
        if targets.is_empty() {
            self.action_error = Some(
                self.list_error
                    .clone()
                    .unwrap_or_else(|| self.lang.no_display_to_switch().into()),
            );
            self.flush_capabilities();
            return self.render(false);
        }
        for id in targets {
            match &hotkey.action {
                Action::Switch { input } => self.switch(&id, *input, Some(at)),
                Action::Toggle { inputs } => self.read(&id, Some((inputs.clone(), at))),
            }
        }
    }

    fn on_read(&mut self, display: DisplayId, result: Result<VcpValue, Error>, toggle: Option<(Vec<u8>, Instant)>) {
        let name = self.display_name(&display);
        match result {
            Ok(value) => {
                let current = input_value(value);
                let Some(state) = self.state_mut(&display) else {
                    return;
                };
                state.current = Some(current);
                if let Some((inputs, _)) = toggle {
                    let advertised: Vec<u8> = state.inputs.iter().flat_map(|l| &l.inputs).map(|i| i.value).collect();
                    let cycle = if inputs.is_empty() { &advertised } else { &inputs };
                    match next_input(cycle, current) {
                        Some(target) => self.switch(&display, target, None),
                        None => {
                            self.action_error = Some(self.lang.nothing_to_cycle(&name));
                            self.flush_capabilities();
                        }
                    }
                }
            }
            Err(error) => {
                if let Some(state) = self.state_mut(&display) {
                    state.current = None;
                }
                if toggle.is_some() {
                    self.fail(self.lang.read_failed(&name, &error), &error);
                    self.flush_capabilities();
                } else if matches!(error, Error::DisplayNotFound(_)) {
                    self.last_refresh = None;
                }
            }
        }
        self.render(false);
    }

    fn on_capabilities(&mut self, display: DisplayId, result: Result<Arc<str>, Error>) {
        let fallback = self.fallback();
        let list = resolve_inputs(result.as_deref().ok(), &fallback);
        if let (Ok(text), InputListOrigin::Capabilities) = (&result, list.origin) {
            self.cache.insert(display.0.clone(), text.to_string());
            if let Some(path) = &self.cache_path {
                if let Err(e) = config::save_cache(path, &self.cache) {
                    debug!("cannot save capabilities cache: {e}");
                }
            }
        }
        if let Some(state) = self.state_mut(&display) {
            state.inputs = Some(list);
        }
        self.render(false);
    }

    /// Records a failed user action, and forgets the display list if the
    /// failure suggests it is out of date.
    fn fail(&mut self, message: String, error: &Error) {
        debug!("{message}");
        self.action_error = Some(message);
        if matches!(error, Error::DisplayNotFound(_) | Error::Io { .. }) {
            self.last_refresh = None;
        }
    }

    fn worker(&mut self, display: &DisplayId) -> Option<Arc<ddc_core::Worker>> {
        let worker = match &self.manager {
            Ok(manager) => manager.worker(display),
            Err(error) => Err(error.clone()),
        };
        match worker {
            Ok(worker) => Some(worker),
            Err(error) => {
                self.action_error = Some(format!("{}: {error}", self.display_name(display)));
                None
            }
        }
    }

    /// Hands the read to the display's worker. With `toggle`, the reply
    /// continues as a switch to the next input.
    fn read(&mut self, display: &DisplayId, toggle: Option<(Vec<u8>, Instant)>) {
        let Some(worker) = self.worker(display) else {
            return self.render(false);
        };
        let (tx, started, id) = (self.tx.clone(), self.tx.clone(), display.clone());
        let pressed = toggle.as_ref().map(|(_, at)| *at);
        worker.submit_observed(
            Request::GetVcp(VCP_INPUT_SOURCE),
            move || {
                if let Some(at) = pressed {
                    let _ = started.send(Event::Started { at });
                }
            },
            move |outcome| {
                let result = match outcome {
                    Ok(Reply::Vcp(value)) => Ok(value),
                    Ok(_) => Err(Error::InvalidReply("unexpected reply kind")),
                    Err(error) => Err(error),
                };
                let _ = tx.send(Event::Read {
                    display: id,
                    result,
                    toggle,
                });
            },
        );
    }

    fn switch(&mut self, display: &DisplayId, input: u8, pressed: Option<Instant>) {
        let Some(worker) = self.worker(display) else {
            return self.render(true);
        };
        let (tx, started, id) = (self.tx.clone(), self.tx.clone(), display.clone());
        worker.submit_observed(
            Request::SetVcp {
                code: VCP_INPUT_SOURCE,
                value: input as u16,
            },
            move || {
                if let Some(at) = pressed {
                    let _ = started.send(Event::Started { at });
                }
            },
            move |outcome| {
                let _ = tx.send(Event::Switched {
                    display: id,
                    input,
                    result: outcome.map(|_| ()),
                });
            },
        );
    }

    /// Starts the capabilities reads that were held back.
    fn flush_capabilities(&mut self) {
        for display in std::mem::take(&mut self.pending_capabilities) {
            let Some(worker) = self.worker(&display) else {
                continue;
            };
            let tx = self.tx.clone();
            worker.submit_with(Request::Capabilities, move |outcome| {
                let result = match outcome {
                    Ok(Reply::Capabilities(text)) => Ok(text),
                    Ok(_) => Err(Error::InvalidReply("unexpected reply kind")),
                    Err(error) => Err(error),
                };
                let _ = tx.send(Event::Capabilities { display, result });
            });
        }
    }

    fn display_ids(&self, only: Option<&str>) -> Vec<DisplayId> {
        self.displays
            .iter()
            .map(|s| &s.info.id)
            .filter(|id| only.is_none_or(|wanted| id.0 == wanted))
            .cloned()
            .collect()
    }

    fn display_name(&self, id: &DisplayId) -> String {
        self.displays
            .iter()
            .find(|s| &s.info.id == id)
            .map_or_else(|| id.0.clone(), |s| s.info.name.clone())
    }

    fn state_mut(&mut self, id: &DisplayId) -> Option<&mut DisplayState> {
        self.displays.iter_mut().find(|s| &s.info.id == id)
    }
}

/// The input after `current` in `cycle`, wrapping around; the first one if
/// the display is showing something that is not in the list.
pub fn next_input(cycle: &[u8], current: u8) -> Option<u8> {
    match cycle.iter().position(|v| *v == current) {
        Some(pos) => cycle.get((pos + 1) % cycle.len()).copied(),
        None => cycle.first().copied(),
    }
}

/// Ignores a hotkey that fires again too soon after it was last accepted.
pub struct Debouncer {
    window: Duration,
    last: Vec<Option<Instant>>,
}

impl Debouncer {
    pub fn new(window: Duration, bindings: usize) -> Self {
        Debouncer {
            window,
            last: vec![None; bindings],
        }
    }

    /// Starts over for a new list of bindings.
    pub fn resize(&mut self, bindings: usize) {
        self.last = vec![None; bindings];
    }

    pub fn accept(&mut self, binding: usize, now: Instant) -> bool {
        let Some(last) = self.last.get_mut(binding) else {
            return false;
        };
        if last.is_some_and(|t| now.saturating_duration_since(t) < self.window) {
            return false;
        }
        *last = Some(now);
        true
    }
}

#[cfg(test)]
mod tests;
