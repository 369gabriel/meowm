//! Types shared between the meowm compositor, `meowm-shell` and IPC clients.
//!
//! Every action uses the same text syntax in keybindings, gesture bindings and
//! IPC requests: `"<verb> [args]"`, for example `"focus left"`,
//! `"workspace 3"` or `"spawn kitty --single-instance"`.

mod action;
pub mod client;
mod protocol;

pub use action::{
    Action, Adjust, Direction, FocusTarget, LayoutKind, LayoutTarget, MediaCommand, MonitorTarget,
    NightLightMode, OverviewTarget, ParseActionError, ScreenshotDest, ScreenshotTarget,
    ShellAction, WorkspaceTarget, split_command_line,
};
pub use protocol::{
    Event, EventKind, ModeInfo, OutputChange, OutputInfo, OutputState, Reply, Request, Response,
    ShareSource, WindowInfo, WorkspaceInfo,
};
