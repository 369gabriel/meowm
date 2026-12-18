//! `[shell]`: meowm-shell, the bar and its panels, drawn by a separate
//! process that meowm starts and restarts.

use serde::Deserialize;

use crate::Color;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Shell {
    pub enable: bool,
    /// The meowm-shell program. A bare name is looked up next to the meowm
    /// binary first, then in `PATH`.
    pub path: String,
    /// Font family, e.g. `"Inter"`; `"sans-serif"` picks the system's.
    pub font: String,
    /// Text size in logical pixels.
    pub font_size: f32,
    /// The icon theme for app icons (tray, notifications, launcher). Empty:
    /// GTK's (`gtk-icon-theme-name`), or a common one.
    pub icon_theme: String,
    pub theme: Theme,
    pub bar: Bar,
    pub panels: Panels,
    pub workspaces: Workspaces,
    pub title: Title,
    pub clock: Clock,
    pub battery: Battery,
    pub power: Power,
    pub audio: Audio,
    pub network: Network,
    pub bluetooth: Bluetooth,
    pub tray: Tray,
    pub notifications: Notifications,
    pub launcher: Launcher,
}

impl Shell {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if !(4.0..=200.0).contains(&self.font_size) {
            return Err(format!(
                "shell.font_size must be between 4 and 200, got {}",
                self.font_size
            ));
        }
        if !(8..=400).contains(&self.bar.height) {
            return Err(format!(
                "shell.bar.height must be between 8 and 400, got {}",
                self.bar.height
            ));
        }
        if !(0.0..=100.0).contains(&self.theme.radius) {
            return Err(format!(
                "shell.theme.radius must be between 0 and 100, got {}",
                self.theme.radius
            ));
        }
        if !(0.0..=100.0).contains(&self.theme.panel_radius) {
            return Err(format!(
                "shell.theme.panel_radius must be between 0 and 100, got {}",
                self.theme.panel_radius
            ));
        }
        if !(1..=50).contains(&self.audio.step) {
            return Err(format!(
                "shell.audio.step must be between 1 and 50, got {}",
                self.audio.step
            ));
        }
        let n = &self.notifications;
        if !(150..=2000).contains(&n.width) {
            return Err(format!(
                "shell.notifications.width must be between 150 and 2000, got {}",
                n.width
            ));
        }
        if !(1..=20).contains(&n.max_visible) {
            return Err(format!(
                "shell.notifications.max_visible must be between 1 and 20, got {}",
                n.max_visible
            ));
        }
        if !(200..=3000).contains(&self.launcher.width) || !(1..=30).contains(&self.launcher.rows) {
            return Err(format!(
                "shell.launcher needs width between 200 and 3000 and rows between 1 and 30, got {} and {}",
                self.launcher.width, self.launcher.rows
            ));
        }
        if self.battery.critical > self.battery.low || self.battery.low > 100 {
            return Err(format!(
                "shell.battery needs critical <= low <= 100, got critical = {} and low = {}",
                self.battery.critical, self.battery.low
            ));
        }
        Ok(())
    }
}

impl Default for Shell {
    fn default() -> Self {
        Self {
            enable: true,
            path: "meowm-shell".into(),
            font: "sans-serif".into(),
            font_size: 13.0,
            icon_theme: String::new(),
            theme: Theme::default(),
            bar: Bar::default(),
            panels: Panels::default(),
            workspaces: Workspaces::default(),
            title: Title::default(),
            clock: Clock::default(),
            battery: Battery::default(),
            power: Power::default(),
            audio: Audio::default(),
            network: Network::default(),
            bluetooth: Bluetooth::default(),
            tray: Tray::default(),
            notifications: Notifications::default(),
            launcher: Launcher::default(),
        }
    }
}

