//! Media keys and power: speaker and microphone volume (PulseAudio's API,
//! served by PipeWire), the music player (MPRIS), screen brightness and
//! suspend (logind), and locking before sleep.
//!
//! Everything that talks to another process runs on two worker threads,
//! one for audio and one for D-Bus, so a slow or missing daemon never
//! stalls the compositor. Results come back over a channel and show up in
//! the OSD.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::mpsc::{self, Receiver, Sender},
    time::Duration,
};

use libpulse_binding::{
    self as pulse,
    context::{Context, FlagSet, State as ContextState},
    mainloop::standard::{IterateResult, Mainloop},
    operation::{Operation, State as OpState},
    volume::{ChannelVolumes, Volume},
};
use meowm_ipc::{Adjust, MediaCommand};
use smithay::reexports::calloop::{
    LoopHandle,
    channel::{self, Channel},
};
use tracing::{debug, info, warn};
use zbus::{blocking::Connection, zvariant::OwnedValue};

use crate::state::State;

/// What the workers report back.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ServiceEvent {
    Volume {
        percent: u32,
        muted: bool,
    },
    Mic {
        muted: bool,
    },
    Brightness {
        percent: u32,
    },
    /// The computer is about to sleep.
    PrepareForSleep,
    /// It woke up.
    Resumed,
}

#[derive(Debug)]
enum AudioRequest {
    Volume(Adjust<i32>),
    Mute,
    MicMute,
}

#[derive(Debug)]
enum BusRequest {
    Media(MediaCommand),
    Brightness(Adjust<i32>),
    Suspend,
    /// Hold off sleep (until `SleepReady`) whenever it comes, to lock first.
    LockBeforeSleep(bool),
    /// Locked: sleep may go ahead.
    SleepReady,
    /// Show a config error as a notification (summary, body), replacing the
    /// last one; `None`: the config is fine again, close it.
    ConfigProblem(Option<(String, String)>),
    /// Says where a screenshot went (summary, body, the file to preview),
    /// replacing the last such note.
    ScreenshotNote(String, String, Option<std::path::PathBuf>),
}

pub struct Services {
    audio: Sender<AudioRequest>,
    bus: Sender<BusRequest>,
}

impl Services {
    pub fn new(handle: &LoopHandle<'static, State>) -> Self {
        let (events, channel): (channel::Sender<ServiceEvent>, Channel<ServiceEvent>) =
            channel::channel();
        handle
            .insert_source(channel, |event, _, state| {
                if let channel::Event::Msg(event) = event {
                    state.service_event(event);
                }
            })
            .expect("cannot watch the services channel");

        let (audio, audio_rx) = mpsc::channel();
        let ev = events.clone();
        spawn("audio", move || audio_thread(audio_rx, ev));

        let (bus, bus_rx) = mpsc::channel();
        let ev = events;
        let bus_tx = bus.clone();
        spawn("dbus", move || bus_thread(bus_rx, bus_tx, ev));

        Self { audio, bus }
    }

    pub fn volume(&self, a: Adjust<i32>) {
        let _ = self.audio.send(AudioRequest::Volume(a));
    }
    pub fn mute(&self) {
        let _ = self.audio.send(AudioRequest::Mute);
    }
    pub fn mic_mute(&self) {
        let _ = self.audio.send(AudioRequest::MicMute);
    }
    pub fn media(&self, c: MediaCommand) {
        let _ = self.bus.send(BusRequest::Media(c));
    }
    pub fn brightness(&self, a: Adjust<i32>) {
        let _ = self.bus.send(BusRequest::Brightness(a));
    }
    pub fn suspend(&self) {
        let _ = self.bus.send(BusRequest::Suspend);
    }
    pub fn lock_before_sleep(&self, on: bool) {
        let _ = self.bus.send(BusRequest::LockBeforeSleep(on));
    }
    pub fn sleep_ready(&self) {
        let _ = self.bus.send(BusRequest::SleepReady);
    }
    /// Shows a config error as a notification (or closes it: `None`).
    pub fn config_problem(&self, problem: Option<&meowm_config::ConfigError>) {
        let problem = problem.map(|e| {
            let mut body = e.message.clone();
            if let Some((line, col)) = e.location {
                body = format!("line {line}, column {col}: {body}");
            }
            if let Some(path) = &e.path {
                body = format!("{body}\n{}", path.display());
            }
            ("The config has errors".to_owned(), body)
        });
        let _ = self.bus.send(BusRequest::ConfigProblem(problem));
    }
    pub fn screenshot_note(
        &self,
        summary: String,
        body: String,
        image: Option<std::path::PathBuf>,
    ) {
        let _ = self
            .bus
            .send(BusRequest::ScreenshotNote(summary, body, image));
    }
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    if let Err(err) = std::thread::Builder::new().name(name.into()).spawn(f) {
        warn!("cannot start the {name} thread: {err}");
    }
}

