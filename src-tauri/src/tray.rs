//! The menu bar / system tray side of the app.

use std::path::PathBuf;
use std::sync::mpsc::Sender;

use ddc_core::DisplayId;
use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Wry};

use crate::controller::{Event, MenuModel, Ui};
use crate::debug;
use crate::i18n::Lang;

const TRAY_ID: &str = "main";
const QUIT_ID: &str = "quit";
const CONFIG_ID: &str = "config";
const SETTINGS_ID: &str = "settings";
const CHOOSE_ID: &str = "choose";
const INPUT_PREFIX: &str = "input|";

pub fn create(app: &AppHandle, lang: Lang, tx: Sender<Event>, config_path: PathBuf) -> tauri::Result<()> {
    let menu = build_menu(app, lang, None)?;
    // macOS tints a template image to suit the menu bar. Elsewhere the tray
    // can be dark or light, so the icon carries its own colour.
    #[cfg(target_os = "macos")]
    let builder =
        TrayIconBuilder::with_id(TRAY_ID).icon_templated(Image::from_bytes(include_bytes!("../icons/tray.png"))?);
    #[cfg(not(target_os = "macos"))]
    let builder = {
        let scale = app.primary_monitor().ok().flatten().map_or(1.0, |m| m.scale_factor());
        TrayIconBuilder::with_id(TRAY_ID).icon(Image::from_bytes(tray_icon_for_scale(scale))?)
    };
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
            } else if id == SETTINGS_ID || id == CHOOSE_ID {
                crate::settings::open_later(app);
            } else if id == CONFIG_ID {
                open_in_default_app(&config_path);
            } else if let Some((display, input)) = parse_input_id(id) {
                let _ = menu_tx.send(Event::Select { display, input });
            }
        })
        .on_tray_icon_event(move |_tray, event| {
            // Pressing the icon means the menu is about to be looked at:
            // bring it up to date. This replaces polling. Pointer movement
            // is not a reason to read the displays: on Windows it reports
            // constantly while the pointer is anywhere over the tray icon.
            let pressed = matches!(
                event,
                TrayIconEvent::Click {
                    button_state: MouseButtonState::Down,
                    ..
                }
            );
            // On macOS the pointer reaching the icon is reported once, early
            // enough for the menu to be fresh by the time it opens.
            let arrived = cfg!(target_os = "macos") && matches!(event, TrayIconEvent::Enter { .. });
            if pressed || arrived {
                let _ = tray_tx.send(Event::Refresh);
            }
        })
        .build(app)?;
    Ok(())
}

/// Shows the controller's model in the tray. Rendering hops to the main thread.
pub struct TrayUi(pub AppHandle, pub Lang, pub std::sync::Arc<std::sync::Mutex<MenuModel>>);

impl Ui for TrayUi {
    fn render(&self, model: &MenuModel) {
        // Kept for the settings page, which offers these displays and inputs.
        *self.2.lock().unwrap_or_else(|p| p.into_inner()) = model.clone();
        crate::settings::notify_model_changed(&self.0);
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
        if model.needs_choice {
            // Several displays and none chosen: nothing is touched until
            // the user says which to control.
            menu.append(&MenuItem::with_id(
                app,
                CHOOSE_ID,
                lang.choose_displays(),
                true,
                None::<&str>,
            )?)?;
            menu.append(&separator()?)?;
        } else if model.displays.is_empty() && model.error.is_none() {
            menu.append(&label(lang.no_display_found())?)?;
            menu.append(&separator()?)?;
        }
        if let Some(error) = &model.error {
            menu.append(&label(&format!("⚠ {error}"))?)?;
            menu.append(&separator()?)?;
        }
    }
    menu.append(&settings_item(app, lang)?)?;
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

fn settings_item(app: &AppHandle, lang: Lang) -> tauri::Result<MenuItem<Wry>> {
    MenuItem::with_id(app, SETTINGS_ID, lang.settings(), true, None::<&str>)
}

/// The tray icon drawn for the size the system shows it at. A tray icon is
/// 16 points; handing over the right pixel size keeps it sharp, where a
/// larger one scaled down by the system comes out soft.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn tray_icon_for_scale(scale: f64) -> &'static [u8] {
    const ICONS: [(u32, &[u8]); 5] = [
        (16, include_bytes!("../icons/tray-windows/tray-16.png")),
        (20, include_bytes!("../icons/tray-windows/tray-20.png")),
        (24, include_bytes!("../icons/tray-windows/tray-24.png")),
        (32, include_bytes!("../icons/tray-windows/tray-32.png")),
        (48, include_bytes!("../icons/tray-windows/tray-48.png")),
    ];
    let wanted = (16.0 * scale).round() as u32;
    let fitting = ICONS.iter().find(|(size, _)| *size >= wanted);
    fitting.unwrap_or(&ICONS[ICONS.len() - 1]).1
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_matches_the_display_scale() {
        let size = |scale: f64| {
            let png = tray_icon_for_scale(scale);
            u32::from_be_bytes([png[16], png[17], png[18], png[19]])
        };
        assert_eq!(size(1.0), 16);
        assert_eq!(size(1.25), 20);
        assert_eq!(size(1.5), 24);
        assert_eq!(size(1.75), 32);
        assert_eq!(size(2.0), 32);
        assert_eq!(size(3.0), 48);
        assert_eq!(size(4.0), 48);
    }

    #[test]
    fn input_ids_round_trip() {
        let display = DisplayId("DEL-427A-0012ABCD#2".into());
        assert_eq!(parse_input_id(&input_id(&display, 27)), Some((display, 27)));
        assert_eq!(parse_input_id("quit"), None);
        assert_eq!(parse_input_id("input|x|A"), None);
    }
}
