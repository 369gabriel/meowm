//! The on-screen display for volume, microphone and brightness keys: a
//! small pill near the bottom of the focused monitor with an icon and a
//! level bar. It is drawn once per change (on the CPU, it is tiny) and fades
//! out after `osd.timeout_ms`.

use std::time::Duration;

use meowm_config::{AnimationKind, Color, Curve};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::element::{
            Kind,
            memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
        },
    },
    output::Output,
    reexports::calloop::{
        RegistrationToken,
        timer::{TimeoutAction, Timer},
    },
    utils::{Logical, Point, Size, Transform},
};
use tiny_skia::{
    FillRule, LineCap, Paint, PathBuilder, Pixmap, Rect as SkRect, Stroke, Transform as SkTransform,
};

use crate::{
    anim::Anim,
    render::MeowElement,
    shaders::MeowRenderer,
    state::{Meow, State},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsdKind {
    Volume,
    Mic,
    Brightness,
}

pub struct Osd {
    monitor: String,
    picture: MemoryRenderBuffer,
    alpha: Anim,
    hide: Option<RegistrationToken>,
}

/// Size in logical pixels, and the gap to the bottom of the monitor.
const WIDTH: f32 = 280.0;
const HEIGHT: f32 = 56.0;
const BOTTOM: i32 = 80;

fn fade(duration_ms: u32) -> meowm_config::Animation {
    meowm_config::Animation {
        enable: true,
        kind: AnimationKind::Curve {
            curve: Curve::EaseOutCubic,
            duration_ms,
        },
    }
}

impl State {
    /// Shows `kind` at `percent` (and muted or not) on the focused monitor.
    pub fn show_osd(&mut self, kind: OsdKind, percent: u32, muted: bool) {
        let cfg = &self.meow.config;
        if !cfg.osd.enable {
            return;
        }
        let Some(output) = self
            .meow
            .layout
            .active_monitor()
            .and_then(|m| self.meow.output_by_name(&m.name))
            .cloned()
        else {
            return;
        };
        let scale = output.current_scale().fractional_scale();
        let colors = Colors {
            background: cfg.decoration.background,
            track: cfg.decoration.border.inactive,
            fill: cfg.decoration.border.active,
        };
        let Some(picture) = draw(kind, percent, muted, scale as f32, colors) else {
            return;
        };

        let now = self.meow.now();
        let timing = self.meow.timing();
        let old = self.meow.osd.take();
        let mut alpha = match &old {
            Some(o) if o.monitor == output.name() => o.alpha,
            _ => Anim::fixed(0.0),
        };
        alpha = alpha.retarget(1.0, now, &fade(120), timing, 0.002);
        if let Some(token) = old.and_then(|o| o.hide) {
            self.meow.loop_handle.remove(token);
        }
        let timeout = Duration::from_millis(u64::from(cfg.osd.timeout_ms));
        let hide = self
            .meow
            .loop_handle
            .insert_source(Timer::from_duration(timeout), |_, _, state| {
                state.hide_osd();
                TimeoutAction::Drop
            })
            .ok();
        self.meow.osd = Some(Osd {
            monitor: output.name(),
            picture,
            alpha,
            hide,
        });
        self.queue_redraw(&output);
    }

    fn hide_osd(&mut self) {
        let now = self.meow.now();
        let timing = self.meow.timing();
        let Some(osd) = &mut self.meow.osd else {
            return;
        };
        osd.hide = None;
        osd.alpha = osd.alpha.retarget(0.0, now, &fade(200), timing, 0.002);
        let monitor = osd.monitor.clone();
        if let Some(output) = self.meow.output_by_name(&monitor).cloned() {
            self.queue_redraw(&output);
        }
    }
}

impl Meow {
    pub fn osd_elements<R>(&self, renderer: &mut R, output: &Output, out: &mut Vec<MeowElement<R>>)
    where
        R: MeowRenderer,
        R::TextureId: Clone + Send + 'static,
    {
        let Some(osd) = &self.osd else {
            return;
        };
        if osd.monitor != output.name() {
            return;
        }
        let Some(mon) = self.layout.monitor(&osd.monitor) else {
            return;
        };
        let alpha = osd.alpha.value(self.now()) as f32;
        if alpha <= 0.001 {
            return;
        }
        let size = Size::<i32, Logical>::from((WIDTH as i32, HEIGHT as i32));
        let loc = Point::<i32, Logical>::from((
            (mon.geometry.size.w - size.w) / 2,
            mon.geometry.size.h - size.h - BOTTOM,
        ));
        let scale = output.current_scale().fractional_scale();
        if let Ok(elem) = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            loc.to_f64().to_physical(scale),
            &osd.picture,
            Some(alpha),
            None,
            Some(size),
            Kind::Unspecified,
        ) {
            out.push(MeowElement::Memory(elem));
        }
    }

    pub fn osd_animating(&self, output: &Output, now: Duration) -> bool {
        self.osd
            .as_ref()
            .is_some_and(|o| o.monitor == output.name() && !o.alpha.is_done(now))
    }
}

