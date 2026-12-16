//! Screenshots: of a region (picked on a frozen picture of the screen), of
//! the focused window, or of the focused monitor. They are saved as PNG and
//! put on the clipboard; encoding and writing run on a worker thread.

use std::{
    collections::HashMap,
    ffi::CString,
    io::Write,
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    sync::Arc,
};

use meowm_config::expand_home;
use meowm_ipc::ScreenshotTarget;
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            ExportMem, Offscreen, Renderer,
            damage::OutputDamageTracker,
            element::{
                Id, Kind, RenderElement,
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                solid::SolidColorRenderElement,
            },
            gles::GlesTexture,
            utils::CommitCounter,
        },
    },
    input::pointer::{CursorIcon, CursorImageStatus},
    output::Output,
    reexports::calloop::{
        LoopHandle,
        channel::{self, Channel, Sender},
    },
    utils::{Logical, Physical, Point, Rectangle, Scale, Size, Transform},
    wayland::selection::data_device::set_data_device_selection,
};
use tracing::{info, warn};

use crate::{
    layout::Rect,
    render::MeowElement,
    shaders::MeowRenderer,
    state::{Meow, State},
};

/// Pixels read back from the GPU: RGBA, row by row, premultiplied.
pub struct Image {
    pub pixels: Vec<u8>,
    pub size: Size<i32, Physical>,
}

impl Image {
    fn crop(&self, r: Rectangle<i32, Physical>) -> Image {
        let r = r
            .intersection(Rectangle::from_size(self.size))
            .unwrap_or_default();
        let row = self.size.w as usize * 4;
        let mut pixels = Vec::with_capacity(r.size.w as usize * r.size.h as usize * 4);
        for y in r.loc.y..r.loc.y + r.size.h {
            let start = y as usize * row + r.loc.x as usize * 4;
            pixels.extend_from_slice(&self.pixels[start..start + r.size.w as usize * 4]);
        }
        Image {
            pixels,
            size: r.size,
        }
    }
}

/// Draws `elements` (topmost first) into memory.
pub fn render_to_memory<R, E>(
    renderer: &mut R,
    size: Size<i32, Physical>,
    scale: f64,
    elements: &[E],
    clear: [f32; 4],
) -> Result<Vec<u8>, String>
where
    R: Renderer + Offscreen<GlesTexture> + ExportMem,
    E: RenderElement<R>,
{
    if size.w <= 0 || size.h <= 0 {
        return Err("nothing to draw".into());
    }
    let buffer_size = (size.w, size.h).into();
    let mut texture: GlesTexture = renderer
        .create_buffer(Fourcc::Abgr8888, buffer_size)
        .map_err(|e| format!("{e:?}"))?;
    let mut fb = renderer.bind(&mut texture).map_err(|e| format!("{e:?}"))?;
    let mut tracker = OutputDamageTracker::new(size, scale, Transform::Normal);
    tracker
        .render_output(renderer, &mut fb, 0, elements, clear)
        .map_err(|e| format!("{e:?}"))?;
    let mapping = renderer
        .copy_framebuffer(&fb, Rectangle::from_size(buffer_size), Fourcc::Abgr8888)
        .map_err(|e| format!("{e:?}"))?;
    let pixels = renderer
        .map_texture(&mapping)
        .map_err(|e| format!("{e:?}"))?;
    Ok(pixels.to_vec())
}

/// What `output` shows now, without the cursor.
pub fn capture_output<R>(renderer: &mut R, meow: &Meow, output: &Output) -> Result<Image, String>
where
    R: MeowRenderer + Offscreen<GlesTexture> + ExportMem,
    R::TextureId: Clone + Send + 'static,
{
    let mode = output.current_mode().ok_or("the monitor is off")?;
    let size = output.current_transform().transform_size(mode.size);
    let scale = output.current_scale().fractional_scale();
    let elements = meow.render_elements(renderer, output, false);
    let clear = crate::wallpaper::look(output)
        .background
        .unwrap_or(meow.config.decoration.background)
        .premultiplied();
    let pixels = render_to_memory(renderer, size, scale, &elements, clear)?;
    Ok(Image { pixels, size })
}

