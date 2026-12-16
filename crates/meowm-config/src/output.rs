//! Monitors: per-monitor settings, profiles and workspace pins.
//!
//! A monitor is named by its connector (`eDP-1`, `DP-2`, `HDMI-A-1`) or by
//! its description, "make model serial". The description stays the same
//! whatever port the monitor is plugged into.

use std::{fmt, str::FromStr};

use serde::{Deserialize, Deserializer};

use crate::{Color, LayoutKind};

/// `[outputs]`: settings for all monitors.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Outputs {
    /// Where monitors with no `position` go, relative to the others.
    pub auto_arrange: Side,
    /// What closing the laptop lid does.
    pub lid_close: LidClose,
    /// The monitor focused at startup. Unset: the first one.
    pub focus_at_startup: Option<String>,
}

impl Default for Outputs {
    fn default() -> Self {
        Self {
            auto_arrange: Side::Right,
            lid_close: LidClose::DisableInternal,
            focus_at_startup: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Side {
    Right,
    Left,
    Below,
    Above,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LidClose {
    /// Turn the laptop's own screen off; suspend if it is the only one.
    DisableInternal,
    Suspend,
    Ignore,
}

/// `[[output]]`: settings for one monitor. Unset fields take the defaults
/// of [`OutputSettings`].
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputConfig {
    /// Connector or "make model serial".
    pub name: String,
    pub enabled: Option<bool>,
    pub mode: Option<ModeSpec>,
    /// Top-left corner in the global space, in logical pixels.
    pub position: Option<[i32; 2]>,
    #[serde(default, deserialize_with = "scale")]
    pub scale: Option<f64>,
    pub transform: Option<Transform>,
    pub vrr: Option<Vrr>,
    /// Color behind everything on this monitor.
    pub background: Option<Color>,
    /// Image behind everything on this monitor (see `[wallpaper]`).
    pub wallpaper: Option<String>,
    /// Layout for this monitor's workspaces.
    pub layout: Option<LayoutKind>,
}

impl OutputConfig {
    /// These settings, with unset ones taken from `base`.
    fn or(&self, base: &Self) -> Self {
        Self {
            name: self.name.clone(),
            enabled: self.enabled.or(base.enabled),
            mode: self.mode.or(base.mode),
            position: self.position.or(base.position),
            scale: self.scale.or(base.scale),
            transform: self.transform.or(base.transform),
            vrr: self.vrr.or(base.vrr),
            background: self.background.or(base.background),
            wallpaper: self.wallpaper.clone().or_else(|| base.wallpaper.clone()),
            layout: self.layout.or(base.layout),
        }
    }
}

/// A monitor's final settings.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputSettings {
    pub enabled: bool,
    pub mode: ModeSpec,
    /// `None`: placed automatically (see [`Outputs::auto_arrange`]).
    pub position: Option<[i32; 2]>,
    /// `None`: chosen from the monitor's pixel density.
    pub scale: Option<f64>,
    pub transform: Transform,
    pub vrr: Vrr,
    pub background: Option<Color>,
    pub wallpaper: Option<String>,
    pub layout: Option<LayoutKind>,
}

impl From<Option<OutputConfig>> for OutputSettings {
    fn from(c: Option<OutputConfig>) -> Self {
        let c = c.as_ref();
        Self {
            enabled: c.and_then(|c| c.enabled).unwrap_or(true),
            mode: c.and_then(|c| c.mode).unwrap_or(ModeSpec::Preferred),
            position: c.and_then(|c| c.position),
            scale: c.and_then(|c| c.scale),
            transform: c.and_then(|c| c.transform).unwrap_or(Transform::Normal),
            vrr: c.and_then(|c| c.vrr).unwrap_or(Vrr::Off),
            background: c.and_then(|c| c.background),
            wallpaper: c.and_then(|c| c.wallpaper.clone()),
            layout: c.and_then(|c| c.layout),
        }
    }
}

/// `[[profile]]`: settings for when exactly a given set of monitors is
/// connected (docked, laptop only, …).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub name: String,
    /// The monitors, all of them and nothing else, by connector or
    /// description.
    pub outputs: Vec<String>,
    /// `[[profile.output]]`: laid over the matching `[[output]]` entries.
    #[serde(default, rename = "output")]
    pub overrides: Vec<OutputConfig>,
}

/// `[[workspace]]`: keeps a workspace on one monitor. It moves there when
/// the monitor is connected and back when it is reconnected.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspacePin {
    pub id: u8,
    pub output: String,
}

/// How a connected monitor identifies itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputId<'a> {
    /// `eDP-1`, `DP-2`, …
    pub connector: &'a str,
    /// "make model serial".
    pub description: &'a str,
}

