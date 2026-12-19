//! ext-image-copy-capture: sharing a monitor or a single window
//! (xdg-desktop-portal-wlr 0.8 and later use it for both).
//!
//! A source is a monitor (ext-output-image-capture-source) or a window
//! (ext-foreign-toplevel-image-capture-source, by its ext-foreign-
//! toplevel-list handle). A session tells the client the buffer size and
//! formats; each frame is drawn into the client's buffer once the source
//! changes (a session's first frame at once). A window is drawn on its
//! own, without what is around or above it, also while its workspace isn't
//! shown, and it gets frame callbacks meanwhile so it keeps drawing.
//!
//! When the size changes (a window resized, a monitor's mode), the session
//! sends the new constraints and the frame in flight fails with
//! `buffer_constraints`, so the client allocates new buffers.

use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use calloop::{
    RegistrationToken,
    timer::{TimeoutAction, Timer},
};
use smithay::{
    backend::{
        allocator::{Buffer as _, Fourcc, dmabuf::Dmabuf, format::FormatSet},
        renderer::{Bind, ExportMem, Offscreen, gles::GlesTexture},
    },
    desktop::Window,
    output::{Output, WeakOutput},
    reexports::{
        wayland_protocols::ext::{
            foreign_toplevel_list::v1::server::ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1,
            image_capture_source::v1::server::{
                ext_foreign_toplevel_image_capture_source_manager_v1::{
                    self as toplevel_source_manager, ExtForeignToplevelImageCaptureSourceManagerV1,
                },
                ext_image_capture_source_v1::{self, ExtImageCaptureSourceV1},
                ext_output_image_capture_source_manager_v1::{
                    self as output_source_manager, ExtOutputImageCaptureSourceManagerV1,
                },
            },
            image_copy_capture::v1::server::{
                ext_image_copy_capture_cursor_session_v1::{
                    self, ExtImageCopyCaptureCursorSessionV1,
                },
                ext_image_copy_capture_frame_v1::{
                    self, ExtImageCopyCaptureFrameV1, FailureReason,
                },
                ext_image_copy_capture_manager_v1::{self, ExtImageCopyCaptureManagerV1, Options},
                ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
            },
        },
        wayland_server::{
            Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
            backend::ClientId,
            protocol::{wl_buffer::WlBuffer, wl_output::WlOutput, wl_shm},
        },
    },
    utils::{Buffer as BufferCoords, Logical, Point, Rectangle, Scale, Size, Transform},
    wayland::{
        dmabuf::get_dmabuf,
        foreign_toplevel_list::{ForeignToplevelHandle, ForeignToplevelWeakHandle},
        shm::with_buffer_contents,
    },
};
use tracing::{debug, info};

use crate::{
    handlers::toplevel_handle,
    layout::Rect,
    render::{MeowElement, window_surface_elements},
    screencopy::draw_into_buffer,
    shaders::MeowRenderer,
    state::{Meow, State, is_privileged},
};

/// Formats a client may allocate dmabufs in, on the GPU that draws them.
#[derive(Debug, Clone)]
pub struct DmabufTarget {
    pub device: libc::dev_t,
    pub formats: Vec<(Fourcc, Vec<u64>)>,
}

impl DmabufTarget {
    /// The formats among `render` (what the GPU can draw into) that
    /// frames are drawn in, with their modifiers.
    pub fn new(device: libc::dev_t, render: &FormatSet) -> Self {
        let formats = FORMATS
            .iter()
            .map(|&code| {
                let modifiers: Vec<u64> = render
                    .iter()
                    .filter(|f| f.code == code)
                    .map(|f| u64::from(f.modifier))
                    .collect();
                (code, modifiers)
            })
            .filter(|(_, m)| !m.is_empty())
            .collect();
        Self { device, formats }
    }
}

/// The formats frames can be drawn in.
const FORMATS: [Fourcc; 2] = [Fourcc::Xrgb8888, Fourcc::Argb8888];

/// How often hidden shared windows get frame callbacks when their
/// monitor's refresh rate is unknown.
const PACE_FALLBACK: Duration = Duration::from_millis(16);

/// What windows are drawn on in a capture (where they show nothing).
const WINDOW_CLEAR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

