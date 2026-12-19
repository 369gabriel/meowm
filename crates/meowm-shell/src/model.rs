//! What the shell knows: the compositor's state (from IPC events), the
//! system services' state (from D-Bus), and what the panels are showing.

use std::{sync::Arc, time::Instant};

use meowm_config::shell::PowerAction;
use meowm_ipc::{Event, OutputInfo, WindowInfo, WorkspaceInfo};

use crate::services::{
    apps::DesktopApp,
    audio::{Audio, AudioCommand},
    bluetooth::{Bluetooth, BtPrompt},
    network::{Network, Prompt},
    notifications::Notification,
    power::{Battery, Capabilities, ChargeLimit, Profiles},
    tray::{MenuItem, TrayItem},
};

/// Which panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelKind {
    Network,
    Bluetooth,
    Audio,
    Battery,
    Power,
    /// A tray icon's menu.
    Tray,
    /// The notification center.
    Notifications,
}

/// A page of the settings window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsPage {
    #[default]
    Sound,
    Power,
    Network,
    Bluetooth,
    Wallpaper,
    Apps,
    Input,
    Workspaces,
}

/// What clicking, scrolling or typing does.
#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    /// Shows a page of the settings window.
    SettingsPage(SettingsPage),
    /// The wallpaper picker shows this folder (of `Picker::folders`).
    WallpaperFolder(usize),
    /// Asks for a folder to add to the wallpaper picker.
    AddWallpaperFolder,
    /// Takes an added folder out of the wallpaper picker.
    RemoveWallpaperFolder(std::path::PathBuf),
    /// Writes a value into meowm.toml (by its path of keys).
    SetConfig(&'static [&'static str], crate::config_edit::Setting),
    /// Like `SetConfig`, for sliders: shown at once, written to meowm.toml
    /// once the dragging pauses.
    DragConfig(&'static [&'static str], crate::config_edit::Setting),
    /// Makes an app (by desktop file ID) open a kind of file or link.
    SetDefaultApp(crate::default_apps::Kind, String),
    Workspace {
        output: String,
        id: u8,
    },
    /// Scrolling over the workspaces: the next (or previous) one.
    StepWorkspace {
        output: String,
        next: bool,
    },
    NextLayout {
        output: String,
        forward: bool,
    },
    /// Opens a panel under the clicked button (or closes it, if open).
    Panel(PanelKind),
    SetProfile(String),
    /// Turns the battery's conservation mode on or off.
    ChargeLimit(bool),
    /// A power menu entry: runs it, or asks first.
    Power(PowerAction),
    /// Runs the power action being asked about.
    Confirm,
    Cancel,
    Audio(AudioCommand),
    /// The speaker's volume one step up or down (scrolling on the bar).
    VolumeStep {
        up: bool,
    },
    /// Turns Wi-Fi on or off.
    Wifi(bool),
    /// Joins a Wi-Fi network, asking for its password first if needed.
    Join(String),
    Disconnect,
    /// The password typed in.
    Submit,
    CancelPrompt,
    /// A click on the (only) text field.
    FocusField,
    BtPower(bool),
    /// Connects a device, pairing it first if needed.
    BtConnect(String),
    BtDisconnect(String),
    /// Opens (or with `None` closes) a device's options in the panel.
    BtMenu(Option<String>),
    BtTrust(String, bool),
    /// Asks before forgetting the open device.
    BtForgetAsk(bool),
    BtForget(String),
    /// Yes or no to a pairing question.
    BtAnswer(bool),
    /// A tray icon's own action.
    TrayClick(String),
    /// Opens a tray icon's menu under it (or closes it, if open).
    TrayMenu(String),
    TrayScroll {
        key: String,
        up: bool,
    },
    /// An entry of the open tray menu: runs it, or opens its submenu.
    TrayMenuEntry(i32),
    /// Back from a submenu.
    TrayMenuBack,
    /// A click on a notification: its default action, or it leaves the
    /// screen (staying in the center).
    NoteClick(u32),
    /// One of its buttons.
    NoteAction {
        id: u32,
        action: String,
    },
    /// Its close button: gone, from the center too.
    NoteDismiss(u32),
    ClearNotes,
    DoNotDisturb(bool),
    /// Scrolling the notification center's list.
    CenterScroll {
        down: bool,
    },
    /// Starts the app at this index of `Model::apps`.
    Launch(usize),
    /// Scrolling the launcher's results.
    LauncherScroll {
        down: bool,
    },
}

/// A notification the shell holds.
#[derive(Debug, Clone)]
pub struct Note {
    pub n: Notification,
    /// Shown as a popup.
    pub popup: bool,
    /// When the popup goes (`None`: when closed).
    pub deadline: Option<Instant>,
    /// The center was open since it came.
    pub seen: bool,
}

/// The open launcher.
#[derive(Debug, Clone, Default)]
pub struct LauncherState {
    pub query: String,
    /// Indices into `Model::apps`, best first.
    pub results: Vec<usize>,
    /// Index into `results`.
    pub selected: usize,
    /// The first result shown.
    pub offset: usize,
}

impl LauncherState {
    /// Moves the selection by `delta`, keeping it in the `rows` shown.
    pub fn step(&mut self, delta: isize, rows: usize) {
        let n = self.results.len();
        if n == 0 {
            return;
        }
        self.selected = (self.selected as isize + delta).rem_euclid(n as isize) as usize;
        self.show_selected(rows);
    }

    /// Scrolls so the selection shows.
    pub fn show_selected(&mut self, rows: usize) {
        let rows = rows.max(1);
        if self.selected < self.offset {
            self.offset = self.selected;
        } else if self.selected >= self.offset + rows {
            self.offset = self.selected + 1 - rows;
        }
    }

