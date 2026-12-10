//! The app's logic, independent of Tauri: one thread that reacts to events
//! (menu opened, menu item chosen, hotkey pressed, worker finished) and keeps
//! a model of the menu. It blocks on its channel, so it costs nothing idle.
//!
//! Nothing here polls a display. State is read when the menu is about to be
//! shown and when a hotkey needs the current input.
//!
//! Only controlled displays are touched: the ones the user picked, or the
//! display when there is just one. Every other display is listed by name for
//! the settings page and otherwise left completely alone.
//!
//! What a display says about itself is not trusted blindly. Its input list
//! can be replaced in the config, an input it reports but does not list is
//! still shown, and a successful write is believed without reading it back:
//! right after a switch a display answers nothing or nonsense, and some
//! never read back the value that was written.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ddc_core::{
    default_fallback, input_value, resolve_inputs, DisplayId, DisplayInfo, Error, InputList, InputListOrigin,
    InputSource, Manager, Reply, Request, VcpValue, VCP_INPUT_SOURCE,
};

use crate::config::{self, Action, Config, DisplayConfig, Hotkey};
use crate::debug;
use crate::i18n::Lang;

/// Opening the menu can fire several tray events in a row; the displays are
/// not read again until this long after the last refresh finished.
const REFRESH_THROTTLE: Duration = Duration::from_millis(1500);
/// After a write the display is busy for a while: it may not answer, or may
/// still report the old input. For this long the written value is what the
/// display is taken to be on.
const TRUST_WRITE: Duration = Duration::from_secs(4);
/// A read this recent is good enough to toggle from without reading again.
const RECENT_READ: Duration = Duration::from_secs(2);
/// A switch to the input the display was seen on within this time is not
/// sent, so that the display does not blank and resync for nothing. Older
/// knowledge is not relied on: the other computer may have switched since.
const KNOWN_FOR: Duration = Duration::from_secs(10);

