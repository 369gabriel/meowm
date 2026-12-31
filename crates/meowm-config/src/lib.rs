//! The meowm configuration: schema, defaults and parsing.
//!
//! The file lives at `$XDG_CONFIG_HOME/meowm/meowm.toml`. Every key is
//! optional; anything left out takes the default shown in
//! `resources/default-config.toml`. Unknown keys are errors, so typos are
//! reported instead of silently ignored.

mod animations;
mod binds;
mod color;
mod gestures;
mod idle;
mod input;
mod night_light;
mod output;
mod rules;
pub mod shell;

use std::{
    collections::BTreeMap,
    fmt,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Deserializer};

pub use animations::{
    Animation, AnimationKind, Animations, Curve, Spring, WindowDrag, stiffness_for,
};
pub use binds::{
    Bind, Binds, Dir, KeyCombo, Mods, MouseButton, PinchDir, Trigger, default_bind_pairs,
    default_binds, merge_binds,
};
pub use color::Color;
pub use gestures::{Gestures, SwipeAxis, WorkspaceSwipe};
pub use idle::{Idle, parse_duration};
pub use input::{
    AccelProfile, ButtonMap, ClickMethod, DeviceKind, DeviceSettings, DragLock, Input,
    ScrollMethod, SendEvents,
};
pub use meowm_ipc::{Action, LayoutKind};
pub use night_light::{ClockTime, MIN_TEMPERATURE, NEUTRAL_TEMPERATURE, NightLight, Schedule};
pub use output::{
    LidClose, ModeInfo, ModeSpec, Modeline, OutputConfig, OutputId, OutputSettings, Outputs,
    Profile, Side, Transform, Vrr, WorkspacePin, name_matches,
};
pub use rules::{
    LayerRule, Match, Pattern, ResolvedLayerRules, ResolvedRules, WindowRule, resolve_layer_rules,
    resolve_rules,
};

/// The commented default config, shipped with meowm.
pub const DEFAULT_CONFIG: &str = include_str!("../../../resources/default-config.toml");

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub general: General,
    /// Extra environment variables for everything meowm starts.
    pub environment: BTreeMap<String, String>,
    pub input: Input,
    pub cursor: Cursor,
    pub layout: Layout,
    pub decoration: Decoration,
    pub animations: Animations,
    pub gestures: Gestures,
    pub wallpaper: Wallpaper,
    pub screenshot: Screenshot,
    pub idle: Idle,
    pub night_light: NightLight,
    pub osd: Osd,
    pub overview: Overview,
    pub xwayland: Xwayland,
    pub shell: shell::Shell,
    /// Key combo → binding. After [`Config::parse`] this holds the final
    /// table: defaults (if enabled) with the user's entries laid over them.
    #[serde(default)]
    pub binds: Binds,
    #[serde(rename = "rule")]
    pub rules: Vec<WindowRule>,
    #[serde(rename = "layer_rule")]
    pub layer_rules: Vec<LayerRule>,
    /// `[outputs]`: settings for all monitors.
    pub outputs: Outputs,
    /// `[[output]]`: settings per monitor.
    pub output: Vec<OutputConfig>,
    /// `[[profile]]`: settings per set of connected monitors.
    #[serde(rename = "profile")]
    pub profiles: Vec<Profile>,
    /// `[[workspace]]`: workspaces kept on a given monitor.
    #[serde(rename = "workspace")]
    pub workspaces: Vec<WorkspacePin>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            general: General::default(),
            environment: BTreeMap::new(),
            input: Input::default(),
            cursor: Cursor::default(),
            layout: Layout::default(),
            decoration: Decoration::default(),
            animations: Animations::default(),
            gestures: Gestures::default(),
            wallpaper: Wallpaper::default(),
            screenshot: Screenshot::default(),
            idle: Idle::default(),
            night_light: NightLight::default(),
            osd: Osd::default(),
            overview: Overview::default(),
            xwayland: Xwayland::default(),
            shell: shell::Shell::default(),
            binds: default_binds(),
            rules: Vec::new(),
            layer_rules: Vec::new(),
            outputs: Outputs::default(),
            output: Vec::new(),
            profiles: Vec::new(),
            workspaces: Vec::new(),
        }
    }
}