/// A monitor frozen for picking a region.
struct Frozen {
    image: Image,
    buffer: MemoryRenderBuffer,
    /// Element ids, the same every frame: 4 dimming rectangles, 4 border
    /// sides.
    ids: [Id; 8],
}

/// The region picker.
pub struct RegionPicker {
    frozen: HashMap<String, Frozen>,
    /// Where the drag started: monitor and point, global.
    anchor: Option<(String, Point<f64, Logical>)>,
    pointer: Point<f64, Logical>,
}

/// Where finished screenshots come back from the worker.
pub struct Saver {
    sender: Sender<Saved>,
}

struct Saved {
    png: Arc<[u8]>,
    path: Option<PathBuf>,
}

impl Saver {
    pub fn new(handle: &LoopHandle<'static, State>) -> Self {
        let (sender, channel): (Sender<Saved>, Channel<Saved>) = channel::channel();
        handle
            .insert_source(channel, |event, _, state| {
                if let channel::Event::Msg(saved) = event {
                    state.screenshot_saved(saved);
                }
            })
            .expect("cannot watch the screenshot channel");
        Self { sender }
    }
}

const DIM: [f32; 4] = [0.0, 0.0, 0.0, 0.45];
const EDGE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
/// Drags shorter than this are clicks (pick the window under the pointer).
const CLICK: f64 = 4.0;

impl State {
    pub fn screenshot(&mut self, target: ScreenshotTarget) {
        if self.meow.is_locked() || self.meow.region_picker.is_some() {
            return;
        }
        match target {
            ScreenshotTarget::Region => self.start_region_picker(),
            ScreenshotTarget::Output => {
                let Some(output) = self
                    .meow
                    .layout
                    .active_monitor()
                    .and_then(|m| self.meow.output_by_name(&m.name))
                    .cloned()
                else {
                    return;
                };
                match crate::backend::capture_output(self, &output) {
                    Ok(image) => self.save_screenshot(image, true),
                    Err(err) => warn!("screenshot of {} failed: {err}", output.name()),
                }
            }
            ScreenshotTarget::Window => {
                let meow = &self.meow;
                let Some(window) = meow.layout.focused().cloned() else {
                    return;
                };
                let (Some(tile), Some(output)) = (
                    meow.layout.tile(&window),
                    meow.layout
                        .monitor_of(&window)
                        .and_then(|m| meow.output_by_name(&m.name))
                        .cloned(),
                ) else {
                    return;
                };
                let radius = meow.corner_radius(tile);
                let size = window.geometry().size;
                let scale = output.current_scale().fractional_scale();
                match crate::backend::draw_picture(self, &window, size, 0, [0.0; 4], radius, scale)
                {
                    // Rounded corners are see-through.
                    Ok(image) => self.save_screenshot(image, false),
                    Err(err) => warn!("screenshot of the window failed: {err}"),
                }
            }
        }
    }

    fn start_region_picker(&mut self) {
        let outputs = self.meow.outputs.clone();
        let mut frozen = HashMap::new();
        for output in outputs {
            match crate::backend::capture_output(self, &output) {
                Ok(image) => {
                    let buffer = MemoryRenderBuffer::from_slice(
                        &image.pixels,
                        Fourcc::Xbgr8888,
                        (image.size.w, image.size.h),
                        1,
                        Transform::Normal,
                        None,
                    );
                    frozen.insert(
                        output.name(),
                        Frozen {
                            image,
                            buffer,
                            ids: std::array::from_fn(|_| Id::new()),
                        },
                    );
                }
                Err(err) => {
                    warn!("cannot take a screenshot of {}: {err}", output.name());
                    return;
                }
            }
        }
        let pointer = self
            .meow
            .seat
            .get_pointer()
            .map(|p| p.current_location())
            .unwrap_or_default();
        self.meow.region_picker = Some(RegionPicker {
            frozen,
            anchor: None,
            pointer,
        });
        self.meow.cursor_status = CursorImageStatus::Named(CursorIcon::Crosshair);
        // Nothing under the pointer gets its events meanwhile.
        if let Some(pointer) = self.meow.seat.get_pointer() {
            pointer.motion(
                self,
                None,
                &smithay::input::pointer::MotionEvent {
                    location: pointer.current_location(),
                    serial: smithay::utils::SERIAL_COUNTER.next_serial(),
                    time: 0,
                },
            );
            pointer.frame(self);
        }
        self.queue_redraw_all();
    }

