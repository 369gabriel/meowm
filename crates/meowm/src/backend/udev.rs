//! Real hardware: monitors through DRM/KMS and input through libinput, on a
//! TTY. The session (logind or seatd, through libseat) hands meowm the
//! devices and takes them back while another VT is shown.
//!
//! Frames are drawn on demand: an output with nothing new to show draws
//! nothing, and an idle desktop sleeps. Each output keeps its own pace,
//! set by its vblanks, so a 180 Hz monitor never waits for a 60 Hz one.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, anyhow};
use meowm_config::{Color, LidClose, ModeSpec, OutputId as ConfigOutputId, OutputSettings, Vrr};
use smithay::{
    backend::{
        allocator::{
            Fourcc, Modifier,
            dmabuf::Dmabuf,
            format::FormatSet,
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
        },
        drm::{
            DrmDevice, DrmDeviceFd, DrmError, DrmEvent, DrmEventMetadata, DrmEventTime, DrmNode,
            DrmSurface, NodeType, VrrSupport,
            compositor::{FrameError, FrameFlags, RenderFrameError},
            exporter::gbm::GbmFramebufferExporter,
            output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements},
        },
        egl::{EGLDevice, EGLDisplay, context::ContextPriority},
        input::{InputEvent, Switch, SwitchState, SwitchToggleEvent},
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{
            ImportDma, ImportMemWl,
            element::utils::{
                Relocate, RelocateRenderElement, RescaleRenderElement, select_dmabuf_feedback,
            },
            gles::GlesRenderer,
            multigpu::{GpuManager, MultiRenderer, gbm::GbmGlesBackend},
        },
        session::{Event as SessionEvent, Session, libseat::LibSeatSession},
        udev::{UdevBackend as UdevMonitor, UdevEvent, all_gpus, primary_gpu},
    },
    desktop::{
        layer_map_for_output,
        utils::{OutputPresentationFeedback, surface_primary_scanout_output},
    },
    input::keyboard::LedState,
    output::{Mode, Output, PhysicalProperties, Scale},
    reexports::{
        calloop::{
            EventLoop, LoopHandle, RegistrationToken,
            timer::{TimeoutAction, Timer},
        },
        drm::control::{self, Device as _, connector, crtc},
        input::{self as libinput, DeviceCapability, Libinput},
        rustix::fs::OFlags,
        wayland_protocols::wp::{
            linux_dmabuf::zv1::server::zwp_linux_dmabuf_feedback_v1,
            presentation_time::server::wp_presentation_feedback,
        },
        wayland_server::{backend::GlobalId, protocol::wl_surface::WlSurface},
    },
    utils::{DeviceFd, Logical, Monotonic, Physical, Point, Size, Transform},
    wayland::{
        dmabuf::{DmabufFeedback, DmabufFeedbackBuilder, DmabufGlobal},
        presentation::Refresh,
    },
};
use smithay_drm_extras::drm_scanner::DrmScanner;
use tracing::{debug, info, warn};

use super::Backend;
use crate::{
    drm_info::{self, Monitor},
    input::devices,
    layout::Rect,
    output::{OutputDescription, arrange, check_arrangement, guess_scale},
    render::MeowElement,
    shaders::MeowRenderer,
    state::{Meow, State},
};

/// Framebuffer formats, in order of preference. 8-bit only: 10-bit buys
/// nothing without HDR and breaks direct scanout on some drivers.
const COLOR_FORMATS: [Fourcc; 2] = [Fourcc::Argb8888, Fourcc::Abgr8888];

type GbmGles = GbmGlesBackend<GlesRenderer, DrmDeviceFd>;
type Feedback = Option<OutputPresentationFeedback>;
type OutputManager = DrmOutputManager<
    GbmAllocator<DrmDeviceFd>,
    GbmFramebufferExporter<DrmDeviceFd>,
    Feedback,
    DrmDeviceFd,
>;
type MeowDrmOutput = DrmOutput<
    GbmAllocator<DrmDeviceFd>,
    GbmFramebufferExporter<DrmDeviceFd>,
    Feedback,
    DrmDeviceFd,
>;

pub struct UdevBackend {
    session: LibSeatSession,
    libinput: Libinput,
    /// The GPU that renders (its render node).
    primary_gpu: DrmNode,
    gpus: GpuManager<GbmGles>,
    devices: HashMap<DrmNode, Device>,
    /// GPUs found at startup, added by [`start`].
    pending: Vec<(DrmNode, PathBuf)>,
    /// Every libinput device, to re-apply settings on config reload.
    input_devices: Vec<libinput::Device>,
    lid_closed: bool,
    /// The profile in use, to log when it changes.
    profile: Option<String>,
    /// Outputs were set up at least once (for `focus_at_startup`).
    started: bool,
    /// Monitors are powered off (idle, or the power-off-monitors action).
    monitors_off: bool,
    _dmabuf_global: Option<DmabufGlobal>,
}

/// One GPU with its monitors.
struct Device {
    drm: OutputManager,
    scanner: DrmScanner,
    /// Where this GPU renders; `None` for display-only devices, which get
    /// their frames from the primary GPU.
    render_node: Option<DrmNode>,
    /// Enabled monitors, by connector.
    surfaces: HashMap<connector::Handle, Surface>,
    token: RegistrationToken,
}

/// One enabled monitor.
struct Surface {
    output: Output,
    drm_output: MeowDrmOutput,
    crtc: crtc::Handle,
    mode: control::Mode,
    vrr: Vrr,
    vrr_support: VrrSupport,
    background: Option<Color>,
    redraw: RedrawState,
    frame_duration: Duration,
    /// When the last frame was shown, on the monotonic clock.
    last_vblank: Option<Duration>,
    /// Consecutive failed frames, to give up instead of spinning.
    failures: u8,
    /// `None` for mirrors, which clients don't see.
    global: Option<GlobalId>,
    /// Shows this monitor's picture (by output name) instead of a desktop
    /// of its own.
    mirror: Option<String>,
    dmabuf_feedback: Option<SurfaceFeedback>,
    stats: FrameStats,
}

/// Per-output frame timing, logged every few seconds when meowm runs with
/// `RUST_LOG=meowm=info,meowm::frames=debug,smithay=warn`, to tell slow
/// drawing from frames the display holds back.
#[derive(Default)]
struct FrameStats {
    since: Option<Instant>,
    frames: u32,
    empty: u32,
    render_max: Duration,
    flip_max: Duration,
    flip_sum: Duration,
    /// When the frame now waiting for its vblank was queued.
    queued_at: Option<Instant>,
}

impl FrameStats {
    fn report(&mut self, output: &Output) {
        let now = Instant::now();
        let since = *self.since.get_or_insert(now);
        if now - since < Duration::from_secs(5) {
            return;
        }
        if self.frames > 0 || self.empty > 0 {
            tracing::debug!(
                target: "meowm::frames",
                "{}: {} frames, {} empty in {:.1}s; slowest draw {:.1}ms; time to screen avg {:.1}ms, max {:.1}ms",
                output.name(),
                self.frames,
                self.empty,
                (now - since).as_secs_f64(),
                self.render_max.as_secs_f64() * 1000.0,
                self.flip_sum.as_secs_f64() * 1000.0 / f64::from(self.frames.max(1)),
                self.flip_max.as_secs_f64() * 1000.0,
            );
        }
        *self = Self {
            since: Some(now),
            queued_at: self.queued_at,
            ..Self::default()
        };
    }
}

/// What clients are told about buffer formats: the usual set, and the set
/// the display can show directly (for fullscreen windows).
struct SurfaceFeedback {
    render: DmabufFeedback,
    scanout: DmabufFeedback,
}

/// Where an `Output` lives, kept in its user data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UdevOutputId {
    node: DrmNode,
    connector: connector::Handle,
}

/// Where an output is in its frame cycle.
#[derive(Debug)]
enum RedrawState {
    /// Nothing to do.
    Idle,
    /// Draws after the current event loop dispatch.
    Queued,
    /// A frame is on its way to the screen.
    WaitingForVBlank {
        redraw_needed: bool,
    },
    /// Nothing changed in the last frame, so nothing was sent; waiting
    /// about one refresh before drawing again keeps clients that redraw on
    /// every frame callback from spinning.
    WaitingForEstimatedVBlank(RegistrationToken),
    WaitingForEstimatedVBlankAndQueued(RegistrationToken),
}

