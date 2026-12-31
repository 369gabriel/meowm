//! The global compositor state.

use std::{
    collections::HashMap,
    ffi::OsString,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use meowm_config::Config;
use smithay::{
    backend::renderer::element::{RenderElementStates, default_primary_scanout_output_compare},
    desktop::{
        LayerSurface, PopupManager, Window, WindowSurfaceType, find_popup_root_surface,
        layer_map_for_output,
        space::SpaceElement,
        utils::{
            OutputPresentationFeedback, send_frames_surface_tree,
            surface_presentation_feedback_flags_from_states, update_surface_primary_scanout_output,
        },
    },
    input::{Seat, SeatState, keyboard::XkbConfig, pointer::CursorImageStatus},
    output::Output,
    reexports::{
        calloop::{
            EventLoop, Interest, LoopHandle, LoopSignal, Mode, PostAction, generic::Generic,
        },
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{
            Client, Display, DisplayHandle,
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::wl_surface::WlSurface,
        },
    },
    utils::{Clock, Logical, Monotonic, Point, Rectangle, SERIAL_COUNTER, Size},
    wayland::{
        compositor::{CompositorClientState, CompositorState, get_parent},
        cursor_shape::CursorShapeManagerState,
        dmabuf::DmabufState,
        foreign_toplevel_list::ForeignToplevelListState,
        fractional_scale::{FractionalScaleManagerState, with_fractional_scale},
        idle_inhibit::IdleInhibitManagerState,
        idle_notify::IdleNotifierState,
        keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState,
        output::OutputManagerState,
        pointer_constraints::PointerConstraintsState,
        pointer_gestures::PointerGesturesState,
        presentation::PresentationState,
        relative_pointer::RelativePointerManagerState,
        security_context::{SecurityContext, SecurityContextState},
        selection::{
            data_device::DataDeviceState, ext_data_control,
            primary_selection::PrimarySelectionState, wlr_data_control,
        },
        shell::{
            wlr_layer::{KeyboardInteractivity, Layer, WlrLayerShellState},
            xdg::{XdgShellState, decoration::XdgDecorationState},
        },
        shm::ShmState,
        single_pixel_buffer::SinglePixelBufferState,
        socket::ListeningSocketSource,
        viewporter::ViewporterState,
        xdg_activation::XdgActivationState,
        xdg_foreign::XdgForeignState,
    },
};
use tracing::{info, warn};

use crate::{
    backend::Backend,
    cursor::CursorManager,
    input::binds::BindTable,
    layout::{AddOptions, Layout, LayoutElement, Options, Rect},
};

/// Everything except the backend, so rendering can borrow the backend's
/// renderer and this at the same time.
pub struct Meow {
    pub display_handle: DisplayHandle,
    pub loop_handle: LoopHandle<'static, State>,
    pub loop_signal: LoopSignal,
    pub socket_name: OsString,
    pub clock: Clock<Monotonic>,
    pub start_time: Instant,

    pub config: Config,
    pub config_path: PathBuf,
    /// Text of the config file as last loaded, to skip no-op reloads.
    pub config_text: Option<String>,
    /// Goes up on every config reload (for the shell, over IPC).
    pub config_generation: u64,
    /// Running as a window inside another compositor.
    pub nested: bool,
    pub binds: BindTable,
    pub held_keys: crate::input::HeldKeys,
    /// Scroll speed per input device (by libinput sysname), from the config.
    pub scroll_factors: std::collections::HashMap<String, f64>,

    pub layout: Layout<Window>,
    pub outputs: Vec<Output>,
    /// Toplevels that exist but have not drawn their first frame yet.
    pub unmapped: Vec<Unmapped>,
    pub popups: PopupManager,
    /// A layer surface the user clicked into, which keeps the keyboard
    /// until something else is chosen.
    pub layer_focus: Option<LayerSurface>,

    /// The lock screen, while the session is locked.
    pub lock: Option<crate::lock::Lock>,
    /// Checks lock-screen passwords.
    pub auth: crate::auth::Auth,
    /// Surfaces that keep the screen awake (video players).
    pub idle_inhibitors: Vec<WlSurface>,

    pub seat: Seat<State>,
    pub cursor_status: CursorImageStatus,
    pub cursor: CursorManager,
    pub dnd_icon: Option<WlSurface>,

    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub layer_shell_state: WlrLayerShellState,
    pub screencopy: crate::screencopy::ScreencopyState,
    pub image_capture: crate::image_capture::ImageCaptureState,
    pub night_light: crate::night_light::NightLightState,
    pub wlr_toplevels: crate::handlers::WlrToplevelState,
    pub output_management: crate::output_management::OutputManagementState,
    /// Output settings changed at runtime, by connector; they replace the
    /// config's until it is reloaded.
    pub output_overrides: HashMap<String, meowm_config::OutputSettings>,
    /// Per monitor: which workspace it shows, animated (see `animations`).
    pub workspace_view: HashMap<String, crate::anim::Anim>,
    /// The overview: asked for, and how far it has zoomed out (0–1).
    pub overview_open: bool,
    pub overview: crate::anim::Anim,
    /// Touchpad scrolling in the overview not yet worth a workspace.
    pub overview_scroll: f64,
    /// The overview's backdrop and workspace backgrounds, per monitor, so
    /// they keep their ids frame after frame.
    pub overview_deco: std::cell::RefCell<HashMap<String, crate::render::OverviewDeco>>,
    /// Set while a window follows the pointer: the layout jumps instead of
    /// animating.
    pub snap_layout: bool,
    /// Pictures of closed windows, fading out.
    pub closing: std::cell::RefCell<Vec<crate::closing::Closing>>,
    /// The touchpad gesture in progress, and who it belongs to.
    pub gesture: crate::input::gestures::Gesture,
    pub workspace_swipe: Option<crate::input::gestures::WorkspaceSwipe>,
    /// The window being dragged with the mouse, if any.
    pub drag: Option<crate::animations::Drag>,
    pub wallpapers: crate::wallpaper::Wallpapers,
    /// Picking a region for a screenshot.
    pub region_picker: Option<crate::screenshot::RegionPicker>,
    /// Asks which monitor to share; see `share`.
    pub share_picker: Option<crate::share::SharePicker>,
    /// Text for the compositor's own labels, loaded when first needed.
    pub text: Option<meowm_ui::Text>,
    pub screenshot_saver: crate::screenshot::Saver,
    /// When the pointer last moved (`[cursor] hide_after`), and the timer
    /// that hides it.
    pub cursor_moved: std::time::Instant,
    pub cursor_timer: Option<calloop::RegistrationToken>,
    pub idle: crate::idle::Idle,
    pub services: crate::services::Services,
    pub osd: Option<crate::osd::Osd>,
    /// The X11 display, when X11 apps can run.
    pub xwayland: Option<crate::xwayland::Xwayland>,
    /// meowm-shell, the bar.
    pub shell: crate::shell::Shell,
    /// Wheel movement towards the next bound notch (horizontal, vertical),
    /// in 1/120ths of a notch.
    pub wheel_notches: [f64; 2],
    /// Mouse buttons pressed for a binding, whose release the app mustn't
    /// see either.
    pub bound_buttons: Vec<u32>,
    pub ipc: Option<crate::ipc::IpcServer>,
    pub wlr_data_control_state: wlr_data_control::DataControlState,
    pub ext_data_control_state: ext_data_control::DataControlState,
    pub xdg_activation_state: XdgActivationState,
    pub keyboard_shortcuts_inhibit_state: KeyboardShortcutsInhibitState,
    pub idle_notifier_state: IdleNotifierState<State>,
    pub foreign_toplevel_list_state: ForeignToplevelListState,
    pub xdg_foreign_state: XdgForeignState,
    pub shm_state: ShmState,
    pub dmabuf_state: DmabufState,
    pub seat_state: SeatState<State>,
    pub data_device_state: DataDeviceState,
    pub primary_selection_state: PrimarySelectionState,
    pub _globals: Globals,
}

/// Protocols that need no state after setup. They are held here because
/// dropping them would withdraw their globals.
#[allow(dead_code, reason = "held only to keep the globals alive")]
pub struct Globals {
    xdg_decoration: XdgDecorationState,
    output_manager: OutputManagerState,
    viewporter: ViewporterState,
    fractional_scale: FractionalScaleManagerState,
    presentation: PresentationState,
    cursor_shape: CursorShapeManagerState,
    single_pixel_buffer: SinglePixelBufferState,
    pointer_constraints: PointerConstraintsState,
    relative_pointer: RelativePointerManagerState,
    pointer_gestures: PointerGesturesState,
    idle_inhibit: IdleInhibitManagerState,
    security_context: SecurityContextState,
    text_input: smithay::wayland::text_input::TextInputManagerState,
    input_method: smithay::wayland::input_method::InputMethodManagerState,
    virtual_keyboard: smithay::wayland::virtual_keyboard::VirtualKeyboardManagerState,
}

pub struct State {
    pub backend: Backend,
    pub meow: Meow,
}

/// A toplevel waiting for its first buffer.
pub struct Unmapped {
    pub window: Window,
    /// Placement decided when the initial configure was sent.
    pub opts: Option<AddOptions>,
    /// The client asked for fullscreen before mapping.
    pub wants_fullscreen: bool,
}

#[derive(Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
    /// Set for sandboxed clients (Flatpak), which don't get privileged
    /// protocols.
    pub security_context: Option<SecurityContext>,
}

