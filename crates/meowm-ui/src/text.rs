//! Text: shaping with cosmic-text (font fallback, ligatures, any script)
//! and glyph rasterizing with swash, blended straight into a tiny-skia
//! pixmap. Shaped lines are cached, so redrawing the same labels is cheap.

use std::collections::HashMap;

use cosmic_text::{
    Attrs, Buffer, CacheKey, Family, FontSystem, Metrics, Shaping, SwashCache, SwashContent, Weight,
};
use meowm_config::Color;
use tiny_skia::Pixmap;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextStyle {
    /// Logical pixels.
    pub size: f32,
    pub bold: bool,
    pub color: Color,
}

#[derive(Hash, PartialEq, Eq)]
struct Key {
    text: String,
    /// Physical size, as bits (f32 isn't Hash).
    px: u32,
    bold: bool,
}

struct Shaped {
    /// Physical pixels.
    width: f32,
    /// Baseline, from the top of the line box.
    baseline: f32,
    line_height: f32,
    glyphs: Vec<(CacheKey, i32, i32)>,
}

pub struct Text {
    fonts: FontSystem,
    swash: SwashCache,
    family: String,
    shaped: HashMap<Key, Shaped>,
}

const CACHE_LIMIT: usize = 4096;

impl Text {
    /// Loads the system fonts (tens of milliseconds, once).
    pub fn new(family: &str) -> Self {
        Self {
            fonts: FontSystem::new(),
            swash: SwashCache::new(),
            family: family.into(),
            shaped: HashMap::new(),
        }
    }

    pub fn set_family(&mut self, family: &str) {
        if self.family != family {
            self.family = family.into();
            self.shaped.clear();
        }
    }

    fn shape(&mut self, text: &str, style: TextStyle, scale: f32) -> &Shaped {
        let px = (style.size * scale).max(1.0);
        let key = Key {
            text: text.into(),
            px: px.to_bits(),
            bold: style.bold,
        };
        if self.shaped.len() > CACHE_LIMIT && !self.shaped.contains_key(&key) {
            self.shaped.clear();
        }
        let Self {
            fonts,
            family,
            shaped,
            ..
        } = self;
        shaped.entry(key).or_insert_with(|| {
            let line_height = (px * 1.3).ceil();
            let mut buffer = Buffer::new(fonts, Metrics::new(px, line_height));
            buffer.set_size(None, None);
            let family = match family.as_str() {
                "sans-serif" | "sans" => Family::SansSerif,
                "serif" => Family::Serif,
                "monospace" | "mono" => Family::Monospace,
                name => Family::Name(name),
            };
            let attrs = Attrs::new().family(family).weight(if style.bold {
                Weight::BOLD
            } else {
                Weight::NORMAL
            });
            buffer.set_text(text, &attrs, Shaping::Advanced, None);
            buffer.shape_until_scroll(fonts, false);
            let mut out = Shaped {
                width: 0.0,
                baseline: line_height * 0.8,
                line_height,
                glyphs: Vec::new(),
            };
            // One line: no wrapping width was given.
            if let Some(run) = buffer.layout_runs().next() {
                out.width = run.line_w;
                out.baseline = run.line_y - run.line_top;
                for glyph in run.glyphs {
                    let p = glyph.physical((0.0, 0.0), 1.0);
                    out.glyphs.push((p.cache_key, p.x, p.y));
                }
            }
            out
        })
    }

    /// Width in physical pixels at `scale`.
    pub fn width(&mut self, text: &str, style: TextStyle, scale: f32) -> f32 {
        self.shape(text, style, scale).width
    }

    /// Height of a line in physical pixels.
    pub fn line_height(&mut self, style: TextStyle, scale: f32) -> f32 {
        self.shape("", style, scale).line_height
    }

    /// `text`, cut and ended with "…" to fit in `max` physical pixels.
    pub fn ellipsize(&mut self, text: &str, style: TextStyle, scale: f32, max: f32) -> String {
        if self.width(text, style, scale) <= max {
            return text.into();
        }
        let chars: Vec<char> = text.chars().collect();
        // Longest prefix that fits, by binary search.
        let (mut lo, mut hi) = (0, chars.len());
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let candidate: String = chars[..mid].iter().collect::<String>() + "…";
            if self.width(&candidate, style, scale) <= max {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        if lo == 0 {
            return String::new();
        }
        chars[..lo].iter().collect::<String>().trim_end().to_owned() + "…"
    }

    /// Draws one line with its box's top-left at (`x`, `y`), physical
    /// pixels, clipped to `clip` (x0, y0, x1, y1).
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        pixmap: &mut Pixmap,
        text: &str,
        style: TextStyle,
        scale: f32,
        x: f32,
        y: f32,
        clip: (i32, i32, i32, i32),
    ) {
        let shaped = self.shape(text, style, scale);
        let baseline = (y + shaped.baseline).round() as i32;
        let glyphs = shaped.glyphs.clone();
        let x = x.round() as i32;
        let (w, h) = (pixmap.width() as i32, pixmap.height() as i32);
        let clip = (clip.0.max(0), clip.1.max(0), clip.2.min(w), clip.3.min(h));
        let c = style.color;
        let data = pixmap.data_mut();
        for (key, gx, gy) in glyphs {
            let Some(image) = self.swash.get_image(&mut self.fonts, key) else {
                continue;
            };
            let left = x + gx + image.placement.left;
            let top = baseline + gy - image.placement.top;
            let (iw, ih) = (image.placement.width as i32, image.placement.height as i32);
            for row in 0..ih {
                let py = top + row;
                if py < clip.1 || py >= clip.3 {
                    continue;
                }
                for col in 0..iw {
                    let px = left + col;
                    if px < clip.0 || px >= clip.2 {
                        continue;
                    }
                    let i = (row * iw + col) as usize;
                    let (r, g, b, a) = match image.content {
                        SwashContent::Mask => (c.r, c.g, c.b, mul(image.data[i], c.a)),
                        SwashContent::SubpixelMask => {
                            let m = image.data[i * 4 + 1];
                            (c.r, c.g, c.b, mul(m, c.a))
                        }
                        SwashContent::Color => {
                            let p = &image.data[i * 4..i * 4 + 4];
                            (p[0], p[1], p[2], mul(p[3], c.a))
                        }
                    };
                    if a == 0 {
                        continue;
                    }
                    let o = ((py * w + px) * 4) as usize;
                    blend(&mut data[o..o + 4], [r, g, b], a);
                }
            }
        }
    }
}

fn mul(a: u8, b: u8) -> u8 {
    ((u16::from(a) * u16::from(b) + 127) / 255) as u8
}

/// Source-over of a straight-alpha color onto a premultiplied pixel.
fn blend(dst: &mut [u8], rgb: [u8; 3], a: u8) {
    let inv = 255 - a;
    for i in 0..3 {
        dst[i] = mul(rgb[i], a).saturating_add(mul(dst[i], inv));
    }
    dst[3] = a.saturating_add(mul(dst[3], inv));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blending_is_source_over() {
        let mut px = [0, 0, 0, 0];
        blend(&mut px, [255, 255, 255], 255);
        assert_eq!(px, [255, 255, 255, 255]);
        let mut px = [0, 0, 255, 255];
        blend(&mut px, [255, 0, 0], 128);
        assert_eq!(px, [128, 0, 127, 255]);
    }
}
