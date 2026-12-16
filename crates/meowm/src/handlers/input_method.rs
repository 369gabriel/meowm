//! Input methods (fcitx5, ibus and the like, over input-method-v2) for
//! apps that take text input (text-input-v3), and virtual keyboards.
//! Smithay routes the text and the keyboard grab; meowm places the
//! candidate popup.

use smithay::{
    delegate_input_method_manager, delegate_text_input_manager, delegate_virtual_keyboard_manager,
    desktop::{PopupKind, PopupManager, WindowSurfaceType, layer_map_for_output},
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Rectangle},
    wayland::input_method::{InputMethodHandler, PopupSurface},
};
use tracing::warn;

use crate::state::State;

/// The candidate list goes just under the text cursor, not over it.
fn place(surface: &PopupSurface) {
    let r = surface.text_input_rectangle();
    surface.set_location((r.loc.x, r.loc.y + r.size.h).into());
}

impl InputMethodHandler for State {
    fn new_popup(&mut self, surface: PopupSurface) {
        place(&surface);
        if let Err(err) = self.meow.popups.track_popup(PopupKind::from(surface)) {
            warn!("can't show the input method's popup: {err}");
        }
    }

    fn popup_repositioned(&mut self, surface: PopupSurface) {
        place(&surface);
        self.queue_redraw_all();
    }

    fn dismiss_popup(&mut self, surface: PopupSurface) {
        if let Some(parent) = surface.get_parent().map(|p| p.surface.clone()) {
            let _ = PopupManager::dismiss_popup(&parent, &PopupKind::from(surface));
        }
        self.queue_redraw_all();
    }

    /// The text field's surface's geometry, which the popup is placed in.
    fn parent_geometry(&self, parent: &WlSurface) -> Rectangle<i32, Logical> {
        if let Some(window) = self.meow.window_for_surface(parent) {
            return window.geometry();
        }
        self.meow
            .outputs
            .iter()
            .find_map(|o| {
                let map = layer_map_for_output(o);
                map.layer_for_surface(parent, WindowSurfaceType::TOPLEVEL)
                    .and_then(|l| map.layer_geometry(l))
                    .map(|g| Rectangle::from_size(g.size))
            })
            .unwrap_or_default()
    }
}

delegate_input_method_manager!(State);
delegate_text_input_manager!(State);
delegate_virtual_keyboard_manager!(State);