#[derive(Default)]
pub struct ImageCaptureState {
    /// Live sessions, to stop when their source goes away.
    sessions: Vec<ExtImageCopyCaptureSessionV1>,
    /// Frames the client asked to capture, waiting for a change.
    pending: Vec<PendingFrame>,
    /// A pass over `pending` is queued.
    scheduled: bool,
    /// Dmabuf formats, worked out with the first session; `Some(None)`
    /// when the backend can't offer dmabufs.
    dmabuf: Option<Option<DmabufTarget>>,
    /// Sends hidden shared windows frame callbacks, while any window is
    /// shared.
    pacer: Option<RegistrationToken>,
}

impl ImageCaptureState {
    pub fn new(dh: &DisplayHandle) -> Self {
        dh.create_global::<State, ExtOutputImageCaptureSourceManagerV1, _>(1, ());
        dh.create_global::<State, ExtForeignToplevelImageCaptureSourceManagerV1, _>(1, ());
        dh.create_global::<State, ExtImageCopyCaptureManagerV1, _>(1, ());
        Self::default()
    }
}

/// What a source object captures.
#[derive(Clone)]
enum Source {
    Output(WeakOutput),
    Window(ForeignToplevelWeakHandle),
    /// Nothing: an output that wasn't ours, or a cursor session.
    Nothing,
}

pub struct SourceData(Source);

pub struct SessionData {
    source: Source,
    cursor: bool,
    inner: Mutex<SessionInner>,
}

#[derive(Default)]
struct SessionInner {
    /// The buffer size last announced.
    size: Option<Size<i32, BufferCoords>>,
    /// A frame object exists (only one may at a time).
    has_frame: bool,
    /// A frame was captured: later ones wait for a change.
    captured: bool,
    stopped: bool,
}

pub struct FrameData {
    session: ExtImageCopyCaptureSessionV1,
    inner: Mutex<FrameInner>,
}

#[derive(Default)]
struct FrameInner {
    buffer: Option<WlBuffer>,
    captured: bool,
}

pub struct CursorSessionData {
    got_session: AtomicBool,
}

struct PendingFrame {
    frame: ExtImageCopyCaptureFrameV1,
    session: ExtImageCopyCaptureSessionV1,
    buffer: WlBuffer,
    ready: bool,
}

/// What a capture draws, resolved when it is drawn.
#[derive(Clone)]
pub enum Target {
    Output(Output),
    Window {
        window: Window,
        /// The window's own rectangle (no border), global.
        rect: Rect,
        /// Its monitor's scale.
        scale: f64,
        /// Its monitor, for frame callbacks.
        output: Output,
    },
}

impl Target {
    /// The buffer size frames of this need.
    fn size(&self) -> Option<Size<i32, BufferCoords>> {
        match self {
            Self::Output(output) => {
                let mode = output.current_mode()?;
                // The mode untransformed, as wlr-screencopy does; the
                // transform event tells the client how to turn it.
                Some((mode.size.w, mode.size.h).into())
            }
            Self::Window { window, scale, .. } => {
                let size = window
                    .geometry()
                    .size
                    .to_f64()
                    .to_physical_precise_round::<_, i32>(*scale);
                Some((size.w.max(1), size.h.max(1)).into())
            }
        }
    }

    pub fn output(&self) -> &Output {
        match self {
            Self::Output(output) | Self::Window { output, .. } => output,
        }
    }
}

/// A frame ready to be drawn by the backend's renderer.
pub struct CaptureJob {
    frame: ExtImageCopyCaptureFrameV1,
    session: ExtImageCopyCaptureSessionV1,
    buffer: WlBuffer,
    pub target: Target,
    size: Size<i32, BufferCoords>,
    cursor: bool,
}

// Source managers.

impl GlobalDispatch<ExtOutputImageCaptureSourceManagerV1, ()> for State {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ExtOutputImageCaptureSourceManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }

    fn can_view(client: Client, _global_data: &()) -> bool {
        is_privileged(&client)
    }
}

impl Dispatch<ExtOutputImageCaptureSourceManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        _manager: &ExtOutputImageCaptureSourceManagerV1,
        request: output_source_manager::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let output_source_manager::Request::CreateSource { source, output } = request {
            data_init.init(source, SourceData(output_source(state, &output)));
        }
    }
}

