//! Where frames go and input comes from.
//!
//! - `winit`: a window inside another compositor, for development.
//! - `udev`: real monitors via DRM/KMS and libinput, on a TTY.

pub mod udev;
pub mod winit;

use smithay::{
    backend::allocator::dmabuf::Dmabuf, input::keyboard::LedState, output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
};

use crate::state::State;

/// Draws pending screenshot and screen-sharing frames of `output`.
pub fn render_screencopies(
    state: &mut State,
    output: &Output,
    copies: Vec<crate::screencopy::PendingCopy>,
) {
    let State { backend, meow } = state;
    match backend {
        Backend::Winit(b) => winit::render_screencopies(b, meow, copies),
        Backend::Udev(b) => udev::render_screencopies(b, meow, output, copies),
    }
}

/// Draws ext-image-copy-capture frames (screen sharing).
pub fn render_captures(state: &mut State, jobs: Vec<crate::image_capture::CaptureJob>) {
    let State { backend, meow } = state;
    match backend {
        Backend::Winit(b) => winit::render_captures(b, meow, jobs),
        Backend::Udev(b) => udev::render_captures(b, meow, jobs),
    }
}

/// Where clients may allocate dmabufs for shared frames, if anywhere
/// (nested in another compositor: nowhere, shared memory only).
pub fn capture_dmabuf_target(state: &mut State) -> Option<crate::image_capture::DmabufTarget> {
    match &mut state.backend {
        Backend::Winit(_) => None,
        Backend::Udev(b) => udev::capture_dmabuf_target(b),
    }
}

/// Sets every monitor's gamma table for the night light's temperature.
/// Nested in another compositor there is none to set.
pub fn apply_night_light(state: &mut State) {
    let kelvin = state.meow.night_light.current;
    if let Backend::Udev(b) = &mut state.backend {
        udev::set_gamma(b, kelvin);
    }
}

/// Puts the monitors' gamma tables back to plain, before exiting.
pub fn reset_night_light(state: &mut State) {
    if let Backend::Udev(b) = &mut state.backend
        && state.meow.night_light.current != meowm_config::NEUTRAL_TEMPERATURE
    {
        udev::set_gamma(b, meowm_config::NEUTRAL_TEMPERATURE);
    }
}

/// What `output` shows now, without the cursor, in memory.
pub fn capture_output(
    state: &mut State,
    output: &smithay::output::Output,
) -> Result<crate::screenshot::Image, String> {
    use crate::screenshot::capture_output;
    match &mut state.backend {
        Backend::Winit(b) => capture_output(b.renderer(), &state.meow, output),
        Backend::Udev(b) => {
            let mut renderer = b.primary_renderer()?;
            capture_output(&mut renderer, &state.meow, output)
        }
    }
}

/// Draws `window` (with a border) into memory, for its close animation.
pub fn draw_picture(
    state: &mut State,
    window: &smithay::desktop::Window,
    size: smithay::utils::Size<i32, smithay::utils::Logical>,
    border: i32,
    color: [f32; 4],
    radius: f32,
    scale: f64,
) -> Result<crate::screenshot::Image, String> {
    use crate::closing::draw_picture;
    match &mut state.backend {
        Backend::Winit(b) => draw_picture(b.renderer(), window, size, border, color, radius, scale),
        Backend::Udev(b) => {
            let mut renderer = b.primary_renderer()?;
            draw_picture(&mut renderer, window, size, border, color, radius, scale)
        }
    }
}

pub enum Backend {
    Winit(Box<winit::WinitBackend>),
    Udev(Box<udev::UdevBackend>),
}

impl Backend {
    /// Schedules a new frame for `output`.
    pub fn queue_redraw(&mut self, output: &Output) {
        match self {
            Self::Winit(b) => b.queue_redraw(output),
            Self::Udev(b) => b.queue_redraw(output),
        }
    }

    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> bool {
        match self {
            Self::Winit(b) => b.import_dmabuf(dmabuf),
            Self::Udev(b) => b.import_dmabuf(dmabuf),
        }
    }

    /// Called on every commit, before the buffer is drawn.
    pub fn early_import(&mut self, surface: &WlSurface) {
        if let Self::Udev(b) = self {
            b.early_import(surface);
        }
    }

    /// Switches to another virtual terminal (Ctrl+Alt+F1…F12).
    pub fn change_vt(&mut self, vt: i32) {
        if let Self::Udev(b) = self {
            b.change_vt(vt);
        }
    }

    pub fn update_leds(&mut self, leds: LedState) {
        if let Self::Udev(b) = self {
            b.update_leds(leds);
        }
    }

    /// Runs VT switching only where there are VTs.
    pub fn has_vts(&self) -> bool {
        matches!(self, Self::Udev(_))
    }
}

/// Draws the outputs that need it. Runs after each event loop dispatch.
pub fn redraw_queued(state: &mut State) {
    udev::redraw_queued(state);
}

/// Applies the parts of a reloaded config that belong to the backend.
/// Every connected monitor, for output-management clients.
pub fn output_heads(state: &State) -> Vec<crate::output_management::Head> {
    match &state.backend {
        Backend::Winit(b) => b.heads(),
        Backend::Udev(b) => udev::heads(b, &state.meow),
    }
}

/// Whether monitors can be reconfigured (not when nested).
pub fn can_change_outputs(state: &State) -> bool {
    matches!(state.backend, Backend::Udev(_))
}

/// Brings the monitors in line with the config and runtime changes.
pub fn apply_outputs(state: &mut State) {
    udev::apply_outputs(state);
}

/// Turns the monitors off or on (on a TTY; nested there is nothing to do).
pub fn set_monitors_powered(state: &mut State, on: bool) {
    udev::set_monitors_powered(state, on);
}

pub fn config_changed(state: &mut State) {
    udev::config_changed(state);
}