pub enum Event {
    /// Re-enumerate displays and re-read their current input.
    Refresh,
    /// The hotkey at this index of `Config::hotkeys` was pressed at `at`.
    Hotkey {
        binding: usize,
        at: Instant,
    },
    /// The settings were edited; indexes in later `Hotkey` events refer to
    /// this list of hotkeys.
    SetConfig {
        hotkeys: Vec<Hotkey>,
        controlled: Option<Vec<String>>,
        displays: BTreeMap<String, DisplayConfig>,
    },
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
    /// The controlled displays.
    pub displays: Vec<DisplayMenu>,
    /// Every display that answers over DDC, controlled or not.
    pub available: Vec<Available>,
    /// There are several displays and the user has not picked any yet.
    pub needs_choice: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Available {
    pub id: DisplayId,
    pub name: String,
    /// It has an identical twin it cannot be told apart from, so it cannot
    /// be controlled.
    pub ambiguous: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayMenu {
    pub id: DisplayId,
    pub name: String,
    /// The input list is still being read from the display.
    pub loading: bool,
    /// The inputs to offer: the configured list if there is one, else the
    /// display's own, plus the current input if neither has it.
    pub inputs: Vec<InputItem>,
    /// The display's own list, for the settings page.
    pub reported: Vec<InputItem>,
    /// Whether `inputs` comes from the config.
    pub custom: bool,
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
    /// What the display reports, or the fallback list if it reports nothing usable.
    inputs: Option<InputList>,
    /// The input last read from, or successfully written to, the display.
    current: Option<u8>,
    /// When `current` was learned.
    current_at: Option<Instant>,
    /// When an input was last written successfully.
    written_at: Option<Instant>,
    /// The input of the newest switch that has been requested and not yet
    /// reported back: where the display is headed.
    heading: Option<u8>,
    /// Switches requested and not yet reported back.
    switches_in_flight: usize,
}

impl DisplayState {
    fn within(at: Option<Instant>, window: Duration) -> bool {
        at.is_some_and(|t| t.elapsed() < window)
    }

    /// The current input, if the last write is recent enough to trust.
    fn trusted_write(&self) -> Option<u8> {
        self.current.filter(|_| Self::within(self.written_at, TRUST_WRITE))
    }

    /// The input to reason from when deciding the next switch: where the
    /// display is headed if a switch is under way, else its current input
    /// if that was learned within `window`. Going by the current input
    /// alone would drop the last of several quick choices.
    fn expected_within(&self, window: Duration) -> Option<u8> {
        self.heading.or_else(|| self.known_within(window))
    }

    /// The current input, if it was learned within `window`.
    fn known_within(&self, window: Duration) -> Option<u8> {
        self.trusted_write()
            .or_else(|| self.current.filter(|_| Self::within(self.current_at, window)))
    }
}

pub struct Controller {
    manager: Result<Manager, Error>,
    config: Config,
    lang: Lang,
    tx: Sender<Event>,
    ui: Box<dyn Ui>,
    cache_path: Option<PathBuf>,
    cache: HashMap<String, String>,
    /// Every display found, controlled or not.
    available: Vec<DisplayInfo>,
    needs_choice: bool,
    /// The controlled displays.
    displays: Vec<DisplayState>,
    /// Why the display list is unavailable, if it is.
    list_error: Option<String>,
    /// The last thing the user asked for that failed. Stays until a switch succeeds.
    action_error: Option<String>,
    pub(crate) last_refresh: Option<Instant>,
    rendered: Option<MenuModel>,
    /// Displays found by a hotkey press whose input list still has to be
    /// read. That read waits until the switch the hotkey asked for is done.
    pending_capabilities: Vec<DisplayId>,
    /// One capabilities read runs at a time. Windows serializes DDC across
    /// displays anyway, and three at once made all three slow.
    capabilities_in_flight: bool,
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
            available: Vec::new(),
            needs_choice: false,
            displays: Vec::new(),
            list_error: None,
            action_error: startup_error,
            last_refresh: None,
            rendered: None,
            pending_capabilities: Vec::new(),
            capabilities_in_flight: false,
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
                for id in self.all_display_ids() {
                    self.read(&id, None);
                }
                self.pending_capabilities.extend(new);
                self.flush_capabilities();
                self.render(false);
            }
            Event::SetConfig {
                hotkeys,
                controlled,
                displays,
            } => {
                self.config.hotkeys = hotkeys;
                self.config.controlled = controlled;
                self.config.displays = displays;
                self.action_error = None;
                // The set of controlled displays may have changed.
                self.last_refresh = None;
                self.handle(Event::Refresh);
                self.render(false);
            }
            Event::Hotkey { binding, at } => self.hotkey(binding, at),
            Event::Select { display, input } => {
                // Only a controlled display is ever written to, whatever asks.
                if self.displays.iter().any(|state| state.info.id == display) {
                    self.switch_unless_there(&display, input, None);
                }
            }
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
                if let Some(state) = self.state_mut(&display) {
                    state.switches_in_flight = state.switches_in_flight.saturating_sub(1);
                    if state.switches_in_flight == 0 {
                        state.heading = None;
                    }
                }
                match result {
                    Ok(()) => {
                        // The write is taken at its word; see the module notes.
                        if let Some(state) = self.state_mut(&display) {
                            state.current = Some(input);
                            state.current_at = Some(Instant::now());
                            state.written_at = state.current_at;
                        }
                        self.action_error = None;
                        debug!("switched {name} to {input}");
                    }
                    // A newer request for the same display took its place.
                    Err(Error::Superseded) => {}
                    Err(error) => {
                        let input = self.input_name(&display, input);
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
            .map(|state| {
                let item = |input: &InputSource| InputItem {
                    value: input.value,
                    name: input.name.clone(),
                    current: state.current == Some(input.value),
                };
                let reported: Vec<InputItem> = state.inputs.iter().flat_map(|list| &list.inputs).map(item).collect();
                let configured = self.configured_inputs(&state.info.id);
                let mut inputs = match &configured {
                    Some(list) => list.iter().map(item).collect(),
                    None => reported.clone(),
                };
                // Some displays sit on an input they do not list. Show it
                // rather than leave the menu with nothing checked.
                if let Some(current) = state.current.filter(|c| !inputs.iter().any(|i| i.value == *c)) {
                    inputs.push(item(&InputSource::from_value(current)));
                }
                DisplayMenu {
                    id: state.info.id.clone(),
                    name: state.info.name.clone(),
                    loading: state.inputs.is_none() && configured.is_none(),
                    inputs,
                    reported,
                    custom: configured.is_some(),
                }
            })
            .collect();
        MenuModel {
            displays,
            available: self
                .available
                .iter()
                .map(|d| Available {
                    id: d.id.clone(),
                    name: d.name.clone(),
                    ambiguous: d.ambiguous,
                })
                .collect(),
            needs_choice: self.needs_choice,
            error: self
                .list_error
                .clone()
                .or_else(|| self.action_error.clone())
                .or_else(|| {
                    let twin = self.available.iter().find(|d| d.ambiguous)?;
                    Some(self.lang.ambiguous_displays(&twin.name))
                }),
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

    /// The input list the config gives a display, if it gives one.
    fn configured_inputs(&self, display: &DisplayId) -> Option<Vec<InputSource>> {
        let entries = self.config.displays.get(&display.0)?.inputs.as_ref()?;
        Some(
            entries
                .iter()
                .map(|e| InputSource::new(e.value, e.name.clone()))
                .collect(),
        )
    }

    /// The inputs a display can be switched to, as offered in the menu.
    fn offered_inputs(&self, display: &DisplayId) -> Vec<InputSource> {
        self.configured_inputs(display).unwrap_or_else(|| {
            self.displays
                .iter()
                .find(|s| &s.info.id == display)
                .and_then(|s| s.inputs.as_ref())
                .map(|list| list.inputs.clone())
                .unwrap_or_default()
        })
    }

    fn input_name(&self, display: &DisplayId, input: u8) -> String {
        self.offered_inputs(display)
            .into_iter()
            .find(|i| i.value == input)
            .map_or_else(|| InputSource::from_value(input).name, |i| i.name)
    }

    /// Updates the display list, keeping what is known about displays that
    /// are still there, and narrows it to the controlled ones. Returns the
    /// new controlled displays whose input list is not in the cache. Reading it takes about two seconds on the display's worker,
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
                self.available.clear();
                self.needs_choice = false;
                return Vec::new();
            }
        };
        self.list_error = None;
        let mut listed = listed;
        for info in &mut listed {
            // A display the config knows by its location-qualified id keeps
            // that id while it is the only one of its kind plugged in.
            if let Some(alias) = info.alias.clone() {
                if !self.config.mentions(&info.id.0) && self.config.mentions(&alias.0) {
                    info.id = alias;
                }
            }
        }
        // Displays that cannot be told apart are never candidates.
        let ids: Vec<String> = listed.iter().filter(|d| !d.ambiguous).map(|d| d.id.0.clone()).collect();
        let (controlled, needs_choice) = self.config.controlled_among(&ids);
        self.needs_choice = needs_choice;
        self.available = listed.clone();
        let listed: Vec<DisplayInfo> = listed.into_iter().filter(|d| controlled.contains(&d.id.0)).collect();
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
                        current_at: None,
                        written_at: None,
                        heading: None,
                        switches_in_flight: 0,
                    }
                }
            };
            self.displays.push(state);
        }
        uncached
    }

    /// The controlled displays a hotkey acts on, or why it acts on none.
    fn targets(&self, hotkey: &Hotkey) -> Result<Vec<DisplayId>, String> {
        let controlled = self.all_display_ids();
        let chosen: Vec<DisplayId> = match hotkey.display.as_deref() {
            Some(id) => controlled.into_iter().filter(|d| d.0 == id).collect(),
            None => controlled,
        };
        if !chosen.is_empty() {
            return Ok(chosen);
        }
        Err(match &self.list_error {
            Some(error) => error.clone(),
            None if self.needs_choice => self.lang.choose_displays().into(),
            None => self.lang.no_display_to_switch().into(),
        })
    }

    fn hotkey(&mut self, binding: usize, at: Instant) {
        let Some(hotkey) = self.config.hotkeys.get(binding).cloned() else {
            return;
        };
        if self.displays.is_empty() {
            let new = self.enumerate();
            self.pending_capabilities.extend(new);
        }
        let targets = match self.targets(&hotkey) {
            Ok(targets) => targets,
            Err(message) => {
                debug!("hotkey #{binding}: {message}");
                self.action_error = Some(message);
                self.flush_capabilities();
                return self.render(false);
            }
        };
        for id in targets {
            match &hotkey.action {
                Action::Switch { input } => self.switch_unless_there(&id, *input, Some(at)),
                Action::Toggle { inputs } => {
                    // Right after a switch the display would not answer a
                    // read anyway; go by what was just written or read.
                    let recent = self.state_mut(&id).and_then(|state| state.expected_within(RECENT_READ));
                    match recent {
                        Some(current) => self.toggle_from(&id, inputs, current, Some(at)),
                        None => self.read(&id, Some((inputs.clone(), at))),
                    }
                }
            }
        }
        self.render(false);
    }

    /// Switches to the input after `current` in the hotkey's cycle. A display
    /// on an input outside the cycle is left alone.
    fn toggle_from(&mut self, display: &DisplayId, inputs: &[u8], current: u8, pressed: Option<Instant>) {
        let offered: Vec<u8> = self.offered_inputs(display).iter().map(|i| i.value).collect();
        let cycle = if inputs.is_empty() { &offered[..] } else { inputs };
        match next_input(cycle, current) {
            Some(target) => self.switch(display, target, pressed),
            None => {
                let (name, input) = (self.display_name(display), self.input_name(display, current));
                self.action_error = Some(self.lang.not_in_cycle(&name, &input));
                self.flush_capabilities();
            }
        }
    }

    /// Switches a display unless it was seen on that input moments ago.
    fn switch_unless_there(&mut self, display: &DisplayId, input: u8, pressed: Option<Instant>) {
        let known = self
            .state_mut(display)
            .and_then(|state| state.expected_within(KNOWN_FOR));
        if known == Some(input) {
            debug!("{} is already on {input}: nothing sent", self.display_name(display));
            self.flush_capabilities();
            // A clicked menu item has flipped its own check mark.
            return self.render(true);
        }
        self.switch(display, input, pressed);
    }

    fn on_read(&mut self, display: DisplayId, result: Result<VcpValue, Error>, toggle: Option<(Vec<u8>, Instant)>) {
        let name = self.display_name(&display);
        if toggle.is_none() {
            self.last_refresh = Some(Instant::now());
        }
        if let Err(error) = &result {
            debug!("read {name}: {error}");
            if matches!(error, Error::DisplayNotFound(_)) {
                self.last_refresh = None;
            }
        }
        // A display that is busy changing input may not answer, or may still
        // report the old input. What was last read or written is then the
        // best knowledge there is: the menu keeps its check mark, and a
        // toggle goes by it.
        let current = match self.state_mut(&display) {
            Some(state) => {
                match (&result, state.trusted_write()) {
                    (Ok(value), None) => {
                        state.current = Some(input_value(*value));
                        state.current_at = Some(Instant::now());
                    }
                    // No answer, and not because of a switch made here: most
                    // likely the other computer is switching the display.
                    // The last known input stays on show, but is no longer
                    // fresh enough to call a switch to it redundant.
                    (Err(_), None) => state.current_at = None,
                    _ => {}
                }
                // A switch requested while this read was out decides where
                // a toggle starts from.
                state.heading.or(state.current)
            }
            None => return,
        };
        if let Some((inputs, _)) = toggle {
            match (current, result) {
                (Some(current), _) => self.toggle_from(&display, &inputs, current, None),
                (None, Err(error)) => {
                    self.fail(self.lang.read_failed(&name, &error), &error);
                    self.flush_capabilities();
                }
                (None, Ok(_)) => {}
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
        self.capabilities_in_flight = false;
        self.flush_capabilities();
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
        if let Some(state) = self.state_mut(display) {
            state.heading = Some(input);
            state.switches_in_flight += 1;
        }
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

    /// Starts the next capabilities read that was held back, one at a time.
    fn flush_capabilities(&mut self) {
        while !self.capabilities_in_flight && !self.pending_capabilities.is_empty() {
            let display = self.pending_capabilities.remove(0);
            let Some(worker) = self.worker(&display) else {
                continue;
            };
            self.capabilities_in_flight = true;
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

    /// Ids of the controlled displays.
    fn all_display_ids(&self) -> Vec<DisplayId> {
        self.displays.iter().map(|s| s.info.id.clone()).collect()
    }

    fn display_name(&self, id: &DisplayId) -> String {
        self.displays
            .iter()
            .find(|s| &s.info.id == id)
            .map_or_else(|| id.0.clone(), |s| s.info.name.clone())
    }

    /// Makes everything known about the displays' inputs look old.
    #[cfg(test)]
    pub(crate) fn age_knowledge(&mut self) {
        for state in &mut self.displays {
            state.current_at = None;
            state.written_at = None;
        }
        self.last_refresh = None;
    }

    fn state_mut(&mut self, id: &DisplayId) -> Option<&mut DisplayState> {
        self.displays.iter_mut().find(|s| &s.info.id == id)
    }
}

/// The input after `current` in `cycle`, wrapping around. `None` if the
/// display is on an input outside the cycle: a hotkey that toggles between
/// two inputs should leave a display alone that is showing a third.
pub fn next_input(cycle: &[u8], current: u8) -> Option<u8> {
    let pos = cycle.iter().position(|v| *v == current)?;
    cycle.get((pos + 1) % cycle.len()).copied()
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