fn output_source(state: &State, output: &WlOutput) -> Source {
    Output::from_resource(output)
        .filter(|o| state.meow.outputs.contains(o))
        .map_or(Source::Nothing, |o| Source::Output(o.downgrade()))
}

impl GlobalDispatch<ExtForeignToplevelImageCaptureSourceManagerV1, ()> for State {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ExtForeignToplevelImageCaptureSourceManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }

    fn can_view(client: Client, _global_data: &()) -> bool {
        is_privileged(&client)
    }
}

impl Dispatch<ExtForeignToplevelImageCaptureSourceManagerV1, ()> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _manager: &ExtForeignToplevelImageCaptureSourceManagerV1,
        request: toplevel_source_manager::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let toplevel_source_manager::Request::CreateSource {
            source,
            toplevel_handle,
        } = request
        {
            data_init.init(source, SourceData(toplevel_source(&toplevel_handle)));
        }
    }
}

fn toplevel_source(handle: &ExtForeignToplevelHandleV1) -> Source {
    ForeignToplevelHandle::from_resource(handle)
        .filter(|h| !h.is_closed())
        .map_or(Source::Nothing, |h| Source::Window(h.downgrade()))
}

impl Dispatch<ExtImageCaptureSourceV1, SourceData> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _source: &ExtImageCaptureSourceV1,
        _request: ext_image_capture_source_v1::Request,
        _data: &SourceData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        // Only destroy.
    }
}

// The copy-capture manager.

impl GlobalDispatch<ExtImageCopyCaptureManagerV1, ()> for State {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ExtImageCopyCaptureManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }

    fn can_view(client: Client, _global_data: &()) -> bool {
        is_privileged(&client)
    }
}

impl Dispatch<ExtImageCopyCaptureManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        manager: &ExtImageCopyCaptureManagerV1,
        request: ext_image_copy_capture_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use ext_image_copy_capture_manager_v1::{Error, Request};
        match request {
            Request::CreateSession {
                session,
                source,
                options,
            } => {
                let cursor = match options {
                    WEnum::Value(o) => o.contains(Options::PaintCursors),
                    WEnum::Unknown(_) => {
                        manager.post_error(Error::InvalidOption, "unknown options");
                        return;
                    }
                };
                let source = source
                    .data::<SourceData>()
                    .map_or(Source::Nothing, |d| d.0.clone());
                let session = data_init.init(
                    session,
                    SessionData {
                        source,
                        cursor,
                        inner: Mutex::new(SessionInner::default()),
                    },
                );
                state.start_session(session);
            }
            Request::CreatePointerCursorSession { session, .. } => {
                data_init.init(
                    session,
                    CursorSessionData {
                        got_session: AtomicBool::new(false),
                    },
                );
            }
            Request::Destroy => {}
            _ => {}
        }
    }
}

// Cursor sessions: the cursor is drawn into the frames instead, so these
// never produce anything.

impl Dispatch<ExtImageCopyCaptureCursorSessionV1, CursorSessionData> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        cursor_session: &ExtImageCopyCaptureCursorSessionV1,
        request: ext_image_copy_capture_cursor_session_v1::Request,
        data: &CursorSessionData,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use ext_image_copy_capture_cursor_session_v1::{Error, Request};
        if let Request::GetCaptureSession { session } = request {
            if data.got_session.swap(true, Ordering::Relaxed) {
                cursor_session.post_error(
                    Error::DuplicateSession,
                    "get_capture_session was already sent",
                );
                return;
            }
            let session = data_init.init(
                session,
                SessionData {
                    source: Source::Nothing,
                    cursor: false,
                    inner: Mutex::new(SessionInner {
                        stopped: true,
                        ..Default::default()
                    }),
                },
            );
            session.stopped();
        }
    }
}

// Sessions and frames.

