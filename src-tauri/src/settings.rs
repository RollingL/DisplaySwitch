//! The settings window and the commands its page calls.
//!
//! The window exists only while it is open: it is built on demand and
//! closing it destroys its webview. Nothing here runs otherwise.
//!
//! Two rules keep the app from freezing. Changing the registered hotkeys
//! waits for the main thread, so it is never done on the main thread and
//! never while holding the lock on [`Settings`]' data; and the main thread
//! never waits for a hotkey change, it only starts one.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

use crate::config::{Config, DisplayConfig, Hotkey, InputEntry};
use crate::controller::{Debouncer, Event, InputItem, MenuModel};
use crate::debug;
use crate::hotkeys::{self, Bindings, Registrar};
use crate::i18n::Lang;

const WINDOW_LABEL: &str = "settings";

/// App state behind the settings commands.
pub struct Settings {
    inner: Mutex<Inner>,
    bindings: Bindings,
    /// The menu as last rendered: the displays and inputs the page offers.
    pub model: Arc<Mutex<MenuModel>>,
}

struct Inner {
    config: Config,
    config_path: PathBuf,
    lang: Lang,
    tx: Sender<Event>,
    debouncer: Arc<Mutex<Debouncer>>,
}

/// Registers shortcuts with the system so that a press is timestamped,
/// debounced and passed to the controller. No DDC happens on this thread.
struct SystemRegistrar {
    app: AppHandle,
    tx: Sender<Event>,
    debouncer: Arc<Mutex<Debouncer>>,
}

impl Registrar for SystemRegistrar {
    fn register(&mut self, binding: usize, shortcut: &Shortcut) -> Result<(), String> {
        let (tx, debouncer) = (self.tx.clone(), self.debouncer.clone());
        self.app
            .global_shortcut()
            .on_shortcut(*shortcut, move |_app, _shortcut, event| {
                let at = Instant::now();
                if event.state != ShortcutState::Pressed {
                    return;
                }
                let accepted = debouncer.lock().unwrap_or_else(|p| p.into_inner()).accept(binding, at);
                debug!(
                    "hotkey #{binding} pressed{}",
                    if accepted { "" } else { " (ignored: debounce)" }
                );
                if accepted {
                    let _ = tx.send(Event::Hotkey { binding, at });
                }
            })
            .map_err(|e| e.to_string())
    }

    fn unregister(&mut self, shortcut: &Shortcut) {
        let _ = self.app.global_shortcut().unregister(*shortcut);
    }
}