    /// Scrolls the list by `delta` rows.
    pub fn scroll(&mut self, delta: isize, rows: usize) {
        let max = self.results.len().saturating_sub(rows.max(1));
        self.offset = (self.offset as isize + delta).clamp(0, max as isize) as usize;
        self.selected = self
            .selected
            .clamp(self.offset, self.offset + rows.max(1) - 1);
    }
}

/// The tray menu being shown.
#[derive(Debug, Clone, PartialEq)]
pub struct TrayMenuState {
    /// The tray item's key.
    pub key: String,
    pub menu: Option<MenuItem>,
    /// The app answered (`menu` stays `None` if it couldn't be read).
    pub loaded: bool,
    /// Submenus opened, by entry id.
    pub path: Vec<i32>,
}

#[derive(Default)]
pub struct Model {
    /// The settings window's page.
    pub settings_page: SettingsPage,
    pub wallpapers: crate::wallpapers::Picker,
    /// What opens links and files, read when its page is shown.
    pub default_apps: crate::default_apps::Defaults,
    pub workspaces: Vec<WorkspaceInfo>,
    pub windows: Vec<WindowInfo>,
    pub outputs: Vec<OutputInfo>,
    pub config_generation: Option<u64>,
    /// The clock's text, updated by its timer.
    pub clock: String,

    pub battery: Option<Battery>,
    pub profiles: Option<Profiles>,
    pub profile_note: Option<String>,
    /// `None`: the battery can't limit its charge.
    pub charge_limit: Option<ChargeLimit>,
    pub power: Capabilities,
    /// The power action waiting for confirmation.
    pub confirm: Option<PowerAction>,
    pub audio: Option<Audio>,
    pub network: Option<Network>,
    /// NetworkManager asking for a password.
    pub prompt: Option<Prompt>,
    /// The network the user is typing a password for.
    pub asking: Option<String>,
    /// What is typed in the password field (or a Bluetooth PIN).
    pub password: String,
    pub bluetooth: Option<Bluetooth>,
    pub bt_prompt: Option<BtPrompt>,
    /// The device whose options the Bluetooth panel shows, and whether
    /// forgetting it waits for a yes.
    pub bt_menu: Option<(String, bool)>,
    pub tray: Vec<TrayItem>,
    pub tray_menu: Option<TrayMenuState>,
    /// Notifications, newest first.
    pub notes: Vec<Note>,
    pub do_not_disturb: bool,
    /// The first notification the center shows.
    pub center_offset: usize,
    /// Installed apps, by name.
    pub apps: Arc<Vec<DesktopApp>>,
    pub launcher: Option<LauncherState>,
}

impl Model {
    /// Applies an event; true if the bars need redrawing.
    pub fn apply(&mut self, event: Event) -> bool {
        match event {
            Event::Workspaces(w) => self.workspaces = w,
            Event::Windows(w) => self.windows = w,
            // Windows carry focus too, and come with it.
            Event::Focus(_) => return false,
            Event::Outputs(o) => self.outputs = o,
            Event::Config(n) => self.config_generation = Some(n),
            Event::Shell(_) => return false,
        }
        true
    }

    /// The description ("make model serial") of a connector.
    pub fn description(&self, connector: &str) -> Option<&str> {
        self.outputs
            .iter()
            .find(|o| o.name == connector)
            .map(|o| o.description.as_str())
    }

    pub fn active_workspace(&self, output: &str) -> Option<&WorkspaceInfo> {
        self.workspaces
            .iter()
            .find(|w| w.output == output && w.active)
    }

    /// Notifications come since the center was last opened.
    pub fn unread(&self) -> usize {
        self.notes.iter().filter(|n| !n.seen).count()
    }

    pub fn monitor_focused(&self, output: &str) -> bool {
        self.workspaces
            .iter()
            .any(|w| w.output == output && w.focused)
    }

    /// The title of the window focused on `output`'s shown workspace.
    pub fn title(&self, output: &str) -> Option<&str> {
        let id = self.active_workspace(output)?.focused_window?;
        self.windows
            .iter()
            .find(|w| w.id == id)
            .and_then(|w| w.title.as_deref().or(w.app_id.as_deref()))
    }
}

#[cfg(test)]
pub mod tests_support {
    use meowm_ipc::WorkspaceInfo;

    pub fn ws(output: &str, id: u8, active: bool, focused: bool, windows: usize) -> WorkspaceInfo {
        WorkspaceInfo {
            output: output.into(),
            id,
            active,
            focused,
            layout: "master-stack".into(),
            windows,
            focused_window: (windows > 0).then_some(u64::from(id) * 10),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{tests_support::ws, *};

    #[test]
    fn launcher_selection_stays_in_view() {
        let mut l = LauncherState {
            results: (0..10).collect(),
            ..LauncherState::default()
        };
        l.step(1, 3);
        l.step(1, 3);
        l.step(1, 3);
        assert_eq!((l.selected, l.offset), (3, 1));
        l.step(-4, 3);
        assert_eq!((l.selected, l.offset), (9, 7));
        l.scroll(-10, 3);
        assert_eq!((l.selected, l.offset), (2, 0));
    }

    #[test]
    fn title_follows_each_monitor() {
        let win = |id, title: &str| WindowInfo {
            id,
            app_id: Some("app".into()),
            title: Some(title.into()),
            output: "DP-1".into(),
            workspace: 1,
            floating: false,
            fullscreen: false,
            focused: false,
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        };
        let m = Model {
            workspaces: vec![ws("DP-1", 1, true, true, 1), ws("eDP-1", 1, true, false, 0)],
            windows: vec![win(10, "kitty")],
            ..Model::default()
        };
        assert_eq!(m.title("DP-1"), Some("kitty"));
        assert_eq!(m.title("eDP-1"), None);
    }
}
