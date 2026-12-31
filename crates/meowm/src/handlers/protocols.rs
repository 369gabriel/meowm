//! Smaller desktop protocols: clipboard managers, activation, pointer
//! constraints, idle, shortcut inhibitors, the toplevel list, sandboxing
//! and cross-client window parenting.

use std::{cell::RefCell, sync::Arc};

use smithay::{
    delegate_data_control, delegate_ext_data_control, delegate_foreign_toplevel_list,
    delegate_idle_inhibit, delegate_idle_notify, delegate_keyboard_shortcuts_inhibit,
    delegate_pointer_constraints, delegate_pointer_gestures, delegate_relative_pointer,
    delegate_security_context, delegate_xdg_activation, delegate_xdg_foreign,
    desktop::Window,
    input::pointer::PointerHandle,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point},
    wayland::{
        foreign_toplevel_list::{
            ForeignToplevelHandle, ForeignToplevelListHandler, ForeignToplevelListState,
        },
        idle_inhibit::IdleInhibitHandler,
        idle_notify::{IdleNotifierHandler, IdleNotifierState},
        keyboard_shortcuts_inhibit::{
            KeyboardShortcutsInhibitHandler, KeyboardShortcutsInhibitState,
            KeyboardShortcutsInhibitor,
        },
        pointer_constraints::{
            PointerConstraint, PointerConstraintsHandler, with_pointer_constraint,
        },
        security_context::{
            SecurityContext, SecurityContextHandler, SecurityContextListenerSource,
        },
        selection::{ext_data_control, wlr_data_control},
        xdg_activation::{
            XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
        },
        xdg_foreign::{XdgForeignHandler, XdgForeignState},
    },
};
use tracing::{debug, warn};

use crate::state::{ClientState, State, window_ids};

impl wlr_data_control::DataControlHandler for State {
    fn data_control_state(&self) -> &wlr_data_control::DataControlState {
        &self.meow.wlr_data_control_state
    }
}
delegate_data_control!(State);

impl ext_data_control::DataControlHandler for State {
    fn data_control_state(&self) -> &ext_data_control::DataControlState {
        &self.meow.ext_data_control_state
    }
}
delegate_ext_data_control!(State);

impl XdgActivationHandler for State {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.meow.xdg_activation_state
    }

    fn request_activation(
        &mut self,
        _token: XdgActivationToken,
        data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        // Tokens are for handing focus on right after user input (a click
        // on a link, a notification), not for stealing it later.
        if data.timestamp.elapsed().as_secs() >= 10 {
            debug!("ignoring a stale activation request");
            return;
        }
        let Some(window) = self.meow.window_for_surface(&surface) else {
            return;
        };
        let before = self.focus_before();
        self.meow.layout.activate_window(&window);
        self.layout_changed();
        self.warp_to_focus(before);
    }
}
delegate_xdg_activation!(State);

impl PointerConstraintsHandler for State {
    fn new_constraint(&mut self, _surface: &WlSurface, _pointer: &PointerHandle<Self>) {
        self.maybe_activate_pointer_constraint();
    }

    fn cursor_position_hint(
        &mut self,
        surface: &WlSurface,
        pointer: &PointerHandle<Self>,
        location: Point<f64, Logical>,
    ) {
        // Where the game draws its cursor, used when the lock ends.
        let locked = with_pointer_constraint(surface, pointer, |c| {
            c.is_some_and(|c| c.is_active() && matches!(&*c, PointerConstraint::Locked(_)))
        });
        if !locked {
            return;
        }
        let origin = self
            .meow
            .surface_under(pointer.current_location())
            .filter(|(s, _)| s == surface)
            .map(|(_, origin)| origin);
        if let Some(origin) = origin {
            pointer.set_location(origin + location);
        }
    }
}
delegate_pointer_constraints!(State);
delegate_relative_pointer!(State);
delegate_pointer_gestures!(State);

impl IdleNotifierHandler for State {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.meow.idle_notifier_state
    }
}
delegate_idle_notify!(State);