impl Settings {
    /// Registers the configured hotkeys. Returns the state and what could
    /// not be registered. Called once, during setup, before anything else
    /// can ask for a hotkey change.
    pub fn start(
        app: &AppHandle,
        config: Config,
        config_path: PathBuf,
        lang: Lang,
        tx: Sender<Event>,
    ) -> (Settings, Vec<String>) {
        let debouncer = Arc::new(Mutex::new(Debouncer::new(
            Duration::from_millis(config.debounce_ms),
            config.hotkeys.len(),
        )));
        let mut registrar = SystemRegistrar {
            app: app.clone(),
            tx: tx.clone(),
            debouncer: debouncer.clone(),
        };
        let (active, problems) = hotkeys::register_each(&mut registrar, &config.hotkeys, lang);
        debug!("hotkeys registered: {active:?}; problems: {problems:?}");
        let settings = Settings {
            inner: Mutex::new(Inner {
                config,
                config_path,
                lang,
                tx,
                debouncer,
            }),
            bindings: Bindings::new(active),
            model: Arc::default(),
        };
        (settings, problems)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A registrar, made without keeping the data lock.
    fn registrar(&self, app: &AppHandle) -> SystemRegistrar {
        let inner = self.lock();
        SystemRegistrar {
            app: app.clone(),
            tx: inner.tx.clone(),
            debouncer: inner.debouncer.clone(),
        }
    }

    /// Pauses or resumes the hotkeys. Not for the main thread.
    fn set_recording(&self, app: &AppHandle, recording: bool) {
        let mut registrar = self.registrar(app);
        if self.bindings.set_recording(&mut registrar, recording) {
            debug!("hotkeys {}", if recording { "paused for recording" } else { "resumed" });
        }
    }
}

#[derive(Serialize)]
pub struct SettingsView {
    lang: &'static str,
    platform: &'static str,
    hotkeys: Vec<Hotkey>,
    defaults: Vec<Hotkey>,
    /// Every display there is to choose from: the ones that answer over DDC
    /// now, and controlled ones that are not connected at the moment.
    available: Vec<AvailableView>,
    /// There are several displays and none has been chosen yet.
    needs_choice: bool,
    /// The controlled displays and their inputs.
    displays: Vec<DisplayView>,
    /// Inputs to offer when no display has reported its own.
    common_inputs: Vec<InputEntry>,
    /// Whether the system will start the app at login, as registered now.
    autostart: bool,
}

#[derive(Serialize, Debug, PartialEq)]
struct AvailableView {
    id: String,
    name: String,
    controlled: bool,
    connected: bool,
    /// It cannot be told apart from an identical display, so it cannot be
    /// controlled.
    ambiguous: bool,
}

#[derive(Serialize, Debug, PartialEq)]
struct DisplayView {
    id: String,
    name: String,
    /// The inputs in use: the configured list, or the display's own.
    inputs: Vec<InputEntry>,
    /// What the display reports about itself; empty while it is not connected.
    reported: Vec<InputEntry>,
    /// Whether `inputs` is a configured list.
    custom: bool,
}

#[derive(Serialize, Default)]
pub struct SaveOutcome {
    saved: bool,
    /// Problems with individual hotkeys, by position in the list.
    errors: Vec<RowError>,
    /// A problem that is not about one hotkey.
    message: Option<String>,
}

#[derive(Serialize)]
struct RowError {
    index: usize,
    message: String,
}

fn entries(items: &[InputItem]) -> Vec<InputEntry> {
    items
        .iter()
        .map(|input| InputEntry {
            value: input.value,
            name: input.name.clone(),
        })
        .collect()
}

/// The displays the page lists and the input lists it edits: what is
/// connected now, plus what the config controls that is not connected, so
/// that a display that is switched off keeps its place and its settings.
fn display_views(config: &Config, model: &MenuModel) -> (Vec<AvailableView>, Vec<DisplayView>) {
    let mut available: Vec<AvailableView> = model
        .available
        .iter()
        .map(|display| AvailableView {
            id: display.id.0.clone(),
            name: display.name.clone(),
            controlled: model.displays.iter().any(|d| d.id == display.id),
            connected: true,
            ambiguous: display.ambiguous,
        })
        .collect();
    let mut displays: Vec<DisplayView> = model
        .displays
        .iter()
        .map(|display| {
            // The configured list as configured: the menu's list can also
            // carry the current input when the list lacks it.
            let configured = config.displays.get(&display.id.0).and_then(|d| d.inputs.clone());
            DisplayView {
                id: display.id.0.clone(),
                name: display.name.clone(),
                custom: configured.is_some(),
                inputs: configured.unwrap_or_else(|| entries(&display.reported)),
                reported: entries(&display.reported),
            }
        })
        .collect();
    for id in config.controlled.iter().flatten() {
        if available.iter().any(|a| &a.id == id) {
            continue;
        }
        let saved = config.displays.get(id);
        let name = saved.and_then(|d| d.name.clone()).unwrap_or_else(|| id.clone());
        available.push(AvailableView {
            id: id.clone(),
            name: name.clone(),
            controlled: true,
            connected: false,
            ambiguous: false,
        });
        if let Some(inputs) = saved.and_then(|d| d.inputs.clone()) {
            displays.push(DisplayView {
                id: id.clone(),
                name,
                inputs,
                reported: Vec::new(),
                custom: true,
            });
        }
    }
    (available, displays)
}

/// What the page shows. With `refresh`, the displays are also read again;
/// the page hears about the result through [`notify_model_changed`].
#[tauri::command(async)]
pub fn get_settings(settings: State<Settings>, refresh: bool) -> SettingsView {
    let inner = settings.lock();
    if refresh {
        let _ = inner.tx.send(Event::Refresh);
    }
    let model = settings.model.lock().unwrap_or_else(|p| p.into_inner());
    let (available, displays) = display_views(&inner.config, &model);
    debug!("settings: page loaded");
    SettingsView {
        lang: match inner.lang {
            Lang::En => "en",
            Lang::Zh => "zh",
        },
        platform: std::env::consts::OS,
        hotkeys: inner.config.hotkeys.clone(),
        defaults: Config::default().hotkeys,
        available,
        needs_choice: model.needs_choice,
        displays,
        common_inputs: ddc_core::default_fallback()
            .into_iter()
            .map(|input| InputEntry {
                value: input.value,
                name: input.name,
            })
            .collect(),
        autostart: crate::autostart::is_enabled(),
    }
}

/// Tells the open settings page, if there is one, that the displays or
/// their inputs changed. Costs a window lookup when there is none.
pub fn notify_model_changed(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        let _ = window.eval("window.__modelChanged && window.__modelChanged()");
    }
}

