//! The wallpaper: an image behind everything, fitted to each monitor.
//!
//! Decoding and scaling run on a worker thread; the result comes back over a
//! channel as a ready-to-draw buffer at the monitor's pixel size. Until then
//! (and when no wallpaper is set) the background color shows.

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
}

#[derive(Default)]
struct Entry {
    /// What should be shown.
    wanted: Option<Key>,
    /// What is shown, possibly older than `wanted` while it loads.
    shown: Option<(Key, MemoryRenderBuffer)>,
    /// `wanted` is being loaded, or failed to.
    requested: bool,
}

pub struct Wallpapers {
    entries: RefCell<HashMap<String, Entry>>,
    sender: Sender<Ready>,
}

struct Ready {
    output: String,
    key: Key,
    pixels: Result<Vec<u8>, String>,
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
                Ok(pixels) => {
                    let size = ready.key.size;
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
                    entry.shown = Some((ready.key, buffer));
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
        entry.shown.as_ref().map(|(k, b)| (b.clone(), k.size))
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

/// The wallpaper at the monitor's size: RGBX bytes, row by row.
fn render(key: &Key) -> Result<Vec<u8>, String> {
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
    Ok(out.into_raw())
}

/// The kind of element a wallpaper is.
pub const KIND: Kind = Kind::Unspecified;