// ---------------------------------------------------------------- audio --

/// A connection to the sound server, made when first needed and remade if
/// it drops.
struct Pulse {
    // Before `mainloop`: fields drop in this order, and freeing the context
    // uses the main loop.
    context: Context,
    mainloop: Mainloop,
}

impl Pulse {
    fn connect() -> Result<Self, String> {
        let mut mainloop = Mainloop::new().ok_or("no mainloop")?;
        let mut context = Context::new(&mainloop, "meowm").ok_or("no context")?;
        context
            .connect(None, FlagSet::NOFLAGS, None)
            .map_err(|e| format!("{e:?}"))?;
        loop {
            if let IterateResult::Err(e) = mainloop.iterate(true) {
                return Err(format!("{e:?}"));
            }
            match context.get_state() {
                ContextState::Ready => break,
                ContextState::Failed | ContextState::Terminated => {
                    return Err("cannot connect to the sound server".into());
                }
                _ => {}
            }
        }
        Ok(Self { mainloop, context })
    }

    fn ok(&self) -> bool {
        self.context.get_state() == ContextState::Ready
    }

    /// Runs the loop until `op` is done.
    fn wait<T: ?Sized>(&mut self, op: Operation<T>) -> Result<(), String> {
        while op.get_state() == OpState::Running {
            if let IterateResult::Err(e) = self.mainloop.iterate(true) {
                return Err(format!("{e:?}"));
            }
        }
        Ok(())
    }

    /// The default speaker (`sink`) or microphone (source) name.
    fn default_device(&mut self, sink: bool) -> Result<String, String> {
        let out = Rc::new(RefCell::new(None));
        let o = out.clone();
        let op = self.context.introspect().get_server_info(move |info| {
            let name = if sink {
                &info.default_sink_name
            } else {
                &info.default_source_name
            };
            *o.borrow_mut() = name.as_ref().map(|n| n.to_string());
        });
        self.wait(op)?;
        out.take().ok_or_else(|| "no default device".into())
    }

    fn sink(&mut self, name: &str) -> Result<(ChannelVolumes, bool), String> {
        let out = Rc::new(RefCell::new(None));
        let o = out.clone();
        let op = self
            .context
            .introspect()
            .get_sink_info_by_name(name, move |r| {
                if let pulse::callbacks::ListResult::Item(info) = r {
                    *o.borrow_mut() = Some((info.volume, info.mute));
                }
            });
        self.wait(op)?;
        out.take().ok_or_else(|| format!("no speaker named {name}"))
    }

    fn source_muted(&mut self, name: &str) -> Result<bool, String> {
        let out = Rc::new(RefCell::new(None));
        let o = out.clone();
        let op = self
            .context
            .introspect()
            .get_source_info_by_name(name, move |r| {
                if let pulse::callbacks::ListResult::Item(info) = r {
                    *o.borrow_mut() = Some(info.mute);
                }
            });
        self.wait(op)?;
        out.take()
            .ok_or_else(|| format!("no microphone named {name}"))
    }

