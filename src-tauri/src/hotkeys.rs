//! Global hotkeys: validating bindings, and swapping the registered set for
//! a new one without losing the old one if the system refuses.

use tauri_plugin_global_shortcut::Shortcut;

use crate::config::{Action, Hotkey};
use crate::i18n::Lang;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// No key combination has been set.
    Empty,
    /// Not a key combination the system understands.
    Unrecognized,
    /// A bare key would fire while typing.
    NoModifier,
    /// Same combination as the binding at this index.
    Duplicate(usize),
    /// Toggling needs at least two inputs (or none, meaning all of them).
    ToggleNeedsTwo,
    /// The hotkey names a display that is not among the controlled ones.
    NotControlled,
}

impl Problem {
    pub fn message(&self, lang: Lang) -> String {
        match self {
            Problem::Empty => lang.hotkey_empty().into(),
            Problem::Unrecognized => lang.hotkey_unrecognized().into(),
            Problem::NoModifier => lang.hotkey_no_modifier().into(),
            Problem::Duplicate(first) => lang.hotkey_duplicate(first + 1),
            Problem::ToggleNeedsTwo => lang.toggle_needs_two().into(),
            Problem::NotControlled => lang.hotkey_display_not_controlled().into(),
        }
    }
}

/// Checks every binding. Returns the parsed shortcuts, index for index, or
/// what is wrong with which binding. `controlled` is the ids of the displays
/// a hotkey may name.
pub fn validate(hotkeys: &[Hotkey], controlled: &[String]) -> Result<Vec<Shortcut>, Vec<(usize, Problem)>> {
    let mut shortcuts: Vec<Option<Shortcut>> = Vec::new();
    let mut problems = Vec::new();
    for (index, hotkey) in hotkeys.iter().enumerate() {
        let text = hotkey.shortcut.trim();
        let parsed = if text.is_empty() {
            problems.push((index, Problem::Empty));
            None
        } else {
            match text.parse::<Shortcut>() {
                Ok(shortcut) if shortcut.mods.is_empty() => {
                    problems.push((index, Problem::NoModifier));
                    None
                }
                Ok(shortcut) => {
                    let first = shortcuts
                        .iter()
                        .position(|earlier| earlier.is_some_and(|e| e.id() == shortcut.id()));
                    if let Some(first) = first {
                        problems.push((index, Problem::Duplicate(first)));
                    }
                    Some(shortcut)
                }
                Err(_) => {
                    problems.push((index, Problem::Unrecognized));
                    None
                }
            }
        };
        if matches!(&hotkey.action, Action::Toggle { inputs } if inputs.len() == 1) {
            problems.push((index, Problem::ToggleNeedsTwo));
        }
        if hotkey.display.as_ref().is_some_and(|id| !controlled.contains(id)) {
            problems.push((index, Problem::NotControlled));
        }
        shortcuts.push(parsed);
    }
    if problems.is_empty() {
        Ok(shortcuts.into_iter().flatten().collect())
    } else {
        Err(problems)
    }
}

/// The system's hotkey table.
pub trait Registrar {
    /// Registers `shortcut` to fire the binding at `index`.
    fn register(&mut self, index: usize, shortcut: &Shortcut) -> Result<(), String>;
    fn unregister(&mut self, shortcut: &Shortcut);
}

/// A registered shortcut and the binding it fires.
pub type Active = Vec<(usize, Shortcut)>;

/// Replaces the registered shortcuts with `new`, all or nothing. If the
/// system refuses any of them, everything is put back as it was and the
/// refusals are returned by binding index.
pub fn replace(registrar: &mut dyn Registrar, old: &Active, new: &[Shortcut]) -> Result<Active, Vec<(usize, String)>> {
    for (_, shortcut) in old {
        registrar.unregister(shortcut);
    }
    let mut registered = Active::new();
    let mut refused = Vec::new();
    for (index, shortcut) in new.iter().enumerate() {
        match registrar.register(index, shortcut) {
            Ok(()) => registered.push((index, *shortcut)),
            Err(error) => refused.push((index, error)),
        }
    }
    if refused.is_empty() {
        return Ok(registered);
    }
    for (_, shortcut) in &registered {
        registrar.unregister(shortcut);
    }
    for (index, shortcut) in old {
        let _ = registrar.register(*index, shortcut);
    }
    Err(refused)
}

