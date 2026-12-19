use std::{fmt, str::FromStr};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A screen direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Up => "up",
            Self::Down => "down",
        }
    }
}

/// A monitor: the neighbor in a direction, or one by name (connector or
/// "make model serial").
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MonitorTarget {
    Dir(Direction),
    Name(String),
}

impl FromStr for MonitorTarget {
    type Err = ParseActionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.is_empty() {
            return Err(ParseActionError::new(
                "expected a direction (left, right, up, down) or a monitor name",
            ));
        }
        Ok(s.parse().map_or_else(|_| Self::Name(s.into()), Self::Dir))
    }
}

impl fmt::Display for MonitorTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dir(d) => f.write_str(d.as_str()),
            Self::Name(n) => f.write_str(n),
        }
    }
}

impl FromStr for Direction {
    type Err = ParseActionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "left" => Ok(Self::Left),
            "right" => Ok(Self::Right),
            "up" => Ok(Self::Up),
            "down" => Ok(Self::Down),
            _ => Err(ParseActionError::new(format!(
                "expected a direction (left, right, up, down), got `{s}`"
            ))),
        }
    }
}

/// Which window a `focus` or `move` action targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FocusTarget {
    /// The nearest window in a screen direction.
    Dir(Direction),
    /// The next window in stack order (wraps around).
    Next,
    /// The previous window in stack order (wraps around).
    Prev,
    /// The first master window.
    Master,
}

impl FromStr for FocusTarget {
    type Err = ParseActionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "next" => Ok(Self::Next),
            "prev" => Ok(Self::Prev),
            "master" => Ok(Self::Master),
            _ => s.parse().map(Self::Dir).map_err(|_| {
                ParseActionError::new(format!(
                    "expected left, right, up, down, next, prev or master, got `{s}`"
                ))
            }),
        }
    }
}

impl fmt::Display for FocusTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dir(d) => f.write_str(d.as_str()),
            Self::Next => f.write_str("next"),
            Self::Prev => f.write_str("prev"),
            Self::Master => f.write_str("master"),
        }
    }
}

/// Which workspace a workspace action targets, on the focused monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkspaceTarget {
    /// A workspace number, starting at 1.
    Index(u8),
    Next,
    Prev,
    /// The previously active workspace (back-and-forth).
    Last,
}

impl FromStr for WorkspaceTarget {
    type Err = ParseActionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "next" => Ok(Self::Next),
            "prev" => Ok(Self::Prev),
            "last" => Ok(Self::Last),
            _ => match s.parse::<u8>() {
                Ok(n) if n >= 1 => Ok(Self::Index(n)),
                _ => Err(ParseActionError::new(format!(
                    "expected a workspace number (1-255), next, prev or last, got `{s}`"
                ))),
            },
        }
    }
}

impl fmt::Display for WorkspaceTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Index(n) => write!(f, "{n}"),
            Self::Next => f.write_str("next"),
            Self::Prev => f.write_str("prev"),
            Self::Last => f.write_str("last"),
        }
    }
}

/// A tiling layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LayoutKind {
    /// Masters on the left, the rest stacked on the right.
    #[default]
    MasterStack,
    /// One window at a time, filling the area.
    Monocle,
    /// An even grid.
    Grid,
    /// Masters in the middle, the rest split between the left and right columns.
    CenteredMaster,
    /// Windows side by side in columns on a strip wider than the monitor,
    /// which scrolls to show the focused one.
    Scrolling,
}

impl LayoutKind {
    pub const ALL: [LayoutKind; 5] = [
        Self::MasterStack,
        Self::Monocle,
        Self::Grid,
        Self::CenteredMaster,
        Self::Scrolling,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MasterStack => "master-stack",
            Self::Monocle => "monocle",
            Self::Grid => "grid",
            Self::CenteredMaster => "centered-master",
            Self::Scrolling => "scrolling",
        }
    }

    /// The next layout in [`LayoutKind::ALL`] order, wrapping around.
    pub fn cycle(self, forward: bool) -> Self {
        let i = Self::ALL.iter().position(|k| *k == self).unwrap_or(0);
        let n = Self::ALL.len();
        Self::ALL[if forward {
            (i + 1) % n
        } else {
            (i + n - 1) % n
        }]
    }
}