#[derive(Clone, Copy)]
struct Colors {
    background: Color,
    track: Color,
    fill: Color,
}

fn paint(c: Color, alpha: f32) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c.r, c.g, c.b, (f32::from(c.a) * alpha) as u8);
    p.anti_alias = true;
    p
}

/// A rounded rectangle.
pub(crate) fn rounded(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w / 2.0).min(h / 2.0);
    // Cubic Bézier circle constant.
    let k = 0.552_284_8 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

/// Adds a circular arc (angles in radians, clockwise from +x, y down).
fn arc(pb: &mut PathBuilder, cx: f32, cy: f32, r: f32, from: f32, to: f32) {
    let steps = ((to - from).abs() / std::f32::consts::FRAC_PI_2)
        .ceil()
        .max(1.0) as usize;
    let step = (to - from) / steps as f32;
    let k = 4.0 / 3.0 * (step / 4.0).tan();
    let pt = |a: f32| (cx + r * a.cos(), cy + r * a.sin());
    let (sx, sy) = pt(from);
    pb.move_to(sx, sy);
    for i in 0..steps {
        let a0 = from + step * i as f32;
        let a1 = a0 + step;
        let (x0, y0) = pt(a0);
        let (x1, y1) = pt(a1);
        pb.cubic_to(
            x0 - k * r * a0.sin(),
            y0 + k * r * a0.cos(),
            x1 + k * r * a1.sin(),
            y1 - k * r * a1.cos(),
            x1,
            y1,
        );
    }
}

