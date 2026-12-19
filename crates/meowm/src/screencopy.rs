//! wlr-screencopy: screenshots (grim) and screen sharing
//! (xdg-desktop-portal-wlr).
//!
//! A frame is drawn the same way as its output, from the same elements, into
//! the client's buffer: shared memory, read back from an offscreen texture,
//! or for whole outputs a dmabuf the GPU draws into directly.
//! `copy_with_damage` waits until the output changes, except for a client's
//! first frame of an output, so a static screen costs nothing.

use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use smithay::{
    backend::{
        allocator::{Buffer as _, Fourcc, dmabuf::Dmabuf},
        renderer::{Bind, ExportMem, Offscreen, damage::OutputDamageTracker, gles::GlesTexture},
    },
    output::{Output, WeakOutput},
    reexports::{
        wayland_protocols_wlr::screencopy::v1::server::{
            zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
            zwlr_screencopy_manager_v1::{self, ZwlrScreencopyManagerV1},
        },
        wayland_server::{
            Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
            protocol::{wl_buffer::WlBuffer, wl_shm},
        },
    },
    utils::{Buffer as BufferCoords, Rectangle, Size},
    wayland::{
        dmabuf::get_dmabuf,
        shm::{with_buffer_contents, with_buffer_contents_mut},
    },
};
use tracing::debug;

use crate::state::{Meow, State, is_privileged, output_geometry};

const VERSION: u32 = 3;

/// Frames waiting to be drawn.
pub struct ScreencopyState {
    pending: Vec<PendingCopy>,
}

impl ScreencopyState {
    pub fn new(dh: &DisplayHandle) -> Self {
        dh.create_global::<State, ZwlrScreencopyManagerV1, _>(VERSION, ());
        Self {
            pending: Vec::new(),
        }
    }
}

/// What a frame captures, fixed when the client asks for it.
#[derive(Clone)]
pub struct FrameInfo {
    output: Output,
    /// The captured part of the output's buffer.
    region: Rectangle<i32, BufferCoords>,
    /// The output's whole buffer (its mode) when the frame was made.
    mode_size: Size<i32, BufferCoords>,
    cursor: bool,
    /// Whole outputs may be copied into a dmabuf.
    dmabuf: bool,
    manager: ZwlrScreencopyManagerV1,
}

pub struct FrameData {
    info: Option<FrameInfo>,
    used: AtomicBool,
}

/// Remembers which outputs a client has already had a frame of, so later
/// `copy_with_damage` requests wait for changes.
#[derive(Default)]
pub struct ManagerData {
    served: Mutex<Vec<WeakOutput>>,
}

pub struct PendingCopy {
    frame: ZwlrScreencopyFrameV1,
    buffer: WlBuffer,
    info: FrameInfo,
    with_damage: bool,
    ready: bool,
}

impl GlobalDispatch<ZwlrScreencopyManagerV1, ()> for State {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrScreencopyManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ManagerData::default());
    }

    fn can_view(client: Client, _global_data: &()) -> bool {
        is_privileged(&client)
    }
}

impl Dispatch<ZwlrScreencopyManagerV1, ManagerData> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        manager: &ZwlrScreencopyManagerV1,
        request: zwlr_screencopy_manager_v1::Request,
        _data: &ManagerData,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use zwlr_screencopy_manager_v1::Request;
        let (frame, cursor, output, region) = match request {
            Request::CaptureOutput {
                frame,
                overlay_cursor,
                output,
            } => (frame, overlay_cursor, output, None),
            Request::CaptureOutputRegion {
                frame,
                overlay_cursor,
                output,
                x,
                y,
                width,
                height,
            } => (
                frame,
                overlay_cursor,
                output,
                Some(Rectangle::new((x, y).into(), (width, height).into())),
            ),
            Request::Destroy => return,
            _ => return,
        };

        let info = Output::from_resource(&output)
            .filter(|o| state.meow.outputs.contains(o))
            .and_then(|output| frame_info(&output, region, cursor != 0, manager));
        let Some(info) = info else {
            let frame = data_init.init(
                frame,
                FrameData {
                    info: None,
                    used: AtomicBool::new(false),
                },
            );
            frame.failed();
            return;
        };

        let size = info.region.size;
        let dmabuf = info.dmabuf;
        let frame = data_init.init(
            frame,
            FrameData {
                info: Some(info),
                used: AtomicBool::new(false),
            },
        );
        frame.buffer(
            wl_shm::Format::Xrgb8888,
            size.w as u32,
            size.h as u32,
            size.w as u32 * 4,
        );
        if frame.version() >= 3 {
            if dmabuf {
                frame.linux_dmabuf(Fourcc::Xrgb8888 as u32, size.w as u32, size.h as u32);
            }
            frame.buffer_done();
        }
    }
}

