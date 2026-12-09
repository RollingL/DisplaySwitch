// No console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod controller;
mod dry_run;
mod i18n;
mod log;
mod logged;
mod tray;

use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ddc_core::{Manager, WorkerConfig};
use tauri::Manager as _;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

use config::Config;
use controller::{Controller, Debouncer, Event};
use i18n::Lang;

fn ddc_manager() -> Result<Manager, ddc_core::Error> {
    let backend = ddc_core::default_backend()?;
    let backend = if std::env::var_os("DISPLAYSWITCH_DRY_RUN").is_some() {
        debug!("dry run: input switches are logged, not sent");
        Arc::new(dry_run::DryRun(backend))
    } else {
        backend
    };
    let backend: Arc<dyn ddc_core::DdcBackend> = if log::enabled() {
        for note in backend.diagnostics() {
            debug!("system: {note}");
        }
        Arc::new(logged::Logged(backend))
    } else {
        backend
    };
    Ok(Manager::new(backend, WorkerConfig::default()))
}

/// Registers the configured hotkeys. Pressing one only timestamps the press
/// and passes it to the controller thread; no DDC happens on this thread.
fn register_hotkeys(app: &tauri::AppHandle, config: &Config, lang: Lang, tx: &Sender<Event>) -> Vec<String> {
    let debouncer = Arc::new(Mutex::new(Debouncer::new(
        Duration::from_millis(config.debounce_ms),
        config.hotkeys.len(),
    )));
    let mut problems = Vec::new();
    for (binding, hotkey) in config.hotkeys.iter().enumerate() {
        let shortcut: Shortcut = match hotkey.shortcut.parse() {
            Ok(shortcut) => shortcut,
            Err(e) => {
                problems.push(lang.hotkey_invalid(&hotkey.shortcut, e));
                continue;
            }
        };
        let (tx, debouncer) = (tx.clone(), debouncer.clone());
        let registered = app
            .global_shortcut()
            .on_shortcut(shortcut, move |_app, _shortcut, event| {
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
            });
        debug!(
            "hotkey #{binding} \"{}\": {:?}",
            hotkey.shortcut,
            registered.as_ref().map(|_| "registered")
        );
        if let Err(e) = registered {
            problems.push(lang.hotkey_unavailable(&hotkey.shortcut, e));
        }
    }
    problems
}

fn main() {
    debug!(
        "DisplaySwitch {} starting on {} {}, unix time {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    );
    let app = tauri::Builder::default()
        // Must be the first plugin: a second launch exits here and leaves
        // the running instance alone.
        .plugin(tauri_plugin_single_instance::init(|_app, _args, _cwd| {
            debug!("second launch ignored: already running");
        }))
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .setup(|app| {
            // A background utility: no Dock icon, no window at launch.
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            let handle = app.handle().clone();
            let config_path = app.path().app_config_dir()?.join("config.json");
            let cache_path = app.path().app_cache_dir()?.join("capabilities.json");
            let lang = Lang::system();
            let (config, config_problem) = Config::load_or_create(&config_path, lang);
            debug!(
                "language: {lang:?}; config: {}; cache: {}",
                config_path.display(),
                cache_path.display()
            );
            debug!("config: {config:?} (problem: {config_problem:?})");

            let (tx, rx) = mpsc::channel();
            let mut problems: Vec<String> = config_problem.into_iter().collect();
            problems.extend(register_hotkeys(&handle, &config, lang, &tx));
            let startup_error = (!problems.is_empty()).then(|| problems.join("; "));

            tray::create(&handle, lang, tx.clone(), config_path)?;

            // Creating the manager does not touch the DDC bus. Everything that
            // does runs on the controller thread and the per-display workers.
            let controller = Controller::new(
                ddc_manager(),
                config,
                lang,
                startup_error,
                Some(cache_path),
                tx.clone(),
                Box::new(tray::TrayUi(handle, lang)),
            );
            std::thread::Builder::new()
                .name("controller".into())
                .spawn(move || controller.run(rx))?;
            let _ = tx.send(Event::Refresh);
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to start DisplaySwitch");

    app.run(|_app, event| {
        // Stay alive with no windows open; only an explicit exit quits.
        if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
            if code.is_none() {
                api.prevent_exit();
            }
        }
    });
}
