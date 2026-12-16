//! The wallpaper: an image behind everything, fitted to each monitor.
//!
//! Decoding and scaling run on a worker thread; the result comes back over a
//! channel as a ready-to-draw buffer at the monitor's pixel size. Until then
//! (and when no wallpaper is set) the background color shows.
//!
//! With blur in use, the worker also makes a blurred copy (at a fraction of
//! the size; the GPU's filtering smooths it back up): what blurred windows
//! show behind them.

use std::{
    cell::RefCell,
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use image::{RgbaImage, imageops::FilterType};
use meowm_config::{Color, WallpaperMode, expand_home};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::element::{Kind, memory::MemoryRenderBuffer},
    },
    output::Output,
    reexports::calloop::{
        LoopHandle,
        channel::{self, Channel, Sender},
    },
    utils::{Buffer, Physical, Rectangle, Size, Transform},
};
use tracing::{debug, warn};

use crate::state::{Meow, State};

/// Per-monitor look, from its `[[output]]` settings; kept in the output's
/// user data. Unset fields fall back to the global config.
#[derive(Debug, Clone, Default)]
pub struct OutputLook {
    pub background: Option<Color>,
    pub wallpaper: Option<String>,
}

pub fn set_look(output: &Output, look: OutputLook) {
    let cell = output
        .user_data()
        .get_or_insert(|| RefCell::new(OutputLook::default()));
    *cell.borrow_mut() = look;
}

pub fn look(output: &Output) -> OutputLook {
    output
        .user_data()
        .get::<RefCell<OutputLook>>()
        .map(|l| l.borrow().clone())
        .unwrap_or_default()
}

/// What a monitor's wallpaper buffer was made from.
#[derive(Debug, Clone, PartialEq)]
struct Key {
    path: PathBuf,
    mode: WallpaperMode,
    size: Size<i32, Physical>,
    background: Color,
    /// Blur radius in pixels; 0: no blurred copy.
    blur: u32,
}

/// What blurred windows show behind them: a buffer covering the whole
/// monitor, `size` pixels big.
#[derive(Clone)]
pub struct Backdrop {
    pub buffer: MemoryRenderBuffer,
    pub size: Size<i32, Buffer>,
}

#[derive(Default)]
struct Entry {
    /// What should be shown.
    wanted: Option<Key>,
    /// What is shown, possibly older than `wanted` while it loads.
    shown: Option<(Key, MemoryRenderBuffer, Option<Backdrop>)>,
    /// `wanted` is being loaded, or failed to.
    requested: bool,
}

pub struct Wallpapers {
    entries: RefCell<HashMap<String, Entry>>,
    sender: Sender<Ready>,
    /// The backdrop without a wallpaper: one pixel of the background color.
    solid: RefCell<Option<(Color, Backdrop)>>,
}

/// RGBX bytes, and the blurred copy's with its size.
type Pixels = (Vec<u8>, Option<(Vec<u8>, Size<i32, Buffer>)>);

struct Ready {
    output: String,
    key: Key,
    pixels: Result<Pixels, String>,
}

impl Wallpapers {
    pub fn new(handle: &LoopHandle<'static, State>) -> Self {
        let (sender, channel): (Sender<Ready>, Channel<Ready>) = channel::channel();
        handle
            .insert_source(channel, |event, _, state| {
                if let channel::Event::Msg(ready) = event {
                    state.wallpaper_ready(ready);
                }
            })
            .expect("cannot watch the wallpaper channel");
        Self {
            entries: RefCell::new(HashMap::new()),
            sender,
            solid: RefCell::new(None),
        }
    }
}

impl State {
    fn wallpaper_ready(&mut self, ready: Ready) {
        let output = {
            let mut entries = self.meow.wallpapers.entries.borrow_mut();
            let Some(entry) = entries.get_mut(&ready.output) else {
                return;
            };
            if entry.wanted.as_ref() != Some(&ready.key) {
                return; // Superseded meanwhile.
            }
            match ready.pixels {
                Ok((pixels, blurred)) => {
                    let size = ready.key.size;
                    let backdrop = blurred.map(|(px, size)| Backdrop {
                        buffer: MemoryRenderBuffer::from_slice(
                            &px,
                            Fourcc::Xbgr8888,
                            (size.w, size.h),
                            1,
                            Transform::Normal,
                            None,
                        ),
                        size,
                    });
                    let buffer = MemoryRenderBuffer::from_slice(
                        &pixels,
                        Fourcc::Xbgr8888,
                        (size.w, size.h),
                        1,
                        Transform::Normal,
                        Some(vec![Rectangle::<i32, Buffer>::from_size(
                            (size.w, size.h).into(),
                        )]),
                    );
                    entry.shown = Some((ready.key, buffer, backdrop));
                }
                Err(err) => {
                    warn!("wallpaper {}: {err}", ready.key.path.display());
                    entry.shown = None;
                }
            }
            self.meow.output_by_name(&ready.output).cloned()
        };
        if let Some(output) = output {
            self.queue_redraw(&output);
        }
    }
}

