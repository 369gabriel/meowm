//! The nested backend: meowm as a window inside another Wayland compositor.

use smithay::{
    backend::{
        allocator::dmabuf::Dmabuf,
        egl::{EGLDevice, ffi},
        renderer::{ImportDma, ImportMemWl, damage::OutputDamageTracker, gles::GlesRenderer},
        winit::{self, WinitEvent, WinitGraphicsBackend},
    },
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        calloop::EventLoop,
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback,
    },
    utils::{Physical, Size, Transform},
    wayland::{
        dmabuf::{DmabufFeedbackBuilder, DmabufGlobal},
        presentation::Refresh,
    },
};

use std::time::Duration;
use tracing::{info, warn};

use super::Backend;
use crate::state::{Meow, State};

pub struct WinitBackend {
    backend: WinitGraphicsBackend<GlesRenderer>,
    output: Output,
    damage_tracker: OutputDamageTracker,
    redraw_queued: bool,
    /// Window size at the last frame; a new size needs a full redraw.
    last_size: Option<Size<i32, Physical>>,
    _dmabuf_global: DmabufGlobal,
}

impl WinitBackend {
    pub fn init(event_loop: &EventLoop<'static, State>, meow: &mut Meow) -> anyhow::Result<Self> {
        let (mut backend, winit_loop) = winit::init::<GlesRenderer>()
            .map_err(|e| anyhow::anyhow!("cannot open a window in the host compositor: {e}"))?;
        backend.window().set_title("meowm");

        let mode = Mode {
            size: backend.window_size(),
            refresh: 60_000,
        };
        let output = Output::new(
            "winit".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "meowm".into(),
                model: "nested".into(),
            },
        );
        output.create_global::<State>(&meow.display_handle);
        output.change_current_state(
            Some(mode),
            // GL renders upside down relative to winit's window.
            Some(Transform::Flipped180),
            Some(Scale::Fractional(nested_scale(
                backend.window().scale_factor(),
            ))),
            Some((0, 0).into()),
        );
        output.set_preferred(mode);
        meow.add_output(output.clone());

        meow.shm_state
            .update_formats(backend.renderer().shm_formats());

        // Hardware-accelerated clients need linux-dmabuf; v4 feedback tells
        // them which GPU we render on.
        let formats = backend.renderer().dmabuf_formats();
        let render_node = EGLDevice::device_for_display(backend.renderer().egl_context().display())
            .and_then(|device| device.try_get_render_node());
        let dmabuf_global = match render_node {
            Ok(Some(node)) => {
                let feedback = DmabufFeedbackBuilder::new(node.dev_id(), formats.clone())
                    .build()
                    .map_err(|e| anyhow::anyhow!("cannot build dmabuf feedback: {e}"))?;
                meow.dmabuf_state
                    .create_global_with_default_feedback::<State>(&meow.display_handle, &feedback)
            }
            _ => {
                warn!("no render node found; dmabuf feedback disabled");
                meow.dmabuf_state
                    .create_global::<State>(&meow.display_handle, formats)
            }
        };

        event_loop
            .handle()
            .insert_source(winit_loop, |event, _, state| on_event(state, event))
            .map_err(|e| anyhow::anyhow!("cannot listen to winit events: {e}"))?;

        info!("running nested in a window");
        let mut this = Self {
            backend,
            output,
            damage_tracker: OutputDamageTracker::from_output(&meow.outputs[0]),
            redraw_queued: false,
            last_size: None,
            _dmabuf_global: dmabuf_global,
        };
        this.queue_redraw_now();
        Ok(this)
    }

    pub fn queue_redraw(&mut self, output: &Output) {
        if *output == self.output {
            self.queue_redraw_now();
        }
    }

    fn queue_redraw_now(&mut self) {
        if !self.redraw_queued {
            self.redraw_queued = true;
            self.backend.window().request_redraw();
        }
    }

    pub fn renderer(&mut self) -> &mut GlesRenderer {
        self.backend.renderer()
    }

    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> bool {
        self.backend.renderer().import_dmabuf(dmabuf, None).is_ok()
    }
}

/// The window's scale, or `MEOWM_WINIT_SCALE` (for trying fractional
/// scales when the host desktop isn't scaled).
fn nested_scale(window: f64) -> f64 {
    std::env::var("MEOWM_WINIT_SCALE")
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|s| (0.25..=4.0).contains(s))
        .unwrap_or(window)
}

fn on_event(state: &mut State, event: WinitEvent) {
    match event {
        WinitEvent::Resized { size, scale_factor } => {
            let Backend::Winit(b) = &mut state.backend else {
                return;
            };
            let mode = Mode {
                size,
                refresh: 60_000,
            };
            b.output.change_current_state(
                Some(mode),
                None,
                Some(Scale::Fractional(nested_scale(scale_factor))),
                None,
            );
            b.output.set_preferred(mode);
            let output = b.output.clone();
            state.meow.output_resized(&output);
            state.layout_changed();
        }
        WinitEvent::Input(event) => state.process_input_event(event),
        WinitEvent::Redraw => render(state),
        WinitEvent::CloseRequested => {
            info!("the nested window was closed");
            state.meow.loop_signal.stop();
        }
        WinitEvent::Focus(_) => {}
    }
}