/// Turns "start at login" on or off right away, and returns what the system
/// has registered afterwards.
#[tauri::command(async)]
pub fn set_autostart(settings: State<Settings>, enabled: bool) -> Result<bool, String> {
    let lang = settings.lock().lang;
    let result = crate::autostart::set_enabled(enabled);
    debug!(
        "autostart: set {enabled}: {result:?}; registered {:?}",
        crate::autostart::registered()
    );
    result.map_err(|e| lang.autostart_failed(e))?;
    Ok(crate::autostart::is_enabled())
}

/// The config as it will be after a save: `controlled` is every display to
/// control, connected or not, and `lists` holds an input list for each of
/// them that should not use its own. `names` is what connected displays are
/// called; a display that is not connected keeps the name it was saved with.
///
/// The error is the id of a display whose input list is unusable.
pub fn config_after_save(
    old: &Config,
    hotkeys: Vec<Hotkey>,
    controlled: Vec<String>,
    lists: BTreeMap<String, Vec<InputEntry>>,
    names: &BTreeMap<String, String>,
) -> Result<Config, String> {
    let mut displays = BTreeMap::new();
    for id in &controlled {
        let inputs = match lists.get(id) {
            None => None,
            Some(list) => {
                let mut cleaned: Vec<InputEntry> = Vec::new();
                for entry in list {
                    let name = entry.name.trim().to_string();
                    if name.is_empty() || cleaned.iter().any(|e| e.value == entry.value) {
                        return Err(id.clone());
                    }
                    cleaned.push(InputEntry {
                        value: entry.value,
                        name,
                    });
                }
                if cleaned.is_empty() {
                    return Err(id.clone());
                }
                Some(cleaned)
            }
        };
        let name = names
            .get(id)
            .cloned()
            .or_else(|| old.displays.get(id).and_then(|d| d.name.clone()));
        displays.insert(id.clone(), DisplayConfig { name, inputs });
    }
    Ok(Config {
        hotkeys,
        controlled: Some(controlled),
        displays,
        ..old.clone()
    })
}

