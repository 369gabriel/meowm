//! What the bar shows: the compositor's state (from IPC events) and the
//! views built from it, one bar per monitor.

use meowm_config::{
    Color, Config,
    shell::{Module, Shell},
};
use meowm_ipc::{Event, OutputInfo, WindowInfo, WorkspaceInfo};
use meowm_ui::{Button, Node, TextStyle};

/// What clicking or scrolling on a bar does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Msg {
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
}

#[derive(Default)]
pub struct Model {
    pub workspaces: Vec<WorkspaceInfo>,
    pub windows: Vec<WindowInfo>,
    pub outputs: Vec<OutputInfo>,
    pub config_generation: Option<u64>,
    /// The clock's text, updated by its timer.
    pub clock: String,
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

    fn active_workspace(&self, output: &str) -> Option<&WorkspaceInfo> {
        self.workspaces
            .iter()
            .find(|w| w.output == output && w.active)
    }

    fn monitor_focused(&self, output: &str) -> bool {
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

/// Colors and sizes for building views.
pub struct Look {
    pub text: TextStyle,
    pub fg: Color,
    pub dim: Color,
    pub accent: Color,
    pub hover: Color,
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
            radius: t.radius,
        }
    }

    fn style(&self, color: Color, bold: bool) -> TextStyle {
        TextStyle {
            color,
            bold,
            ..self.text
        }
    }
}

/// Short marks for layouts, as tiling window managers write them.
pub fn layout_symbol(layout: &str) -> &str {
    match layout {
        "master-stack" => "[]=",
        "monocle" => "[M]",
        "grid" => "###",
        "centered-master" => "|M|",
        other => other,
    }
}

fn key(module: u64, n: u64) -> u64 {
    (module << 32) | n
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
                    Node::Button(Box::new(Button {
                        child: Node::label(w.id.to_string(), look.style(color, w.active)),
                        key: key(1, u64::from(w.id)),
                        on_click: Some(Msg::Workspace {
                            output: output.into(),
                            id: w.id,
                        }),
                        on_scroll: Some(scroll(output)),
                        padding: 6.0,
                        min_width: shell.font_size * 1.8,
                        background: None,
                        hover: Some(look.hover),
                        indicator: w
                            .active
                            .then_some(if focused { look.accent } else { look.dim }),
                        radius: look.radius,
                    }))
                })
                .collect();
            Node::row(buttons, 2.0)
        }
        Module::Layout => {
            let Some(ws) = model.active_workspace(output) else {
                return Node::row(Vec::new(), 0.0);
            };
            Node::Button(Box::new(Button {
                child: Node::label(layout_symbol(&ws.layout), look.style(look.dim, false)),
                key: key(2, 0),
                on_click: Some(Msg::NextLayout {
                    output: output.into(),
                    forward: true,
                }),
                on_scroll: Some((
                    Msg::NextLayout {
                        output: output.into(),
                        forward: false,
                    },
                    Msg::NextLayout {
                        output: output.into(),
                        forward: true,
                    },
                )),
                padding: 6.0,
                min_width: 0.0,
                background: None,
                hover: Some(look.hover),
                indicator: None,
                radius: look.radius,
            }))
        }
        Module::Title => {
            let title = model.title(output).unwrap_or_default();
            let title = cut(title, shell.title.max_length);
            let color = if focused { look.fg } else { look.dim };
            Node::shrinking(title, look.style(color, false))
        }
        Module::Clock => Node::label(model.clock.clone(), look.style(look.fg, false)),
    }
}

fn scroll(output: &str) -> (Msg, Msg) {
    (
        Msg::StepWorkspace {
            output: output.into(),
            next: false,
        },
        Msg::StepWorkspace {
            output: output.into(),
            next: true,
        },
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(output: &str, id: u8, active: bool, focused: bool, windows: usize) -> WorkspaceInfo {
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

    fn win(id: u64, title: &str) -> WindowInfo {
        WindowInfo {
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
        }
    }

    fn model() -> Model {
        Model {
            workspaces: vec![
                ws("DP-1", 1, true, true, 1),
                ws("DP-1", 2, false, false, 0),
                ws("DP-1", 3, false, false, 2),
                ws("eDP-1", 1, true, false, 0),
            ],
            windows: vec![win(10, "kitty"), win(30, "firefox")],
            ..Model::default()
        }
    }

    fn buttons(node: &Node<Msg>) -> Vec<(String, Option<Msg>)> {
        let mut out = Vec::new();
        fn walk(n: &Node<Msg>, out: &mut Vec<(String, Option<Msg>)>) {
            match n {
                Node::Row(r) => r.children.iter().for_each(|c| walk(c, out)),
                Node::Button(b) => {
                    if let Node::Label(l) = &b.child {
                        out.push((l.text.clone(), b.on_click.clone()));
                    }
                }
                Node::Label(_) => {}
            }
        }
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
    fn title_follows_each_monitor() {
        let m = model();
        assert_eq!(m.title("DP-1"), Some("kitty"));
        assert_eq!(m.title("eDP-1"), None);
    }

    #[test]
    fn titles_are_cut() {
        assert_eq!(cut("hello", 10), "hello");
        assert_eq!(cut("hello world", 7), "hello…");
        assert_eq!(cut("a\nb", 5), "a b");
    }
}