    pub fn region_picker_motion(&mut self, pos: Point<f64, Logical>) {
        if let Some(picker) = &mut self.meow.region_picker {
            picker.pointer = pos;
        }
    }

    /// A mouse button while picking: left starts or ends a drag, others
    /// cancel.
    pub fn region_picker_button(&mut self, button: u32, pressed: bool) {
        let Some(picker) = &mut self.meow.region_picker else {
            return;
        };
        let pos = picker.pointer;
        if button != 0x110 {
            if pressed {
                self.end_region_picker(None);
            }
            return;
        }
        if pressed {
            if let Some(mon) = self.meow.layout.monitor_at(pos) {
                picker.anchor = Some((mon.name.clone(), pos));
            }
            return;
        }
        let Some((name, anchor)) = picker.anchor.clone() else {
            return;
        };
        let moved = (pos.x - anchor.x).abs().max((pos.y - anchor.y).abs());
        let region = if moved < CLICK {
            // A click: the window under it (border included), or the
            // whole monitor.
            let mon = self.meow.layout.monitor(&name).map(|m| m.geometry);
            let window = self
                .meow
                .window_under(pos)
                .and_then(|w| self.meow.layout.tile(&w).map(|t| t.geometry));
            window
                .zip(mon)
                .and_then(|(w, m)| w.intersection(m))
                .or(mon)
                .map(|r| (name, r))
        } else {
            self.meow
                .region_picker
                .as_ref()
                .and_then(|p| p.selection(&self.meow))
        };
        self.end_region_picker(region);
    }

    /// Enter confirms (the whole monitor when nothing is selected), Escape
    /// cancels. Returns whether the key was for the picker.
    pub fn region_picker_key(&mut self, keysym: u32) -> bool {
        use smithay::input::keyboard::keysyms;
        let Some(picker) = &self.meow.region_picker else {
            return false;
        };
        match keysym {
            keysyms::KEY_Escape => self.end_region_picker(None),
            keysyms::KEY_Return | keysyms::KEY_KP_Enter | keysyms::KEY_space => {
                let region = picker.selection(&self.meow).or_else(|| {
                    self.meow
                        .layout
                        .monitor_at(picker.pointer)
                        .map(|m| (m.name.clone(), m.geometry))
                });
                self.end_region_picker(region);
            }
            _ => {}
        }
        true
    }

    /// Closes the picker, saving `region` (monitor, global rectangle).
    fn end_region_picker(&mut self, region: Option<(String, Rect)>) {
        let Some(picker) = self.meow.region_picker.take() else {
            return;
        };
        self.meow.cursor_status = CursorImageStatus::default_named();
        self.queue_redraw_all();
        // Give the pointer back to whatever is under it.
        if let Some(pointer) = self.meow.seat.get_pointer() {
            let pos = pointer.current_location();
            let under = self.meow.surface_under(pos);
            pointer.motion(
                self,
                under,
                &smithay::input::pointer::MotionEvent {
                    location: pos,
                    serial: smithay::utils::SERIAL_COUNTER.next_serial(),
                    time: 0,
                },
            );
            pointer.frame(self);
        }

        let Some((name, rect)) = region else {
            return;
        };
        let (Some(frozen), Some(mon), Some(output)) = (
            picker.frozen.get(&name),
            self.meow.layout.monitor(&name),
            self.meow.output_by_name(&name),
        ) else {
            return;
        };
        let scale = output.current_scale().fractional_scale();
        let local = (rect.loc - mon.geometry.loc).to_f64();
        let start = local.to_physical(scale).to_i32_round::<i32>();
        let end = (local + rect.size.to_f64().to_point())
            .to_physical(scale)
            .to_i32_round::<i32>();
        let px = Rectangle::new(start, (end.x - start.x, end.y - start.y).into());
        let image = frozen.image.crop(px);
        if image.size.w > 0 && image.size.h > 0 {
            self.save_screenshot(image, true);
        }
    }