impl UdevBackend {
    /// Opens the session and starts listening for input and GPUs. The
    /// GPUs themselves are set up by [`start`], once the state exists.
    pub fn init(event_loop: &EventLoop<'static, State>) -> anyhow::Result<Self> {
        let (session, notifier) = LibSeatSession::new().map_err(|e| {
            anyhow!(
                "cannot open a session ({e}): run meowm from a TTY that has no \
                 other compositor, with logind or seatd running"
            )
        })?;
        let seat = session.seat();

        let primary_gpu = primary_gpu(&seat)
            .ok()
            .flatten()
            .and_then(|path| {
                DrmNode::from_path(path)
                    .ok()?
                    .node_with_type(NodeType::Render)?
                    .ok()
            })
            .or_else(|| {
                all_gpus(&seat)
                    .ok()?
                    .into_iter()
                    .find_map(|path| DrmNode::from_path(path).ok())
            })
            .ok_or_else(|| anyhow!("no GPU found"))?;
        info!("rendering on {primary_gpu}");

        let gpus = GpuManager::new(GbmGlesBackend::with_context_priority(ContextPriority::High))
            .context("cannot set up the GPU manager")?;

        let mut libinput = Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(
            session.clone().into(),
        );
        libinput
            .udev_assign_seat(&seat)
            .map_err(|()| anyhow!("libinput cannot use seat {seat}"))?;

        let udev = UdevMonitor::new(&seat).context("cannot watch for GPUs")?;
        // The primary GPU goes first, so display-only GPUs can use it.
        let mut pending: Vec<(DrmNode, PathBuf)> = udev
            .device_list()
            .filter_map(|(id, path)| Some((DrmNode::from_dev_id(id).ok()?, path.to_owned())))
            .collect();
        pending.sort_by_key(|(node, _)| !(*node == primary_gpu || is_same_gpu(*node, primary_gpu)));

        let handle = event_loop.handle();
        handle
            .insert_source(
                LibinputInputBackend::new(libinput.clone()),
                |event, _, state| on_input_event(state, event),
            )
            .map_err(|e| anyhow!("cannot listen to input devices: {e}"))?;
        handle
            .insert_source(notifier, |event, &mut (), state| match event {
                SessionEvent::PauseSession => pause_session(state),
                SessionEvent::ActivateSession => activate_session(state),
            })
            .map_err(|e| anyhow!("cannot listen to the session: {e}"))?;
        handle
            .insert_source(udev, |event, _, state| on_udev_event(state, event))
            .map_err(|e| anyhow!("cannot listen to GPU hotplug: {e}"))?;

        Ok(Self {
            session,
            libinput,
            primary_gpu,
            gpus,
            devices: HashMap::new(),
            pending,
            input_devices: Vec::new(),
            lid_closed: false,
            profile: None,
            started: false,
            monitors_off: false,
            _dmabuf_global: None,
        })
    }

    /// Draws `output` again soon, and the monitors mirroring it.
    pub fn queue_redraw(&mut self, output: &Output) {
        let name = output.name();
        for surface in self
            .devices
            .values_mut()
            .flat_map(|d| d.surfaces.values_mut())
        {
            if surface.output == *output || surface.mirror.as_deref() == Some(name.as_str()) {
                queue(surface);
            }
        }
    }

    /// A renderer on the GPU that composites, for drawing off screen.
    pub fn primary_renderer(&mut self) -> Result<MultiRenderer<'_, '_, GbmGles, GbmGles>, String> {
        self.gpus
            .single_renderer(&self.primary_gpu)
            .map_err(|e| format!("{e:?}"))
    }

    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> bool {
        let imported = self
            .gpus
            .single_renderer(&self.primary_gpu)
            .and_then(|mut r| r.import_dmabuf(dmabuf, None));
        match imported {
            Ok(_) => {
                dmabuf.set_node(self.primary_gpu);
                true
            }
            Err(err) => {
                debug!("dmabuf import failed: {err:?}");
                false
            }
        }
    }

    /// Imports a client buffer for monitors on other GPUs ahead of time.
    pub fn early_import(&mut self, surface: &WlSurface) {
        if let Err(err) = self.gpus.early_import(self.primary_gpu, surface) {
            debug!("early buffer import failed: {err:?}");
        }
    }

    pub fn change_vt(&mut self, vt: i32) {
        if let Err(err) = self.session.change_vt(vt) {
            warn!("cannot switch to VT {vt}: {err}");
        }
    }

    pub fn update_leds(&mut self, leds: LedState) {
        for device in &mut self.input_devices {
            if device.has_capability(DeviceCapability::Keyboard) {
                device.led_update(leds.into());
            }
        }
    }

    fn surface_mut(&mut self, output: &Output) -> Option<&mut Surface> {
        let id = output.user_data().get::<UdevOutputId>()?;
        self.devices
            .get_mut(&id.node)?
            .surfaces
            .get_mut(&id.connector)
    }
}

/// Whether two nodes are the same GPU (a primary and a render node).
/// Marks a monitor for drawing: now, or after the frame on its way.
fn queue(surface: &mut Surface) {
    surface.redraw = match std::mem::replace(&mut surface.redraw, RedrawState::Idle) {
        RedrawState::Idle => RedrawState::Queued,
        RedrawState::WaitingForVBlank { .. } => RedrawState::WaitingForVBlank {
            redraw_needed: true,
        },
        RedrawState::WaitingForEstimatedVBlank(token) => {
            RedrawState::WaitingForEstimatedVBlankAndQueued(token)
        }
        other => other,
    };
}

/// What a mirror draws: `source`'s picture, scaled to fit `target` and
/// centered.
type MirrorElement<R> = RelocateRenderElement<RescaleRenderElement<MeowElement<R>>>;

fn mirror_elements<R>(
    meow: &Meow,
    renderer: &mut R,
    source: &Output,
    target: &Output,
) -> Vec<MirrorElement<R>>
where
    R: MeowRenderer,
    R::TextureId: Clone + Send + 'static,
{
    let size = |o: &Output| {
        o.current_mode()
            .map(|m| o.current_transform().transform_size(m.size))
            .unwrap_or_default()
    };
    let (s, t) = (size(source), size(target));
    if s.w <= 0 || s.h <= 0 {
        return Vec::new();
    }
    let f = (f64::from(t.w) / f64::from(s.w)).min(f64::from(t.h) / f64::from(s.h));
    let offset = Point::<i32, Physical>::from((
        ((f64::from(t.w) - f64::from(s.w) * f) / 2.0).round() as i32,
        ((f64::from(t.h) - f64::from(s.h) * f) / 2.0).round() as i32,
    ));
    meow.render_elements(renderer, source, true)
        .into_iter()
        .map(|e| {
            RelocateRenderElement::from_element(
                RescaleRenderElement::from_element(e, (0, 0).into(), f),
                offset,
                Relocate::Relative,
            )
        })
        .collect()
}

/// A DRM mode from modeline timings.
fn drm_mode(m: &meowm_config::Modeline) -> control::Mode {
    use drm_ffi as ffi;
    let mut name = [0 as std::ffi::c_char; 32];
    let text = format!("{}x{}", m.hdisplay, m.vdisplay);
    for (d, b) in name.iter_mut().zip(text.bytes()) {
        *d = b as std::ffi::c_char;
    }
    let mut flags = if m.hsync_positive {
        ffi::DRM_MODE_FLAG_PHSYNC
    } else {
        ffi::DRM_MODE_FLAG_NHSYNC
    };
    flags |= if m.vsync_positive {
        ffi::DRM_MODE_FLAG_PVSYNC
    } else {
        ffi::DRM_MODE_FLAG_NVSYNC
    };
    if m.interlace {
        flags |= ffi::DRM_MODE_FLAG_INTERLACE;
    }
    control::Mode::from(ffi::drm_mode_modeinfo {
        clock: m.clock,
        hdisplay: m.hdisplay,
        hsync_start: m.hsync_start,
        hsync_end: m.hsync_end,
        htotal: m.htotal,
        hskew: 0,
        vdisplay: m.vdisplay,
        vsync_start: m.vsync_start,
        vsync_end: m.vsync_end,
        vtotal: m.vtotal,
        vscan: 0,
        vrefresh: m.refresh_mhz().div_ceil(1000),
        flags,
        type_: ffi::DRM_MODE_TYPE_USERDEF,
        name,
    })
}

/// The mode the monitor prefers (or its first).
fn preferred_mode(info: &connector::Info) -> Option<control::Mode> {
    let modes = drm_info::mode_infos(info);
    ModeSpec::Preferred
        .pick(&modes)
        .and_then(|i| info.modes().get(i).copied())
}

fn is_same_gpu(a: DrmNode, b: DrmNode) -> bool {
    a.node_with_type(NodeType::Render)
        .and_then(Result::ok)
        .is_some_and(|r| r == b)
}

/// Draws screenshot and screen-sharing frames of `output`, on the primary
/// GPU.
pub fn render_screencopies(
    b: &mut UdevBackend,
    meow: &Meow,
    output: &Output,
    copies: Vec<crate::screencopy::PendingCopy>,
) {
    let clear = b
        .surface_mut(output)
        .and_then(|s| s.background)
        .unwrap_or(meow.config.decoration.background)
        .premultiplied();
    let mut renderer = match b.gpus.single_renderer(&b.primary_gpu) {
        Ok(r) => r,
        Err(err) => {
            warn!("no renderer for a screenshot: {err:?}");
            drop(copies);
            return;
        }
    };
    for copy in copies {
        copy.complete(&mut renderer, meow, clear);
    }
}