impl FromStr for LayoutKind {
    type Err = ParseActionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|k| k.as_str() == s)
            .ok_or_else(|| {
                ParseActionError::new(format!(
                    "expected a layout (master-stack, monocle, grid, centered-master, scrolling), got `{s}`"
                ))
            })
    }
}

impl fmt::Display for LayoutKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for LayoutKind {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for LayoutKind {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// Which layout a `layout` action switches to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LayoutTarget {
    Set(LayoutKind),
    Next,
    Prev,
}

impl FromStr for LayoutTarget {
    type Err = ParseActionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "next" => Ok(Self::Next),
            "prev" => Ok(Self::Prev),
            _ => s.parse().map(Self::Set),
        }
    }
}

impl fmt::Display for LayoutTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Set(k) => f.write_str(k.as_str()),
            Self::Next => f.write_str("next"),
            Self::Prev => f.write_str("prev"),
        }
    }
}

/// What a `screenshot` takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScreenshotTarget {
    /// A rectangle dragged out with the mouse.
    Region,
    /// The focused window.
    Window,
    /// The focused monitor.
    Output,
    /// Every monitor, side by side as they are arranged.
    All,
}

impl FromStr for ScreenshotTarget {
    type Err = ParseActionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "region" => Ok(Self::Region),
            "window" => Ok(Self::Window),
            "output" => Ok(Self::Output),
            "all" => Ok(Self::All),
            _ => Err(ParseActionError::new(format!(
                "unknown screenshot target `{s}`: use region, window, output or all"
            ))),
        }
    }
}

impl fmt::Display for ScreenshotTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Region => "region",
            Self::Window => "window",
            Self::Output => "output",
            Self::All => "all",
        })
    }
}

/// Where a screenshot goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScreenshotDest {
    /// The clipboard only.
    Copy,
    /// A file only.
    Save,
    /// Both.
    Both,
}

impl ScreenshotDest {
    pub const fn copy(self) -> bool {
        matches!(self, Self::Copy | Self::Both)
    }

    pub const fn save(self) -> bool {
        matches!(self, Self::Save | Self::Both)
    }
}

impl FromStr for ScreenshotDest {
    type Err = ParseActionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "copy" => Ok(Self::Copy),
            "save" => Ok(Self::Save),
            "both" => Ok(Self::Both),
            _ => Err(ParseActionError::new(format!(
                "unknown screenshot destination `{s}`: use copy, save or both"
            ))),
        }
    }
}

impl fmt::Display for ScreenshotDest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Copy => "copy",
            Self::Save => "save",
            Self::Both => "both",
        })
    }
}

/// What an `overview` action does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OverviewTarget {
    Toggle,
    Open,
    Close,
}

impl FromStr for OverviewTarget {
    type Err = ParseActionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "toggle" => Ok(Self::Toggle),
            "open" => Ok(Self::Open),
            "close" => Ok(Self::Close),
            _ => Err(ParseActionError::new(format!(
                "unknown overview action `{s}`: use toggle, open or close"
            ))),
        }
    }
}

impl fmt::Display for OverviewTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Toggle => "toggle",
            Self::Open => "open",
            Self::Close => "close",
        })
    }
}

/// What a `media` action asks the music or video player to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaCommand {
    PlayPause,
    Play,
    Pause,
    Stop,
    Next,
    Previous,
}

impl MediaCommand {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PlayPause => "play-pause",
            Self::Play => "play",
            Self::Pause => "pause",
            Self::Stop => "stop",
            Self::Next => "next",
            Self::Previous => "previous",
        }
    }
}

impl FromStr for MediaCommand {
    type Err = ParseActionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        [
            Self::PlayPause,
            Self::Play,
            Self::Pause,
            Self::Stop,
            Self::Next,
            Self::Previous,
        ]
        .into_iter()
        .find(|c| c.as_str() == s)
        .ok_or_else(|| {
            ParseActionError::new(format!(
                "unknown media command `{s}`: use play-pause, play, pause, stop, next or previous"
            ))
        })
    }
}

