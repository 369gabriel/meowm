use smithay::{
    delegate_xdg_shell,
    desktop::{
        PopupKeyboardGrab, PopupKind, PopupPointerGrab, PopupUngrabStrategy, Window,
        WindowSurfaceType, find_popup_root_surface, get_popup_toplevel_coords,
        layer_map_for_output,
    },
    input::{Seat, pointer::Focus},
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::protocol::{wl_output::WlOutput, wl_seat::WlSeat},
    },
    utils::{Rectangle, Serial},
    wayland::{
        compositor::with_states,
        fractional_scale::with_fractional_scale,
        shell::xdg::{
            PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
        },
    },
};
use tracing::warn;

use crate::{
    input::grabs::{MoveGrab, ResizeEdge, ResizeGrab},
    state::{State, Unmapped, output_geometry},
};

impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.meow.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        // A client unmapping its window lets go of its buffer in the same
        // commit: take the window's picture for the close animation first.
        smithay::wayland::compositor::add_pre_commit_hook::<Self, _>(
            surface.wl_surface(),
            |state, _, surface| {
                use smithay::wayland::compositor::{BufferAssignment, SurfaceAttributes};
                let unmapping = with_states(surface, |states| {
                    matches!(
                        states
                            .cached_state
                            .get::<SurfaceAttributes>()
                            .pending()
                            .buffer,
                        Some(BufferAssignment::Removed)
                    )
                });
                if unmapping && let Some(window) = state.meow.window_for_surface(surface) {
                    state.start_close_animation(&window);
                }
            },
        );
        self.meow.unmapped.push(Unmapped {
            window: Window::new_wayland_window(surface),
            opts: None,
            wants_fullscreen: false,
        });
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        self.meow
            .unmapped
            .retain(|u| u.window.toplevel() != Some(&surface));
        if let Some(window) = self.meow.window_for_surface(surface.wl_surface()) {
            let before = self.focus_before();
            self.start_close_animation(&window);
            self.remove_toplevel_handle(&window);
            self.meow.layout.remove_window(&window);
            self.layout_changed();
            self.warp_to_focus(before);
        }
    }

    fn parent_changed(&mut self, surface: ToplevelSurface) {
        self.new_window_parent_changed(&surface);
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        self.unconstrain_popup(&surface);
        let wl_surface = surface.wl_surface().clone();
        if let Err(err) = self.meow.popups.track_popup(PopupKind::Xdg(surface)) {
            warn!("cannot track popup: {err}");
        }
        // Now that its owner is known, and before its first configure: an
        // X11 menu told another monitor's scale would get the wrong size.
        if let Some(output) = self.meow.output_for_surface(&wl_surface) {
            let scale = output.current_scale().fractional_scale();
            with_states(&wl_surface, |states| {
                with_fractional_scale(states, |fs| fs.set_preferred_scale(scale));
            });
        }
    }

    fn popup_destroyed(&mut self, _surface: PopupSurface) {
        // Once it is really gone (the client destroys its surface next).
        self.meow
            .loop_handle
            .insert_idle(|state| state.focus_after_popup());
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        self.unconstrain_popup(&surface);
        surface.send_repositioned(token);
    }

    fn grab(&mut self, surface: PopupSurface, seat: WlSeat, serial: Serial) {
        let Some(seat) = Seat::<State>::from_resource(&seat) else {
            return;
        };
        let kind = PopupKind::Xdg(surface);
        let Some(root) = find_popup_root_surface(&kind).ok().filter(|root| {
            self.meow.window_for_surface(root).is_some() || self.meow.layer_output(root).is_some()
        }) else {
            return;
        };
        let mut grab = match self.meow.popups.grab_popup(root, kind, &seat, serial) {
            Ok(grab) => grab,
            Err(err) => {
                tracing::debug!("popup grab refused: {err:?}");
                return;
            }
        };

        if let Some(keyboard) = seat.get_keyboard() {
            if keyboard.is_grabbed()
                && !(keyboard.has_grab(serial)
                    || keyboard.has_grab(grab.previous_serial().unwrap_or(serial)))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            keyboard.set_focus(self, grab.current_grab(), serial);
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        }
        if let Some(pointer) = seat.get_pointer() {
            if pointer.is_grabbed()
                && !(pointer.has_grab(serial)
                    || pointer.has_grab(grab.previous_serial().unwrap_or_else(|| grab.serial())))
            {
                grab.ungrab(PopupUngrabStrategy::All);
                return;
            }
            pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
        }
    }

    fn move_request(&mut self, surface: ToplevelSurface, seat: WlSeat, serial: Serial) {
        let Some(seat) = Seat::<State>::from_resource(&seat) else {
            return;
        };
        let Some(window) = self.meow.window_for_surface(surface.wl_surface()) else {
            return;
        };
        // Only floating windows move freely; tiles stay in the layout.
        if !self.meow.layout.tile(&window).is_some_and(|t| t.floating) {
            return;
        }
        let pointer = seat.get_pointer().expect("seat has a pointer");
        if !pointer.has_grab(serial) {
            return;
        }
        let Some(start) = pointer.grab_start_data() else {
            return;
        };
        self.meow.start_drag(&window, start.location, false);
        if let Some(grab) = MoveGrab::new(&self.meow, start, window) {
            pointer.set_grab(self, grab, serial, Focus::Clear);
        }
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        seat: WlSeat,
        serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        let Some(seat) = Seat::<State>::from_resource(&seat) else {
            return;
        };
        let Some(window) = self.meow.window_for_surface(surface.wl_surface()) else {
            return;
        };
        if !self.meow.layout.tile(&window).is_some_and(|t| t.floating) {
            return;
        }
        let pointer = seat.get_pointer().expect("seat has a pointer");
        if !pointer.has_grab(serial) {
            return;
        }
        let Some(start) = pointer.grab_start_data() else {
            return;
        };
        if let Some(grab) = ResizeGrab::new(&self.meow, start, window, ResizeEdge::from(edges)) {
            pointer.set_grab(self, grab, serial, Focus::Clear);
        }
    }

    fn fullscreen_request(&mut self, surface: ToplevelSurface, _output: Option<WlOutput>) {
        if let Some(window) = self.meow.window_for_surface(surface.wl_surface()) {
            self.meow.layout.set_fullscreen(&window, true);
            self.layout_changed();
        } else if let Some(u) = self
            .meow
            .unmapped
            .iter_mut()
            .find(|u| u.window.toplevel() == Some(&surface))
        {
            u.wants_fullscreen = true;
        }
        if surface.is_initial_configure_sent() {
            surface.send_configure();
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        if let Some(window) = self.meow.window_for_surface(surface.wl_surface()) {
            self.meow.layout.set_fullscreen(&window, false);
            self.layout_changed();
        } else if let Some(u) = self
            .meow
            .unmapped
            .iter_mut()
            .find(|u| u.window.toplevel() == Some(&surface))
        {
            u.wants_fullscreen = false;
        }
        if surface.is_initial_configure_sent() {
            surface.send_configure();
        }
    }

    // A tiling layout decides sizes, so (un)maximize requests only get the
    // required configure in reply.
    fn maximize_request(&mut self, surface: ToplevelSurface) {
        if surface.is_initial_configure_sent() {
            surface.send_configure();
        }
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        if surface.is_initial_configure_sent() {
            surface.send_configure();
        }
    }
}
delegate_xdg_shell!(State);

