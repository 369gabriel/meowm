//! The IPC server: `meowm msg`, meowm-shell and scripts talk to the
//! compositor over a Unix socket, one JSON message per line (see
//! `meowm_ipc`).
//!
//! Everything runs on the main loop without blocking it: sockets are
//! non-blocking, replies that don't fit in the socket wait in a buffer, and
//! a client that stops reading is dropped before its buffer grows large.

use std::{
    collections::HashMap,
    fs,
    io::{self, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use meowm_config::{ModeSpec, Transform as ConfigTransform, Vrr};
use meowm_ipc::{
    Event, EventKind, ModeInfo, OutputChange, OutputInfo, OutputState, Reply, Request, Response,
    ShellAction, WindowInfo, WorkspaceInfo,
};
use serde::{Deserialize, de::IntoDeserializer};
use smithay::{
    desktop::Window,
    reexports::calloop::{
        Interest, Mode, PostAction, RegistrationToken,
        generic::{Generic, NoIoDrop},
    },
    utils::{Physical, Size, Transform},
};
use tracing::{debug, info, warn};

use crate::{
    output_management::Head,
    state::{Meow, State, window_ids},
};

/// Output waiting for a client that doesn't read; past this it's dropped.
const MAX_PENDING: usize = 8 << 20;
/// Longest request line.
const MAX_LINE: usize = 1 << 20;

pub struct IpcServer {
    path: PathBuf,
    clients: Vec<IpcClient>,
    next_id: u64,
    /// The last state sent to subscribers, per kind.
    last: HashMap<EventKind, Event>,
}

struct IpcClient {
    id: u64,
    stream: UnixStream,
    input: Vec<u8>,
    output: Vec<u8>,
    /// Waits for the socket to take more output.
    writable: Option<RegistrationToken>,
    subscriptions: Vec<EventKind>,
}

impl IpcServer {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Opens the socket, `$XDG_RUNTIME_DIR/meowm.<wayland display>.sock`.
pub fn start(meow: &mut Meow) -> io::Result<()> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "XDG_RUNTIME_DIR isn't set"))?;
    let name = meowm_ipc::client::socket_name(&meow.socket_name.to_string_lossy());
    let path = PathBuf::from(runtime).join(name);
    if path.exists() {
        if UnixStream::connect(&path).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                format!("{} is in use", path.display()),
            ));
        }
        // Left behind by a meowm that crashed.
        fs::remove_file(&path)?;
    }
    let listener = UnixListener::bind(&path)?;
    listener.set_nonblocking(true)?;
    meow.loop_handle
        .insert_source(
            Generic::new(listener, Interest::READ, Mode::Level),
            |_, listener, state| {
                loop {
                    match listener.accept() {
                        Ok((stream, _)) => state.meow.ipc_accept(stream),
                        Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                        Err(err) => {
                            warn!("IPC: cannot accept a connection: {err}");
                            break;
                        }
                    }
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|err| io::Error::other(err.to_string()))?;
    info!("IPC socket: {}", path.display());
    meow.ipc = Some(IpcServer {
        path,
        clients: Vec::new(),
        next_id: 1,
        last: HashMap::new(),
    });
    Ok(())
}

impl Meow {
    fn ipc_accept(&mut self, stream: UnixStream) {
        let Some(ipc) = &mut self.ipc else {
            return;
        };
        let reader = match stream
            .set_nonblocking(true)
            .and_then(|()| stream.try_clone())
        {
            Ok(reader) => reader,
            Err(err) => {
                warn!("IPC: {err}");
                return;
            }
        };
        let id = ipc.next_id;
        ipc.next_id += 1;
        ipc.clients.push(IpcClient {
            id,
            stream,
            input: Vec::new(),
            output: Vec::new(),
            writable: None,
            subscriptions: Vec::new(),
        });
        let source = Generic::new(reader, Interest::READ, Mode::Level);
        if let Err(err) = self
            .loop_handle
            .insert_source(source, move |_, stream, state| {
                Ok(state.ipc_readable(id, stream))
            })
        {
            warn!("IPC: {err}");
            self.ipc_drop(id);
        }
    }

    fn ipc_client(&mut self, id: u64) -> Option<&mut IpcClient> {
        self.ipc.as_mut()?.clients.iter_mut().find(|c| c.id == id)
    }

    fn ipc_drop(&mut self, id: u64) {
        let Some(ipc) = &mut self.ipc else {
            return;
        };
        if let Some(i) = ipc.clients.iter().position(|c| c.id == id) {
            let client = ipc.clients.swap_remove(i);
            if let Some(token) = client.writable {
                self.loop_handle.remove(token);
            }
            debug!("IPC client {id} left");
        }
    }

    /// Sends a client the response to its request.
    pub fn ipc_reply(&mut self, id: u64, response: Response) {
        let json = serde_json::to_string(&response)
            .unwrap_or_else(|err| format!("{{\"Err\":\"cannot encode the reply: {err}\"}}"));
        self.ipc_send(id, &json);
    }

    /// Queues a line for a client and writes what the socket takes.
    fn ipc_send(&mut self, id: u64, line: &str) {
        let Some(client) = self.ipc_client(id) else {
            return;
        };
        client.output.extend_from_slice(line.as_bytes());
        client.output.push(b'\n');
        if client.output.len() > MAX_PENDING {
            warn!("IPC client {id} isn't reading; dropping it");
            self.ipc_drop(id);
            return;
        }
        self.ipc_flush(id);
    }

    fn ipc_flush(&mut self, id: u64) {
        let Some(client) = self.ipc_client(id) else {
            return;
        };
        let mut written = 0;
        let mut failed = false;
        while written < client.output.len() {
            match (&client.stream).write(&client.output[written..]) {
                Ok(0) => {
                    failed = true;
                    break;
                }
                Ok(n) => written += n,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    failed = true;
                    break;
                }
            }
        }
        client.output.drain(..written);
        if failed {
            self.ipc_drop(id);
            return;
        }
        let pending = !client.output.is_empty();
        match (pending, client.writable.is_some()) {
            // Wait for room in the socket.
            (true, false) => {
                let Ok(fd) = client.stream.try_clone() else {
                    return;
                };
                let source = Generic::new(fd, Interest::WRITE, Mode::Level);
                if let Ok(token) = self.loop_handle.insert_source(source, move |_, _, state| {
                    state.meow.ipc_flush(id);
                    Ok(PostAction::Continue)
                }) && let Some(client) = self.ipc_client(id)
                {
                    client.writable = Some(token);
                }
            }
            (false, true) => {
                if let Some(token) = client.writable.take() {
                    self.loop_handle.remove(token);
                }
            }
            _ => {}
        }
    }
}