impl IdleInhibitHandler for State {
    fn inhibit(&mut self, surface: WlSurface) {
        self.meow.idle_inhibitors.push(surface);
        self.update_idle_inhibit();
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        self.meow.idle_inhibitors.retain(|s| *s != surface);
        self.update_idle_inhibit();
    }
}
delegate_idle_inhibit!(State);

impl State {
    /// Video players and the like keep the screen on while they're alive.
    pub fn update_idle_inhibit(&mut self) {
        use smithay::reexports::wayland_server::Resource;
        self.meow.idle_inhibitors.retain(|s| s.is_alive());
        let inhibited = !self.meow.idle_inhibitors.is_empty();
        self.meow.idle_notifier_state.set_is_inhibited(inhibited);
        self.meow.idle.inhibited = inhibited;
    }
}

impl KeyboardShortcutsInhibitHandler for State {
    fn keyboard_shortcuts_inhibit_state(&mut self) -> &mut KeyboardShortcutsInhibitState {
        &mut self.meow.keyboard_shortcuts_inhibit_state
    }

    fn new_inhibitor(&mut self, inhibitor: KeyboardShortcutsInhibitor) {
        // Virtual machines and remote desktops get every key while focused.
        // VT switching still works.
        inhibitor.activate();
    }
}
delegate_keyboard_shortcuts_inhibit!(State);

impl ForeignToplevelListHandler for State {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.meow.foreign_toplevel_list_state
    }
}
delegate_foreign_toplevel_list!(State);

impl State {
    /// Announces a newly mapped window to task bars, or updates its title
    /// and app id.
    pub fn update_toplevel_handle(&mut self, window: &Window) {
        let (app_id, title) = window_ids(window);
        let (app_id, title) = (app_id.unwrap_or_default(), title.unwrap_or_default());
        let slot = toplevel_slot(window);
        let existing = slot.borrow().clone();
        match existing {
            Some(handle) => {
                let mut changed = false;
                if handle.title() != title {
                    handle.send_title(&title);
                    changed = true;
                }
                if handle.app_id() != app_id {
                    handle.send_app_id(&app_id);
                    changed = true;
                }
                if changed {
                    handle.send_done();
                }
            }
            None => {
                let handle = self
                    .meow
                    .foreign_toplevel_list_state
                    .new_toplevel::<State>(title, app_id);
                *slot.borrow_mut() = Some(handle);
            }
        }
    }

    /// Tells task bars a window is gone.
    pub fn remove_toplevel_handle(&mut self, window: &Window) {
        let handle = toplevel_slot(window).borrow_mut().take();
        if let Some(handle) = handle {
            // Sharing the window ends with it.
            self.meow.image_capture_window_gone(&handle);
            self.meow
                .foreign_toplevel_list_state
                .remove_toplevel(&handle);
        }
    }
}

/// A mapped window's entry in the toplevel list (screen sharing picks
/// windows by it).
pub fn toplevel_handle(window: &Window) -> Option<ForeignToplevelHandle> {
    toplevel_slot(window).borrow().clone()
}

/// A window's entry in the toplevel list, while it is mapped.
fn toplevel_slot(window: &Window) -> &RefCell<Option<ForeignToplevelHandle>> {
    window
        .user_data()
        .get_or_insert(|| RefCell::new(None::<ForeignToplevelHandle>))
}

impl SecurityContextHandler for State {
    fn context_created(&mut self, source: SecurityContextListenerSource, context: SecurityContext) {
        // Clients connecting through a sandbox's socket carry its context,
        // which hides privileged protocols from them.
        let result = self
            .meow
            .loop_handle
            .insert_source(source, move |stream, _, state| {
                let client_state = ClientState {
                    security_context: Some(context.clone()),
                    ..ClientState::default()
                };
                if let Err(err) = state
                    .meow
                    .display_handle
                    .insert_client(stream, Arc::new(client_state))
                {
                    warn!("failed to add a sandboxed client: {err}");
                }
            });
        if let Err(err) = result {
            warn!("cannot listen for sandboxed clients: {err}");
        }
    }
}
delegate_security_context!(State);

impl XdgForeignHandler for State {
    fn xdg_foreign_state(&mut self) -> &mut XdgForeignState {
        &mut self.meow.xdg_foreign_state
    }
}
delegate_xdg_foreign!(State);