/// `[shell.theme]`: colors shared by everything the shell draws.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Theme {
    pub background: Color,
    pub foreground: Color,
    /// Less important text: empty workspaces, secondary labels.
    pub dim: Color,
    /// The active workspace and other highlights. Unset: the active border
    /// color (`decoration.border.active`).
    pub accent: Option<Color>,
    /// Hover and pressed backgrounds.
    pub hover: Color,
    /// Corner radius of buttons, in logical pixels.
    pub radius: f32,
    /// Panels (battery, power menu...) are drawn on this.
    pub panel: Color,
    /// Corner radius of panels, in logical pixels.
    pub panel_radius: f32,
    /// Cards, text fields and switches that are off, inside panels.
    pub surface: Color,
    /// A low battery.
    pub warning: Color,
    /// A critical battery, and confirming a power off.
    pub danger: Color,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            background: Color::rgba(0x11, 0x11, 0x1b, 0xe6),
            foreground: Color::rgb(0xcd, 0xd6, 0xf4),
            dim: Color::rgb(0x6c, 0x70, 0x86),
            accent: None,
            hover: Color::rgba(0xff, 0xff, 0xff, 0x1a),
            radius: 6.0,
            panel: Color::rgba(0x18, 0x18, 0x25, 0xf5),
            panel_radius: 12.0,
            surface: Color::rgba(0xff, 0xff, 0xff, 0x12),
            warning: Color::rgb(0xf9, 0xe2, 0xaf),
            danger: Color::rgb(0xf3, 0x8b, 0xa8),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum BarPosition {
    #[default]
    Top,
    Bottom,
}

/// The things a bar can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Module {
    /// The monitor's workspaces; click to switch, scroll to step.
    Workspaces,
    /// The title of the window focused on that monitor.
    Title,
    /// The workspace's layout (master-stack...); click for the next one.
    Layout,
    Clock,
    /// Battery level; click for details and the power profile. Hidden
    /// without a battery.
    Battery,
    /// A button for the power menu.
    Power,
    /// Speaker volume; click for devices and each app's volume, scroll to
    /// change it, right click to mute.
    Audio,
    /// Wi-Fi or wired; click to pick a Wi-Fi network.
    Network,
    /// Bluetooth; click to connect and pair devices. Hidden without an
    /// adapter.
    Bluetooth,
    /// Apps' tray icons (StatusNotifierItem): click, right click for the
    /// menu, scroll.
    Tray,
    /// A bell with the count of unread notifications; click for the
    /// notification center, right click for do-not-disturb.
    Notifications,
}

/// `[shell.bar]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Bar {
    pub enable: bool,
    pub position: BarPosition,
    /// Logical pixels.
    pub height: u32,
    /// Monitors that get a bar (connector or "make model serial"). Empty:
    /// all of them.
    pub outputs: Vec<String>,
    pub left: Vec<Module>,
    pub center: Vec<Module>,
    pub right: Vec<Module>,
    /// Space at the bar's ends and between modules, in logical pixels.
    pub padding: u32,
    pub spacing: u32,
    /// The blurred wallpaper behind it (`[decoration.blur]` sets the
    /// strength), seen through a translucent `theme.background`.
    pub blur: bool,
}

impl Default for Bar {
    fn default() -> Self {
        Self {
            enable: true,
            position: BarPosition::Top,
            height: 30,
            outputs: Vec::new(),
            left: vec![Module::Workspaces, Module::Layout, Module::Title],
            center: vec![Module::Clock],
            right: vec![
                Module::Tray,
                Module::Network,
                Module::Bluetooth,
                Module::Audio,
                Module::Battery,
                Module::Notifications,
                Module::Power,
            ],
            padding: 6,
            spacing: 12,
            blur: false,
        }
    }
}

/// `[shell.panels]`: the popups under the bar's buttons (audio, network,
/// battery, the power menu...).
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Panels {
    /// The blurred wallpaper behind them (`[decoration.blur]` sets the
    /// strength), seen through a translucent `theme.panel`.
    pub blur: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct Workspaces {
    /// Also show workspaces without windows (the active one always shows).
    pub show_empty: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Title {
    /// Longer titles are cut with an ellipsis (in characters).
    pub max_length: usize,
}

impl Default for Title {
    fn default() -> Self {
        Self { max_length: 80 }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Clock {
    /// strftime format: `%H:%M`, `%a %d %b`, `%S` for seconds...
    pub format: String,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            format: "%a %d %b  %H:%M".into(),
        }
    }
}

/// `[shell.battery]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Battery {
    /// Show the percentage next to the icon.
    pub percent: bool,
    /// At or below this percentage (discharging) the battery shows in the
    /// warning color...
    pub low: u8,
    /// ...and at or below this, in the danger color.
    pub critical: u8,
}

impl Default for Battery {
    fn default() -> Self {
        Self {
            percent: true,
            low: 20,
            critical: 10,
        }
    }
}

/// What the power menu can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PowerAction {
    Lock,
    /// Quits meowm.
    Logout,
    Suspend,
    /// Shown only when the system can hibernate.
    Hibernate,
    Reboot,
    Poweroff,
}