/// Validates the settings, writes config.json, and swaps the registered
/// hotkeys, in that order. If any step fails, nothing has changed: a config
/// that could not be written is not applied either, or the hotkeys in use
/// would differ from the ones that come back after a restart.
#[tauri::command(async)]
pub fn save_settings(
    app: AppHandle,
    settings: State<Settings>,
    hotkeys: Vec<Hotkey>,
    controlled: Vec<String>,
    displays: BTreeMap<String, Vec<InputEntry>>,
) -> SaveOutcome {
    let row = |(index, message)| RowError { index, message };
    let (lang, old, path) = {
        let inner = settings.lock();
        (inner.lang, inner.config.clone(), inner.config_path.clone())
    };
    let names: BTreeMap<String, String> = {
        let model = settings.model.lock().unwrap_or_else(|p| p.into_inner());
        let named = model.available.iter().map(|d| (d.id.0.clone(), d.name.clone()));
        named.collect()
    };
    let failed = |message: String| SaveOutcome {
        message: Some(message),
        ..SaveOutcome::default()
    };

    let new = match config_after_save(&old, hotkeys, controlled, displays, &names) {
        Ok(new) => new,
        Err(id) => return failed(lang.input_list_invalid(names.get(&id).unwrap_or(&id))),
    };
    let chosen = new.controlled.clone().unwrap_or_default();
    let shortcuts = match hotkeys::validate(&new.hotkeys, &chosen) {
        Ok(shortcuts) => shortcuts,
        Err(problems) => {
            return SaveOutcome {
                errors: problems.into_iter().map(|(i, p)| row((i, p.message(lang)))).collect(),
                ..SaveOutcome::default()
            }
        }
    };

    if let Err(e) = new.save(&path) {
        debug!("settings: not saved, cannot write the config: {e}");
        return failed(lang.config_unwritable(e));
    }
    let mut registrar = settings.registrar(&app);
    if let Err(refused) = settings.bindings.replace(&mut registrar, &shortcuts) {
        debug!("settings: save refused: {refused:?}");
        if let Err(e) = old.save(&path) {
            debug!("settings: cannot put the old config back: {e}");
        }
        return SaveOutcome {
            errors: refused
                .into_iter()
                .map(|(i, e)| row((i, lang.hotkey_unavailable(&new.hotkeys[i].shortcut, e))))
                .collect(),
            ..SaveOutcome::default()
        };
    }

    let mut inner = settings.lock();
    inner
        .debouncer
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .resize(new.hotkeys.len());
    debug!(
        "settings: saved hotkeys {:?}, controlled {:?}, displays {:?}",
        new.hotkeys, new.controlled, new.displays
    );
    let _ = inner.tx.send(Event::SetConfig {
        hotkeys: new.hotkeys.clone(),
        controlled: new.controlled.clone(),
        displays: new.displays.clone(),
    });
    inner.config = new;
    SaveOutcome {
        saved: true,
        ..SaveOutcome::default()
    }
}

#[tauri::command(async)]
pub fn set_recording(app: AppHandle, settings: State<Settings>, recording: bool) {
    settings.set_recording(&app, recording);
}

/// Opens the settings window, or brings it forward if it is already open.
/// Not to be called from the main thread's event handlers directly: on
/// Windows, creating a window from inside one deadlocks.
pub fn open(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        let _ = window.unminimize();
        let _ = window.set_focus();
        return;
    }
    let lang = app.state::<Settings>().lock().lang;
    let built = WebviewWindowBuilder::new(app, WINDOW_LABEL, WebviewUrl::App("index.html".into()))
        .title(lang.settings_title())
        .inner_size(720.0, 640.0)
        .min_inner_size(600.0, 420.0)
        // Nothing here needs cookies or a cache. Without a persistent data
        // store, more of the webview's helpers go away when the window does.
        .incognito(true)
        .build();
    match built {
        Ok(window) => {
            debug!("settings: window opened");
            let handle = app.clone();
            window.on_window_event(move |event| {
                if matches!(event, WindowEvent::Destroyed) {
                    debug!("settings: window closed");
                    // A window closed mid-recording must not leave the
                    // hotkeys off. This runs on the main thread, which must
                    // not wait for a hotkey change: hand it to a thread.
                    let handle = handle.clone();
                    std::thread::spawn(move || handle.state::<Settings>().set_recording(&handle, false));
                }
            });
            let _ = window.set_focus();
        }
        Err(e) => debug!("settings: cannot open window: {e}"),
    }
}