    /// Encodes, saves and copies `image` on a worker thread. `opaque`:
    /// ignore its alpha.
    fn save_screenshot(&self, image: Image, opaque: bool) {
        let cfg = &self.meow.config.screenshot;
        let path = cfg.save.then(|| unique(&expand_home(&strftime(&cfg.path))));
        let sender = self.meow.screenshot_saver.sender.clone();
        let spawned = std::thread::Builder::new()
            .name("screenshot".into())
            .spawn(move || {
                let png = match encode(image, opaque) {
                    Ok(png) => png,
                    Err(err) => {
                        warn!("cannot encode the screenshot: {err}");
                        return;
                    }
                };
                let path = path.and_then(|path| match write_file(&path, &png) {
                    Ok(()) => Some(path),
                    Err(err) => {
                        warn!("cannot save {}: {err}", path.display());
                        None
                    }
                });
                let _ = sender.send(Saved {
                    png: png.into(),
                    path,
                });
            });
        if let Err(err) = spawned {
            warn!("cannot start saving the screenshot: {err}");
        }
    }

    fn screenshot_saved(&mut self, saved: Saved) {
        match &saved.path {
            Some(path) => info!("screenshot saved to {}", path.display()),
            None => info!("screenshot taken"),
        }
        if self.meow.config.screenshot.copy {
            set_data_device_selection(
                &self.meow.display_handle,
                &self.meow.seat,
                vec!["image/png".into()],
                saved.png,
            );
        }
    }

    /// Writes the clipboard's contents (a screenshot) to a client.
    pub fn send_clipboard(&self, mime_type: &str, fd: OwnedFd, data: &Arc<[u8]>) {
        if mime_type != "image/png" {
            return;
        }
        let data = data.clone();
        // A slow reader must not stall the compositor.
        let _ = std::thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || {
                let mut file = std::fs::File::from(fd);
                let _ = file.write_all(&data);
            });
    }
}

impl RegionPicker {
    /// The dragged rectangle, on the monitor where the drag started.
    fn selection(&self, meow: &Meow) -> Option<(String, Rect)> {
        let (name, anchor) = self.anchor.as_ref()?;
        let mon = meow.layout.monitor(name)?.geometry.to_f64();
        let clamp = |p: Point<f64, Logical>| {
            Point::<f64, Logical>::from((
                p.x.clamp(mon.loc.x, mon.loc.x + mon.size.w),
                p.y.clamp(mon.loc.y, mon.loc.y + mon.size.h),
            ))
        };
        let (a, b) = (clamp(*anchor), clamp(self.pointer));
        let (x0, y0) = (a.x.min(b.x).round() as i32, a.y.min(b.y).round() as i32);
        let (x1, y1) = (a.x.max(b.x).round() as i32, a.y.max(b.y).round() as i32);
        if x1 - x0 < 1 || y1 - y0 < 1 {
            return None;
        }
        Some((
            name.clone(),
            Rect::new((x0, y0).into(), (x1 - x0, y1 - y0).into()),
        ))
    }
}

impl Meow {
    /// The picker on `output`, topmost first: the selection's edges, the
    /// dimming around it, and the frozen picture.
    pub fn region_picker_elements<R>(
        &self,
        renderer: &mut R,
        output: &Output,
        out: &mut Vec<MeowElement<R>>,
    ) where
        R: MeowRenderer,
        R::TextureId: Clone + Send + 'static,
    {
        let Some(picker) = &self.region_picker else {
            return;
        };
        let name = output.name();
        let (Some(frozen), Some(mon)) = (picker.frozen.get(&name), self.layout.monitor(&name))
        else {
            return;
        };
        let scale = Scale::from(output.current_scale().fractional_scale());
        let size = mon.geometry.size;
        let solid = |id: &Id, r: Rect, color: [f32; 4]| {
            MeowElement::Solid(SolidColorRenderElement::new(
                id.clone(),
                r.to_physical_precise_round(scale),
                CommitCounter::default(),
                color,
                Kind::Unspecified,
            ))
        };
        let rects = |x: i32, y: i32, w: i32, h: i32| Rect::new((x, y).into(), (w, h).into());

        match picker.selection(self).filter(|(n, _)| *n == name) {
            Some((_, sel)) => {
                let s = Rect::new(sel.loc - mon.geometry.loc, sel.size);
                let (x, y, w, h) = (s.loc.x, s.loc.y, s.size.w, s.size.h);
                let edges = [
                    rects(x - 1, y - 1, w + 2, 1),
                    rects(x - 1, y + h, w + 2, 1),
                    rects(x - 1, y, 1, h),
                    rects(x + w, y, 1, h),
                ];
                for (r, id) in edges.into_iter().zip(&frozen.ids[4..]) {
                    out.push(solid(id, r, EDGE));
                }
                let dims = [
                    rects(0, 0, size.w, y),
                    rects(0, y + h, size.w, size.h - y - h),
                    rects(0, y, x, h),
                    rects(x + w, y, size.w - x - w, h),
                ];
                for (r, id) in dims.into_iter().zip(&frozen.ids[..4]) {
                    if r.size.w > 0 && r.size.h > 0 {
                        out.push(solid(id, r, DIM));
                    }
                }
            }
            None => out.push(solid(&frozen.ids[0], rects(0, 0, size.w, size.h), DIM)),
        }
        if let Ok(elem) = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            (0.0, 0.0),
            &frozen.buffer,
            None,
            None,
            Some(size),
            Kind::Unspecified,
        ) {
            out.push(MeowElement::Memory(elem));
        }
    }
}