/// Draws the pill at `scale` into a buffer.
fn draw(
    kind: OsdKind,
    percent: u32,
    muted: bool,
    scale: f32,
    c: Colors,
) -> Option<MemoryRenderBuffer> {
    let (w, h) = (
        (WIDTH * scale).round() as u32,
        (HEIGHT * scale).round() as u32,
    );
    let mut pix = Pixmap::new(w, h)?;
    let t = SkTransform::from_scale(scale, scale);
    let fg = Color::rgb(0xcd, 0xd6, 0xf4);
    let dim = if muted { 0.45 } else { 1.0 };

    let bg = rounded(0.0, 0.0, WIDTH, HEIGHT, HEIGHT / 2.0)?;
    pix.fill_path(&bg, &paint(c.background, 0.94), FillRule::Winding, t, None);

    // Icon, in a 24×24 box.
    let (ix, iy) = (20.0, (HEIGHT - 24.0) / 2.0);
    let it = t.pre_translate(ix, iy);
    let stroke = |width: f32| Stroke {
        width,
        line_cap: LineCap::Round,
        ..Stroke::default()
    };
    let icon = paint(fg, dim);
    match kind {
        OsdKind::Volume => {
            let mut pb = PathBuilder::new();
            pb.move_to(2.0, 9.0);
            pb.line_to(7.0, 9.0);
            pb.line_to(12.0, 4.0);
            pb.line_to(12.0, 20.0);
            pb.line_to(7.0, 15.0);
            pb.line_to(2.0, 15.0);
            pb.close();
            pix.fill_path(&pb.finish()?, &icon, FillRule::Winding, it, None);
            let mut pb = PathBuilder::new();
            if muted {
                pb.move_to(16.0, 9.0);
                pb.line_to(22.0, 15.0);
                pb.move_to(22.0, 9.0);
                pb.line_to(16.0, 15.0);
            } else {
                let q = std::f32::consts::FRAC_PI_4;
                for (min, r) in [(1, 4.0), (34, 7.0), (67, 10.0)] {
                    if percent >= min {
                        arc(&mut pb, 12.5, 12.0, r, -q, q);
                    }
                }
            }
            if let Some(p) = pb.finish() {
                pix.stroke_path(&p, &icon, &stroke(2.0), it, None);
            }
        }
        OsdKind::Mic => {
            let capsule = rounded(8.5, 2.0, 7.0, 13.0, 3.5)?;
            pix.fill_path(&capsule, &icon, FillRule::Winding, it, None);
            let mut pb = PathBuilder::new();
            arc(&mut pb, 12.0, 11.0, 6.5, 0.0, std::f32::consts::PI);
            pb.move_to(12.0, 17.5);
            pb.line_to(12.0, 21.5);
            pb.move_to(8.5, 21.5);
            pb.line_to(15.5, 21.5);
            if muted {
                pb.move_to(4.0, 3.0);
                pb.line_to(20.0, 21.0);
            }
            pix.stroke_path(&pb.finish()?, &icon, &stroke(2.0), it, None);
        }
        OsdKind::Brightness => {
            let mut pb = PathBuilder::new();
            pb.push_circle(12.0, 12.0, 4.5);
            pix.fill_path(&pb.finish()?, &icon, FillRule::Winding, it, None);
            let mut pb = PathBuilder::new();
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::FRAC_PI_4;
                pb.move_to(12.0 + 7.5 * a.cos(), 12.0 + 7.5 * a.sin());
                pb.line_to(12.0 + 10.0 * a.cos(), 12.0 + 10.0 * a.sin());
            }
            pix.stroke_path(&pb.finish()?, &icon, &stroke(2.0), it, None);
        }
    }

    // Level bar.
    let (bx, bw, bh) = (60.0, WIDTH - 60.0 - 24.0, 6.0);
    let by = (HEIGHT - bh) / 2.0;
    let track = rounded(bx, by, bw, bh, bh / 2.0)?;
    pix.fill_path(&track, &paint(c.track, 1.0), FillRule::Winding, t, None);
    let level = (percent.min(100) as f32 / 100.0) * bw;
    if level > 0.5 {
        let fill = rounded(bx, by, level.max(bh), bh, bh / 2.0)?;
        pix.fill_path(&fill, &paint(c.fill, dim), FillRule::Winding, t, None);
    }
    // Past 100%: a notch at the end of the bar.
    if percent > 100 && !muted {
        let r = SkRect::from_xywh(bx + bw - 2.0, by - 4.0, 2.0, bh + 8.0)?;
        pix.fill_rect(r, &paint(fg, 1.0), t, None);
    }

    Some(MemoryRenderBuffer::from_slice(
        pix.data(),
        Fourcc::Abgr8888,
        (w as i32, h as i32),
        1,
        Transform::Normal,
        None,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_every_kind() {
        let c = Colors {
            background: Color::rgb(0x1e, 0x1e, 0x2e),
            track: Color::rgb(0x31, 0x32, 0x44),
            fill: Color::rgb(0xcb, 0xa6, 0xf7),
        };
        for kind in [OsdKind::Volume, OsdKind::Mic, OsdKind::Brightness] {
            for (p, m) in [(0, false), (50, false), (120, false), (40, true)] {
                for scale in [1.0, 1.25, 2.0] {
                    assert!(
                        draw(kind, p, m, scale, c).is_some(),
                        "{kind:?} {p} {m} {scale}"
                    );
                }
            }
        }
    }
}
