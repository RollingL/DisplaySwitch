use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ddc_core::mock::Mock;
use ddc_core::{DisplayId, Error, Manager, Request, WorkerConfig};

use super::*;
use crate::config::{Action, Config, DisplayConfig, Hotkey, InputEntry};
use crate::i18n::Lang;

const CAPS: &str = "(prot(monitor)vcp(10 60(1B 0F 11 ) D6(01 04))mccs_ver(2.1))";

struct Recorder(Arc<Mutex<Vec<MenuModel>>>);

impl Ui for Recorder {
    fn render(&self, model: &MenuModel) {
        self.0.lock().unwrap().push(model.clone());
    }
}

struct Rig {
    controller: Controller,
    rx: Receiver<Event>,
    mock: Arc<Mock>,
    renders: Arc<Mutex<Vec<MenuModel>>>,
}

impl Rig {
    /// A display "A" on HDMI 1 (reading 0x1111, as a Dell does).
    fn new(config: Config, cache_path: Option<PathBuf>) -> Rig {
        Rig::with_displays(config, cache_path, &["A"])
    }

    fn with_displays(config: Config, cache_path: Option<PathBuf>, displays: &[&str]) -> Rig {
        let mock = Arc::new(Mock::default());
        for display in displays {
            mock.add_display(display);
        }
        mock.values.lock().unwrap().insert(0x60, 0x1111);
        *mock.capabilities.lock().unwrap() = CAPS.into();
        let worker_config = WorkerConfig {
            min_interval: Duration::ZERO,
            settle_after_write: Duration::ZERO,
            retry_backoff: Duration::from_millis(1),
            max_attempts: 3,
            ..WorkerConfig::default()
        };
        let manager = Manager::new(mock.clone(), worker_config);
        let (tx, rx) = mpsc::channel();
        let renders = Arc::new(Mutex::new(Vec::new()));
        let ui = Box::new(Recorder(renders.clone()));
        let controller = Controller::new(Ok(manager), config, Lang::En, None, cache_path, tx, ui);
        Rig {
            controller,
            rx,
            mock,
            renders,
        }
    }

    /// Three displays like the ones on the Windows test machine: an HP that
    /// reads an input it does not list, a BenQ on DisplayPort 1, and a Dell
    /// showing the other computer.
    fn three(config: Config) -> Rig {
        let rig = Rig::with_displays(config, None, &["HP", "BENQ", "DELL"]);
        rig.mock.set_value("HP", 0x60, 0x0010);
        rig.mock.set_value("BENQ", 0x60, 0x000F);
        rig.mock.set_value("DELL", 0x60, 0x0F11);
        rig
    }

    /// Handles an event and everything the workers report back because of it.
    fn send(&mut self, event: Event) {
        self.controller.handle(event);
        while let Ok(event) = self.rx.recv_timeout(Duration::from_millis(150)) {
            self.controller.handle(event);
        }
    }

    fn control(&mut self, displays: &[&str]) {
        self.send(Event::SetConfig {
            hotkeys: self.controller.config.hotkeys.clone(),
            controlled: Some(displays.iter().map(|d| d.to_string()).collect()),
            displays: self.controller.config.displays.clone(),
        });
    }

    fn writes(&self) -> Vec<(u8, u16)> {
        self.mock
            .requests()
            .into_iter()
            .filter_map(|r| match r {
                Request::SetVcp { code, value } => Some((code, value)),
                _ => None,
            })
            .collect()
    }

    /// Which display was switched to what, in order.
    fn switches(&self) -> Vec<(String, u16)> {
        let calls = self.mock.calls.lock().unwrap();
        calls
            .iter()
            .filter_map(|call| match call.request {
                Request::SetVcp { code: 0x60, value } => Some((call.display.0.clone(), value)),
                _ => None,
            })
            .collect()
    }

    /// Displays that received any command at all.
    fn touched(&self) -> Vec<String> {
        let calls = self.mock.calls.lock().unwrap();
        let mut ids: Vec<String> = calls.iter().map(|call| call.display.0.clone()).collect();
        ids.sort();
        ids.dedup();
        ids
    }

    fn current(&self) -> Vec<String> {
        let model = self.controller.model();
        model.displays[0]
            .inputs
            .iter()
            .filter(|i| i.current)
            .map(|i| i.name.clone())
            .collect()
    }

