use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ddc_core::mock::Mock;
use ddc_core::{DisplayId, Error, Manager, Request, WorkerConfig};

use super::*;
use crate::config::{Action, Config, Hotkey};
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
        let mock = Mock::with_display("A");
        mock.values.lock().unwrap().insert(0x60, 0x1111);
        *mock.capabilities.lock().unwrap() = CAPS.into();
        let worker_config = WorkerConfig {
            min_interval: Duration::ZERO,
            retry_backoff: Duration::from_millis(1),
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

    /// Handles an event and everything the workers report back because of it.
    fn send(&mut self, event: Event) {
        self.controller.handle(event);
        while let Ok(event) = self.rx.recv_timeout(Duration::from_millis(150)) {
            self.controller.handle(event);
        }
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

    fn current(&self) -> Vec<String> {
        let model = self.controller.model();
        model.displays[0]
            .inputs
            .iter()
            .filter(|i| i.current)
            .map(|i| i.name.clone())
            .collect()
    }
}

fn a() -> DisplayId {
    DisplayId("A".into())
}

fn hotkey() -> Event {
    Event::Hotkey {
        binding: 0,
        at: Instant::now(),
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
    assert_eq!(model.displays.len(), 1);
    assert!(!model.displays[0].loading);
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
    let reads = rig
        .mock
        .requests()
        .iter()
        .filter(|r| **r == Request::GetVcp(0x60))
        .count();
    assert_eq!(reads, 1);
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
        fallback_inputs: Some(vec![config::InputEntry {
            value: 15,
            name: "PC".into(),
        }]),
        ..Config::default()
    };
    let mut rig = Rig::new(config, None);
    *rig.mock.capabilities.lock().unwrap() = "garbage".into();
    rig.send(Event::Refresh);
    let model = rig.controller.model();
    assert_eq!(model.displays[0].inputs.len(), 1);
    assert_eq!(model.displays[0].inputs[0].name, "PC");
}

#[test]
fn choosing_an_input_writes_it_once_and_moves_the_check_mark() {
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);
    let renders = rig.renders.lock().unwrap().len();
    rig.send(Event::Select {
        display: a(),
        input: 15,
    });
    assert_eq!(rig.writes(), [(0x60, 15)]);
    assert_eq!(rig.current(), ["DisplayPort 1"]);
    assert_eq!(rig.controller.model().error, None);

    // Choosing the input that is already current still redraws the menu,
    // because the native item has flipped its own check mark.
    rig.send(Event::Select {
        display: a(),
        input: 15,
    });
    assert_eq!(rig.renders.lock().unwrap().len(), renders + 2);
}

#[test]
fn hotkey_toggles_between_the_configured_inputs() {
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);

    rig.send(hotkey());
    assert_eq!(rig.writes(), [(0x60, 15)]);
    assert_eq!(rig.current(), ["DisplayPort 1"]);

    // The second press reads the display again rather than trusting memory.
    rig.send(hotkey());
    assert_eq!(rig.writes(), [(0x60, 15), (0x60, 17)]);
    assert_eq!(rig.current(), ["HDMI 1"]);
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
    let config = Config {
        hotkeys: vec![Hotkey {
            shortcut: "x".into(),
            display: None,
            action: Action::Toggle { inputs: vec![] },
        }],
        ..Config::default()
    };
    let mut rig = Rig::new(config, None);
    rig.send(Event::Refresh);
    rig.send(hotkey());
    // Advertised order is USB-C, DP 1, HDMI 1; after HDMI 1 comes USB-C.
    assert_eq!(rig.writes(), [(0x60, 27)]);
}

#[test]
fn switch_hotkey_goes_straight_to_its_input_on_the_named_display_only() {
    let bind = |display: &str| Config {
        hotkeys: vec![Hotkey {
            shortcut: "x".into(),
            display: Some(display.into()),
            action: Action::Switch { input: 27 },
        }],
        ..Config::default()
    };
    let mut rig = Rig::new(bind("A"), None);
    rig.send(Event::Refresh);
    rig.send(hotkey());
    assert_eq!(rig.writes(), [(0x60, 27)]);
    assert!(rig.controller.last_latency.unwrap() < Duration::from_millis(100));

    let mut other = Rig::new(bind("B"), None);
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
    rig.send(Event::Select {
        display: a(),
        input: 15,
    });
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

    rig.send(Event::Select {
        display: a(),
        input: 15,
    });
    assert_eq!(rig.controller.model().error, None);
    assert_eq!(rig.current(), ["DisplayPort 1"]);
}

#[test]
fn transport_errors_are_retried_before_the_user_hears_about_them() {
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);
    let io = Error::Io { op: "test", code: 1 };
    rig.mock.fail_next([io.clone(), io]);
    rig.send(Event::Select {
        display: a(),
        input: 15,
    });
    assert_eq!(rig.controller.model().error, None);
    assert_eq!(rig.current(), ["DisplayPort 1"]);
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
fn next_input_wraps_and_handles_unknown_current() {
    assert_eq!(next_input(&[15, 17], 17), Some(15));
    assert_eq!(next_input(&[15, 17], 15), Some(17));
    assert_eq!(next_input(&[15, 17], 27), Some(15));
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
fn slow_capabilities_read_does_not_starve_the_first_refresh_or_hotkey() {
    // Reading capabilities takes about as long as a request may wait. If it
    // were queued first, the requests behind it would expire unanswered.
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);
    let requests = rig.mock.requests();
    assert_eq!(requests, [Request::GetVcp(0x60), Request::Capabilities]);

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
fn edited_hotkeys_take_effect_at_once() {
    let mut rig = Rig::new(Config::default(), None);
    rig.send(Event::Refresh);
    rig.send(Event::SetHotkeys(vec![Hotkey {
        shortcut: "x".into(),
        display: None,
        action: Action::Switch { input: 27 },
    }]));
    rig.send(hotkey());
    assert_eq!(rig.writes(), [(0x60, 27)]);

    // A press for a binding that no longer exists does nothing.
    rig.send(Event::SetHotkeys(Vec::new()));
    rig.send(hotkey());
    assert_eq!(rig.writes(), [(0x60, 27)]);
}

#[test]
fn debouncer_can_be_resized() {
    let mut debouncer = Debouncer::new(Duration::from_millis(300), 1);
    let t0 = Instant::now();
    assert!(!debouncer.accept(1, t0));
    debouncer.resize(2);
    assert!(debouncer.accept(1, t0));
}