/// Whether a configured monitor name refers to `id`. Case is ignored, as
/// in niri, so its output names carry over.
pub fn name_matches(name: &str, id: OutputId<'_>) -> bool {
    name.eq_ignore_ascii_case(id.connector) || name.eq_ignore_ascii_case(id.description)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum Transform {
    #[serde(rename = "normal")]
    Normal,
    #[serde(rename = "90")]
    Rotate90,
    #[serde(rename = "180")]
    Rotate180,
    #[serde(rename = "270")]
    Rotate270,
    #[serde(rename = "flipped")]
    Flipped,
    #[serde(rename = "flipped-90")]
    Flipped90,
    #[serde(rename = "flipped-180")]
    Flipped180,
    #[serde(rename = "flipped-270")]
    Flipped270,
}

/// Variable refresh rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Vrr {
    Off,
    On,
    /// Only while a fullscreen window is shown (games, video).
    Fullscreen,
}

/// Which display mode to use.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ModeSpec {
    /// The monitor's preferred (native) mode.
    Preferred,
    /// The highest refresh rate at the preferred resolution.
    HighestRefresh,
    /// The largest resolution, at its highest refresh rate.
    HighestResolution,
    /// `"WxH"` (highest refresh at that size) or `"WxH@Hz"`.
    Exact {
        width: u16,
        height: u16,
        refresh: Option<f64>,
    },
}

/// A mode a monitor supports, for [`ModeSpec::pick`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeInfo {
    pub width: u16,
    pub height: u16,
    /// In millihertz.
    pub refresh: u32,
    pub preferred: bool,
}

impl ModeSpec {
    /// The index of the mode in `modes` this spec asks for. `None` if an
    /// exact mode isn't available: the caller then falls back to
    /// [`ModeSpec::Preferred`] and says so.
    pub fn pick(self, modes: &[ModeInfo]) -> Option<usize> {
        let best_refresh = |w: u16, h: u16| {
            modes
                .iter()
                .enumerate()
                .filter(|(_, m)| m.width == w && m.height == h)
                .max_by_key(|(_, m)| m.refresh)
                .map(|(i, _)| i)
        };
        let preferred = || {
            modes
                .iter()
                .position(|m| m.preferred)
                .or_else(|| (!modes.is_empty()).then_some(0))
        };
        match self {
            Self::Preferred => preferred(),
            Self::HighestRefresh => {
                let p = modes[preferred()?];
                best_refresh(p.width, p.height)
            }
            Self::HighestResolution => {
                let biggest = modes
                    .iter()
                    .max_by_key(|m| u32::from(m.width) * u32::from(m.height))?;
                best_refresh(biggest.width, biggest.height)
            }
            Self::Exact {
                width,
                height,
                refresh: None,
            } => best_refresh(width, height),
            Self::Exact {
                width,
                height,
                refresh: Some(hz),
            } => {
                // Monitors report odd rates (59.951, 179.961): take the
                // closest one, within 0.5 Hz.
                let want = hz * 1000.0;
                modes
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| m.width == width && m.height == height)
                    .map(|(i, m)| (i, (f64::from(m.refresh) - want).abs()))
                    .filter(|(_, diff)| *diff <= 500.0)
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(i, _)| i)
            }
        }
    }
}

