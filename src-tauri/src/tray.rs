//! The menu bar / system tray side of the app.

use std::path::PathBuf;
use std::sync::mpsc::Sender;

use ddc_core::DisplayId;
use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

use crate::controller::{Event, MenuModel, Ui};
use crate::debug;
use crate::i18n::Lang;

const TRAY_ID: &str = "main";
const QUIT_ID: &str = "quit";
const CONFIG_ID: &str = "config";
const INPUT_PREFIX: &str = "input|";

pub fn create(app: &AppHandle, lang: Lang, tx: Sender<Event>, config_path: PathBuf) -> tauri::Result<()> {
    let menu = build_menu(app, lang, None)?;
    // macOS tints a template image to suit the menu bar. Elsewhere the tray
    // can be dark or light, so use the coloured app icon.
    #[cfg(target_os = "macos")]
    let builder =
        TrayIconBuilder::with_id(TRAY_ID).icon_templated(Image::from_bytes(include_bytes!("../icons/tray.png"))?);
    #[cfg(not(target_os = "macos"))]
    let builder = TrayIconBuilder::with_id(TRAY_ID).icon(Image::from_bytes(include_bytes!("../icons/32x32.png"))?);
    let (menu_tx, tray_tx) = (tx.clone(), tx);
    builder
        .tooltip("DisplaySwitch")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(move |app, event| {
            let id = event.id().as_ref();
            if id == QUIT_ID {
                let _ = menu_tx.send(Event::Shutdown);
                app.exit(0);
            } else if id == CONFIG_ID {
                open_in_default_app(&config_path);
            } else if let Some((display, input)) = parse_input_id(id) {
                let _ = menu_tx.send(Event::Select { display, input });
            }
        })
        .on_tray_icon_event(move |_tray, event| {
            // The pointer reaching the icon, or pressing it, means the menu is
            // about to be looked at: bring it up to date. This replaces polling.
            if matches!(event, TrayIconEvent::Enter { .. } | TrayIconEvent::Click { .. }) {
                let _ = tray_tx.send(Event::Refresh);
            }
        })
        .build(app)?;
    Ok(())
}

/// Shows the controller's model in the tray. Rendering hops to the main thread.
pub struct TrayUi(pub AppHandle, pub Lang);

impl Ui for TrayUi {
    fn render(&self, model: &MenuModel) {
        let (app, lang, model) = (self.0.clone(), self.1, model.clone());
        let _ = self.0.run_on_main_thread(move || {
            if let Err(e) = apply(&app, lang, &model) {
                debug!("cannot update tray: {e}");
            }
        });
    }
}

fn apply(app: &AppHandle, lang: Lang, model: &MenuModel) -> tauri::Result<()> {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return Ok(());
    };
    tray.set_menu(Some(build_menu(app, lang, Some(model))?))?;
    // A failure must be visible without opening the menu.
    // The title is a macOS feature; other platforms only get the tooltip.
    let _ = tray.set_title(model.error.as_ref().map(|_| "⚠"));
    tray.set_tooltip(Some(model.error.as_deref().unwrap_or("DisplaySwitch")))
}

/// `None` is the menu shown before the first model arrives.
fn build_menu(app: &AppHandle, lang: Lang, model: Option<&MenuModel>) -> tauri::Result<Menu<Wry>> {
    let menu = Menu::new(app)?;
    let label = |text: &str| MenuItem::new(app, text, false, None::<&str>);
    let separator = || PredefinedMenuItem::separator(app);

    if let Some(model) = model {
        for display in &model.displays {
            menu.append(&label(&display.name)?)?;
            if display.loading {
                menu.append(&label(lang.reading_inputs())?)?;
            }
            for input in &display.inputs {
                let id = input_id(&display.id, input.value);
                menu.append(&CheckMenuItem::with_id(
                    app,
                    id,
                    &input.name,
                    true,
                    input.current,
                    None::<&str>,
                )?)?;
            }
            menu.append(&separator()?)?;
        }
        if model.displays.is_empty() && model.error.is_none() {
            menu.append(&label(lang.no_display_found())?)?;
            menu.append(&separator()?)?;
        }
        if let Some(error) = &model.error {
            menu.append(&label(&format!("⚠ {error}"))?)?;
            menu.append(&separator()?)?;
        }
    }
    menu.append(&MenuItem::with_id(
        app,
        CONFIG_ID,
        lang.open_config(),
        true,
        None::<&str>,
    )?)?;
    menu.append(&MenuItem::with_id(app, QUIT_ID, lang.quit(), true, None::<&str>)?)?;
    Ok(menu)
}

fn input_id(display: &DisplayId, input: u8) -> String {
    format!("{INPUT_PREFIX}{input}|{display}")
}

fn parse_input_id(id: &str) -> Option<(DisplayId, u8)> {
    let (input, display) = id.strip_prefix(INPUT_PREFIX)?.split_once('|')?;
    Some((DisplayId(display.to_string()), input.parse().ok()?))
}

fn open_in_default_app(path: &std::path::Path) {
    #[cfg(target_os = "macos")]
    let opener = "open";
    #[cfg(windows)]
    let opener = "notepad";
    #[cfg(not(any(target_os = "macos", windows)))]
    let opener = "xdg-open";
    if let Err(e) = std::process::Command::new(opener).arg(path).spawn() {
        debug!("cannot open {}: {e}", path.display());
    }
}

/// Placeholder for the settings window: created only when asked for, and
/// closing it destroys the webview, so it costs nothing while closed.
#[allow(dead_code)]
pub fn open_settings(app: &AppHandle) -> tauri::Result<()> {
    if let Some(window) = app.get_webview_window("settings") {
        return window.set_focus();
    }
    tauri::WebviewWindowBuilder::new(app, "settings", tauri::WebviewUrl::App("index.html".into()))
        .title("DisplaySwitch")
        .inner_size(480.0, 360.0)
        .build()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_ids_round_trip() {
        let display = DisplayId("DEL-427A-0012ABCD#2".into());
        assert_eq!(parse_input_id(&input_id(&display, 27)), Some((display, 27)));
        assert_eq!(parse_input_id("quit"), None);
        assert_eq!(parse_input_id("input|x|A"), None);
    }
}