impl WinitBackend {
    /// The window, as the one monitor.
    pub fn heads(&self) -> Vec<crate::output_management::Head> {
        let o = &self.output;
        let modes: Vec<meowm_config::ModeInfo> = o
            .current_mode()
            .map(|m| meowm_config::ModeInfo {
                width: u16::try_from(m.size.w).unwrap_or(0),
                height: u16::try_from(m.size.h).unwrap_or(0),
                refresh: u32::try_from(m.refresh).unwrap_or(0),
                preferred: true,
            })
            .into_iter()
            .collect();
        let location = o.current_location();
        vec![crate::output_management::Head {
            name: o.name(),
            description: o.description(),
            make: "meowm".into(),
            model: "nested".into(),
            serial: String::new(),
            size_mm: (0, 0),
            current: Some(crate::output_management::HeadState {
                mode: (!modes.is_empty()).then_some(0),
                position: (location.x, location.y),
                transform: o.current_transform(),
                scale: o.current_scale().fractional_scale(),
                vrr: false,
            }),
            modes,
            settings: meowm_config::OutputSettings::from(None),
        }]
    }
}

/// Draws screenshot and screen-sharing frames of the window's output.
pub fn render_screencopies(
    b: &mut WinitBackend,
    meow: &crate::state::Meow,
    copies: Vec<crate::screencopy::PendingCopy>,
) {
    let clear = meow.config.decoration.background.premultiplied();
    let renderer = b.backend.renderer();
    for copy in copies {
        copy.complete(renderer, meow, clear);
    }
}

/// Draws ext-image-copy-capture frames (screen sharing).
pub fn render_captures(
    b: &mut WinitBackend,
    meow: &crate::state::Meow,
    jobs: Vec<crate::image_capture::CaptureJob>,
) {
    let clear = meow.config.decoration.background.premultiplied();
    let renderer = b.backend.renderer();
    for job in jobs {
        job.complete(renderer, meow, clear);
    }
}

fn render(state: &mut State) {
    let Backend::Winit(b) = &mut state.backend else {
        return;
    };
    b.redraw_queued = false;
    let output = b.output.clone();
    let clear = state.meow.config.decoration.background.premultiplied();
    // Age 0 means "redraw everything": after a resize, or if the age is unknown.
    let size = b.backend.window_size();
    let age = if b.last_size.replace(size) != Some(size) {
        0
    } else if make_surface_current(&mut b.backend) {
        b.backend.buffer_age().unwrap_or(0)
    } else {
        0
    };

    let (damage, states) = match b.backend.bind() {
        Ok((renderer, mut fb)) => {
            let elements = state.meow.render_elements(renderer, &output, true);
            match b
                .damage_tracker
                .render_output(renderer, &mut fb, age, &elements, clear)
            {
                Ok(result) => (result.damage.cloned(), result.states),
                Err(err) => {
                    warn!("rendering failed: {err:?}");
                    return;
                }
            }
        }
        Err(err) => {
            warn!("cannot bind the window's buffer: {err}");
            return;
        }
    };

    // Nothing changed: nothing to present.
    let presented = match damage {
        Some(damage) => match b.backend.submit(Some(&damage)) {
            Ok(()) => true,
            Err(err) => {
                warn!("cannot present the frame: {err}");
                false
            }
        },
        None => false,
    };
    // meowm draws its own cursor.
    b.backend.window().set_cursor_visible(false);

    if presented {
        // The host doesn't say when the frame hits the screen: "now" is
        // the best estimate.
        let refresh = output
            .current_mode()
            .map(|m| Refresh::fixed(Duration::from_secs_f64(1000.0 / f64::from(m.refresh))))
            .unwrap_or(Refresh::Unknown);
        state
            .take_presentation_feedback(&output, &states)
            .presented(
                state.meow.clock.now(),
                refresh,
                0,
                wp_presentation_feedback::Kind::Vsync,
            );
    }

    let scale = output.current_scale().fractional_scale();
    state.post_render(&output, &states);
    if presented {
        state.screencopy_damaged(&output);
    }
    let now = state.meow.now();
    if state.meow.cursor_is_animated(scale) || state.meow.is_animating(&output, now) {
        state.queue_redraw(&output);
    }
}

/// Makes the window's EGL surface current so its buffer age can be queried.
/// Smithay only does this once rendering starts, which is too late: queried
/// earlier, the age is unknown and every frame would be redrawn in full.
fn make_surface_current(backend: &mut WinitGraphicsBackend<GlesRenderer>) -> bool {
    let surface = backend.egl_surface().get_surface_handle();
    let context = backend.renderer().egl_context();
    let display = context.display().get_display_handle();
    // SAFETY: the display, surface and context are alive and belong
    // together; the context is only ever used on this thread.
    unsafe {
        ffi::egl::MakeCurrent(**display, surface, surface, context.get_context_handle())
            == ffi::egl::TRUE
    }
}