    fn reads(&self) -> usize {
        let requests = self.mock.requests();
        requests.iter().filter(|r| **r == Request::GetVcp(0x60)).count()
    }
}

fn hotkey() -> Event {
    Event::Hotkey {
        binding: 0,
        at: Instant::now(),
    }
}

fn select(display: &str, input: u8) -> Event {
    Event::Select {
        display: DisplayId(display.into()),
        input,
    }
}

fn binding(display: Option<&str>, action: Action) -> Config {
    Config {
        hotkeys: vec![Hotkey {
            shortcut: "x".into(),
            display: display.map(str::to_string),
            action,
        }],
        ..Config::default()
    }
}

fn temp_file(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("displayswitch-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir.join("capabilities.json")
}

#[test]
fn refresh_lists_advertised_inputs_and_marks_the_current_one() {
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);

    let model = rig.controller.model();
    assert_eq!(model.error, None);
    assert!(!model.needs_choice);
    assert_eq!(model.displays.len(), 1);
    assert!(!model.displays[0].loading && !model.displays[0].custom);
    let names: Vec<&str> = model.displays[0].inputs.iter().map(|i| i.name.as_str()).collect();
    assert_eq!(names, ["USB-C", "DisplayPort 1", "HDMI 1"]);
    assert_eq!(rig.current(), ["HDMI 1"]);
    assert_eq!(rig.renders.lock().unwrap().last(), Some(&model));
    assert!(rig.writes().is_empty());
}

#[test]
fn refresh_is_throttled_and_only_rerenders_on_change() {
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);
    let renders = rig.renders.lock().unwrap().len();
    rig.send(Event::Refresh);
    rig.send(Event::Refresh);
    assert_eq!(rig.reads(), 1);
    assert_eq!(rig.renders.lock().unwrap().len(), renders);
}

#[test]
fn capabilities_are_cached_on_disk_across_launches() {
    let path = temp_file("caps-cache");
    let mut first = Rig::new(Config::default(), Some(path.clone()));
    first.send(Event::Refresh);
    assert!(first.mock.requests().contains(&Request::Capabilities));
    assert!(path.exists());

    let mut second = Rig::new(Config::default(), Some(path));
    second.send(Event::Refresh);
    assert!(!second.mock.requests().contains(&Request::Capabilities));
    assert_eq!(second.controller.model(), first.controller.model());
}

#[test]
fn unreadable_capabilities_fall_back_to_the_configured_inputs() {
    let config = Config {
        fallback_inputs: Some(vec![InputEntry {
            value: 17,
            name: "Mac".into(),
        }]),
        ..Config::default()
    };
    let mut rig = Rig::new(config, None);
    *rig.mock.capabilities.lock().unwrap() = "garbage".into();
    rig.send(Event::Refresh);
    let model = rig.controller.model();
    assert_eq!(model.displays[0].inputs.len(), 1);
    assert_eq!(model.displays[0].inputs[0].name, "Mac");
}

#[test]
fn choosing_an_input_writes_it_once_and_moves_the_check_mark() {
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);
    let renders = rig.renders.lock().unwrap().len();
    rig.send(select("A", 15));
    assert_eq!(rig.writes(), [(0x60, 15)]);
    assert_eq!(rig.current(), ["DisplayPort 1"]);
    assert_eq!(rig.controller.model().error, None);

    // Clicking it again, however often, sends nothing: the display would
    // only blank and resync. The menu is still redrawn, because the native
    // item has flipped its own check mark.
    rig.send(select("A", 15));
    rig.send(select("A", 15));
    assert_eq!(rig.writes(), [(0x60, 15)]);
    assert_eq!(rig.renders.lock().unwrap().len(), renders + 3);
    assert_eq!(rig.current(), ["DisplayPort 1"]);
}

#[test]
fn old_knowledge_does_not_suppress_a_switch() {
    // The other computer may have switched the display since it was last read.
    let mut rig = Rig::new(binding(None, Action::Switch { input: 17 }), None);
    rig.send(Event::Refresh);
    assert_eq!(rig.current(), ["HDMI 1"]);
    rig.send(hotkey());
    assert!(rig.writes().is_empty());

    rig.controller.age_knowledge();
    rig.send(hotkey());
    assert_eq!(rig.writes(), [(0x60, 17)]);
}