/// What a `night-light` action does: `on` and `off` override the
/// schedule, `auto` goes back to it, `toggle` flips what shows now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NightLightMode {
    On,
    Off,
    Toggle,
    Auto,
}

impl NightLightMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
            Self::Toggle => "toggle",
            Self::Auto => "auto",
        }
    }
}

impl FromStr for NightLightMode {
    type Err = ParseActionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        [Self::On, Self::Off, Self::Toggle, Self::Auto]
            .into_iter()
            .find(|c| c.as_str() == s)
            .ok_or_else(|| {
                ParseActionError::new(format!(
                    "unknown night-light mode `{s}`: use on, off, toggle or auto"
                ))
            })
    }
}

/// A value that is either set outright (`0.5`) or changed relative to the
/// current value (`+0.05`, `-1`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Adjust<T> {
    Set(T),
    Delta(T),
}

impl<T: Copy + std::ops::Add<Output = T>> Adjust<T> {
    pub fn apply(self, current: T) -> T {
        match self {
            Self::Set(v) => v,
            Self::Delta(d) => current + d,
        }
    }
}

impl<T: FromStr> FromStr for Adjust<T> {
    type Err = ParseActionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let relative = s.starts_with('+') || s.starts_with('-');
        let value = s
            .trim_start_matches('+')
            .parse::<T>()
            .ok()
            .or_else(|| s.parse::<T>().ok());
        match value {
            Some(v) if relative => Ok(Self::Delta(v)),
            Some(v) => Ok(Self::Set(v)),
            None => Err(ParseActionError::new(format!(
                "expected a number like `0.5`, `+0.05` or `-1`, got `{s}`"
            ))),
        }
    }
}

impl<T: fmt::Display + PartialOrd + Default> fmt::Display for Adjust<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Set(v) => write!(f, "{v}"),
            Self::Delta(v) if *v < T::default() => write!(f, "{v}"),
            Self::Delta(v) => write!(f, "+{v}"),
        }
    }
}

/// Things meowm-shell does, asked for by a binding: meowm passes them on
/// to the shell as [`crate::Event::Shell`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ShellAction {
    /// Open (or close) the app launcher.
    Launcher,
    /// Open (or close) the notification center.
    Notifications,
    /// Open (or close) the power menu.
    PowerMenu,
    /// Turn do-not-disturb on or off.
    DoNotDisturb,
    /// Close the notification popups (they stay in the center).
    DismissNotifications,
    /// Open (or bring back) the settings window.
    Settings,
}

impl ShellAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Launcher => "launcher",
            Self::Notifications => "notifications",
            Self::PowerMenu => "power-menu",
            Self::DoNotDisturb => "do-not-disturb",
            Self::DismissNotifications => "dismiss-notifications",
            Self::Settings => "settings",
        }
    }

    pub const ALL: [Self; 6] = [
        Self::Launcher,
        Self::Notifications,
        Self::PowerMenu,
        Self::DoNotDisturb,
        Self::DismissNotifications,
        Self::Settings,
    ];
}

