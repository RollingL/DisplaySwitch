//! The menu bar / system tray side of the app.

use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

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
    // Until the first model arrives the menu has only its fixed items.
    let (menu, _) = build_menu(app, lang, &[], &[])?;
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
pub struct TrayUi {
    app: AppHandle,
    lang: Lang,
    /// The model as last rendered, for the settings page.
    model: Arc<Mutex<MenuModel>>,
    shown: Arc<Mutex<Shown>>,
}

/// What the tray is showing now.
#[derive(Default)]
struct Shown {
    /// The lines of the menu in place, above its fixed last items.
    lines: Option<Vec<Line>>,
    /// Its input items, in order, to tick and untick in place.
    inputs: Vec<CheckMenuItem<Wry>>,
    error: Option<String>,
}

impl TrayUi {
    pub fn new(app: AppHandle, lang: Lang, model: Arc<Mutex<MenuModel>>) -> Self {
        TrayUi {
            app,
            lang,
            model,
            shown: Arc::default(),
        }
    }
}

impl Ui for TrayUi {
    fn render(&self, model: &MenuModel) {
        *self.model.lock().unwrap_or_else(|p| p.into_inner()) = model.clone();
        crate::settings::notify_model_changed(&self.app);
        let (app, lang, model, shown) = (self.app.clone(), self.lang, model.clone(), self.shown.clone());
        let _ = self.app.run_on_main_thread(move || {
            let mut shown = shown.lock().unwrap_or_else(|p| p.into_inner());
            if let Err(e) = apply(&app, lang, &model, &mut shown) {
                debug!("cannot update tray: {e}");
            }
        });
    }
}

/// One line of the menu above its fixed last items.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Line {
    /// Greyed-out text: a display's name, a notice, an error.
    Label(String),
    /// An input that can be chosen. Whether it is ticked is not part of the
    /// line: that changes without the menu changing shape.
    Input {
        id: String,
        name: String,
    },
    /// "Choose the display to control…", which opens the settings.
    Choose,
    Separator,
}

/// The menu a model calls for: its lines, and which inputs are ticked.
///
/// Keeping the ticks apart is what lets a menu that is open stay open. The
/// displays are read when the tray icon is pressed, and the answer arrives a
/// moment after the menu has popped up. If only the ticks differ, they are
/// changed in place; replacing the whole menu would close it under the
/// pointer, which showed as the menu flashing and vanishing.
fn layout(lang: Lang, model: &MenuModel) -> (Vec<Line>, Vec<bool>) {
    let mut lines = Vec::new();
    let mut ticks = Vec::new();
    for display in &model.displays {
        lines.push(Line::Label(display.name.clone()));
        if display.loading {
            lines.push(Line::Label(lang.reading_inputs().into()));
        }
        for input in &display.inputs {
            lines.push(Line::Input {
                id: input_id(&display.id, input.value),
                name: input.name.clone(),
            });
            ticks.push(input.current);
        }
        lines.push(Line::Separator);
    }
    if model.needs_choice {
        // Several displays and none chosen: nothing is touched until the
        // user says which to control.
        lines.push(Line::Choose);
        lines.push(Line::Separator);
    } else if model.displays.is_empty() && model.error.is_none() {
        lines.push(Line::Label(lang.no_display_found().into()));
        lines.push(Line::Separator);
    }
    if let Some(error) = &model.error {
        lines.push(Line::Label(format!("⚠ {error}")));
        lines.push(Line::Separator);
    }
    (lines, ticks)
}

fn apply(app: &AppHandle, lang: Lang, model: &MenuModel, shown: &mut Shown) -> tauri::Result<()> {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return Ok(());
    };
    let (lines, ticks) = layout(lang, model);
    if shown.lines.as_ref() == Some(&lines) {
        for (item, ticked) in shown.inputs.iter().zip(ticks) {
            item.set_checked(ticked)?;
        }
        debug!("tray: ticks updated in place");
    } else {
        let (menu, inputs) = build_menu(app, lang, &lines, &ticks)?;
        tray.set_menu(Some(menu))?;
        debug!("tray: menu rebuilt ({} lines)", lines.len());
        shown.lines = Some(lines);
        shown.inputs = inputs;
    }
    if shown.error != model.error {
        // A failure must be visible without opening the menu. The title is
        // a macOS feature; other platforms only get the tooltip.
        let _ = tray.set_title(model.error.as_ref().map(|_| "⚠"));
        tray.set_tooltip(Some(model.error.as_deref().unwrap_or("DisplaySwitch")))?;
        shown.error = model.error.clone();
    }
    Ok(())
}