#[test]
fn hotkey_toggles_between_the_configured_inputs() {
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);

    rig.send(hotkey());
    assert_eq!(rig.writes(), [(0x60, 15)]);
    assert_eq!(rig.current(), ["DisplayPort 1"]);

    // Pressed again straight away: the display is busy switching, so the
    // toggle goes by what was just written instead of asking.
    rig.send(hotkey());
    assert_eq!(rig.writes(), [(0x60, 15), (0x60, 17)]);
    assert_eq!(rig.current(), ["HDMI 1"]);
    assert_eq!(rig.reads(), 1);
}

#[test]
fn toggle_reads_the_display_when_its_knowledge_is_old() {
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);
    // Meanwhile the display was switched from the other computer.
    rig.mock.set_value("A", 0x60, 0x110F);
    rig.controller.age_knowledge();
    rig.send(hotkey());
    assert_eq!(rig.reads(), 2);
    assert_eq!(rig.writes(), [(0x60, 17)]);
}

#[test]
fn hotkey_reaches_the_worker_quickly_even_before_the_first_refresh() {
    let mut rig = Rig::new(Config::default(), None);
    rig.send(hotkey());
    assert_eq!(rig.writes(), [(0x60, 15)]);
    let latency = rig.controller.last_latency.expect("start was reported");
    assert!(latency < Duration::from_millis(100), "{latency:?}");
}

#[test]
fn toggle_with_no_list_cycles_through_what_the_display_offers() {
    let mut rig = Rig::new(binding(None, Action::Toggle { inputs: vec![] }), None);
    rig.send(Event::Refresh);
    rig.send(hotkey());
    // Advertised order is USB-C, DP 1, HDMI 1; after HDMI 1 comes USB-C.
    assert_eq!(rig.writes(), [(0x60, 27)]);
}

#[test]
fn toggle_leaves_a_display_on_some_other_input_alone() {
    let mut rig = Rig::new(Config::default(), None);
    rig.mock.set_value("A", 0x60, 27);
    rig.send(Event::Refresh);
    rig.send(hotkey());
    assert!(rig.writes().is_empty());
    let error = rig.controller.model().error.expect("the user is told why");
    assert!(error.starts_with("A is on USB-C"), "{error}");
}

#[test]
fn switch_hotkey_goes_straight_to_its_input_on_the_named_display_only() {
    let mut rig = Rig::new(binding(Some("A"), Action::Switch { input: 27 }), None);
    rig.send(Event::Refresh);
    rig.send(hotkey());
    assert_eq!(rig.writes(), [(0x60, 27)]);
    assert!(rig.controller.last_latency.unwrap() < Duration::from_millis(100));

    let mut other = Rig::new(binding(Some("B"), Action::Switch { input: 27 }), None);
    other.send(Event::Refresh);
    other.send(hotkey());
    assert!(other.writes().is_empty());
    assert_eq!(other.controller.model().error.as_deref(), Some("No display to switch"));
}

#[test]
fn failed_switch_is_shown_until_one_succeeds() {
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);
    rig.mock.fail_next([Error::UnsupportedVcp(0x60)]);
    rig.send(select("A", 15));
    let error = rig.controller.model().error.expect("error is shown");
    assert!(error.starts_with("Could not switch A to DisplayPort 1"), "{error}");
    assert_eq!(rig.current(), ["HDMI 1"]);
    assert_eq!(
        rig.renders.lock().unwrap().last().unwrap().error.as_deref(),
        Some(error.as_str())
    );

    // Opening the menu again does not hide it.
    rig.controller.last_refresh = None;
    rig.send(Event::Refresh);
    assert!(rig.controller.model().error.is_some());

    rig.send(select("A", 15));
    assert_eq!(rig.controller.model().error, None);
    assert_eq!(rig.current(), ["DisplayPort 1"]);
}

#[test]
fn transport_errors_are_retried_before_the_user_hears_about_them() {
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);
    let io = Error::Io { op: "test", code: 1 };
    rig.mock.fail_next([io.clone(), io]);
    rig.send(select("A", 15));
    assert_eq!(rig.controller.model().error, None);
    assert_eq!(rig.current(), ["DisplayPort 1"]);
}

