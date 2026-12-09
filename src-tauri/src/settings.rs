//! The settings window and the commands its page calls.
//!
//! The window exists only while it is open: it is built on demand and
//! closing it destroys its webview. Nothing here runs otherwise.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

use crate::config::{Config, DisplayConfig, Hotkey, InputEntry};
use crate::controller::{Debouncer, Event, MenuModel};
use crate::debug;
use crate::hotkeys::{self, Active, Registrar};
use crate::i18n::Lang;

const WINDOW_LABEL: &str = "settings";

/// App state behind the settings commands.
pub struct Settings {
    inner: Mutex<Inner>,
    /// The menu as last rendered: the displays and inputs the page offers.
    pub model: Arc<Mutex<MenuModel>>,
}

struct Inner {
    config: Config,
    config_path: PathBuf,
    lang: Lang,
    tx: Sender<Event>,
    debouncer: Arc<Mutex<Debouncer>>,
    /// Shortcuts that should be registered with the system.
    active: Active,
    /// While a shortcut is being recorded they are all unregistered, so
    /// that the keys reach the page instead of switching an input.
    recording: bool,
}

/// Registers shortcuts with the system so that a press is timestamped,
/// debounced and passed to the controller. No DDC happens on this thread.
struct SystemRegistrar<'a> {
    app: &'a AppHandle,
    tx: &'a Sender<Event>,
    debouncer: &'a Arc<Mutex<Debouncer>>,
}

impl Registrar for SystemRegistrar<'_> {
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
    /// not be registered.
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
            app,
            tx: &tx,
            debouncer: &debouncer,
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
                active,
                recording: false,
            }),
            model: Arc::default(),
        };
        (settings, problems)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn set_recording(&self, app: &AppHandle, recording: bool) {
        let mut inner = self.lock();
        if inner.recording == recording {
            return;
        }
        inner.recording = recording;
        let mut registrar = SystemRegistrar {
            app,
            tx: &inner.tx,
            debouncer: &inner.debouncer,
        };
        for (binding, shortcut) in &inner.active {
            if recording {
                registrar.unregister(shortcut);
            } else if let Err(e) = registrar.register(*binding, shortcut) {
                debug!("could not restore hotkey #{binding}: {e}");
            }
        }
        debug!("hotkeys {}", if recording { "paused for recording" } else { "resumed" });
    }
}