/// Works out the buffer region for a capture of `output`, or of the part
/// `region` (logical, output-local) of it.
fn frame_info(
    output: &Output,
    region: Option<Rectangle<i32, smithay::utils::Logical>>,
    cursor: bool,
    manager: &ZwlrScreencopyManagerV1,
) -> Option<FrameInfo> {
    let mode = output.current_mode()?;
    let transform = output.current_transform();
    // The buffer holds the mode untransformed: a rotated output's buffer is
    // its mode, not its on-screen shape (clients rotate using the output's
    // transform).
    let mode_size = Size::<i32, BufferCoords>::from((mode.size.w, mode.size.h));
    let full = Rectangle::from_size(mode_size);

    let region = match region {
        None => full,
        Some(region) => {
            let logical = output_geometry(output).size;
            let region = Rectangle::from_size(logical).intersection(region)?;
            let scale = output.current_scale().fractional_scale();
            let buffer = region
                .to_f64()
                .to_buffer(scale, transform, &logical.to_f64())
                .to_i32_round();
            full.intersection(buffer)?
        }
    };
    if region.size.w <= 0 || region.size.h <= 0 {
        return None;
    }
    Some(FrameInfo {
        output: output.clone(),
        dmabuf: region == full,
        region,
        mode_size,
        cursor,
        manager: manager.clone(),
    })
}

impl Dispatch<ZwlrScreencopyFrameV1, FrameData> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        frame: &ZwlrScreencopyFrameV1,
        request: zwlr_screencopy_frame_v1::Request,
        data: &FrameData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        use zwlr_screencopy_frame_v1::{Error, Request};
        let (buffer, with_damage) = match request {
            Request::Copy { buffer } => (buffer, false),
            Request::CopyWithDamage { buffer } => (buffer, true),
            Request::Destroy => return,
            _ => return,
        };
        if data.used.swap(true, Ordering::Relaxed) {
            frame.post_error(Error::AlreadyUsed, "the frame was already copied");
            return;
        }
        let Some(info) = data.info.clone() else {
            frame.failed();
            return;
        };
        if let Err(msg) = check_buffer(&buffer, &info) {
            frame.post_error(Error::InvalidBuffer, msg);
            return;
        }

        // A client's first frame of an output doesn't wait for a change.
        let first = info.manager.data::<ManagerData>().is_some_and(|m| {
            let mut served = m.served.lock().unwrap();
            served.retain(|o| o.upgrade().is_some());
            let seen = served.iter().any(|o| *o == info.output);
            if !seen {
                served.push(info.output.downgrade());
            }
            !seen
        });
        let ready = !with_damage || first;
        let output = info.output.clone();
        state.meow.screencopy.pending.push(PendingCopy {
            frame: frame.clone(),
            buffer,
            info,
            with_damage,
            ready,
        });
        if ready {
            state.schedule_screencopy(&output);
        }
    }
}

/// The client's buffer must be what the frame announced.
fn check_buffer(buffer: &WlBuffer, info: &FrameInfo) -> Result<(), &'static str> {
    let size = info.region.size;
    if let Ok(dmabuf) = get_dmabuf(buffer) {
        if !info.dmabuf {
            return Err("dmabufs are only offered for whole outputs");
        }
        let dsize = dmabuf.size();
        if dsize.w != size.w || dsize.h != size.h {
            return Err("the dmabuf has the wrong size");
        }
        if !matches!(dmabuf.format().code, Fourcc::Xrgb8888 | Fourcc::Argb8888) {
            return Err("the dmabuf has the wrong format");
        }
        return Ok(());
    }
    let ok = with_buffer_contents(buffer, |_, len, data| {
        data.format == wl_shm::Format::Xrgb8888
            && data.width == size.w
            && data.height == size.h
            && data.stride >= size.w * 4
            && data.offset as usize + data.stride as usize * data.height as usize <= len
    })
    .map_err(|_| "not a shared memory or dmabuf buffer")?;
    if ok {
        Ok(())
    } else {
        Err("the buffer has the wrong size or format")
    }
}

impl State {
    fn schedule_screencopy(&mut self, output: &Output) {
        let output = output.clone();
        self.meow
            .loop_handle
            .insert_idle(move |state| state.render_screencopies(&output));
    }

    /// `output` drew a changed frame: frames waiting for damage can go
    /// (ext-image-copy-capture's too).
    pub fn screencopy_damaged(&mut self, output: &Output) {
        self.image_capture_damaged(output);
        let mut any = false;
        for copy in &mut self.meow.screencopy.pending {
            if copy.info.output == *output && !copy.ready {
                copy.ready = true;
                any = true;
            }
        }
        if any {
            self.schedule_screencopy(output);
        }
    }

    fn render_screencopies(&mut self, output: &Output) {
        let pending = &mut self.meow.screencopy.pending;
        pending.retain(|c| c.frame.is_alive() && c.buffer.is_alive());
        let (copies, rest) = std::mem::take(pending)
            .into_iter()
            .partition(|c| c.ready && c.info.output == *output);
        *pending = rest;
        if !copies.is_empty() {
            crate::backend::render_screencopies(self, output, copies);
        }
    }
}

impl Meow {
    /// Frames of an output that went away fail.
    pub fn screencopy_output_gone(&mut self, output: &Output) {
        self.screencopy.pending.retain(|c| {
            if c.info.output == *output {
                c.frame.failed();
                false
            } else {
                true
            }
        });
    }
}

