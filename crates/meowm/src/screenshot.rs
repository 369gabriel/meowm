//! Screenshots: of an area (picked on a frozen picture of every monitor, and
//! possibly spanning several), of the focused window, of the focused
//! monitor or of all of them. They are saved as PNG and/or put on the
//! clipboard; putting together, encoding and writing run on a worker
//! thread.

use std::{
    collections::HashMap,
    ffi::CString,
    io::Write,
    os::fd::OwnedFd,
    path::{Path, PathBuf},
    sync::Arc,
};

use meowm_config::{Color, expand_home};
use meowm_ipc::{ScreenshotDest, ScreenshotTarget};
use meowm_ui::{Text, TextStyle};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            ExportMem, Offscreen, Renderer,
            damage::OutputDamageTracker,
            element::{Id, Kind, RenderElement, solid::SolidColorRenderElement},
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
use tiny_skia::{FillRule, Paint, Pixmap, Transform as SkTransform};
use tracing::{info, warn};

use crate::picture::Picture;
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
    buffer: Picture,
    /// Where the monitor was, and its scale, when frozen.
    geometry: Rect,
    scale: f64,
    /// Element ids, the same every frame: 4 dimming rectangles, 4 edges.
    ids: [Id; 8],
}

/// The region picker: every monitor frozen and dimmed; drag an area (across
/// monitors too) or click a window or monitor, then pick where it goes.
pub struct RegionPicker {
    frozen: HashMap<String, Frozen>,
    /// Where the drag started (global), while the button is held.
    anchor: Option<Point<f64, Logical>>,
    /// The area picked (global). It stays after the drag, until taken.
    selection: Option<Rect>,
    pointer: Point<f64, Logical>,
    /// From the action: the screenshot goes there as soon as an area is
    /// picked, without asking.
    dest: Option<ScreenshotDest>,
    /// Shown once an area is picked.
    toolbar: Option<Toolbar>,
}

/// The size of the area and the buttons choosing where it goes.
struct Toolbar {
    monitor: String,
    /// Global, logical.
    rect: Rect,
    /// Global, logical.
    buttons: Vec<(ScreenshotDest, Rect)>,
    hovered: Option<usize>,
    buffer: Picture,
}

/// A monitor's picture and where it was, for putting screenshots
/// together.
struct Part {
    image: Image,
    geometry: Rect,
    scale: f64,
}

/// A screenshot to finish on the worker thread.
enum Shot {
    /// Ready; `bool`: ignore its alpha.
    Image(Image, bool),
    /// `area` (global) from the monitors' pictures.
    Area(Vec<Part>, Rect),
}

/// Where finished screenshots come back from the worker.
pub struct Saver {
    sender: Sender<Saved>,
}

