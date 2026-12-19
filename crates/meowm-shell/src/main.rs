//! meowm-shell: meowm's bar and its panels (battery, power menu...), the
//! notification daemon and the app launcher.
//!
//! A separate process so a crash in the UI never takes windows down; meowm
//! starts it and restarts it. It reads the same config file as meowm
//! (`$MEOWM_CONFIG`), follows the compositor's state over IPC and the
//! system's over D-Bus, and draws on the CPU into shared memory.

mod access;
mod bar;
mod clock;
mod config_edit;
mod default_apps;
mod ipc;
mod model;
mod overlay;
mod panel;
mod services;
mod settings;
mod views;
mod wallpapers;

use std::{
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

use meowm_config::{
    Color, Config,
    shell::{Corner, PowerAction},
};
use meowm_ipc::{Action, LayoutTarget, MonitorTarget, ShellAction, WorkspaceTarget};
use meowm_ui::{Scaled, Text};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer,
    delegate_registry, delegate_seat, delegate_shm, delegate_xdg_popup, delegate_xdg_shell,
    delegate_xdg_window,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{
            EventLoop, LoopHandle, RegistrationToken, channel,
            timer::{TimeoutAction, Timer},
        },
        calloop_wayland_source::WaylandSource,
        client::{
            Connection, Dispatch, Proxy, QueueHandle,
            globals::registry_queue_init,
            protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_surface},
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
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
        pointer::{
            AxisScroll, PointerEvent, PointerEventKind, PointerHandler,
            cursor_shape::CursorShapeManager,
        },
    },
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
        xdg::{
            XdgShell,
            popup::{Popup, PopupConfigure, PopupHandler},
            window::{Window, WindowConfigure, WindowHandler},
        },
    },
    shm::{Shm, ShmHandler},
};
use tracing::{error, info, warn};
use wayland_protocols::ext::background_effect::v1::client::{
    ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1,
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};