impl State {
    /// Keeps a popup inside the monitor that shows its window or panel.
    pub fn unconstrain_popup(&self, popup: &PopupSurface) {
        let kind = PopupKind::Xdg(popup.clone());
        let Ok(root) = find_popup_root_surface(&kind) else {
            return;
        };
        if let Some(output) = self.meow.layer_output(&root) {
            let map = layer_map_for_output(&output);
            let Some(layer_geo) = map
                .layer_for_surface(&root, WindowSurfaceType::TOPLEVEL)
                .and_then(|l| map.layer_geometry(l))
            else {
                return;
            };
            // Relative to the panel, within its monitor.
            let mut target = Rectangle::from_size(output_geometry(&output).size);
            target.loc -= layer_geo.loc;
            target.loc -= get_popup_toplevel_coords(&kind);
            popup.with_pending_state(|state| {
                state.geometry = state.positioner.get_unconstrained_geometry(target);
            });
            return;
        }
        let Some(window) = self.meow.window_for_surface(&root) else {
            return;
        };
        let (Some(tile), Some(mon)) = (
            self.meow.layout.tile(&window),
            self.meow.layout.monitor_of(&window),
        ) else {
            return;
        };
        let window_rect = self.meow.window_rect(tile);

        // The target rectangle is relative to the parent's window geometry.
        let mut target = mon.geometry;
        target.loc -= get_popup_toplevel_coords(&kind);
        target.loc -= window_rect.loc;

        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }
}