struct Saved {
    png: Arc<[u8]>,
    path: Option<PathBuf>,
    copy: bool,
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
/// Space between the area and the toolbar, logical pixels.
const TOOLBAR_GAP: i32 = 12;

/// Where screenshots go when the action doesn't say: `[screenshot]`'s
/// `save` and `copy`.
fn config_dest(cfg: &meowm_config::Screenshot) -> ScreenshotDest {
    match (cfg.save, cfg.copy) {
        (true, true) => ScreenshotDest::Both,
        (true, false) => ScreenshotDest::Save,
        _ => ScreenshotDest::Copy,
    }
}

impl State {
    pub fn screenshot(&mut self, target: ScreenshotTarget, dest: Option<ScreenshotDest>) {
        if self.meow.is_locked() || self.meow.region_picker.is_some() {
            return;
        }
        let chosen = dest.unwrap_or_else(|| config_dest(&self.meow.config.screenshot));
        match target {
            ScreenshotTarget::Region => self.start_region_picker(dest),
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
                    Ok(image) => self.save_screenshot(Shot::Image(image, true), chosen),
                    Err(err) => warn!("screenshot of {} failed: {err}", output.name()),
                }
            }
            ScreenshotTarget::All => {
                let Some(parts) = self.capture_all() else {
                    return;
                };
                let Some(area) = bounds(parts.iter().map(|p| p.geometry)) else {
                    return;
                };
                self.save_screenshot(Shot::Area(parts, area), chosen);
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
                    Ok(image) => self.save_screenshot(Shot::Image(image, false), chosen),
                    Err(err) => warn!("screenshot of the window failed: {err}"),
                }
            }
        }
    }

    /// Every monitor's picture, or `None` if one can't be taken.
    fn capture_all(&mut self) -> Option<Vec<Part>> {
        let outputs = self.meow.outputs.clone();
        let mut parts = Vec::new();
        for output in outputs {
            let Some(geometry) = self.meow.layout.monitor(&output.name()).map(|m| m.geometry)
            else {
                continue;
            };
            let scale = output.current_scale().fractional_scale();
            match crate::backend::capture_output(self, &output) {
                Ok(image) => {
                    info!(
                        "captured {}: {}×{} px for {}×{} at scale {scale}",
                        output.name(),
                        image.size.w,
                        image.size.h,
                        geometry.size.w,
                        geometry.size.h,
                    );
                    parts.push(Part {
                        image,
                        geometry,
                        scale,
                    });
                }
                Err(err) => {
                    warn!("cannot take a screenshot of {}: {err}", output.name());
                    return None;
                }
            }
        }
        Some(parts)
    }

    fn start_region_picker(&mut self, dest: Option<ScreenshotDest>) {
        let outputs = self.meow.outputs.clone();
        let Some(parts) = self.capture_all() else {
            return;
        };
        let mut frozen = HashMap::new();
        for (output, part) in outputs.iter().zip(parts) {
            let buffer = Picture::new(
                &part.image.pixels,
                Fourcc::Xbgr8888,
                (part.image.size.w, part.image.size.h),
            );
            frozen.insert(
                output.name(),
                Frozen {
                    image: part.image,
                    buffer,
                    geometry: part.geometry,
                    scale: part.scale,
                    ids: std::array::from_fn(|_| Id::new()),
                },
            );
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
            selection: None,
            pointer,
            dest,
            toolbar: None,
        });
        self.meow.cursor_status = CursorImageStatus::Named(CursorIcon::Crosshair);
        // Nothing under the pointer gets its events meanwhile.
        self.pointer_to(None);
        self.queue_redraw_all();
    }

    pub fn region_picker_motion(&mut self, pos: Point<f64, Logical>) {
        let screen = self.screen_bounds();
        let Some(picker) = &mut self.meow.region_picker else {
            return;
        };
        picker.pointer = pos;
        if let Some(anchor) = picker.anchor {
            picker.selection = screen.and_then(|s| span(anchor, pos, s));
            return;
        }
        let hovered = picker
            .toolbar
            .as_ref()
            .and_then(|t| t.buttons.iter().position(|(_, r)| r.to_f64().contains(pos)));
        let over = picker
            .toolbar
            .as_ref()
            .is_some_and(|t| t.rect.to_f64().contains(pos));
        self.meow.cursor_status = CursorImageStatus::Named(if over {
            CursorIcon::Default
        } else {
            CursorIcon::Crosshair
        });
        if picker
            .toolbar
            .as_ref()
            .is_some_and(|t| t.hovered != hovered)
        {
            self.show_toolbar(hovered);
        }
    }

    /// A mouse button while picking: left drags out an area (or picks
    /// what it clicks, or a toolbar button), the others cancel.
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
            if let Some(t) = &picker.toolbar
                && t.rect.to_f64().contains(pos)
            {
                let clicked = t.buttons.iter().find(|(_, r)| r.to_f64().contains(pos));
                if let Some(&(dest, _)) = clicked {
                    self.end_region_picker(Some(dest));
                }
                return;
            }
            picker.anchor = Some(pos);
            picker.selection = None;
            picker.toolbar = None;
            return;
        }
        let Some(anchor) = picker.anchor.take() else {
            return;
        };
        let moved = (pos.x - anchor.x).abs().max((pos.y - anchor.y).abs());
        if moved < CLICK {
            // A click: the window under it (border included), or the
            // whole monitor.
            let screen = self.screen_bounds();
            let window = self
                .meow
                .window_under(pos)
                .and_then(|w| self.meow.layout.tile(&w).map(|t| t.geometry))
                .zip(screen)
                .and_then(|(w, s)| w.intersection(s));
            let monitor = self.meow.layout.monitor_at(pos).map(|m| m.geometry);
            if let Some(picker) = &mut self.meow.region_picker {
                picker.selection = window.or(monitor);
            }
        }
        self.area_picked();
    }

    /// Enter or Space takes the area (or the monitor under the pointer),
    /// C copies it, S saves it, A picks every monitor, Escape cancels.
    /// Returns whether the key was for the picker.
    pub fn region_picker_key(&mut self, keysym: u32) -> bool {
        use smithay::input::keyboard::keysyms;
        if self.meow.region_picker.is_none() {
            return false;
        }
        match keysym {
            keysyms::KEY_Escape => self.end_region_picker(None),
            keysyms::KEY_Return | keysyms::KEY_KP_Enter | keysyms::KEY_space => {
                let dest = self
                    .meow
                    .region_picker
                    .as_ref()
                    .and_then(|p| p.dest)
                    .unwrap_or_else(|| config_dest(&self.meow.config.screenshot));
                self.end_region_picker(Some(dest));
            }
            keysyms::KEY_c | keysyms::KEY_C => self.end_region_picker(Some(ScreenshotDest::Copy)),
            keysyms::KEY_s | keysyms::KEY_S => self.end_region_picker(Some(ScreenshotDest::Save)),
            keysyms::KEY_a | keysyms::KEY_A => {
                let screen = self.screen_bounds();
                if let Some(picker) = &mut self.meow.region_picker {
                    picker.anchor = None;
                    picker.selection = screen;
                }
                self.area_picked();
            }
            _ => {}
        }
        true
    }

    /// An area is picked: taken at once if the action said where it goes,
    /// otherwise the toolbar asks.
    fn area_picked(&mut self) {
        let Some(picker) = &self.meow.region_picker else {
            return;
        };
        match picker.dest {
            Some(dest) if picker.selection.is_some() => self.end_region_picker(Some(dest)),
            _ => self.show_toolbar(None),
        }
    }

    /// Every monitor's area together.
    fn screen_bounds(&self) -> Option<Rect> {
        bounds(self.meow.layout.monitors().iter().map(|m| m.geometry))
    }

    /// Draws the toolbar for the picked area, `hovered` button lit.
    fn show_toolbar(&mut self, hovered: Option<usize>) {
        let Some(sel) = self.meow.region_picker.as_ref().and_then(|p| p.selection) else {
            return;
        };
        // On the monitor with the area's middle.
        let middle = sel.loc.to_f64() + sel.size.to_f64().downscale(2.0).to_point();
        let Some(mon) = self
            .meow
            .layout
            .monitor_at(middle)
            .or_else(|| self.meow.layout.active_monitor())
        else {
            return;
        };
        let (name, geo) = (mon.name.clone(), mon.geometry);
        let Some(output) = self.meow.output_by_name(&name) else {
            return;
        };
        let scale = output.current_scale().fractional_scale();
        // The picture's size in pixels: the sharpest monitor it covers.
        let px_scale = self
            .meow
            .region_picker
            .as_ref()
            .map(|p| {
                p.frozen
                    .values()
                    .filter(|f| f.geometry.overlaps(sel))
                    .map(|f| f.scale)
                    .fold(1.0_f64, f64::max)
            })
            .unwrap_or(scale);
        let size_label = format!(
            "{} × {}",
            (f64::from(sel.size.w) * px_scale).round(),
            (f64::from(sel.size.h) * px_scale).round()
        );
        let default = config_dest(&self.meow.config.screenshot);
        let shell = &self.meow.config.shell;
        let colors = ToolbarColors {
            panel: shell.theme.panel,
            fg: shell.theme.foreground,
            dim: shell.theme.dim,
            surface: shell.theme.surface,
            hover: shell.theme.hover,
            accent: shell
                .theme
                .accent
                .unwrap_or(self.meow.config.decoration.border.active),
        };
        let (family, font_size, radius) = (
            shell.font.clone(),
            shell.font_size,
            shell.theme.panel_radius,
        );
        let text = self.meow.text.get_or_insert_with(|| Text::new(&family));
        text.set_family(&family);
        let buttons = [
            (ScreenshotDest::Copy, "Copy"),
            (ScreenshotDest::Save, "Save"),
            (ScreenshotDest::Both, "Copy & save"),
        ];
        let Some(drawn) = draw_toolbar(
            text,
            scale as f32,
            font_size,
            radius,
            colors,
            &size_label,
            &buttons,
            default,
            hovered,
        ) else {
            return;
        };
        // Under the area if there is room, else above it, else inside it.
        let (w, h) = (drawn.size.w, drawn.size.h);
        let x = (sel.loc.x + sel.size.w / 2 - w / 2).clamp(
            geo.loc.x + 8,
            (geo.loc.x + geo.size.w - w - 8).max(geo.loc.x + 8),
        );
        let below = sel.loc.y + sel.size.h + TOOLBAR_GAP;
        let above = sel.loc.y - TOOLBAR_GAP - h;
        let y = if below + h <= geo.loc.y + geo.size.h - 8 {
            below
        } else if above >= geo.loc.y + 8 {
            above
        } else {
            (sel.loc.y + sel.size.h - TOOLBAR_GAP - h).max(geo.loc.y + 8)
        };
        let origin = Point::<i32, Logical>::from((x, y));
        let toolbar = Toolbar {
            monitor: name,
            rect: Rect::new(origin, drawn.size),
            buttons: drawn
                .buttons
                .into_iter()
                .map(|(d, r)| (d, Rect::new(r.loc + origin, r.size)))
                .collect(),
            hovered,
            buffer: Picture::new(
                drawn.pixmap.data(),
                Fourcc::Abgr8888,
                (drawn.pixmap.width() as i32, drawn.pixmap.height() as i32),
            ),
        };
        if let Some(picker) = &mut self.meow.region_picker {
            picker.toolbar = Some(toolbar);
        }
    }

    /// Closes the picker, sending the area (or the monitor under the
    /// pointer) to `dest`; `None` cancels.
    pub(crate) fn end_region_picker(&mut self, dest: Option<ScreenshotDest>) {
        let Some(picker) = self.meow.region_picker.take() else {
            return;
        };
        self.meow.cursor_status = CursorImageStatus::default_named();
        self.queue_redraw_all();
        // Give the pointer back to whatever is under it.
        let under = self
            .meow
            .seat
            .get_pointer()
            .and_then(|p| self.meow.surface_under(p.current_location()));
        self.pointer_to(under);

        let Some(dest) = dest else {
            return;
        };
        let area = picker.selection.or_else(|| {
            picker
                .frozen
                .values()
                .find(|f| f.geometry.to_f64().contains(picker.pointer))
                .map(|f| f.geometry)
        });
        let Some(area) = area else {
            return;
        };
        let parts = picker
            .frozen
            .into_values()
            .map(|f| Part {
                image: f.image,
                geometry: f.geometry,
                scale: f.scale,
            })
            .collect();
        self.save_screenshot(Shot::Area(parts, area), dest);
    }

    /// Puts the screenshot together, encodes it and saves it on a worker
    /// thread; copying happens when it comes back.
    fn save_screenshot(&self, shot: Shot, dest: ScreenshotDest) {
        let cfg = &self.meow.config.screenshot;
        let path = dest
            .save()
            .then(|| unique(&expand_home(&strftime(&cfg.path))));
        let copy = dest.copy();
        let sender = self.meow.screenshot_saver.sender.clone();
        let spawned = std::thread::Builder::new()
            .name("screenshot".into())
            .spawn(move || {
                let (image, opaque) = match shot {
                    Shot::Image(image, opaque) => (image, opaque),
                    Shot::Area(parts, area) => match compose(&parts, area) {
                        Some(done) => done,
                        None => {
                            warn!("the screenshot area is off every monitor");
                            return;
                        }
                    },
                };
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
                    copy,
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
        if saved.copy {
            set_data_device_selection(
                &self.meow.display_handle,
                &self.meow.seat,
                vec!["image/png".into()],
                saved.png,
            );
        }
        if self.meow.config.screenshot.notify {
            let summary = match (saved.copy, &saved.path) {
                (true, Some(_)) => "Screenshot copied and saved",
                (false, Some(_)) => "Screenshot saved",
                (true, None) => "Screenshot copied",
                (false, None) => return,
            };
            let body = saved
                .path
                .as_ref()
                .map(|p| tilde(p))
                .unwrap_or_else(|| "Paste it anywhere".into());
            self.meow
                .services
                .screenshot_note(summary.into(), body, saved.path.clone());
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

/// `path` with the home folder written `~`.
fn tilde(path: &Path) -> String {
    match std::env::var_os("HOME").map(PathBuf::from) {
        Some(home) => match path.strip_prefix(&home) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        },
        None => path.display().to_string(),
    }
}

/// The rectangle covering all of `rects`.
fn bounds(rects: impl Iterator<Item = Rect>) -> Option<Rect> {
    rects.reduce(|a, b| a.merge(b))
}

/// The rectangle between two points, cut to `within`.
fn span(a: Point<f64, Logical>, b: Point<f64, Logical>, within: Rect) -> Option<Rect> {
    let w = within.to_f64();
    let clamp = |p: Point<f64, Logical>| -> Point<f64, Logical> {
        (
            p.x.clamp(w.loc.x, w.loc.x + w.size.w),
            p.y.clamp(w.loc.y, w.loc.y + w.size.h),
        )
            .into()
    };
    let (a, b) = (clamp(a), clamp(b));
    let (x0, y0) = (a.x.min(b.x).round() as i32, a.y.min(b.y).round() as i32);
    let (x1, y1) = (a.x.max(b.x).round() as i32, a.y.max(b.y).round() as i32);
    (x1 - x0 >= 1 && y1 - y0 >= 1).then(|| Rect::new((x0, y0).into(), (x1 - x0, y1 - y0).into()))
}

/// `area` (global) from the monitors' pictures: at the scale of the
/// sharpest monitor it covers, with what lies between monitors left
/// see-through. Returns the picture and whether it is fully opaque.
fn compose(parts: &[Part], area: Rect) -> Option<(Image, bool)> {
    let touched: Vec<(&Part, Rect)> = parts
        .iter()
        .filter_map(|p| p.geometry.intersection(area).map(|r| (p, r)))
        .collect();
    // Within one monitor: its own pixels, untouched.
    if let [(p, r)] = touched[..]
        && r == area
    {
        let local = (area.loc - p.geometry.loc).to_f64();
        let start = local.to_physical(p.scale).to_i32_round::<i32>();
        let end = (local + area.size.to_f64().to_point())
            .to_physical(p.scale)
            .to_i32_round::<i32>();
        let px = Rectangle::new(start, (end.x - start.x, end.y - start.y).into());
        let image = p.image.crop(px);
        return (image.size.w > 0 && image.size.h > 0).then_some((image, true));
    }
    let s = touched.iter().map(|(p, _)| p.scale).reduce(f64::max)?;
    let w = (f64::from(area.size.w) * s).round() as i32;
    let h = (f64::from(area.size.h) * s).round() as i32;
    if w <= 0 || h <= 0 {
        return None;
    }
    let mut pixels = vec![0u8; w as usize * h as usize * 4];
    let mut covered = 0i64;
    for (p, r) in &touched {
        covered += i64::from(r.size.w) * i64::from(r.size.h);
        let to_px = |v: i32, from: i32| (f64::from(v - from) * s).round() as i32;
        let (x0, x1) = (
            to_px(r.loc.x, area.loc.x),
            to_px(r.loc.x + r.size.w, area.loc.x).min(w),
        );
        let (y0, y1) = (
            to_px(r.loc.y, area.loc.y),
            to_px(r.loc.y + r.size.h, area.loc.y).min(h),
        );
        // The monitor's pixels per picture pixel, and where the picture's
        // first pixel falls on the monitor.
        let k = p.scale / s;
        let ox = f64::from(area.loc.x - p.geometry.loc.x) * p.scale;
        let oy = f64::from(area.loc.y - p.geometry.loc.y) * p.scale;
        for y in y0.max(0)..y1 {
            let sy = oy + (f64::from(y) + 0.5) * k - 0.5;
            let row = y as usize * w as usize * 4;
            for x in x0.max(0)..x1 {
                let sx = ox + (f64::from(x) + 0.5) * k - 0.5;
                let i = row + x as usize * 4;
                pixels[i..i + 4].copy_from_slice(&sample(&p.image, sx, sy));
            }
        }
    }
    let opaque = covered == i64::from(area.size.w) * i64::from(area.size.h);
    Some((
        Image {
            pixels,
            size: (w, h).into(),
        },
        opaque,
    ))
}

/// The color at (`x`, `y`) between pixel centers, bilinear, clamped to the
/// edges.
fn sample(image: &Image, x: f64, y: f64) -> [u8; 4] {
    let (iw, ih) = (image.size.w, image.size.h);
    let x = x.clamp(0.0, f64::from(iw - 1));
    let y = y.clamp(0.0, f64::from(ih - 1));
    let (x0, y0) = (x.floor() as i32, y.floor() as i32);
    let (x1, y1) = ((x0 + 1).min(iw - 1), (y0 + 1).min(ih - 1));
    let (fx, fy) = (x - f64::from(x0), y - f64::from(y0));
    let at = |x: i32, y: i32| {
        let i = (y as usize * iw as usize + x as usize) * 4;
        &image.pixels[i..i + 4]
    };
    let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
    std::array::from_fn(|ch| {
        let top = f64::from(a[ch]) * (1.0 - fx) + f64::from(b[ch]) * fx;
        let bottom = f64::from(c[ch]) * (1.0 - fx) + f64::from(d[ch]) * fx;
        (top * (1.0 - fy) + bottom * fy).round() as u8
    })
}

#[derive(Clone, Copy)]
struct ToolbarColors {
    panel: Color,
    fg: Color,
    dim: Color,
    surface: Color,
    hover: Color,
    accent: Color,
}

struct DrawnToolbar {
    pixmap: Pixmap,
    size: Size<i32, Logical>,
    /// Relative to the toolbar, logical.
    buttons: Vec<(ScreenshotDest, Rect)>,
}

fn paint(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c.r, c.g, c.b, c.a);
    p.anti_alias = true;
    p
}

/// The toolbar: the area's size, then a button per destination; the
/// default one in the accent color.
#[allow(clippy::too_many_arguments)]
fn draw_toolbar(
    text: &mut Text,
    scale: f32,
    font_size: f32,
    radius: f32,
    c: ToolbarColors,
    size_label: &str,
    buttons: &[(ScreenshotDest, &str)],
    default: ScreenshotDest,
    hovered: Option<usize>,
) -> Option<DrawnToolbar> {
    let label_style = TextStyle {
        size: font_size,
        bold: false,
        color: c.dim,
    };
    // The highlighted button's text in the panel's color, for contrast.
    let button_style = |on: bool| TextStyle {
        size: font_size,
        bold: on,
        color: if on {
            Color { a: 0xff, ..c.panel }
        } else {
            c.fg
        },
    };
    // Logical sizes.
    let (pad, gap, button_pad) = (8.0_f32, 6.0_f32, 14.0_f32);
    let line = text.line_height(button_style(true), scale) / scale;
    let button_h = (line + 14.0).ceil();
    let h = button_h + 2.0 * pad;
    let label_w = text.width(size_label, label_style, scale) / scale;
    let mut x = pad + 6.0 + label_w + 14.0;
    let mut placed = Vec::new();
    for (i, (dest, name)) in buttons.iter().enumerate() {
        let bw = (text.width(name, button_style(true), scale) / scale + 2.0 * button_pad).ceil();
        placed.push((i, *dest, *name, x, bw));
        x += bw + gap;
    }
    let w = (x - gap + pad).ceil();
    let (pw, ph) = ((w * scale).round() as u32, (h * scale).round() as u32);
    let mut pix = Pixmap::new(pw, ph)?;
    let sk = SkTransform::from_scale(scale, scale);
    let card = crate::osd::rounded(0.0, 0.0, w, h, radius)?;
    pix.fill_path(
        &card,
        &paint(Color { a: 0xf5, ..c.panel }),
        FillRule::Winding,
        sk,
        None,
    );
    let clip = (0, 0, pw as i32, ph as i32);
    let label_y = (h - text.line_height(label_style, scale) / scale) / 2.0;
    text.draw(
        &mut pix,
        size_label,
        label_style,
        scale,
        (pad + 6.0) * scale,
        label_y * scale,
        clip,
    );
    let mut rects = Vec::new();
    for (i, dest, name, bx, bw) in placed {
        let on = dest == default;
        let fill = match (on, hovered == Some(i)) {
            (true, true) => Color {
                a: 0xff,
                ..c.accent
            },
            (true, false) => Color {
                a: 0xc0,
                ..c.accent
            },
            (false, true) => c.hover,
            (false, false) => c.surface,
        };
        let shape = crate::osd::rounded(bx, pad, bw, button_h, (radius - pad / 2.0).max(4.0))?;
        pix.fill_path(&shape, &paint(fill), FillRule::Winding, sk, None);
        let style = button_style(on);
        let tw = text.width(name, style, scale) / scale;
        let ty = pad + (button_h - text.line_height(style, scale) / scale) / 2.0;
        text.draw(
            &mut pix,
            name,
            style,
            scale,
            (bx + (bw - tw) / 2.0) * scale,
            ty * scale,
            clip,
        );
        rects.push((
            dest,
            Rect::new(
                (bx.round() as i32, pad.round() as i32).into(),
                (bw.round() as i32, button_h.round() as i32).into(),
            ),
        ));
    }
    Some(DrawnToolbar {
        pixmap: pix,
        size: Size::from((w as i32, h as i32)),
        buttons: rects,
    })
}

impl Meow {
    /// The picker on `output`, topmost first: the toolbar, the area's
    /// edges, the dimming around it, and the frozen picture.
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
        let fractional = output.current_scale().fractional_scale();
        let scale = Scale::from(fractional);
        let geo = mon.geometry;
        let size = geo.size;
        let solid = |id: &Id, r: Rect, color: [f32; 4]| {
            MeowElement::Solid(SolidColorRenderElement::new(
                id.clone(),
                r.to_physical_precise_round(scale),
                CommitCounter::default(),
                color,
                Kind::Unspecified,
            ))
        };
        let rect = |x: i32, y: i32, w: i32, h: i32| Rect::new((x, y).into(), (w, h).into());
        // Global to this monitor's coordinates, if on it.
        let local = |r: Rect| {
            r.intersection(geo)
                .map(|r| Rect::new(r.loc - geo.loc, r.size))
        };

        if let Some(t) = picker.toolbar.as_ref().filter(|t| t.monitor == name)
            && let Ok(elem) = t.buffer.element(
                renderer,
                (t.rect.loc - geo.loc).to_f64().to_physical(fractional),
                None,
                t.rect.size,
                Kind::Unspecified,
            )
        {
            out.push(MeowElement::Memory(elem));
        }

        match picker.selection {
            Some(sel) => {
                let (x, y, w, h) = (sel.loc.x, sel.loc.y, sel.size.w, sel.size.h);
                let edges = [
                    rect(x - 2, y - 2, w + 4, 2),
                    rect(x - 2, y + h, w + 4, 2),
                    rect(x - 2, y, 2, h),
                    rect(x + w, y, 2, h),
                ];
                for (r, id) in edges.into_iter().zip(&frozen.ids[4..]) {
                    if let Some(r) = local(r) {
                        out.push(solid(id, r, EDGE));
                    }
                }
                match local(sel) {
                    Some(s) => {
                        let (x, y, w, h) = (s.loc.x, s.loc.y, s.size.w, s.size.h);
                        let dims = [
                            rect(0, 0, size.w, y),
                            rect(0, y + h, size.w, size.h - y - h),
                            rect(0, y, x, h),
                            rect(x + w, y, size.w - x - w, h),
                        ];
                        for (r, id) in dims.into_iter().zip(&frozen.ids[..4]) {
                            if r.size.w > 0 && r.size.h > 0 {
                                out.push(solid(id, r, DIM));
                            }
                        }
                    }
                    None => out.push(solid(&frozen.ids[0], rect(0, 0, size.w, size.h), DIM)),
                }
            }
            None => out.push(solid(&frozen.ids[0], rect(0, 0, size.w, size.h), DIM)),
        }
        if let Ok(elem) =
            frozen
                .buffer
                .element(renderer, (0.0, 0.0).into(), None, size, Kind::Unspecified)
        {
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

    /// A monitor whose every pixel is `red`.
    fn flat(red: u8, x: i32, w: i32, h: i32, scale: f64) -> Part {
        let (pw, ph) = (
            (f64::from(w) * scale).round() as i32,
            (f64::from(h) * scale).round() as i32,
        );
        Part {
            image: Image {
                pixels: [red, 0, 0, 255].repeat((pw * ph) as usize),
                size: (pw, ph).into(),
            },
            geometry: Rect::new((x, 0).into(), (w, h).into()),
            scale,
        }
    }

    fn reds(img: &Image) -> Vec<u8> {
        img.pixels.chunks(4).map(|p| p[0]).collect()
    }

    #[test]
    fn composes_across_monitors() {
        // Side by side: a 1× monitor and a 2× one.
        let parts = [flat(10, 0, 100, 50, 1.0), flat(200, 100, 100, 50, 2.0)];

        // On one monitor: its own pixels at its scale.
        let (img, opaque) = compose(&parts, Rect::new((110, 10).into(), (20, 10).into())).unwrap();
        assert_eq!(img.size, (40, 20).into());
        assert!(opaque && reds(&img).iter().all(|r| *r == 200));

        // Across both: at the sharper scale, each half from its monitor.
        let (img, opaque) = compose(&parts, Rect::new((90, 0).into(), (20, 10).into())).unwrap();
        assert_eq!(img.size, (40, 20).into());
        assert!(opaque);
        let row: Vec<u8> = reds(&img)[..40].to_vec();
        assert!(row[..20].iter().all(|r| *r == 10), "{row:?}");
        assert!(row[20..].iter().all(|r| *r == 200), "{row:?}");

        // A gap between monitors stays see-through.
        let gapped = [flat(10, 0, 100, 50, 1.0), flat(200, 150, 100, 50, 1.0)];
        let (img, opaque) = compose(&gapped, Rect::new((0, 0).into(), (250, 50).into())).unwrap();
        assert!(!opaque);
        assert_eq!(img.pixels[(120 * 4) + 3], 0, "the gap");

        // Off every monitor: nothing.
        assert!(compose(&parts, Rect::new((500, 0).into(), (10, 10).into())).is_none());
    }

    #[test]
    fn spans_are_cut_to_the_screen() {
        let screen = Rect::new((0, 0).into(), (100, 100).into());
        let r = span((90.0, 90.0).into(), (150.0, -20.0).into(), screen).unwrap();
        assert_eq!(r, Rect::new((90, 0).into(), (10, 90).into()));
        assert!(span((5.0, 5.0).into(), (5.2, 50.0).into(), screen).is_none());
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