/// Registers what can be registered and reports the rest. Used at startup,
/// where a partly working configuration beats none.
pub fn register_each(registrar: &mut dyn Registrar, hotkeys: &[Hotkey], lang: Lang) -> (Active, Vec<String>) {
    let mut active = Active::new();
    let mut problems = Vec::new();
    for (index, hotkey) in hotkeys.iter().enumerate() {
        match hotkey.shortcut.parse::<Shortcut>() {
            Ok(shortcut) => match registrar.register(index, &shortcut) {
                Ok(()) => active.push((index, shortcut)),
                Err(error) => problems.push(lang.hotkey_unavailable(&hotkey.shortcut, error)),
            },
            Err(error) => problems.push(lang.hotkey_invalid(&hotkey.shortcut, error)),
        }
    }
    (active, problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toggle(shortcut: &str, inputs: &[u8]) -> Hotkey {
        Hotkey {
            shortcut: shortcut.into(),
            display: None,
            action: Action::Toggle {
                inputs: inputs.to_vec(),
            },
        }
    }

    fn shortcut(text: &str) -> Shortcut {
        text.parse().unwrap()
    }

    /// Records what is registered; refuses the shortcuts it is told to.
    #[derive(Default)]
    struct Fake {
        table: Vec<(usize, Shortcut)>,
        taken: Vec<Shortcut>,
    }

    impl Registrar for Fake {
        fn register(&mut self, index: usize, shortcut: &Shortcut) -> Result<(), String> {
            if self.taken.contains(shortcut) || self.table.iter().any(|(_, s)| s == shortcut) {
                return Err("in use".into());
            }
            self.table.push((index, *shortcut));
            Ok(())
        }

        fn unregister(&mut self, shortcut: &Shortcut) {
            self.table.retain(|(_, s)| s != shortcut);
        }
    }

    #[test]
    fn accepts_good_bindings() {
        let hotkeys = [
            toggle("Control+Alt+Super+I", &[15, 17]),
            toggle("Control+Alt+Shift+KeyK", &[]),
            Hotkey {
                shortcut: "Alt+F9".into(),
                display: Some("A".into()),
                action: Action::Switch { input: 27 },
            },
        ];
        let shortcuts = validate(&hotkeys, &["A".to_string()]).unwrap();
        assert_eq!(shortcuts.len(), 3);
        assert_eq!(shortcuts[0], shortcut("Control+Alt+Super+I"));
    }

    #[test]
    fn reports_each_kind_of_problem_by_index() {
        let hotkeys = [
            toggle("Control+Alt+I", &[15, 17]),
            toggle("  ", &[15, 17]),
            toggle("I", &[15, 17]),
            toggle("Control+Nonsense", &[15, 17]),
            // Same combination as the first, written differently.
            toggle("alt+ctrl+KeyI", &[15, 17]),
            toggle("Control+Alt+K", &[15]),
        ];
        assert_eq!(
            validate(&hotkeys, &[]).unwrap_err(),
            [
                (1, Problem::Empty),
                (2, Problem::NoModifier),
                (3, Problem::Unrecognized),
                (4, Problem::Duplicate(0)),
                (5, Problem::ToggleNeedsTwo),
            ]
        );
    }

    #[test]
    fn problems_have_text_in_both_languages() {
        for problem in [
            Problem::Empty,
            Problem::Unrecognized,
            Problem::NoModifier,
            Problem::Duplicate(0),
            Problem::ToggleNeedsTwo,
            Problem::NotControlled,
        ] {
            assert!(!problem.message(Lang::En).is_empty());
            assert_ne!(problem.message(Lang::En), problem.message(Lang::Zh));
        }
        assert!(Problem::Duplicate(0).message(Lang::En).contains('1'));
    }

    #[test]
    fn a_hotkey_may_only_name_a_controlled_display() {
        let any = toggle("Control+Alt+I", &[15, 17]);
        let mut named = any.clone();
        named.display = Some("DELL".into());
        let controlled = ["DELL".to_string()];
        assert!(validate(std::slice::from_ref(&any), &controlled).is_ok());
        assert!(validate(std::slice::from_ref(&any), &[]).is_ok());
        assert!(validate(std::slice::from_ref(&named), &controlled).is_ok());
        assert_eq!(
            validate(&[named], &["HP".to_string()]).unwrap_err(),
            [(0, Problem::NotControlled)]
        );
    }

    #[test]
    fn replace_swaps_the_whole_set() {
        let mut fake = Fake::default();
        let old = replace(&mut fake, &Active::new(), &[shortcut("Control+Alt+I")]).unwrap();
        let new = replace(&mut fake, &old, &[shortcut("Control+Alt+K"), shortcut("Control+Alt+L")]).unwrap();
        assert_eq!(new, [(0, shortcut("Control+Alt+K")), (1, shortcut("Control+Alt+L"))]);
        assert_eq!(fake.table, new);
    }

    #[test]
    fn replace_can_keep_a_shortcut_that_moves_to_another_index() {
        let mut fake = Fake::default();
        let old = replace(&mut fake, &Active::new(), &[shortcut("Control+Alt+I")]).unwrap();
        let new = replace(&mut fake, &old, &[shortcut("Control+Alt+K"), shortcut("Control+Alt+I")]).unwrap();
        assert_eq!(new[1], (1, shortcut("Control+Alt+I")));
    }

    #[test]
    fn refused_replacement_restores_the_old_set() {
        let mut fake = Fake::default();
        let old = replace(
            &mut fake,
            &Active::new(),
            &[shortcut("Control+Alt+I"), shortcut("Control+Alt+J")],
        )
        .unwrap();
        fake.taken.push(shortcut("Control+Alt+X"));

        let refused = replace(&mut fake, &old, &[shortcut("Control+Alt+K"), shortcut("Control+Alt+X")]).unwrap_err();
        assert_eq!(refused, [(1, "in use".to_string())]);
        assert_eq!(fake.table, old);
    }

    #[test]
    fn startup_registers_what_it_can() {
        let mut fake = Fake::default();
        fake.taken.push(shortcut("Control+Alt+J"));
        let hotkeys = [
            toggle("Control+Alt+I", &[15, 17]),
            toggle("Control+Alt+J", &[15, 17]),
            toggle("garbage+", &[15, 17]),
            toggle("Control+Alt+K", &[15, 17]),
        ];
        let (active, problems) = register_each(&mut fake, &hotkeys, Lang::En);
        assert_eq!(active, [(0, shortcut("Control+Alt+I")), (3, shortcut("Control+Alt+K"))]);
        assert_eq!(problems.len(), 2);
        assert!(problems[0].contains("Control+Alt+J"));
    }
}
