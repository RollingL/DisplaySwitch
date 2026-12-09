// No console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use ddc_core::{Manager, WorkerConfig};

/// Shared with commands, the tray and hotkeys once those exist. `ddc` is the
/// reason DDC is unavailable when the platform has no backend.
#[allow(dead_code)]
struct AppState {
    ddc: Result<Manager, ddc_core::Error>,
}

fn main() {
    // Creating the manager does not touch the DDC bus or start any thread.
    let state = AppState {
        ddc: Manager::with_default_backend(WorkerConfig::default()),
    };

    let app = tauri::Builder::default()
        .manage(state)
        .setup(|_app| {
            // A background utility: no Dock icon, no window at launch.
            #[cfg(target_os = "macos")]
            _app.set_activation_policy(tauri::ActivationPolicy::Accessory);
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