#[test]
fn a_display_busy_switching_keeps_its_check_mark() {
    // After a switch a real display fails reads for a couple of seconds, and
    // may report the old input for a moment longer.
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);
    rig.send(select("A", 15));

    let busy = Error::Io {
        op: "GetVCPFeatureAndVCPFeatureReply",
        code: 0xC026_2589,
    };
    rig.mock.fail_next([busy.clone(), busy.clone(), busy]);
    rig.controller.last_refresh = None;
    rig.send(Event::Refresh);
    assert_eq!(rig.current(), ["DisplayPort 1"]);
    assert_eq!(rig.controller.model().error, None);

    rig.mock.set_value("A", 0x60, 0x1111);
    rig.controller.last_refresh = None;
    rig.send(Event::Refresh);
    assert_eq!(rig.current(), ["DisplayPort 1"]);

    // Once the write is no longer fresh, what the display says counts again.
    rig.controller.age_knowledge();
    rig.send(Event::Refresh);
    assert_eq!(rig.current(), ["HDMI 1"]);
}

#[test]
fn a_failed_refresh_keeps_what_was_known() {
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);
    rig.controller.age_knowledge();
    let io = Error::Io { op: "test", code: 1 };
    rig.mock.fail_next([io.clone(), io.clone(), io]);
    rig.send(Event::Refresh);
    assert_eq!(rig.current(), ["HDMI 1"]);
    assert_eq!(rig.controller.model().error, None);
}

#[test]
fn toggle_goes_by_the_last_known_input_if_the_display_does_not_answer() {
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);
    rig.controller.age_knowledge();
    let io = Error::Io { op: "test", code: 1 };
    rig.mock.fail_next([io.clone(), io.clone(), io]);
    rig.send(hotkey());
    assert_eq!(rig.writes(), [(0x60, 15)]);
    assert_eq!(rig.controller.model().error, None);
}

#[test]
fn toggle_reports_a_display_that_never_answered() {
    let mut rig = Rig::new(Config::default(), None);
    let io = Error::Io { op: "test", code: 1 };
    rig.mock.fail_next([io.clone(), io.clone(), io]);
    rig.send(hotkey());
    assert!(rig.writes().is_empty());
    let error = rig.controller.model().error.unwrap();
    assert!(error.starts_with("Could not read the current input of A"), "{error}");
}

#[test]
fn a_display_that_disappears_leaves_the_menu() {
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);
    rig.mock.displays.lock().unwrap().clear();
    rig.controller.last_refresh = None;
    rig.send(Event::Refresh);
    assert_eq!(rig.controller.model(), MenuModel::default());
}

#[test]
fn several_displays_are_left_alone_until_one_is_chosen() {
    let mut rig = Rig::three(Config::default());
    rig.send(Event::Refresh);
    rig.send(hotkey());
    rig.send(select("BENQ", 17));

    let model = rig.controller.model();
    assert!(model.needs_choice);
    assert!(model.displays.is_empty());
    let available: Vec<&str> = model.available.iter().map(|d| d.id.0.as_str()).collect();
    assert_eq!(available, ["HP", "BENQ", "DELL"]);
    assert_eq!(model.error.as_deref(), Some("Choose the display to control…"));
    // Not one command reached any of them, the stray menu click included.
    assert!(rig.touched().is_empty());
}

#[test]
fn only_the_chosen_display_is_read_and_switched() {
    let mut rig = Rig::three(Config::default());
    rig.control(&["DELL"]);

    let model = rig.controller.model();
    assert!(!model.needs_choice);
    assert_eq!(model.displays.len(), 1);
    assert_eq!(model.displays[0].id.0, "DELL");
    assert_eq!(model.available.len(), 3);
    assert_eq!(rig.current(), ["HDMI 1"]);

    rig.send(hotkey());
    assert_eq!(rig.switches(), [("DELL".to_string(), 15)]);
    rig.controller.last_refresh = None;
    rig.send(Event::Refresh);
    assert_eq!(rig.touched(), ["DELL"]);
}

#[test]
fn a_hotkey_without_a_display_acts_on_every_controlled_display() {
    let mut rig = Rig::three(binding(None, Action::Switch { input: 17 }));
    rig.control(&["BENQ", "DELL"]);
    rig.controller.age_knowledge();
    rig.send(hotkey());
    let mut switches = rig.switches();
    switches.sort();
    assert_eq!(switches, [("BENQ".to_string(), 17), ("DELL".to_string(), 17)]);
    assert!(!rig.touched().contains(&"HP".to_string()));
}