/// Opens the settings window from an event handler without blocking it.
pub fn open_later(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || open(&app));
}

/// For automated checks: drives the open page through the calls a user
/// would cause. The results show up in the diagnostic log.
///
/// Normally it pauses and resumes the hotkeys, then saves the settings
/// unchanged. With `autostart` it instead ticks "start at login", waits four
/// seconds, and unticks it again, touching nothing else.
pub fn self_test(app: &AppHandle, autostart: bool) {
    const SAVE: &str = "(async () => { \
        const invoke = window.__TAURI__.core.invoke; \
        await invoke('set_recording', { recording: true }); \
        await invoke('set_recording', { recording: false }); \
        document.getElementById('save').click(); \
    })()";
    const AUTOSTART: &str = "(async () => { \
        const box = document.getElementById('autostart'); \
        if (box.checked) return; \
        box.click(); \
        await new Promise((done) => setTimeout(done, 4000)); \
        if (box.checked) box.click(); \
    })()";
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        let script = if autostart { AUTOSTART } else { SAVE };
        debug!("settings: self test: {:?}", window.eval(script));
    }
}

/// For automated checks: closes the settings window again and again at the
/// moment the page is changing the hotkeys, alternately while they are
/// paused for recording and while a save is replacing them. A close at such
/// a moment could once freeze the app for good. The last log line is
/// written from the main thread, so it only appears if that is still alive,
/// and it reports whether the hotkeys came back.
pub fn stress_test(app: &AppHandle, rounds: u32) {
    const RECORD: &str = "window.__TAURI__.core.invoke('set_recording', { recording: true })";
    const SAVE: &str = "document.getElementById('save').click()";
    let expected = app.state::<Settings>().bindings.active().len();
    for round in 0..rounds {
        open(app);
        std::thread::sleep(Duration::from_millis(450));
        if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
            let _ = window.eval(if round % 2 == 0 { RECORD } else { SAVE });
        }
        // Vary the gap so that the close lands at different points.
        std::thread::sleep(Duration::from_millis(u64::from(round % 7) * 3));
        close(app);
        std::thread::sleep(Duration::from_millis(250));
    }
    std::thread::sleep(Duration::from_millis(500));
    let handle = app.clone();
    let done = app.run_on_main_thread(move || {
        let settings = handle.state::<Settings>();
        let registered = settings
            .bindings
            .active()
            .iter()
            .filter(|(_, shortcut)| handle.global_shortcut().is_registered(*shortcut))
            .count();
        debug!("settings: stress test finished after {rounds} rounds; hotkeys registered: {registered} of {expected}");
    });
    if let Err(e) = done {
        debug!("settings: stress test could not reach the main thread: {e}");
    }
}

/// Closes the settings window if it is open, as its close button would.
pub fn close(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        let _ = window.close();
    }
}

#[cfg(test)]
mod tests {
    use ddc_core::DisplayId;

    use super::*;
    use crate::config::Action;
    use crate::controller::{Available, DisplayMenu};

    fn entry(value: u8, name: &str) -> InputEntry {
        InputEntry {
            value,
            name: name.into(),
        }
    }

    fn names(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(id, name)| (id.to_string(), name.to_string()))
            .collect()
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// A and B are controlled; a hotkey is bound to B; B has its own input
    /// list. This is the config the tests below save over.
    fn two_displays() -> Config {
        let saved = config_after_save(
            &Config::default(),
            vec![Hotkey {
                shortcut: "Control+Alt+B".into(),
                display: Some("B".into()),
                action: Action::Switch { input: 17 },
            }],
            ids(&["A", "B"]),
            BTreeMap::from([("B".to_string(), vec![entry(16, "PC"), entry(17, "Mac mini")])]),
            &names(&[("A", "Display A"), ("B", "Display B")]),
        );
        saved.unwrap()
    }