/// Everything a keybinding, gesture or IPC request can do.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Does nothing. Binding a default key to `none` unbinds it.
    None,
    /// Run a program directly (no shell): `spawn kitty --single-instance`.
    Spawn(Vec<String>),
    /// Run a command line through `sh -c`: `spawn-sh grim - | wl-copy`.
    SpawnSh(String),
    /// Run the terminal from `general.terminal`.
    SpawnTerminal,
    /// Ask the focused window to close.
    Close,
    /// Exit meowm.
    Quit,
    /// Re-read the config file now.
    ReloadConfig,
    Focus(FocusTarget),
    /// Swap the focused window with the target window.
    Move(FocusTarget),
    /// Swap the focused window with the first master (or the first stack
    /// window if it already is the master).
    SwapMaster,
    Workspace(WorkspaceTarget),
    MoveToWorkspace(WorkspaceTarget),
    ToggleFloating,
    ToggleFullscreen,
    Layout(LayoutTarget),
    MasterRatio(Adjust<f64>),
    MasterCount(Adjust<i32>),
    /// The focused column's share of the width, in the scrolling layout.
    ColumnWidth(Adjust<f64>),
    /// Zoom out to every workspace of each monitor, and back.
    Overview(OverviewTarget),
    FocusMonitor(MonitorTarget),
    MoveToMonitor(Direction),
    MoveWorkspaceToMonitor(Direction),
    /// Take a screenshot: `screenshot region` (pick, then choose where it
    /// goes), or `screenshot output copy` (straight to the clipboard).
    /// Without a destination: `[screenshot]`'s save and copy (the region
    /// picker asks).
    Screenshot(ScreenshotTarget, Option<ScreenshotDest>),
    /// Speaker volume in percent: `volume +5`, `volume -5`, `volume 50`.
    Volume(Adjust<i32>),
    /// Mute or unmute the speakers.
    Mute,
    /// Mute or unmute the microphone.
    MicMute,
    /// Control the music or video player that played last.
    Media(MediaCommand),
    /// Screen brightness in percent: `brightness +5`, `brightness 30`.
    Brightness(Adjust<i32>),
    /// Lock the screen.
    Lock,
    /// Warmer colors at night: `night-light toggle`, `night-light auto`.
    NightLight(NightLightMode),
    /// Turn the monitors off until the next input.
    PowerOffMonitors,
    /// Suspend the computer.
    Suspend,
    /// Something meowm-shell does: the launcher, the notification center...
    Shell(ShellAction),
}

impl Action {
    /// The verb of this action as written in the config.
    pub const fn verb(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Spawn(_) => "spawn",
            Self::SpawnSh(_) => "spawn-sh",
            Self::SpawnTerminal => "spawn-terminal",
            Self::Close => "close",
            Self::Quit => "quit",
            Self::ReloadConfig => "reload-config",
            Self::Focus(_) => "focus",
            Self::Move(_) => "move",
            Self::SwapMaster => "swap-master",
            Self::Workspace(_) => "workspace",
            Self::MoveToWorkspace(_) => "move-to-workspace",
            Self::ToggleFloating => "toggle-floating",
            Self::ToggleFullscreen => "toggle-fullscreen",
            Self::Layout(_) => "layout",
            Self::MasterRatio(_) => "master-ratio",
            Self::MasterCount(_) => "master-count",
            Self::ColumnWidth(_) => "column-width",
            Self::Overview(_) => "overview",
            Self::FocusMonitor(_) => "focus-monitor",
            Self::MoveToMonitor(_) => "move-to-monitor",
            Self::MoveWorkspaceToMonitor(_) => "move-workspace-to-monitor",
            Self::Screenshot(..) => "screenshot",
            Self::Volume(_) => "volume",
            Self::Mute => "mute",
            Self::MicMute => "mic-mute",
            Self::Media(_) => "media",
            Self::Brightness(_) => "brightness",
            Self::Lock => "lock",
            Self::PowerOffMonitors => "power-off-monitors",
            Self::NightLight(_) => "night-light",
            Self::Suspend => "suspend",
            Self::Shell(a) => a.as_str(),
        }
    }
}

/// An action string that could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseActionError(String);

impl ParseActionError {
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

impl fmt::Display for ParseActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ParseActionError {}

impl FromStr for Action {
    type Err = ParseActionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        let (verb, rest) = match s.split_once(char::is_whitespace) {
            Some((verb, rest)) => (verb, rest.trim()),
            None => (s, ""),
        };

        let no_args = |action: Action| {
            if rest.is_empty() {
                Ok(action)
            } else {
                Err(ParseActionError::new(format!(
                    "`{verb}` takes no arguments, got `{rest}`"
                )))
            }
        };
        let one_arg = || {
            if rest.is_empty() {
                Err(ParseActionError::new(format!("`{verb}` needs an argument")))
            } else if rest.contains(char::is_whitespace) {
                Err(ParseActionError::new(format!(
                    "`{verb}` takes one argument, got `{rest}`"
                )))
            } else {
                Ok(rest)
            }
        };