impl Meow {
    /// The wallpaper buffer for `output` and its size in pixels, if there
    /// is one to show; starts loading it when the wallpaper or the monitor
    /// changed. While a new one loads, the old one (maybe another size) is
    /// returned.
    pub fn wallpaper(&self, output: &Output) -> Option<(MemoryRenderBuffer, Size<i32, Physical>)> {
        let look = look(output);
        let path = look
            .wallpaper
            .as_deref()
            .or(self.config.wallpaper.path.as_deref())?;
        let mode = output.current_mode()?;
        let size = output.current_transform().transform_size(mode.size);
        let key = Key {
            path: expand_home(path),
            mode: self.config.wallpaper.mode,
            size,
            background: look.background.unwrap_or(self.config.decoration.background),
            blur: if self.blur_in_use() {
                let scale = output.current_scale().fractional_scale();
                (f64::from(self.config.decoration.blur.radius) * scale).round() as u32
            } else {
                0
            },
        };

        let mut entries = self.wallpapers.entries.borrow_mut();
        let entry = entries.entry(output.name()).or_default();
        if entry.wanted.as_ref() != Some(&key) {
            entry.wanted = Some(key.clone());
            entry.requested = false;
        }
        if !entry.requested {
            entry.requested = true;
            let sender = self.wallpapers.sender.clone();
            let name = output.name();
            let job = key.clone();
            std::thread::Builder::new()
                .name("wallpaper".into())
                .spawn(move || {
                    let pixels = render(&job);
                    let _ = sender.send(Ready {
                        output: name,
                        key: job,
                        pixels,
                    });
                })
                .ok()?;
        }
        entry.shown.as_ref().map(|(k, b, _)| (b.clone(), k.size))
    }

    /// Whether anything may be blurred, so the blurred wallpaper is needed.
    pub fn blur_in_use(&self) -> bool {
        self.config.decoration.blur.enable
            || self.config.rules.iter().any(|r| r.blur == Some(true))
            || self.config.layer_rules.iter().any(|r| r.blur == Some(true))
    }

    /// What blurred windows on `output` show behind them, once ready.
    /// Call after [`Meow::wallpaper`], which starts making it.
    pub fn backdrop(&self, output: &Output) -> Option<Backdrop> {
        let look = look(output);
        if look
            .wallpaper
            .as_deref()
            .or(self.config.wallpaper.path.as_deref())
            .is_some()
        {
            let entries = self.wallpapers.entries.borrow();
            return entries
                .get(&output.name())
                .and_then(|e| e.shown.as_ref())
                .and_then(|(_, _, b)| b.clone());
        }
        // No wallpaper: a blurred plain color is that color.
        let color = look.background.unwrap_or(self.config.decoration.background);
        let mut solid = self.wallpapers.solid.borrow_mut();
        if solid.as_ref().is_none_or(|(c, _)| *c != color) {
            let px = [color.r, color.g, color.b, 255];
            let backdrop = Backdrop {
                buffer: MemoryRenderBuffer::from_slice(
                    &px,
                    Fourcc::Xbgr8888,
                    (1, 1),
                    1,
                    Transform::Normal,
                    None,
                ),
                size: (1, 1).into(),
            };
            *solid = Some((color, backdrop));
        }
        solid.as_ref().map(|(_, b)| b.clone())
    }

    /// Forgets monitors that are gone.
    pub fn prune_wallpapers(&self) {
        let names: Vec<String> = self
            .layout
            .monitors()
            .iter()
            .map(|m| m.name.clone())
            .collect();
        self.wallpapers
            .entries
            .borrow_mut()
            .retain(|name, _| names.contains(name));
    }
}

/// The last image decoded, so several monitors with the same wallpaper
/// decode it once.
static DECODED: Mutex<Option<(PathBuf, Arc<RgbaImage>)>> = Mutex::new(None);

fn decode(path: &PathBuf) -> Result<Arc<RgbaImage>, String> {
    let mut last = DECODED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((p, img)) = last.as_ref()
        && p == path
    {
        return Ok(img.clone());
    }
    let started = std::time::Instant::now();
    let img = image::ImageReader::open(path)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .decode()
        .map_err(|e| e.to_string())?
        .into_rgba8();
    debug!(
        "decoded {} ({}x{}) in {:?}",
        path.display(),
        img.width(),
        img.height(),
        started.elapsed()
    );
    let img = Arc::new(img);
    *last = Some((path.clone(), img.clone()));
    Ok(img)
}

/// The wallpaper at the monitor's size (RGBX bytes, row by row), and its
/// blurred copy if wanted.
fn render(key: &Key) -> Result<Pixels, String> {
    let out = fit(key)?;
    let blurred = (key.blur > 0).then(|| {
        let started = std::time::Instant::now();
        let b = blur(&out, key.blur);
        debug!("blurred the wallpaper in {:?}", started.elapsed());
        b
    });
    Ok((out.into_raw(), blurred))
}

