//! Pictures from elsewhere (tray icons): premultiplied RGBA, kept at a few
//! sizes so drawing them small stays sharp.

use std::{fmt, sync::Arc};

use tiny_skia::{FilterQuality, IntSize, Pixmap, PixmapPaint, Transform};

use crate::view::Rect;

/// A picture. Cheap to clone; two are equal when they are the same picture.
#[derive(Clone)]
pub struct Image {
    /// The picture, then halves of it down to 8 pixels.
    levels: Arc<Vec<Pixmap>>,
}

impl Image {
    pub fn new(pixmap: Pixmap) -> Self {
        let mut levels = vec![pixmap];
        loop {
            let last = levels.last().expect("never empty");
            if last.width() <= 8 || last.height() <= 8 {
                break;
            }
            let Some(half) = halve(last) else {
                break;
            };
            levels.push(half);
        }
        Self {
            levels: Arc::new(levels),
        }
    }

    /// From premultiplied RGBA rows.
    pub fn from_rgba(width: u32, height: u32, data: Vec<u8>) -> Option<Self> {
        let size = IntSize::from_wh(width, height)?;
        Pixmap::from_vec(data, size).map(Self::new)
    }

    pub fn width(&self) -> u32 {
        self.levels[0].width()
    }

    pub fn height(&self) -> u32 {
        self.levels[0].height()
    }

    /// Draws it fitted (keeping its shape) and centered in `rect`.
    pub fn draw(&self, pixmap: &mut Pixmap, rect: Rect) {
        let (w, h) = (self.width() as f32, self.height() as f32);
        let fit = (rect.w / w).min(rect.h / h);
        let (dw, dh) = (w * fit, h * fit);
        // The smallest level still at least as big as what's drawn.
        let level = self
            .levels
            .iter()
            .rev()
            .find(|l| l.width() as f32 >= dw - 0.5)
            .unwrap_or(&self.levels[0]);
        let s = dw / level.width() as f32;
        let (x, y) = (rect.x + (rect.w - dw) / 2.0, rect.y + (rect.h - dh) / 2.0);
        let quality = if (s - 1.0).abs() < 0.01 {
            FilterQuality::Nearest
        } else {
            FilterQuality::Bicubic
        };
        pixmap.draw_pixmap(
            0,
            0,
            level.as_ref(),
            &PixmapPaint {
                quality,
                ..PixmapPaint::default()
            },
            Transform::from_row(s, 0.0, 0.0, dh / level.height() as f32, x, y),
            None,
        );
    }
}

impl Image {
    /// Draws it covering `rect` (cropped, keeping its shape, centered),
    /// only inside `shape`.
    pub fn draw_cover(&self, pixmap: &mut Pixmap, rect: Rect, shape: &tiny_skia::Path) {
        let (w, h) = (self.width() as f32, self.height() as f32);
        let cover = (rect.w / w).max(rect.h / h);
        let (dw, dh) = (w * cover, h * cover);
        let level = self
            .levels
            .iter()
            .rev()
            .find(|l| l.width() as f32 >= dw - 0.5)
            .unwrap_or(&self.levels[0]);
        let (sx, sy) = (dw / level.width() as f32, dh / level.height() as f32);
        let (x, y) = (rect.x + (rect.w - dw) / 2.0, rect.y + (rect.h - dh) / 2.0);
        let paint = tiny_skia::Paint {
            shader: tiny_skia::Pattern::new(
                level.as_ref(),
                tiny_skia::SpreadMode::Pad,
                FilterQuality::Bicubic,
                1.0,
                Transform::from_row(sx, 0.0, 0.0, sy, x, y),
            ),
            anti_alias: true,
            ..tiny_skia::Paint::default()
        };
        pixmap.fill_path(
            shape,
            &paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

/// Half the size, each pixel the average of four.
fn halve(p: &Pixmap) -> Option<Pixmap> {
    let (w, h) = (p.width() / 2, p.height() / 2);
    let mut out = Pixmap::new(w, h)?;
    let src = p.data();
    let stride = p.width() as usize * 4;
    let dst = out.data_mut();
    for y in 0..h as usize {
        for x in 0..w as usize {
            for c in 0..4 {
                let at = |dx: usize, dy: usize| {
                    u32::from(src[(y * 2 + dy) * stride + (x * 2 + dx) * 4 + c])
                };
                let sum = at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1);
                dst[(y * w as usize + x) * 4 + c] = ((sum + 2) / 4) as u8;
            }
        }
    }
    Some(out)
}

impl PartialEq for Image {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.levels, &other.levels)
    }
}

impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Image({}x{})", self.width(), self.height())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_smaller_copies() {
        let image = Image::from_rgba(64, 64, vec![255; 64 * 64 * 4]).unwrap();
        let sizes: Vec<u32> = image.levels.iter().map(|l| l.width()).collect();
        assert_eq!(sizes, [64, 32, 16, 8]);
        assert!(image.levels[3].data().iter().all(|&b| b == 255));
        assert_eq!(image, image.clone());
    }
}