        match verb {
            "none" => no_args(Self::None),
            "spawn" => {
                let argv = split_command_line(rest)?;
                if argv.is_empty() {
                    Err(ParseActionError::new("`spawn` needs a command"))
                } else {
                    Ok(Self::Spawn(argv))
                }
            }
            "spawn-sh" => {
                if rest.is_empty() {
                    Err(ParseActionError::new("`spawn-sh` needs a command"))
                } else {
                    Ok(Self::SpawnSh(rest.to_owned()))
                }
            }
            "spawn-terminal" => no_args(Self::SpawnTerminal),
            "close" => no_args(Self::Close),
            "quit" => no_args(Self::Quit),
            "reload-config" => no_args(Self::ReloadConfig),
            "focus" => one_arg()?.parse().map(Self::Focus),
            "move" => one_arg()?.parse().map(Self::Move),
            "swap-master" => no_args(Self::SwapMaster),
            "workspace" => one_arg()?.parse().map(Self::Workspace),
            "move-to-workspace" => one_arg()?.parse().map(Self::MoveToWorkspace),
            "toggle-floating" => no_args(Self::ToggleFloating),
            "toggle-fullscreen" => no_args(Self::ToggleFullscreen),
            "layout" => one_arg()?.parse().map(Self::Layout),
            "master-ratio" => one_arg()?.parse().and_then(|a: Adjust<f64>| {
                let (Adjust::Set(v) | Adjust::Delta(v)) = a;
                if v.is_finite() {
                    Ok(Self::MasterRatio(a))
                } else {
                    Err(ParseActionError::new(format!(
                        "master-ratio needs a finite number, got `{v}`"
                    )))
                }
            }),
            "master-count" => one_arg()?
                .parse()
                .and_then(|a| bounded("master-count", a, 64))
                .map(Self::MasterCount),
            "column-width" => one_arg()?.parse().and_then(|a: Adjust<f64>| {
                let (Adjust::Set(v) | Adjust::Delta(v)) = a;
                if v.is_finite() {
                    Ok(Self::ColumnWidth(a))
                } else {
                    Err(ParseActionError::new(format!(
                        "column-width needs a finite number, got `{v}`"
                    )))
                }
            }),
            // Names ("make model serial") may contain spaces.
            "focus-monitor" => rest.parse().map(Self::FocusMonitor),
            "move-to-monitor" => one_arg()?.parse().map(Self::MoveToMonitor),
            "move-workspace-to-monitor" => one_arg()?.parse().map(Self::MoveWorkspaceToMonitor),
            "screenshot" => {
                let mut args = rest.split_whitespace();
                let target = args
                    .next()
                    .ok_or_else(|| ParseActionError::new("`screenshot` needs a target"))?
                    .parse()?;
                let dest = args.next().map(str::parse).transpose()?;
                if let Some(extra) = args.next() {
                    return Err(ParseActionError::new(format!(
                        "`screenshot` takes a target and a destination, got `{extra}` too"
                    )));
                }
                Ok(Self::Screenshot(target, dest))
            }
            "overview" => one_arg()?.parse().map(Self::Overview),
            "volume" => one_arg()?
                .parse()
                .and_then(|a| percent("volume", a, 150))
                .map(Self::Volume),
            "mute" => no_args(Self::Mute),
            "mic-mute" => no_args(Self::MicMute),
            "media" => one_arg()?.parse().map(Self::Media),
            "brightness" => one_arg()?
                .parse()
                .and_then(|a| percent("brightness", a, 100))
                .map(Self::Brightness),
            "lock" => no_args(Self::Lock),
            "power-off-monitors" => no_args(Self::PowerOffMonitors),
            "night-light" => one_arg()?.parse().map(Self::NightLight),
            "suspend" => no_args(Self::Suspend),
            "" => Err(ParseActionError::new("empty action")),
            _ => match ShellAction::ALL.into_iter().find(|a| a.as_str() == verb) {
                Some(a) => no_args(Self::Shell(a)),
                None => Err(ParseActionError::new(format!("unknown action `{verb}`"))),
            },
        }
    }
}

/// Checks a percentage: steps within ±`max`, levels within 0..=`max`.
fn percent(verb: &str, a: Adjust<i32>, max: i32) -> Result<Adjust<i32>, ParseActionError> {
    if in_bounds(a, max) {
        Ok(a)
    } else {
        Err(ParseActionError::new(format!(
            "`{verb}` takes a percentage up to {max}, got `{a}`"
        )))
    }
}