impl FromStr for ModeSpec {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "preferred" => return Ok(Self::Preferred),
            "highest-refresh" => return Ok(Self::HighestRefresh),
            "highest-resolution" => return Ok(Self::HighestResolution),
            _ => {}
        }
        let err = || {
            format!(
                "expected a mode like `1920x1080`, `1920x1080@60`, `preferred`, \
                 `highest-refresh` or `highest-resolution`, got `{s}`"
            )
        };
        let (size, refresh) = match s.split_once('@') {
            Some((size, hz)) => {
                let hz: f64 = hz.parse().map_err(|_| err())?;
                if !(hz.is_finite() && hz > 0.0 && hz < 1000.0) {
                    return Err(err());
                }
                (size, Some(hz))
            }
            None => (s, None),
        };
        let (w, h) = size.split_once('x').ok_or_else(err)?;
        let width: u16 = w.parse().map_err(|_| err())?;
        let height: u16 = h.parse().map_err(|_| err())?;
        if width == 0 || height == 0 {
            return Err(err());
        }
        Ok(Self::Exact {
            width,
            height,
            refresh,
        })
    }
}

impl fmt::Display for ModeSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Preferred => f.write_str("preferred"),
            Self::HighestRefresh => f.write_str("highest-refresh"),
            Self::HighestResolution => f.write_str("highest-resolution"),
            Self::Exact {
                width,
                height,
                refresh: None,
            } => write!(f, "{width}x{height}"),
            Self::Exact {
                width,
                height,
                refresh: Some(hz),
            } => write!(f, "{width}x{height}@{hz}"),
        }
    }
}

impl<'de> Deserialize<'de> for ModeSpec {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

fn scale<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    let v = f64::deserialize(d)?;
    if !(0.25..=10.0).contains(&v) {
        return Err(serde::de::Error::custom(format!(
            "scale must be between 0.25 and 10, got {v}"
        )));
    }
    Ok(Some(v))
}