#[test]
fn a_config_whose_hotkey_names_a_display_controls_that_display() {
    let mut rig = Rig::three(binding(Some("DELL"), Action::Toggle { inputs: vec![15, 17] }));
    rig.send(Event::Refresh);
    assert!(!rig.controller.model().needs_choice);
    rig.send(hotkey());
    assert_eq!(rig.switches(), [("DELL".to_string(), 15)]);
    assert_eq!(rig.touched(), ["DELL"]);
}

#[test]
fn an_input_the_display_does_not_list_is_still_shown() {
    // The HP reads 16 but lists only 1, 15 and 17.
    let mut rig = Rig::three(Config::default());
    *rig.mock.capabilities.lock().unwrap() = "(vcp(60(01 0F 11)))".into();
    rig.control(&["HP"]);
    let inputs = &rig.controller.model().displays[0].inputs;
    let shown: Vec<(&str, bool)> = inputs.iter().map(|i| (i.name.as_str(), i.current)).collect();
    assert_eq!(
        shown,
        [
            ("VGA 1", false),
            ("DisplayPort 1", false),
            ("HDMI 1", false),
            ("DisplayPort 2", true)
        ]
    );
    // And a toggle between 15 and 17 does not touch it.
    rig.send(hotkey());
    assert!(rig.switches().is_empty());
}

#[test]
fn a_configured_input_list_replaces_and_renames_the_displays_own() {
    let mut rig = Rig::three(binding(None, Action::Toggle { inputs: vec![] }));
    let entry = |value, name: &str| InputEntry {
        value,
        name: name.into(),
    };
    let inputs = Some(vec![entry(16, "PC"), entry(17, "Mac mini")]);
    rig.send(Event::SetConfig {
        hotkeys: rig.controller.config.hotkeys.clone(),
        controlled: Some(vec!["HP".into()]),
        displays: BTreeMap::from([("HP".to_string(), DisplayConfig { name: None, inputs })]),
    });

    let display = &rig.controller.model().displays[0];
    assert!(display.custom);
    let shown: Vec<(&str, bool)> = display.inputs.iter().map(|i| (i.name.as_str(), i.current)).collect();
    assert_eq!(shown, [("PC", true), ("Mac mini", false)]);
    // What the display itself reports stays available to the settings page.
    assert_eq!(display.reported.len(), 3);

    // A toggle with no list of its own cycles through the configured inputs.
    rig.send(hotkey());
    assert_eq!(rig.switches(), [("HP".to_string(), 17)]);
    assert_eq!(rig.current(), ["Mac mini"]);
}

#[test]
fn capabilities_are_read_one_display_at_a_time() {
    let mut rig = Rig::three(Config::default());
    rig.mock.set_delay(Duration::from_millis(20));
    rig.control(&["HP", "BENQ", "DELL"]);
    let calls = rig.mock.calls.lock().unwrap();
    let reads: Vec<_> = calls.iter().filter(|c| c.request == Request::Capabilities).collect();
    assert_eq!(reads.len(), 3);
    assert!(reads.windows(2).all(|pair| pair[1].start >= pair[0].end));
}

#[test]
fn slow_capabilities_read_does_not_starve_the_first_refresh_or_hotkey() {
    // Reading capabilities takes about as long as a request may wait. If it
    // were queued first, the requests behind it would expire unanswered.
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);
    assert_eq!(rig.mock.requests(), [Request::GetVcp(0x60), Request::Capabilities]);

    let mut cold = Rig::new(Config::default(), None);
    cold.send(hotkey());
    let set = Request::SetVcp { code: 0x60, value: 15 };
    assert_eq!(
        cold.mock.requests(),
        [Request::GetVcp(0x60), set, Request::Capabilities]
    );
    assert!(!cold.controller.model().displays[0].loading);
}

#[test]
fn edited_settings_take_effect_at_once() {
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);
    let set_hotkeys = |hotkeys| Event::SetConfig {
        hotkeys,
        controlled: Some(vec!["A".into()]),
        displays: BTreeMap::new(),
    };
    rig.send(set_hotkeys(binding(None, Action::Switch { input: 27 }).hotkeys));
    rig.send(hotkey());
    assert_eq!(rig.writes(), [(0x60, 27)]);

    // A press for a binding that no longer exists does nothing.
    rig.send(set_hotkeys(Vec::new()));
    rig.send(hotkey());
    assert_eq!(rig.writes(), [(0x60, 27)]);

    // A display that is no longer controlled leaves the menu.
    rig.control(&[]);
    assert!(rig.controller.model().displays.is_empty());
    rig.send(select("A", 15));
    assert_eq!(rig.writes(), [(0x60, 27)]);
}