/// Which key `Mod` means in bindings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModKey {
    Super,
    Alt,
    Ctrl,
    Shift,
}

impl ModKey {
    pub const fn mods(self) -> Mods {
        match self {
            Self::Super => Mods::SUPER,
            Self::Alt => Mods::ALT,
            Self::Ctrl => Mods::CTRL,
            Self::Shift => Mods::SHIFT,
        }
    }
}

/// What Mod+dragging a tiled window does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DragTiled {
    /// It stays tiled: Mod+left-drag trades places with the window under the
    /// pointer (on any monitor), Mod+right-drag moves the split between the
    /// master and the stack.
    Swap,
    /// It starts floating and follows the pointer.
    Float,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct General {
    /// Command line run by `spawn-terminal`. Empty: `$TERMINAL`, else the
    /// first installed of [`TERMINALS`]; see [`General::terminal_command`].
    pub terminal: String,
    /// What `Mod` means in bindings.
    pub mod_key: ModKey,
    /// What `Mod` means when meowm runs as a window inside another compositor
    /// (which usually keeps Super for itself).
    pub mod_key_nested: ModKey,
    /// Focus the window (or monitor) under the pointer when the pointer
    /// moves.
    pub focus_follows_mouse: bool,
    /// When focus moves to another window on the same workspace (or onto
    /// another monitor) without the pointer doing it, jump the pointer to its
    /// center so it doesn't stay behind.
    pub warp_pointer: bool,
    /// What Mod+dragging a tiled window does.
    pub drag_tiled: DragTiled,
    /// Ask clients to draw no decorations of their own.
    pub prefer_no_csd: bool,
    /// Start from the built-in bindings (the user's `[binds]` are laid over
    /// them). Set to false to start from an empty table.
    pub default_binds: bool,
    /// Shell commands run once at startup.
    pub autostart: Vec<String>,
}

impl Default for General {
    fn default() -> Self {
        Self {
            terminal: String::new(),
            mod_key: ModKey::Super,
            mod_key_nested: ModKey::Alt,
            focus_follows_mouse: true,
            warp_pointer: true,
            drag_tiled: DragTiled::Swap,
            prefer_no_csd: true,
            default_binds: true,
            autostart: Vec::new(),
        }
    }
}

/// Terminals tried, in order, when `general.terminal` is empty and
/// `$TERMINAL` isn't set.
pub const TERMINALS: &[&str] = &[
    "kitty",
    "foot",
    "alacritty",
    "ghostty",
    "wezterm",
    "konsole",
    "kgx",
    "ptyxis",
    "gnome-terminal",
    "xfce4-terminal",
    "tilix",
    "terminator",
    "xterm",
];

