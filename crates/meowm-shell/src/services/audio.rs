//! Audio: speakers, microphones and each app's volume, over PulseAudio's
//! API (served by PipeWire's pipewire-pulse).
//!
//! A thread runs libpulse's own main loop. Any change the server reports
//! (a volume, a device, an app starting to play) triggers one refresh of
//! everything, sent to the UI as a snapshot. Commands from the UI come
//! through a channel, with an eventfd to wake the loop.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    rc::Rc,
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};

use libpulse_binding::{
    callbacks::ListResult,
    context::{Context, FlagSet, State as ContextState, subscribe::InterestMaskSet},
    mainloop::{
        api::Mainloop as _,
        events::io::FlagSet as IoEventFlagSet,
        standard::{IterateResult, Mainloop},
    },
    volume::{ChannelVolumes, Volume},
};
use tracing::{debug, info, warn};

use super::{Update, Updates};

/// A speaker or a microphone.
#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    /// The server's number for it, which streams refer to.
    pub index: u32,
    /// The server's name for it, used to address it.
    pub name: String,
    /// For people: "Built-in Audio Analog Stereo".
    pub description: String,
    /// 1.0 is 100%; it can go past.
    pub volume: f32,
    pub muted: bool,
}

/// An app playing sound.
#[derive(Debug, Clone, PartialEq)]
pub struct Stream {
    pub index: u32,
    pub app: String,
    /// What it plays, when it says.
    pub title: String,
    pub volume: f32,
    pub muted: bool,
    /// The speaker it plays on (a [`Device::index`]).
    pub sink: u32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Audio {
    pub sinks: Vec<Device>,
    /// Microphones; not the monitors of speakers.
    pub sources: Vec<Device>,
    pub default_sink: Option<String>,
    pub default_source: Option<String>,
    pub streams: Vec<Stream>,
}

impl Audio {
    pub fn sink(&self) -> Option<&Device> {
        let name = self.default_sink.as_deref()?;
        self.sinks.iter().find(|d| d.name == name)
    }

    pub fn source(&self) -> Option<&Device> {
        let name = self.default_source.as_deref()?;
        self.sources.iter().find(|d| d.name == name)
    }

