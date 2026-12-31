//! wlr-foreign-toplevel-management: task bars and docks (waybar's taskbar,
//! nwg-dock) list windows and can focus, close and fullscreen them.
//!
//! After every dispatch the window list is compared with what task bars
//! were last told, and only the differences are sent. With no task bar
//! connected this costs nothing.

use smithay::{
    desktop::Window,
    output::Output,
    reexports::{
        wayland_protocols_wlr::foreign_toplevel::v1::server::{
            zwlr_foreign_toplevel_handle_v1::{
                self, State as TlState, ZwlrForeignToplevelHandleV1,
            },
            zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
        },
        wayland_server::{
            Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
            backend::ClientId,
        },
    },
};

use crate::state::{State, is_privileged, window_ids};

const VERSION: u32 = 3;

pub struct WlrToplevelState {
    managers: Vec<ZwlrForeignToplevelManagerV1>,
    entries: Vec<Entry>,
}

impl WlrToplevelState {
    pub fn new(dh: &DisplayHandle) -> Self {
        dh.create_global::<State, ZwlrForeignToplevelManagerV1, _>(VERSION, ());
        Self {
            managers: Vec::new(),
            entries: Vec::new(),
        }
    }
}

/// What task bars know about a window.
#[derive(Clone, PartialEq)]
struct Info {
    title: String,
    app_id: String,
    output: Option<Output>,
    states: Vec<TlState>,
}

struct Entry {
    window: Window,
    info: Info,
    /// One per task bar.
    handles: Vec<ZwlrForeignToplevelHandleV1>,
}

impl Entry {
    /// Tells one more task bar about the window.
    fn announce(&mut self, dh: &DisplayHandle, manager: &ZwlrForeignToplevelManagerV1) {
        let Some(client) = manager.client() else {
            return;
        };
        let Ok(handle) = client.create_resource::<ZwlrForeignToplevelHandleV1, _, State>(
            dh,
            manager.version(),
            (),
        ) else {
            return;
        };
        manager.toplevel(&handle);
        handle.title(self.info.title.clone());
        handle.app_id(self.info.app_id.clone());
        if let Some(output) = &self.info.output {
            for wl_output in output.client_outputs(&client) {
                handle.output_enter(&wl_output);
            }
        }
        handle.state(encode(&self.info.states));
        handle.done();
        self.handles.push(handle);
    }

    /// Sends what changed.
    fn update(&mut self, info: Info) {
        self.handles.retain(|h| h.is_alive());
        if info == self.info {
            return;
        }
        for handle in &self.handles {
            if info.title != self.info.title {
                handle.title(info.title.clone());
            }
            if info.app_id != self.info.app_id {
                handle.app_id(info.app_id.clone());
            }
            if info.output != self.info.output
                && let Some(client) = handle.client()
            {
                if let Some(old) = &self.info.output {
                    for wl_output in old.client_outputs(&client) {
                        handle.output_leave(&wl_output);
                    }
                }
                if let Some(new) = &info.output {
                    for wl_output in new.client_outputs(&client) {
                        handle.output_enter(&wl_output);
                    }
                }
            }
            if info.states != self.info.states {
                handle.state(encode(&info.states));
            }
            handle.done();
        }
        self.info = info;
    }
}

/// A Wayland array of native-endian u32 states.
fn encode(states: &[TlState]) -> Vec<u8> {
    states
        .iter()
        .flat_map(|s| (*s as u32).to_ne_bytes())
        .collect()
}

