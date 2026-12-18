use std::{collections::BTreeMap, fmt, str::FromStr};

use meowm_ipc::Action;
use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, Visitor},
};

/// A set of modifier keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Mods(u8);

impl Mods {
    pub const NONE: Mods = Mods(0);
    pub const SUPER: Mods = Mods(1 << 0);
    pub const ALT: Mods = Mods(1 << 1);
    pub const CTRL: Mods = Mods(1 << 2);
    pub const SHIFT: Mods = Mods(1 << 3);
    /// Placeholder for the configurable main modifier (`general.mod_key`),
    /// resolved by the compositor.
    pub const MOD: Mods = Mods(1 << 4);

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn contains(self, other: Mods) -> bool {
        self.0 & other.0 == other.0
    }

    #[must_use]
    pub const fn with(self, other: Mods) -> Mods {
        Mods(self.0 | other.0)
    }

    #[must_use]
    pub const fn without(self, other: Mods) -> Mods {
        Mods(self.0 & !other.0)
    }

    /// Replaces the `Mod` placeholder with a concrete modifier.
    #[must_use]
    pub const fn resolve(self, mod_key: Mods) -> Mods {
        if self.contains(Mods::MOD) {
            self.without(Mods::MOD).with(mod_key)
        } else {
            self
        }
    }
}

impl std::ops::BitOr for Mods {
    type Output = Mods;
    fn bitor(self, rhs: Mods) -> Mods {
        self.with(rhs)
    }
}