    fn handle(&mut self, req: &AudioRequest) -> Result<ServiceEvent, String> {
        match req {
            AudioRequest::Volume(a) => {
                let name = self.default_device(true)?;
                let (mut volumes, muted) = self.sink(&name)?;
                let now = percent_of(volumes.max());
                let new = match *a {
                    Adjust::Set(v) => v.clamp(0, 150),
                    // Steps stop at 100%; louder needs `volume 120`.
                    Adjust::Delta(d) => (now + d).clamp(0, now.max(100)),
                };
                volumes.scale(volume_of(new));
                let op = self
                    .context
                    .introspect()
                    .set_sink_volume_by_name(&name, &volumes, None);
                self.wait(op)?;
                Ok(ServiceEvent::Volume {
                    percent: new as u32,
                    muted,
                })
            }
            AudioRequest::Mute => {
                let name = self.default_device(true)?;
                let (volumes, muted) = self.sink(&name)?;
                let op = self
                    .context
                    .introspect()
                    .set_sink_mute_by_name(&name, !muted, None);
                self.wait(op)?;
                Ok(ServiceEvent::Volume {
                    percent: percent_of(volumes.max()) as u32,
                    muted: !muted,
                })
            }
            AudioRequest::MicMute => {
                let name = self.default_device(false)?;
                let muted = self.source_muted(&name)?;
                let op = self
                    .context
                    .introspect()
                    .set_source_mute_by_name(&name, !muted, None);
                self.wait(op)?;
                Ok(ServiceEvent::Mic { muted: !muted })
            }
        }
    }
}

fn percent_of(v: Volume) -> i32 {
    (f64::from(v.0) * 100.0 / f64::from(Volume::NORMAL.0)).round() as i32
}

fn volume_of(percent: i32) -> Volume {
    Volume((f64::from(percent.max(0)) / 100.0 * f64::from(Volume::NORMAL.0)).round() as u32)
}

fn audio_thread(requests: Receiver<AudioRequest>, events: channel::Sender<ServiceEvent>) {
    let mut pulse: Option<Pulse> = None;
    while let Ok(first) = requests.recv() {
        // A burst of key repeats is handled as one step.
        let mut batch = vec![first];
        batch.extend(requests.try_iter());
        for req in coalesce(batch) {
            handle_audio(&mut pulse, &req, &events);
        }
    }
}

fn handle_audio(
    pulse: &mut Option<Pulse>,
    req: &AudioRequest,
    events: &channel::Sender<ServiceEvent>,
) {
    {
        for attempt in 0..2 {
            if pulse.as_ref().is_none_or(|p| !p.ok()) {
                *pulse = match Pulse::connect() {
                    Ok(p) => Some(p),
                    Err(err) => {
                        warn!("audio: {err}");
                        None
                    }
                };
            }
            let Some(p) = pulse.as_mut() else { break };
            match p.handle(req) {
                Ok(event) => {
                    let _ = events.send(event);
                    break;
                }
                // The server may have restarted: reconnect once.
                Err(err) if attempt == 0 && !p.ok() => {
                    debug!("audio: {err}; reconnecting");
                    *pulse = None;
                }
                Err(err) => {
                    warn!("audio: {err}");
                    break;
                }
            }
        }
    }
}

/// Volume steps in a row become one bigger step; everything else stays.
fn coalesce(batch: Vec<AudioRequest>) -> Vec<AudioRequest> {
    let mut out: Vec<AudioRequest> = Vec::with_capacity(batch.len());
    for req in batch {
        if let (
            Some(AudioRequest::Volume(Adjust::Delta(x))),
            AudioRequest::Volume(Adjust::Delta(y)),
        ) = (out.last_mut(), &req)
        {
            *x += y;
            continue;
        }
        out.push(req);
    }
    out
}

// ---------------------------------------------------------------- D-Bus --