use crate::{
    bar::Bar,
    ipc::FromMeowm,
    model::{LauncherState, Model, Msg, Note, PanelKind},
    overlay::{Overlay, Placement},
    panel::Panel,
    services::{
        Command, Services, Update,
        apps::{AppsRequest, History, Search},
        audio::AudioCommand,
        bluetooth::{BtCommand, BtPrompt},
        network::{NetCommand, Security},
        notifications::{NotifCommand, Notification, Urgency},
        tray::TrayCommand,
    },
    settings::SettingsWindow,
    views::{
        Look, card_rects, launcher_view, panel_view, panel_width, popups_view, settings_page,
        settings_sidebar,
    },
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
    xdg: XdgShell,
    shm: Shm,
    viewporter: Option<WpViewporter>,
    fractional: Option<WpFractionalScaleManagerV1>,
    /// ext-background-effect: where meowm blurs behind the notification
    /// popups.
    effects: Option<ExtBackgroundEffectManagerV1>,
    cursor_shape: Option<CursorShapeManager>,
    pointer: Option<(wl_pointer::WlPointer, Option<WpCursorShapeDeviceV1>)>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    /// Control is held.
    ctrl: bool,
    wl_seat: Option<wl_seat::WlSeat>,
    /// Smooth-scroll distance not yet turned into a step.
    scroll: f64,

    bars: Vec<Bar>,
    /// The open panel; one at a time.
    panel: Option<Panel>,
    /// Notification popups, on one monitor.
    popups: Option<Overlay>,
    /// The launcher, while open.
    launcher: Option<Overlay>,
    /// The settings window, while open.
    settings: Option<SettingsWindow>,
    /// Fires when the next popup is due to go.
    popup_timer: Option<RegistrationToken>,
    /// A slider's value, shown but not yet written to meowm.toml.
    config_drag: Option<DraggedConfig>,
    config_drag_timer: Option<RegistrationToken>,
    /// The pointer is on the popups: they stay.
    popups_hovered: bool,
    /// Launches, for ranking the launcher's results.
    history: History,
    search: Search,
    /// The icon theme and color the services were last given.
    icon_settings: Option<(String, Color)>,
    services: Services,
    /// Screen readers.
    access: access::Access,
    debug_panel_done: bool,
    /// Looking for Bluetooth devices while the panel is open.
    scanning: bool,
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
    let (access_tx, access_rx) = channel::channel::<access::AccessEvent>();
    handle
        .insert_source(access_rx, |event, _, app| {
            if let channel::Event::Msg(e) = event {
                app.on_access(e);
            }
        })
        .map_err(|e| e.to_string())?;

    let compositor =
        CompositorState::bind(&globals, &qh).map_err(|e| format!("wl_compositor: {e}"))?;
    let layer_shell =
        LayerShell::bind(&globals, &qh).map_err(|e| format!("no layer shell: {e}"))?;
    let xdg = XdgShell::bind(&globals, &qh).map_err(|e| format!("no xdg shell: {e}"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm: {e}"))?;
    let viewporter = globals.bind::<WpViewporter, _, _>(&qh, 1..=1, ()).ok();
    let fractional = globals
        .bind::<WpFractionalScaleManagerV1, _, _>(&qh, 1..=1, ())
        .ok();
    let cursor_shape = CursorShapeManager::bind(&globals, &qh).ok();
    let effects = globals
        .bind::<ExtBackgroundEffectManagerV1, _, _>(&qh, 1..=1, ())
        .ok();

    let text = Text::new(&config.shell.font);
    let mut app = App {
        registry: RegistryState::new(&globals),
        seat: SeatState::new(&globals, &qh),
        outputs: OutputState::new(&globals, &qh),
        compositor,
        layer_shell,
        xdg,
        shm,
        viewporter,
        fractional,
        effects,
        cursor_shape,
        pointer: None,
        keyboard: None,
        ctrl: false,
        wl_seat: None,
        scroll: 0.0,
        bars: Vec::new(),
        panel: None,
        popups: None,
        launcher: None,
        settings: None,
        popup_timer: None,
        config_drag: None,
        config_drag_timer: None,
        popups_hovered: false,
        history: History::load(),
        search: Search::default(),
        icon_settings: None,
        services: Services::start(
            &handle,
            services::Agents {
                network: config.shell.network.agent,
                bluetooth: config.shell.bluetooth.agent,
                notifications: config.shell.notifications.enable,
            },
        ),
        access: access::Access::new(access_tx),
        debug_panel_done: false,
        scanning: false,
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
    app.model.do_not_disturb = app.config.shell.notifications.do_not_disturb;
    app.tick_clock();
    app.icon_settings();

    while app.exit.is_none() {
        event_loop
            .dispatch(Duration::from_secs(60), &mut app)
            .map_err(|e| e.to_string())?;
        app.draw();
        app.debug_panel();
    }
    match app.exit {
        Some(0) | None => Ok(()),
        Some(code) => Err(format!("exit code {code}")),
    }
}

/// A slider's change to meowm.toml, shown but not yet written.
struct DraggedConfig {
    /// The whole file, with the change.
    text: String,
    /// The last change, to skip repeats while dragging.
    last: (&'static [&'static str], config_edit::Setting),
}

/// How long a slider rests before its value is written.
const DRAG_WRITE_DELAY: Duration = Duration::from_millis(250);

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
        if let meowm_ipc::Event::Shell(action) = event {
            return self.shell_action(action);
        }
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
        if self.config_drag.is_some() {
            // A slider is being dragged: its value, not yet written, wins.
            return;
        }
        let Some(config) = load_config(&self.config_path) else {
            return;
        };
        info!("config reloaded");
        self.apply_config(config);
    }

    /// A slider moved: shows its value at once, and writes it into
    /// meowm.toml once the dragging pauses.
    fn drag_config(&mut self, keys: &'static [&'static str], setting: config_edit::Setting) {
        if self
            .config_drag
            .as_ref()
            .is_some_and(|d| d.last == (keys, setting.clone()))
        {
            return;
        }
        let base = match &self.config_drag {
            Some(d) => Ok(d.text.clone()),
            None => config_edit::read(&self.config_path),
        };
        let text = match base.and_then(|t| config_edit::set_in(&t, keys, &setting)) {
            Ok(t) => t,
            Err(err) => {
                warn!("cannot change {}: {err}", keys.join("."));
                return;
            }
        };
        match Config::parse(&text) {
            Ok(config) => self.apply_config(config),
            Err(err) => {
                warn!("cannot change {}: {}", keys.join("."), err.message);
                return;
            }
        }
        self.config_drag = Some(DraggedConfig {
            text,
            last: (keys, setting),
        });
        if let Some(timer) = self.config_drag_timer.take() {
            self.handle.remove(timer);
        }
        self.config_drag_timer = self
            .handle
            .insert_source(Timer::from_duration(DRAG_WRITE_DELAY), |_, _, app| {
                app.config_drag_timer = None;
                app.write_dragged_config();
                TimeoutAction::Drop
            })
            .ok();
    }

    /// Writes what a slider set, if it isn't written yet.
    fn write_dragged_config(&mut self) {
        if let Some(timer) = self.config_drag_timer.take() {
            self.handle.remove(timer);
        }
        let Some(dragged) = self.config_drag.take() else {
            return;
        };
        let (keys, setting) = &dragged.last;
        match config_edit::write(&self.config_path, &dragged.text) {
            Ok(()) => info!("{} set to {setting:?}", keys.join(".")),
            Err(err) => warn!("cannot change {}: {err}", keys.join(".")),
        }
    }

    fn apply_config(&mut self, config: Config) {
        let old = std::mem::replace(&mut self.config, config);
        self.text.set_family(&self.config.shell.font);
        self.icon_settings();
        let (n_old, n_new) = (&old.shell.notifications, &self.config.shell.notifications);
        if (n_old.position, n_old.width, &n_old.output)
            != (n_new.position, n_new.width, &n_new.output)
        {
            // Placed again, with the new settings.
            self.popups = None;
            self.sync_popups();
        }
        if old.shell.launcher != self.config.shell.launcher {
            self.close_launcher();
        }
        if old.shell.bar != self.config.shell.bar || old.shell.enable != self.config.shell.enable {
            // Size, edge or monitors changed: start the bars over.
            self.close_panel();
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
        if let Some(p) = &mut self.panel {
            p.dirty = true;
        }
        for o in [&mut self.popups, &mut self.launcher].into_iter().flatten() {
            o.dirty = true;
        }
        if let Some(s) = &mut self.settings {
            s.dirty = true;
        }
    }

    fn on_update(&mut self, update: Update) {
        match update {
            Update::Battery(b) => self.model.battery = b,
            Update::Profiles(p) => self.model.profiles = p,
            Update::ProfileNote(n) => self.model.profile_note = n,
            Update::Thumbnail(path, image) => {
                self.model.wallpapers.thumbs.insert(path, image);
            }
            Update::ChargeLimit(c) => self.model.charge_limit = c,
            Update::Power(c) => self.model.power = c,
            Update::Audio(a) => self.model.audio = a,
            Update::Network(n) => self.model.network = n,
            Update::Prompt(p) => {
                let new = p.is_some();
                self.model.prompt = p;
                if new {
                    self.model.asking = None;
                    self.model.password.clear();
                    self.show_prompt(PanelKind::Network);
                }
            }
            Update::Bluetooth(b) => self.model.bluetooth = b,
            Update::Tray(items) => self.model.tray = items,
            Update::TrayMenu { key, menu } => {
                if let Some(open) = self.model.tray_menu.as_mut().filter(|m| m.key == key) {
                    open.menu = menu;
                    open.loaded = true;
                }
            }
            Update::Notification(n) => return self.add_note(*n),
            Update::NotificationClosed(id) => return self.remove_note(id, None),
            Update::Apps(apps) => {
                self.model.apps = apps;
                self.update_results(true);
            }
            Update::WallpaperFolder(picked) => match picked {
                Ok(Some(folder)) => self.add_wallpaper_folder(&folder),
                Ok(None) => {}
                Err(err) => {
                    warn!("{err}");
                    self.model.wallpapers.note = Some(err);
                }
            },
            Update::BtPrompt(p) => {
                let new = p.is_some();
                self.model.bt_prompt = p;
                if new {
                    self.model.password.clear();
                    self.show_prompt(PanelKind::Bluetooth);
                }
            }
        }
        self.mark_dirty();
    }

    fn draw(&mut self) {
        let Self {
            bars,
            panel,
            popups,
            launcher,
            xdg,
            text,
            model,
            config,
            qh,
            compositor,
            ..
        } = self;
        for bar in bars {
            bar.draw(qh, text, model, config);
        }
        if let Some(panel) = panel
            && panel.wants_draw()
        {
            let look = Look::new(config);
            let view = panel_view(panel.kind, model, config, &look);
            panel.draw(qh, xdg, text, &view, config);
        }
        if let Some(p) = popups
            && p.wants_draw()
        {
            let look = Look::new(config);
            let top = matches!(
                config.shell.notifications.position,
                Corner::TopLeft | Corner::TopCenter | Corner::TopRight
            );
            let view = popups_view(model, config, &look, top);
            p.draw(
                qh,
                compositor,
                text,
                &view,
                Color::rgba(0, 0, 0, 0),
                0.0,
                4000,
            );
        }
        if let Some(l) = launcher
            && l.wants_draw()
        {
            let look = Look::new(config);
            let view = launcher_view(model, config, &look);
            let theme = &config.shell.theme;
            l.draw(
                qh,
                compositor,
                text,
                &view,
                theme.panel,
                theme.panel_radius,
                4000,
            );
        }
        if let Some(s) = &mut self.settings
            && s.wants_draw()
        {
            let look = Look::new(config);
            let theme = &config.shell.theme;
            let sidebar = settings_sidebar(model, &look);
            let page = settings_page(model, config, &look, s.page_width());
            let side = Color {
                a: 0xff,
                ..theme.background
            };
            s.draw(
                qh,
                text,
                &sidebar,
                &page,
                Color {
                    a: 0xff,
                    ..theme.panel
                },
                side,
            );
        }
        self.sync_access();
    }

    /// Tells screen readers what each surface shows (only does work while
    /// one runs).
    fn sync_access(&mut self) {
        let Self {
            access,
            bars,
            panel,
            popups,
            launcher,
            ..
        } = self;
        for bar in bars.iter() {
            let window = access::Window::Bar(bar.name.clone());
            access.update(&window, &format!("Bar on {}", bar.name), &bar.scene, false);
        }
        if let Some(p) = panel {
            let title = match p.kind {
                PanelKind::Network => "Network",
                PanelKind::Bluetooth => "Bluetooth",
                PanelKind::Audio => "Audio",
                PanelKind::Battery => "Battery",
                PanelKind::Power => "Power",
                PanelKind::Tray => "Menu",
                PanelKind::Notifications => "Notifications",
            };
            access.update(&access::Window::Panel, title, &p.scene, true);
        }
        if let Some(p) = popups {
            access.update(
                &access::Window::Popups,
                "Notification popups",
                &p.scene,
                false,
            );
        }
        if let Some(l) = launcher {
            access.update(&access::Window::Launcher, "Launcher", &l.scene, true);
        }
        let names: Vec<String> = bars.iter().map(|b| b.name.clone()).collect();
        let (panel, popups, launcher) = (panel.is_some(), popups.is_some(), launcher.is_some());
        access.retain(|w| match w {
            access::Window::Bar(name) => names.contains(name),
            access::Window::Panel => panel,
            access::Window::Popups => popups,
            access::Window::Launcher => launcher,
        });
    }

    fn on_access(&mut self, event: access::AccessEvent) {
        match event {
            access::AccessEvent::Activated => self.sync_access(),
            access::AccessEvent::Action(window, request) => self.access_action(&window, &request),
        }
    }

    /// Does what a screen reader asks of a node: what clicking, right
    /// clicking or scrolling it would do.
    fn access_action(&mut self, window: &access::Window, request: &accesskit::ActionRequest) {
        use accesskit::{Action as A, ActionData};
        let bar = match window {
            access::Window::Bar(name) => self.bars.iter().position(|b| &b.name == name),
            _ => None,
        };
        let scene = match window {
            access::Window::Bar(_) => bar.map(|i| &self.bars[i].scene),
            access::Window::Panel => self.panel.as_ref().map(|p| &p.scene),
            access::Window::Popups => self.popups.as_ref().map(|p| &p.scene),
            access::Window::Launcher => self.launcher.as_ref().map(|l| &l.scene),
        };
        let Some(region) = scene.and_then(|s| s.region(request.target_node.0)) else {
            return;
        };
        let msg = match (request.action, &request.data) {
            (A::Click | A::Focus, _) => region.on_click.clone(),
            (A::ShowContextMenu, _) => region.on_secondary.clone(),
            (A::Increment, _) => region.on_scroll.as_ref().map(|s| s.0.clone()),
            (A::Decrement, _) => region.on_scroll.as_ref().map(|s| s.1.clone()),
            (A::SetValue, Some(ActionData::NumericValue(v))) => {
                let f = (*v / 100.0).clamp(0.0, 1.0) as f32;
                region.drag(region.rect.x + f * region.rect.w)
            }
            _ => None,
        };
        let rect = region.rect;
        match bar {
            Some(i) => self.bar_press(i, rect, msg, 0),
            None => {
                if let Some(msg) = msg {
                    self.run(msg);
                }
            }
        }
    }

    /// Opens `kind`'s panel under `anchor` (physical pixels) on bar `i`.
    fn open_panel(&mut self, kind: PanelKind, i: usize, anchor: meowm_ui::Rect, serial: u32) {
        // Closing what's open forgets the tray menu this one is to show.
        let menu = self.model.tray_menu.take();
        self.close_panel();
        if kind == PanelKind::Tray {
            self.model.tray_menu = menu;
        }
        if kind == PanelKind::Notifications {
            for n in &mut self.model.notes {
                n.seen = true;
            }
            self.model.center_offset = 0;
            // They are all in the center, and would cover it.
            self.dismiss_popups();
        }
        let bar = &self.bars[i];
        let scale = bar.scale();
        let look = Look::new(&self.config);
        let view = panel_view(kind, &self.model, &self.config, &look);
        let (_, h) = meowm_ui::measure(
            &mut Scaled {
                text: &mut self.text,
                scale,
            },
            &view,
            scale,
        );
        // Room below (or above) the bar, with a margin.
        let screen = self
            .outputs
            .info(&bar.output)
            .and_then(|i| i.logical_size)
            .map_or(800, |(_, h)| h.max(1) as u32);
        let max = screen
            .saturating_sub(self.config.shell.bar.height + 24)
            .max(100);
        self.panel = Panel::open(
            &self.qh,
            &self.compositor,
            &self.xdg,
            &self.shm,
            self.viewporter.as_ref(),
            self.wl_seat.as_ref(),
            serial,
            bar,
            anchor,
            kind,
            panel_width(kind),
            (h / scale).ceil() as u32,
            max,
            &self.config,
        );
        if kind == PanelKind::Network {
            self.services.send(Command::Net(NetCommand::Scan));
        }
        if kind == PanelKind::Bluetooth && self.model.bluetooth.as_ref().is_some_and(|b| b.powered)
        {
            self.scanning = true;
            self.services.send(Command::Bt(BtCommand::Scan(true)));
        }
    }

    /// Opens tray item `key`'s menu under `anchor` on bar `i`.
    fn open_tray_menu(&mut self, key: String, i: usize, anchor: meowm_ui::Rect, serial: u32) {
        let Some((service, menu)) = self
            .model
            .tray
            .iter()
            .find(|t| t.key == key)
            .and_then(|t| Some((t.service.clone(), t.menu.clone()?)))
        else {
            return;
        };
        self.model.tray_menu = Some(model::TrayMenuState {
            key: key.clone(),
            menu: None,
            loaded: false,
            path: Vec::new(),
        });
        self.open_panel(PanelKind::Tray, i, anchor, serial);
        self.services
            .send(Command::Tray(TrayCommand::OpenMenu { key, service, menu }));
    }

    /// A click on a tray menu entry: a submenu opens in place, anything
    /// else runs and the menu closes.
    fn tray_menu_entry(&mut self, id: i32) {
        let Some(open) = &self.model.tray_menu else {
            return;
        };
        let Some((service, Some(menu))) = self
            .model
            .tray
            .iter()
            .find(|t| t.key == open.key)
            .map(|t| (t.service.clone(), t.menu.clone()))
        else {
            return;
        };
        let level = open.menu.as_ref().map(|root| {
            open.path.iter().fold(root, |level, step| {
                level
                    .children
                    .iter()
                    .find(|c| c.id == *step)
                    .unwrap_or(level)
            })
        });
        let Some(entry) = level.and_then(|l| l.children.iter().find(|c| c.id == id)) else {
            return;
        };
        if entry.children.is_empty() {
            self.services
                .send(Command::Tray(TrayCommand::Click { service, menu, id }));
            self.close_panel();
        } else {
            self.services.send(Command::Tray(TrayCommand::AboutToShow {
                service,
                menu,
                id,
            }));
            if let Some(open) = &mut self.model.tray_menu {
                open.path.push(id);
            }
        }
        self.mark_dirty();
    }

    /// Tells the services which icon theme and color to draw app icons
    /// with, when that changed.
    fn icon_settings(&mut self) {
        let shell = &self.config.shell;
        let settings = (shell.icon_theme.clone(), shell.theme.foreground);
        if self.icon_settings.as_ref() == Some(&settings) {
            return;
        }
        let (theme, fg) = settings.clone();
        self.icon_settings = Some(settings);
        self.services.send(Command::Tray(TrayCommand::Settings {
            theme: theme.clone(),
            fg,
        }));
        self.services.send(Command::Notif(NotifCommand::Settings {
            theme: theme.clone(),
            fg,
        }));
        self.services
            .send(Command::Apps(AppsRequest::Settings { theme, fg }));
    }

    /// For development: `MEOWM_SHELL_DEBUG_PANEL=` `battery`, `power`,
    /// `confirm`, `audio`, `network` or `join` (a password being typed)
    /// opens that panel on the first bar once it is drawn, without a click.
    fn debug_panel(&mut self) {
        if self.debug_panel_done {
            return;
        }
        // The bar settles first (modules appear as services answer).
        static FIRST: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        if FIRST.get_or_init(Instant::now).elapsed() < Duration::from_secs(2) {
            return;
        }
        let Some(name) = std::env::var("MEOWM_SHELL_DEBUG_PANEL").ok() else {
            self.debug_panel_done = true;
            return;
        };
        // settings:<page>: the settings window on that page.
        if let Some(page) = name.strip_prefix("settings:") {
            if self.bars.first().is_some_and(|b| b.size.is_some()) {
                self.debug_panel_done = true;
                use model::SettingsPage as P;
                self.model.settings_page = match page {
                    "power" => P::Power,
                    "network" => P::Network,
                    "wallpaper" => P::Wallpaper,
                    "apps" => P::Apps,
                    "bluetooth" => P::Bluetooth,
                    "input" => P::Input,
                    "workspaces" => P::Workspaces,
                    _ => P::Sound,
                };
                if self.model.settings_page == P::Apps {
                    self.model.default_apps = default_apps::read();
                }
                self.open_settings();
            }
            return;
        }
        if name == "launcher" {
            if self.bars.first().is_some_and(|b| b.size.is_some()) && !self.model.apps.is_empty() {
                self.debug_panel_done = true;
                self.toggle_launcher();
                if let Ok(q) = std::env::var("MEOWM_SHELL_DEBUG_QUERY") {
                    if let Some(l) = &mut self.model.launcher {
                        l.query = q;
                    }
                    self.update_results(false);
                }
            }
            return;
        }
        let kind = match name.as_str() {
            "notifications" => PanelKind::Notifications,
            "battery" => PanelKind::Battery,
            "audio" => PanelKind::Audio,
            "network" | "join" => PanelKind::Network,
            "bluetooth" | "pair" => PanelKind::Bluetooth,
            "power" | "confirm" => PanelKind::Power,
            "tray" => {
                let rect = self.bars.first().and_then(|b| {
                    b.scene
                        .regions
                        .iter()
                        .find(|r| matches!(r.on_secondary, Some(Msg::TrayMenu(_))))
                        .map(|r| (r.rect, r.on_secondary.clone()))
                });
                if let Some((rect, Some(Msg::TrayMenu(key)))) = rect {
                    self.debug_panel_done = true;
                    self.open_tray_menu(key, 0, rect, 0);
                }
                return;
            }
            _ => {
                self.debug_panel_done = true;
                return;
            }
        };
        let rect = self.bars.first().and_then(|b| {
            b.scene
                .regions
                .iter()
                .find(|r| r.on_click == Some(Msg::Panel(kind)))
                .map(|r| r.rect)
        });
        if let Some(rect) = rect {
            self.debug_panel_done = true;
            self.open_panel(kind, 0, rect, 0);
            if name == "confirm" {
                self.model.confirm = Some(PowerAction::Poweroff);
            }
            if name == "pair" {
                self.model.bt_prompt = Some(BtPrompt::Confirm {
                    id: 0,
                    device: "Headphones".into(),
                    passkey: Some(123456),
                });
            }
            if name == "join" {
                self.model.asking = self.model.network.as_ref().and_then(|n| {
                    n.networks
                        .iter()
                        .find(|w| w.known.is_none() && w.security == Security::Psk)
                        .map(|w| w.ssid.clone())
                });
                self.model.password = "hunter22".into();
            }
        }
    }

    fn close_panel(&mut self) {
        self.panel = None;
        self.model.bt_menu = None;
        if self.model.tray_menu.take().is_some() {
            self.services.send(Command::Tray(TrayCommand::CloseMenu));
        }
        self.model.confirm = None;
        self.model.asking = None;
        self.model.password.clear();
        // Closing the panel answers NetworkManager's question too.
        if let Some(p) = self.model.prompt.take() {
            self.services.send(Command::Net(NetCommand::Secret {
                id: p.id,
                password: None,
            }));
        }
        if let Some(id) = self.model.bt_prompt.take().and_then(|p| p.id()) {
            self.services
                .send(Command::Bt(BtCommand::Answer { id, answer: None }));
        }
        if self.scanning {
            self.scanning = false;
            self.services.send(Command::Bt(BtCommand::Scan(false)));
        }
        for bar in &mut self.bars {
            bar.set_keyboard(false);
        }
    }

    /// A service asks something: shows `kind`'s panel on the focused
    /// monitor's bar, taking the keyboard, unless it is open.
    fn show_prompt(&mut self, kind: PanelKind) {
        if self.panel.as_ref().is_some_and(|p| p.kind == kind) {
            return;
        }
        let i = self
            .bars
            .iter()
            .position(|b| self.model.monitor_focused(&b.name))
            .unwrap_or(0);
        let Some(bar) = self.bars.get(i) else {
            return;
        };
        let rect = bar
            .scene
            .regions
            .iter()
            .find(|r| r.on_click == Some(Msg::Panel(kind)))
            .map(|r| r.rect)
            .unwrap_or(meowm_ui::Rect {
                // Without its button: where those panels usually hang.
                x: match kind {
                    PanelKind::Notifications | PanelKind::Power => bar.scene.size.0 - 1.0,
                    _ => bar.scene.size.0 / 2.0,
                },
                ..Default::default()
            });
        // Opening closes what is open, which would answer the question.
        let prompt = self.model.prompt.take();
        let bt_prompt = self.model.bt_prompt.take();
        self.open_panel(kind, i, rect, 0);
        self.model.prompt = prompt;
        self.model.bt_prompt = bt_prompt;
        self.bars[i].set_keyboard(true);
    }

    /// A binding meowm passed on.
    fn shell_action(&mut self, action: ShellAction) {
        match action {
            ShellAction::Launcher => self.toggle_launcher(),
            ShellAction::Notifications => self.toggle_panel(PanelKind::Notifications),
            ShellAction::PowerMenu => self.toggle_panel(PanelKind::Power),
            ShellAction::DoNotDisturb => self.run(Msg::DoNotDisturb(!self.model.do_not_disturb)),
            ShellAction::DismissNotifications => self.dismiss_popups(),
            ShellAction::Settings => self.open_settings(),
        }
    }

    /// Opens the settings window (if it isn't open already).
    /// The wallpaper picker's folders, starting at the current wallpaper's.
    fn find_wallpapers(&mut self) {
        let folders = wallpapers::folders(&self.config);
        let picker = &mut self.model.wallpapers;
        let shown = picker.folders.get(picker.folder).cloned();
        picker.folder = shown
            .and_then(|f| folders.iter().position(|g| *g == f))
            .unwrap_or(0);
        picker.folders = folders;
        self.scan_wallpapers();
    }

    /// Lists the chosen folder's pictures and asks for the thumbnails not
    /// made yet (the current wallpaper's first).
    fn scan_wallpapers(&mut self) {
        let picker = &mut self.model.wallpapers;
        picker.files = picker
            .folders
            .get(picker.folder)
            .map(|f| wallpapers::scan(f))
            .unwrap_or_default();
        let current = self
            .config
            .wallpaper
            .path
            .as_deref()
            .map(wallpapers::expand);
        let wanted = current
            .into_iter()
            .chain(picker.files.iter().cloned())
            .filter(|p| !picker.thumbs.contains_key(p))
            .collect();
        self.services.thumbnails.request(wanted);
        self.mark_dirty();
    }

    /// Adds `folder` to `wallpaper.folders` (unless it's offered already)
    /// and shows its pictures.
    fn add_wallpaper_folder(&mut self, folder: &std::path::Path) {
        if !folder.is_dir() {
            self.model.wallpapers.note =
                Some(format!("{} isn't a folder", wallpapers::tilde(folder)));
            return;
        }
        let folder = folder
            .canonicalize()
            .unwrap_or_else(|_| folder.to_path_buf());
        if !self.model.wallpapers.folders.contains(&folder)
            && let Some(list) = wallpapers::with_folder(&self.config, &folder)
        {
            self.set_config(&["wallpaper", "folders"], &config_edit::Setting::List(list));
        }
        self.find_wallpapers();
        let picker = &mut self.model.wallpapers;
        if let Some(i) = picker.folders.iter().position(|f| *f == folder)
            && i != picker.folder
        {
            picker.folder = i;
            self.scan_wallpapers();
        }
    }

    fn open_settings(&mut self) {
        if self.settings.is_some() {
            return;
        }
        if self.model.settings_page == model::SettingsPage::Wallpaper {
            self.find_wallpapers();
        }
        let scale = self.focused_output().map_or(1, |(_, s, _)| s);
        self.settings = SettingsWindow::new(
            &self.qh,
            &self.compositor,
            &self.xdg,
            &self.shm,
            self.viewporter.as_ref(),
            self.fractional.as_ref(),
            scale,
        );
    }

    /// Writes a setting into the config, and reads it back at once (meowm
    /// reloads it too, when it notices).
    fn set_config(&mut self, keys: &[&str], setting: &config_edit::Setting) {
        // A slider's change goes first, or this would write over it.
        self.write_dragged_config();
        match config_edit::set(&self.config_path, keys, setting) {
            Ok(()) => {
                info!("{} set to {setting:?}", keys.join("."));
                self.reload_config();
            }
            Err(err) => warn!("cannot change {}: {err}", keys.join(".")),
        }
    }

    /// Opens `kind`'s panel on the focused monitor (or closes it).
    fn toggle_panel(&mut self, kind: PanelKind) {
        if self.panel.as_ref().is_some_and(|p| p.kind == kind) {
            return self.close_panel();
        }
        self.close_launcher();
        if self.bars.is_empty() {
            warn!("panels hang from the bar, and there is none");
            return;
        }
        self.show_prompt(kind);
    }

    /// The focused monitor: its output and logical size.
    fn focused_output(&self) -> Option<(wl_output::WlOutput, i32, (i32, i32))> {
        let name = self
            .model
            .workspaces
            .iter()
            .find(|w| w.focused)
            .map(|w| w.output.clone());
        self.output_named(name.as_deref().unwrap_or(""))
            .or_else(|| self.output_named(""))
    }

    /// The output with this connector or description (any, for "").
    fn output_named(&self, name: &str) -> Option<(wl_output::WlOutput, i32, (i32, i32))> {
        self.outputs.outputs().find_map(|o| {
            let info = self.outputs.info(&o)?;
            let connector = info.name.clone()?;
            let matches = name.is_empty()
                || connector.eq_ignore_ascii_case(name)
                || self
                    .model
                    .description(&connector)
                    .is_some_and(|d| d.eq_ignore_ascii_case(name));
            matches.then(|| {
                let size = info.logical_size.unwrap_or((1920, 1080));
                (o.clone(), info.scale_factor, size)
            })
        })
    }

    // ------------------------------------------------------- launcher --

    fn toggle_launcher(&mut self) {
        if self.launcher.is_some() {
            return self.close_launcher();
        }
        self.close_panel();
        let Some((output, scale, (_, h))) = self.focused_output() else {
            return;
        };
        let place = Placement {
            namespace: "meowm-launcher",
            layer: Layer::Overlay,
            anchor: Anchor::TOP,
            margin: (h / 6, 0, 0, 0),
            keyboard: KeyboardInteractivity::Exclusive,
            width: self.config.shell.launcher.width,
            blur_region: None,
        };
        self.launcher = Overlay::new(
            &self.qh,
            &self.compositor,
            &self.layer_shell,
            &self.shm,
            self.viewporter.as_ref(),
            self.fractional.as_ref(),
            self.effects.as_ref(),
            &output,
            scale,
            &place,
        );
        if self.launcher.is_none() {
            return;
        }
        self.model.launcher = Some(LauncherState::default());
        // New apps show up when it opens.
        self.services.send(Command::Apps(AppsRequest::Scan));
        self.update_results(false);
    }

    fn close_launcher(&mut self) {
        self.launcher = None;
        self.model.launcher = None;
    }

    /// Searches again; `keep`: the selection stays where it was.
    fn update_results(&mut self, keep: bool) {
        let rows = self.config.shell.launcher.rows;
        let history = self.config.shell.launcher.frecency.then_some(&self.history);
        let Some(l) = &mut self.model.launcher else {
            return;
        };
        l.results = self.search.run(&self.model.apps, &l.query, history);
        if keep {
            l.selected = l.selected.min(l.results.len().saturating_sub(1));
        } else {
            l.selected = 0;
            l.offset = 0;
        }
        l.show_selected(rows);
        if let Some(o) = &mut self.launcher {
            o.dirty = true;
        }
    }

    /// Starts `apps[i]` through meowm (which sets up its environment).
    fn launch(&mut self, i: usize) {
        let Some(app) = self.model.apps.get(i).cloned() else {
            return;
        };
        let mut argv = app.exec.clone();
        if app.terminal {
            let mut term = self.config.shell.launcher.terminal.clone();
            if term.is_empty() {
                term = meowm_ipc::split_command_line(&self.config.general.terminal_command())
                    .unwrap_or_default();
                term.push("-e".into());
            }
            term.extend(argv);
            argv = term;
        }
        if let Some(dir) = &app.path {
            let mut sh: Vec<String> = ["sh", "-c", "cd \"$1\" && shift && exec \"$@\"", "sh"]
                .map(String::from)
                .into();
            sh.push(dir.clone());
            sh.extend(argv);
            argv = sh;
        }
        info!("starting {} ({})", app.name, app.id);
        self.history.record(&app.id);
        self.close_launcher();
        self.send(vec![Action::Spawn(argv)]);
    }

    fn launcher_key(&mut self, event: KeyEvent) {
        let rows = self.config.shell.launcher.rows;
        let ctrl = self.ctrl;
        let Some(l) = &mut self.model.launcher else {
            return;
        };
        let mut searched = false;
        match event.keysym {
            Keysym::Escape => return self.close_launcher(),
            Keysym::Return | Keysym::KP_Enter => {
                if let Some(&i) = l.results.get(l.selected) {
                    self.launch(i);
                }
                return;
            }
            Keysym::Down | Keysym::KP_Down | Keysym::Tab => l.step(1, rows),
            Keysym::Up | Keysym::KP_Up | Keysym::ISO_Left_Tab => l.step(-1, rows),
            Keysym::n | Keysym::j if ctrl => l.step(1, rows),
            Keysym::p | Keysym::k if ctrl => l.step(-1, rows),
            Keysym::Page_Down | Keysym::KP_Page_Down => {
                l.selected = (l.selected + rows).min(l.results.len().saturating_sub(1));
                l.show_selected(rows);
            }
            Keysym::Page_Up | Keysym::KP_Page_Up => {
                l.selected = l.selected.saturating_sub(rows);
                l.show_selected(rows);
            }
            Keysym::BackSpace | Keysym::w if ctrl => {
                // The last word.
                let t = l.query.trim_end().len();
                l.query.truncate(t);
                let cut = l.query.rfind(char::is_whitespace).map_or(0, |i| i + 1);
                l.query.truncate(cut);
                searched = true;
            }
            Keysym::u if ctrl => {
                l.query.clear();
                searched = true;
            }
            Keysym::BackSpace => {
                l.query.pop();
                searched = true;
            }
            _ => {
                let text = event.utf8.unwrap_or_default();
                if ctrl || text.is_empty() || text.chars().any(char::is_control) {
                    return;
                }
                l.query.push_str(&text);
                searched = true;
            }
        }
        if searched {
            self.update_results(false);
        } else if let Some(o) = &mut self.launcher {
            o.dirty = true;
        }
    }

    // -------------------------------------------------- notifications --

    fn add_note(&mut self, n: Notification) {
        let cfg = &self.config.shell.notifications;
        let critical = n.urgency == Urgency::Critical;
        let ms: u64 = match n.urgency {
            // Critical ones stay as the config says, whatever the app asks.
            Urgency::Critical => u64::from(cfg.timeout_critical) * 1000,
            _ if n.expire_timeout > 0 => n.expire_timeout as u64,
            _ if n.expire_timeout == 0 => 0,
            Urgency::Low => u64::from(cfg.timeout_low) * 1000,
            Urgency::Normal => u64::from(cfg.timeout) * 1000,
        };
        let deadline = (ms > 0).then(|| Instant::now() + Duration::from_millis(ms));
        let center = self
            .panel
            .as_ref()
            .is_some_and(|p| p.kind == PanelKind::Notifications);
        // With the center open, it shows there instead.
        let popup = !center && (critical || !self.model.do_not_disturb);
        let replaced = self.model.notes.iter().position(|x| x.n.id == n.id);
        if let Some(i) = replaced {
            self.model.notes.remove(i);
        }
        self.model.notes.insert(
            0,
            Note {
                n,
                popup,
                deadline,
                seen: center,
            },
        );
        // Past the popups shown at once, older ones go to the center.
        let max = cfg.max_visible;
        for note in self.model.notes.iter_mut().filter(|n| n.popup).skip(max) {
            note.popup = false;
        }
        self.notes_changed();
    }

    /// Forgets notification `id`, telling its app why (`None`: the app
    /// closed it itself).
    fn remove_note(&mut self, id: u32, reason: Option<u32>) {
        let before = self.model.notes.len();
        self.model.notes.retain(|n| n.n.id != id);
        if let Some(reason) = reason
            && self.model.notes.len() != before
        {
            self.services
                .send(Command::Notif(NotifCommand::Closed { id, reason }));
        }
        self.notes_changed();
    }

    /// Drops what the center doesn't keep, then updates the popups.
    fn notes_changed(&mut self) {
        let cap = self.config.shell.notifications.history;
        let mut kept = 0;
        let mut gone = Vec::new();
        self.model.notes.retain(|n| {
            if n.popup {
                return true;
            }
            let keep = !n.n.transient && kept < cap;
            if keep {
                kept += 1;
            } else {
                gone.push(n.n.id);
            }
            keep
        });
        for id in gone {
            self.services
                .send(Command::Notif(NotifCommand::Closed { id, reason: 1 }));
        }
        let n = self.model.notes.len();
        self.model.center_offset = self.model.center_offset.min(n.saturating_sub(1));
        self.sync_popups();
        self.arm_popup_timer();
        self.mark_dirty();
    }

    /// Closes the popups; the notifications stay in the center.
    fn dismiss_popups(&mut self) {
        for n in &mut self.model.notes {
            n.popup = false;
        }
        self.notes_changed();
    }

    /// Creates the popups' surface when there are some, and drops it when
    /// there are none.
    fn sync_popups(&mut self) {
        if !self.model.notes.iter().any(|n| n.popup) {
            self.popups = None;
            self.popups_hovered = false;
            return;
        }
        if let Some(p) = &mut self.popups {
            p.dirty = true;
            return;
        }
        let cfg = &self.config.shell.notifications;
        let Some((output, scale, _)) = self
            .output_named(&cfg.output)
            .filter(|_| !cfg.output.is_empty())
            .or_else(|| self.focused_output())
        else {
            return;
        };
        let m = 10;
        let (anchor, margin) = match cfg.position {
            Corner::TopRight => (Anchor::TOP | Anchor::RIGHT, (m, m, 0, 0)),
            Corner::TopCenter => (Anchor::TOP, (m, 0, 0, 0)),
            Corner::TopLeft => (Anchor::TOP | Anchor::LEFT, (m, 0, 0, m)),
            Corner::BottomRight => (Anchor::BOTTOM | Anchor::RIGHT, (0, m, m, 0)),
            Corner::BottomCenter => (Anchor::BOTTOM, (0, 0, m, 0)),
            Corner::BottomLeft => (Anchor::BOTTOM | Anchor::LEFT, (0, 0, m, m)),
        };
        let place = Placement {
            namespace: "meowm-notifications",
            layer: Layer::Top,
            anchor,
            margin,
            keyboard: KeyboardInteractivity::None,
            width: cfg.width,
            blur_region: Some(card_rects),
        };
        self.popups = Overlay::new(
            &self.qh,
            &self.compositor,
            &self.layer_shell,
            &self.shm,
            self.viewporter.as_ref(),
            self.fractional.as_ref(),
            self.effects.as_ref(),
            &output,
            scale,
            &place,
        );
    }

    /// Wakes up when the next popup is due to go.
    fn arm_popup_timer(&mut self) {
        if let Some(t) = self.popup_timer.take() {
            self.handle.remove(t);
        }
        if self.popups_hovered {
            // They wait for the pointer to leave.
            return;
        }
        let Some(next) = self
            .model
            .notes
            .iter()
            .filter(|n| n.popup)
            .filter_map(|n| n.deadline)
            .min()
        else {
            return;
        };
        let delay = next.saturating_duration_since(Instant::now()) + Duration::from_millis(5);
        self.popup_timer = self
            .handle
            .insert_source(Timer::from_duration(delay), |_, _, app| {
                app.popup_timer = None;
                app.expire_popups();
                TimeoutAction::Drop
            })
            .ok();
    }

    fn expire_popups(&mut self) {
        if self.popups_hovered {
            return;
        }
        let now = Instant::now();
        for n in &mut self.model.notes {
            if n.popup && n.deadline.is_some_and(|d| d <= now) {
                n.popup = false;
            }
        }
        self.notes_changed();
    }

    /// The pointer left the popups: they go a bit after their time.
    fn popups_left(&mut self) {
        self.popups_hovered = false;
        let soon = Instant::now() + Duration::from_millis(1500);
        for n in &mut self.model.notes {
            if let Some(d) = &mut n.deadline {
                *d = (*d).max(soon);
            }
        }
        self.arm_popup_timer();
    }

    /// Runs a notification's action; it closes unless it is resident.
    fn invoke(&mut self, id: u32, action: String) {
        let resident = self
            .model
            .notes
            .iter()
            .find(|n| n.n.id == id)
            .is_some_and(|n| n.n.resident);
        self.services
            .send(Command::Notif(NotifCommand::Invoke { id, action }));
        if resident {
            if let Some(n) = self.model.notes.iter_mut().find(|n| n.n.id == id) {
                n.popup = false;
            }
            self.notes_changed();
        } else {
            self.remove_note(id, Some(2));
        }
        // Whatever it opens should be seen.
        if self
            .panel
            .as_ref()
            .is_some_and(|p| p.kind == PanelKind::Notifications)
        {
            self.close_panel();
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

    /// The popups or the launcher, by surface.
    fn overlay_for_surface(&mut self, surface: &wl_surface::WlSurface) -> Option<&mut Overlay> {
        [&mut self.popups, &mut self.launcher]
            .into_iter()
            .flatten()
            .find(|o| o.layer.wl_surface() == surface)
    }

    fn bar_for_surface(&mut self, surface: &wl_surface::WlSurface) -> Option<&mut Bar> {
        self.bars
            .iter_mut()
            .find(|b| b.layer.wl_surface() == surface)
    }

    fn send(&self, actions: Vec<Action>) {
        if self.actions.send(actions).is_err() {
            warn!("the IPC connection for actions is gone");
        }
    }

    fn power(&mut self, action: PowerAction) {
        self.close_panel();
        match action {
            PowerAction::Lock => self.send(vec![Action::Lock]),
            PowerAction::Logout => self.send(vec![Action::Quit]),
            PowerAction::Suspend => self
                .services
                .send(Command::Power(services::power::Action::Suspend)),
            PowerAction::Hibernate => self
                .services
                .send(Command::Power(services::power::Action::Hibernate)),
            PowerAction::Reboot => self
                .services
                .send(Command::Power(services::power::Action::Reboot)),
            PowerAction::Poweroff => self
                .services
                .send(Command::Power(services::power::Action::PowerOff)),
        }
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
            // Opened by the pointer handler, which knows where and the serial.
            Msg::Panel(_) | Msg::TrayMenu(_) => return,
            Msg::TrayClick(key) => {
                if let Some(item) = self.model.tray.iter().find(|i| i.key == key) {
                    self.services.send(Command::Tray(TrayCommand::Activate {
                        service: item.service.clone(),
                        path: item.path.clone(),
                    }));
                }
                return;
            }
            Msg::TrayScroll { key, up } => {
                if let Some(item) = self.model.tray.iter().find(|i| i.key == key) {
                    self.services.send(Command::Tray(TrayCommand::Scroll {
                        service: item.service.clone(),
                        path: item.path.clone(),
                        // One wheel notch, as Qt counts it; up is positive.
                        delta: if up { 120 } else { -120 },
                    }));
                }
                return;
            }
            Msg::TrayMenuEntry(id) => return self.tray_menu_entry(id),
            Msg::TrayMenuBack => {
                if let Some(m) = &mut self.model.tray_menu {
                    m.path.pop();
                }
                self.mark_dirty();
                return;
            }
            Msg::SetProfile(p) => {
                // Shown at once; the daemon's change confirms it.
                if let Some(profiles) = &mut self.model.profiles {
                    profiles.active = p.clone();
                }
                self.mark_dirty();
                return self.services.send(Command::SetProfile(p));
            }
            Msg::ChargeLimit(on) => {
                // Shown at once; UPower's change confirms it.
                if let Some(c) = &mut self.model.charge_limit {
                    c.on = on;
                }
                self.mark_dirty();
                return self.services.send(Command::ChargeLimit(on));
            }
            Msg::Power(a) => {
                if self.config.shell.power.confirm && views::needs_confirm(a) {
                    self.model.confirm = Some(a);
                    self.mark_dirty();
                    return;
                }
                return self.power(a);
            }
            Msg::Confirm => {
                if let Some(a) = self.model.confirm.take() {
                    self.power(a);
                }
                return;
            }
            Msg::Cancel => {
                self.model.confirm = None;
                self.mark_dirty();
                return;
            }
            Msg::Audio(c) => {
                // Shown at once, so sliders follow the pointer.
                if let Some(a) = &mut self.model.audio {
                    a.apply(&c);
                }
                self.mark_dirty();
                return self.services.send(Command::Audio(c));
            }
            Msg::VolumeStep { up } => {
                let Some(sink) = self.model.audio.as_ref().and_then(|a| a.sink()) else {
                    return;
                };
                let step = self.config.shell.audio.step as f32 / 100.0;
                // Steps stop at 100%, and land on multiples of the step.
                let now = (sink.volume / step).round() * step;
                let v = if up {
                    (now + step).min(sink.volume.max(1.0))
                } else {
                    (now - step).max(0.0)
                };
                let c = AudioCommand::SinkVolume(sink.name.clone(), v);
                return self.run(Msg::Audio(c));
            }
            Msg::Wifi(on) => {
                if let Some(n) = &mut self.model.network {
                    n.wifi_enabled = on;
                }
                self.mark_dirty();
                return self.services.send(Command::Net(NetCommand::SetWifi(on)));
            }
            Msg::Join(ssid) => {
                let Some(net) = &self.model.network else {
                    return;
                };
                let (Some(device), Some(w)) = (
                    net.wifi_device.clone(),
                    net.networks.iter().find(|w| w.ssid == ssid).cloned(),
                ) else {
                    return;
                };
                if w.known.is_some() || w.security == Security::Open {
                    self.model.asking = None;
                    self.services.send(Command::Net(NetCommand::Connect {
                        device,
                        network: w,
                        password: None,
                    }));
                } else {
                    self.model.asking = Some(ssid);
                    self.model.password.clear();
                }
                self.mark_dirty();
                return;
            }
            Msg::Disconnect => {
                if let Some(device) = self
                    .model
                    .network
                    .as_ref()
                    .and_then(|n| n.wifi_device.clone())
                {
                    self.services
                        .send(Command::Net(NetCommand::Disconnect { device }));
                }
                return;
            }
            Msg::Submit if matches!(self.model.bt_prompt, Some(BtPrompt::Enter { .. })) => {
                if let Some(id) = self.model.bt_prompt.take().and_then(|p| p.id()) {
                    let answer = Some(std::mem::take(&mut self.model.password));
                    self.services
                        .send(Command::Bt(BtCommand::Answer { id, answer }));
                }
                self.mark_dirty();
                return;
            }
            Msg::Submit => {
                if !views::password_ok(&self.model.password) {
                    return;
                }
                let password = std::mem::take(&mut self.model.password);
                if let Some(p) = self.model.prompt.take() {
                    self.services.send(Command::Net(NetCommand::Secret {
                        id: p.id,
                        password: Some(password),
                    }));
                } else if let Some(ssid) = self.model.asking.take()
                    && let Some(net) = &self.model.network
                    && let Some(device) = net.wifi_device.clone()
                    && let Some(w) = net.networks.iter().find(|w| w.ssid == ssid)
                {
                    self.services.send(Command::Net(NetCommand::Connect {
                        device,
                        network: w.clone(),
                        password: Some(password),
                    }));
                }
                self.mark_dirty();
                return;
            }
            Msg::CancelPrompt if self.model.bt_prompt.is_some() => {
                if let Some(id) = self.model.bt_prompt.take().and_then(|p| p.id()) {
                    self.services
                        .send(Command::Bt(BtCommand::Answer { id, answer: None }));
                }
                self.model.password.clear();
                self.mark_dirty();
                return;
            }
            Msg::CancelPrompt => {
                if let Some(p) = self.model.prompt.take() {
                    self.services.send(Command::Net(NetCommand::Secret {
                        id: p.id,
                        password: None,
                    }));
                }
                self.model.asking = None;
                self.model.password.clear();
                self.mark_dirty();
                return;
            }
            Msg::FocusField => return,
            Msg::BtAnswer(yes) => {
                if let Some(id) = self.model.bt_prompt.take().and_then(|p| p.id()) {
                    let answer = yes.then(String::new);
                    self.services
                        .send(Command::Bt(BtCommand::Answer { id, answer }));
                }
                self.mark_dirty();
                return;
            }
            Msg::BtPower(on) => {
                if let Some(b) = &mut self.model.bluetooth {
                    b.powered = on;
                }
                self.mark_dirty();
                self.services.send(Command::Bt(BtCommand::Power(on)));
                if on
                    && self
                        .panel
                        .as_ref()
                        .is_some_and(|p| p.kind == PanelKind::Bluetooth)
                {
                    self.scanning = true;
                    self.services.send(Command::Bt(BtCommand::Scan(true)));
                }
                return;
            }
            Msg::NoteClick(id) => {
                let Some(note) = self.model.notes.iter_mut().find(|n| n.n.id == id) else {
                    return;
                };
                if note.n.default_action {
                    return self.invoke(id, "default".into());
                }
                note.popup = false;
                return self.notes_changed();
            }
            Msg::NoteAction { id, action } => return self.invoke(id, action),
            Msg::NoteDismiss(id) => return self.remove_note(id, Some(2)),
            Msg::ClearNotes => {
                let ids: Vec<u32> = self.model.notes.iter().map(|n| n.n.id).collect();
                for id in ids {
                    self.remove_note(id, Some(2));
                }
                return;
            }
            Msg::DoNotDisturb(on) => {
                self.model.do_not_disturb = on;
                if on {
                    for n in &mut self.model.notes {
                        if n.n.urgency != Urgency::Critical {
                            n.popup = false;
                        }
                    }
                }
                return self.notes_changed();
            }
            Msg::CenterScroll { down } => {
                let max = self.model.notes.len().saturating_sub(1);
                let o = &mut self.model.center_offset;
                *o = if down {
                    (*o + 1).min(max)
                } else {
                    o.saturating_sub(1)
                };
                self.mark_dirty();
                return;
            }
            Msg::Launch(i) => return self.launch(i),
            Msg::LauncherScroll { down } => {
                let rows = self.config.shell.launcher.rows;
                if let Some(l) = &mut self.model.launcher {
                    l.scroll(if down { 1 } else { -1 }, rows);
                }
                if let Some(o) = &mut self.launcher {
                    o.dirty = true;
                }
                return;
            }
            Msg::BtConnect(p) => return self.services.send(Command::Bt(BtCommand::Connect(p))),
            Msg::BtDisconnect(p) => {
                return self.services.send(Command::Bt(BtCommand::Disconnect(p)));
            }
            Msg::WallpaperFolder(i) => {
                self.model.wallpapers.folder = i;
                self.scan_wallpapers();
                return;
            }
            Msg::AddWallpaperFolder => {
                self.model.wallpapers.note = None;
                self.mark_dirty();
                return self.services.send(Command::PickWallpaperFolder);
            }
            Msg::RemoveWallpaperFolder(folder) => {
                if let Some(list) = wallpapers::without_folder(&self.config, &folder) {
                    let setting = if list.is_empty() {
                        config_edit::Setting::Unset
                    } else {
                        config_edit::Setting::List(list)
                    };
                    self.set_config(&["wallpaper", "folders"], &setting);
                    self.find_wallpapers();
                }
                return;
            }
            Msg::SettingsPage(page) => {
                self.model.settings_page = page;
                if page == model::SettingsPage::Wallpaper {
                    self.find_wallpapers();
                }
                if page == model::SettingsPage::Apps {
                    self.model.default_apps = default_apps::read();
                    // Apps installed since the launcher last looked.
                    self.services.send(Command::Apps(AppsRequest::Scan));
                }
                if let Some(s) = &mut self.settings {
                    s.reset_scroll();
                }
                // Looking for devices while the page shows them.
                if page == model::SettingsPage::Bluetooth
                    && self.model.bluetooth.as_ref().is_some_and(|b| b.powered)
                {
                    self.services.send(Command::Bt(BtCommand::Scan(true)));
                }
                self.mark_dirty();
                return;
            }
            Msg::DragConfig(keys, setting) => {
                self.drag_config(keys, setting);
                return;
            }
            Msg::SetConfig(keys, setting) => {
                self.set_config(keys, &setting);
                return;
            }
            Msg::SetDefaultApp(kind, id) => {
                self.model.default_apps = default_apps::set(kind, &id);
                self.mark_dirty();
                return;
            }
            Msg::BtMenu(path) => {
                self.model.bt_menu = path.map(|p| (p, false));
                self.mark_dirty();
                return;
            }
            Msg::BtForgetAsk(ask) => {
                if let Some((_, asking)) = &mut self.model.bt_menu {
                    *asking = ask;
                }
                self.mark_dirty();
                return;
            }
            Msg::BtTrust(p, on) => {
                // Shown at once; BlueZ's change confirms it.
                if let Some(d) = self
                    .model
                    .bluetooth
                    .as_mut()
                    .and_then(|b| b.devices.iter_mut().find(|d| d.path == p))
                {
                    d.trusted = on;
                }
                self.mark_dirty();
                return self.services.send(Command::Bt(BtCommand::Trust(p, on)));
            }
            Msg::BtForget(p) => {
                self.model.bt_menu = None;
                self.mark_dirty();
                return self.services.send(Command::Bt(BtCommand::Forget(p)));
            }
        };
        self.send(actions);
    }

    /// Wheel notches, or touchpad distance in steps of 30 px.
    fn scroll_steps(&mut self, vertical: &AxisScroll) -> i32 {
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
        steps
    }

    fn is_panel(&self, surface: &wl_surface::WlSurface) -> bool {
        self.panel
            .as_ref()
            .is_some_and(|p| p.popup.wl_surface() == surface)
    }

    fn key(&mut self, event: KeyEvent) {
        if self.model.launcher.is_some() {
            return self.launcher_key(event);
        }
        if self.panel.is_none() && self.settings.is_none() {
            return;
        }
        if self.model.prompt.is_some()
            || self.model.asking.is_some()
            || matches!(self.model.bt_prompt, Some(BtPrompt::Enter { .. }))
        {
            return self.type_password(event);
        }
        if self.model.bt_prompt.is_some() {
            match event.keysym {
                Keysym::Escape => self.run(Msg::CancelPrompt),
                Keysym::Return | Keysym::KP_Enter => self.run(Msg::BtAnswer(true)),
                _ => {}
            }
            return;
        }
        let confirming = self.model.confirm.is_some();
        match event.keysym {
            Keysym::Escape if confirming => self.run(Msg::Cancel),
            Keysym::Escape => self.close_panel(),
            Keysym::Return | Keysym::KP_Enter if confirming => self.run(Msg::Confirm),
            _ => {}
        }
    }

    fn type_password(&mut self, event: KeyEvent) {
        let p = &mut self.model.password;
        match event.keysym {
            Keysym::Escape => return self.run(Msg::CancelPrompt),
            Keysym::Return | Keysym::KP_Enter => return self.run(Msg::Submit),
            Keysym::BackSpace if self.ctrl => p.clear(),
            Keysym::BackSpace => {
                p.pop();
            }
            Keysym::u if self.ctrl => p.clear(),
            _ => {
                let text = event.utf8.unwrap_or_default();
                if text.chars().any(char::is_control) || p.chars().count() >= 63 {
                    return;
                }
                // Passkeys are numbers.
                if matches!(
                    self.model.bt_prompt,
                    Some(BtPrompt::Enter { numeric: true, .. })
                ) && !text.chars().all(|c| c.is_ascii_digit())
                {
                    return;
                }
                p.push_str(&text);
            }
        }
        self.mark_dirty();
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
        if let Some(o) = self.overlay_for_surface(surface)
            && !fractional
        {
            o.scale120 = factor.max(1) as u32 * 120;
            o.dirty = true;
        }
        if let Some(s) = &mut self.settings
            && s.window.wl_surface() == surface
            && !fractional
        {
            s.scale120 = factor.max(1) as u32 * 120;
            s.dirty = true;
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
        if let Some(o) = self.overlay_for_surface(surface) {
            o.frame_pending = false;
        }
        if let Some(p) = &mut self.panel
            && p.popup.wl_surface() == surface
        {
            p.frame_pending = false;
        }
        if let Some(s) = &mut self.settings
            && s.window.wl_surface() == surface
        {
            s.frame_pending = false;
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
        if self.launcher.as_ref().is_some_and(|l| l.output == output) {
            self.close_launcher();
        }
        if self.popups.as_ref().is_some_and(|p| p.output == output) {
            self.popups = None;
            self.popups_hovered = false;
            self.sync_popups();
        }
    }
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        // The monitor went away; a new bar comes with the next output event.
        self.bars.retain(|b| &b.layer != layer);
        if self.launcher.as_ref().is_some_and(|l| &l.layer == layer) {
            self.close_launcher();
        }
        if self.popups.as_ref().is_some_and(|p| &p.layer == layer) {
            self.popups = None;
            self.popups_hovered = false;
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        if let Some(o) = [&mut self.popups, &mut self.launcher]
            .into_iter()
            .flatten()
            .find(|o| &o.layer == layer)
        {
            o.configured = true;
            o.dirty = true;
            o.frame_pending = false;
            return;
        }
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
        self.wl_seat = Some(seat.clone());
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            let repeat = Box::new(|app: &mut App, _: &wl_keyboard::WlKeyboard, e: KeyEvent| {
                app.key(e);
            });
            match self
                .seat
                .get_keyboard_with_repeat(qh, &seat, None, self.handle.clone(), repeat)
            {
                Ok(k) => self.keyboard = Some(k),
                Err(err) => warn!("no keyboard: {err}"),
            }
        }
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
        if capability == Capability::Keyboard
            && let Some(k) = self.keyboard.take()
        {
            k.release();
        }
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
            if let PointerEventKind::Enter { serial } = event.kind
                && let Some((_, Some(d))) = &self.pointer
            {
                d.set_shape(serial, Shape::Default);
            }
            let on_panel = self.is_panel(&event.surface);
            // A click on another of the shell's surfaces (the settings
            // window, notifications) closes the open panel, as a click on
            // another program does (the compositor sees to that). Bars
            // decide for themselves: their buttons toggle panels.
            if !on_panel
                && matches!(event.kind, PointerEventKind::Press { .. })
                && self.panel.is_some()
                && !self
                    .bars
                    .iter()
                    .any(|b| b.layer.wl_surface() == &event.surface)
            {
                self.close_panel();
            }
            if on_panel {
                self.panel_pointer(event);
            } else if self
                .settings
                .as_ref()
                .is_some_and(|s| s.window.wl_surface() == &event.surface)
            {
                self.settings_pointer(event);
            } else if self
                .popups
                .as_ref()
                .is_some_and(|p| p.layer.wl_surface() == &event.surface)
            {
                self.overlay_pointer(true, event);
            } else if self
                .launcher
                .as_ref()
                .is_some_and(|l| l.layer.wl_surface() == &event.surface)
            {
                self.overlay_pointer(false, event);
            } else {
                self.bar_pointer(event);
            }
        }
    }
}

impl App {
    /// Bar `i`'s button at `rect` was pressed, meaning `msg`. `serial`: the
    /// click's, for the panel to take the pointer; 0 when not clicked.
    fn bar_press(&mut self, i: usize, rect: meowm_ui::Rect, msg: Option<Msg>, serial: u32) {
        let output = self.bars[i].name.clone();
        // A click on a bar closes the open panel; its own button
        // toggles it.
        let open = self.panel.as_ref().map(|p| (p.kind, p.output.clone()));
        let open_menu = self.model.tray_menu.as_ref().map(|m| m.key.clone());
        self.close_panel();
        match msg {
            Some(Msg::Panel(kind)) => {
                if open != Some((kind, output)) {
                    self.open_panel(kind, i, rect, serial);
                }
            }
            Some(Msg::TrayMenu(key)) => {
                if open != Some((PanelKind::Tray, output)) || open_menu.as_ref() != Some(&key) {
                    self.open_tray_menu(key, i, rect, serial);
                }
            }
            Some(msg) => self.run(msg),
            None => {}
        }
    }

    fn bar_pointer(&mut self, event: &PointerEvent) {
        let Some(i) = self
            .bars
            .iter()
            .position(|b| b.layer.wl_surface() == &event.surface)
        else {
            return;
        };
        let bar = &mut self.bars[i];
        let scale = f64::from(bar.scale());
        let (x, y) = (
            (event.position.0 * scale) as f32,
            (event.position.1 * scale) as f32,
        );
        match event.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                let h = bar.scene.region_at(x, y).map(|r| r.key);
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
            PointerEventKind::Press { button, serial, .. } => {
                let region = bar.scene.region_at(x, y);
                let rect = region.map(|r| r.rect).unwrap_or_default();
                let msg = region.and_then(|r| match button {
                    BTN_LEFT => r.on_click.clone(),
                    BTN_RIGHT => r
                        .on_secondary
                        .clone()
                        // Right click: backwards, where that means something.
                        .or_else(|| r.on_scroll.as_ref().map(|s| s.0.clone())),
                    _ => None,
                });
                self.bar_press(i, rect, msg, serial);
            }
            PointerEventKind::Release { .. } => {}
            PointerEventKind::Axis { ref vertical, .. } => {
                let Some((up, down)) = bar.scene.region_at(x, y).and_then(|r| r.on_scroll.clone())
                else {
                    return;
                };
                let steps = self.scroll_steps(vertical);
                for _ in 0..steps.unsigned_abs().min(5) {
                    self.run(if steps < 0 { up.clone() } else { down.clone() });
                }
            }
        }
    }

    /// The popups (`popups`) or the launcher.
    fn overlay_pointer(&mut self, popups: bool, event: &PointerEvent) {
        let overlay = if popups {
            &mut self.popups
        } else {
            &mut self.launcher
        };
        let Some(o) = overlay else {
            return;
        };
        let scale = f64::from(o.scale());
        let (x, y) = (
            (event.position.0 * scale) as f32,
            (event.position.1 * scale) as f32,
        );
        let mut msgs = Vec::new();
        match event.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                let h = o.scene.region_at(x, y).map(|r| r.key);
                if h != o.hovered {
                    o.hovered = h;
                    o.dirty = true;
                }
                if popups && !self.popups_hovered {
                    self.popups_hovered = true;
                    if let Some(t) = self.popup_timer.take() {
                        self.handle.remove(t);
                    }
                }
            }
            PointerEventKind::Leave { .. } => {
                if o.hovered.take().is_some() {
                    o.dirty = true;
                }
                if popups {
                    self.popups_left();
                }
            }
            PointerEventKind::Press { button, .. } => {
                if let Some(r) = o.scene.region_at(x, y) {
                    match button {
                        BTN_LEFT => msgs.extend(r.on_click.clone()),
                        BTN_RIGHT => msgs.extend(r.on_secondary.clone()),
                        _ => {}
                    }
                }
            }
            PointerEventKind::Release { .. } => {}
            PointerEventKind::Axis { ref vertical, .. } => {
                let scroll = o.scene.region_at(x, y).and_then(|r| r.on_scroll.clone());
                if let Some((up, down)) = scroll {
                    let steps = self.scroll_steps(vertical);
                    for _ in 0..steps.unsigned_abs().min(5) {
                        msgs.push(if steps < 0 { up.clone() } else { down.clone() });
                    }
                }
            }
        }
        for msg in msgs {
            self.run(msg);
        }
    }

    fn settings_pointer(&mut self, event: &PointerEvent) {
        let Some(win) = &mut self.settings else {
            return;
        };
        let scale = f64::from(win.scale());
        let (x, y) = (
            (event.position.0 * scale) as f32,
            (event.position.1 * scale) as f32,
        );
        let mut msgs = Vec::new();
        match event.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                if let Some(key) = win.dragging {
                    msgs.extend(win.scene.region(key).and_then(|r| r.drag(x)));
                }
                let h = win.scene.region_at(x, y).map(|r| r.key);
                if h != win.hovered {
                    win.hovered = h;
                    win.dirty = true;
                }
            }
            PointerEventKind::Leave { .. } => {
                if win.hovered.take().is_some() {
                    win.dirty = true;
                }
            }
            PointerEventKind::Press { button, .. } => {
                if let Some(r) = win.scene.region_at(x, y) {
                    match button {
                        BTN_LEFT if r.on_drag.is_some() => {
                            win.dragging = Some(r.key);
                            msgs.extend(r.drag(x));
                        }
                        BTN_LEFT => msgs.extend(r.on_click.clone()),
                        BTN_RIGHT => msgs.extend(r.on_secondary.clone()),
                        _ => {}
                    }
                }
            }
            PointerEventKind::Release { .. } => win.dragging = None,
            PointerEventKind::Axis { ref vertical, .. } => {
                // Over the page: it scrolls (the page list doesn't).
                if event.position.0 as f32 >= settings::SIDEBAR {
                    let dy = if vertical.absolute != 0.0 {
                        vertical.absolute
                    } else {
                        f64::from(vertical.discrete) * 48.0
                    };
                    win.scroll_by(dy as f32);
                }
            }
        }
        for msg in msgs {
            self.run(msg);
        }
    }

    fn panel_pointer(&mut self, event: &PointerEvent) {
        let Some(panel) = &mut self.panel else {
            return;
        };
        let scale = f64::from(panel.scale());
        let (x, y) = (
            (event.position.0 * scale) as f32,
            (event.position.1 * scale) as f32,
        );
        let mut msgs = Vec::new();
        match event.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                if let Some(key) = panel.dragging {
                    msgs.extend(panel.scene.region(key).and_then(|r| r.drag(x)));
                }
                let h = panel.scene.region_at(x, y).map(|r| r.key);
                if h != panel.hovered {
                    panel.hovered = h;
                    panel.dirty = true;
                }
            }
            PointerEventKind::Leave { .. } => {
                if panel.hovered.take().is_some() {
                    panel.dirty = true;
                }
            }
            PointerEventKind::Press { button, .. } => {
                if let Some(r) = panel.scene.region_at(x, y) {
                    match button {
                        BTN_LEFT if r.on_drag.is_some() => {
                            panel.dragging = Some(r.key);
                            msgs.extend(r.drag(x));
                        }
                        BTN_LEFT => msgs.extend(r.on_click.clone()),
                        BTN_RIGHT => msgs.extend(r.on_secondary.clone()),
                        _ => {}
                    }
                }
            }
            PointerEventKind::Release { .. } => panel.dragging = None,
            PointerEventKind::Axis { ref vertical, .. } => {
                let scroll = panel
                    .scene
                    .region_at(x, y)
                    .and_then(|r| r.on_scroll.clone());
                if let Some((up, down)) = scroll {
                    let steps = self.scroll_steps(vertical);
                    for _ in 0..steps.unsigned_abs().min(5) {
                        msgs.push(if steps < 0 { up.clone() } else { down.clone() });
                    }
                }
            }
        }
        for msg in msgs {
            self.run(msg);
        }
    }
}