/// Checks a count: steps within ±`max`, values within 0..=`max`.
fn bounded(verb: &str, a: Adjust<i32>, max: i32) -> Result<Adjust<i32>, ParseActionError> {
    if in_bounds(a, max) {
        Ok(a)
    } else {
        Err(ParseActionError::new(format!(
            "`{verb}` takes a number up to {max}, got `{a}`"
        )))
    }
}

fn in_bounds(a: Adjust<i32>, max: i32) -> bool {
    match a {
        Adjust::Set(v) => (0..=max).contains(&v),
        Adjust::Delta(v) => (-max..=max).contains(&v),
    }
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.verb())?;
        match self {
            Self::Spawn(argv) => {
                for arg in argv {
                    f.write_str(" ")?;
                    write_quoted(f, arg)?;
                }
                Ok(())
            }
            Self::SpawnSh(cmd) => write!(f, " {cmd}"),
            Self::Focus(t) | Self::Move(t) => write!(f, " {t}"),
            Self::Workspace(t) | Self::MoveToWorkspace(t) => write!(f, " {t}"),
            Self::Layout(t) => write!(f, " {t}"),
            Self::MasterRatio(a) | Self::ColumnWidth(a) => write!(f, " {a}"),
            Self::MasterCount(a) => write!(f, " {a}"),
            Self::FocusMonitor(t) => write!(f, " {t}"),
            Self::MoveToMonitor(d) | Self::MoveWorkspaceToMonitor(d) => {
                write!(f, " {}", d.as_str())
            }
            Self::Screenshot(t, None) => write!(f, " {t}"),
            Self::Screenshot(t, Some(d)) => write!(f, " {t} {d}"),
            Self::Overview(t) => write!(f, " {t}"),
            Self::Volume(a) | Self::Brightness(a) => write!(f, " {a}"),
            Self::Media(c) => write!(f, " {}", c.as_str()),
            Self::NightLight(m) => write!(f, " {}", m.as_str()),
            Self::None
            | Self::SpawnTerminal
            | Self::Close
            | Self::Quit
            | Self::ReloadConfig
            | Self::SwapMaster
            | Self::ToggleFloating
            | Self::ToggleFullscreen
            | Self::Mute
            | Self::MicMute
            | Self::Lock
            | Self::PowerOffMonitors
            | Self::Suspend
            | Self::Shell(_) => Ok(()),
        }
    }
}