#[derive(Serialize)]
pub struct SettingsView {
    lang: &'static str,
    platform: &'static str,
    hotkeys: Vec<Hotkey>,
    defaults: Vec<Hotkey>,
    /// Every display that answers over DDC, and whether it is controlled.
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

#[derive(Serialize)]
struct AvailableView {
    id: String,
    name: String,
    controlled: bool,
}

#[derive(Serialize)]
struct DisplayView {
    id: String,
    name: String,
    /// The inputs in use: the configured list, or the display's own.
    inputs: Vec<InputEntry>,
    /// What the display reports about itself.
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

fn entries(items: &[crate::controller::InputItem]) -> Vec<InputEntry> {
    items
        .iter()
        .map(|input| InputEntry {
            value: input.value,
            name: input.name.clone(),
        })
        .collect()
}

/// What the page shows. With `refresh`, the displays are also read again so
/// that the next call has fresh state; the page asks for that once, when it
/// opens.
#[tauri::command]
pub fn get_settings(settings: State<Settings>, refresh: bool) -> SettingsView {
    let inner = settings.lock();
    if refresh {
        let _ = inner.tx.send(Event::Refresh);
    }
    let model = settings.model.lock().unwrap_or_else(|p| p.into_inner());
    let displays = model
        .displays
        .iter()
        .map(|display| {
            // The configured list as configured: the menu's list can also
            // carry the current input when the list lacks it.
            let configured = inner.config.displays.get(&display.id.0).and_then(|d| d.inputs.clone());
            DisplayView {
                id: display.id.0.clone(),
                name: display.name.clone(),
                custom: configured.is_some(),
                inputs: configured.unwrap_or_else(|| entries(&display.reported)),
                reported: entries(&display.reported),
            }
        })
        .collect();
    let available = model
        .available
        .iter()
        .map(|(id, name)| AvailableView {
            id: id.0.clone(),
            name: name.clone(),
            controlled: model.displays.iter().any(|d| &d.id == id),
        })
        .collect();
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

/// Turns "start at login" on or off right away, and returns what the system
/// has registered afterwards.
#[tauri::command]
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

/// Checks the input lists given for displays and turns them into config
/// entries. The error is the id of the first display whose list is bad.
pub fn display_configs(lists: BTreeMap<String, Vec<InputEntry>>) -> Result<BTreeMap<String, DisplayConfig>, String> {
    let mut configs = BTreeMap::new();
    for (id, list) in lists {
        let mut cleaned: Vec<InputEntry> = Vec::new();
        for entry in list {
            let name = entry.name.trim().to_string();
            if name.is_empty() || cleaned.iter().any(|e| e.value == entry.value) {
                return Err(id);
            }
            cleaned.push(InputEntry {
                value: entry.value,
                name,
            });
        }
        if cleaned.is_empty() {
            return Err(id);
        }
        configs.insert(id, DisplayConfig { inputs: Some(cleaned) });
    }
    Ok(configs)
}

/// Validates the settings, swaps the registered hotkeys, and writes
/// config.json. If anything is wrong nothing changes. `controlled` is the
/// ids of the displays to control; `displays` holds an input list for each
/// display that should not use its own.
// Runs off the main thread: registering a hotkey waits for the main thread.
#[tauri::command(async)]
pub fn save_settings(
    app: AppHandle,
    settings: State<Settings>,
    hotkeys: Vec<Hotkey>,
    controlled: Vec<String>,
    displays: BTreeMap<String, Vec<InputEntry>>,
) -> SaveOutcome {
    let mut inner = settings.lock();
    let lang = inner.lang;
    let row = |(index, message)| RowError { index, message };
    let name_of = {
        let model = settings.model.lock().unwrap_or_else(|p| p.into_inner());
        let names: BTreeMap<String, String> = model
            .available
            .iter()
            .map(|(id, name)| (id.0.clone(), name.clone()))
            .collect();
        move |id: &str| names.get(id).cloned().unwrap_or_else(|| id.to_string())
    };

    let display_configs = match display_configs(displays) {
        Ok(configs) => configs,
        Err(id) => {
            return SaveOutcome {
                message: Some(lang.input_list_invalid(&name_of(&id))),
                ..SaveOutcome::default()
            }
        }
    };
    let shortcuts = match hotkeys::validate(&hotkeys, &controlled) {
        Ok(shortcuts) => shortcuts,
        Err(problems) => {
            return SaveOutcome {
                errors: problems.into_iter().map(|(i, p)| row((i, p.message(lang)))).collect(),
                ..SaveOutcome::default()
            }
        }
    };

    // While recording the old set is not registered, so there is nothing
    // to take down first; either way recording ends here.
    let old = if inner.recording {
        Active::new()
    } else {
        inner.active.clone()
    };
    let restore = inner.active.clone();
    inner.recording = false;
    let mut registrar = SystemRegistrar {
        app: &app,
        tx: &inner.tx,
        debouncer: &inner.debouncer,
    };
    let replaced = hotkeys::replace(&mut registrar, &old, &shortcuts);
    let active = match replaced {
        Ok(active) => active,
        Err(refused) => {
            if old.is_empty() {
                for (binding, shortcut) in &restore {
                    let _ = registrar.register(*binding, shortcut);
                }
            }
            debug!("settings: save refused: {refused:?}");
            return SaveOutcome {
                errors: refused
                    .into_iter()
                    .map(|(i, e)| row((i, lang.hotkey_unavailable(&hotkeys[i].shortcut, e))))
                    .collect(),
                ..SaveOutcome::default()
            };
        }
    };

    inner.active = active;
    inner
        .debouncer
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .resize(hotkeys.len());
    inner.config.hotkeys = hotkeys.clone();
    inner.config.controlled = Some(controlled.clone());
    inner.config.displays = display_configs.clone();
    let written = inner.config.save(&inner.config_path);
    let _ = inner.tx.send(Event::SetConfig {
        hotkeys,
        controlled: Some(controlled),
        displays: display_configs,
    });
    debug!(
        "settings: saved hotkeys {:?}, controlled {:?}, inputs {:?} (write: {written:?})",
        inner.config.hotkeys, inner.config.controlled, inner.config.displays
    );
    SaveOutcome {
        saved: true,
        errors: Vec::new(),
        message: written.err().map(|e| lang.config_unwritable(e)),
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
                    // A window closed mid-recording must not leave the hotkeys off.
                    handle.state::<Settings>().set_recording(&handle, false);
                    debug!("settings: window closed");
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

/// Closes the settings window if it is open, as its close button would.
pub fn close(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        let _ = window.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(value: u8, name: &str) -> InputEntry {
        InputEntry {
            value,
            name: name.into(),
        }
    }

    #[test]
    fn display_input_lists_are_cleaned_and_checked() {
        let good = BTreeMap::from([("A".to_string(), vec![entry(16, "  PC "), entry(17, "Mac mini")])]);
        let configs = display_configs(good).unwrap();
        assert_eq!(configs["A"].inputs, Some(vec![entry(16, "PC"), entry(17, "Mac mini")]));
        assert!(display_configs(BTreeMap::new()).unwrap().is_empty());

        for bad in [
            vec![entry(16, "PC"), entry(16, "Again")],
            vec![entry(16, "   ")],
            vec![],
        ] {
            let lists = BTreeMap::from([("B".to_string(), bad)]);
            assert_eq!(display_configs(lists).unwrap_err(), "B");
        }
    }
}
