//! meowm-shell: meowm's bar (and, later, its panels).
//!
//! A separate process so a crash in the UI never takes windows down; meowm
//! starts it and restarts it. It reads the same config file as meowm
//! (`$MEOWM_CONFIG`), follows the compositor's state over IPC, and draws on
//! the CPU into shared memory.

mod bar;
mod clock;
mod ipc;
mod model;

use std::{path::PathBuf, sync::mpsc, time::Duration};

use meowm_config::Config;
use meowm_ipc::{Action, LayoutTarget, MonitorTarget, WorkspaceTarget};
use meowm_ui::Text;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat, delegate_shm,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{EventLoop, LoopHandle, channel},
        calloop_wayland_source::WaylandSource,
        client::{
            Connection, Dispatch, Proxy, QueueHandle,
            globals::registry_queue_init,
            protocol::{wl_output, wl_pointer, wl_seat, wl_surface},
        },
        protocols::wp::{
            cursor_shape::v1::client::wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
            fractional_scale::v1::client::{
                wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
                wp_fractional_scale_v1::{self, WpFractionalScaleV1},
            },
            viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
        },
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        pointer::{
            PointerEvent, PointerEventKind, PointerHandler, cursor_shape::CursorShapeManager,
        },
    },
    shell::{
        WaylandSurface,
        wlr_layer::{LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure},
    },
    shm::{Shm, ShmHandler},
};
use tracing::{error, info, warn};

use crate::{
    bar::Bar,
    ipc::FromMeowm,
    model::{Model, Msg},
};

/// Left mouse button (linux/input-event-codes.h).
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

pub struct App {
    registry: RegistryState,
    seat: SeatState,
    outputs: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    viewporter: Option<WpViewporter>,
    fractional: Option<WpFractionalScaleManagerV1>,
    cursor_shape: Option<CursorShapeManager>,
    pointer: Option<(wl_pointer::WlPointer, Option<WpCursorShapeDeviceV1>)>,
    /// Smooth-scroll distance not yet turned into a step.
    scroll: f64,

    bars: Vec<Bar>,
    model: Model,
    config: Config,
    config_path: PathBuf,
    text: Text,
    actions: mpsc::Sender<Vec<Action>>,
    qh: QueueHandle<App>,
    handle: LoopHandle<'static, App>,
    clock: clock::Clock,
    exit: Option<i32>,
}