#[test]
fn missing_backend_is_reported_in_the_menu() {
    let (tx, _rx) = mpsc::channel();
    let renders = Arc::new(Mutex::new(Vec::new()));
    let ui = Box::new(Recorder(renders.clone()));
    let mut controller = Controller::new(
        Err(Error::UnsupportedPlatform),
        Config::default(),
        Lang::En,
        None,
        None,
        tx,
        ui,
    );
    controller.handle(Event::Refresh);
    controller.handle(hotkey());
    let error = controller.model().error.unwrap();
    assert!(error.starts_with("DDC/CI is unavailable"), "{error}");
    assert_eq!(renders.lock().unwrap().last().unwrap().error, Some(error));
}

#[test]
fn startup_problems_are_shown() {
    let (tx, _rx) = mpsc::channel();
    let ui = Box::new(Recorder(Arc::default()));
    let controller = Controller::new(
        Err(Error::UnsupportedPlatform),
        Config::default(),
        Lang::En,
        Some("config.json is not valid".into()),
        None,
        tx,
        ui,
    );
    assert_eq!(controller.model().error.as_deref(), Some("config.json is not valid"));
}

#[test]
fn errors_follow_the_chosen_language() {
    let (tx, _rx) = mpsc::channel();
    let ui = Box::new(Recorder(Arc::default()));
    let mut controller = Controller::new(
        Err(Error::UnsupportedPlatform),
        Config::default(),
        Lang::Zh,
        None,
        None,
        tx,
        ui,
    );
    controller.handle(Event::Refresh);
    let error = controller.model().error.unwrap();
    assert!(error.starts_with("DDC/CI 不可用："), "{error}");
}

#[test]
fn next_input_wraps_and_stays_inside_the_cycle() {
    assert_eq!(next_input(&[15, 17], 17), Some(15));
    assert_eq!(next_input(&[15, 17], 15), Some(17));
    assert_eq!(next_input(&[15, 17], 27), None);
    assert_eq!(next_input(&[15], 15), Some(15));
    assert_eq!(next_input(&[], 15), None);
}

#[test]
fn debouncer_ignores_rapid_repeats_per_binding() {
    let mut debouncer = Debouncer::new(Duration::from_millis(300), 2);
    let t0 = Instant::now();
    assert!(debouncer.accept(0, t0));
    assert!(!debouncer.accept(0, t0 + Duration::from_millis(299)));
    assert!(debouncer.accept(1, t0 + Duration::from_millis(10)));
    assert!(debouncer.accept(0, t0 + Duration::from_millis(300)));
    // The window restarts from the last accepted press, not from ignored ones.
    assert!(!debouncer.accept(0, t0 + Duration::from_millis(500)));
    assert!(!debouncer.accept(7, t0));
}

#[test]
fn debouncer_can_be_resized() {
    let mut debouncer = Debouncer::new(Duration::from_millis(300), 1);
    let t0 = Instant::now();
    assert!(!debouncer.accept(1, t0));
    debouncer.resize(2);
    assert!(debouncer.accept(1, t0));
}

#[test]
fn the_last_of_several_quick_choices_wins() {
    // On HDMI 1. DisplayPort 1 is chosen, and HDMI 1 again before the first
    // write has finished. The display must end up on HDMI 1.
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);
    rig.mock.set_delay(Duration::from_millis(80));
    rig.controller.handle(select("A", 15));
    rig.controller.handle(select("A", 17));
    rig.send(select("A", 17));
    assert_eq!(rig.writes().last(), Some(&(0x60, 17)));
    assert_eq!(rig.mock.values.lock().unwrap()[&0x60], 17);
    assert_eq!(rig.current(), ["HDMI 1"]);
    // The repeated choice of HDMI 1 was not sent twice.
    assert!(rig.writes().len() <= 2, "{:?}", rig.writes());
}

