//! Views: the widget trees for the bars and panels, built from the model.

mod audio;
mod bluetooth;
mod launcher;
mod network;
mod notifications;
mod power;
mod settings;
mod tray;

use meowm_config::{
    Color, Config,
    shell::{Module, Shell},
};
use meowm_ipc::WorkspaceInfo;
use meowm_ui::{Button, Node, TextStyle};

pub use self::{
    audio::audio_panel,
    bluetooth::bluetooth_panel,
    launcher::launcher_view,
    network::{network_panel, password_ok},
    notifications::{card_rects, center_panel, popups_view},
    power::{battery_panel, needs_confirm, power_panel},
    settings::{settings_page, settings_sidebar},
    tray::tray_panel,
};
use crate::model::{Model, Msg, PanelKind};

/// Colors and sizes for building views.
pub struct Look {
    pub text: TextStyle,
    pub fg: Color,
    pub dim: Color,
    pub accent: Color,
    pub hover: Color,
    pub surface: Color,
    pub warning: Color,
    pub danger: Color,
    pub panel: Color,
    pub radius: f32,
}

impl Look {
    pub fn new(config: &Config) -> Self {
        let t = &config.shell.theme;
        Self {
            text: TextStyle {
                size: config.shell.font_size,
                bold: false,
                color: t.foreground,
            },
            fg: t.foreground,
            dim: t.dim,
            accent: t.accent.unwrap_or(config.decoration.border.active),
            hover: t.hover,
            surface: t.surface,
            warning: t.warning,
            danger: t.danger,
            panel: t.panel,
            radius: t.radius,
        }
    }

    pub fn style(&self, color: Color, bold: bool) -> TextStyle {
        TextStyle {
            color,
            bold,
            ..self.text
        }
    }

    /// Text `factor` times the normal size.
    pub fn sized(&self, factor: f32, color: Color, bold: bool) -> TextStyle {
        TextStyle {
            size: self.text.size * factor,
            color,
            bold,
        }
    }

    /// Icons in the bar: a bit taller than the text.
    fn bar_icon(&self) -> f32 {
        (self.text.size * 1.3).round()
    }
}

/// `color` with alpha `a`.
pub fn alpha(color: Color, a: u8) -> Color {
    Color::rgba(color.r, color.g, color.b, a)
}

/// Short marks for layouts, as tiling window managers write them.
pub fn layout_symbol(layout: &str) -> &str {
    match layout {
        "master-stack" => "[]=",
        "monocle" => "[M]",
        "grid" => "###",
        "centered-master" => "|M|",
        "scrolling" => "[|>",
        other => other,
    }
}

fn key(module: u64, n: u64) -> u64 {
    (module << 32) | n
}

fn nothing() -> Node<Msg> {
    Node::row(Vec::new(), 0.0)
}

/// The three sections of `output`'s bar.
pub fn bar_view(model: &Model, shell: &Shell, look: &Look, output: &str) -> [Node<Msg>; 3] {
    let section = |modules: &[Module]| {
        Node::row(
            modules
                .iter()
                .map(|m| module_view(model, shell, look, output, *m))
                .collect(),
            shell.bar.spacing as f32,
        )
    };
    [
        section(&shell.bar.left),
        section(&shell.bar.center),
        section(&shell.bar.right),
    ]
}

/// A bar button.
fn bar_button(look: &Look, child: Node<Msg>, key: u64, on_click: Msg) -> Button<Msg> {
    let mut b = Button::new(child, key);
    b.on_click = Some(on_click);
    b.padding = (6.0, 0.0);
    b.hover = Some(look.hover);
    b.radius = look.radius;
    b
}

fn module_view(
    model: &Model,
    shell: &Shell,
    look: &Look,
    output: &str,
    module: Module,
) -> Node<Msg> {
    let focused = model.monitor_focused(output);
    match module {
        Module::Workspaces => {
            let mut shown: Vec<&WorkspaceInfo> = model
                .workspaces
                .iter()
                .filter(|w| {
                    w.output == output && (w.active || w.windows > 0 || shell.workspaces.show_empty)
                })
                .collect();
            shown.sort_by_key(|w| w.id);
            let buttons = shown
                .into_iter()
                .map(|w| {
                    let color = if w.active || w.windows > 0 {
                        look.fg
                    } else {
                        look.dim
                    };
                    let mut b = bar_button(
                        look,
                        Node::label(w.id.to_string(), look.style(color, w.active)),
                        key(1, u64::from(w.id)),
                        Msg::Workspace {
                            output: output.into(),
                            id: w.id,
                        },
                    );
                    b.on_scroll = Some(step_workspace(output));
                    b.min_width = shell.font_size * 1.8;
                    b.indicator = w
                        .active
                        .then_some(if focused { look.accent } else { look.dim });
                    Node::button(b)
                })
                .collect();
            Node::row(buttons, 2.0)
        }
        Module::Layout => {
            let Some(ws) = model.active_workspace(output) else {
                return nothing();
            };
            let layout = |forward| Msg::NextLayout {
                output: output.into(),
                forward,
            };
            let mut b = bar_button(
                look,
                Node::label(layout_symbol(&ws.layout), look.style(look.dim, false)),
                key(2, 0),
                layout(true),
            );
            b.on_scroll = Some((layout(false), layout(true)));
            Node::button(b)
        }
        Module::Title => {
            let title = model.title(output).unwrap_or_default();
            let title = cut(title, shell.title.max_length);
            let color = if focused { look.fg } else { look.dim };
            Node::shrinking(title, look.style(color, false))
        }
        Module::Clock => Node::label(model.clock.clone(), look.style(look.fg, false)),
        Module::Battery => power::battery_module(model, shell, look, key(3, 0)),
        Module::Audio => audio::audio_module(model, shell, look, key(5, 0)),
        Module::Network => network::network_module(model, shell, look, key(6, 0)),
        Module::Bluetooth => bluetooth::bluetooth_module(model, shell, look, key(7, 0)),
        Module::Tray => tray::tray_module(model, shell, look),
        Module::Notifications => notifications::notifications_module(model, look, key(9, 0)),
        Module::Power => Node::button(bar_button(
            look,
            Node::icon(meowm_ui::Icon::Power, look.bar_icon() * 0.9, look.fg),
            key(4, 0),
            Msg::Panel(PanelKind::Power),
        )),
    }
}