impl General {
    /// The command line `spawn-terminal` runs: `terminal` when set, else
    /// `$TERMINAL`, else the first of [`TERMINALS`] found in `PATH`
    /// (`xterm` when none is).
    pub fn terminal_command(&self) -> String {
        let set = self.terminal.trim();
        if !set.is_empty() {
            return set.to_owned();
        }
        if let Ok(t) = std::env::var("TERMINAL")
            && !t.trim().is_empty()
        {
            return t;
        }
        let path = std::env::var_os("PATH").unwrap_or_default();
        TERMINALS
            .iter()
            .find(|t| std::env::split_paths(&path).any(|d| d.join(t).is_file()))
            .unwrap_or(&"xterm")
            .to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Keyboard {
    /// xkb layout(s), comma separated. Empty means the system default.
    pub layout: String,
    pub variant: String,
    pub model: String,
    pub rules: String,
    /// xkb options, e.g. `"grp:alt_shift_toggle,compose:ralt"`.
    pub options: String,
    /// Milliseconds before a held key starts repeating.
    #[serde(deserialize_with = "repeat_delay")]
    pub repeat_delay: u32,
    /// Repeats per second (0 disables repeat).
    #[serde(deserialize_with = "repeat_rate")]
    pub repeat_rate: u32,
    /// Turn Num Lock on at startup.
    pub numlock: bool,
}

impl Default for Keyboard {
    fn default() -> Self {
        Self {
            layout: String::new(),
            variant: String::new(),
            model: String::new(),
            rules: String::new(),
            options: String::new(),
            repeat_delay: 600,
            repeat_rate: 25,
            numlock: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Cursor {
    /// xcursor theme. Unset: `$XCURSOR_THEME`, then `default`.
    pub theme: Option<String>,
    /// Cursor size in logical pixels. Unset: `$XCURSOR_SIZE`, then 24.
    pub size: Option<u32>,
    /// Hide it after this long without moving it (e.g. "3s"); it comes
    /// back when it moves. Unset: always shown.
    #[serde(deserialize_with = "crate::idle::duration")]
    pub hide_after: Option<std::time::Duration>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Layout {
    /// Layout for new workspaces.
    pub default: LayoutKind,
    /// Changing the layout changes it on every workspace of every monitor.
    pub global: bool,
    /// Share of the width the master area takes (0.05–0.95).
    #[serde(deserialize_with = "ratio")]
    pub master_ratio: f64,
    /// How many windows sit in the master area.
    #[serde(deserialize_with = "master_count")]
    pub master_count: u32,
    /// New windows become the master instead of joining the stack.
    pub new_is_master: bool,
    pub gaps: Gaps,
    pub scrolling: Scrolling,
    /// No gaps when a workspace shows a single window.
    pub smart_gaps: bool,
    /// Workspaces per monitor.
    #[serde(deserialize_with = "workspace_count")]
    pub workspaces: u8,
    /// Only the workspaces in use, and one empty one after them, can be
    /// reached; an empty one between used ones closes once left, and the
    /// ones after it move up. `workspaces` is then the most there can be.
    pub dynamic_workspaces: bool,
    /// How workspaces are laid out: switching slides them up and down
    /// (vertical) or sideways, and the overview stacks them that way.
    pub workspace_direction: SwipeAxis,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            default: LayoutKind::MasterStack,
            global: false,
            master_ratio: 0.55,
            master_count: 1,
            new_is_master: false,
            gaps: Gaps::default(),
            scrolling: Scrolling::default(),
            smart_gaps: false,
            workspaces: 9,
            dynamic_workspaces: true,
            workspace_direction: SwipeAxis::Vertical,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Gaps {
    /// Between windows.
    pub inner: u16,
    /// Between windows and the monitor edge.
    pub outer: u16,
}

impl Default for Gaps {
    fn default() -> Self {
        Self { inner: 6, outer: 6 }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Decoration {
    pub border: Border,
    /// Color behind everything (until a wallpaper is set).
    pub background: Color,
    /// Rounds window corners (and their borders), in logical pixels; 0 keeps
    /// them square. Fullscreen windows are never rounded.
    #[serde(deserialize_with = "corner_radius")]
    pub corner_radius: u16,
    pub shadow: Shadow,
    pub blur: Blur,
}

/// `[decoration.blur]`: the wallpaper, blurred, behind translucent windows
/// and layer surfaces (what's behind them is the wallpaper, not other
/// windows: it is computed once per wallpaper, so it costs nearly nothing).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Blur {
    /// For all windows; `[[rule]] blur` picks windows, `[[layer_rule]]
    /// blur` layer surfaces, either way.
    pub enable: bool,
    /// Strength, in logical pixels.
    #[serde(deserialize_with = "blur_radius")]
    pub radius: u16,
}

impl Default for Blur {
    fn default() -> Self {
        Self {
            enable: false,
            radius: 20,
        }
    }
}

impl Default for Decoration {
    fn default() -> Self {
        Self {
            border: Border::default(),
            background: Color::rgb(0x1e, 0x1e, 0x2e),
            corner_radius: 8,
            shadow: Shadow::default(),
            blur: Blur::default(),
        }
    }
}

/// `[wallpaper]`: an image behind everything.
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Wallpaper {
    /// PNG, JPEG or WebP; `~` is your home. Unset: just the background
    /// color. `[[output]] wallpaper = "..."` sets one per monitor.
    pub path: Option<String>,
    pub mode: WallpaperMode,
    /// More folders for the settings' wallpaper picker, besides the usual
    /// ones (`~/Pictures/Wallpapers`...) and the current wallpaper's.
    pub folders: Vec<String>,
}

/// `[xwayland]`: X11 apps, through xwayland-satellite.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Xwayland {
    pub enable: bool,
    /// The xwayland-satellite program (0.7 or newer). It only starts when
    /// an X11 app does.
    pub path: String,
}

impl Default for Xwayland {
    fn default() -> Self {
        Self {
            enable: true,
            path: "xwayland-satellite".into(),
        }
    }
}

/// `[osd]`: the volume and brightness popup.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Osd {
    pub enable: bool,
    /// How long it stays after the last change, in milliseconds.
    pub timeout_ms: u32,
}

impl Default for Osd {
    fn default() -> Self {
        Self {
            enable: true,
            timeout_ms: 1500,
        }
    }
}

/// `[overview]`: every workspace of a monitor at once, zoomed out.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Overview {
    /// Workspaces' size, relative to the monitor (0.1–0.9).
    #[serde(deserialize_with = "overview_zoom")]
    pub zoom: f64,
    /// Laid over the wallpaper behind the workspaces.
    pub backdrop: Color,
    /// Each workspace's background.
    pub workspace: Color,
    /// The focused workspace's outline.
    pub active: Color,
    /// Workspaces' corner radius.
    pub corner_radius: u16,
}

impl Default for Overview {
    fn default() -> Self {
        Self {
            zoom: 0.5,
            backdrop: Color::rgba(0, 0, 0, 0x99),
            workspace: Color::rgba(0xff, 0xff, 0xff, 0x14),
            active: Color::rgba(0xff, 0xff, 0xff, 0x80),
            corner_radius: 12,
        }
    }
}

fn overview_zoom<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    ranged(d, 0.1, 0.9, "zoom")
}

/// `[screenshot]`: where screenshots go.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Screenshot {
    /// File name, with strftime fields (`%Y-%m-%d`...) for the time; `~`
    /// is your home. Folders are created as needed.
    pub path: String,
    /// Save to `path`.
    pub save: bool,
    /// Copy to the clipboard.
    pub copy: bool,
    /// Show a notification saying where it went.
    pub notify: bool,
}

impl Default for Screenshot {
    fn default() -> Self {
        Self {
            path: "~/Pictures/Screenshots/Screenshot from %Y-%m-%d %H-%M-%S.png".into(),
            save: true,
            copy: true,
            notify: true,
        }
    }
}

/// How a wallpaper is fitted to a monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum WallpaperMode {
    /// Cover the whole monitor, cropping what sticks out.
    #[default]
    Fill,
    /// Show the whole image, with the background color around it.
    Fit,
    /// Stretch to the monitor, ignoring the image's proportions.
    Stretch,
    /// Unscaled, in the middle.
    Center,
    /// Unscaled, repeated from the top-left corner.
    Tile,
}

/// `path` with a leading `~` replaced by the home directory.
pub fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default();
            home.join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(path),
    }
}