/// What triggers a binding.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Trigger {
    /// An xkb keysym name such as `Return`, `q` or `XF86AudioRaiseVolume`.
    /// Single letters are stored lowercase because bindings match the
    /// unshifted keysym.
    Key(String),
    /// One notch of a mouse wheel: `WheelScrollDown`.
    Wheel(Dir),
    /// A mouse button: `MouseMiddle`, `MouseBack`.
    Button(MouseButton),
    /// A touchpad swipe with this many fingers: `swipe:4:up`.
    Swipe(u8, Dir),
    /// A touchpad pinch: `pinch:3:in` (fingers together) or `pinch:3:out`.
    Pinch(u8, PinchDir),
    /// Fingers resting on the touchpad without moving: `hold:4`.
    Hold(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

impl Dir {
    fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            _ => None,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PinchDir {
    In,
    Out,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

impl MouseButton {
    const ALL: [(Self, &'static str); 5] = [
        (Self::Left, "MouseLeft"),
        (Self::Right, "MouseRight"),
        (Self::Middle, "MouseMiddle"),
        (Self::Back, "MouseBack"),
        (Self::Forward, "MouseForward"),
    ];

    /// The evdev button code (`BTN_LEFT` …).
    pub const fn code(self) -> u32 {
        match self {
            Self::Left => 0x110,
            Self::Right => 0x111,
            Self::Middle => 0x112,
            Self::Back => 0x113,
            Self::Forward => 0x114,
        }
    }
}

/// Parses the non-key triggers; `None` means "a key name".
fn parse_special(key: &str, mods: Mods) -> Option<Result<Trigger, String>> {
    let lower = key.to_ascii_lowercase();
    if let Some(dir) = lower.strip_prefix("wheelscroll") {
        return Some(Dir::parse(dir).map(Trigger::Wheel).ok_or_else(|| {
            format!(
                "`{key}`: use WheelScrollUp, WheelScrollDown, WheelScrollLeft or WheelScrollRight"
            )
        }));
    }
    if lower.starts_with("mouse") {
        let Some((button, _)) = MouseButton::ALL
            .iter()
            .find(|(_, name)| name.eq_ignore_ascii_case(key))
        else {
            return Some(Err(format!(
                "`{key}`: use MouseLeft, MouseRight, MouseMiddle, MouseBack or MouseForward"
            )));
        };
        if matches!(button, MouseButton::Left | MouseButton::Right) && mods == Mods::NONE {
            return Some(Err(format!(
                "`{key}` needs a modifier, or it would take over every click"
            )));
        }
        return Some(Ok(Trigger::Button(*button)));
    }
    let mut parts = lower.split(':');
    let kind = parts.next()?;
    if !matches!(kind, "swipe" | "pinch" | "hold") {
        return None;
    }
    let usage = "write gestures as swipe:<fingers>:<up|down|left|right>, \
                 pinch:<fingers>:<in|out> or hold:<fingers>";
    let fingers: Option<u8> = parts.next().and_then(|f| f.parse().ok());
    let arg = parts.next();
    let trigger = match (kind, fingers, arg) {
        ("swipe", Some(f @ 3..=5), Some(d)) => Dir::parse(d).map(|d| Trigger::Swipe(f, d)),
        ("pinch", Some(f @ 2..=5), Some("in")) => Some(Trigger::Pinch(f, PinchDir::In)),
        ("pinch", Some(f @ 2..=5), Some("out")) => Some(Trigger::Pinch(f, PinchDir::Out)),
        ("hold", Some(f @ 1..=5), None) => Some(Trigger::Hold(f)),
        _ => None,
    };
    Some(match trigger {
        Some(t) if parts.next().is_none() => Ok(t),
        _ => Err(format!(
            "`{key}`: {usage} (swipes take 3–5 fingers, pinches 2–5, holds 1–5)"
        )),
    })
}

/// A modifier set plus a trigger, written `Mod+Shift+Return`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyCombo {
    pub mods: Mods,
    pub trigger: Trigger,
}

impl FromStr for KeyCombo {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut parts: Vec<&str> = s.split('+').map(str::trim).collect();
        let key = parts.pop().filter(|k| !k.is_empty()).ok_or_else(|| {
            format!("`{s}` has no key; write the key last, like `Mod+Return` (use `plus` for +)")
        })?;

        let mut mods = Mods::NONE;
        for part in parts {
            let m = match part.to_ascii_lowercase().as_str() {
                "mod" => Mods::MOD,
                "super" | "win" | "logo" | "meta" => Mods::SUPER,
                "alt" => Mods::ALT,
                "ctrl" | "control" => Mods::CTRL,
                "shift" => Mods::SHIFT,
                _ => {
                    return Err(format!(
                        "unknown modifier `{part}` in `{s}` (use Mod, Super, Alt, Ctrl or Shift)"
                    ));
                }
            };
            if mods.contains(m) {
                return Err(format!("modifier `{part}` appears twice in `{s}`"));
            }
            mods = mods.with(m);
        }

        if let Some(trigger) = parse_special(key, mods) {
            return Ok(Self {
                mods,
                trigger: trigger.map_err(|e| format!("{e} (in `{s}`)"))?,
            });
        }
        let key = if key.len() == 1 && key.as_bytes()[0].is_ascii_alphabetic() {
            key.to_ascii_lowercase()
        } else {
            key.to_owned()
        };
        Ok(Self {
            mods,
            trigger: Trigger::Key(key),
        })
    }
}

impl fmt::Display for KeyCombo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (m, name) in [
            (Mods::MOD, "Mod"),
            (Mods::SUPER, "Super"),
            (Mods::CTRL, "Ctrl"),
            (Mods::ALT, "Alt"),
            (Mods::SHIFT, "Shift"),
        ] {
            if self.mods.contains(m) {
                write!(f, "{name}+")?;
            }
        }
        match &self.trigger {
            Trigger::Key(k) => f.write_str(k),
            Trigger::Wheel(d) => {
                let name = d.name();
                write!(
                    f,
                    "WheelScroll{}{}",
                    name[..1].to_ascii_uppercase(),
                    &name[1..]
                )
            }
            Trigger::Button(b) => {
                let name = MouseButton::ALL
                    .iter()
                    .find(|(x, _)| x == b)
                    .map_or("Mouse?", |(_, n)| n);
                f.write_str(name)
            }
            Trigger::Swipe(n, d) => write!(f, "swipe:{n}:{}", d.name()),
            Trigger::Pinch(n, PinchDir::In) => write!(f, "pinch:{n}:in"),
            Trigger::Pinch(n, PinchDir::Out) => write!(f, "pinch:{n}:out"),
            Trigger::Hold(n) => write!(f, "hold:{n}"),
        }
    }
}

impl<'de> Deserialize<'de> for KeyCombo {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(de::Error::custom)
    }
}

/// What a key combo does, plus how it behaves.
#[derive(Debug, Clone, PartialEq)]
pub struct Bind {
    pub action: Action,
    /// Fire again while the key is held (key repeat). Default: true.
    pub repeat: bool,
    /// Also works while the screen is locked. Default: false.
    pub allow_when_locked: bool,
}

impl Bind {
    pub fn new(action: Action) -> Self {
        Self {
            action,
            repeat: true,
            allow_when_locked: false,
        }
    }
}

/// A bind is written either as an action string, or as a table:
/// `{ action = "...", repeat = false, allow_when_locked = true }`.
impl<'de> Deserialize<'de> for Bind {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct BindVisitor;