    #[test]
    fn input_lists_are_cleaned_and_checked() {
        let lists = BTreeMap::from([("A".to_string(), vec![entry(16, "  PC "), entry(17, "Mac mini")])]);
        let config = config_after_save(&Config::default(), vec![], ids(&["A"]), lists, &names(&[("A", "Dell")]));
        let config = config.unwrap();
        assert_eq!(
            config.displays["A"].inputs,
            Some(vec![entry(16, "PC"), entry(17, "Mac mini")])
        );
        assert_eq!(config.displays["A"].name.as_deref(), Some("Dell"));
        assert_eq!(config.controlled, Some(ids(&["A"])));

        for bad in [
            vec![entry(16, "PC"), entry(16, "Again")],
            vec![entry(16, "   ")],
            vec![],
        ] {
            let lists = BTreeMap::from([("B".to_string(), bad)]);
            let result = config_after_save(&Config::default(), vec![], ids(&["B"]), lists, &names(&[]));
            assert_eq!(result.unwrap_err(), "B");
        }
    }

    #[test]
    fn a_display_that_is_switched_off_keeps_everything_through_a_save() {
        let old = two_displays();
        // B is unplugged. The page shows it as not connected...
        let model = MenuModel {
            available: vec![Available {
                id: DisplayId("A".into()),
                name: "Display A".into(),
                ambiguous: false,
            }],
            displays: vec![DisplayMenu {
                id: DisplayId("A".into()),
                name: "Display A".into(),
                loading: false,
                inputs: vec![],
                reported: vec![],
                custom: false,
            }],
            ..MenuModel::default()
        };
        let (available, displays) = display_views(&old, &model);
        assert_eq!(
            available[1],
            AvailableView {
                id: "B".into(),
                name: "Display B".into(),
                controlled: true,
                connected: false,
                ambiguous: false,
            }
        );
        let b = displays
            .iter()
            .find(|d| d.id == "B")
            .expect("B's inputs are offered for editing");
        assert!(b.custom);
        assert_eq!(b.inputs, vec![entry(16, "PC"), entry(17, "Mac mini")]);

        // ...and a save that changes something else sends B back as it was.
        let lists = BTreeMap::from([("B".to_string(), b.inputs.clone())]);
        let new = config_after_save(
            &old,
            old.hotkeys.clone(),
            ids(&["A", "B"]),
            lists,
            &names(&[("A", "Display A")]),
        );
        let new = new.unwrap();
        assert_eq!(new.controlled, Some(ids(&["A", "B"])));
        assert_eq!(new.displays["B"], old.displays["B"]);
        assert_eq!(new.hotkeys[0].display.as_deref(), Some("B"));
        assert!(hotkeys::validate(&new.hotkeys, new.controlled.as_deref().unwrap()).is_ok());
    }

    #[test]
    fn unticking_a_display_a_hotkey_names_is_refused_not_rewritten() {
        let old = two_displays();
        let new = config_after_save(
            &old,
            old.hotkeys.clone(),
            ids(&["A"]),
            BTreeMap::new(),
            &names(&[("A", "Display A")]),
        );
        let new = new.unwrap();
        // The hotkey still names B: it is never quietly pointed at A.
        assert_eq!(new.hotkeys[0].display.as_deref(), Some("B"));
        let problems = hotkeys::validate(&new.hotkeys, new.controlled.as_deref().unwrap()).unwrap_err();
        assert_eq!(problems, [(0, hotkeys::Problem::NotControlled)]);
        // Once B is dropped on purpose, its settings go with it.
        assert!(!new.displays.contains_key("B"));
    }

    #[test]
    fn a_config_that_cannot_be_written_is_an_error() {
        // The config path's parent is a file, so nothing can be written there.
        let dir = std::env::temp_dir().join(format!("displayswitch-test-{}-unwritable", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let blocker = dir.join("not-a-directory");
        std::fs::write(&blocker, "x").unwrap();
        assert!(two_displays().save(&blocker.join("config.json")).is_err());
    }
}