fn step_workspace(output: &str) -> (Msg, Msg) {
    let step = |next| Msg::StepWorkspace {
        output: output.into(),
        next,
    };
    (step(false), step(true))
}

/// At most `max` characters, with an ellipsis when cut. Newlines become
/// spaces.
pub fn cut(s: &str, max: usize) -> String {
    let s = s.replace(['\n', '\r', '\t'], " ");
    if s.chars().count() <= max {
        return s;
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.truncate(out.trim_end().len());
    out.push('…');
    out
}

/// The view of a panel.
pub fn panel_view(kind: PanelKind, model: &Model, config: &Config, look: &Look) -> Node<Msg> {
    match kind {
        PanelKind::Audio => audio_panel(model, config, look),
        PanelKind::Network => network_panel(model, config, look),
        PanelKind::Bluetooth => bluetooth_panel(model, config, look),
        PanelKind::Tray => tray_panel(model, config, look),
        PanelKind::Battery => battery_panel(model, config, look),
        PanelKind::Power => power_panel(model, config, look),
        PanelKind::Notifications => center_panel(model, &config.shell, look),
    }
}

/// Logical width of a panel.
pub fn panel_width(kind: PanelKind) -> u32 {
    match kind {
        PanelKind::Audio | PanelKind::Network => 340,
        PanelKind::Bluetooth => 320,
        PanelKind::Battery => 320,
        PanelKind::Power => 220,
        PanelKind::Tray => 260,
        PanelKind::Notifications => notifications::CENTER_WIDTH,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::model::tests_support::ws;

    fn model() -> Model {
        Model {
            workspaces: vec![
                ws("DP-1", 1, true, true, 1),
                ws("DP-1", 2, false, false, 0),
                ws("DP-1", 3, false, false, 2),
                ws("eDP-1", 1, true, false, 0),
            ],
            ..Model::default()
        }
    }

    /// Every button with a text label, and its click.
    pub fn buttons(node: &Node<Msg>) -> Vec<(String, Option<Msg>)> {
        fn label(n: &Node<Msg>) -> Option<String> {
            match n {
                Node::Label(l) => Some(l.text.clone()),
                Node::Row(s) | Node::Column(s) => s.children.iter().find_map(label),
                _ => None,
            }
        }
        fn walk(n: &Node<Msg>, out: &mut Vec<(String, Option<Msg>)>) {
            match n {
                Node::Row(s) | Node::Column(s) => s.children.iter().for_each(|c| walk(c, out)),
                Node::Button(b) => {
                    if let Some(l) = label(&b.child) {
                        out.push((l, b.on_click.clone()));
                    }
                    walk(&b.child, out);
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        walk(node, &mut out);
        out
    }

    #[test]
    fn workspaces_hide_empty_ones_but_the_active() {
        let cfg = Config::default();
        let look = Look::new(&cfg);
        let m = model();
        let node = module_view(&m, &cfg.shell, &look, "DP-1", Module::Workspaces);
        let labels: Vec<String> = buttons(&node).into_iter().map(|b| b.0).collect();
        assert_eq!(labels, ["1", "3"]);
        let node = module_view(&m, &cfg.shell, &look, "eDP-1", Module::Workspaces);
        assert_eq!(
            buttons(&node),
            [(
                "1".into(),
                Some(Msg::Workspace {
                    output: "eDP-1".into(),
                    id: 1
                })
            )]
        );
        let mut shell = cfg.shell.clone();
        shell.workspaces.show_empty = true;
        let node = module_view(&m, &shell, &look, "DP-1", Module::Workspaces);
        assert_eq!(buttons(&node).len(), 3);
    }

    #[test]
    fn titles_are_cut() {
        assert_eq!(cut("hello", 10), "hello");
        assert_eq!(cut("hello world", 7), "hello…");
        assert_eq!(cut("a\nb", 5), "a b");
    }
}