impl Serialize for Action {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Action {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

fn write_quoted(f: &mut fmt::Formatter<'_>, arg: &str) -> fmt::Result {
    let plain = !arg.is_empty()
        && !arg
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\'));
    if plain {
        return f.write_str(arg);
    }
    f.write_str("\"")?;
    for c in arg.chars() {
        if matches!(c, '"' | '\\') {
            f.write_str("\\")?;
        }
        write!(f, "{c}")?;
    }
    f.write_str("\"")
}

/// Splits a command line into arguments the way a POSIX shell would for simple
/// cases: whitespace separates arguments, `'single'` quotes are literal,
/// `"double"` quotes allow `\"` and `\\`, and a backslash outside quotes
/// escapes the next character. No expansion of any kind is done.
pub fn split_command_line(s: &str) -> Result<Vec<String>, ParseActionError> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_arg = false;
    let mut chars = s.chars();

    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if in_arg {
                    args.push(std::mem::take(&mut cur));
                    in_arg = false;
                }
            }
            '\'' => {
                in_arg = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => cur.push(c),
                        None => return Err(ParseActionError::new("unclosed `'` quote")),
                    }
                }
            }
            '"' => {
                in_arg = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(c @ ('"' | '\\')) => cur.push(c),
                            Some(c) => {
                                cur.push('\\');
                                cur.push(c);
                            }
                            None => return Err(ParseActionError::new("unclosed `\"` quote")),
                        },
                        Some(c) => cur.push(c),
                        None => return Err(ParseActionError::new("unclosed `\"` quote")),
                    }
                }
            }
            '\\' => {
                in_arg = true;
                match chars.next() {
                    Some(c) => cur.push(c),
                    None => cur.push('\\'),
                }
            }
            c => {
                in_arg = true;
                cur.push(c);
            }
        }
    }
    if in_arg {
        args.push(cur);
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        for s in [
            "none",
            "spawn kitty",
            "spawn kitty --class \"my term\"",
            "spawn-sh grim -g \"$(slurp)\" - | wl-copy",
            "spawn-terminal",
            "close",
            "quit",
            "reload-config",
            "focus left",
            "focus next",
            "focus master",
            "move down",
            "swap-master",
            "workspace 3",
            "workspace last",
            "move-to-workspace next",
            "toggle-floating",
            "toggle-fullscreen",
            "layout grid",
            "layout next",
            "master-ratio +0.05",
            "master-ratio -0.05",
            "master-ratio 0.5",
            "master-count +1",
            "master-count -1",
            "master-count 2",
            "column-width 0.5",
            "overview toggle",
            "overview close",
            "column-width +0.1",
            "layout scrolling",
            "focus-monitor right",
            "move-to-monitor up",
            "move-workspace-to-monitor down",
            "screenshot region",
            "screenshot window",
            "screenshot output",
            "screenshot all",
            "screenshot region copy",
            "screenshot all save",
            "volume +5",
            "volume -5",
            "volume 40",
            "mute",
            "mic-mute",
            "media play-pause",
            "media next",
            "media previous",
            "launcher",
            "notifications",
            "power-menu",
            "do-not-disturb",
            "dismiss-notifications",
            "settings",
            "brightness +10",
            "brightness 30",
            "lock",
            "power-off-monitors",
            "night-light toggle",
            "night-light auto",
            "suspend",
        ] {
            let action: Action = s.parse().unwrap_or_else(|e| panic!("{s}: {e}"));
            assert_eq!(action.to_string(), s, "round trip of `{s}`");
            assert_eq!(action.to_string().parse::<Action>().unwrap(), action);
        }
    }

    #[test]
    fn parses_values() {
        assert_eq!(
            "master-ratio +0.05".parse::<Action>().unwrap(),
            Action::MasterRatio(Adjust::Delta(0.05))
        );
        assert_eq!(
            "master-count -1".parse::<Action>().unwrap(),
            Action::MasterCount(Adjust::Delta(-1))
        );
        assert_eq!(
            "workspace 9".parse::<Action>().unwrap(),
            Action::Workspace(WorkspaceTarget::Index(9))
        );
        assert_eq!(
            "  focus   left  ".parse::<Action>().unwrap(),
            Action::Focus(FocusTarget::Dir(Direction::Left))
        );
    }

    #[test]
    fn rejects_bad_input() {
        for s in [
            "",
            "frobnicate",
            "focus",
            "focus sideways",
            "close now",
            "workspace 0",
            "workspace -1",
            "layout spiral",
            "master-ratio lots",
            "master-ratio nan",
            "master-ratio +inf",
            "master-count +2147483647",
            "master-count 65",
            "master-count -65",
            "spawn",
            "spawn-sh",
            "spawn 'unclosed",
            "focus left right",
            "screenshot everything",
            "volume 500",
            "brightness -200",
            "media rewind",
            "mute now",
        ] {
            assert!(s.parse::<Action>().is_err(), "`{s}` should not parse");
        }
    }

    #[test]
    fn splits_command_lines() {
        assert_eq!(
            split_command_line(r#"a 'b c' "d \" e" f\ g"#).unwrap(),
            ["a", "b c", "d \" e", "f g"]
        );
        assert_eq!(split_command_line("  ").unwrap(), Vec::<String>::new());
        assert_eq!(split_command_line("''").unwrap(), [""]);
    }

    #[test]
    fn adjust_applies() {
        assert_eq!(Adjust::Delta(0.1).apply(0.5), 0.6);
        assert_eq!(Adjust::Set(2).apply(5), 2);
    }

    #[test]
    fn layout_cycles() {
        assert_eq!(LayoutKind::MasterStack.cycle(true), LayoutKind::Monocle);
        assert_eq!(LayoutKind::MasterStack.cycle(false), LayoutKind::Scrolling);
        assert_eq!(LayoutKind::Scrolling.cycle(true), LayoutKind::MasterStack);
    }
}