/// `[shell.power]`: the power menu.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Power {
    /// The entries, in order.
    pub actions: Vec<PowerAction>,
    /// Ask before logging out, rebooting and powering off.
    pub confirm: bool,
}

impl Default for Power {
    fn default() -> Self {
        Self {
            actions: vec![
                PowerAction::Lock,
                PowerAction::Logout,
                PowerAction::Suspend,
                PowerAction::Hibernate,
                PowerAction::Reboot,
                PowerAction::Poweroff,
            ],
            confirm: true,
        }
    }
}

/// `[shell.audio]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Audio {
    /// Show the percentage next to the icon.
    pub percent: bool,
    /// Percent per scroll step. Scrolling stops at 100%.
    pub step: u32,
}

impl Default for Audio {
    fn default() -> Self {
        Self {
            percent: true,
            step: 5,
        }
    }
}

/// `[shell.network]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Network {
    /// Show the Wi-Fi network's name next to the icon.
    pub ssid: bool,
    /// Ask for Wi-Fi passwords when NetworkManager needs them (a secret
    /// agent). Turn off if something else already does.
    pub agent: bool,
}

impl Default for Network {
    fn default() -> Self {
        Self {
            ssid: false,
            agent: true,
        }
    }
}

/// `[shell.bluetooth]`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Bluetooth {
    /// Confirm pairing codes in the shell (BlueZ's default agent). Turn off
    /// if something else already does.
    pub agent: bool,
}

impl Default for Bluetooth {
    fn default() -> Self {
        Self { agent: true }
    }
}

/// `[shell.tray]`.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tray {
    /// Also show icons their apps mark as having nothing to say.
    pub passive: bool,
}

/// Where notification popups show on the monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Corner {
    #[default]
    TopRight,
    TopCenter,
    TopLeft,
    BottomRight,
    BottomCenter,
    BottomLeft,
}

/// `[shell.notifications]`: the notification daemon, its popups and the
/// notification center.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Notifications {
    /// Be the notification daemon. Turn off to use another one (mako,
    /// dunst, swaync).
    pub enable: bool,
    pub position: Corner,
    /// The monitor popups show on (connector or "make model serial").
    /// Empty: the focused one.
    pub output: String,
    /// Popup width, in logical pixels.
    pub width: u32,
    /// Popups shown at once; older ones go straight to the center.
    pub max_visible: usize,
    /// Seconds a popup stays when its app doesn't say. 0: until closed.
    pub timeout: u32,
    /// The same, for low urgency ones.
    pub timeout_low: u32,
    /// The same, for critical ones (which ignore what the app says).
    pub timeout_critical: u32,
    /// Notifications kept in the center. 0: none (popups only).
    pub history: usize,
    /// Body lines shown in a popup.
    pub body_lines: usize,
    /// Start with do-not-disturb on: only critical notifications pop up.
    pub do_not_disturb: bool,
    /// The blurred wallpaper behind each popup (`[decoration.blur]` sets
    /// the strength), seen through a translucent `theme.panel`.
    pub blur: bool,
}

impl Default for Notifications {
    fn default() -> Self {
        Self {
            enable: true,
            position: Corner::TopRight,
            output: String::new(),
            width: 360,
            max_visible: 4,
            timeout: 6,
            timeout_low: 4,
            timeout_critical: 0,
            history: 50,
            body_lines: 4,
            do_not_disturb: false,
            blur: false,
        }
    }
}

/// `[shell.launcher]`: the app launcher (the `launcher` action).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Launcher {
    /// Logical pixels.
    pub width: u32,
    /// Results shown at once.
    pub rows: usize,
    /// Rank apps opened often and lately higher.
    pub frecency: bool,
    /// Runs apps that want a terminal: the app's command line is added at
    /// the end. Empty: `general.terminal` with `-e`.
    pub terminal: Vec<String>,
    /// The blurred wallpaper behind it (`[decoration.blur]` sets the
    /// strength), seen through a translucent `theme.panel`.
    pub blur: bool,
}

impl Default for Launcher {
    fn default() -> Self {
        Self {
            width: 560,
            rows: 8,
            frecency: true,
            terminal: Vec::new(),
            blur: false,
        }
    }
}
