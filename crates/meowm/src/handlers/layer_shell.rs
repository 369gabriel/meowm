//! wlr-layer-shell: panels, docks, wallpapers, notifications, launchers and
//! lock screens' companions. Each output keeps its layers in a Smithay
//! `LayerMap`, which positions them and computes the space they reserve.

use smithay::{
    delegate_layer_shell,
    desktop::{LayerSurface, WindowSurfaceType, layer_map_for_output},
    output::Output,
    reexports::wayland_server::protocol::{wl_output::WlOutput, wl_surface::WlSurface},
    wayland::{
        compositor::with_states,
        fractional_scale::with_fractional_scale,
        shell::{
            wlr_layer::{
                Layer, LayerSurface as WlrLayerSurface, LayerSurfaceData, WlrLayerShellHandler,
                WlrLayerShellState,
            },
            xdg::PopupSurface,
        },
    },
};
use tracing::{debug, warn};

use crate::state::State;

impl WlrLayerShellHandler for State {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.meow.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        output: Option<WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        // Without a choice from the client, the focused monitor.
        let output = output.as_ref().and_then(Output::from_resource).or_else(|| {
            let name = &self.meow.layout.active_monitor()?.name;
            self.meow.output_by_name(name).cloned()
        });
        let Some(output) = output else {
            surface.send_close();
            return;
        };
        debug!(%namespace, output = output.name(), "new layer surface");
        let layer = LayerSurface::new(surface, namespace);
        if let Err(err) = layer_map_for_output(&output).map_layer(&layer) {
            warn!("cannot place a layer surface: {err}");
        }
        // The initial configure goes out on its first commit.
    }

    fn new_popup(&mut self, _parent: WlrLayerSurface, popup: PopupSurface) {
        self.unconstrain_popup(&popup);
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        let found = self.meow.outputs.iter().find_map(|o| {
            let map = layer_map_for_output(o);
            let layer = map
                .layers()
                .find(|l| l.layer_surface() == &surface)
                .cloned()?;
            Some((o.clone(), layer))
        });
        if let Some((output, layer)) = found {
            layer_map_for_output(&output).unmap_layer(&layer);
            if self.meow.layer_focus.as_ref() == Some(&layer) {
                self.meow.layer_focus = None;
            }
            self.layers_changed(&output);
        }
    }
}
delegate_layer_shell!(State);

impl State {
    /// Handles a commit to a layer surface (or its subsurfaces). Returns
    /// whether `root` was one.
    pub fn layer_commit(&mut self, root: &WlSurface, surface: &WlSurface) -> bool {
        let Some(output) = self
            .meow
            .outputs
            .iter()
            .find(|o| {
                layer_map_for_output(o)
                    .layer_for_surface(root, WindowSurfaceType::TOPLEVEL)
                    .is_some()
            })
            .cloned()
        else {
            return false;
        };

        if root == surface {
            let initial_configure_sent = with_states(root, |states| {
                states
                    .data_map
                    .get::<LayerSurfaceData>()
                    .is_some_and(|d| d.lock().unwrap().initial_configure_sent)
            });
            let scale = output.current_scale().fractional_scale();
            {
                let mut map = layer_map_for_output(&output);
                // Arranged first, so the initial configure respects the
                // size the client asked for.
                map.arrange();
                if let Some(layer) = map.layer_for_surface(root, WindowSurfaceType::TOPLEVEL) {
                    layer.with_surfaces(|_, states| {
                        with_fractional_scale(states, |fs| fs.set_preferred_scale(scale));
                    });
                    if !initial_configure_sent {
                        layer.layer_surface().send_configure();
                    }
                }
            }
            self.layers_changed(&output);
        } else {
            self.queue_redraw(&output);
        }
        true
    }

    /// After layers on `output` changed: the space windows get, keyboard
    /// focus and a redraw.
    pub fn layers_changed(&mut self, output: &Output) {
        let before = self
            .meow
            .layout
            .monitor(&output.name())
            .map(|m| m.working_area);
        self.meow.update_working_area(output);
        let after = self
            .meow
            .layout
            .monitor(&output.name())
            .map(|m| m.working_area);
        if before != after {
            self.layout_changed();
        } else {
            self.update_focus();
        }
        self.queue_redraw(output);
    }
}