/// Whether a client may use protocols that see or control other clients
/// or the whole screen. Sandboxed apps may not.
pub fn is_privileged(client: &Client) -> bool {
    client
        .get_data::<ClientState>()
        .is_none_or(|d| d.security_context.is_none())
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

impl LayoutElement for Window {
    fn floating_size_hint(&self) -> Size<i32, Logical> {
        let size = self.geometry().size;
        if size.w > 0 && size.h > 0 {
            size
        } else {
            (800, 600).into()
        }
    }
}

impl Meow {
    pub fn new(
        event_loop: &EventLoop<'static, State>,
        display: Display<State>,
        config: Config,
        config_path: PathBuf,
        nested: bool,
        seat_name: &str,
    ) -> anyhow::Result<Self> {
        let dh = display.handle();
        let loop_handle = event_loop.handle();

        let socket = ListeningSocketSource::new_auto()?;
        let socket_name = socket.socket_name().to_os_string();
        loop_handle
            .insert_source(socket, |stream, _, state| {
                if let Err(err) = state
                    .meow
                    .display_handle
                    .insert_client(stream, Arc::new(ClientState::default()))
                {
                    warn!("failed to add a client: {err}");
                }
            })
            .map_err(|e| anyhow::anyhow!("cannot listen on the wayland socket: {e}"))?;
        info!(socket = ?socket_name, "listening");

        loop_handle
            .insert_source(
                Generic::new(display, Interest::READ, Mode::Level),
                |_, display, state| {
                    // SAFETY: the display is never dropped while the loop runs.
                    unsafe {
                        display.get_mut().dispatch_clients(state).unwrap();
                    }
                    Ok(PostAction::Continue)
                },
            )
            .map_err(|e| anyhow::anyhow!("cannot watch the wayland display: {e}"))?;

        let clock = Clock::<Monotonic>::new();
        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(&dh, seat_name);

        let kb = &config.input.keyboard;
        let xkb = XkbConfig {
            rules: &kb.rules,
            model: &kb.model,
            layout: &kb.layout,
            variant: &kb.variant,
            options: (!kb.options.is_empty()).then(|| kb.options.clone()),
        };
        let keyboard = match seat.add_keyboard(xkb, kb.repeat_delay as i32, kb.repeat_rate as i32) {
            Ok(k) => k,
            Err(err) => {
                warn!("invalid keyboard layout settings ({err}); using the defaults");
                seat.add_keyboard(
                    XkbConfig::default(),
                    kb.repeat_delay as i32,
                    kb.repeat_rate as i32,
                )?
            }
        };
        if kb.numlock {
            crate::input::set_numlock(&keyboard);
        }
        seat.add_pointer();

        let primary_selection_state = PrimarySelectionState::new::<State>(&dh);
        let binds = BindTable::compile(&config, nested);
        let cursor = CursorManager::new(&config.cursor);
        let layout = Layout::new(Options::from_config(&config));
        let auth = crate::auth::Auth::new(&loop_handle);
        crate::background_effect::init(&dh);

        Ok(Self {
            compositor_state: CompositorState::new::<State>(&dh),
            xdg_shell_state: XdgShellState::new::<State>(&dh),
            layer_shell_state: WlrLayerShellState::new_with_filter::<State, _>(&dh, is_privileged),
            screencopy: crate::screencopy::ScreencopyState::new(&dh),
            image_capture: crate::image_capture::ImageCaptureState::new(&dh),
            night_light: crate::night_light::NightLightState::new(),
            wlr_toplevels: crate::handlers::WlrToplevelState::new(&dh),
            output_management: crate::output_management::OutputManagementState::new(&dh),
            output_overrides: HashMap::new(),
            workspace_view: HashMap::new(),
            overview_open: false,
            overview: crate::overview::closed(),
            overview_scroll: 0.0,
            overview_deco: Default::default(),
            snap_layout: false,
            closing: Default::default(),
            wallpapers: crate::wallpaper::Wallpapers::new(&loop_handle),
            region_picker: None,
            share_picker: None,
            text: None,
            screenshot_saver: crate::screenshot::Saver::new(&loop_handle),
            cursor_moved: std::time::Instant::now(),
            cursor_timer: None,
            idle: crate::idle::Idle::new(),
            services: crate::services::Services::new(&loop_handle),
            osd: None,
            xwayland: None,
            shell: crate::shell::Shell::new(&loop_handle),
            gesture: Default::default(),
            workspace_swipe: None,
            drag: None,
            wheel_notches: [0.0; 2],
            bound_buttons: Vec::new(),
            ipc: None,
            wlr_data_control_state: wlr_data_control::DataControlState::new::<State, _>(
                &dh,
                Some(&primary_selection_state),
                is_privileged,
            ),
            ext_data_control_state: ext_data_control::DataControlState::new::<State, _>(
                &dh,
                Some(&primary_selection_state),
                is_privileged,
            ),
            xdg_activation_state: XdgActivationState::new::<State>(&dh),
            keyboard_shortcuts_inhibit_state: KeyboardShortcutsInhibitState::new::<State>(&dh),
            idle_notifier_state: IdleNotifierState::new(&dh, loop_handle.clone()),
            foreign_toplevel_list_state: ForeignToplevelListState::new_with_filter::<State>(
                &dh,
                is_privileged,
            ),
            xdg_foreign_state: XdgForeignState::new::<State>(&dh),
            shm_state: ShmState::new::<State>(&dh, vec![]),
            dmabuf_state: DmabufState::new(),
            data_device_state: DataDeviceState::new::<State>(&dh),
            primary_selection_state,
            _globals: Globals {
                xdg_decoration: XdgDecorationState::new::<State>(&dh),
                output_manager: OutputManagerState::new_with_xdg_output::<State>(&dh),
                viewporter: ViewporterState::new::<State>(&dh),
                fractional_scale: FractionalScaleManagerState::new::<State>(&dh),
                presentation: PresentationState::new::<State>(&dh, clock.id() as u32),
                cursor_shape: CursorShapeManagerState::new::<State>(&dh),
                single_pixel_buffer: SinglePixelBufferState::new::<State>(&dh),
                pointer_constraints: PointerConstraintsState::new::<State>(&dh),
                relative_pointer: RelativePointerManagerState::new::<State>(&dh),
                pointer_gestures: PointerGesturesState::new::<State>(&dh),
                idle_inhibit: IdleInhibitManagerState::new::<State>(&dh),
                security_context: SecurityContextState::new::<State, _>(&dh, is_privileged),
                text_input: smithay::wayland::text_input::TextInputManagerState::new::<State>(&dh),
                // Input methods see what is typed everywhere, and virtual
                // keyboards type anywhere: not for sandboxed apps.
                input_method: smithay::wayland::input_method::InputMethodManagerState::new::<
                    State,
                    _,
                >(&dh, is_privileged),
                virtual_keyboard:
                    smithay::wayland::virtual_keyboard::VirtualKeyboardManagerState::new::<State, _>(
                        &dh,
                        is_privileged,
                    ),
            },
            seat_state,

            display_handle: dh,
            loop_signal: event_loop.get_signal(),
            loop_handle,
            socket_name,
            clock,
            start_time: Instant::now(),
            config,
            config_path,
            config_text: None,
            config_generation: 0,
            nested,
            binds,
            held_keys: Default::default(),
            scroll_factors: Default::default(),
            layout,
            outputs: Vec::new(),
            unmapped: Vec::new(),
            popups: PopupManager::default(),
            layer_focus: None,
            lock: None,
            auth,
            idle_inhibitors: Vec::new(),
            seat,
            cursor_status: CursorImageStatus::default_named(),
            cursor,
            dnd_icon: None,
        })
    }

    /// Registers an output with the layout.
    pub fn add_output(&mut self, output: Output) {
        self.output_management.dirty = true;
        let geometry = output_geometry(&output);
        let key = crate::output::description(&output);
        self.layout.add_monitor(&output.name(), &key, geometry);
        self.outputs.push(output);
        self.draw_lock_cards();
    }

    pub fn remove_output(&mut self, output: &Output) {
        // Its panels and backgrounds go with it.
        let layers: Vec<LayerSurface> = layer_map_for_output(output).layers().cloned().collect();
        for layer in layers {
            layer_map_for_output(output).unmap_layer(&layer);
            layer.layer_surface().send_close();
        }
        self.layout.remove_monitor(&output.name());
        self.prune_wallpapers();
        self.outputs.retain(|o| o != output);
        self.lock_output_gone(output);
        self.output_management.dirty = true;
        self.screencopy_output_gone(output);
        self.image_capture_output_gone(output);
    }

    /// Updates the layout after an output changed mode, scale or position.
    pub fn output_resized(&mut self, output: &Output) {
        self.output_management.dirty = true;
        self.update_working_area(output);
        // Its scale may have changed.
        self.draw_lock_cards();
    }

    /// Gives the layout the part of `output` that panels don't reserve.
    pub fn update_working_area(&mut self, output: &Output) {
        let geometry = output_geometry(output);
        let zone = {
            let mut map = layer_map_for_output(output);
            map.arrange();
            map.non_exclusive_zone()
        };
        let working = Rectangle::new(geometry.loc + zone.loc, zone.size);
        self.layout
            .set_monitor_geometry(&output.name(), geometry, working);
    }

    /// The output showing the layer surface `root`.
    pub fn layer_output(&self, root: &WlSurface) -> Option<Output> {
        self.outputs
            .iter()
            .find(|o| {
                layer_map_for_output(o)
                    .layer_for_surface(root, WindowSurfaceType::TOPLEVEL)
                    .is_some()
            })
            .cloned()
    }

    /// Whether `output` shows a fullscreen window, which covers the top
    /// layer (panels) too.
    pub fn fullscreen_on(&self, output: &Output) -> bool {
        self.layout
            .monitor(&output.name())
            .is_some_and(|m| m.active_workspace().visible().iter().any(|t| t.fullscreen))
    }

    /// The layers drawn above windows on `output`, topmost first.
    pub fn upper_layers(&self, output: &Output) -> &'static [Layer] {
        if self.fullscreen_on(output) {
            &[Layer::Overlay]
        } else {
            &[Layer::Overlay, Layer::Top]
        }
    }

    /// The topmost layer surface of `layers` under `pos`, with the surface
    /// hit and its origin.
    pub fn layer_at(
        &self,
        pos: Point<f64, Logical>,
        layers: &[Layer],
    ) -> Option<(LayerSurface, WlSurface, Point<f64, Logical>)> {
        let mon = self.layout.monitor_at(pos)?;
        let output = self.output_by_name(&mon.name)?;
        let origin = mon.geometry.loc;
        let map = layer_map_for_output(output);
        layers.iter().find_map(|&layer| {
            map.layers_on(layer).rev().find_map(|l| {
                let geo = map.layer_geometry(l)?;
                let loc = origin + geo.loc;
                l.surface_under(pos - loc.to_f64(), WindowSurfaceType::ALL)
                    .map(|(surface, offset)| (l.clone(), surface, (offset + loc).to_f64()))
            })
        })
    }

    /// The keyboard focus when unlocked: a layer surface that wants it, else
    /// the focused window.
    fn layer_focus_or_window(&self) -> Option<WlSurface> {
        self.layer_keyboard_focus().or_else(|| {
            self.layout
                .focused()
                .and_then(|w| w.toplevel().map(|t| t.wl_surface().clone()))
        })
    }

    /// The layer surface that should have the keyboard: an exclusive one
    /// above the windows (lock screens' companions, launchers), else one
    /// the user clicked into.
    pub fn layer_keyboard_focus(&self) -> Option<WlSurface> {
        let active = self
            .layout
            .active_monitor()
            .and_then(|m| self.output_by_name(&m.name));
        let others = self.outputs.iter().filter(|o| Some(*o) != active);
        for output in active.into_iter().chain(others) {
            let map = layer_map_for_output(output);
            for layer in [Layer::Overlay, Layer::Top] {
                if let Some(l) = map.layers_on(layer).rev().find(|l| {
                    l.cached_state().keyboard_interactivity == KeyboardInteractivity::Exclusive
                }) {
                    return Some(l.wl_surface().clone());
                }
            }
        }
        let clicked = self.layer_focus.as_ref()?;
        let mapped = self
            .outputs
            .iter()
            .any(|o| layer_map_for_output(o).layers().any(|l| l == clicked));
        (mapped && clicked.can_receive_keyboard_focus()).then(|| clicked.wl_surface().clone())
    }

    pub fn output_by_name(&self, name: &str) -> Option<&Output> {
        self.outputs.iter().find(|o| o.name() == name)
    }

    /// The mapped window whose toplevel is `surface`.
    pub fn window_for_surface(&self, surface: &WlSurface) -> Option<Window> {
        self.layout
            .tiles()
            .map(|t| &t.window)
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface))
            .cloned()
    }

    /// The output `surface` is on, or will open on: that of its window,
    /// panel or, for a menu, the one it belongs to. A surface nothing is
    /// known about yet most likely opens on the focused monitor.
    pub fn output_for_surface(&self, surface: &WlSurface) -> Option<Output> {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        if let Some(popup) = self.popups.find_popup(&root)
            && let Ok(owner) = find_popup_root_surface(&popup)
        {
            root = owner;
        }
        if let Some(output) = self.layer_output(&root) {
            return Some(output);
        }
        let monitor = if let Some(window) = self.window_for_surface(&root) {
            self.layout.monitor_of(&window)
        } else if let Some(u) = self
            .unmapped
            .iter()
            .find(|u| u.window.toplevel().is_some_and(|t| *t.wl_surface() == root))
        {
            self.layout.target_monitor(&self.placement_for(&u.window))
        } else {
            self.layout.active_monitor()
        };
        monitor
            .and_then(|m| self.output_by_name(&m.name))
            .or(self.outputs.first())
            .cloned()
    }

    /// Border width for a tile (0 when borderless).
    pub fn border_width(&self, tile: &crate::layout::Tile<Window>) -> i32 {
        if tile.borderless {
            0
        } else {
            i32::from(self.config.decoration.border.width)
        }
    }

    /// The rectangle the window itself occupies inside its tile, in global
    /// coordinates.
    pub fn window_rect(&self, tile: &crate::layout::Tile<Window>) -> Rect {
        let bw = self.border_width(tile);
        let g = tile.geometry;
        Rect::new(
            (g.loc.x + bw, g.loc.y + bw).into(),
            ((g.size.w - 2 * bw).max(1), (g.size.h - 2 * bw).max(1)).into(),
        )
    }

    /// Where the window's buffer origin goes, in global coordinates.
    pub fn window_render_loc(&self, tile: &crate::layout::Tile<Window>) -> Point<i32, Logical> {
        self.window_rect(tile).loc - tile.window.geometry().loc
    }

    /// The surface under `pos` and that surface's origin, for pointer focus.
    pub fn surface_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        let mon = self.layout.monitor_at(pos)?;
        let output = self.output_by_name(&mon.name)?;
        if self.is_locked() {
            // The lock screen is meowm's own: no app gets the pointer.
            return None;
        }
        let layer = |layers: &[Layer]| self.layer_at(pos, layers).map(|(_, s, loc)| (s, loc));
        if self.overview_shown() {
            return layer(self.upper_layers(output));
        }
        layer(self.upper_layers(output))
            .or_else(|| {
                mon.active_workspace()
                    .visible()
                    .into_iter()
                    .rev()
                    .find_map(|tile| {
                        let loc = self.window_render_loc(tile);
                        tile.window
                            .surface_under(pos - loc.to_f64(), WindowSurfaceType::ALL)
                            .map(|(surface, offset)| (surface, (offset + loc).to_f64()))
                    })
            })
            .or_else(|| layer(&[Layer::Bottom, Layer::Background]))
    }

    /// The visible window under `pos` (its surfaces or its tile).
    pub fn window_under(&self, pos: Point<f64, Logical>) -> Option<Window> {
        if self.overview_shown() {
            return None;
        }
        let mon = self.layout.monitor_at(pos)?;
        let visible = mon.active_workspace().visible();
        // Popups (menus) are drawn above every window: a menu hanging over
        // a neighbor belongs to its own window.
        let popup_owner = visible.iter().rev().find(|tile| {
            let loc = self.window_render_loc(tile);
            tile.window
                .surface_under(pos - loc.to_f64(), WindowSurfaceType::POPUP)
                .is_some()
        });
        if let Some(tile) = popup_owner {
            return Some(tile.window.clone());
        }
        visible.into_iter().rev().find_map(|tile| {
            let loc = self.window_render_loc(tile);
            let hit = tile.geometry.to_f64().contains(pos)
                || tile
                    .window
                    .surface_under(pos - loc.to_f64(), WindowSurfaceType::ALL)
                    .is_some();
            hit.then(|| tile.window.clone())
        })
    }

    /// The windows shown on `output` right now.
    pub fn visible_windows(&self, output: &Output) -> Vec<Window> {
        self.layout
            .monitor(&output.name())
            .map(|m| {
                m.active_workspace()
                    .visible()
                    .into_iter()
                    .map(|t| t.window.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Placement for a new window, from the rules and its properties.
    pub fn placement_for(&self, window: &Window) -> AddOptions {
        let (app_id, title) = window_ids(window);
        let has_parent = window.toplevel().is_some_and(|t| t.parent().is_some());

        let rules = self.config.rules_for(app_id.as_deref(), title.as_deref());

        // Dialogs and fixed-size windows float unless a rule says otherwise.
        let fixed_size = window.toplevel().is_some_and(|t| {
            smithay::wayland::compositor::with_states(t.wl_surface(), |states| {
                let mut cached = states
                    .cached_state
                    .get::<smithay::wayland::shell::xdg::SurfaceCachedState>();
                let s = cached.current();
                s.min_size.w > 0 && s.min_size.h > 0 && s.min_size == s.max_size
            })
        });

        AddOptions {
            floating: rules.floating.unwrap_or(has_parent || fixed_size),
            fullscreen: rules.fullscreen.unwrap_or(false),
            workspace: rules.workspace,
            focus: !rules.no_focus.unwrap_or(false),
            size: rules.size.map(|[w, h]| Size::from((w as i32, h as i32))),
        }
    }
}

/// Tells a window and its menus which scale to draw at. Returns whether
/// that is news to the window.
pub fn set_window_scale(window: &Window, scale: f64) -> bool {
    let toplevel = window.toplevel().map(|t| t.wl_surface());
    let mut changed = false;
    window.with_surfaces(|surface, states| {
        with_fractional_scale(states, |fs| {
            if Some(surface) == toplevel {
                changed = fs.preferred_scale() != Some(scale);
            }
            fs.set_preferred_scale(scale);
        });
    });
    changed
}

/// A toplevel's app id and title, if it set them.
pub fn window_ids(window: &Window) -> (Option<String>, Option<String>) {
    let Some(toplevel) = window.toplevel() else {
        return (None, None);
    };
    smithay::wayland::compositor::with_states(toplevel.wl_surface(), |states| {
        states
            .data_map
            .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
            .map(|d| {
                let d = d.lock().unwrap();
                (d.app_id.clone(), d.title.clone())
            })
            .unwrap_or_default()
    })
}

/// An output's position and logical size.
pub fn output_geometry(output: &Output) -> Rect {
    let loc = output.current_location();
    let size = output
        .current_mode()
        .map(|m| {
            output
                .current_transform()
                .transform_size(m.size)
                .to_f64()
                .to_logical(output.current_scale().fractional_scale())
                .to_i32_round()
        })
        .unwrap_or_default();
    Rectangle::new(loc, size)
}

impl State {
    /// Sends every window its size and states, tells surfaces which outputs
    /// they are on, and schedules redraws. Call after any layout change.
    pub fn apply_layout(&mut self) {
        let meow = &self.meow;
        let focused = meow.layout.focused().cloned();
        let prefer_ssd = meow.config.general.prefer_no_csd;

        for tile in meow.layout.tiles() {
            let Some(toplevel) = tile.window.toplevel() else {
                continue;
            };
            // The scale first: X11 apps (xwayland-satellite) turn the size
            // that follows into pixels with it.
            let rescaled = meow
                .layout
                .monitor_of(&tile.window)
                .and_then(|m| meow.output_by_name(&m.name))
                .is_some_and(|o| {
                    set_window_scale(&tile.window, o.current_scale().fractional_scale())
                });
            let size = meow.window_rect(tile).size;
            let activated = focused.as_ref() == Some(&tile.window);
            toplevel.with_pending_state(|s| {
                s.size = Some(size);
                for st in [
                    xdg_toplevel::State::TiledLeft,
                    xdg_toplevel::State::TiledRight,
                    xdg_toplevel::State::TiledTop,
                    xdg_toplevel::State::TiledBottom,
                ] {
                    if tile.floating || tile.fullscreen {
                        s.states.unset(st);
                    } else {
                        s.states.set(st);
                    }
                }
                if tile.fullscreen {
                    s.states.set(xdg_toplevel::State::Fullscreen);
                } else {
                    s.states.unset(xdg_toplevel::State::Fullscreen);
                }
                if activated {
                    s.states.set(xdg_toplevel::State::Activated);
                } else {
                    s.states.unset(xdg_toplevel::State::Activated);
                }
                if prefer_ssd && s.decoration_mode.is_some() {
                    s.decoration_mode = Some(
                        smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode::ServerSide,
                    );
                }
            });
            if toplevel.is_initial_configure_sent() {
                if rescaled {
                    // The same size is other pixels now: say it again.
                    toplevel.send_configure();
                } else {
                    toplevel.send_pending_configure();
                }
            }
        }

        self.meow.update_animations();
        self.update_window_outputs();
        self.queue_redraw_all();
    }

    /// Sends wl_surface.enter/leave.
    pub fn update_window_outputs(&mut self) {
        let meow = &self.meow;
        for output in &meow.outputs {
            let Some(mon) = meow.layout.monitor(&output.name()) else {
                continue;
            };
            let visible: Vec<&Window> = mon
                .active_workspace()
                .visible()
                .into_iter()
                .map(|t| &t.window)
                .collect();
            for tile in meow.layout.tiles() {
                let window = &tile.window;
                if visible.contains(&window) {
                    let overlap = Rectangle::from_size(meow.window_rect(tile).size);
                    window.output_enter(output, overlap);
                } else {
                    window.output_leave(output);
                }
            }
        }
    }

    pub fn queue_redraw_all(&mut self) {
        for output in self.meow.outputs.clone() {
            self.backend.queue_redraw(&output);
        }
    }

    pub fn queue_redraw(&mut self, output: &Output) {
        self.backend.queue_redraw(output);
    }

    /// Redraws the output containing `pos`, if any.
    pub fn queue_redraw_at(&mut self, pos: Point<f64, Logical>) {
        if let Some(output) = self
            .meow
            .layout
            .monitor_at(pos)
            .and_then(|m| self.meow.output_by_name(&m.name))
            .cloned()
        {
            self.backend.queue_redraw(&output);
        }
    }

    /// Redraws the output showing the pointer, if any. Locks the pointer, so
    /// it must not be called from a grab or `SeatHandler::cursor_image`.
    pub fn queue_redraw_pointer_output(&mut self) {
        if let Some(pos) = self.meow.seat.get_pointer().map(|p| p.current_location()) {
            self.queue_redraw_at(pos);
        }
    }

    /// Gives keyboard focus to the layout's focused window, unless a popup
    /// grab or the pointer holds it.
    pub fn update_focus(&mut self) {
        let keyboard = self.meow.seat.get_keyboard().expect("seat has a keyboard");
        if keyboard.is_grabbed() {
            return;
        }
        let want = self.wanted_focus();
        if keyboard.current_focus() != want {
            keyboard.set_focus(self, want, SERIAL_COUNTER.next_serial());
        }
    }

    /// After a popup closed. A popup grab whose popups are all gone hands
    /// the keyboard back to their parent on the next key, but a panel's
    /// parent is a bar that takes no keys: the keyboard goes where it
    /// should be now instead. A grab still going (a parent menu still open)
    /// ignores this.
    pub fn focus_after_popup(&mut self) {
        self.meow.popups.cleanup();
        let keyboard = self.meow.seat.get_keyboard().expect("seat has a keyboard");
        if keyboard.is_grabbed() {
            let want = self.wanted_focus();
            keyboard.set_focus(self, want, SERIAL_COUNTER.next_serial());
        }
        self.update_focus();
    }

    /// What should have the keyboard: nothing while locked (the lock
    /// screen is meowm's own), else an exclusive layer surface or the
    /// focused window.
    fn wanted_focus(&self) -> Option<WlSurface> {
        if self.meow.is_locked() {
            None
        } else {
            self.meow.layer_focus_or_window()
        }
    }

    /// Everything that should happen after the layout changed.
    pub fn layout_changed(&mut self) {
        self.update_focus();
        self.apply_layout();
    }

    /// Sends frame callbacks after `output` was drawn.
    ///
    /// A surface gets them only from the output it is mostly shown on, so a
    /// window spanning two monitors isn't driven by both. Every window also
    /// gets one about every second regardless, so windows that are hidden
    /// (other workspaces, fully covered) never freeze completely.
    pub fn post_render(&mut self, output: &Output, states: &RenderElementStates) {
        self.lock_frame_drawn(output);
        let meow = &self.meow;
        let time = meow.start_time.elapsed();
        let throttle = Some(Duration::from_secs(1));

        // Smithay's idea of a surface's primary output (used for dmabuf and
        // presentation feedback) is updated from what each output drew. Every
        // window is updated, not just the ones shown here: a window that left
        // this output must drop it, or it keeps the faster monitor it was once
        // on for good.
        let visible = meow.visible_windows(output);
        for tile in meow.layout.tiles() {
            tile.window.with_surfaces(|surface, data| {
                update_surface_primary_scanout_output(
                    surface,
                    output,
                    data,
                    states,
                    default_primary_scanout_output_compare,
                );
            });
        }
        // Frame callbacks follow the layout instead: a window is on exactly
        // one monitor, and that monitor paces it.
        for window in &visible {
            window.send_frame(output, time, throttle, |_, _| Some(output.clone()));
        }
        for tile in meow.layout.tiles() {
            if !meow.layout.is_visible(&tile.window) {
                tile.window.send_frame(output, time, throttle, |_, _| None);
            }
        }
        for layer in layer_map_for_output(output).layers() {
            layer.with_surfaces(|surface, data| {
                update_surface_primary_scanout_output(
                    surface,
                    output,
                    data,
                    states,
                    default_primary_scanout_output_compare,
                );
            });
            // A layer surface belongs to this output alone.
            layer.send_frame(output, time, throttle, |_, _| Some(output.clone()));
        }

        // The cursor and drag icon are drawn on one output at a time.
        let cursor = match crate::input::cursor_surface(&meow.cursor_status) {
            crate::input::CursorSurface::Some(surface) => Some(surface),
            crate::input::CursorSurface::None => None,
        };
        for surface in cursor.iter().chain(&meow.dnd_icon) {
            send_frames_surface_tree(surface, output, time, None, |_, _| Some(output.clone()));
        }
    }

    /// Collects presentation feedback for what was just drawn on `output`.
    /// The backend marks it presented once the frame is actually shown.
    pub fn take_presentation_feedback(
        &self,
        output: &Output,
        states: &RenderElementStates,
    ) -> OutputPresentationFeedback {
        let mut feedback = OutputPresentationFeedback::new(output);
        for window in self.meow.visible_windows(output) {
            window.take_presentation_feedback(
                &mut feedback,
                |_, _| Some(output.clone()),
                |surface, _| surface_presentation_feedback_flags_from_states(surface, states),
            );
        }
        for layer in layer_map_for_output(output).layers() {
            layer.take_presentation_feedback(
                &mut feedback,
                |_, _| Some(output.clone()),
                |surface, _| surface_presentation_feedback_flags_from_states(surface, states),
            );
        }
        feedback
    }

    /// Dynamic workspaces: closes the empty ones between used ones, on
    /// monitors that are still (not sliding, swiped or in the overview),
    /// so nothing jumps.
    fn compact_workspaces(&mut self) {
        let meow = &self.meow;
        if !meow.config.layout.dynamic_workspaces || meow.overview_shown() {
            return;
        }
        let now = meow.now();
        let still: Vec<String> = meow
            .layout
            .monitors()
            .iter()
            .filter(|m| {
                meow.workspace_swipe
                    .as_ref()
                    .is_none_or(|s| s.monitor != m.name)
                    && meow.workspace_view.get(&m.name).is_none_or(|a| {
                        a.is_done(now) && (a.value(now) - m.active_index() as f64).abs() < 1e-3
                    })
            })
            .map(|m| m.name.clone())
            .collect();
        for name in still {
            if !self.meow.layout.compact_workspaces(&name) {
                continue;
            }
            // Same workspace on screen, at its new place.
            let active = self
                .meow
                .layout
                .monitor(&name)
                .map_or(0, |m| m.active_index());
            self.meow
                .workspace_view
                .insert(name.clone(), crate::anim::Anim::fixed(active as f64));
            self.meow.update_animations();
            if let Some(output) = self.meow.output_by_name(&name).cloned() {
                self.backend.queue_redraw(&output);
            }
        }
    }

    /// Runs after every event loop dispatch.
    pub fn refresh_and_flush(&mut self) {
        self.meow.popups.cleanup();
        for tile in self.meow.layout.tiles() {
            tile.window.refresh();
        }
        self.refresh_wlr_toplevels();
        self.refresh_output_management();
        self.compact_workspaces();
        self.refresh_ipc();
        crate::backend::redraw_queued(self);
        if let Err(err) = self.meow.display_handle.flush_clients() {
            warn!("failed to flush clients: {err}");
        }
    }
}