        impl<'de> Visitor<'de> for BindVisitor {
            type Value = Bind;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an action string or a table with an `action` key")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Bind, E> {
                v.parse().map(Bind::new).map_err(E::custom)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Bind, A::Error> {
                let mut action = None;
                let mut repeat = None;
                let mut allow_when_locked = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "action" => {
                            let s: String = map.next_value()?;
                            action = Some(s.parse::<Action>().map_err(de::Error::custom)?);
                        }
                        "repeat" => repeat = Some(map.next_value()?),
                        "allow_when_locked" => allow_when_locked = Some(map.next_value()?),
                        other => {
                            return Err(de::Error::unknown_field(
                                other,
                                &["action", "repeat", "allow_when_locked"],
                            ));
                        }
                    }
                }
                Ok(Bind {
                    action: action.ok_or_else(|| de::Error::missing_field("action"))?,
                    repeat: repeat.unwrap_or(true),
                    allow_when_locked: allow_when_locked.unwrap_or(false),
                })
            }
        }

        d.deserialize_any(BindVisitor)
    }
}

pub type Binds = BTreeMap<KeyCombo, Bind>;

/// The default bindings, as `(combo, action)` pairs. Mirrored by the
/// `[binds]` section of `resources/default-config.toml` (a test keeps the two
/// in sync).
pub fn default_bind_pairs() -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = [
        ("Mod+Return", "spawn-terminal"),
        ("Mod+Q", "close"),
        ("Mod+Shift+E", "quit"),
        ("Mod+Shift+R", "reload-config"),
        ("Mod+V", "toggle-floating"),
        ("Mod+F", "toggle-fullscreen"),
        ("Mod+O", "overview toggle"),
        ("swipe:4:up", "overview open"),
        ("swipe:4:down", "overview close"),
        ("Mod+Space", "layout next"),
        ("Mod+Shift+Space", "layout prev"),
        ("Mod+Shift+Return", "swap-master"),
        ("Mod+Minus", "master-ratio -0.05"),
        ("Mod+Equal", "master-ratio +0.05"),
        ("Mod+Comma", "master-count +1"),
        ("Mod+Period", "master-count -1"),
        ("Mod+Tab", "workspace last"),
        ("Mod+Page_Down", "workspace next"),
        ("Mod+Page_Up", "workspace prev"),
        ("Mod+U", "workspace next"),
        ("Mod+I", "workspace prev"),
        ("Mod+Ctrl+Page_Down", "move-to-workspace next"),
        ("Mod+Ctrl+Page_Up", "move-to-workspace prev"),
        ("Mod+Ctrl+U", "move-to-workspace next"),
        ("Mod+Ctrl+I", "move-to-workspace prev"),
        ("Mod+WheelScrollDown", "workspace next"),
        ("Mod+WheelScrollUp", "workspace prev"),
        ("Mod+Ctrl+WheelScrollDown", "move-to-workspace next"),
        ("Mod+Ctrl+WheelScrollUp", "move-to-workspace prev"),
        ("Print", "screenshot region"),
        ("Ctrl+Print", "screenshot output"),
        ("Alt+Print", "screenshot window"),
        ("Shift+Print", "screenshot all"),
        ("Mod+Alt+L", "lock"),
        ("Mod+R", "launcher"),
        ("Mod+N", "notifications"),
        ("Mod+Shift+N", "dismiss-notifications"),
        ("Mod+Ctrl+N", "do-not-disturb"),
        ("Mod+Ctrl+R", "power-menu"),
        ("Mod+S", "settings"),
        ("XF86AudioRaiseVolume", "volume +5"),
        ("XF86AudioLowerVolume", "volume -5"),
        ("XF86AudioMute", "mute"),
        ("XF86AudioMicMute", "mic-mute"),
        ("XF86AudioPlay", "media play-pause"),
        ("XF86AudioPause", "media play-pause"),
        ("XF86AudioStop", "media stop"),
        ("XF86AudioNext", "media next"),
        ("XF86AudioPrev", "media previous"),
        ("XF86MonBrightnessUp", "brightness +5"),
        ("XF86MonBrightnessDown", "brightness -5"),
    ]
    .into_iter()
    .map(|(c, a)| (c.to_owned(), a.to_owned()))
    .collect();

    for (keys, dir) in [
        (["H", "Left"], "left"),
        (["J", "Down"], "down"),
        (["K", "Up"], "up"),
        (["L", "Right"], "right"),
    ] {
        for key in keys {
            pairs.push((format!("Mod+{key}"), format!("focus {dir}")));
            pairs.push((format!("Mod+Ctrl+{key}"), format!("move {dir}")));
            pairs.push((format!("Mod+Shift+{key}"), format!("focus-monitor {dir}")));
            pairs.push((
                format!("Mod+Shift+Ctrl+{key}"),
                format!("move-to-monitor {dir}"),
            ));
        }
    }

    for n in 1..=9 {
        pairs.push((format!("Mod+{n}"), format!("workspace {n}")));
        pairs.push((format!("Mod+Shift+{n}"), format!("move-to-workspace {n}")));
    }

    pairs
}