/// A soft shadow under windows.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Shadow {
    pub enable: bool,
    /// Only under floating windows (tiled ones sit side by side).
    pub floating_only: bool,
    /// How far the shadow fades out, in logical pixels.
    #[serde(deserialize_with = "shadow_softness")]
    pub softness: u16,
    /// How much bigger than the window the shadow is.
    #[serde(deserialize_with = "shadow_spread")]
    pub spread: i16,
    /// Shift `[x, y]`; positive y puts the shadow lower, as if lit from above.
    pub offset: [i16; 2],
    pub color: Color,
}

impl Default for Shadow {
    fn default() -> Self {
        Self {
            enable: true,
            floating_only: false,
            softness: 10,
            spread: 5,
            offset: [0, 5],
            color: Color::rgba(0, 0, 0, 0x77),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Border {
    /// Width in logical pixels; 0 disables borders.
    pub width: u16,
    pub active: Color,
    pub inactive: Color,
    pub urgent: Color,
}

impl Default for Border {
    fn default() -> Self {
        Self {
            width: 2,
            active: Color::rgb(0xcb, 0xa6, 0xf7),
            inactive: Color::rgb(0x31, 0x32, 0x44),
            urgent: Color::rgb(0xf3, 0x8b, 0xa8),
        }
    }
}

fn ranged<'de, D, T>(d: D, lo: T, hi: T, what: &str) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + PartialOrd + fmt::Display + Copy,
{
    let v = T::deserialize(d)?;
    if v < lo || v > hi {
        return Err(serde::de::Error::custom(format!(
            "{what} must be between {lo} and {hi}, got {v}"
        )));
    }
    Ok(v)
}

fn corner_radius<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
    ranged(d, 0, 256, "corner_radius")
}

fn blur_radius<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
    ranged(d, 1, 200, "radius")
}

fn shadow_softness<'de, D: Deserializer<'de>>(d: D) -> Result<u16, D::Error> {
    ranged(d, 0, 256, "softness")
}

fn shadow_spread<'de, D: Deserializer<'de>>(d: D) -> Result<i16, D::Error> {
    ranged(d, -128, 128, "spread")
}

/// The scrolling layout.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Scrolling {
    /// A new column's share of the monitor's width (0.1–1.0).
    #[serde(deserialize_with = "column_width")]
    pub column_width: f64,
    /// Keep the focused column in the middle of the monitor.
    pub center_focused: bool,
}

