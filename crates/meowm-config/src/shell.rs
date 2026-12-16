//! `[shell]`: meowm-shell, the bar (and later the panels), drawn by a
//! separate process that meowm starts and restarts.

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
    pub theme: Theme,
    pub bar: Bar,
    pub workspaces: Workspaces,
    pub title: Title,
    pub clock: Clock,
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
            theme: Theme::default(),
            bar: Bar::default(),
            workspaces: Workspaces::default(),
            title: Title::default(),
            clock: Clock::default(),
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
            right: Vec::new(),
            padding: 6,
            spacing: 12,
        }
    }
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