    /// Shows a command's effect before the server confirms it, so sliders
    /// follow the pointer.
    pub fn apply(&mut self, c: &AudioCommand) {
        fn find<'a>(list: &'a mut [Device], name: &str) -> Option<&'a mut Device> {
            list.iter_mut().find(|d| d.name == name)
        }
        match c {
            AudioCommand::SinkVolume(n, v) => find(&mut self.sinks, n).map(|d| d.volume = *v),
            AudioCommand::SinkMute(n, m) => find(&mut self.sinks, n).map(|d| d.muted = *m),
            AudioCommand::SourceVolume(n, v) => find(&mut self.sources, n).map(|d| d.volume = *v),
            AudioCommand::SourceMute(n, m) => find(&mut self.sources, n).map(|d| d.muted = *m),
            AudioCommand::DefaultSink(n) => {
                self.default_sink = Some(n.clone());
                None
            }
            AudioCommand::DefaultSource(n) => {
                self.default_source = Some(n.clone());
                None
            }
            AudioCommand::StreamVolume(i, v) => self
                .streams
                .iter_mut()
                .find(|s| s.index == *i)
                .map(|s| s.volume = *v),
            AudioCommand::StreamMute(i, m) => self
                .streams
                .iter_mut()
                .find(|s| s.index == *i)
                .map(|s| s.muted = *m),
            AudioCommand::MoveStream(i, sink) => {
                let to = self.sinks.iter().find(|d| d.name == *sink).map(|d| d.index);
                self.streams
                    .iter_mut()
                    .find(|s| s.index == *i)
                    .zip(to)
                    .map(|(s, to)| s.sink = to)
            }
        };
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AudioCommand {
    SinkVolume(String, f32),
    SinkMute(String, bool),
    SourceVolume(String, f32),
    SourceMute(String, bool),
    DefaultSink(String),
    DefaultSource(String),
    StreamVolume(u32, f32),
    StreamMute(u32, bool),
    /// Moves an app's sound to another speaker (by name).
    MoveStream(u32, String),
}

impl AudioCommand {
    /// Volume commands for the same target replace each other: dragging a
    /// slider sends many, and only the last matters.
    fn replaces(&self, other: &Self) -> bool {
        use AudioCommand::*;
        match (self, other) {
            (SinkVolume(a, _), SinkVolume(b, _)) | (SourceVolume(a, _), SourceVolume(b, _)) => {
                a == b
            }
            (StreamVolume(a, _), StreamVolume(b, _)) => a == b,
            _ => false,
        }
    }
}

/// Sends commands to the audio thread.
pub struct AudioHandle {
    commands: mpsc::Sender<AudioCommand>,
    wake: Arc<OwnedFd>,
}

impl AudioHandle {
    pub fn send(&self, command: AudioCommand) {
        if self.commands.send(command).is_err() {
            warn!("the audio thread is gone");
            return;
        }
        let one = 1u64.to_ne_bytes();
        // SAFETY: writing 8 bytes to an eventfd we own.
        unsafe { libc::write(self.wake.as_raw_fd(), one.as_ptr().cast(), 8) };
    }
}

pub fn start(updates: Updates) -> Option<AudioHandle> {
    // SAFETY: a new descriptor, owned from here on.
    let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
    if fd < 0 {
        warn!("no eventfd: {}", std::io::Error::last_os_error());
        return None;
    }
    let wake = Arc::new(unsafe { OwnedFd::from_raw_fd(fd) });
    let (commands, rx) = mpsc::channel();
    let thread_wake = wake.clone();
    thread::Builder::new()
        .name("audio".into())
        .spawn(move || run(updates, rx, thread_wake))
        .map_err(|e| warn!("cannot start the audio thread: {e}"))
        .ok()?;
    Some(AudioHandle { commands, wake })
}

fn run(updates: Updates, commands: mpsc::Receiver<AudioCommand>, wake: Arc<OwnedFd>) {
    let mut delay = Duration::from_secs(1);
    loop {
        match session(&updates, &commands, &wake) {
            Ok(()) => return,
            Err(err) => {
                warn!("audio: {err}; trying again in {}s", delay.as_secs());
                updates.send(Update::Audio(None));
            }
        }
        thread::sleep(delay);
        delay = (delay * 2).min(Duration::from_secs(30));
        // What was asked meanwhile is stale.
        while commands.try_recv().is_ok() {}
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Target {
    Sink(String),
    Source(String),
    Stream(u32),
}

/// A refresh being put together from four replies.
#[derive(Default)]
struct Building {
    audio: Audio,
    volumes: HashMap<Target, ChannelVolumes>,
    waiting: u32,
}

fn fraction(v: &ChannelVolumes) -> f32 {
    v.max().0 as f32 / Volume::NORMAL.0 as f32
}

fn text(s: Option<&std::borrow::Cow<'_, str>>) -> String {
    s.map(|s| s.to_string()).unwrap_or_default()
}

/// One connection to the server; returns Ok when the shell is quitting.
fn session(
    updates: &Updates,
    commands: &mpsc::Receiver<AudioCommand>,
    wake: &OwnedFd,
) -> Result<(), String> {
    let mut mainloop = Mainloop::new().ok_or("no main loop")?;
    let mut context = Context::new(&mainloop, "meowm-shell").ok_or("no context")?;
    context
        .connect(None, FlagSet::NOFAIL, None)
        .map_err(|e| format!("cannot connect: {e:?}"))?;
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
    info!("connected to the sound server");

    let stale = Rc::new(Cell::new(true));
    let s = stale.clone();
    context.set_subscribe_callback(Some(Box::new(move |_, _, _| s.set(true))));
    context.subscribe(
        InterestMaskSet::SINK
            | InterestMaskSet::SOURCE
            | InterestMaskSet::SINK_INPUT
            | InterestMaskSet::SERVER,
        |_| {},
    );
    // Wakes `iterate` when the UI sends a command.
    let _wake_event = mainloop.new_io_event(
        wake.as_raw_fd(),
        IoEventFlagSet::INPUT,
        Box::new(|_, fd, _| {
            let mut buf = [0u8; 8];
            // SAFETY: reading the eventfd's counter.
            unsafe { libc::read(fd, buf.as_mut_ptr().cast(), 8) };
        }),
    );

    let building: Rc<RefCell<Option<Building>>> = Rc::new(RefCell::new(None));
    let mut volumes: HashMap<Target, ChannelVolumes> = HashMap::new();
    let mut last: Option<Audio> = None;
    loop {
        if stale.get() && building.borrow().is_none() {
            stale.set(false);
            refresh(&context, &building);
        }
        if let IterateResult::Err(e) = mainloop.iterate(true) {
            return Err(format!("{e:?}"));
        }
        if context.get_state() != ContextState::Ready {
            return Err("disconnected from the sound server".into());
        }
        let done = building.borrow().as_ref().is_some_and(|b| b.waiting == 0);
        if done && let Some(b) = building.borrow_mut().take() {
            volumes = b.volumes;
            if last.as_ref() != Some(&b.audio) {
                last = Some(b.audio.clone());
                updates.send(Update::Audio(Some(b.audio)));
            }
        }
        let mut batch: Vec<AudioCommand> = Vec::new();
        loop {
            match commands.try_recv() {
                Ok(c) => {
                    batch.retain(|old| !c.replaces(old));
                    batch.push(c);
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
            }
        }
        for c in batch {
            debug!("audio: {c:?}");
            apply(&mut context, &mut volumes, c);
        }
    }
}

/// Asks for everything; the replies fill `building`.
fn refresh(context: &Context, building: &Rc<RefCell<Option<Building>>>) {
    *building.borrow_mut() = Some(Building {
        waiting: 4,
        ..Building::default()
    });
    let introspect = context.introspect();
    let b = building.clone();
    introspect.get_server_info(move |info| {
        if let Some(b) = b.borrow_mut().as_mut() {
            b.audio.default_sink = info.default_sink_name.as_ref().map(|n| n.to_string());
            b.audio.default_source = info.default_source_name.as_ref().map(|n| n.to_string());
            b.waiting -= 1;
        }
    });
    let b = building.clone();
    introspect.get_sink_info_list(move |r| {
        let mut b = b.borrow_mut();
        let Some(b) = b.as_mut() else { return };
        match r {
            ListResult::Item(i) => {
                let name = text(i.name.as_ref());
                b.volumes.insert(Target::Sink(name.clone()), i.volume);
                b.audio.sinks.push(Device {
                    index: i.index,
                    description: text(i.description.as_ref()),
                    name,
                    volume: fraction(&i.volume),
                    muted: i.mute,
                });
            }
            ListResult::End | ListResult::Error => b.waiting -= 1,
        }
    });
    let b = building.clone();
    introspect.get_source_info_list(move |r| {
        let mut b = b.borrow_mut();
        let Some(b) = b.as_mut() else { return };
        match r {
            // A speaker's monitor isn't a microphone.
            ListResult::Item(i) if i.monitor_of_sink.is_none() => {
                let name = text(i.name.as_ref());
                b.volumes.insert(Target::Source(name.clone()), i.volume);
                b.audio.sources.push(Device {
                    index: i.index,
                    description: text(i.description.as_ref()),
                    name,
                    volume: fraction(&i.volume),
                    muted: i.mute,
                });
            }
            ListResult::Item(_) => {}
            ListResult::End | ListResult::Error => b.waiting -= 1,
        }
    });
    let b = building.clone();
    introspect.get_sink_input_info_list(move |r| {
        let mut b = b.borrow_mut();
        let Some(b) = b.as_mut() else { return };
        match r {
            ListResult::Item(i) if i.has_volume => {
                let app = i
                    .proplist
                    .get_str("application.name")
                    .or_else(|| i.proplist.get_str("application.process.binary"))
                    .unwrap_or_else(|| text(i.name.as_ref()));
                let title = i
                    .proplist
                    .get_str("media.name")
                    .unwrap_or_else(|| text(i.name.as_ref()));
                b.volumes.insert(Target::Stream(i.index), i.volume);
                b.audio.streams.push(Stream {
                    index: i.index,
                    app,
                    title,
                    volume: fraction(&i.volume),
                    muted: i.mute,
                    sink: i.sink,
                });
            }
            ListResult::Item(_) => {}
            ListResult::End | ListResult::Error => b.waiting -= 1,
        }
    });
}

/// `volumes[target]` scaled to `v`, keeping the balance between channels.
fn scaled(
    volumes: &mut HashMap<Target, ChannelVolumes>,
    target: Target,
    v: f32,
) -> Option<ChannelVolumes> {
    let cv = volumes.get_mut(&target)?;
    let v = Volume((v.clamp(0.0, 1.5) * Volume::NORMAL.0 as f32).round() as u32);
    cv.scale(v)?;
    Some(*cv)
}

fn apply(context: &mut Context, volumes: &mut HashMap<Target, ChannelVolumes>, c: AudioCommand) {
    let mut i = context.introspect();
    match c {
        AudioCommand::SinkVolume(n, v) => {
            if let Some(cv) = scaled(volumes, Target::Sink(n.clone()), v) {
                i.set_sink_volume_by_name(&n, &cv, None);
            }
        }
        AudioCommand::SourceVolume(n, v) => {
            if let Some(cv) = scaled(volumes, Target::Source(n.clone()), v) {
                i.set_source_volume_by_name(&n, &cv, None);
            }
        }
        AudioCommand::StreamVolume(idx, v) => {
            if let Some(cv) = scaled(volumes, Target::Stream(idx), v) {
                i.set_sink_input_volume(idx, &cv, None);
            }
        }
        AudioCommand::SinkMute(n, m) => {
            i.set_sink_mute_by_name(&n, m, None);
        }
        AudioCommand::SourceMute(n, m) => {
            i.set_source_mute_by_name(&n, m, None);
        }
        AudioCommand::StreamMute(idx, m) => {
            i.set_sink_input_mute(idx, m, None);
        }
        AudioCommand::DefaultSink(n) => {
            context.set_default_sink(&n, |_| {});
        }
        AudioCommand::DefaultSource(n) => {
            context.set_default_source(&n, |_| {});
        }
        AudioCommand::MoveStream(idx, sink) => {
            i.move_sink_input_by_name(idx, &sink, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_drags_collapse_to_the_last_value() {
        let a = AudioCommand::SinkVolume("x".into(), 0.1);
        let b = AudioCommand::SinkVolume("x".into(), 0.2);
        let c = AudioCommand::SinkVolume("y".into(), 0.2);
        assert!(b.replaces(&a));
        assert!(!c.replaces(&a));
        assert!(!AudioCommand::SinkMute("x".into(), true).replaces(&a));
    }
}