pub fn default_binds() -> Binds {
    default_bind_pairs()
        .into_iter()
        .map(|(combo, action)| {
            let combo = combo.parse().expect("default combo must parse");
            let action: Action = action.parse().expect("default action must parse");
            let mut bind = Bind::new(action);
            match &bind.action {
                // Media keys work on the lock screen too.
                Action::Volume(_) | Action::Brightness(_) => bind.allow_when_locked = true,
                Action::Mute | Action::MicMute | Action::Media(_) => {
                    bind.allow_when_locked = true;
                    bind.repeat = false;
                }
                Action::Screenshot(..) | Action::Lock | Action::Shell(_) => bind.repeat = false,
                _ => {}
            }
            (combo, bind)
        })
        .collect()
}

/// Lays `user` over `base`: user entries replace base entries with the same
/// combo, and entries bound to `none` are dropped.
pub fn merge_binds(base: Binds, user: Binds) -> Binds {
    let mut out = base;
    out.extend(user);
    out.retain(|_, bind| bind.action != Action::None);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_combos() {
        let c: KeyCombo = "Mod+Shift+Return".parse().unwrap();
        assert_eq!(c.mods, Mods::MOD | Mods::SHIFT);
        assert_eq!(c.trigger, Trigger::Key("Return".into()));
        assert_eq!(c.to_string(), "Mod+Shift+Return");

        // Letters are lowercased; modifiers are case-insensitive; order is canonical.
        let c: KeyCombo = "shift+CTRL+super+Q".parse().unwrap();
        assert_eq!(c.to_string(), "Super+Ctrl+Shift+q");

        let c: KeyCombo = "XF86AudioRaiseVolume".parse().unwrap();
        assert_eq!(c.mods, Mods::NONE);

        for bad in ["", "Mod+", "Hyper+a", "Mod+Mod+a", "+"] {
            assert!(bad.parse::<KeyCombo>().is_err(), "`{bad}` should fail");
        }
    }

    #[test]
    fn parses_mouse_and_gesture_triggers() {
        for (text, trigger) in [
            ("Mod+WheelScrollDown", Trigger::Wheel(Dir::Down)),
            ("Mod+MouseMiddle", Trigger::Button(MouseButton::Middle)),
            ("MouseForward", Trigger::Button(MouseButton::Forward)),
            ("swipe:4:up", Trigger::Swipe(4, Dir::Up)),
            ("Mod+pinch:3:in", Trigger::Pinch(3, PinchDir::In)),
            ("hold:4", Trigger::Hold(4)),
        ] {
            let c: KeyCombo = text.parse().unwrap_or_else(|e| panic!("{text}: {e}"));
            assert_eq!(c.trigger, trigger, "{text}");
            assert_eq!(c.to_string(), text, "round trip");
        }
        for bad in [
            "MouseLeft",
            "Mod+MouseSide",
            "WheelScrollSideways",
            "swipe:2:up",
            "swipe:3",
            "pinch:3:sideways",
            "hold:4:up",
            "swipe:3:up:again",
        ] {
            assert!(bad.parse::<KeyCombo>().is_err(), "`{bad}` should fail");
        }
        // A key whose name merely starts like a gesture is still a key.
        assert!(matches!(
            "Mod+holdx".parse::<KeyCombo>().unwrap().trigger,
            Trigger::Key(_)
        ));
    }

    #[test]
    fn resolves_mod() {
        let m = (Mods::MOD | Mods::SHIFT).resolve(Mods::ALT);
        assert_eq!(m, Mods::ALT | Mods::SHIFT);
        assert_eq!(Mods::CTRL.resolve(Mods::SUPER), Mods::CTRL);
    }

    #[test]
    fn defaults_are_unique_and_valid() {
        let pairs = default_bind_pairs();
        let binds = default_binds();
        assert_eq!(pairs.len(), binds.len(), "duplicate default combos");
    }

    #[test]
    fn merge_overrides_and_unbinds() {
        let base = default_binds();
        let mut user = Binds::new();
        user.insert("Mod+Q".parse().unwrap(), Bind::new(Action::None));
        user.insert(
            "Mod+Return".parse().unwrap(),
            Bind::new("spawn foot".parse().unwrap()),
        );
        user.insert("Mod+X".parse().unwrap(), Bind::new(Action::Close));
        let merged = merge_binds(base.clone(), user);

        assert!(!merged.contains_key(&"Mod+Q".parse().unwrap()));
        assert_eq!(
            merged[&"Mod+Return".parse().unwrap()].action,
            "spawn foot".parse().unwrap()
        );
        assert_eq!(merged[&"Mod+X".parse().unwrap()].action, Action::Close);
        assert_eq!(merged.len(), base.len());
    }
}