impl Dispatch<ExtImageCopyCaptureSessionV1, SessionData> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        session: &ExtImageCopyCaptureSessionV1,
        request: ext_image_copy_capture_session_v1::Request,
        data: &SessionData,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use ext_image_copy_capture_session_v1::{Error, Request};
        if let Request::CreateFrame { frame } = request {
            {
                let mut inner = data.inner.lock().unwrap();
                if inner.has_frame {
                    session
                        .post_error(Error::DuplicateFrame, "the previous frame wasn't destroyed");
                    return;
                }
                inner.has_frame = true;
            }
            data_init.init(
                frame,
                FrameData {
                    session: session.clone(),
                    inner: Mutex::new(FrameInner::default()),
                },
            );
        }
    }

    fn destroyed(
        state: &mut Self,
        _client: ClientId,
        session: &ExtImageCopyCaptureSessionV1,
        _data: &SessionData,
    ) {
        let captures = &mut state.meow.image_capture;
        captures.sessions.retain(|s| s != session);
        captures.pending.retain(|p| p.session != *session);
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, FrameData> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        frame: &ExtImageCopyCaptureFrameV1,
        request: ext_image_copy_capture_frame_v1::Request,
        data: &FrameData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        use ext_image_copy_capture_frame_v1::{Error, Request};
        let mut inner = data.inner.lock().unwrap();
        match request {
            Request::AttachBuffer { buffer } => {
                if inner.captured {
                    frame.post_error(Error::AlreadyCaptured, "the frame was already captured");
                    return;
                }
                inner.buffer = Some(buffer);
            }
            Request::DamageBuffer {
                x,
                y,
                width,
                height,
            } => {
                if inner.captured {
                    frame.post_error(Error::AlreadyCaptured, "the frame was already captured");
                    return;
                }
                if x < 0 || y < 0 || width <= 0 || height <= 0 {
                    frame.post_error(Error::InvalidBufferDamage, "invalid damage rectangle");
                }
                // Frames are always drawn whole.
            }
            Request::Capture => {
                if inner.captured {
                    frame.post_error(Error::AlreadyCaptured, "the frame was already captured");
                    return;
                }
                let Some(buffer) = inner.buffer.clone() else {
                    frame.post_error(Error::NoBuffer, "no buffer was attached");
                    return;
                };
                inner.captured = true;
                drop(inner);
                state.capture_requested(frame, &data.session, buffer);
            }
            Request::Destroy => {}
            _ => {}
        }
    }

    fn destroyed(
        state: &mut Self,
        _client: ClientId,
        frame: &ExtImageCopyCaptureFrameV1,
        data: &FrameData,
    ) {
        if let Some(session) = data.session.data::<SessionData>() {
            session.inner.lock().unwrap().has_frame = false;
        }
        state
            .meow
            .image_capture
            .pending
            .retain(|p| p.frame != *frame);
    }
}

/// Sends the buffer constraints for frames of `size`.
fn send_constraints(
    session: &ExtImageCopyCaptureSessionV1,
    size: Size<i32, BufferCoords>,
    dmabuf: Option<&DmabufTarget>,
) {
    session.buffer_size(size.w as u32, size.h as u32);
    session.shm_format(wl_shm::Format::Xrgb8888);
    if let Some(target) = dmabuf
        && !target.formats.is_empty()
    {
        session.dmabuf_device(target.device.to_ne_bytes().to_vec());
        for (code, modifiers) in &target.formats {
            let modifiers = modifiers.iter().flat_map(|m| m.to_ne_bytes()).collect();
            session.dmabuf_format(*code as u32, modifiers);
        }
    }
    session.done();
}

/// Whether `buffer` fits the constraints for `size`.
fn buffer_fits(buffer: &WlBuffer, size: Size<i32, BufferCoords>, dmabuf: bool) -> bool {
    if let Ok(buf) = get_dmabuf(buffer) {
        let s = buf.size();
        return dmabuf && s.w == size.w && s.h == size.h && FORMATS.contains(&buf.format().code);
    }
    with_buffer_contents(buffer, |_, len, data| {
        data.format == wl_shm::Format::Xrgb8888
            && data.width == size.w
            && data.height == size.h
            && data.stride >= size.w * 4
            && data.offset as usize + data.stride as usize * data.height as usize <= len
    })
    .unwrap_or(false)
}

fn same_handle(a: &ForeignToplevelHandle, b: &ForeignToplevelHandle) -> bool {
    a.identifier() == b.identifier()
}