#[test]
fn a_toggle_pressed_during_a_switch_goes_by_where_the_display_is_headed() {
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);
    rig.mock.set_delay(Duration::from_millis(80));
    rig.controller.handle(select("A", 15));
    rig.send(hotkey());
    // Headed for DisplayPort 1, so the toggle means HDMI 1.
    assert_eq!(rig.writes().last(), Some(&(0x60, 17)));
    assert_eq!(rig.current(), ["HDMI 1"]);
}

/// Two displays of one model that report the same identity, on two ports.
fn twins() -> Rig {
    let rig = Rig::with_displays(binding(None, Action::Switch { input: 15 }), None, &[]);
    rig.mock.add_display_at("TWIN", Some("port-a"));
    rig.mock.add_display_at("TWIN", Some("port-b"));
    rig
}

#[test]
fn unplugging_a_twin_does_not_hand_its_commands_to_the_other() {
    let mut rig = twins();
    rig.send(Event::Refresh);
    let ids: Vec<String> = rig
        .controller
        .model()
        .available
        .iter()
        .map(|d| d.id.0.clone())
        .collect();
    assert!(
        ids[0].starts_with("TWIN@") && ids[1].starts_with("TWIN@") && ids[0] != ids[1],
        "{ids:?}"
    );
    let (first, second) = (ids[0].clone(), ids[1].clone());

    rig.control(&[&first]);
    rig.controller.age_knowledge();
    rig.send(hotkey());
    assert_eq!(rig.switches(), [(first.clone(), 15)]);

    // The chosen one is unplugged. The one that is left must not inherit it.
    rig.mock.displays.lock().unwrap().remove(0);
    rig.controller.age_knowledge();
    rig.send(Event::Refresh);
    rig.send(hotkey());
    assert!(rig.controller.model().displays.is_empty());
    assert_eq!(rig.switches(), [(first.clone(), 15)]);
    assert!(!rig.touched().contains(&second) && !rig.touched().contains(&"TWIN".to_string()));
}

#[test]
fn a_chosen_twin_stays_chosen_when_the_other_is_unplugged() {
    let mut rig = twins();
    rig.send(Event::Refresh);
    let first = rig.controller.model().available[0].id.0.clone();
    rig.control(&[&first]);

    rig.mock.displays.lock().unwrap().remove(1);
    rig.controller.age_knowledge();
    rig.send(Event::Refresh);
    let model = rig.controller.model();
    assert_eq!(model.displays.len(), 1);
    assert_eq!(model.displays[0].id.0, first);
    rig.send(hotkey());
    assert_eq!(rig.switches(), [(first, 15)]);
}

#[test]
fn twins_that_cannot_be_told_apart_are_never_controlled() {
    let mut rig = Rig::with_displays(binding(None, Action::Switch { input: 15 }), None, &["TWIN", "TWIN"]);
    rig.send(Event::Refresh);
    let model = rig.controller.model();
    assert!(model.available.iter().all(|d| d.ambiguous));
    let error = model.error.expect("the user is told");
    assert!(error.starts_with("Two TWIN displays cannot be told apart"), "{error}");

    // Not by choosing them, not by a hotkey, not by a stray menu click.
    rig.control(&["TWIN#1", "TWIN#2", "TWIN"]);
    rig.send(hotkey());
    rig.send(select("TWIN#1", 15));
    assert!(rig.controller.model().displays.is_empty());
    assert!(rig.touched().is_empty());
}

#[test]
fn a_display_that_stops_answering_is_not_assumed_to_be_where_it_was() {
    // Seen on HDMI 1 a moment ago. Then a read fails: the display is busy
    // changing input, because the other computer switched it. Choosing
    // HDMI 1 now must be sent, not waved away as "already there".
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);
    assert_eq!(rig.current(), ["HDMI 1"]);
    let busy = Error::Io {
        op: "GetVCPFeatureAndVCPFeatureReply",
        code: 0xC026_2589,
    };
    rig.mock.fail_next([busy.clone(), busy.clone(), busy]);
    rig.controller.last_refresh = None;
    rig.send(Event::Refresh);
    // The menu keeps its last known mark rather than going blank...
    assert_eq!(rig.current(), ["HDMI 1"]);
    // ...but that mark is no longer taken as fact.
    rig.send(select("A", 17));
    assert_eq!(rig.writes(), [(0x60, 17)]);
}