/// Draws ext-image-copy-capture frames, on the primary GPU.
pub fn render_captures(
    b: &mut UdevBackend,
    meow: &Meow,
    jobs: Vec<crate::image_capture::CaptureJob>,
) {
    let clears: Vec<[f32; 4]> = jobs
        .iter()
        .map(|job| {
            b.surface_mut(job.target.output())
                .and_then(|s| s.background)
                .unwrap_or(meow.config.decoration.background)
                .premultiplied()
        })
        .collect();
    let mut renderer = match b.gpus.single_renderer(&b.primary_gpu) {
        Ok(r) => r,
        Err(err) => {
            warn!("no renderer for screen sharing: {err:?}");
            jobs.into_iter().for_each(|job| job.fail());
            return;
        }
    };
    for (job, clear) in jobs.into_iter().zip(clears) {
        job.complete(&mut renderer, meow, clear);
    }
}

/// The primary GPU and the formats it can draw shared frames in.
pub fn capture_dmabuf_target(b: &mut UdevBackend) -> Option<crate::image_capture::DmabufTarget> {
    let device = b.primary_gpu.dev_id();
    let mut renderer = b.gpus.single_renderer(&b.primary_gpu).ok()?;
    let formats = renderer
        .gles()
        .egl_context()
        .dmabuf_render_formats()
        .clone();
    Some(crate::image_capture::DmabufTarget::new(device, &formats))
}

impl MeowRenderer for MultiRenderer<'_, '_, GbmGles, GbmGles> {
    fn gles(&mut self) -> &mut GlesRenderer {
        self.as_mut()
    }

    fn gles_frame<'f, 'a, 'b>(
        frame: &'f mut <Self as smithay::backend::renderer::RendererSuper>::Frame<'a, 'b>,
    ) -> &'f mut smithay::backend::renderer::gles::GlesFrame<'a, 'b>
    where
        'b: 'a,
        Self: 'a,
    {
        frame.as_mut()
    }

    fn gles_error(
        err: smithay::backend::renderer::gles::GlesError,
    ) -> smithay::backend::renderer::multigpu::Error<GbmGles, GbmGles> {
        smithay::backend::renderer::multigpu::Error::Render(err)
    }
}

/// The parts of a monitor's settings the renderer needs.
fn look(s: &meowm_config::OutputSettings) -> crate::wallpaper::OutputLook {
    crate::wallpaper::OutputLook {
        background: s.background,
        wallpaper: s.wallpaper.clone(),
    }
}

fn udev(state: &mut State) -> Option<&mut UdevBackend> {
    match &mut state.backend {
        Backend::Udev(b) => Some(&mut **b),
        _ => None,
    }
}

/// Sets up the GPUs and monitors and advertises buffer formats. Call once,
/// right after the state is built.
pub fn start(state: &mut State) -> anyhow::Result<()> {
    let b = udev(state).ok_or_else(|| anyhow!("not on the udev backend"))?;
    for (node, path) in std::mem::take(&mut b.pending) {
        if let Err(err) = device_added(state, node, &path) {
            warn!("skipping GPU {}: {err:#}", path.display());
        }
    }

    let State { backend, meow } = state;
    let Backend::Udev(b) = backend else {
        unreachable!()
    };
    let b = &mut **b;
    let renderer = b
        .gpus
        .single_renderer(&b.primary_gpu)
        .map_err(|e| anyhow!("the primary GPU didn't start: {e:?}"))?;
    meow.shm_state.update_formats(renderer.shm_formats());
    let formats = renderer.dmabuf_formats();
    let feedback = DmabufFeedbackBuilder::new(b.primary_gpu.dev_id(), formats)
        .build()
        .context("cannot describe the GPU's buffer formats")?;
    b._dmabuf_global = Some(
        meow.dmabuf_state
            .create_global_with_default_feedback::<State>(&meow.display_handle, &feedback),
    );

    let nodes: Vec<DrmNode> = b.devices.keys().copied().collect();
    for node in nodes {
        rescan(state, node);
    }
    apply_outputs(state);
    // The first frames, without waiting for the first event.
    redraw_queued(state);

    let _ = state.meow.loop_handle.insert_source(
        Timer::from_duration(FLIP_CHECK_INTERVAL),
        |_, _, state| {
            recover_lost_flips(state);
            TimeoutAction::ToDuration(FLIP_CHECK_INTERVAL)
        },
    );
    Ok(())
}

/// How often to look for frames that never reached the screen.
const FLIP_CHECK_INTERVAL: Duration = Duration::from_millis(500);
/// How long a queued frame may take to reach the screen before meowm stops
/// waiting for its vblank. Even a slow frame takes a few refreshes.
const FLIP_TIMEOUT: Duration = Duration::from_secs(1);

/// A monitor draws again only once the vblank of its last frame arrives. If
/// that event never comes, the picture freezes for good while everything
/// else (input, sound) keeps going, as seen on a Radeon 680M with a game
/// running. Give up on such a frame and draw the next one.
///
/// This doesn't reset the display state: smithay's next commit would then
/// be a blocking modeset, which would hang meowm itself if the kernel is
/// stuck. A normal flip doesn't block: it shows a picture if only the event
/// got lost, and fails with EBUSY (logged) if the driver is still busy.
fn recover_lost_flips(state: &mut State) {
    let Some(b) = udev(state) else {
        return;
    };
    if !b.session.is_active() || b.monitors_off {
        return;
    }
    let mut lost = Vec::new();
    for dev in b.devices.values_mut() {
        for surface in dev.surfaces.values_mut() {
            if !matches!(surface.redraw, RedrawState::WaitingForVBlank { .. }) {
                continue;
            }
            let Some(queued) = surface.stats.queued_at else {
                continue;
            };
            let waited = queued.elapsed();
            if waited < FLIP_TIMEOUT {
                continue;
            }
            warn!(
                "{}: a frame queued {:.1}s ago never reached the screen; drawing again",
                surface.output.name(),
                waited.as_secs_f64(),
            );
            surface.stats.queued_at = None;
            // The client feedback of the lost frame is dropped, so its
            // clients hear it was discarded.
            if let Err(err) = surface.drm_output.frame_submitted() {
                warn!("{}: frame not shown: {err:?}", surface.output.name());
            }
            // A full frame, so there is something to send even if nothing
            // moved since.
            surface
                .drm_output
                .with_compositor(|c| c.reset_buffer_ages());
            surface.redraw = RedrawState::Idle;
            lost.push(surface.output.clone());
        }
    }
    for output in lost {
        state.queue_redraw(&output);
    }
}

fn device_added(state: &mut State, node: DrmNode, path: &Path) -> anyhow::Result<()> {
    let handle = state.meow.loop_handle.clone();
    let b = udev(state).expect("udev backend");

    let fd = b
        .session
        .open(
            path,
            OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
        )
        .map_err(|e| anyhow!("cannot open it: {e}"))?;
    let fd = DrmDeviceFd::new(DeviceFd::from(fd));
    let (drm, notifier) = DrmDevice::new(fd.clone(), true).context("not a usable DRM device")?;
    let gbm = GbmDevice::new(fd).context("cannot allocate buffers on it")?;

    let render_node = (|| -> anyhow::Result<DrmNode> {
        // SAFETY: the GBM device stays alive as long as the display.
        let display = unsafe { EGLDisplay::new(gbm.clone()) }?;
        let egl_device = EGLDevice::device_for_display(&display)?;
        if egl_device.is_software() {
            anyhow::bail!("software rendering only");
        }
        let render_node = egl_device
            .try_get_render_node()
            .ok()
            .flatten()
            .unwrap_or(node);
        b.gpus.as_mut().add_node(render_node, gbm.clone())?;
        Ok(render_node)
    })()
    .inspect_err(|err| info!("{node} can't render ({err:#}); the primary GPU draws for it"))
    .ok();

    let allocator = match render_node {
        Some(_) => GbmAllocator::new(
            gbm.clone(),
            GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
        ),
        None => b
            .devices
            .values()
            .find(|d| d.render_node == Some(b.primary_gpu))
            .map(|d| d.drm.allocator().clone())
            .ok_or_else(|| anyhow!("it can't render and the primary GPU is missing"))?,
    };
    let exporter = GbmFramebufferExporter::new(gbm.clone(), render_node);

    let mut renderer = b
        .gpus
        .single_renderer(&render_node.unwrap_or(b.primary_gpu))
        .map_err(|e| anyhow!("no renderer for it: {e:?}"))?;
    let render_formats: FormatSet = renderer
        .as_mut()
        .egl_context()
        .dmabuf_render_formats()
        .iter()
        // Buffers shared across GPUs must be linear.
        .filter(|f| render_node.is_some() || f.modifier == Modifier::Linear)
        .copied()
        .collect();
    drop(renderer);

    let drm = DrmOutputManager::new(
        drm,
        allocator,
        exporter,
        Some(gbm),
        COLOR_FORMATS,
        render_formats,
    );
    let token = handle
        .insert_source(notifier, move |event, metadata, state| match event {
            DrmEvent::VBlank(crtc) => on_vblank(state, node, crtc, metadata),
            DrmEvent::Error(err) => warn!("{node}: {err}"),
        })
        .map_err(|e| anyhow!("cannot listen to it: {e}"))?;

    info!("using GPU {}", path.display());
    b.devices.insert(
        node,
        Device {
            drm,
            scanner: DrmScanner::new(),
            render_node,
            surfaces: HashMap::new(),
            token,
        },
    );
    Ok(())
}

