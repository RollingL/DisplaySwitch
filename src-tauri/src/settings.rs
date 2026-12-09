//! The settings window and the commands its page calls.
//!
//! The window exists only while it is open: it is built on demand and
//! closing it destroys its webview. Nothing here runs otherwise.

use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

use crate::config::{Config, Hotkey, InputEntry};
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
    displays: Vec<DisplayView>,
    /// Inputs to offer when no display has reported its own.
    common_inputs: Vec<InputEntry>,
}

#[derive(Serialize)]
struct DisplayView {
    id: String,
    name: String,
    inputs: Vec<InputEntry>,
}

#[derive(Serialize, Default)]
pub struct SaveOutcome {
    saved: bool,
    /// Problems with individual bindings, by position in the list.
    errors: Vec<RowError>,
    /// A problem that is not about one binding.
    message: Option<String>,
}

#[derive(Serialize)]
struct RowError {
    index: usize,
    message: String,
}

#[tauri::command]
pub fn get_settings(settings: State<Settings>) -> SettingsView {
    let inner = settings.lock();
    // Bring the display list up to date for the next time the page asks.
    let _ = inner.tx.send(Event::Refresh);
    let model = settings.model.lock().unwrap_or_else(|p| p.into_inner());
    let displays = model
        .displays
        .iter()
        .map(|display| DisplayView {
            id: display.id.0.clone(),
            name: display.name.clone(),
            inputs: display
                .inputs
                .iter()
                .map(|input| InputEntry {
                    value: input.value,
                    name: input.name.clone(),
                })
                .collect(),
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
        displays,
        common_inputs: ddc_core::default_fallback()
            .into_iter()
            .map(|input| InputEntry {
                value: input.value,
                name: input.name,
            })
            .collect(),
    }
}

/// Validates the bindings, swaps the registered hotkeys for them, and writes
/// them to config.json. If anything is wrong nothing changes.
// Runs off the main thread: registering a hotkey waits for the main thread.
#[tauri::command(async)]
pub fn save_hotkeys(app: AppHandle, settings: State<Settings>, hotkeys: Vec<Hotkey>) -> SaveOutcome {
    let mut inner = settings.lock();
    let lang = inner.lang;
    let row = |(index, message)| RowError { index, message };

    let shortcuts = match hotkeys::validate(&hotkeys) {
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
    let written = inner.config.save(&inner.config_path);
    let _ = inner.tx.send(Event::SetHotkeys(hotkeys));
    debug!("settings: saved {:?} (write: {written:?})", inner.config.hotkeys);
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
        .inner_size(720.0, 560.0)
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
/// would cause. It pauses and resumes the hotkeys, then saves the bindings
/// unchanged. The results show up in the diagnostic log.
pub fn self_test(app: &AppHandle) {
    const SCRIPT: &str = "(async () => { \
        const invoke = window.__TAURI__.core.invoke; \
        await invoke('set_recording', { recording: true }); \
        await invoke('set_recording', { recording: false }); \
        document.getElementById('save').click(); \
    })()";
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        debug!("settings: self test: {:?}", window.eval(SCRIPT));
    }
}

/// Closes the settings window if it is open, as its close button would.
pub fn close(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        let _ = window.close();
    }
}