/// Builds the menu, and returns its input items so that they can be ticked
/// later without rebuilding it.
fn build_menu(
    app: &AppHandle,
    lang: Lang,
    lines: &[Line],
    ticks: &[bool],
) -> tauri::Result<(Menu<Wry>, Vec<CheckMenuItem<Wry>>)> {
    let menu = Menu::new(app)?;
    let mut inputs = Vec::new();
    for line in lines {
        match line {
            Line::Label(text) => menu.append(&MenuItem::new(app, text, false, None::<&str>)?)?,
            Line::Input { id, name } => {
                let ticked = ticks.get(inputs.len()).copied().unwrap_or(false);
                let item = CheckMenuItem::with_id(app, id, name, true, ticked, None::<&str>)?;
                menu.append(&item)?;
                inputs.push(item);
            }
            Line::Choose => menu.append(&MenuItem::with_id(
                app,
                CHOOSE_ID,
                lang.choose_displays(),
                true,
                None::<&str>,
            )?)?,
            Line::Separator => menu.append(&PredefinedMenuItem::separator(app)?)?,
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
    Ok((menu, inputs))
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

    fn model(current: u8, names: [&str; 2]) -> MenuModel {
        use crate::controller::{DisplayMenu, InputItem};
        let input = |value: u8, name: &str| InputItem {
            value,
            name: name.into(),
            current: value == current,
        };
        MenuModel {
            displays: vec![DisplayMenu {
                id: DisplayId("A".into()),
                name: "Display A".into(),
                loading: false,
                inputs: vec![input(15, names[0]), input(17, names[1])],
                reported: vec![],
                custom: false,
            }],
            ..MenuModel::default()
        }
    }

    #[test]
    fn a_change_of_current_input_does_not_change_the_menus_shape() {
        // The read that follows a press on the tray icon usually changes
        // nothing but which input is ticked. The lines must come out equal,
        // so that the open menu is ticked in place instead of replaced.
        let (before, ticks_before) = layout(Lang::En, &model(17, ["DisplayPort 1", "HDMI 1"]));
        let (after, ticks_after) = layout(Lang::En, &model(15, ["DisplayPort 1", "HDMI 1"]));
        assert_eq!(before, after);
        assert_eq!(ticks_before, [false, true]);
        assert_eq!(ticks_after, [true, false]);
        // One tick per input line, in the same order.
        let inputs = before.iter().filter(|line| matches!(line, Line::Input { .. })).count();
        assert_eq!(inputs, ticks_before.len());
    }

    #[test]
    fn anything_else_that_shows_changes_the_shape() {
        let base = model(17, ["DisplayPort 1", "HDMI 1"]);
        let lines = |m: &MenuModel| layout(Lang::En, m).0;

        let renamed = model(17, ["PC", "Mac mini"]);
        assert_ne!(lines(&base), lines(&renamed));

        let mut failed = base.clone();
        failed.error = Some("Could not switch".into());
        assert_ne!(lines(&base), lines(&failed));

        let mut loading = base.clone();
        loading.displays[0].loading = true;
        assert_ne!(lines(&base), lines(&loading));

        let mut gone = base.clone();
        gone.displays.clear();
        assert_eq!(
            lines(&gone),
            [Line::Label("No DDC/CI display found".into()), Line::Separator]
        );
        gone.needs_choice = true;
        assert_eq!(lines(&gone), [Line::Choose, Line::Separator]);
    }

    #[test]
    fn input_ids_round_trip() {
        let display = DisplayId("DEL-427A-0012ABCD#2".into());
        assert_eq!(parse_input_id(&input_id(&display, 27)), Some((display, 27)));
        assert_eq!(parse_input_id("quit"), None);
        assert_eq!(parse_input_id("input|x|A"), None);
    }
}
