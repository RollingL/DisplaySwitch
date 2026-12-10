// No console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod config;
mod controller;
mod dry_run;
mod hotkeys;
mod i18n;
mod log;
mod logged;
mod settings;
mod tray;

use std::sync::mpsc;
use std::sync::Arc;

use ddc_core::{Manager, WorkerConfig};
use tauri::Manager as _;

use config::Config;
use controller::{Controller, Event};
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
        .invoke_handler(tauri::generate_handler![
            settings::get_settings,
            settings::save_settings,
            settings::set_recording,
            settings::set_autostart
        ])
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

            // A portable app gets moved; keep "start at login" pointing here.
            debug!(
                "autostart: registered {:?}, repaired: {:?}",
                autostart::registered(),
                autostart::repair()
            );

            let (tx, rx) = mpsc::channel();
            let mut problems: Vec<String> = config_problem.into_iter().collect();
            let (settings, hotkey_problems) =
                settings::Settings::start(&handle, config.clone(), config_path.clone(), lang, tx.clone());
            problems.extend(hotkey_problems);
            let shared_model = settings.model.clone();
            let menu_model = shared_model.clone();
            app.manage(settings);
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
                Box::new(tray::TrayUi::new(handle.clone(), lang, shared_model)),
            );
            std::thread::Builder::new()
                .name("controller".into())
                .spawn(move || controller.run(rx))?;
            let _ = tx.send(Event::Refresh);

            // For automated checks, and only in dry-run mode where nothing is
            // sent to a display: choose an input that is not the current one,
            // as a click in the menu would. The menu must then be ticked in
            // place, not rebuilt.
            let dry_run = std::env::var_os("DISPLAYSWITCH_DRY_RUN").is_some();
            if dry_run && std::env::var_os("DISPLAYSWITCH_SELF_TEST").is_some_and(|mode| mode == "menu") {
                let (tx, model) = (tx.clone(), menu_model.clone());
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(4));
                    let model = model.lock().unwrap_or_else(|p| p.into_inner()).clone();
                    let choice = model.displays.first().and_then(|display| {
                        let input = display.inputs.iter().find(|input| !input.current)?;
                        Some((display.id.clone(), input.value))
                    });
                    debug!("self test: choosing {choice:?} from the menu");
                    if let Some((display, input)) = choice {
                        let _ = tx.send(Event::Select { display, input });
                    }
                });
            }

            // For automated checks: `DISPLAYSWITCH_OPEN_SETTINGS=<seconds>` opens
            // the settings window at launch and closes it after that long
            // (0 leaves it open). With `DISPLAYSWITCH_SELF_TEST` the page is also
            // driven through a pause, a resume and a save.
            if let Some(value) = std::env::var_os("DISPLAYSWITCH_OPEN_SETTINGS") {
                let seconds = value.to_str().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                std::thread::spawn(move || {
                    if std::env::var_os("DISPLAYSWITCH_SELF_TEST").is_some_and(|mode| mode == "stress") {
                        return settings::stress_test(&handle, 30);
                    }
                    settings::open(&handle);
                    if let Some(mode) = std::env::var_os("DISPLAYSWITCH_SELF_TEST") {
                        std::thread::sleep(std::time::Duration::from_secs(3));
                        settings::self_test(&handle, mode == "autostart");
                    }
                    if seconds > 0 {
                        std::thread::sleep(std::time::Duration::from_secs(seconds));
                        settings::close(&handle);
                    }
                });
            }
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
