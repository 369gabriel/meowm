//! The pointer image: xcursor themes, loaded lazily and cached per shape and
//! size so moving the pointer never touches the disk.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use smithay::{
    backend::{allocator::Fourcc, renderer::element::memory::MemoryRenderBuffer},
    input::pointer::CursorIcon,
    utils::{Physical, Point, Transform},
};
use tracing::warn;
use xcursor::{
    CursorTheme,
    parser::{Image, parse_xcursor},
};

pub struct CursorManager {
    theme: CursorTheme,
    size: u32,
    cache: RefCell<HashMap<(CursorIcon, u32), Rc<LoadedCursor>>>,
}

/// One cursor shape at one size, with every animation frame uploaded.
pub struct LoadedCursor {
    frames: Vec<(Image, MemoryRenderBuffer)>,
    total_delay: u32,
}

impl LoadedCursor {
    /// The frame to show at `millis`, and its hotspot in buffer pixels.
    pub fn frame(&self, millis: u32) -> (&MemoryRenderBuffer, Point<i32, Physical>, &Image) {
        let mut t = if self.total_delay == 0 {
            0
        } else {
            millis % self.total_delay
        };
        for (img, buf) in &self.frames {
            if t < img.delay || self.total_delay == 0 {
                return (buf, (img.xhot as i32, img.yhot as i32).into(), img);
            }
            t -= img.delay;
        }
        let (img, buf) = &self.frames[0];
        (buf, (img.xhot as i32, img.yhot as i32).into(), img)
    }

    pub fn is_animated(&self) -> bool {
        self.frames.len() > 1
    }
}

impl CursorManager {
    pub fn new(config: &meowm_config::Cursor) -> Self {
        let name = config
            .theme
            .clone()
            .or_else(|| {
                std::env::var("XCURSOR_THEME")
                    .ok()
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| "default".into());
        let size = config
            .size
            .or_else(|| {
                std::env::var("XCURSOR_SIZE")
                    .ok()
                    .and_then(|s| s.parse().ok())
            })
            .unwrap_or(24)
            .clamp(8, 256);
        Self {
            theme: CursorTheme::load(&name),
            size,
            cache: RefCell::default(),
        }
    }

    /// The cursor for `icon` at a scale. Falls back to the default arrow,
    /// then to a plain square if the theme has nothing at all.
    pub fn get(&self, icon: CursorIcon, scale: f64) -> Rc<LoadedCursor> {
        let px = (f64::from(self.size) * scale).round() as u32;
        if let Some(c) = self.cache.borrow().get(&(icon, px)) {
            return c.clone();
        }
        let loaded = Rc::new(
            self.load(icon, px)
                .or_else(|| self.load(CursorIcon::Default, px))
                .unwrap_or_else(|| fallback(px)),
        );
        self.cache.borrow_mut().insert((icon, px), loaded.clone());
        loaded
    }

    fn load(&self, icon: CursorIcon, px: u32) -> Option<LoadedCursor> {
        let path = std::iter::once(icon.name())
            .chain(icon.alt_names().iter().copied())
            .find_map(|name| self.theme.load_icon(name))?;
        let data = std::fs::read(&path)
            .map_err(|e| warn!("cannot read cursor {}: {e}", path.display()))
            .ok()?;
        let images = parse_xcursor(&data)?;

        // Pick the frames whose nominal size is closest to what we need.
        let nearest = images
            .iter()
            .min_by_key(|img| (i64::from(img.size) - i64::from(px)).abs())?
            .size;
        let frames: Vec<(Image, MemoryRenderBuffer)> = images
            .into_iter()
            .filter(|img| img.size == nearest)
            .map(|img| {
                let buf = MemoryRenderBuffer::from_slice(
                    &img.pixels_rgba,
                    // xcursor pixels are little-endian ARGB (bytes B, G, R, A).
                    Fourcc::Argb8888,
                    (img.width as i32, img.height as i32),
                    1,
                    Transform::Normal,
                    None,
                );
                (img, buf)
            })
            .collect();
        let total_delay = frames.iter().map(|(img, _)| img.delay).sum();
        Some(LoadedCursor {
            frames,
            total_delay,
        })
    }
}

/// A light square with a dark outline, for systems with no cursor theme.
fn fallback(px: u32) -> LoadedCursor {
    let side = (px / 2).max(8);
    let mut pixels = Vec::with_capacity((side * side * 4) as usize);
    for y in 0..side {
        for x in 0..side {
            let edge = x == 0 || y == 0 || x == side - 1 || y == side - 1;
            let v = if edge { 0x20 } else { 0xf0 };
            pixels.extend_from_slice(&[v, v, v, 0xff]);
        }
    }
    let img = Image {
        size: px,
        width: side,
        height: side,
        xhot: 0,
        yhot: 0,
        delay: 0,
        pixels_rgba: pixels.clone(),
        pixels_argb: Vec::new(),
    };
    let buf = MemoryRenderBuffer::from_slice(
        &pixels,
        Fourcc::Argb8888,
        (side as i32, side as i32),
        1,
        Transform::Normal,
        None,
    );
    LoadedCursor {
        frames: vec![(img, buf)],
        total_delay: 0,
    }
}