struct Bus {
    system: Option<Connection>,
    session: Option<Connection>,
    /// The MPRIS player last used or seen playing.
    last_player: Option<String>,
    /// Holds sleep off until we have locked.
    inhibitor: Option<zbus::zvariant::OwnedFd>,
    lock_before_sleep: bool,
    /// The sleep listener is running.
    listening: bool,
    /// The config error notification shown.
    note: Option<u32>,
    /// One waiting for a notification daemon, and tries left.
    pending_note: Option<((String, String), u32)>,
    /// The last screenshot notification shown.
    shot_note: Option<u32>,
}

const LOGIN1: &str = "org.freedesktop.login1";

impl Bus {
    fn system(&mut self) -> Result<&Connection, String> {
        if self.system.is_none() {
            self.system = Some(Connection::system().map_err(|e| e.to_string())?);
        }
        Ok(self.system.as_ref().expect("just set"))
    }

    fn session(&mut self) -> Result<&Connection, String> {
        if self.session.is_none() {
            self.session = Some(Connection::session().map_err(|e| e.to_string())?);
        }
        Ok(self.session.as_ref().expect("just set"))
    }

    fn manager(&mut self) -> Result<zbus::blocking::Proxy<'static>, String> {
        let conn = self.system()?;
        zbus::blocking::Proxy::new(
            conn,
            LOGIN1,
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
        )
        .map_err(|e| e.to_string())
    }

    fn inhibit(&mut self) {
        if self.inhibitor.is_some() || !self.lock_before_sleep {
            return;
        }
        let result = self.manager().and_then(|m| {
            m.call::<_, _, zbus::zvariant::OwnedFd>(
                "Inhibit",
                &("sleep", "meowm", "Lock the screen before sleeping", "delay"),
            )
            .map_err(|e| e.to_string())
        });
        match result {
            Ok(fd) => self.inhibitor = Some(fd),
            Err(err) => warn!("cannot hold off sleep to lock first: {err}"),
        }
    }

    fn media(&mut self, cmd: MediaCommand) -> Result<(), String> {
        let conn = self.session()?.clone();
        let dbus = zbus::blocking::Proxy::new(
            &conn,
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
        )
        .map_err(|e| e.to_string())?;
        let names: Vec<String> = dbus.call("ListNames", &()).map_err(|e| e.to_string())?;
        let players: Vec<String> = names
            .into_iter()
            .filter(|n| n.starts_with("org.mpris.MediaPlayer2."))
            .collect();
        let status = |name: &str| -> String {
            zbus::blocking::Proxy::new(
                &conn,
                name.to_owned(),
                "/org/mpris/MediaPlayer2",
                "org.freedesktop.DBus.Properties",
            )
            .and_then(|p| {
                p.call::<_, _, OwnedValue>(
                    "Get",
                    &("org.mpris.MediaPlayer2.Player", "PlaybackStatus"),
                )
            })
            .ok()
            .and_then(|v| String::try_from(v).ok())
            .unwrap_or_default()
        };
        let statuses: Vec<(String, String)> =
            players.into_iter().map(|p| (status(&p), p)).collect();
        // Playing first (the last used one if several), then the last used
        // one, then paused ones, then any.
        let last = self.last_player.clone();
        let pick = statuses
            .iter()
            .filter(|(s, _)| s == "Playing")
            .max_by_key(|(_, p)| Some(p) == last.as_ref())
            .or_else(|| statuses.iter().find(|(_, p)| Some(p) == last.as_ref()))
            .or_else(|| statuses.iter().find(|(s, _)| s == "Paused"))
            .or_else(|| statuses.first())
            .map(|(_, p)| p.clone())
            .ok_or("no music or video player is running")?;
        let player = zbus::blocking::Proxy::new(
            &conn,
            pick.clone(),
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
        )
        .map_err(|e| e.to_string())?;
        let method = match cmd {
            MediaCommand::PlayPause => "PlayPause",
            MediaCommand::Play => "Play",
            MediaCommand::Pause => "Pause",
            MediaCommand::Stop => "Stop",
            MediaCommand::Next => "Next",
            MediaCommand::Previous => "Previous",
        };
        player
            .call::<_, _, ()>(method, &())
            .map_err(|e| e.to_string())?;
        self.last_player = Some(pick);
        Ok(())
    }

    fn brightness(&mut self, a: Adjust<i32>) -> Result<u32, String> {
        let dev = backlight().ok_or("no backlight to change")?;
        let level = brightness_target(dev.current, dev.max, a);
        let value = u32::try_from(level).unwrap_or(u32::MAX);
        let new = (level as f64 * 100.0 / dev.max as f64).round().max(1.0) as i32;
        let conn = self.system()?;
        let session = zbus::blocking::Proxy::new(
            conn,
            LOGIN1,
            "/org/freedesktop/login1/session/auto",
            "org.freedesktop.login1.Session",
        )
        .map_err(|e| e.to_string())?;
        session
            .call::<_, _, ()>("SetBrightness", &("backlight", dev.name.as_str(), value))
            .map_err(|e| e.to_string())?;
        Ok(new as u32)
    }

    fn notifications(&mut self) -> Result<zbus::blocking::Proxy<'static>, String> {
        let conn = self.session()?;
        zbus::blocking::Proxy::new(
            conn,
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
        )
        .map_err(|e| e.to_string())
    }

    /// Sends the waiting config error notification, if a daemon is there.
    /// Doesn't start one through D-Bus activation: that would beat
    /// meowm-shell to it.
    fn retry_note(&mut self) {
        let Some(((summary, body), tries)) = self.pending_note.take() else {
            return;
        };
        let replaces = self.note.unwrap_or(0);
        let sent = self.notifications().and_then(|p| {
            let hints: std::collections::HashMap<&str, zbus::zvariant::Value> =
                [("urgency", zbus::zvariant::Value::U8(2))].into();
            let actions: Vec<&str> = Vec::new();
            p.call_with_flags::<_, _, u32>(
                "Notify",
                zbus::proxy::MethodFlags::NoAutoStart.into(),
                &(
                    "meowm",
                    replaces,
                    "dialog-warning",
                    summary.as_str(),
                    body.as_str(),
                    actions,
                    hints,
                    0i32,
                ),
            )
            .map_err(|e| e.to_string())
        });
        match sent {
            Ok(id) => self.note = id.or(self.note),
            Err(err) if tries <= 1 => {
                debug!("cannot show the config error as a notification: {err}");
            }
            Err(_) => self.pending_note = Some(((summary, body), tries - 1)),
        }
    }

    fn handle(&mut self, req: BusRequest, events: &channel::Sender<ServiceEvent>) {
        let result = match req {
            BusRequest::Media(cmd) => self.media(cmd),
            BusRequest::Brightness(a) => self.brightness(a).map(|percent| {
                let _ = events.send(ServiceEvent::Brightness { percent });
            }),
            BusRequest::Suspend => self.manager().and_then(|m| {
                m.call::<_, _, ()>("Suspend", &(false,))
                    .map_err(|e| e.to_string())
            }),
            BusRequest::LockBeforeSleep(on) => {
                self.lock_before_sleep = on;
                if on {
                    self.inhibit();
                } else {
                    self.inhibitor = None;
                }
                Ok(())
            }
            BusRequest::SleepReady => {
                // Dropping the descriptor lets sleep go ahead.
                self.inhibitor = None;
                Ok(())
            }
            BusRequest::ConfigProblem(Some(p)) => {
                // The shell (the usual notification daemon) may not be up
                // yet: tries for half a minute.
                self.pending_note = Some((p, 15));
                self.retry_note();
                Ok(())
            }
            BusRequest::ScreenshotNote(summary, body, image) => {
                let replaces = self.shot_note.unwrap_or(0);
                let image = image.map(|p| p.display().to_string());
                self.notifications().and_then(|p| {
                    let mut hints: std::collections::HashMap<&str, zbus::zvariant::Value> =
                        [("urgency", zbus::zvariant::Value::U8(1))].into();
                    if let Some(path) = &image {
                        hints.insert("image-path", zbus::zvariant::Value::from(path.as_str()));
                    }
                    let actions: Vec<&str> = Vec::new();
                    let id = p
                        .call_with_flags::<_, _, u32>(
                            "Notify",
                            zbus::proxy::MethodFlags::NoAutoStart.into(),
                            &(
                                "meowm",
                                replaces,
                                "camera-photo",
                                summary.as_str(),
                                body.as_str(),
                                actions,
                                hints,
                                4000i32,
                            ),
                        )
                        .map_err(|e| e.to_string())?;
                    self.shot_note = id.or(self.shot_note);
                    Ok(())
                })
            }
            BusRequest::ConfigProblem(None) => {
                self.pending_note = None;
                match self.note.take() {
                    Some(id) => self.notifications().and_then(|p| {
                        p.call::<_, _, ()>("CloseNotification", &(id,))
                            .map_err(|e| e.to_string())
                    }),
                    None => Ok(()),
                }
            }
        };
        if let Err(err) = result {
            warn!("{err}");
        }
    }
}

