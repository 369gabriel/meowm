//! Screen readers (Orca, over AT-SPI): each shell surface (a bar, the open
//! panel, the notification popups, the launcher) is a window whose nodes
//! come from its laid-out scene. Nothing is built unless a screen reader
//! asks; its actions come back as the clicks they stand for.

use std::collections::{HashMap, HashSet};

use accesskit::{
    Action, ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, Node, NodeId,
    Rect, Role, Toggled, TreeId, TreeInfo, TreeUpdate,
};
use meowm_ui::{AccessRole, Scene};
use smithay_client_toolkit::reexports::calloop::channel::Sender;

/// A shell surface, as screen readers see it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Window {
    /// The bar on this output.
    Bar(String),
    Panel,
    Popups,
    Launcher,
}

pub enum AccessEvent {
    /// A screen reader started: every window's tree is wanted.
    Activated,
    Action(Window, ActionRequest),
}

const ROOT: NodeId = NodeId(u64::MAX);

struct Activation(Sender<AccessEvent>);

impl ActivationHandler for Activation {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        // Built on the UI thread, which has the scenes.
        let _ = self.0.send(AccessEvent::Activated);
        None
    }
}

struct Actions(Window, Sender<AccessEvent>);

impl ActionHandler for Actions {
    fn do_action(&mut self, request: ActionRequest) {
        let _ = self.1.send(AccessEvent::Action(self.0.clone(), request));
    }
}

struct Deactivation;

impl DeactivationHandler for Deactivation {
    fn deactivate_accessibility(&mut self) {}
}

pub struct Access {
    adapters: HashMap<Window, accesskit_unix::Adapter>,
    sender: Sender<AccessEvent>,
}

impl Access {
    pub fn new(sender: Sender<AccessEvent>) -> Self {
        Self {
            adapters: HashMap::new(),
            sender,
        }
    }

    /// Tells screen readers what `window` shows now. `focused`: it has
    /// the keyboard.
    pub fn update<M>(&mut self, window: &Window, title: &str, scene: &Scene<M>, focused: bool) {
        let adapter = self.adapters.entry(window.clone()).or_insert_with(|| {
            accesskit_unix::Adapter::new(
                Activation(self.sender.clone()),
                Actions(window.clone(), self.sender.clone()),
                Deactivation,
            )
        });
        adapter.update_window_focus_state(focused);
        adapter.update_if_active(|| tree(title, scene));
    }

    /// Forgets windows that are gone.
    pub fn retain(&mut self, keep: impl Fn(&Window) -> bool) {
        self.adapters.retain(|w, _| keep(w));
    }
}

/// The whole tree of one window.
fn tree<M>(title: &str, scene: &Scene<M>) -> TreeUpdate {
    let mut nodes = Vec::with_capacity(scene.access.len() + 1);
    let mut children = Vec::with_capacity(scene.access.len());
    let mut seen = HashSet::new();
    let mut focus = ROOT;
    for a in &scene.access {
        if a.key == ROOT.0 || !seen.insert(a.key) {
            continue;
        }
        let id = NodeId(a.key);
        let role = match a.role {
            AccessRole::Text => Role::Label,
            AccessRole::Button => Role::Button,
            AccessRole::Toggle { .. } => Role::Switch,
            AccessRole::Slider { .. } => Role::Slider,
            AccessRole::Field { password: true, .. } => Role::PasswordInput,
            AccessRole::Field { .. } => Role::TextInput,
        };
        let mut node = Node::new(role);
        node.set_bounds(Rect {
            x0: f64::from(a.rect.x),
            y0: f64::from(a.rect.y),
            x1: f64::from(a.rect.x + a.rect.w),
            y1: f64::from(a.rect.y + a.rect.h),
        });
        node.set_label(a.name.clone());
        match &a.role {
            // Static text is read from its value.
            AccessRole::Text => node.set_value(a.name.clone()),
            AccessRole::Button => {
                node.add_action(Action::Click);
                node.add_action(Action::ShowContextMenu);
            }
            AccessRole::Toggle { on } => {
                node.set_toggled(if *on { Toggled::True } else { Toggled::False });
                node.add_action(Action::Click);
            }
            AccessRole::Slider { value } => {
                node.set_numeric_value(f64::from(*value) * 100.0);
                node.set_min_numeric_value(0.0);
                node.set_max_numeric_value(100.0);
                node.set_numeric_value_step(5.0);
                node.add_action(Action::SetValue);
                node.add_action(Action::Increment);
                node.add_action(Action::Decrement);
            }
            AccessRole::Field { text, focused, .. } => {
                node.set_value(text.clone());
                node.add_action(Action::Focus);
                if *focused {
                    focus = id;
                }
            }
        }
        children.push(id);
        nodes.push((id, node));
    }
    let mut root = Node::new(Role::Window);
    root.set_label(title);
    root.set_children(children);
    nodes.insert(0, (ROOT, root));
    let mut info = TreeInfo::new(ROOT);
    info.toolkit_name = Some("meowm-ui".into());
    info.toolkit_version = Some(env!("CARGO_PKG_VERSION").into());
    TreeUpdate {
        nodes,
        tree: Some(info),
        tree_id: TreeId::ROOT,
        focus,
    }
}