impl KeyboardHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
    }

    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
    }

    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        self.key(event);
    }

    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        self.key(event);
    }

    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
    }

    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        modifiers: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        self.ctrl = modifiers.ctrl;
    }
}

/// The shell has no windows; xdg-shell's dispatch wants this anyway.
impl WindowHandler for App {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, window: &Window) {
        if self.settings.as_ref().is_some_and(|s| &s.window == window) {
            self.settings = None;
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        window: &Window,
        configure: WindowConfigure,
        _: u32,
    ) {
        if let Some(s) = &mut self.settings
            && &s.window == window
        {
            s.configure(&configure);
            self.draw();
        }
    }
}

impl PopupHandler for App {
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        popup: &Popup,
        _: PopupConfigure,
    ) {
        if let Some(p) = &mut self.panel
            && p.popup.wl_surface() == popup.wl_surface()
        {
            p.configured = true;
            p.dirty = true;
            // A configure isn't a frame: drawing must not wait for one.
            p.frame_pending = false;
        }
    }

    fn done(&mut self, _: &Connection, _: &QueueHandle<Self>, popup: &Popup) {
        // Dismissed: a click on another client, or the bar went away.
        if self.is_panel(popup.wl_surface()) {
            self.close_panel();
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
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            if let Some(bar) = app.bar_for_surface(surface)
                && bar.scale120 != scale
            {
                bar.scale120 = scale;
                bar.dirty = true;
            }
            if let Some(o) = app.overlay_for_surface(surface)
                && o.scale120 != scale
            {
                o.scale120 = scale;
                o.dirty = true;
            }
            if let Some(s) = &mut app.settings
                && s.window.wl_surface() == surface
                && s.scale120 != scale
            {
                s.scale120 = scale;
                s.dirty = true;
            }
        }
    }
}

delegate_compositor!(App);
delegate_output!(App);
delegate_shm!(App);
delegate_seat!(App);
delegate_pointer!(App);
delegate_keyboard!(App);
delegate_xdg_shell!(App);
delegate_xdg_window!(App);
delegate_xdg_popup!(App);
delegate_layer!(App);
delegate_registry!(App);

impl Dispatch<ExtBackgroundEffectManagerV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &ExtBackgroundEffectManagerV1,
        _: <ExtBackgroundEffectManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtBackgroundEffectSurfaceV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &ExtBackgroundEffectSurfaceV1,
        _: <ExtBackgroundEffectSurfaceV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
