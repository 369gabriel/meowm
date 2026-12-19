//! The wire format: JSON, one message per line, over the Unix socket named
//! by `$MEOWM_SOCKET`.
//!
//! A client sends [`Request`]s and gets one [`Response`] line for each.
//! After [`Request::Subscribe`] it also gets [`Event`] lines: one with the
//! current state right away, then one whenever that state changes. Events
//! carry the whole state, never a diff, so a client can't get out of sync.

use serde::{Deserialize, Serialize};

use crate::Action;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Request {
    Version,
    /// Every connected monitor, on or off.
    Outputs,
    Workspaces,
    Windows,
    FocusedWindow,
    /// Do what a keybinding would.
    Action(Action),
    /// Change a monitor until the config is reloaded.
    Output {
        output: String,
        change: OutputChange,
    },
    Subscribe(Vec<EventKind>),
    /// Asks the user to pick a monitor (to share): answered with
    /// [`Reply::Picked`] once they do. Send nothing else on the connection
    /// until then.
    PickOutput,
    /// Asks the user to pick what to share: a monitor, a window, or either
    /// (at least one must be allowed). Answered with
    /// [`Reply::PickedSource`] once they do. Send nothing else on the
    /// connection until then.
    PickSource {
        monitors: bool,
        windows: bool,
    },
}

/// What the user chose to share.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ShareSource {
    /// A monitor, by connector name.
    Monitor(String),
    /// A window, by its ext-foreign-toplevel-list identifier.
    Window { identifier: String, title: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OutputChange {
    On,
    Off,
    /// `"1920x1080@60"`, `"1920x1080"`, `"preferred"`, `"highest-refresh"`...
    Mode(String),
    Position {
        x: i32,
        y: i32,
    },
    Scale(f64),
    /// `"normal"`, `"90"`, `"flipped-180"`...
    Transform(String),
    /// `"off"`, `"on"` or `"fullscreen"`.
    Vrr(String),
    /// Show this other monitor's picture; `None` stops.
    Mirror(Option<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EventKind {
    Workspaces,
    Windows,
    Focus,
    Outputs,
    Config,
    /// Bindings for the shell (open the launcher...). Not state: only sent
    /// when they happen.
    Shell,
}

impl EventKind {
    pub const ALL: [Self; 6] = [
        Self::Workspaces,
        Self::Windows,
        Self::Focus,
        Self::Outputs,
        Self::Config,
        Self::Shell,
    ];

    /// The kinds that describe state, sent again whenever it changes.
    pub const STATE: [Self; 5] = [
        Self::Workspaces,
        Self::Windows,
        Self::Focus,
        Self::Outputs,
        Self::Config,
    ];

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "workspaces" => Self::Workspaces,
            "windows" => Self::Windows,
            "focus" => Self::Focus,
            "outputs" => Self::Outputs,
            "config" => Self::Config,
            "shell" => Self::Shell,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reply {
    Ok,
    Version(String),
    Outputs(Vec<OutputInfo>),
    Workspaces(Vec<WorkspaceInfo>),
    Windows(Vec<WindowInfo>),
    FocusedWindow(Option<WindowInfo>),
    /// The monitor picked, or `None` when cancelled.
    Picked(Option<String>),
    /// The monitor or window picked, or `None` when cancelled.
    PickedSource(Option<ShareSource>),
}

/// The answer to one request: `{"Ok": reply}` or `{"Err": "message"}`.
pub type Response = Result<Reply, String>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Event {
    Workspaces(Vec<WorkspaceInfo>),
    Windows(Vec<WindowInfo>),
    /// The focused window, if any.
    Focus(Option<WindowInfo>),
    Outputs(Vec<OutputInfo>),
    /// The config file was (re)loaded; the number goes up each time. Its
    /// path is in `$MEOWM_CONFIG` for programs meowm starts.
    Config(u64),
    /// A binding asked meowm-shell to do something.
    Shell(crate::ShellAction),
}

impl Event {
    pub fn kind(&self) -> EventKind {
        match self {
            Self::Workspaces(_) => EventKind::Workspaces,
            Self::Windows(_) => EventKind::Windows,
            Self::Focus(_) => EventKind::Focus,
            Self::Outputs(_) => EventKind::Outputs,
            Self::Config(_) => EventKind::Config,
            Self::Shell(_) => EventKind::Shell,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputInfo {
    /// The connector: `eDP-1`, `DP-2`.
    pub name: String,
    /// "make model serial".
    pub description: String,
    pub make: String,
    pub model: String,
    pub serial: String,
    /// Millimeters; 0 if unknown.
    pub physical_size: (i32, i32),
    pub modes: Vec<ModeInfo>,
    /// `None` while the monitor is off.
    pub current: Option<OutputState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModeInfo {
    pub width: u16,
    pub height: u16,
    pub refresh_mhz: u32,
    pub preferred: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputState {
    /// Index into [`OutputInfo::modes`].
    pub mode: Option<usize>,
    /// Logical position and size (after scale and transform).
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scale: f64,
    /// As written in the config: `"normal"`, `"90"`, `"flipped-180"`...
    pub transform: String,
    pub vrr: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceInfo {
    /// The monitor's connector.
    pub output: String,
    pub id: u8,
    /// Shown on its monitor.
    pub active: bool,
    /// Shown on the focused monitor.
    pub focused: bool,
    /// `"master-stack"`, `"monocle"`...
    pub layout: String,
    pub windows: usize,
    /// The window that has (or gets) focus on this workspace.
    #[serde(default)]
    pub focused_window: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowInfo {
    /// Stable while the window exists.
    pub id: u64,
    pub app_id: Option<String>,
    pub title: Option<String>,
    pub output: String,
    pub workspace: u8,
    pub floating: bool,
    pub fullscreen: bool,
    pub focused: bool,
    /// Global logical coordinates, border included.
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}
