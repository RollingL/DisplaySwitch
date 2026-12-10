//! User configuration (`config.json` in the app config directory) and the
//! on-disk cache of capabilities strings.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::i18n::Lang;

/// Control+Option+Command+I on macOS, Ctrl+Alt+Shift+I elsewhere.
#[cfg(target_os = "macos")]
pub const DEFAULT_SHORTCUT: &str = "Control+Alt+Super+I";
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_SHORTCUT: &str = "Control+Alt+Shift+I";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// A hotkey pressed again within this many milliseconds is ignored.
    pub debounce_ms: u64,
    pub hotkeys: Vec<Hotkey>,
    /// Inputs offered for a display whose own list cannot be read.
    /// Omit to use the built-in list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_inputs: Option<Vec<InputEntry>>,
    /// Ids of the displays this app controls. Only these are ever read or
    /// written, appear in the menu, or answer to hotkeys. Until this is set,
    /// a display is controlled only if it is the only one there is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub controlled: Option<Vec<String>>,
    /// Per-display settings, by display id.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub displays: BTreeMap<String, DisplayConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DisplayConfig {
    /// The display's name when it was last seen, so that it can be shown
    /// while it is not connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The inputs to offer for this display, replacing the list it reports
    /// about itself. For displays whose own list is wrong or incomplete, and
    /// for giving inputs names such as "Mac mini".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inputs: Option<Vec<InputEntry>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hotkey {
    pub shortcut: String,
    /// The controlled display this hotkey acts on. Omit to act on every
    /// controlled display, which is usually just one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    #[serde(flatten)]
    pub action: Action,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    /// Switch to the input after the current one in `inputs`, wrapping
    /// around. An empty list cycles through everything the display offers.
    Toggle {
        #[serde(default)]
        inputs: Vec<u8>,
    },
    /// Switch to one fixed input.
    Switch { input: u8 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputEntry {
    pub value: u8,
    pub name: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            debounce_ms: 300,
            // DisplayPort 1 <-> HDMI 1, the usual two-computer setup.
            hotkeys: vec![Hotkey {
                shortcut: DEFAULT_SHORTCUT.into(),
                display: None,
                action: Action::Toggle { inputs: vec![15, 17] },
            }],
            fallback_inputs: None,
            controlled: None,
            displays: BTreeMap::new(),
        }
    }
}

impl Config {
    /// Whether anything in the config refers to this display id.
    pub fn mentions(&self, id: &str) -> bool {
        self.controlled.as_ref().is_some_and(|ids| ids.iter().any(|c| c == id))
            || self.hotkeys.iter().any(|hotkey| hotkey.display.as_deref() == Some(id))
            || self.displays.contains_key(id)
    }

    /// The displays to control out of `available`, and whether the user
    /// still has to choose. Nothing is controlled that the user did not
    /// pick, with one exception: a display that is the only one.
    pub fn controlled_among(&self, available: &[String]) -> (Vec<String>, bool) {
        if let Some(chosen) = &self.controlled {
            return (
                available.iter().filter(|id| chosen.contains(id)).cloned().collect(),
                false,
            );
        }
        // Configs from before displays were chosen explicitly: a hotkey
        // that names a display means that display is wanted.
        let named: Vec<&String> = self
            .hotkeys
            .iter()
            .filter_map(|hotkey| hotkey.display.as_ref())
            .collect();
        let from_hotkeys: Vec<String> = available.iter().filter(|id| named.contains(id)).cloned().collect();
        if !from_hotkeys.is_empty() {
            return (from_hotkeys, false);
        }
        match available {
            [only] => (vec![only.clone()], false),
            [] => (Vec::new(), false),
            _ => (Vec::new(), true),
        }
    }
}

impl Config {
    /// Reads the config, writing the defaults first if there is no file yet.
    /// A file that cannot be used is left alone: the defaults apply and the
    /// problem is returned for display.
    pub fn load_or_create(path: &Path, lang: Lang) -> (Config, Option<String>) {
        match fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str(&text) {
                Ok(config) => (config, None),
                Err(e) => (Config::default(), Some(lang.config_invalid(e))),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let config = Config::default();
                let written = serde_json::to_string_pretty(&config)
                    .map_err(|e| e.to_string())
                    .and_then(|text| write_file(path, &text));
                (config, written.err().map(|e| lang.config_unwritable(e)))
            }
            Err(e) => (Config::default(), Some(lang.config_unreadable(e))),
        }
    }
}

impl Config {
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        write_file(path, &text)
    }
}

fn write_file(path: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    fs::write(path, text).map_err(|e| e.to_string())
}