/// Formats the current local time with a strftime pattern.
fn strftime(pattern: &str) -> String {
    let Ok(c_pattern) = CString::new(pattern) else {
        return pattern.to_owned();
    };
    let mut buf = vec![0u8; 1024];
    // SAFETY: plain libc time calls with valid pointers; `buf` is large
    // enough for any sane pattern and strftime never writes past its size.
    unsafe extern "C" {
        // POSIX; not in the libc crate.
        fn tzset();
    }
    let n = unsafe {
        tzset();
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return pattern.to_owned();
        }
        libc::strftime(buf.as_mut_ptr().cast(), buf.len(), c_pattern.as_ptr(), &tm)
    };
    buf.truncate(n);
    String::from_utf8_lossy(&buf).into_owned()
}

/// `path`, or `path (2)`, `(3)`... if it exists already.
fn unique(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_owned();
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (2..)
        .map(|n| path.with_file_name(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .unwrap_or_else(|| path.to_owned())
}

fn write_file(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, data)
}

fn encode(mut image: Image, opaque: bool) -> Result<Vec<u8>, String> {
    use image::{ExtendedColorType, ImageEncoder, codecs::png};
    for px in image.pixels.as_chunks_mut::<4>().0 {
        if opaque {
            px[3] = 255;
        } else if px[3] != 0 && px[3] != 255 {
            // PNG wants straight alpha.
            let a = u16::from(px[3]);
            for c in &mut px[..3] {
                *c = ((u16::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    let mut out = Vec::new();
    png::PngEncoder::new_with_quality(
        &mut out,
        png::CompressionType::Fast,
        png::FilterType::Adaptive,
    )
    .write_image(
        &image.pixels,
        image.size.w as u32,
        image.size.h as u32,
        ExtendedColorType::Rgba8,
    )
    .map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crops_rows() {
        // 3×2, each pixel's red channel is its index.
        let pixels = (0..6u8).flat_map(|i| [i, 0, 0, 255]).collect();
        let img = Image {
            pixels,
            size: (3, 2).into(),
        };
        let c = img.crop(Rectangle::new((1, 0).into(), (2, 2).into()));
        assert_eq!(c.size, (2, 2).into());
        let reds: Vec<u8> = c.pixels.chunks(4).map(|p| p[0]).collect();
        assert_eq!(reds, [1, 2, 4, 5]);
        // Outside the image is cut off.
        let c = img.crop(Rectangle::new((2, 1).into(), (5, 5).into()));
        assert_eq!(c.size, (1, 1).into());
    }

    #[test]
    fn unique_names() {
        let dir = std::env::temp_dir().join(format!("meowm-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("shot.png");
        assert_eq!(unique(&p), p);
        std::fs::write(&p, b"x").unwrap();
        assert_eq!(unique(&p), dir.join("shot (2).png"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn formats_time() {
        let s = strftime("%Y");
        assert_eq!(s.len(), 4);
        assert!(s.parse::<u32>().is_ok());
        assert_eq!(strftime("plain"), "plain");
    }
}
