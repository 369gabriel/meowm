//! Bindings compiled into hash tables for O(1) lookup on every key press,
//! wheel notch, button and touchpad gesture.

use std::collections::HashMap;

use meowm_config::{Bind, Config, Dir, Mods, Trigger};
use smithay::input::keyboard::{ModifiersState, xkb};
use tracing::warn;

#[derive(Debug, Default)]
pub struct BindTable {
    keys: HashMap<(Mods, u32), Bind>,
    wheel: HashMap<(Mods, Dir), Bind>,
    /// By evdev button code.
    buttons: HashMap<(Mods, u32), Bind>,
    /// Swipes, pinches and holds.
    gestures: HashMap<(Mods, Trigger), Bind>,
    /// What `Mod` resolved to.
    pub mod_key: Mods,
}

impl BindTable {
    /// Builds the table from the config, logging bindings whose key name
    /// xkb doesn't know.
    pub fn compile(config: &Config, nested: bool) -> Self {
        let (table, errors) = Self::compile_checked(config, nested);
        for e in errors {
            warn!("{e}");
        }
        table
    }

    /// Builds the table and returns the problems found.
    pub fn compile_checked(config: &Config, nested: bool) -> (Self, Vec<String>) {
        let mod_key = if nested {
            config.general.mod_key_nested.mods()
        } else {
            config.general.mod_key.mods()
        };
        let mut table = Self {
            mod_key,
            ..Self::default()
        };
        let mut errors = Vec::new();
        for (combo, bind) in &config.binds {
            let mods = combo.mods.resolve(mod_key);
            let bind = bind.clone();
            match &combo.trigger {
                Trigger::Key(name) => match resolve_key(name) {
                    Some(sym) => {
                        table.keys.insert((mods, sym), bind);
                    }
                    None => errors.push(format!("binds: unknown key in `{combo}`")),
                },
                Trigger::Wheel(dir) => {
                    table.wheel.insert((mods, *dir), bind);
                }
                Trigger::Button(button) => {
                    table.buttons.insert((mods, button.code()), bind);
                }
                gesture => {
                    table.gestures.insert((mods, gesture.clone()), bind);
                }
            }
        }
        (table, errors)
    }

    pub fn lookup(&self, mods: Mods, keysym: xkb::Keysym) -> Option<&Bind> {
        self.keys.get(&(mods, keysym.raw()))
    }

    pub fn lookup_wheel(&self, mods: Mods, dir: Dir) -> Option<&Bind> {
        self.wheel.get(&(mods, dir))
    }

    /// Whether the wheel does something with these modifiers along this
    /// axis, so its events don't also go to the app.
    pub fn wheel_axis_bound(&self, mods: Mods, vertical: bool) -> bool {
        let dirs = if vertical {
            [Dir::Up, Dir::Down]
        } else {
            [Dir::Left, Dir::Right]
        };
        dirs.iter().any(|d| self.wheel.contains_key(&(mods, *d)))
    }

    pub fn lookup_button(&self, mods: Mods, code: u32) -> Option<&Bind> {
        self.buttons.get(&(mods, code))
    }

    pub fn lookup_gesture(&self, mods: Mods, trigger: &Trigger) -> Option<&Bind> {
        self.gestures.get(&(mods, trigger.clone()))
    }

    /// Whether some binding uses gestures of this kind and finger count
    /// (with any modifiers): then meowm keeps such gestures from apps.
    pub fn claims_gesture(&self, kind: GestureKind, fingers: u32) -> bool {
        self.gestures.keys().any(|(_, t)| match (kind, t) {
            (GestureKind::Swipe, Trigger::Swipe(f, _))
            | (GestureKind::Pinch, Trigger::Pinch(f, _))
            | (GestureKind::Hold, Trigger::Hold(f)) => u32::from(*f) == fingers,
            _ => false,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GestureKind {
    Swipe,
    Pinch,
    Hold,
}

fn resolve_key(name: &str) -> Option<u32> {
    let mut sym = xkb::keysym_from_name(name, xkb::KEYSYM_NO_FLAGS);
    if sym.raw() == 0 {
        sym = xkb::keysym_from_name(name, xkb::KEYSYM_CASE_INSENSITIVE);
    }
    (sym.raw() != 0).then(|| sym.raw())
}

/// The binding-relevant modifiers that are held.
pub fn mods_of(state: &ModifiersState) -> Mods {
    let mut m = Mods::NONE;
    if state.logo {
        m = m | Mods::SUPER;
    }
    if state.alt {
        m = m | Mods::ALT;
    }
    if state.ctrl {
        m = m | Mods::CTRL;
    }
    if state.shift {
        m = m | Mods::SHIFT;
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_binds_all_resolve() {
        let (table, errors) = BindTable::compile_checked(&Config::default(), false);
        assert!(errors.is_empty(), "{errors:?}");
        let total =
            table.keys.len() + table.wheel.len() + table.buttons.len() + table.gestures.len();
        assert_eq!(total, Config::default().binds.len());
    }

    #[test]
    fn mod_resolves_per_backend() {
        let config = Config::default();
        let tty = BindTable::compile(&config, false);
        let nested = BindTable::compile(&config, true);
        let ret = xkb::keysym_from_name("Return", xkb::KEYSYM_NO_FLAGS);
        assert!(tty.lookup(Mods::SUPER, ret).is_some());
        assert!(tty.lookup(Mods::ALT, ret).is_none());
        assert!(nested.lookup(Mods::ALT, ret).is_some());
    }

    #[test]
    fn letters_match_unshifted_keysyms() {
        let table = BindTable::compile(&Config::default(), false);
        let q = xkb::keysym_from_name("q", xkb::KEYSYM_NO_FLAGS);
        assert!(
            table.lookup(Mods::SUPER, q).is_some(),
            "Mod+Q matches the q keysym"
        );
    }

    #[test]
    fn mouse_and_gesture_binds_are_found() {
        let config =
            Config::parse("[binds]\n\"swipe:4:up\" = \"close\"\n\"Mod+MouseMiddle\" = \"close\"\n")
                .unwrap();
        let table = BindTable::compile(&config, false);
        assert!(
            table.lookup_wheel(Mods::SUPER, Dir::Down).is_some(),
            "default"
        );
        assert!(table.wheel_axis_bound(Mods::SUPER, true));
        assert!(!table.wheel_axis_bound(Mods::NONE, true));
        assert!(table.lookup_button(Mods::SUPER, 0x112).is_some());
        assert!(
            table
                .lookup_gesture(Mods::NONE, &Trigger::Swipe(4, Dir::Up))
                .is_some()
        );
        assert!(table.claims_gesture(GestureKind::Swipe, 4));
        assert!(!table.claims_gesture(GestureKind::Swipe, 3));
        assert!(!table.claims_gesture(GestureKind::Pinch, 4));
    }

    #[test]
    fn unknown_keys_are_reported() {
        let config = Config::parse("[binds]\n\"Mod+NoSuchKey\" = \"close\"\n").unwrap();
        let (_, errors) = BindTable::compile_checked(&config, false);
        assert_eq!(errors.len(), 1);
    }
}