/// Re-reads which monitors a GPU has. Whether anything changed.
fn rescan(state: &mut State, node: DrmNode) -> bool {
    let Some(dev) = udev(state).and_then(|b| b.devices.get_mut(&node)) else {
        return false;
    };
    match dev.scanner.scan_connectors(dev.drm.device()) {
        Ok(result) => result.iter().next().is_some(),
        Err(err) => {
            warn!("{node}: cannot read its connectors: {err}");
            false
        }
    }
}

fn device_removed(state: &mut State, node: DrmNode) {
    let handle = state.meow.loop_handle.clone();
    let Some(b) = udev(state) else {
        return;
    };
    let Some(dev) = b.devices.remove(&node) else {
        return;
    };
    info!("GPU {node} removed");
    handle.remove(dev.token);
    if let Some(render_node) = dev.render_node {
        b.gpus.as_mut().remove_node(&render_node);
    }
    let removed: Vec<(Output, Option<GlobalId>)> = dev
        .surfaces
        .into_values()
        .map(|s| (s.output, s.global))
        .collect();
    for (output, global) in removed {
        output_gone(&mut state.meow, &output, global);
    }
    apply_outputs(state);
}

fn on_udev_event(state: &mut State, event: UdevEvent) {
    match event {
        UdevEvent::Added { device_id, path } => {
            let Ok(node) = DrmNode::from_dev_id(device_id) else {
                return;
            };
            match device_added(state, node, &path) {
                Ok(()) => {
                    rescan(state, node);
                    apply_outputs(state);
                }
                Err(err) => warn!("skipping GPU {}: {err:#}", path.display()),
            }
        }
        UdevEvent::Changed { device_id } => {
            // A monitor was plugged or unplugged.
            if let Ok(node) = DrmNode::from_dev_id(device_id)
                && udev(state).is_some_and(|b| b.session.is_active())
                && rescan(state, node)
            {
                apply_outputs(state);
            }
        }
        UdevEvent::Removed { device_id } => {
            if let Ok(node) = DrmNode::from_dev_id(device_id) {
                device_removed(state, node);
            }
        }
    }
}

/// A connected monitor, before deciding what to do with it.
struct Connected {
    node: DrmNode,
    info: connector::Info,
    crtc: crtc::Handle,
    monitor: Monitor,
}

/// What an enabled monitor should look like.
struct Plan {
    /// Index into the connected monitors.
    index: usize,
    mode: control::Mode,
    transform: Transform,
    scale: f64,
    size: Size<i32, Logical>,
    position: Option<Point<i32, Logical>>,
    /// The mode is the config's own (modeline or `custom_mode`).
    custom: bool,
}

/// Brings the monitors in line with the config and what is connected:
/// picks the profile, turns monitors on and off, and sets modes, scales,
/// transforms and positions. Only a changed mode causes a modeset.
pub fn apply_outputs(state: &mut State) {
    {
        let State { backend, meow } = &mut *state;
        let Backend::Udev(b) = backend else {
            return;
        };
        let b = &mut **b;
        if !b.session.is_active() {
            // Done again when the session comes back.
            return;
        }

        let connected = connected_monitors(b);
        let config = &meow.config;
        let ids: Vec<ConfigOutputId<'_>> = connected
            .iter()
            .map(|c| ConfigOutputId {
                connector: &c.monitor.connector,
                description: c.monitor.description.as_deref().unwrap_or(""),
            })
            .collect();
        let profile = config.profile_for(&ids);
        let profile_name = profile.map(|p| p.name.clone());
        if profile_name != b.profile {
            match &profile_name {
                Some(name) => info!("using monitor profile {name}"),
                None if b.profile.is_some() => info!("no monitor profile matches"),
                None => {}
            }
            b.profile = profile_name;
        }
        let settings: Vec<OutputSettings> = ids
            .iter()
            .map(|id| {
                meow.output_overrides
                    .get(id.connector)
                    .cloned()
                    .unwrap_or_else(|| config.output_settings(*id, profile))
            })
            .collect();
        meow.output_management.dirty = true;
        let enabled = enabled_monitors(
            &connected,
            &settings,
            b.lid_closed,
            config.outputs.lid_close,
        );

        // Mirrors show the monitor they copy, if it is on and has a desktop
        // of its own; otherwise they get one too.
        let mirror_of: Vec<Option<String>> = (0..connected.len())
            .map(|i| {
                let name = settings[i].mirror.as_ref().filter(|_| enabled[i])?;
                let source = ids.iter().enumerate().position(|(j, id)| {
                    j != i
                        && enabled[j]
                        && settings[j].mirror.is_none()
                        && meowm_config::name_matches(name, *id)
                });
                match source {
                    Some(j) => Some(connected[j].monitor.connector.clone()),
                    None => {
                        warn!(
                            "{}: can't mirror {name}, which isn't on (or mirrors too)",
                            connected[i].monitor.connector
                        );
                        None
                    }
                }
            })
            .collect();

        let plans: Vec<Plan> = connected
            .iter()
            .enumerate()
            .filter(|(i, _)| enabled[*i])
            .filter_map(|(i, c)| plan(i, c, &settings[i]))
            .collect();
        let is_desktop = |p: &&Plan| mirror_of[p.index].is_none();
        let mut arranged = arrange(
            &plans
                .iter()
                .filter(is_desktop)
                .map(|p| (p.size, p.position))
                .collect::<Vec<_>>(),
            config.outputs.auto_arrange,
        )
        .into_iter();
        let positions: Vec<Point<i32, Logical>> = plans
            .iter()
            .map(|p| {
                if is_desktop(&p) {
                    arranged.next().unwrap_or_default()
                } else {
                    Point::default()
                }
            })
            .collect();
        let placed: Vec<(String, Rect)> = plans
            .iter()
            .zip(&positions)
            .filter(|(p, _)| is_desktop(p))
            .map(|(p, pos)| {
                (
                    connected[p.index].monitor.connector.clone(),
                    Rect::new(*pos, p.size),
                )
            })
            .collect();
        for problem in check_arrangement(&placed) {
            warn!("{problem}");
        }

        // Turn off what's no longer wanted.
        // A monitor that turns into a mirror or back starts over.
        let wanted: Vec<(DrmNode, connector::Handle, crtc::Handle, bool)> = plans
            .iter()
            .map(|p| {
                let c = &connected[p.index];
                (
                    c.node,
                    c.info.handle(),
                    c.crtc,
                    mirror_of[p.index].is_some(),
                )
            })
            .collect();
        let mut removed = Vec::new();
        for (&node, dev) in &mut b.devices {
            let before = dev.surfaces.len();
            dev.surfaces.retain(|conn, s| {
                let keep = wanted.contains(&(node, *conn, s.crtc, s.mirror.is_some()));
                if !keep {
                    removed.push((s.output.clone(), s.global.clone()));
                }
                keep
            });
            if dev.surfaces.len() != before {
                // Outputs that are left may get their best buffers back.
                if let Ok(mut renderer) = b
                    .gpus
                    .single_renderer(&dev.render_node.unwrap_or(b.primary_gpu))
                {
                    let _ = dev.drm.try_to_restore_modifiers::<_, MeowElement<_>>(
                        &mut renderer,
                        &DrmOutputRenderElements::default(),
                    );
                }
            }
        }
        for (output, global) in removed {
            info!("{}: off", output.name());
            output_gone(meow, &output, global);
        }

        // Update the rest and turn on the new ones.
        for (plan, position) in plans.iter().zip(positions) {
            let c = &connected[plan.index];
            let s = &settings[plan.index];
            let dev = b.devices.get_mut(&c.node).expect("listed above");
            let conn = c.info.handle();
            let render_node = dev.render_node.unwrap_or(b.primary_gpu);

            let output = if let Some(surface) = dev.surfaces.get_mut(&conn) {
                if surface.mode != plan.mode {
                    let result = b
                        .gpus
                        .single_renderer(&render_node)
                        .map_err(|e| format!("{e:?}"))
                        .and_then(|mut r| {
                            surface
                                .drm_output
                                .use_mode::<_, MeowElement<_>>(
                                    plan.mode,
                                    &mut r,
                                    &DrmOutputRenderElements::default(),
                                )
                                .map_err(|e| format!("{e:?}"))
                        });
                    match result {
                        Ok(()) => surface.mode = plan.mode,
                        Err(err) => warn!("{}: cannot change the mode: {err}", c.monitor.connector),
                    }
                }
                surface.vrr = s.vrr;
                surface.background = s.background;
                surface.mirror = mirror_of[plan.index].clone();
                crate::wallpaper::set_look(&surface.output, look(s));
                surface.frame_duration = frame_duration(&surface.mode);
                let output = surface.output.clone();
                set_output_state(&output, &surface.mode, plan, position);
                if surface.mirror.is_some() {
                    queue(surface);
                    continue;
                }
                meow.output_resized(&output);
                output
            } else {
                let mirror = mirror_of[plan.index].clone();
                let is_mirror = mirror.is_some();
                let Some(output) = enable(meow, b, c, s, plan, position, mirror) else {
                    continue;
                };
                if is_mirror {
                    continue;
                }
                output
            };
            meow.layout.set_monitor_layout(&output.name(), s.layout);
        }

        if !b.started {
            b.started = true;
            if let Some(name) = &meow.config.outputs.focus_at_startup
                && !meow.layout.focus_monitor_named(name)
            {
                warn!("focus_at_startup: no monitor called {name}");
            }
            if let Some(mon) = meow.layout.active_monitor() {
                center_pointer(meow, mon.geometry);
            }
        }
        // Keep the pointer on a monitor.
        if let Some(pointer) = meow.seat.get_pointer()
            && meow.layout.monitor_at(pointer.current_location()).is_none()
            && let Some(mon) = meow.layout.active_monitor()
        {
            center_pointer(meow, mon.geometry);
        }
    }
    state.layout_changed();
}