impl Meow {
    /// What `source` shows now, if it still exists.
    fn capture_target(&self, source: &Source) -> Option<Target> {
        match source {
            Source::Output(weak) => weak
                .upgrade()
                .filter(|o| self.outputs.contains(o))
                .map(Target::Output),
            Source::Window(weak) => {
                let handle = weak.upgrade().filter(|h| !h.is_closed())?;
                let tile = self.layout.tiles().find(|t| {
                    toplevel_handle(&t.window).is_some_and(|h| same_handle(&h, &handle))
                })?;
                let mon = self.layout.monitor_of(&tile.window)?;
                let output = self.output_by_name(&mon.name)?.clone();
                Some(Target::Window {
                    window: tile.window.clone(),
                    rect: self.window_rect(tile),
                    scale: output.current_scale().fractional_scale(),
                    output,
                })
            }
            Source::Nothing => None,
        }
    }

    fn stop_sessions(&mut self, gone: impl Fn(&Source) -> bool) {
        let captures = &mut self.image_capture;
        captures.sessions.retain(|session| {
            let Some(data) = session.data::<SessionData>() else {
                return false;
            };
            if !gone(&data.source) {
                return session.is_alive();
            }
            data.inner.lock().unwrap().stopped = true;
            session.stopped();
            false
        });
        captures.pending.retain(|p| {
            let stopped = p
                .session
                .data::<SessionData>()
                .is_none_or(|d| d.inner.lock().unwrap().stopped);
            if stopped {
                p.frame.failed(FailureReason::Stopped);
            }
            !stopped
        });
    }

    /// Sharing an output ends when it goes away.
    pub fn image_capture_output_gone(&mut self, output: &Output) {
        self.stop_sessions(|s| matches!(s, Source::Output(o) if o == output));
    }

    /// Sharing a window ends when it closes.
    pub fn image_capture_window_gone(&mut self, handle: &ForeignToplevelHandle) {
        self.stop_sessions(|s| {
            matches!(s, Source::Window(w) if w.upgrade().is_none_or(|h| same_handle(&h, handle)))
        });
    }
}

impl State {
    fn dmabuf_target(&mut self) -> Option<DmabufTarget> {
        if self.meow.image_capture.dmabuf.is_none() {
            let target = crate::backend::capture_dmabuf_target(self);
            match &target {
                Some(t) => debug!("capture: dmabufs on {} formats", t.formats.len()),
                None => debug!("capture: shared memory only"),
            }
            self.meow.image_capture.dmabuf = Some(target);
        }
        self.meow.image_capture.dmabuf.clone().flatten()
    }

    fn start_session(&mut self, session: ExtImageCopyCaptureSessionV1) {
        let Some(data) = session.data::<SessionData>() else {
            return;
        };
        let size = self
            .meow
            .capture_target(&data.source)
            .and_then(|t| t.size());
        let Some(size) = size else {
            data.inner.lock().unwrap().stopped = true;
            session.stopped();
            return;
        };
        match &data.source {
            Source::Output(o) => {
                if let Some(o) = o.upgrade() {
                    info!("sharing {}", o.name());
                }
            }
            Source::Window(h) => {
                if let Some(h) = h.upgrade() {
                    info!("sharing the window {:?} ({})", h.title(), h.app_id());
                }
            }
            Source::Nothing => {}
        }
        data.inner.lock().unwrap().size = Some(size);
        let dmabuf = self.dmabuf_target();
        send_constraints(&session, size, dmabuf.as_ref());
        let window = matches!(data.source, Source::Window(_));
        self.meow.image_capture.sessions.push(session);
        if window {
            self.ensure_capture_pacer();
        }
    }

    fn capture_requested(
        &mut self,
        frame: &ExtImageCopyCaptureFrameV1,
        session: &ExtImageCopyCaptureSessionV1,
        buffer: WlBuffer,
    ) {
        let Some(data) = session.data::<SessionData>() else {
            frame.failed(FailureReason::Stopped);
            return;
        };
        let first = {
            let inner = data.inner.lock().unwrap();
            if inner.stopped {
                drop(inner);
                frame.failed(FailureReason::Stopped);
                return;
            }
            !inner.captured
        };
        self.meow.image_capture.pending.push(PendingFrame {
            frame: frame.clone(),
            session: session.clone(),
            buffer,
            ready: first,
        });
        if first {
            self.schedule_captures();
        }
    }