fn main() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("meowm_shell=info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .init();
    if let Err(err) = run() {
        error!("{err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let config_path = std::env::var_os("MEOWM_CONFIG")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(Config::default_path);
    let config = load_config(&config_path).unwrap_or_default();

    let conn = Connection::connect_to_env().map_err(|e| format!("no Wayland display: {e}"))?;
    let (globals, queue) = registry_queue_init::<App>(&conn).map_err(|e| e.to_string())?;
    let qh = queue.handle();
    let mut event_loop: EventLoop<'static, App> =
        EventLoop::try_new().map_err(|e| e.to_string())?;
    let handle = event_loop.handle();
    WaylandSource::new(conn.clone(), queue)
        .insert(handle.clone())
        .map_err(|e| e.to_string())?;

    let events = ipc::subscribe().map_err(|e| format!("cannot reach meowm over IPC: {e}"))?;
    handle
        .insert_source(events, |event, _, app| match event {
            channel::Event::Msg(FromMeowm::Event(e)) => app.on_event(e),
            channel::Event::Msg(FromMeowm::Lost(why)) => {
                info!("meowm went away ({why}); quitting");
                app.exit = Some(0);
            }
            channel::Event::Closed => app.exit = Some(0),
        })
        .map_err(|e| e.to_string())?;
    let actions = ipc::actions().map_err(|e| format!("cannot reach meowm over IPC: {e}"))?;

    let compositor =
        CompositorState::bind(&globals, &qh).map_err(|e| format!("wl_compositor: {e}"))?;
    let layer_shell =
        LayerShell::bind(&globals, &qh).map_err(|e| format!("no layer shell: {e}"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm: {e}"))?;
    let viewporter = globals.bind::<WpViewporter, _, _>(&qh, 1..=1, ()).ok();
    let fractional = globals
        .bind::<WpFractionalScaleManagerV1, _, _>(&qh, 1..=1, ())
        .ok();
    let cursor_shape = CursorShapeManager::bind(&globals, &qh).ok();

    let text = Text::new(&config.shell.font);
    let mut app = App {
        registry: RegistryState::new(&globals),
        seat: SeatState::new(&globals, &qh),
        outputs: OutputState::new(&globals, &qh),
        compositor,
        layer_shell,
        shm,
        viewporter,
        fractional,
        cursor_shape,
        pointer: None,
        scroll: 0.0,
        bars: Vec::new(),
        model: Model::default(),
        config,
        config_path,
        text,
        actions,
        qh,
        handle: handle.clone(),
        clock: clock::Clock::default(),
        exit: None,
    };
    app.tick_clock();

    while app.exit.is_none() {
        event_loop
            .dispatch(Duration::from_secs(60), &mut app)
            .map_err(|e| e.to_string())?;
        app.draw();
    }
    match app.exit {
        Some(0) | None => Ok(()),
        Some(code) => Err(format!("exit code {code}")),
    }
}

fn load_config(path: &std::path::Path) -> Option<Config> {
    match Config::load(path) {
        Ok(c) => Some(c),
        Err(e) if !path.exists() => {
            info!(
                "no config at {} ({}); using the defaults",
                path.display(),
                e.message
            );
            None
        }
        Err(e) => {
            warn!("config not loaded: {}", e.detail);
            None
        }
    }
}

impl App {
    fn on_event(&mut self, event: meowm_ipc::Event) {
        let reload = matches!(event, meowm_ipc::Event::Config(n)
            if self.model.config_generation.is_some_and(|old| old != n));
        if self.model.apply(event) {
            self.mark_dirty();
        }
        if reload {
            self.reload_config();
        }
        // Outputs may have arrived: bars for monitors matched by description.
        self.sync_bars();
    }

    fn reload_config(&mut self) {
        let Some(config) = load_config(&self.config_path) else {
            return;
        };
        let old = std::mem::replace(&mut self.config, config);
        info!("config reloaded");
        self.text.set_family(&self.config.shell.font);
        if old.shell.bar != self.config.shell.bar || old.shell.enable != self.config.shell.enable {
            // Size, edge or monitors changed: start the bars over.
            self.bars.clear();
        }
        self.tick_clock();
        self.sync_bars();
        self.mark_dirty();
    }

    fn mark_dirty(&mut self) {
        for bar in &mut self.bars {
            bar.dirty = true;
        }
    }

    fn draw(&mut self) {
        let Self {
            bars,
            text,
            model,
            config,
            qh,
            ..
        } = self;
        for bar in bars {
            bar.draw(qh, text, model, config);
        }
    }

    /// Whether `connector` should have a bar.
    fn wants_bar(&self, connector: &str) -> bool {
        let shell = &self.config.shell;
        if !shell.enable || !shell.bar.enable {
            return false;
        }
        let list = &shell.bar.outputs;
        list.is_empty()
            || list.iter().any(|o| {
                o.eq_ignore_ascii_case(connector)
                    || self
                        .model
                        .description(connector)
                        .is_some_and(|d| d.eq_ignore_ascii_case(o))
            })
    }

    /// Creates and removes bars to match the monitors and the config.
    fn sync_bars(&mut self) {
        let outputs: Vec<(wl_output::WlOutput, String, i32)> = self
            .outputs
            .outputs()
            .filter_map(|o| {
                let info = self.outputs.info(&o)?;
                Some((o, info.name?, info.scale_factor))
            })
            .collect();
        self.bars
            .retain(|b| outputs.iter().any(|(o, _, _)| *o == b.output));
        let unwanted: Vec<String> = self
            .bars
            .iter()
            .filter(|b| !self.wants_bar(&b.name))
            .map(|b| b.name.clone())
            .collect();
        self.bars.retain(|b| !unwanted.contains(&b.name));
        for (output, name, scale) in outputs {
            if self.bars.iter().any(|b| b.output == output) || !self.wants_bar(&name) {
                continue;
            }
            if let Some(bar) = Bar::new(
                &self.qh,
                &self.compositor,
                &self.layer_shell,
                &self.shm,
                self.viewporter.as_ref(),
                self.fractional.as_ref(),
                output,
                name,
                &self.config,
                scale,
            ) {
                self.bars.push(bar);
            }
        }
    }

    fn bar_for_surface(&mut self, surface: &wl_surface::WlSurface) -> Option<&mut Bar> {
        self.bars
            .iter_mut()
            .find(|b| b.layer.wl_surface() == surface)
    }

    fn run(&mut self, msg: Msg) {
        let focus = |output: &str| Action::FocusMonitor(MonitorTarget::Name(output.into()));
        let actions = match msg {
            Msg::Workspace { output, id } => vec![
                focus(&output),
                Action::Workspace(WorkspaceTarget::Index(id)),
            ],
            Msg::StepWorkspace { output, next } => vec![
                focus(&output),
                Action::Workspace(if next {
                    WorkspaceTarget::Next
                } else {
                    WorkspaceTarget::Prev
                }),
            ],
            Msg::NextLayout { output, forward } => vec![
                focus(&output),
                Action::Layout(if forward {
                    LayoutTarget::Next
                } else {
                    LayoutTarget::Prev
                }),
            ],
        };
        if self.actions.send(actions).is_err() {
            warn!("the IPC connection for actions is gone");
        }
    }

    /// Updates the clock text and sets the timer for its next change.
    fn tick_clock(&mut self) {
        let text = clock::format(&self.config.shell.clock.format);
        if text != self.model.clock {
            self.model.clock = text;
            self.mark_dirty();
        }
        let delay = clock::until_next_change(&self.config.shell.clock.format);
        self.clock.arm(&self.handle, delay);
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        factor: i32,
    ) {
        let fractional = self.fractional.is_some();
        if let Some(bar) = self.bar_for_surface(surface)
            && !fractional
        {
            bar.scale120 = factor.max(1) as u32 * 120;
            bar.dirty = true;
        }
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _: u32,
    ) {
        if let Some(bar) = self.bar_for_surface(surface) {
            bar.frame_pending = false;
        }
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.sync_bars();
    }

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.sync_bars();
    }

    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.bars.retain(|b| b.output != output);
    }
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        // The monitor went away; a new bar comes with the next output event.
        self.bars.retain(|b| &b.layer != layer);
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        let height = self.config.shell.bar.height;
        if let Some(bar) = self.bars.iter_mut().find(|b| &b.layer == layer) {
            let (w, h) = configure.new_size;
            bar.size = Some((w.max(1), if h == 0 { height } else { h }));
            bar.dirty = true;
            // A configure isn't a frame: drawing must not wait for one.
            bar.frame_pending = false;
        }
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer && self.pointer.is_none() {
            match self.seat.get_pointer(qh, &seat) {
                Ok(pointer) => {
                    let device = self
                        .cursor_shape
                        .as_ref()
                        .map(|m| m.get_shape_device(&pointer, qh));
                    self.pointer = Some((pointer, device));
                }
                Err(err) => warn!("no pointer: {err}"),
            }
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer
            && let Some((pointer, device)) = self.pointer.take()
        {
            if let Some(d) = device {
                d.destroy();
            }
            pointer.release();
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl PointerHandler for App {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            let device = self.pointer.as_ref().and_then(|(_, d)| d.clone());
            let Some(bar) = self.bar_for_surface(&event.surface) else {
                continue;
            };
            let scale = f64::from(bar.scale());
            let (x, y) = (
                (event.position.0 * scale) as f32,
                (event.position.1 * scale) as f32,
            );
            let hovered = |bar: &Bar| bar.scene.region_at(x, y).map(|r| r.key);
            match event.kind {
                PointerEventKind::Enter { serial } => {
                    if let Some(d) = device {
                        d.set_shape(serial, Shape::Default);
                    }
                    let h = hovered(bar);
                    if h != bar.hovered {
                        bar.hovered = h;
                        bar.dirty = true;
                    }
                }
                PointerEventKind::Motion { .. } => {
                    let h = hovered(bar);
                    if h != bar.hovered {
                        bar.hovered = h;
                        bar.dirty = true;
                    }
                }
                PointerEventKind::Leave { .. } => {
                    if bar.hovered.take().is_some() {
                        bar.dirty = true;
                    }
                }
                PointerEventKind::Press { button, .. } => {
                    let msg = bar.scene.region_at(x, y).and_then(|r| match button {
                        BTN_LEFT => r.on_click.clone(),
                        // Right click: backwards, where that means something.
                        BTN_RIGHT => r.on_scroll.as_ref().map(|s| s.0.clone()),
                        _ => None,
                    });
                    if let Some(msg) = msg {
                        self.run(msg);
                    }
                }
                PointerEventKind::Release { .. } => {}
                PointerEventKind::Axis { vertical, .. } => {
                    let Some((up, down)) =
                        bar.scene.region_at(x, y).and_then(|r| r.on_scroll.clone())
                    else {
                        continue;
                    };
                    // Wheels: one step per notch. Touchpads: one per 30 px.
                    let steps = if vertical.value120 != 0 {
                        self.scroll += f64::from(vertical.value120) / 120.0;
                        let s = self.scroll.trunc();
                        self.scroll -= s;
                        s as i32
                    } else if vertical.discrete != 0 {
                        vertical.discrete
                    } else {
                        self.scroll += vertical.absolute / 30.0;
                        let s = self.scroll.trunc();
                        self.scroll -= s;
                        s as i32
                    };
                    if vertical.stop {
                        self.scroll = 0.0;
                    }
                    for _ in 0..steps.unsigned_abs().min(5) {
                        self.run(if steps < 0 { up.clone() } else { down.clone() });
                    }
                }
            }
        }
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

impl Dispatch<WpViewporter, ()> for App {
    fn event(
        _: &mut Self,
        _: &WpViewporter,
        _: <WpViewporter as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpViewport, ()> for App {
    fn event(
        _: &mut Self,
        _: &WpViewport,
        _: <WpViewport as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpFractionalScaleManagerV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &WpFractionalScaleManagerV1,
        _: <WpFractionalScaleManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpFractionalScaleV1, wl_surface::WlSurface> for App {
    fn event(
        app: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        surface: &wl_surface::WlSurface,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && let Some(bar) = app.bar_for_surface(surface)
            && bar.scale120 != scale
        {
            bar.scale120 = scale;
            bar.dirty = true;
        }
    }
}

delegate_compositor!(App);
delegate_output!(App);
delegate_shm!(App);
delegate_seat!(App);
delegate_pointer!(App);
delegate_layer!(App);
delegate_registry!(App);