/// Every connected monitor, on or off, for output-management clients.
pub fn heads(b: &UdevBackend, meow: &Meow) -> Vec<crate::output_management::Head> {
    let connected = connected_monitors(b);
    let ids: Vec<ConfigOutputId<'_>> = connected
        .iter()
        .map(|c| ConfigOutputId {
            connector: &c.monitor.connector,
            description: c.monitor.description.as_deref().unwrap_or(""),
        })
        .collect();
    let profile = meow.config.profile_for(&ids);
    connected
        .iter()
        .zip(&ids)
        .map(|(c, id)| {
            let surface = b
                .devices
                .get(&c.node)
                .and_then(|d| d.surfaces.get(&c.info.handle()));
            let current = surface.map(|s| {
                let location = s.output.current_location();
                crate::output_management::HeadState {
                    mode: c.info.modes().iter().position(|m| *m == s.mode),
                    position: (location.x, location.y),
                    transform: s.output.current_transform(),
                    scale: s.output.current_scale().fractional_scale(),
                    vrr: s.drm_output.with_compositor(|c| c.vrr_enabled()),
                }
            });
            let m = &c.monitor;
            crate::output_management::Head {
                name: m.connector.clone(),
                description: m.description.clone().unwrap_or_else(|| m.connector.clone()),
                make: m.make.clone().unwrap_or_else(|| "Unknown".into()),
                model: m.model.clone().unwrap_or_else(|| "Unknown".into()),
                serial: m.serial.clone().unwrap_or_default(),
                size_mm: (
                    i32::try_from(m.size_mm.0).unwrap_or(0),
                    i32::try_from(m.size_mm.1).unwrap_or(0),
                ),
                modes: drm_info::mode_infos(&c.info),
                current,
                settings: meow
                    .output_overrides
                    .get(&m.connector)
                    .cloned()
                    .unwrap_or_else(|| meow.config.output_settings(*id, profile)),
            }
        })
        .collect()
}

/// Every connected desktop monitor, sorted by connector name.
fn connected_monitors(b: &UdevBackend) -> Vec<Connected> {
    let mut connected: Vec<Connected> = b
        .devices
        .iter()
        .flat_map(|(&node, dev)| {
            dev.scanner
                .crtcs()
                .filter(|(info, _)| info.state() == connector::State::Connected)
                .filter(|(info, _)| !is_non_desktop(dev.drm.device(), info.handle()))
                .map(move |(info, crtc)| Connected {
                    node,
                    info: info.clone(),
                    crtc,
                    monitor: Monitor::read(dev.drm.device(), info),
                })
        })
        .collect();
    // The laptop panel first: monitors without a position are lined up
    // after it, so a docked laptop has its external monitors to its right.
    connected.sort_by(|a, b| {
        (!a.monitor.internal, &a.monitor.connector)
            .cmp(&(!b.monitor.internal, &b.monitor.connector))
    });
    connected
}

/// VR headsets and the like, which aren't for the desktop.
fn is_non_desktop(device: &DrmDevice, conn: connector::Handle) -> bool {
    let Ok(props) = device.get_properties(conn) else {
        return false;
    };
    props
        .into_iter()
        .filter_map(|(handle, value)| Some((device.get_property(handle).ok()?, value)))
        .find(|(info, _)| info.name().to_str() == Ok("non-desktop"))
        .and_then(|(info, value)| info.value_type().convert_value(value).as_boolean())
        .unwrap_or(false)
}

/// Which monitors are on: those the config enables, minus the laptop
/// panel while the lid is closed (if another monitor is on). At least one
/// stays on, whatever the config says.
fn enabled_monitors(
    connected: &[Connected],
    settings: &[OutputSettings],
    lid_closed: bool,
    lid_close: LidClose,
) -> Vec<bool> {
    let mut enabled: Vec<bool> = settings.iter().map(|s| s.enabled).collect();
    if lid_closed && lid_close == LidClose::DisableInternal {
        let external_on = connected
            .iter()
            .zip(&enabled)
            .any(|(c, on)| *on && !c.monitor.internal);
        if external_on {
            for (c, on) in connected.iter().zip(&mut enabled) {
                if c.monitor.internal {
                    *on = false;
                }
            }
        }
    }
    if !connected.is_empty() && !enabled.contains(&true) {
        warn!(
            "every monitor is disabled; keeping {} on",
            connected[0].monitor.connector
        );
        enabled[0] = true;
    }
    enabled
}

/// Picks the mode, transform and scale for a monitor.
fn plan(index: usize, c: &Connected, s: &OutputSettings) -> Option<Plan> {
    let modes = drm_info::mode_infos(&c.info);
    if modes.is_empty() {
        warn!("{} reports no modes", c.monitor.connector);
        return None;
    }
    let mode = match &s.custom {
        Some(custom) => drm_mode(custom),
        None => {
            let mode_index = s.mode.pick(&modes).unwrap_or_else(|| {
                warn!(
                    "{}: mode {} isn't available; using the preferred one \
                     (custom_mode = true sets it anyway)",
                    c.monitor.connector, s.mode
                );
                ModeSpec::Preferred.pick(&modes).unwrap_or(0)
            });
            c.info.modes()[mode_index]
        }
    };
    let (w, h) = mode.size();
    let pixels = Size::<i32, Logical>::from((i32::from(w), i32::from(h)));
    let transform = transform(s.transform);
    let (mm_w, mm_h) = c.monitor.size_mm;
    let scale = s.scale.unwrap_or_else(|| {
        guess_scale(
            pixels,
            (
                i32::try_from(mm_w).unwrap_or(0),
                i32::try_from(mm_h).unwrap_or(0),
            )
                .into(),
        )
    });
    let size = transform
        .transform_size(Size::<i32, Physical>::from((i32::from(w), i32::from(h))))
        .to_f64()
        .to_logical(scale)
        .to_i32_round();
    Some(Plan {
        index,
        mode,
        transform,
        scale,
        size,
        position: s.position.map(|[x, y]| (x, y).into()),
        custom: s.custom.is_some(),
    })
}

fn transform(t: meowm_config::Transform) -> Transform {
    use meowm_config::Transform as T;
    match t {
        T::Normal => Transform::Normal,
        T::Rotate90 => Transform::_90,
        T::Rotate180 => Transform::_180,
        T::Rotate270 => Transform::_270,
        T::Flipped => Transform::Flipped,
        T::Flipped90 => Transform::Flipped90,
        T::Flipped180 => Transform::Flipped180,
        T::Flipped270 => Transform::Flipped270,
    }
}

fn wl_mode(mode: &control::Mode) -> Mode {
    let (w, h) = mode.size();
    Mode {
        size: (i32::from(w), i32::from(h)).into(),
        refresh: i32::try_from(drm_info::refresh_mhz(mode)).unwrap_or(60_000),
    }
}