impl State {
    fn ipc_readable(&mut self, id: u64, stream: &mut NoIoDrop<UnixStream>) -> PostAction {
        let mut buf = [0u8; 4096];
        let mut eof = false;
        let mut lines = Vec::new();
        {
            let Some(client) = self.meow.ipc_client(id) else {
                return PostAction::Remove;
            };
            loop {
                match (&**stream).read(&mut buf) {
                    Ok(0) => {
                        eof = true;
                        break;
                    }
                    Ok(n) => client.input.extend_from_slice(&buf[..n]),
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        eof = true;
                        break;
                    }
                }
            }
            while let Some(end) = client.input.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = client.input.drain(..=end).collect();
                lines.push(String::from_utf8_lossy(&line).trim().to_owned());
            }
            if client.input.len() > MAX_LINE {
                eof = true;
            }
        }

        for line in lines.into_iter().filter(|l| !l.is_empty()) {
            let (response, subscribed) = self.ipc_request(id, &line);
            if let Some(response) = response {
                self.meow.ipc_reply(id, response);
            }
            // The current state follows the subscription's reply at once.
            for kind in subscribed {
                let Some(event) = self.ipc_event(kind) else {
                    continue;
                };
                if let Ok(json) = serde_json::to_string(&event) {
                    self.meow.ipc_send(id, &json);
                }
                if let Some(ipc) = &mut self.meow.ipc {
                    ipc.last.insert(kind, event);
                }
            }
        }

        if eof {
            // Nobody is waiting for the answer anymore.
            if self
                .meow
                .share_picker
                .as_ref()
                .is_some_and(|p| p.requester == id)
            {
                self.end_share_picker(None);
            }
            self.meow.ipc_drop(id);
            return PostAction::Remove;
        }
        if self.meow.ipc_client(id).is_none() {
            return PostAction::Remove;
        }
        PostAction::Continue
    }

    /// Answers a request (`None`: later, see [`Meow::ipc_reply`]), and
    /// lists newly subscribed event kinds.
    fn ipc_request(&mut self, id: u64, line: &str) -> (Option<Response>, Vec<EventKind>) {
        let request: Request = match serde_json::from_str(line) {
            Ok(r) => r,
            Err(err) => return (Some(Err(format!("bad request: {err}"))), Vec::new()),
        };
        let response = match request {
            Request::Version => Ok(Reply::Version(env!("CARGO_PKG_VERSION").into())),
            Request::Outputs => Ok(Reply::Outputs(self.output_infos())),
            Request::Workspaces => Ok(Reply::Workspaces(self.meow.workspace_infos())),
            Request::Windows => Ok(Reply::Windows(self.meow.window_infos())),
            Request::FocusedWindow => Ok(Reply::FocusedWindow(self.meow.focused_window_info())),
            Request::Action(action) => {
                self.do_action(action);
                Ok(Reply::Ok)
            }
            Request::Output { output, change } => {
                self.change_output(&output, change).map(|()| Reply::Ok)
            }
            Request::Subscribe(kinds) => {
                // Others hear about pending changes first, so the snapshot
                // this client gets is also what was last sent to everyone.
                self.refresh_ipc();
                let Some(client) = self.meow.ipc_client(id) else {
                    return (Some(Ok(Reply::Ok)), Vec::new());
                };
                let new: Vec<EventKind> = kinds
                    .into_iter()
                    .filter(|k| !client.subscriptions.contains(k))
                    .collect();
                client.subscriptions.extend(&new);
                return (Some(Ok(Reply::Ok)), new);
            }
            Request::PickOutput => {
                self.start_share_picker(id, true, false, false);
                return (None, Vec::new());
            }
            Request::PickSource { monitors, windows } => {
                self.start_share_picker(id, monitors, windows, true);
                return (None, Vec::new());
            }
        };
        (Some(response), Vec::new())
    }

    /// The current state of `kind` (`None`: it isn't state).
    fn ipc_event(&mut self, kind: EventKind) -> Option<Event> {
        Some(match kind {
            EventKind::Workspaces => Event::Workspaces(self.meow.workspace_infos()),
            EventKind::Windows => Event::Windows(self.meow.window_infos()),
            EventKind::Focus => Event::Focus(self.meow.focused_window_info()),
            EventKind::Outputs => Event::Outputs(self.output_infos()),
            EventKind::Config => Event::Config(self.meow.config_generation),
            EventKind::Shell => return None,
        })
    }

    /// Passes a binding on to meowm-shell (and anyone else listening).
    pub fn shell_action(&mut self, action: ShellAction) {
        let ids: Vec<u64> = self.meow.ipc.as_ref().map_or_else(Vec::new, |ipc| {
            ipc.clients
                .iter()
                .filter(|c| c.subscriptions.contains(&EventKind::Shell))
                .map(|c| c.id)
                .collect()
        });
        if ids.is_empty() {
            warn!(
                "`{}` needs meowm-shell, which isn't running",
                action.as_str()
            );
            return;
        }
        let Ok(json) = serde_json::to_string(&Event::Shell(action)) else {
            return;
        };
        for id in ids {
            self.meow.ipc_send(id, &json);
        }
    }

    /// Sends subscribers what changed. Runs after every dispatch; costs
    /// nothing without subscribers.
    pub fn refresh_ipc(&mut self) {
        let Some(ipc) = &self.meow.ipc else {
            return;
        };
        let wanted: Vec<EventKind> = EventKind::STATE
            .into_iter()
            .filter(|k| ipc.clients.iter().any(|c| c.subscriptions.contains(k)))
            .collect();
        for kind in wanted {
            let Some(event) = self.ipc_event(kind) else {
                continue;
            };
            let Some(ipc) = &mut self.meow.ipc else {
                return;
            };
            if ipc.last.get(&kind) == Some(&event) {
                continue;
            }
            let Ok(json) = serde_json::to_string(&event) else {
                continue;
            };
            ipc.last.insert(kind, event);
            let ids: Vec<u64> = ipc
                .clients
                .iter()
                .filter(|c| c.subscriptions.contains(&kind))
                .map(|c| c.id)
                .collect();
            for id in ids {
                self.meow.ipc_send(id, &json);
            }
        }
    }

    fn output_infos(&mut self) -> Vec<OutputInfo> {
        self.refresh_output_management();
        self.meow
            .output_management
            .heads()
            .iter()
            .map(output_info)
            .collect()
    }

    /// `meowm msg output <name> <change>`: like a config change for that
    /// monitor, until the config is reloaded.
    fn change_output(&mut self, name: &str, change: OutputChange) -> Result<(), String> {
        self.meow.output_management.dirty = true;
        self.refresh_output_management();
        let heads = self.meow.output_management.heads();
        let head = heads
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name) || h.description.eq_ignore_ascii_case(name))
            .ok_or_else(|| format!("no monitor called {name}"))?;
        let mut s = head.settings.clone();
        match change {
            OutputChange::On => s.enabled = true,
            OutputChange::Off => s.enabled = false,
            OutputChange::Mode(mode) => {
                let spec: ModeSpec = mode.parse()?;
                if spec.pick(&head.modes).is_none() {
                    return Err(format!("{} has no mode {spec}", head.name));
                }
                s.mode = spec;
                s.custom = None;
            }
            OutputChange::Position { x, y } => s.position = Some([x, y]),
            OutputChange::Scale(scale) => {
                if !(0.25..=8.0).contains(&scale) {
                    return Err(format!("scale {scale} is out of range (0.25 to 8)"));
                }
                s.scale = Some(scale);
            }
            OutputChange::Transform(t) => {
                s.transform = parse_enum::<ConfigTransform>(&t).map_err(|_| {
                    format!("unknown transform {t}: normal, 90, 180, 270, flipped, flipped-90...")
                })?;
            }
            OutputChange::Vrr(v) => {
                s.vrr = parse_enum::<Vrr>(&v)
                    .map_err(|_| format!("unknown vrr setting {v}: off, on or fullscreen"))?;
            }
            OutputChange::Mirror(None) => s.mirror = None,
            OutputChange::Mirror(Some(source)) => {
                let found = heads.iter().find(|h| {
                    h.name.eq_ignore_ascii_case(&source)
                        || h.description.eq_ignore_ascii_case(&source)
                });
                match found {
                    None => return Err(format!("no monitor called {source}")),
                    Some(h) if h.name == head.name => {
                        return Err("a monitor can't mirror itself".into());
                    }
                    Some(h) => s.mirror = Some(h.name.clone()),
                }
            }
        }
        if !crate::backend::can_change_outputs(self) {
            return Err("monitors can't be changed while running nested".into());
        }
        let others_on = heads
            .iter()
            .any(|h| h.name != head.name && h.current.is_some());
        if !s.enabled && !others_on {
            return Err("that would turn off every monitor".into());
        }
        let name = head.name.clone();
        info!("{name}: changed over IPC");
        self.meow.output_overrides.insert(name, s);
        crate::backend::apply_outputs(self);
        Ok(())
    }
}