impl Default for Scrolling {
    fn default() -> Self {
        Self {
            column_width: 0.5,
            center_focused: false,
        }
    }
}

fn column_width<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    ranged(d, 0.1, 1.0, "column_width")
}

fn ratio<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    ranged(d, 0.05, 0.95, "master_ratio")
}

fn master_count<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    ranged(d, 0, 64, "master_count")
}

fn workspace_count<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    ranged(d, 1, 64, "workspaces")
}

fn repeat_delay<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    ranged(d, 0, 10_000, "repeat_delay")
}

fn repeat_rate<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    ranged(d, 0, 1_000, "repeat_rate")
}

/// A config that could not be loaded, with the location of the problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub path: Option<PathBuf>,
    /// 1-based line and column, when known.
    pub location: Option<(usize, usize)>,
    /// One-line description, for notifications.
    pub message: String,
    /// Multi-line description with the offending source line, for terminals.
    pub detail: String,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(path) = &self.path {
            write!(f, "{}", path.display())?;
            if let Some((line, col)) = self.location {
                write!(f, ":{line}:{col}")?;
            }
            write!(f, ": ")?;
        } else if let Some((line, col)) = self.location {
            write!(f, "line {line}, column {col}: ")?;
        }
        f.write_str(&self.message)
    }
}

impl std::error::Error for ConfigError {}

impl Config {
    /// The way fingers move to swipe between workspaces.
    pub fn workspace_swipe_axis(&self) -> SwipeAxis {
        self.gestures
            .workspace_swipe
            .direction
            .unwrap_or(self.layout.workspace_direction)
    }