impl State {
    /// Brings task bars up to date with the windows.
    pub fn refresh_wlr_toplevels(&mut self) {
        let meow = &mut self.meow;
        if meow.wlr_toplevels.managers.is_empty() && meow.wlr_toplevels.entries.is_empty() {
            return;
        }
        let focused = meow.layout.focused().cloned();
        let mut current = Vec::new();
        for mon in meow.layout.monitors() {
            let output = meow.outputs.iter().find(|o| o.name() == mon.name).cloned();
            for tile in mon.workspaces.iter().flat_map(|ws| ws.tiles()) {
                let (app_id, title) = window_ids(&tile.window);
                let mut states = Vec::new();
                if focused.as_ref() == Some(&tile.window) {
                    states.push(TlState::Activated);
                }
                if tile.fullscreen {
                    states.push(TlState::Fullscreen);
                }
                let info = Info {
                    title: title.unwrap_or_default(),
                    app_id: app_id.unwrap_or_default(),
                    output: output.clone(),
                    states,
                };
                current.push((tile.window.clone(), info));
            }
        }

        let dh = meow.display_handle.clone();
        let tl = &mut meow.wlr_toplevels;
        tl.entries.retain(|e| {
            let alive = current.iter().any(|(w, _)| *w == e.window);
            if !alive {
                for handle in &e.handles {
                    handle.closed();
                }
            }
            alive
        });
        for (window, info) in current {
            match tl.entries.iter_mut().find(|e| e.window == window) {
                Some(entry) => entry.update(info),
                None => {
                    let mut entry = Entry {
                        window,
                        info,
                        handles: Vec::new(),
                    };
                    for manager in &tl.managers {
                        entry.announce(&dh, manager);
                    }
                    tl.entries.push(entry);
                }
            }
        }
    }

    fn wlr_toplevel_window(&self, handle: &ZwlrForeignToplevelHandleV1) -> Option<Window> {
        self.meow
            .wlr_toplevels
            .entries
            .iter()
            .find(|e| e.handles.contains(handle))
            .map(|e| e.window.clone())
    }
}

impl GlobalDispatch<ZwlrForeignToplevelManagerV1, ()> for State {
    fn bind(
        state: &mut Self,
        dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrForeignToplevelManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager = data_init.init(resource, ());
        for entry in &mut state.meow.wlr_toplevels.entries {
            entry.announce(dh, &manager);
        }
        state.meow.wlr_toplevels.managers.push(manager);
        state.refresh_wlr_toplevels();
    }

    fn can_view(client: Client, _global_data: &()) -> bool {
        is_privileged(&client)
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        manager: &ZwlrForeignToplevelManagerV1,
        request: zwlr_foreign_toplevel_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        if let zwlr_foreign_toplevel_manager_v1::Request::Stop = request {
            // Changes caused by this client's earlier requests go out
            // before `finished`, after which it may have let go of its
            // handles (wlrctl does).
            state.refresh_wlr_toplevels();
            state.meow.wlr_toplevels.managers.retain(|m| m != manager);
            manager.finished();
        }
    }

    fn destroyed(
        state: &mut Self,
        _client: ClientId,
        manager: &ZwlrForeignToplevelManagerV1,
        _data: &(),
    ) {
        state.meow.wlr_toplevels.managers.retain(|m| m != manager);
    }
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        handle: &ZwlrForeignToplevelHandleV1,
        request: zwlr_foreign_toplevel_handle_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        use zwlr_foreign_toplevel_handle_v1::Request;
        let Some(window) = state.wlr_toplevel_window(handle) else {
            return;
        };
        match request {
            Request::Activate { .. } => {
                let before = state.focus_before();
                state.meow.layer_focus = None;
                state.meow.layout.activate_window(&window);
                state.layout_changed();
                state.warp_to_focus(before);
            }
            Request::Close => {
                if let Some(toplevel) = window.toplevel() {
                    toplevel.send_close();
                }
            }
            Request::SetFullscreen { .. } => {
                state.meow.layout.set_fullscreen(&window, true);
                state.layout_changed();
            }
            Request::UnsetFullscreen => {
                state.meow.layout.set_fullscreen(&window, false);
                state.layout_changed();
            }
            // Tiled windows are neither maximized nor minimized.
            _ => {}
        }
        // Answer right away, as the request's effect.
        state.refresh_wlr_toplevels();
    }

    fn destroyed(
        state: &mut Self,
        _client: ClientId,
        handle: &ZwlrForeignToplevelHandleV1,
        _data: &(),
    ) {
        for entry in &mut state.meow.wlr_toplevels.entries {
            entry.handles.retain(|h| h != handle);
        }
    }
}