fn frame_duration(mode: &control::Mode) -> Duration {
    let mhz = drm_info::refresh_mhz(mode).max(1);
    Duration::from_nanos(1_000_000_000_000 / u64::from(mhz))
}

fn set_output_state(
    output: &Output,
    mode: &control::Mode,
    plan: &Plan,
    position: Point<i32, Logical>,
) {
    let mode = wl_mode(mode);
    output.add_mode(mode);
    output.change_current_state(
        Some(mode),
        Some(plan.transform),
        Some(Scale::Fractional(plan.scale)),
        Some(position),
    );
}

/// Turns a monitor on.
fn enable(
    meow: &mut Meow,
    b: &mut UdevBackend,
    c: &Connected,
    s: &OutputSettings,
    plan: &Plan,
    position: Point<i32, Logical>,
    mirror: Option<String>,
) -> Option<Output> {
    let dev = b.devices.get_mut(&c.node)?;
    let conn = c.info.handle();
    let mon = &c.monitor;
    let unknown = || "Unknown".to_owned();
    let output = Output::new(
        mon.connector.clone(),
        PhysicalProperties {
            size: (
                i32::try_from(mon.size_mm.0).unwrap_or(0),
                i32::try_from(mon.size_mm.1).unwrap_or(0),
            )
                .into(),
            subpixel: c.info.subpixel().into(),
            make: mon.make.clone().unwrap_or_else(unknown),
            model: mon.model.clone().unwrap_or_else(unknown),
        },
    );
    if let Some(description) = &mon.description {
        output
            .user_data()
            .insert_if_missing(|| OutputDescription(description.clone()));
    }
    output.user_data().insert_if_missing(|| UdevOutputId {
        node: c.node,
        connector: conn,
    });
    // The preferred mode is what the monitor says, whatever is in use.
    if let Some(preferred) = c
        .info
        .modes()
        .iter()
        .find(|m| m.mode_type().contains(control::ModeTypeFlags::PREFERRED))
    {
        output.set_preferred(wl_mode(preferred));
    }
    set_output_state(&output, &plan.mode, plan, position);

    let render_node = dev.render_node.unwrap_or(b.primary_gpu);
    let mut renderer = match b.gpus.single_renderer(&render_node) {
        Ok(r) => r,
        Err(err) => {
            warn!("{}: no renderer: {err:?}", mon.connector);
            return None;
        }
    };
    let mut mode = plan.mode;
    let drm_output = loop {
        match dev.drm.initialize_output::<_, MeowElement<_>>(
            c.crtc,
            mode,
            &[conn],
            &output,
            None,
            &mut renderer,
            &DrmOutputRenderElements::default(),
        ) {
            Ok(o) => break o,
            Err(err) if plan.custom && mode == plan.mode => {
                let preferred = preferred_mode(&c.info)?;
                warn!(
                    "{}: the custom mode doesn't work ({err:?}); using the preferred one",
                    mon.connector
                );
                mode = preferred;
                set_output_state(&output, &mode, plan, position);
            }
            Err(err) => {
                warn!("{}: cannot turn it on: {err:?}", mon.connector);
                return None;
            }
        }
    };
    drop(renderer);

    let vrr_support = drm_output
        .with_compositor(|c| c.vrr_supported(conn))
        .unwrap_or(VrrSupport::NotSupported);
    if s.vrr != Vrr::Off && vrr_support == VrrSupport::NotSupported {
        info!("{}: variable refresh rate isn't supported", mon.connector);
    }
    let dmabuf_feedback = drm_output.with_compositor(|compositor| {
        surface_feedback(
            b.primary_gpu,
            dev.render_node,
            c.node,
            &mut b.gpus,
            compositor.surface(),
            meow.config.outputs.overlay_planes,
        )
    });

    crate::wallpaper::set_look(&output, look(s));
    if meow.night_light.current != meowm_config::NEUTRAL_TEMPERATURE {
        set_crtc_gamma(dev.drm.device(), c.crtc, &output, meow.night_light.current);
    }
    // Mirrors aren't monitors to clients: nothing can be put on them.
    let global = mirror
        .is_none()
        .then(|| output.create_global::<State>(&meow.display_handle));
    let is_mirror = mirror.is_some();
    dev.surfaces.insert(
        conn,
        Surface {
            output: output.clone(),
            drm_output,
            crtc: c.crtc,
            mode,
            vrr: s.vrr,
            vrr_support,
            background: s.background,
            redraw: RedrawState::Queued,
            frame_duration: frame_duration(&mode),
            last_vblank: None,
            stats: FrameStats::default(),
            failures: 0,
            global,
            mirror,
            dmabuf_feedback,
        },
    );
    let mode = wl_mode(&mode);
    info!(
        "{}{}: {}x{}@{:.3} scale {} at {},{}",
        mon.connector,
        mon.description
            .as_deref()
            .map(|d| format!(" ({d})"))
            .unwrap_or_default(),
        mode.size.w,
        mode.size.h,
        f64::from(mode.refresh) / 1000.0,
        plan.scale,
        position.x,
        position.y,
    );
    if is_mirror {
        info!("{}: mirroring", mon.connector);
    } else {
        meow.add_output(output.clone());
    }
    Some(output)
}

/// Removes an output from the layout and withdraws its global. The
/// global goes away for good a bit later, so clients binding it right now
/// don't fail.
fn output_gone(meow: &mut Meow, output: &Output, global: Option<GlobalId>) {
    let Some(global) = global else {
        return; // A mirror: never added.
    };
    meow.remove_output(output);
    meow.display_handle.disable_global::<State>(global.clone());
    let _ = meow.loop_handle.insert_source(
        Timer::from_duration(Duration::from_secs(10)),
        move |_, _, state| {
            state
                .meow
                .display_handle
                .remove_global::<State>(global.clone());
            TimeoutAction::Drop
        },
    );
}

fn center_pointer(meow: &Meow, area: Rect) {
    if let Some(pointer) = meow.seat.get_pointer() {
        let center = Point::from((
            f64::from(area.loc.x) + f64::from(area.size.w) / 2.0,
            f64::from(area.loc.y) + f64::from(area.size.h) / 2.0,
        ));
        pointer.set_location(center);
    }
}

fn surface_feedback(
    primary_gpu: DrmNode,
    render_node: Option<DrmNode>,
    scanout_node: DrmNode,
    gpus: &mut GpuManager<GbmGles>,
    surface: &DrmSurface,
    overlay_planes: bool,
) -> Option<SurfaceFeedback> {
    let primary_formats = gpus.single_renderer(&primary_gpu).ok()?.dmabuf_formats();
    let render_formats = match render_node {
        Some(node) => gpus.single_renderer(&node).ok()?.dmabuf_formats(),
        None => FormatSet::default(),
    };
    let all_render_formats: FormatSet = primary_formats
        .iter()
        .chain(render_formats.iter())
        .copied()
        .collect();
    // Only offer scanout formats the GPU can also draw, so there is always
    // a fallback when a buffer can't be shown directly.
    let overlays = if overlay_planes {
        surface.planes().overlay.clone()
    } else {
        Vec::new()
    };
    let scanout_formats: FormatSet = surface
        .plane_info()
        .formats
        .iter()
        .copied()
        .chain(overlays.into_iter().flat_map(|p| p.formats))
        .collect::<FormatSet>()
        .intersection(&all_render_formats)
        .copied()
        .collect();

    let builder = DmabufFeedbackBuilder::new(primary_gpu.dev_id(), primary_formats);
    let render = match render_node {
        Some(node) => builder
            .clone()
            .add_preference_tranche(node.dev_id(), None, render_formats.clone())
            .build()
            .ok()?,
        None => builder.clone().build().ok()?,
    };
    let scanout = builder
        .add_preference_tranche(
            surface.device_fd().dev_id().ok()?,
            Some(zwp_linux_dmabuf_feedback_v1::TrancheFlags::Scanout),
            scanout_formats,
        )
        .add_preference_tranche(scanout_node.dev_id(), None, render_formats)
        .build()
        .ok()?;
    Some(SurfaceFeedback { render, scanout })
}

/// Draws every output that has a redraw queued. Runs after each event loop
/// dispatch.
pub fn redraw_queued(state: &mut State) {
    let Some(b) = udev(state) else {
        return;
    };
    if !b.session.is_active() {
        return;
    }
    let queued: Vec<Output> = b
        .devices
        .values()
        .flat_map(|d| d.surfaces.values())
        .filter(|s| matches!(s.redraw, RedrawState::Queued))
        .map(|s| s.output.clone())
        .collect();
    for output in queued {
        render(state, &output);
    }
}