    fn schedule_captures(&mut self) {
        if std::mem::replace(&mut self.meow.image_capture.scheduled, true) {
            return;
        }
        self.meow
            .loop_handle
            .insert_idle(|state| state.render_captures());
    }

    /// `output` drew a changed frame: its frames can go, and those of the
    /// windows it shows (their popups or the cursor may have changed).
    pub fn image_capture_damaged(&mut self, output: &Output) {
        let shown: Vec<ForeignToplevelHandle> = self
            .meow
            .visible_windows(output)
            .iter()
            .filter_map(toplevel_handle)
            .collect();
        let mut any = false;
        for p in &mut self.meow.image_capture.pending {
            if p.ready {
                continue;
            }
            let Some(data) = p.session.data::<SessionData>() else {
                continue;
            };
            let hit = match &data.source {
                Source::Output(o) => o == output,
                Source::Window(w) => w
                    .upgrade()
                    .is_some_and(|h| shown.iter().any(|s| same_handle(s, &h))),
                Source::Nothing => false,
            };
            if hit {
                p.ready = true;
                any = true;
            }
        }
        if any {
            self.schedule_captures();
        }
    }

    /// `window` (or one of its popups) committed: its frames can go.
    pub fn image_capture_window_committed(&mut self, window: &Window) {
        let Some(handle) = toplevel_handle(window) else {
            return;
        };
        let mut any = false;
        for p in &mut self.meow.image_capture.pending {
            if p.ready {
                continue;
            }
            let ours = p.session.data::<SessionData>().is_some_and(|d| {
                matches!(&d.source, Source::Window(w) if w.upgrade().is_some_and(|h| same_handle(&h, &handle)))
            });
            if ours {
                p.ready = true;
                any = true;
            }
        }
        if any {
            self.schedule_captures();
        }
    }

    fn render_captures(&mut self) {
        self.meow.image_capture.scheduled = false;
        let pending = &mut self.meow.image_capture.pending;
        pending.retain(|p| p.frame.is_alive() && p.buffer.is_alive() && p.session.is_alive());
        let (ready, rest): (Vec<_>, Vec<_>) =
            std::mem::take(pending).into_iter().partition(|p| p.ready);
        *pending = rest;
        if ready.is_empty() {
            return;
        }
        let dmabuf = self.dmabuf_target();

        let mut jobs = Vec::new();
        for p in ready {
            let Some(data) = p.session.data::<SessionData>() else {
                continue;
            };
            let Some(target) = self.meow.capture_target(&data.source) else {
                data.inner.lock().unwrap().stopped = true;
                p.session.stopped();
                p.frame.failed(FailureReason::Stopped);
                continue;
            };
            let Some(size) = target.size() else {
                // A monitor turned off for now.
                p.frame.failed(FailureReason::Unknown);
                continue;
            };
            let resized = {
                let mut inner = data.inner.lock().unwrap();
                inner.size.replace(size) != Some(size)
            };
            if resized {
                send_constraints(&p.session, size, dmabuf.as_ref());
                p.frame.failed(FailureReason::BufferConstraints);
                continue;
            }
            if !buffer_fits(&p.buffer, size, dmabuf.is_some()) {
                p.frame.failed(FailureReason::BufferConstraints);
                continue;
            }
            let cursor = data.cursor;
            jobs.push(CaptureJob {
                frame: p.frame,
                session: p.session,
                buffer: p.buffer,
                target,
                size,
                cursor,
            });
        }
        if !jobs.is_empty() {
            crate::backend::render_captures(self, jobs);
        }
    }

    /// Keeps hidden shared windows drawing. A window whose workspace isn't
    /// shown gets frame callbacks from its monitor only about once a
    /// second, so while a client waits for a frame of one, it gets them at
    /// its monitor's refresh rate from here.
    fn ensure_capture_pacer(&mut self) {
        if self.meow.image_capture.pacer.is_some() {
            return;
        }
        let token = self
            .meow
            .loop_handle
            .insert_source(Timer::immediate(), |_, _, state| {
                match state.pace_hidden_windows() {
                    Some(next) => TimeoutAction::ToDuration(next),
                    None => {
                        state.meow.image_capture.pacer = None;
                        TimeoutAction::Drop
                    }
                }
            })
            .ok();
        self.meow.image_capture.pacer = token;
    }