/// A unit enum from its config spelling.
fn parse_enum<'de, T: Deserialize<'de>>(s: &'de str) -> Result<T, serde::de::value::Error> {
    T::deserialize(s.into_deserializer())
}

fn transform_name(t: Transform) -> &'static str {
    match t {
        Transform::Normal => "normal",
        Transform::_90 => "90",
        Transform::_180 => "180",
        Transform::_270 => "270",
        Transform::Flipped => "flipped",
        Transform::Flipped90 => "flipped-90",
        Transform::Flipped180 => "flipped-180",
        Transform::Flipped270 => "flipped-270",
    }
}

fn output_info(h: &Head) -> OutputInfo {
    OutputInfo {
        name: h.name.clone(),
        description: h.description.clone(),
        make: h.make.clone(),
        model: h.model.clone(),
        serial: h.serial.clone(),
        physical_size: h.size_mm,
        modes: h
            .modes
            .iter()
            .map(|m| ModeInfo {
                width: m.width,
                height: m.height,
                refresh_mhz: m.refresh,
                preferred: m.preferred,
            })
            .collect(),
        current: h.current.as_ref().map(|c| {
            let size = c
                .mode
                .and_then(|i| h.modes.get(i))
                .map(|m| {
                    c.transform
                        .transform_size(Size::<i32, Physical>::from((
                            i32::from(m.width),
                            i32::from(m.height),
                        )))
                        .to_f64()
                        .to_logical(c.scale)
                        .to_i32_round()
                })
                .unwrap_or_default();
            OutputState {
                mode: c.mode,
                x: c.position.0,
                y: c.position.1,
                width: size.w,
                height: size.h,
                scale: c.scale,
                transform: transform_name(c.transform).into(),
                vrr: c.vrr,
            }
        }),
    }
}