fn render(state: &mut State, output: &Output) {
    let Some(id) = output.user_data().get::<UdevOutputId>().copied() else {
        return;
    };
    let (states, damaged, mirror) = {
        let State { backend, meow } = &mut *state;
        let Backend::Udev(b) = backend else {
            return;
        };
        let b = &mut **b;
        let Some(dev) = b.devices.get_mut(&id.node) else {
            return;
        };
        let Some(surface) = dev.surfaces.get_mut(&id.connector) else {
            return;
        };
        if b.monitors_off {
            surface.redraw = RedrawState::Idle;
            return;
        }

        // Variable refresh rate, if wanted right now.
        let fullscreen = meow
            .layout
            .monitor(&output.name())
            .is_some_and(|m| m.active_workspace().visible().iter().any(|t| t.fullscreen));
        let want_vrr = match surface.vrr {
            Vrr::Off => false,
            Vrr::On => surface.vrr_support != VrrSupport::NotSupported,
            // Toggling it must not cost a modeset each time.
            Vrr::Fullscreen => fullscreen && surface.vrr_support == VrrSupport::Supported,
        };
        surface.drm_output.with_compositor(|c| {
            if c.vrr_enabled() != want_vrr
                && let Err(err) = c.use_vrr(want_vrr)
            {
                warn!(
                    "{}: cannot change variable refresh rate: {err}",
                    output.name()
                );
            }
        });

        let render_node = dev.render_node.unwrap_or(b.primary_gpu);
        let renderer = if render_node == b.primary_gpu {
            b.gpus.single_renderer(&render_node)
        } else {
            let format = surface.drm_output.format();
            b.gpus.renderer(&b.primary_gpu, &render_node, format)
        };
        let mut renderer = match renderer {
            Ok(r) => r,
            Err(err) => {
                warn!("{}: no renderer: {err:?}", output.name());
                surface.redraw = RedrawState::Idle;
                return;
            }
        };

        // Overlay planes make games flicker on some GPUs (AMD's cursor is
        // drawn with the plane under it, and frames the driver rejects fall
        // back to drawing, so the picture keeps switching between the two).
        // Showing a fullscreen window's buffer on the primary plane is off
        // too: on AMD the switch to it, as a fullscreen game regained focus,
        // has frozen the whole machine with nothing in the logs.
        let mut flags = FrameFlags::DEFAULT;
        if !meow.config.outputs.overlay_planes {
            flags &= !FrameFlags::ALLOW_OVERLAY_PLANE_SCANOUT;
        }
        if !meow.config.outputs.fullscreen_scanout {
            flags &= !(FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT
                | FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT_ANY);
        }
        let started = Instant::now();
        let mirror = surface.mirror.is_some();
        let result = if let Some(source) = &surface.mirror {
            // Black around the picture, and while the source is missing.
            let elements = match meow.output_by_name(source).cloned() {
                Some(source) => mirror_elements(meow, &mut renderer, &source, output),
                None => Vec::new(),
            };
            surface
                .drm_output
                .render_frame(&mut renderer, &elements, [0.0, 0.0, 0.0, 1.0], flags)
                .map(|r| (r.states, r.is_empty))
        } else {
            let elements = meow.render_elements(&mut renderer, output, true);
            let clear = surface
                .background
                .unwrap_or(meow.config.decoration.background)
                .premultiplied();
            surface
                .drm_output
                .render_frame(&mut renderer, &elements, clear, flags)
                .map(|r| (r.states, r.is_empty))
        };
        surface.stats.render_max = surface.stats.render_max.max(started.elapsed());
        match result {
            Ok((states, is_empty)) => {
                if is_empty {
                    surface.stats.empty += 1;
                }
                surface.stats.report(output);
                // `failures` goes back to 0 once the frame is shown too.
                (states, !is_empty, mirror)
            }
            Err(err) => {
                surface.failures = surface.failures.saturating_add(1);
                // After a VT switch the hardware may be in a state another
                // program left it in: start from a clean slate.
                let test_failed = matches!(
                    err,
                    RenderFrameError::PrepareFrame(FrameError::DrmError(DrmError::TestFailed(_)))
                );
                warn!("{}: cannot draw: {err:?}", output.name());
                if test_failed && surface.failures < 3 {
                    if let Err(err) = dev.drm.device_mut().reset_state() {
                        warn!("{}: cannot reset the display state: {err}", output.name());
                    }
                    surface.redraw = RedrawState::Queued;
                    // Queued outputs draw after a dispatch: make sure one
                    // comes even if nothing else happens.
                    meow.loop_handle.insert_idle(|_| {});
                } else {
                    surface.redraw = RedrawState::Idle;
                }
                return;
            }
        }
    };

    // A mirror's frame belongs to its source: windows get their frame
    // callbacks and feedback from that one.
    if !mirror {
        state.post_render(output, &states);
        send_dmabuf_feedback(state, output, &id, &states);
    }

    if damaged {
        let feedback = (!mirror).then(|| {
            state.screencopy_damaged(output);
            state.take_presentation_feedback(output, &states)
        });
        let Some(surface) = udev(state).and_then(|b| b.surface_mut(output)) else {
            return;
        };
        match surface.drm_output.queue_frame(feedback) {
            Ok(()) => {
                surface.failures = 0;
                surface.stats.queued_at = Some(Instant::now());
                surface.redraw = RedrawState::WaitingForVBlank {
                    redraw_needed: false,
                }
            }
            Err(err) => {
                warn!("{}: cannot show the frame: {err:?}", output.name());
                surface.failures = surface.failures.saturating_add(1);
                // Back from another VT, the monitors may still be set up the
                // way that VT left them, and every commit fails its test.
                // Start from a clean slate, as when drawing fails.
                let retry = matches!(err, FrameError::DrmError(DrmError::TestFailed(_)))
                    && surface.failures < 3;
                surface.redraw = if retry {
                    RedrawState::Queued
                } else {
                    RedrawState::Idle
                };
                if retry {
                    if let Some(dev) = udev(state).and_then(|b| b.devices.get_mut(&id.node))
                        && let Err(err) = dev.drm.device_mut().reset_state()
                    {
                        warn!("{}: cannot reset the display state: {err}", output.name());
                    }
                    state.meow.loop_handle.insert_idle(|_| {});
                }
                // No new frame for animations below: retrying a failing
                // commit on every frame floods the log.
                return;
            }
        }
    } else {
        if let Some(surface) = udev(state).and_then(|b| b.surface_mut(output)) {
            surface.failures = 0;
        }
        wait_for_estimated_vblank(state, output);
    }

    let scale = output.current_scale().fractional_scale();
    let now = state.meow.now();
    if state.meow.cursor_is_animated(scale) || state.meow.is_animating(output, now) {
        state.queue_redraw(output);
    }
}

fn send_dmabuf_feedback(
    state: &State,
    output: &Output,
    id: &UdevOutputId,
    states: &smithay::backend::renderer::element::RenderElementStates,
) {
    let State { backend, meow } = state;
    let Backend::Udev(b) = backend else {
        return;
    };
    let Some(feedback) = b
        .devices
        .get(&id.node)
        .and_then(|d| d.surfaces.get(&id.connector))
        .and_then(|s| s.dmabuf_feedback.as_ref())
    else {
        return;
    };
    let select = |surface: &WlSurface, _: &_| {
        select_dmabuf_feedback(surface, states, &feedback.render, &feedback.scanout)
    };
    for window in meow.visible_windows(output) {
        window.send_dmabuf_feedback(output, surface_primary_scanout_output, select);
    }
    for layer in layer_map_for_output(output).layers() {
        layer.send_dmabuf_feedback(output, surface_primary_scanout_output, select);
    }
}

/// Nothing changed, so no frame went out and no vblank will come. Wait as
/// long as one would have taken before drawing again.
fn wait_for_estimated_vblank(state: &mut State, output: &Output) {
    let now: Duration = state.meow.clock.now().into();
    let handle = state.meow.loop_handle.clone();
    let Some(surface) = udev(state).and_then(|b| b.surface_mut(output)) else {
        return;
    };
    let period = surface.frame_duration;
    let delay = match surface.last_vblank {
        Some(last) if last <= now && !period.is_zero() => {
            let since = now - last;
            let frames = since.as_nanos() / period.as_nanos() + 1;
            let next = last + period * u32::try_from(frames).unwrap_or(1);
            next - now
        }
        _ => period,
    };
    let target = output.clone();
    let token = handle.insert_source(Timer::from_duration(delay), move |_, _, state| {
        if let Some(surface) = udev(state).and_then(|b| b.surface_mut(&target)) {
            surface.redraw = match std::mem::replace(&mut surface.redraw, RedrawState::Idle) {
                RedrawState::WaitingForEstimatedVBlankAndQueued(_) => RedrawState::Queued,
                RedrawState::WaitingForEstimatedVBlank(_) => RedrawState::Idle,
                other => other,
            };
        }
        TimeoutAction::Drop
    });
    surface.redraw = match token {
        Ok(token) => RedrawState::WaitingForEstimatedVBlank(token),
        Err(_) => RedrawState::Idle,
    };
}