impl crate::Config {
    /// The profile for exactly this set of connected monitors, if any.
    pub fn profile_for(&self, connected: &[OutputId<'_>]) -> Option<&Profile> {
        self.profiles.iter().find(|p| {
            p.outputs.len() == connected.len()
                && connected
                    .iter()
                    .all(|id| p.outputs.iter().any(|n| name_matches(n, *id)))
                && p.outputs
                    .iter()
                    .all(|n| connected.iter().any(|id| name_matches(n, *id)))
        })
    }

    /// A monitor's settings: its `[[output]]` entry, with the active
    /// profile's entry for it laid over.
    pub fn output_settings(&self, id: OutputId<'_>, profile: Option<&Profile>) -> OutputSettings {
        let base = self.output.iter().find(|o| name_matches(&o.name, id));
        let over = profile.and_then(|p| p.overrides.iter().find(|o| name_matches(&o.name, id)));
        OutputSettings::from(match (over, base) {
            (Some(o), Some(b)) => Some(o.or(b)),
            (Some(c), None) | (None, Some(c)) => Some(c.clone()),
            (None, None) => None,
        })
    }

    /// The monitor workspace `id` is pinned to, if any.
    pub fn workspace_output(&self, id: u8) -> Option<&str> {
        self.workspaces
            .iter()
            .find(|w| w.id == id)
            .map(|w| w.output.as_str())
    }

    /// Checks that span several entries and that serde can't express.
    pub(crate) fn validate_outputs(&self) -> Result<(), String> {
        for (i, o) in self.output.iter().enumerate() {
            if o.name.trim().is_empty() {
                return Err("an [[output]] has an empty name".into());
            }
            if self.output[..i]
                .iter()
                .any(|p| p.name.eq_ignore_ascii_case(&o.name))
            {
                return Err(format!("output `{}` is configured twice", o.name));
            }
        }
        for (i, p) in self.profiles.iter().enumerate() {
            if p.outputs.is_empty() {
                return Err(format!("profile `{}` lists no outputs", p.name));
            }
            if self.profiles[..i].iter().any(|q| q.name == p.name) {
                return Err(format!("profile `{}` is defined twice", p.name));
            }
            if let Some(o) = p
                .overrides
                .iter()
                .find(|o| !p.outputs.iter().any(|n| n.eq_ignore_ascii_case(&o.name)))
            {
                return Err(format!(
                    "profile `{}` has settings for `{}`, which is not in its `outputs`",
                    p.name, o.name
                ));
            }
        }
        let count = self.layout.workspaces;
        for (i, w) in self.workspaces.iter().enumerate() {
            if w.id == 0 || w.id > count {
                return Err(format!(
                    "workspace {} doesn't exist (layout.workspaces is {count})",
                    w.id
                ));
            }
            if self.workspaces[..i].iter().any(|v| v.id == w.id) {
                return Err(format!("workspace {} is pinned twice", w.id));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;

    const LG: OutputId<'static> = OutputId {
        connector: "DP-2",
        description: "LG Electronics LG ULTRAGEAR 606AZFM93011",
    };
    const PHILIPS: OutputId<'static> = OutputId {
        connector: "HDMI-A-1",
        description: "Philips Consumer Electronics Company PHL 242V8 0x00008CEF",
    };
    const LAPTOP: OutputId<'static> = OutputId {
        connector: "eDP-1",
        description: "BOE 0x0BCA Unknown",
    };

    const SETUP: &str = r#"
        [outputs]
        auto_arrange = "below"
        focus_at_startup = "LG Electronics LG ULTRAGEAR 606AZFM93011"

        [[output]]
        name = "LG Electronics LG ULTRAGEAR 606AZFM93011"
        mode = "1920x1080@179.961"
        position = [0, 0]
        vrr = "fullscreen"

        [[output]]
        name = "Philips Consumer Electronics Company PHL 242V8 0x00008CEF"
        mode = "1920x1080@60"
        position = [1920, 1080]

        [[output]]
        name = "eDP-1"
        position = [0, 1080]
        scale = 1.25

        [[profile]]
        name = "laptop-only"
        outputs = ["eDP-1"]

        [[profile.output]]
        name = "eDP-1"
        position = [0, 0]
        scale = 1.0

        [[workspace]]
        id = 1
        output = "LG Electronics LG ULTRAGEAR 606AZFM93011"
    "#;

    #[test]
    fn monitors_match_by_connector_or_description() {
        let c = Config::parse(SETUP).unwrap();
        let lg = c.output_settings(LG, None);
        assert_eq!(lg.position, Some([0, 0]));
        assert_eq!(lg.vrr, Vrr::Fullscreen);
        assert_eq!(
            lg.mode,
            ModeSpec::Exact {
                width: 1920,
                height: 1080,
                refresh: Some(179.961)
            }
        );
        // Connector names ignore case.
        let laptop = c.output_settings(
            OutputId {
                connector: "EDP-1",
                ..LAPTOP
            },
            None,
        );
        assert_eq!(laptop.scale, Some(1.25));

        let unknown = c.output_settings(
            OutputId {
                connector: "DP-9",
                description: "Some Projector",
            },
            None,
        );
        assert_eq!(unknown, OutputSettings::from(None));
        assert!(unknown.enabled);
        assert_eq!(unknown.mode, ModeSpec::Preferred);
    }

    #[test]
    fn profiles_apply_to_their_exact_set() {
        let c = Config::parse(SETUP).unwrap();
        assert!(c.profile_for(&[LG, PHILIPS, LAPTOP]).is_none());
        assert!(c.profile_for(&[LG, LAPTOP]).is_none());

        let undocked = c.profile_for(&[LAPTOP]).unwrap();
        assert_eq!(undocked.name, "laptop-only");
        let laptop = c.output_settings(LAPTOP, Some(undocked));
        // The profile's values win; the rest come from [[output]].
        assert_eq!(laptop.position, Some([0, 0]));
        assert_eq!(laptop.scale, Some(1.0));
    }

    #[test]
    fn workspace_pins() {
        let c = Config::parse(SETUP).unwrap();
        assert_eq!(c.workspace_output(1), Some(LG.description));
        assert_eq!(c.workspace_output(2), None);
        assert_eq!(c.outputs.auto_arrange, Side::Below);
    }

    #[test]
    fn invalid_monitor_setups_are_rejected() {
        for (text, needle) in [
            (
                "[[output]]\nname = \"DP-1\"\n[[output]]\nname = \"dp-1\"\n",
                "twice",
            ),
            ("[[profile]]\nname = \"a\"\noutputs = []\n", "no outputs"),
            (
                "[[profile]]\nname = \"a\"\noutputs = [\"eDP-1\"]\n[[profile.output]]\nname = \"DP-1\"\n",
                "not in its",
            ),
            (
                "[[workspace]]\nid = 10\noutput = \"DP-1\"\n",
                "doesn't exist",
            ),
            (
                "[[workspace]]\nid = 1\noutput = \"DP-1\"\n[[workspace]]\nid = 1\noutput = \"DP-2\"\n",
                "pinned twice",
            ),
            ("[[output]]\nname = \"DP-1\"\nscale = 0\n", "scale"),
            (
                "[[output]]\nname = \"DP-1\"\nmode = \"1920x1080@fast\"\n",
                "mode",
            ),
            ("[[output]]\nname = \"DP-1\"\ntransform = \"45\"\n", "45"),
        ] {
            let e = Config::parse(text).expect_err(text);
            assert!(e.message.contains(needle), "`{text}`: {}", e.message);
        }
    }

    #[test]
    fn mode_specs_parse_and_print() {
        for s in [
            "preferred",
            "highest-refresh",
            "highest-resolution",
            "2560x1440",
            "1920x1080@179.961",
        ] {
            assert_eq!(s.parse::<ModeSpec>().unwrap().to_string(), s);
        }
        for s in [
            "1920",
            "1920x",
            "x1080",
            "0x1080",
            "1920x1080@",
            "1920x1080@-60",
            "1920x1080@inf",
        ] {
            assert!(s.parse::<ModeSpec>().is_err(), "`{s}` should not parse");
        }
    }

    #[test]
    fn modes_are_picked_sensibly() {
        let m = |width, height, refresh, preferred| ModeInfo {
            width,
            height,
            refresh,
            preferred,
        };
        let modes = [
            m(1920, 1080, 60_000, true),
            m(1920, 1080, 179_961, false),
            m(1920, 1080, 143_981, false),
            m(2560, 1440, 59_951, false),
            m(1280, 720, 60_000, false),
        ];
        let exact = |w, h, hz| ModeSpec::Exact {
            width: w,
            height: h,
            refresh: hz,
        };
        assert_eq!(ModeSpec::Preferred.pick(&modes), Some(0));
        assert_eq!(ModeSpec::HighestRefresh.pick(&modes), Some(1));
        assert_eq!(ModeSpec::HighestResolution.pick(&modes), Some(3));
        assert_eq!(exact(1920, 1080, Some(180.0)).pick(&modes), Some(1));
        assert_eq!(exact(1920, 1080, Some(144.0)).pick(&modes), Some(2));
        assert_eq!(exact(1920, 1080, None).pick(&modes), Some(1));
        assert_eq!(exact(1920, 1080, Some(75.0)).pick(&modes), None);
        assert_eq!(exact(3840, 2160, None).pick(&modes), None);
        assert_eq!(ModeSpec::Preferred.pick(&[]), None);
        // No mode flagged preferred: the first one.
        assert_eq!(ModeSpec::Preferred.pick(&modes[1..]), Some(0));
    }
}