    /// Sends frame callbacks to hidden windows a client waits for a frame
    /// of. Returns when to do it again, or `None` once no window is shared.
    fn pace_hidden_windows(&mut self) -> Option<Duration> {
        let captures = &mut self.meow.image_capture;
        captures.sessions.retain(|s| s.is_alive());
        let shares_windows = captures.sessions.iter().any(|s| {
            s.data::<SessionData>()
                .is_some_and(|d| matches!(d.source, Source::Window(_)))
        });
        if !shares_windows {
            return None;
        }
        let meow = &self.meow;
        let waiting: Vec<Target> = meow
            .image_capture
            .pending
            .iter()
            .filter(|p| !p.ready)
            .filter_map(|p| p.session.data::<SessionData>())
            .filter(|d| matches!(d.source, Source::Window(_)))
            .filter_map(|d| meow.capture_target(&d.source))
            .collect();
        let time = self.meow.start_time.elapsed();
        let mut next = PACE_FALLBACK;
        for target in waiting {
            let Target::Window { window, output, .. } = target else {
                continue;
            };
            if let Some(mode) = output.current_mode()
                && mode.refresh > 0
            {
                next = next.min(Duration::from_secs_f64(1000.0 / f64::from(mode.refresh)));
            }
            if !self.meow.layout.is_visible(&window) {
                window.send_frame(&output, time, None, |_, _| Some(output.clone()));
            }
        }
        Some(next)
    }
}

impl CaptureJob {
    /// The frame can't be drawn (no renderer).
    pub fn fail(self) {
        self.frame.failed(FailureReason::Unknown);
    }

    /// Draws the frame into the client's buffer and tells it so.
    pub fn complete<R>(self, renderer: &mut R, meow: &Meow, output_clear: [f32; 4])
    where
        R: MeowRenderer + Offscreen<GlesTexture> + Bind<Dmabuf> + ExportMem,
        R::TextureId: Clone + Send + 'static,
    {
        let full = Rectangle::from_size(self.size);
        let result = match &self.target {
            Target::Output(output) => {
                let elements = meow.render_elements(renderer, output, self.cursor);
                draw_into_buffer(
                    renderer,
                    &self.buffer,
                    self.size,
                    full,
                    output.current_scale().fractional_scale(),
                    output.current_transform(),
                    &elements,
                    output_clear,
                )
            }
            Target::Window {
                window,
                rect,
                scale,
                ..
            } => {
                let s = Scale::from(*scale);
                let loc = (Point::<i32, Logical>::default() - window.geometry().loc)
                    .to_physical_precise_round(*scale);
                let (popups, main) = window_surface_elements(renderer, window, loc, s, 1.0);
                let mut elements: Vec<MeowElement<R>> = Vec::new();
                let pointer_in = meow
                    .seat
                    .get_pointer()
                    .is_some_and(|p| rect.to_f64().contains(p.current_location()));
                if self.cursor && pointer_in && meow.layout.is_visible(window) {
                    meow.pointer_elements(renderer, rect.loc.to_f64(), s, &mut elements);
                }
                elements.extend(popups.into_iter().map(MeowElement::Surface));
                elements.extend(main.into_iter().map(MeowElement::Surface));
                draw_into_buffer(
                    renderer,
                    &self.buffer,
                    self.size,
                    full,
                    *scale,
                    Transform::Normal,
                    &elements,
                    WINDOW_CLEAR,
                )
            }
        };
        match result {
            Ok(()) => {
                let transform = match &self.target {
                    Target::Output(output) => output.current_transform(),
                    Target::Window { .. } => Transform::Normal,
                };
                self.frame.transform(transform.into());
                self.frame.damage(0, 0, self.size.w, self.size.h);
                let now: Duration = meow.clock.now().into();
                let secs = now.as_secs();
                self.frame
                    .presentation_time((secs >> 32) as u32, secs as u32, now.subsec_nanos());
                self.frame.ready();
                if let Some(data) = self.session.data::<SessionData>() {
                    data.inner.lock().unwrap().captured = true;
                }
            }
            Err(err) => {
                debug!("capture failed: {err}");
                self.frame.failed(FailureReason::Unknown);
            }
        }
    }
}