    /// Parses a config file's text and resolves the final binding table.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let mut config: Config = toml::from_str(text).map_err(|e| {
            let location = e.span().map(|span| line_col(text, span.start));
            ConfigError {
                path: None,
                location,
                message: e.message().trim().to_owned(),
                detail: e.to_string().trim_end().to_owned(),
            }
        })?;

        let user = std::mem::take(&mut config.binds);
        let base = if config.general.default_binds {
            default_binds()
        } else {
            Binds::new()
        };
        config.binds = merge_binds(base, user);
        config
            .validate_outputs()
            .and_then(|()| config.shell.validate())
            .map_err(|message| ConfigError {
                path: None,
                location: None,
                detail: message.clone(),
                message,
            })?;
        Ok(config)
    }

    /// Reads and parses the file at `path`.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|e| ConfigError {
            path: Some(path.to_owned()),
            location: None,
            message: format!("cannot read the file: {e}"),
            detail: format!("cannot read the file: {e}"),
        })?;
        Self::parse(&text).map_err(|mut e| {
            e.path = Some(path.to_owned());
            e
        })
    }

    /// `$XDG_CONFIG_HOME/meowm/meowm.toml`, falling back to `~/.config`.
    pub fn default_path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("/etc/xdg"));
        base.join("meowm").join("meowm.toml")
    }

    /// Rules matching a window, combined.
    pub fn rules_for(&self, app_id: Option<&str>, title: Option<&str>) -> ResolvedRules {
        resolve_rules(&self.rules, app_id, title)
    }

    /// Rules matching a layer surface, combined: meowm-shell's own surfaces
    /// start from their `[shell]` settings, `[[layer_rule]]`s go over that.
    pub fn layer_rules_for(&self, namespace: &str) -> ResolvedLayerRules {
        let theme = &self.shell.theme;
        let base = match namespace {
            "meowm-bar" => ResolvedLayerRules {
                blur: self.shell.bar.blur,
                corner_radius: 0,
                background_alpha: theme.background.a,
            },
            "meowm-launcher" => ResolvedLayerRules {
                blur: self.shell.launcher.blur,
                corner_radius: theme.panel_radius.round() as u16,
                background_alpha: theme.panel.a,
            },
            // The shell gives each card's area (ext-background-effect);
            // cards are rounded like this.
            "meowm-notifications" => ResolvedLayerRules {
                blur: self.shell.notifications.blur,
                corner_radius: (theme.radius * 1.5).round() as u16,
                background_alpha: theme.panel.a,
            },
            _ => ResolvedLayerRules::default(),
        };
        resolve_layer_rules(base, &self.layer_rules, namespace)
    }

    /// How to blur behind the popups of a layer surface with `namespace`,
    /// if they're blurred: meowm-shell's panels hang from its bar.
    pub fn layer_popup_blur(&self, namespace: &str) -> Option<ResolvedLayerRules> {
        let theme = &self.shell.theme;
        (namespace == "meowm-bar" && self.shell.panels.blur).then(|| ResolvedLayerRules {
            blur: true,
            corner_radius: theme.panel_radius.round() as u16,
            background_alpha: theme.panel.a,
        })
    }

    /// Whether anything may be blurred, so the blurred wallpaper is needed.
    pub fn blur_in_use(&self) -> bool {
        let shell = &self.shell;
        self.decoration.blur.enable
            || self.rules.iter().any(|r| r.blur == Some(true))
            || self.layer_rules.iter().any(|r| r.blur == Some(true))
            || (shell.enable
                && (shell.bar.blur
                    || shell.panels.blur
                    || shell.launcher.blur
                    || shell.notifications.blur))
    }
}