struct Backlight {
    name: String,
    current: u64,
    max: u64,
}

/// The backlight device to change, as logind names them. Where a panel has
/// several, the kernel's advice is followed: firmware, then platform, then
/// raw control (by name among equals, so the pick is stable).
fn backlight() -> Option<Backlight> {
    let mut found: Vec<(u8, Backlight)> = std::fs::read_dir("/sys/class/backlight")
        .ok()?
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let read = |f: &str| {
                std::fs::read_to_string(format!("/sys/class/backlight/{name}/{f}"))
                    .ok()
                    .map(|s| s.trim().to_owned())
            };
            let number = |f: &str| read(f)?.parse::<u64>().ok();
            let max = number("max_brightness").filter(|&m| m > 0)?;
            let current = number("brightness")?;
            let rank = backlight_rank(read("type").as_deref());
            Some((rank, Backlight { name, current, max }))
        })
        .collect();
    found.sort_by(|(ra, a), (rb, b)| (ra, &a.name).cmp(&(rb, &b.name)));
    found.into_iter().next().map(|(_, b)| b)
}

/// Lower is preferred (see `Documentation/ABI/stable/sysfs-class-backlight`).
fn backlight_rank(kind: Option<&str>) -> u8 {
    match kind {
        Some("firmware") => 0,
        Some("platform") => 1,
        Some("raw") => 2,
        _ => 3,
    }
}