fn on_vblank(
    state: &mut State,
    node: DrmNode,
    crtc: crtc::Handle,
    metadata: &mut Option<DrmEventMetadata>,
) {
    let now: Duration = state.meow.clock.now().into();
    let Some(surface) = udev(state)
        .and_then(|b| b.devices.get_mut(&node))
        .and_then(|d| d.surfaces.values_mut().find(|s| s.crtc == crtc))
    else {
        return;
    };

    let hw_time = metadata.as_ref().and_then(|m| match m.time {
        DrmEventTime::Monotonic(t) if !t.is_zero() => Some(t),
        _ => None,
    });
    let (time, kind) = match hw_time {
        Some(t) => (
            t,
            wp_presentation_feedback::Kind::Vsync
                | wp_presentation_feedback::Kind::HwClock
                | wp_presentation_feedback::Kind::HwCompletion,
        ),
        None => (now, wp_presentation_feedback::Kind::Vsync),
    };
    let sequence = metadata.as_ref().map_or(0, |m| m.sequence);
    surface.last_vblank = Some(time);
    if let Some(queued) = surface.stats.queued_at.take() {
        let flip = queued.elapsed();
        surface.stats.frames += 1;
        surface.stats.flip_sum += flip;
        surface.stats.flip_max = surface.stats.flip_max.max(flip);
    }
    surface.stats.report(&surface.output);

    match surface.drm_output.frame_submitted() {
        Ok(Some(Some(mut feedback))) => {
            let refresh = if surface.drm_output.with_compositor(|c| c.vrr_enabled()) {
                Refresh::variable(surface.frame_duration)
            } else {
                Refresh::fixed(surface.frame_duration)
            };
            feedback.presented::<_, Monotonic>(time, refresh, u64::from(sequence), kind);
        }
        Ok(_) => {}
        Err(err) => warn!("{}: frame not shown: {err:?}", surface.output.name()),
    }

    surface.redraw = match std::mem::replace(&mut surface.redraw, RedrawState::Idle) {
        RedrawState::WaitingForVBlank {
            redraw_needed: true,
        } => RedrawState::Queued,
        RedrawState::WaitingForVBlank {
            redraw_needed: false,
        } => RedrawState::Idle,
        other => other,
    };
}

fn pause_session(state: &mut State) {
    info!("session paused");
    let handle = state.meow.loop_handle.clone();
    let Some(b) = udev(state) else {
        return;
    };
    b.libinput.suspend();
    for dev in b.devices.values_mut() {
        dev.drm.pause();
        for surface in dev.surfaces.values_mut() {
            reset_redraw(&handle, surface);
        }
    }
}

fn activate_session(state: &mut State) {
    info!("session active");
    let handle = state.meow.loop_handle.clone();
    let Some(b) = udev(state) else {
        return;
    };
    if b.libinput.resume().is_err() {
        warn!("cannot resume input devices");
    }
    for (node, dev) in &mut b.devices {
        if let Err(err) = dev.drm.activate(false) {
            warn!("{node}: cannot take the display back: {err}");
        }
        for surface in dev.surfaces.values_mut() {
            reset_redraw(&handle, surface);
            surface.failures = 0;
        }
    }
    // Monitors may have changed while away.
    let nodes: Vec<DrmNode> = b.devices.keys().copied().collect();
    for node in nodes {
        rescan(state, node);
    }
    apply_outputs(state);
    // Whoever had the display meanwhile may have changed the gamma tables.
    crate::backend::apply_night_light(state);
    state.queue_redraw_all();
}

/// Sets every monitor's gamma table for white at `kelvin`.
pub fn set_gamma(b: &mut UdevBackend, kelvin: u32) {
    if !b.session.is_active() {
        // Done when the session comes back.
        return;
    }
    for dev in b.devices.values() {
        for surface in dev.surfaces.values() {
            set_crtc_gamma(dev.drm.device(), surface.crtc, &surface.output, kelvin);
        }
    }
}

fn set_crtc_gamma(drm: &DrmDevice, crtc: crtc::Handle, output: &Output, kelvin: u32) {
    let size = match drm.get_crtc(crtc) {
        Ok(info) => info.gamma_length() as usize,
        Err(err) => {
            debug!("{}: no gamma size: {err}", output.name());
            return;
        }
    };
    if size < 2 {
        debug!("{}: no gamma table, so no night light", output.name());
        return;
    }
    let [r, g, bl] = crate::night_light::gamma_ramp(kelvin, size);
    if let Err(err) = drm.set_gamma(crtc, &r, &g, &bl) {
        warn!("{}: cannot set the night light: {err}", output.name());
    }
}

/// Turns every monitor off (blank, in power saving) or back on.
pub fn set_monitors_powered(state: &mut State, on: bool) {
    let handle = state.meow.loop_handle.clone();
    let Some(b) = udev(state) else {
        return;
    };
    if b.monitors_off != on {
        return;
    }
    b.monitors_off = !on;
    info!("monitors {}", if on { "on" } else { "off" });
    for dev in b.devices.values_mut() {
        for surface in dev.surfaces.values_mut() {
            reset_redraw(&handle, surface);
            surface.drm_output.with_compositor(|c| {
                let result = if on {
                    // The next frame is a full one that turns it on.
                    c.reset_buffers();
                    c.reset_state()
                } else {
                    c.clear()
                };
                if let Err(err) = result {
                    warn!(
                        "cannot turn {} {}: {err}",
                        surface.output.name(),
                        if on { "on" } else { "off" }
                    );
                }
            });
        }
    }
    if on {
        state.queue_redraw_all();
    }
}

fn reset_redraw(handle: &LoopHandle<'static, State>, surface: &mut Surface) {
    match std::mem::replace(&mut surface.redraw, RedrawState::Idle) {
        RedrawState::WaitingForEstimatedVBlank(token)
        | RedrawState::WaitingForEstimatedVBlankAndQueued(token) => handle.remove(token),
        _ => {}
    }
}

fn on_input_event(state: &mut State, event: InputEvent<LibinputInputBackend>) {
    match &event {
        InputEvent::DeviceAdded { device } => {
            let mut device = device.clone();
            configure_input_device(&mut state.meow, &mut device);
            if device.has_capability(DeviceCapability::Keyboard)
                && let Some(keyboard) = state.meow.seat.get_keyboard()
            {
                device.led_update(keyboard.led_state().into());
            }
            if let Some(b) = udev(state) {
                b.input_devices.push(device);
            }
        }
        InputEvent::DeviceRemoved { device } => {
            state.meow.scroll_factors.remove(device.sysname());
            if let Some(b) = udev(state) {
                b.input_devices.retain(|d| d != device);
            }
        }
        InputEvent::SwitchToggle { event }
            if SwitchToggleEvent::switch(event) == Some(Switch::Lid) =>
        {
            let closed = SwitchToggleEvent::state(event) == SwitchState::On;
            if let Some(b) = udev(state)
                && b.lid_closed != closed
            {
                b.lid_closed = closed;
                lid_changed(state, closed);
            }
        }
        _ => {}
    }
    state.process_input_event(event);
}

fn lid_changed(state: &mut State, closed: bool) {
    info!("lid {}", if closed { "closed" } else { "opened" });
    match state.meow.config.outputs.lid_close {
        LidClose::DisableInternal => apply_outputs(state),
        // logind already suspends on its own when no other monitor is
        // connected; this covers the docked case.
        LidClose::Suspend if closed => {
            crate::spawn::spawn(vec!["systemctl".into(), "suspend".into()], &state.meow)
        }
        LidClose::Suspend | LidClose::Ignore => {}
    }
}

/// Applies the config's settings to an input device and remembers its
/// scroll speed.
fn configure_input_device(meow: &mut Meow, device: &mut libinput::Device) {
    let Some(kind) = devices::device_kind(device) else {
        debug!("input device: {}", device.name());
        return;
    };
    let name = device.name().to_owned();
    let settings = meow.config.input.settings_for(kind, &name);
    let report = devices::apply(device, &settings);
    info!("input device: {name} ({kind:?})");
    if !report.unsupported.is_empty() {
        info!("{name}: doesn't support {}", report.unsupported.join(", "));
    }
    if !report.invalid.is_empty() {
        warn!(
            "{name}: rejected the values of {}",
            report.invalid.join(", ")
        );
    }
    meow.scroll_factors.insert(
        device.sysname().to_owned(),
        settings.scroll_factor.unwrap_or(1.0),
    );
}

/// After a config reload: input settings and monitors.
pub fn config_changed(state: &mut State) {
    let Some(b) = udev(state) else {
        return;
    };
    let mut input_devices = b.input_devices.clone();
    for device in &mut input_devices {
        configure_input_device(&mut state.meow, device);
    }
    apply_outputs(state);
}
