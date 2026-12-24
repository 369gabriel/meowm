use smithay::{
    backend::renderer::utils::{on_commit_buffer_handler, with_renderer_surface_state},
    delegate_compositor, delegate_shm,
    desktop::{PopupKind, Window, find_popup_root_surface},
    reexports::{
        calloop::Interest,
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{
            Client, Resource,
            protocol::{wl_buffer::WlBuffer, wl_surface::WlSurface},
        },
    },
    wayland::{
        buffer::BufferHandler,
        compositor::{
            BufferAssignment, CompositorClientState, CompositorHandler, CompositorState,
            SurfaceAttributes, add_blocker, add_pre_commit_hook, get_parent, is_sync_subsurface,
            with_states,
        },
        dmabuf::get_dmabuf,
        shm::{ShmHandler, ShmState},
    },
};

use crate::{
    input::{CursorSurface, cursor_surface},
    state::{ClientState, State},
};

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.meow.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client
            .get_data::<ClientState>()
            .expect("every client has ClientState")
            .compositor_state
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        // Hold a commit back until the GPU has finished drawing its buffer.
        // Drawn before that, meowm's own frame would wait on the GPU behind
        // the client's, and a client whose frame takes long (or never ends)
        // would freeze the whole monitor instead of just its window.
        add_pre_commit_hook::<Self, _>(surface, |state, _, surface| {
            let dmabuf = with_states(surface, |states| {
                match &states
                    .cached_state
                    .get::<SurfaceAttributes>()
                    .pending()
                    .buffer
                {
                    Some(BufferAssignment::NewBuffer(buffer)) => get_dmabuf(buffer).ok().cloned(),
                    _ => None,
                }
            });
            let Some(dmabuf) = dmabuf else {
                return;
            };
            // Already finished: nothing to wait for.
            let Ok((blocker, source)) = dmabuf.generate_blocker(Interest::READ) else {
                return;
            };
            let Some(client) = surface.client() else {
                return;
            };
            let inserted = state
                .meow
                .loop_handle
                .insert_source(source, move |_, _, state| {
                    let dh = state.meow.display_handle.clone();
                    state
                        .client_compositor_state(&client)
                        .blocker_cleared(state, &dh);
                    Ok(())
                });
            if inserted.is_ok() {
                add_blocker(surface, blocker);
            }
        });
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        self.backend.early_import(surface);

        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }

            if let Some(window) = self.meow.window_for_surface(&root) {
                window.on_commit();
                if root == *surface && !has_buffer(surface) {
                    // The client unmapped its window (attached a null buffer).
                    self.unmap_window(&window);
                    return;
                }
                if root == *surface {
                    self.update_toplevel_handle(&window);
                }
                self.queue_redraw_for_window(&window);
                self.image_capture_window_committed(&window);
                return;
            }

            if root == *surface && self.unmapped_commit(surface) {
                return;
            }
            if self.layer_commit(&root, surface) {
                return;
            }
        }

        self.meow.popups.commit(surface);
        if let Some(popup) = self.meow.popups.find_popup(surface) {
            if let PopupKind::Xdg(ref xdg) = popup
                && !xdg.is_initial_configure_sent()
            {
                // The initial configure is always allowed.
                let _ = xdg.send_configure();
            }
            if let Ok(root) = find_popup_root_surface(&popup) {
                if let Some(window) = self.meow.window_for_surface(&root) {
                    self.queue_redraw_for_window(&window);
                    self.image_capture_window_committed(&window);
                } else if let Some(output) = self.meow.layer_output(&root) {
                    self.queue_redraw(&output);
                }
            }
            return;
        }

        // Cursor and drag-and-drop icon surfaces.
        let is_cursor = matches!(cursor_surface(&self.meow.cursor_status), CursorSurface::Some(s) if s == *surface);
        if is_cursor || self.meow.dnd_icon.as_ref() == Some(surface) {
            self.queue_redraw_all();
        }
    }
}

fn has_buffer(surface: &WlSurface) -> bool {
    with_renderer_surface_state(surface, |s| s.buffer().is_some()).unwrap_or(false)
}

impl State {
    /// Handles a commit from a toplevel that is not mapped yet. Returns
    /// whether `surface` was one.
    fn unmapped_commit(&mut self, surface: &WlSurface) -> bool {
        let Some(idx) = self.meow.unmapped.iter().position(|u| {
            u.window
                .toplevel()
                .is_some_and(|t| t.wl_surface() == surface)
        }) else {
            return false;
        };
        let window = self.meow.unmapped[idx].window.clone();
        window.on_commit();
        let toplevel = window.toplevel().expect("wayland window").clone();

        if !toplevel.is_initial_configure_sent() {
            // First commit: decide where the window goes and tell it its size
            // up front, so it draws its first frame at the right size.
            let mut opts = self.meow.placement_for(&window);
            opts.fullscreen |= self.meow.unmapped[idx].wants_fullscreen;
            let border = i32::from(self.meow.config.decoration.border.width);
            if let Some((tile, borderless)) = self.meow.layout.predict_tile(&opts) {
                let bw = if borderless { 0 } else { border };
                toplevel.with_pending_state(|s| {
                    s.size =
                        Some(((tile.size.w - 2 * bw).max(1), (tile.size.h - 2 * bw).max(1)).into());
                    if opts.fullscreen {
                        s.states.set(xdg_toplevel::State::Fullscreen);
                    } else if !opts.floating {
                        for st in [
                            xdg_toplevel::State::TiledLeft,
                            xdg_toplevel::State::TiledRight,
                            xdg_toplevel::State::TiledTop,
                            xdg_toplevel::State::TiledBottom,
                        ] {
                            s.states.set(st);
                        }
                    }
                });
            }
            toplevel.send_configure();
            self.meow.unmapped[idx].opts = Some(opts);
            return true;
        }

        if has_buffer(surface) {
            let unmapped = self.meow.unmapped.remove(idx);
            // Rules are matched again: the app id is often set only now.
            let mut opts = self.meow.placement_for(&window);
            opts.fullscreen |= unmapped.wants_fullscreen;
            if let Some(first) = unmapped.opts {
                opts.focus = first.focus;
            }
            self.meow.layout.add_window(window.clone(), opts);
            self.update_toplevel_handle(&window);
            let (app_id, title) = crate::state::window_ids(&window);
            tracing::debug!(?app_id, ?title, floating = opts.floating, "window mapped");
            if opts.focus {
                self.meow.layout.activate_window(&window);
            }
            self.layout_changed();
        }
        true
    }

    /// Takes a window the client unmapped out of the layout. It may map
    /// again later, which starts over with a new initial configure.
    pub fn unmap_window(&mut self, window: &Window) {
        tracing::debug!(app_id = ?crate::state::window_ids(window).0, "window unmapped");
        self.remove_toplevel_handle(window);
        self.meow.layout.remove_window(window);
        self.meow.unmapped.push(crate::state::Unmapped {
            window: window.clone(),
            opts: None,
            wants_fullscreen: false,
        });
        self.layout_changed();
    }

    /// Redraws the output showing `window`, if it is visible.
    pub fn queue_redraw_for_window(&mut self, window: &Window) {
        if !self.meow.layout.is_visible(window) {
            return;
        }
        let output = self
            .meow
            .layout
            .monitor_of(window)
            .and_then(|m| self.meow.output_by_name(&m.name))
            .cloned();
        if let Some(output) = output {
            self.queue_redraw(&output);
        }
    }
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.meow.shm_state
    }
}

delegate_compositor!(State);
delegate_shm!(State);