/// A number for each window, stable while it exists.
pub fn window_id(window: &Window) -> u64 {
    struct WindowId(u64);
    static NEXT: AtomicU64 = AtomicU64::new(1);
    window
        .user_data()
        .get_or_insert_threadsafe(|| WindowId(NEXT.fetch_add(1, Ordering::Relaxed)))
        .0
}

impl Meow {
    pub fn workspace_infos(&self) -> Vec<WorkspaceInfo> {
        let active_mon = self.layout.active_monitor().map(|m| m.name.as_str());
        self.layout
            .monitors()
            .iter()
            .flat_map(|mon| {
                let focused_mon = active_mon == Some(mon.name.as_str());
                let active = mon.active_index();
                mon.workspaces
                    .iter()
                    .enumerate()
                    .map(move |(i, ws)| WorkspaceInfo {
                        output: mon.name.clone(),
                        id: ws.id,
                        active: i == active,
                        focused: focused_mon && i == active,
                        layout: ws.kind.as_str().into(),
                        windows: ws.tiles().count(),
                        focused_window: ws.focused().map(window_id),
                    })
            })
            .collect()
    }

    pub fn window_infos(&self) -> Vec<WindowInfo> {
        let focused = self.layout.focused();
        let mut out = Vec::new();
        for mon in self.layout.monitors() {
            for ws in &mon.workspaces {
                for tile in ws.tiles() {
                    let (app_id, title) = window_ids(&tile.window);
                    out.push(WindowInfo {
                        id: window_id(&tile.window),
                        app_id,
                        title,
                        output: mon.name.clone(),
                        workspace: ws.id,
                        floating: tile.floating,
                        fullscreen: tile.fullscreen,
                        focused: focused == Some(&tile.window),
                        x: tile.geometry.loc.x,
                        y: tile.geometry.loc.y,
                        width: tile.geometry.size.w,
                        height: tile.geometry.size.h,
                    });
                }
            }
        }
        out
    }

    pub fn focused_window_info(&self) -> Option<WindowInfo> {
        self.window_infos().into_iter().find(|w| w.focused)
    }
}