/// The level to set for `a`, from `current` out of `max` (never 0: a black
/// screen looks broken). A step always moves at least one level, or on a
/// backlight with few levels small steps would round back to where they
/// started and never change anything.
fn brightness_target(current: u64, max: u64, a: Adjust<i32>) -> u64 {
    let percent = |level: u64| (level as f64 * 100.0 / max as f64).round() as i32;
    let level = |percent: i32| (f64::from(percent) / 100.0 * max as f64).round() as u64;
    let wanted = match a {
        Adjust::Set(v) => level(v.clamp(1, 100)),
        Adjust::Delta(d) => {
            let to = level(percent(current).saturating_add(d).clamp(1, 100));
            match d.signum() {
                1 if to <= current => current + 1,
                -1 if to >= current => current.saturating_sub(1),
                _ => to,
            }
        }
    };
    wanted.clamp(1, max)
}

fn bus_thread(
    requests: Receiver<BusRequest>,
    requests_tx: Sender<BusRequest>,
    events: channel::Sender<ServiceEvent>,
) {
    let mut bus = Bus {
        system: None,
        session: None,
        last_player: None,
        inhibitor: None,
        lock_before_sleep: false,
        listening: false,
        note: None,
        pending_note: None,
        shot_note: None,
    };
    loop {
        let req = if bus.pending_note.is_some() {
            match requests.recv_timeout(Duration::from_secs(2)) {
                Ok(req) => req,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    bus.retry_note();
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        } else {
            match requests.recv() {
                Ok(req) => req,
                Err(_) => return,
            }
        };
        if matches!(req, BusRequest::LockBeforeSleep(true)) && !bus.listening {
            bus.listening = true;
            if let Ok(conn) = bus.system().cloned() {
                let ev = events.clone();
                let tx = requests_tx.clone();
                spawn("sleep-watch", move || watch_sleep(&conn, &ev, &tx));
            }
        }
        bus.handle(req, &events);
    }
}

/// Follows logind's PrepareForSleep: tells the compositor before sleep and
/// after waking, and takes the sleep delay back after waking.
fn watch_sleep(
    conn: &Connection,
    events: &channel::Sender<ServiceEvent>,
    requests: &Sender<BusRequest>,
) {
    let proxy = match zbus::blocking::Proxy::new(
        conn,
        LOGIN1,
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    ) {
        Ok(p) => p,
        Err(err) => {
            warn!("cannot follow sleep: {err}");
            return;
        }
    };
    let signals = match proxy.receive_signal("PrepareForSleep") {
        Ok(s) => s,
        Err(err) => {
            warn!("cannot follow sleep: {err}");
            return;
        }
    };
    for msg in signals {
        let Ok(start) = msg.body().deserialize::<bool>() else {
            continue;
        };
        if start {
            info!("going to sleep");
            let _ = events.send(ServiceEvent::PrepareForSleep);
            // If locking hangs, sleep anyway after logind's own delay.
        } else {
            info!("woke up");
            let _ = events.send(ServiceEvent::Resumed);
            // Hold off the next sleep again.
            let _ = requests.send(BusRequest::LockBeforeSleep(true));
        }
    }
}

/// How long to wait for the lock screen to show on every monitor before
/// letting sleep go ahead anyway.
pub const LOCK_TIMEOUT: Duration = Duration::from_secs(3);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_percent_round_trips() {
        for p in [0, 1, 5, 50, 99, 100, 150] {
            assert_eq!(percent_of(volume_of(p)), p);
        }
    }

    #[test]
    fn repeats_merge() {
        use AudioRequest::{Mute, Volume};
        let out = coalesce(vec![
            Volume(Adjust::Delta(5)),
            Volume(Adjust::Delta(5)),
            Mute,
            Volume(Adjust::Delta(-5)),
        ]);
        assert!(matches!(
            out[..],
            [Volume(Adjust::Delta(10)), Mute, Volume(Adjust::Delta(-5))]
        ));
    }

    #[test]
    fn brightness_steps_always_move() {
        // Coarse backlights: 5% of 7 or 10 levels rounds back to the start.
        for max in [7, 10, 15, 255, 96_000] {
            for current in 1..=max.min(300) {
                let up = brightness_target(current, max, Adjust::Delta(5));
                let down = brightness_target(current, max, Adjust::Delta(-5));
                if current < max {
                    assert!(up > current, "max {max}, at {current}: up stays");
                }
                if current > 1 {
                    assert!(down < current, "max {max}, at {current}: down stays");
                }
                assert!((1..=max).contains(&up) && (1..=max).contains(&down));
            }
        }
        // Never fully off, never past the top, even for huge steps.
        assert_eq!(brightness_target(5, 10, Adjust::Set(0)), 1);
        assert_eq!(brightness_target(5, 10, Adjust::Delta(i32::MAX)), 10);
        assert_eq!(brightness_target(5, 10, Adjust::Delta(i32::MIN)), 1);
        assert_eq!(brightness_target(500, 1000, Adjust::Set(30)), 300);
    }

    #[test]
    fn firmware_backlights_win() {
        let mut kinds = [Some("raw"), None, Some("firmware"), Some("platform")];
        kinds.sort_by_key(|k| backlight_rank(*k));
        assert_eq!(
            kinds,
            [Some("firmware"), Some("platform"), Some("raw"), None]
        );
    }
}