/// Capabilities strings by display id. Reading one from a display takes
/// about two seconds, so they are kept across launches.
pub fn load_cache(path: &Path) -> HashMap<String, String> {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save_cache(path: &Path, cache: &HashMap<String, String>) -> Result<(), String> {
    let text = serde_json::to_string_pretty(cache).map_err(|e| e.to_string())?;
    write_file(path, &text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("displayswitch-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn first_run_writes_the_defaults() {
        let path = temp_dir("first-run").join("nested").join("config.json");
        let (config, error) = Config::load_or_create(&path, Lang::En);
        assert_eq!(error, None);
        assert_eq!(config, Config::default());
        let on_disk: Config = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(on_disk, config);
        // And reading it back gives the same thing.
        assert_eq!(Config::load_or_create(&path, Lang::En), (config, None));
    }

    #[test]
    fn parses_every_kind_of_binding() {
        let text = r#"{
            "hotkeys": [
                { "shortcut": "Control+Alt+Super+I", "action": "toggle", "inputs": [15, 17] },
                { "shortcut": "Control+Alt+Super+1", "action": "switch", "input": 27, "display": "DEL-427A-00000001" },
                { "shortcut": "Control+Alt+Super+N", "action": "toggle" }
            ],
            "fallback_inputs": [{ "value": 15, "name": "PC" }]
        }"#;
        let config: Config = serde_json::from_str(text).unwrap();
        assert_eq!(config.debounce_ms, 300);
        assert_eq!(config.hotkeys[0].action, Action::Toggle { inputs: vec![15, 17] });
        assert_eq!(config.hotkeys[1].action, Action::Switch { input: 27 });
        assert_eq!(config.hotkeys[1].display.as_deref(), Some("DEL-427A-00000001"));
        assert_eq!(config.hotkeys[2].action, Action::Toggle { inputs: vec![] });
        assert_eq!(config.fallback_inputs.unwrap()[0].name, "PC");
        assert!(config.displays.is_empty());
    }

    #[test]
    fn display_overrides_round_trip() {
        let text = r#"{
            "hotkeys": [{ "shortcut": "Control+Alt+Shift+I", "action": "toggle", "inputs": [15, 17] }],
            "controlled": ["HWP-76F3-00000001"],
            "displays": {
                "HWP-76F3-00000001": { "inputs": [{ "value": 16, "name": "PC" }, { "value": 17, "name": "Mac mini" }] }
            }
        }"#;
        let config: Config = serde_json::from_str(text).unwrap();
        assert_eq!(
            config.controlled.as_deref(),
            Some(&["HWP-76F3-00000001".to_string()][..])
        );
        let inputs = config.displays["HWP-76F3-00000001"].inputs.as_ref().unwrap();
        assert_eq!(inputs[1].name, "Mac mini");
        let again: Config = serde_json::from_str(&serde_json::to_string(&config).unwrap()).unwrap();
        assert_eq!(again, config);
        // Nothing about displays is written when there is nothing to say.
        let default = serde_json::to_string(&Config::default()).unwrap();
        assert!(!default.contains("displays") && !default.contains("controlled"));
    }

    #[test]
    fn only_chosen_displays_are_controlled() {
        let ids = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let three = ids(&["HP", "BENQ", "DELL"]);
        let mut config = Config::default();

        // Nothing chosen: a lone display is controlled, several are not.
        assert_eq!(config.controlled_among(&ids(&["DELL"])), (ids(&["DELL"]), false));
        assert_eq!(config.controlled_among(&three), (ids(&[]), true));
        assert_eq!(config.controlled_among(&[]), (ids(&[]), false));

        // An older config whose hotkey names a display keeps working.
        config.hotkeys[0].display = Some("DELL".into());
        assert_eq!(config.controlled_among(&three), (ids(&["DELL"]), false));

        // An explicit choice wins, and is not second-guessed when empty or absent.
        config.controlled = Some(ids(&["BENQ", "GONE"]));
        assert_eq!(config.controlled_among(&three), (ids(&["BENQ"]), false));
        config.controlled = Some(Vec::new());
        assert_eq!(config.controlled_among(&ids(&["DELL"])), (ids(&[]), false));
    }

    #[test]
    fn saved_changes_are_read_back() {
        let path = temp_dir("save").join("config.json");
        let mut config = Config::load_or_create(&path, Lang::En).0;
        config.hotkeys.push(Hotkey {
            shortcut: "Control+Alt+Shift+K".into(),
            display: Some("DEL-427A-00000001".into()),
            action: Action::Switch { input: 27 },
        });
        config.save(&path).unwrap();
        assert_eq!(Config::load_or_create(&path, Lang::En), (config, None));
    }

    #[test]
    fn broken_file_is_reported_and_left_untouched() {
        let path = temp_dir("broken").join("config.json");
        write_file(&path, "{ not json").unwrap();
        let (config, error) = Config::load_or_create(&path, Lang::En);
        assert_eq!(config, Config::default());
        assert!(error.unwrap().contains("not valid"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "{ not json");
    }

    #[test]
    fn cache_round_trips_and_tolerates_a_missing_file() {
        let path = temp_dir("cache").join("capabilities.json");
        assert!(load_cache(&path).is_empty());
        let cache = HashMap::from([("A".to_string(), "(vcp(60(0F 11)))".to_string())]);
        save_cache(&path, &cache).unwrap();
        assert_eq!(load_cache(&path), cache);
    }
}