/// `img` blurred by about `radius` pixels: shrunk first (blurring a small
/// image is cheap and the result is smooth anyway), then three box blurs
/// each way, which come close to a gaussian. RGBX bytes and the size.
fn blur(img: &RgbaImage, radius: u32) -> (Vec<u8>, Size<i32, Buffer>) {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let step = (radius / 6).clamp(1, 16) as usize;
    let r = ((radius as usize) / step / 2).max(1);
    let (bw, bh) = (w.div_ceil(step), h.div_ceil(step));
    // Average each step×step block.
    let src = img.as_raw();
    let mut px = vec![0f32; bw * bh * 3];
    for by in 0..bh {
        for bx in 0..bw {
            let mut sum = [0f32; 3];
            let mut n = 0f32;
            for y in by * step..((by + 1) * step).min(h) {
                for x in bx * step..((bx + 1) * step).min(w) {
                    let i = (y * w + x) * 4;
                    sum[0] += f32::from(src[i]);
                    sum[1] += f32::from(src[i + 1]);
                    sum[2] += f32::from(src[i + 2]);
                    n += 1.0;
                }
            }
            let o = (by * bw + bx) * 3;
            px[o..o + 3].copy_from_slice(&[sum[0] / n, sum[1] / n, sum[2] / n]);
        }
    }
    let mut tmp = vec![0f32; px.len()];
    for _ in 0..3 {
        box_blur(&px, &mut tmp, bw, bh, r, true);
        box_blur(&tmp, &mut px, bw, bh, r, false);
    }
    let mut out = Vec::with_capacity(bw * bh * 4);
    for c in px.as_chunks::<3>().0 {
        out.extend_from_slice(&[c[0] as u8, c[1] as u8, c[2] as u8, 255]);
    }
    (out, (bw as i32, bh as i32).into())
}

/// One box blur pass of radius `r` along rows (`horizontal`) or columns;
/// past the edges the edge pixel repeats.
fn box_blur(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize, horizontal: bool) {
    let (len, lines) = if horizontal { (w, h) } else { (h, w) };
    let at = |line: usize, i: usize| {
        let i = i.min(len - 1);
        if horizontal {
            line * w + i
        } else {
            i * w + line
        }
    };
    let n = (2 * r + 1) as f32;
    for line in 0..lines {
        for c in 0..3 {
            let mut sum = 0f32;
            for k in 0..=2 * r {
                // Window centered on 0: indices -r..=r, clamped.
                sum += src[at(line, k.saturating_sub(r)) * 3 + c];
            }
            for i in 0..len {
                dst[at(line, i) * 3 + c] = sum / n;
                let out = at(line, i.saturating_sub(r));
                let inn = at(line, i + r + 1);
                sum += src[inn * 3 + c] - src[out * 3 + c];
            }
        }
    }
}

/// The wallpaper fitted to the monitor's size.
fn fit(key: &Key) -> Result<RgbaImage, String> {
    let img = decode(&key.path)?;
    let (w, h) = (key.size.w.max(1) as u32, key.size.h.max(1) as u32);
    let bg = image::Rgba([key.background.r, key.background.g, key.background.b, 255]);
    let mut out = RgbaImage::from_pixel(w, h, bg);
    let (iw, ih) = (img.width().max(1), img.height().max(1));
    match key.mode {
        WallpaperMode::Stretch => {
            out = image::imageops::resize(&*img, w, h, FilterType::Triangle);
        }
        WallpaperMode::Fill | WallpaperMode::Fit => {
            let sx = f64::from(w) / f64::from(iw);
            let sy = f64::from(h) / f64::from(ih);
            let s = if key.mode == WallpaperMode::Fill {
                sx.max(sy)
            } else {
                sx.min(sy)
            };
            let (nw, nh) = (
                ((f64::from(iw) * s).round() as u32).max(1),
                ((f64::from(ih) * s).round() as u32).max(1),
            );
            let scaled = image::imageops::resize(&*img, nw, nh, FilterType::Triangle);
            let x = (i64::from(w) - i64::from(nw)) / 2;
            let y = (i64::from(h) - i64::from(nh)) / 2;
            image::imageops::overlay(&mut out, &scaled, x, y);
        }
        WallpaperMode::Center => {
            let x = (i64::from(w) - i64::from(iw)) / 2;
            let y = (i64::from(h) - i64::from(ih)) / 2;
            image::imageops::overlay(&mut out, &*img, x, y);
        }
        WallpaperMode::Tile => {
            for y in (0..h).step_by(ih as usize) {
                for x in (0..w).step_by(iw as usize) {
                    image::imageops::overlay(&mut out, &*img, i64::from(x), i64::from(y));
                }
            }
        }
    }
    // Opaque: whatever alpha the image had is ignored, the background
    // color was laid under it.
    Ok(out)
}

/// The kind of element a wallpaper is.
pub const KIND: Kind = Kind::Unspecified;