fn line_col(text: &str, offset: usize) -> (usize, usize) {
    let before = &text[..offset.min(text.len())];
    let line = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    (line, col)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_file_matches_built_in_defaults() {
        let parsed = Config::parse(DEFAULT_CONFIG).unwrap_or_else(|e| panic!("{}", e.detail));
        assert_eq!(parsed, Config::default());
    }

    #[test]
    fn the_swipe_follows_the_workspaces() {
        let c = Config::default();
        assert_eq!(c.layout.workspace_direction, SwipeAxis::Vertical);
        assert_eq!(c.workspace_swipe_axis(), SwipeAxis::Vertical);
        let c = Config::parse("[layout]\nworkspace_direction = \"horizontal\"").unwrap();
        assert_eq!(c.workspace_swipe_axis(), SwipeAxis::Horizontal);
        // Set on its own, the swipe keeps its way.
        let c = Config::parse("[gestures.workspace_swipe]\ndirection = \"horizontal\"").unwrap();
        assert_eq!(c.layout.workspace_direction, SwipeAxis::Vertical);
        assert_eq!(c.workspace_swipe_axis(), SwipeAxis::Horizontal);
    }

    #[test]
    fn default_file_lists_every_default_bind() {
        // With the built-in defaults off, the file alone must still produce
        // the full default table, so it documents every binding.
        let text = DEFAULT_CONFIG.replace("default_binds = true", "default_binds = false");
        assert_ne!(
            text, DEFAULT_CONFIG,
            "default config must set default_binds"
        );
        let parsed = Config::parse(&text).unwrap();
        assert_eq!(parsed.binds, default_binds());
    }

    #[test]
    fn default_file_examples_are_valid() {
        // Uncomment the example settings (`# key = …`, `# [table]`), not
        // the prose, and check that the result still parses.
        let uncommented: String = DEFAULT_CONFIG
            .lines()
            .map(|line| {
                let Some(rest) = line.strip_prefix("# ") else {
                    return format!("{line}\n");
                };
                let key = rest.split(" = ").next().unwrap_or("");
                let is_setting = rest.contains(" = ")
                    && !key.is_empty()
                    && key.chars().all(|c| {
                        c.is_ascii_lowercase()
                            || c == '_'
                            || c == '"'
                            || c == '+'
                            || c.is_ascii_alphanumeric()
                    });
                let is_table = rest.starts_with('[') && rest.trim_end().ends_with(']');
                if is_table || is_setting {
                    format!("{rest}\n")
                } else {
                    format!("{line}\n")
                }
            })
            .collect();
        assert!(
            uncommented.contains("\n[[profile.output]]\n"),
            "examples were not uncommented"
        );
        let c = Config::parse(&uncommented).unwrap_or_else(|e| panic!("{}", e.detail));
        assert!(!c.output.is_empty() && !c.profiles.is_empty() && !c.rules.is_empty());
        assert!(c.input.touchpad.tap.is_some());
    }

    #[test]
    fn empty_config_is_default() {
        assert_eq!(Config::parse("").unwrap(), Config::default());
    }

    #[test]
    fn partial_config_keeps_other_defaults() {
        let c = Config::parse(
            r#"
            [layout]
            master_ratio = 0.6
            gaps = { inner = 1 }

            [input.keyboard]
            layout = "br"
            "#,
        )
        .unwrap();
        assert_eq!(c.layout.master_ratio, 0.6);
        assert_eq!(c.layout.gaps, Gaps { inner: 1, outer: 6 });
        assert_eq!(c.input.keyboard.layout, "br");
        assert_eq!(c.input.keyboard.repeat_rate, 25);
        assert_eq!(c.binds, default_binds());
    }

    #[test]
    fn decoration_settings() {
        let c = Config::parse(
            r##"
            [decoration]
            corner_radius = 0
            shadow = { enable = false, offset = [2, -3], color = "#0008" }
            "##,
        )
        .unwrap();
        assert_eq!(c.decoration.corner_radius, 0);
        assert!(!c.decoration.shadow.enable);
        assert_eq!(c.decoration.shadow.offset, [2, -3]);
        assert_eq!(c.decoration.shadow.color, Color::rgba(0, 0, 0, 0x88));
        assert_eq!(c.decoration.shadow.softness, 10);
        assert!(Config::parse("[decoration]\ncorner_radius = 1000").is_err());
        assert!(Config::parse("[decoration.shadow]\nspread = -500").is_err());
    }

    #[test]
    fn user_binds_layer_over_defaults() {
        let c = Config::parse(
            r#"
            [binds]
            "Mod+Q" = "none"
            "Mod+Return" = { action = "spawn foot", repeat = false }
            "XF86AudioMute" = { action = "spawn-sh wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle", allow_when_locked = true }
            "#,
        )
        .unwrap();
        assert!(!c.binds.contains_key(&"Mod+Q".parse().unwrap()));
        let ret = &c.binds[&"Mod+Return".parse().unwrap()];
        assert_eq!(ret.action, "spawn foot".parse().unwrap());
        assert!(!ret.repeat);
        assert!(c.binds[&"XF86AudioMute".parse().unwrap()].allow_when_locked);
    }

    #[test]
    fn shell_blur_settings_are_layer_rules() {
        let c = Config::default();
        assert!(!c.blur_in_use());
        assert!(!c.layer_rules_for("meowm-bar").blur);

        let c = Config::parse(
            r#"
            [shell.bar]
            blur = true
            [shell.launcher]
            blur = true
            [shell.theme]
            panel_radius = 10.0
            "#,
        )
        .unwrap();
        assert!(c.blur_in_use());
        let bar = c.layer_rules_for("meowm-bar");
        assert!(bar.blur);
        assert_eq!(bar.corner_radius, 0);
        let launcher = c.layer_rules_for("meowm-launcher");
        assert!(launcher.blur);
        assert_eq!(launcher.corner_radius, 10);
        assert!(!c.layer_rules_for("meowm-notifications").blur);
        assert!(!c.layer_rules_for("waybar").blur);
        assert_eq!(c.layer_popup_blur("meowm-bar"), None);

        let c = Config::parse("[shell.panels]\nblur = true\n[shell.notifications]\nblur = true\n")
            .unwrap();
        assert!(c.blur_in_use());
        let panels = c.layer_popup_blur("meowm-bar").unwrap();
        assert_eq!(panels.corner_radius, 12);
        assert_eq!(panels.background_alpha, 0xf5, "the theme's panel color");
        assert_eq!(c.layer_popup_blur("waybar"), None);
        let notes = c.layer_rules_for("meowm-notifications");
        assert!(notes.blur);
        assert_eq!(notes.corner_radius, 9);
        assert!(!c.layer_rules_for("meowm-bar").blur);

        // A layer rule goes over the shell's setting.
        let c = Config::parse(
            r#"
            [shell.bar]
            blur = true
            [[layer_rule]]
            namespace = "^meowm-bar$"
            blur = false
            "#,
        )
        .unwrap();
        assert!(!c.layer_rules_for("meowm-bar").blur);

        // No shell, no blurred wallpaper needed for it.
        let c = Config::parse("[shell]\nenable = false\n[shell.bar]\nblur = true\n").unwrap();
        assert!(!c.blur_in_use());
    }

    #[test]
    fn default_binds_can_be_disabled() {
        let c = Config::parse(
            r#"
            [general]
            default_binds = false

            [binds]
            "Mod+Return" = "spawn-terminal"
            "#,
        )
        .unwrap();
        assert_eq!(c.binds.len(), 1);
    }

    #[test]
    fn errors_point_at_the_problem() {
        let text = "[layout]\nmaster_ratio = 0.55\ngapz = 3\n";
        let e = Config::parse(text).unwrap_err();
        assert_eq!(e.location.map(|l| l.0), Some(3));
        assert!(e.message.contains("gapz"), "{}", e.message);

        let text = "[binds]\n\"Mod+Q\" = \"close\"\n\"Mod+W\" = \"frobnicate\"\n";
        let e = Config::parse(text).unwrap_err();
        assert_eq!(e.location.map(|l| l.0), Some(3));
        assert!(e.message.contains("frobnicate"), "{}", e.message);

        let text = "[layout]\nmaster_ratio = 1.5\n";
        let e = Config::parse(text).unwrap_err();
        assert_eq!(e.location.map(|l| l.0), Some(2));
        assert!(e.message.contains("between"), "{}", e.message);

        let text = "[decoration.border]\nactive = \"red\"\n";
        assert!(Config::parse(text).is_err());
    }

    #[test]
    fn rules_resolve_in_order() {
        let c = Config::parse(
            r#"
            [[rule]]
            match = { app_id = "^firefox$" }
            floating = false
            workspace = 2

            [[rule]]
            match = { app_id = "^firefox$", title = "^Picture-in-Picture$" }
            floating = true
            size = [480, 270]
            "#,
        )
        .unwrap();
        let pip = c.rules_for(Some("firefox"), Some("Picture-in-Picture"));
        assert_eq!(pip.floating, Some(true));
        assert_eq!(pip.workspace, Some(2));
        assert_eq!(pip.size, Some([480, 270]));

        let main = c.rules_for(Some("firefox"), Some("Mozilla Firefox"));
        assert_eq!(main.floating, Some(false));

        assert_eq!(c.rules_for(Some("kitty"), None), ResolvedRules::default());
        assert!(Config::parse("[[rule]]\nmatch = { app_id = \"(\" }\n").is_err());
    }
}