impl PendingCopy {
    /// Draws the frame into the client's buffer and tells it so.
    pub fn complete<R>(self, renderer: &mut R, meow: &Meow, clear: [f32; 4])
    where
        R: crate::shaders::MeowRenderer + Offscreen<GlesTexture> + Bind<Dmabuf> + ExportMem,
        R::TextureId: Clone + Send + 'static,
    {
        match self.draw(renderer, meow, clear) {
            Ok(()) => {
                let size = self.info.region.size;
                self.frame.flags(zwlr_screencopy_frame_v1::Flags::empty());
                if self.with_damage {
                    self.frame.damage(0, 0, size.w as u32, size.h as u32);
                }
                let now: Duration = meow.clock.now().into();
                let secs = now.as_secs();
                self.frame
                    .ready((secs >> 32) as u32, secs as u32, now.subsec_nanos());
            }
            Err(err) => {
                debug!("screencopy failed: {err}");
                self.frame.failed();
            }
        }
    }

    fn draw<R>(&self, renderer: &mut R, meow: &Meow, clear: [f32; 4]) -> Result<(), String>
    where
        R: crate::shaders::MeowRenderer + Offscreen<GlesTexture> + Bind<Dmabuf> + ExportMem,
        R::TextureId: Clone + Send + 'static,
    {
        let output = &self.info.output;
        let mode = output.current_mode().ok_or("the output is off")?;
        if (mode.size.w, mode.size.h) != (self.info.mode_size.w, self.info.mode_size.h) {
            return Err("the output changed mode".into());
        }
        let scale = output.current_scale().fractional_scale();
        let elements = meow.render_elements(renderer, output, self.info.cursor);
        draw_into_buffer(
            renderer,
            &self.buffer,
            self.info.mode_size,
            self.info.region,
            scale,
            output.current_transform(),
            &elements,
            clear,
        )
    }
}

/// Draws `elements` into a client's buffer of `size` pixels: a dmabuf the
/// GPU draws into directly (always the whole of `size`), or shared memory
/// that gets the part `region` of it. `scale` and `transform` place the
/// elements as on an output.
#[allow(clippy::too_many_arguments)]
pub fn draw_into_buffer<R, E>(
    renderer: &mut R,
    buffer: &WlBuffer,
    size: Size<i32, BufferCoords>,
    region: Rectangle<i32, BufferCoords>,
    scale: f64,
    transform: smithay::utils::Transform,
    elements: &[E],
    clear: [f32; 4],
) -> Result<(), String>
where
    R: crate::shaders::MeowRenderer + Offscreen<GlesTexture> + Bind<Dmabuf> + ExportMem,
    R::TextureId: Clone + Send + 'static,
    E: smithay::backend::renderer::element::RenderElement<R>,
{
    let mut tracker = OutputDamageTracker::new((size.w, size.h), scale, transform);

    if let Ok(dmabuf) = get_dmabuf(buffer) {
        let mut dmabuf = dmabuf.clone();
        let mut fb = renderer.bind(&mut dmabuf).map_err(|e| format!("{e:?}"))?;
        let result = tracker
            .render_output(renderer, &mut fb, 0, elements, clear)
            .map_err(|e| format!("{e:?}"))?;
        // The client reads the buffer as soon as it hears back.
        let _ = result.sync.wait();
        return Ok(());
    }

    let mut texture: GlesTexture = renderer
        .create_buffer(Fourcc::Abgr8888, size)
        .map_err(|e| format!("{e:?}"))?;
    let mut fb = renderer.bind(&mut texture).map_err(|e| format!("{e:?}"))?;
    tracker
        .render_output(renderer, &mut fb, 0, elements, clear)
        .map_err(|e| format!("{e:?}"))?;

    // Read back as the client's format, or as RGBA and swap if the
    // driver can't convert.
    let pixels = match renderer.copy_framebuffer(&fb, region, Fourcc::Xrgb8888) {
        Ok(mapping) => renderer
            .map_texture(&mapping)
            .map_err(|e| format!("{e:?}"))?
            .to_vec(),
        Err(_) => {
            let mapping = renderer
                .copy_framebuffer(&fb, region, Fourcc::Abgr8888)
                .map_err(|e| format!("{e:?}"))?;
            let mut pixels = renderer
                .map_texture(&mapping)
                .map_err(|e| format!("{e:?}"))?
                .to_vec();
            for px in pixels.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
            }
            pixels
        }
    };

    let row = region.size.w as usize * 4;
    if pixels.len() < row * region.size.h as usize {
        return Err("short read from the GPU".into());
    }
    with_buffer_contents_mut(buffer, |ptr, len, data| {
        let (offset, stride) = (data.offset as usize, data.stride as usize);
        for (y, src) in pixels
            .chunks_exact(row)
            .take(data.height as usize)
            .enumerate()
        {
            let start = offset + y * stride;
            if start + row > len {
                break;
            }
            // SAFETY: `start + row` is within the pool's mapping of
            // `len` bytes, checked just above.
            unsafe { std::ptr::copy_nonoverlapping(src.as_ptr(), ptr.add(start), row) };
        }
    })
    .map_err(|e| format!("{e:?}"))
}
