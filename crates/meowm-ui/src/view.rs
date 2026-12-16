//! Views: a small tree of labels, rows and buttons, rebuilt from the
//! shell's state whenever it changes, then laid out into a [`Scene`]: what
//! to paint and where the clickable regions are.
//!
//! Layout is one line high (bars, list rows): widths come from the text,
//! heights from the line. Labels marked `shrink` give up width, with an
//! ellipsis, when a line doesn't fit.

use meowm_config::Color;
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};

use crate::text::{Text, TextStyle};

pub enum Node<M> {
    Label(Label),
    Row(Row<M>),
    Button(Box<Button<M>>),
}

pub struct Label {
    pub text: String,
    pub style: TextStyle,
    /// May be cut to fit.
    pub shrink: bool,
}

pub struct Row<M> {
    pub children: Vec<Node<M>>,
    /// Logical pixels between children (empty ones take no space).
    pub spacing: f32,
}

pub struct Button<M> {
    pub child: Node<M>,
    /// Identifies the button across rebuilds, for hover.
    pub key: u64,
    pub on_click: Option<M>,
    /// Scrolling up, and down.
    pub on_scroll: Option<(M, M)>,
    /// Logical pixels left and right of the child.
    pub padding: f32,
    pub min_width: f32,
    pub background: Option<Color>,
    pub hover: Option<Color>,
    /// A short bar under the child (the active workspace).
    pub indicator: Option<Color>,
    pub radius: f32,
}

impl<M> Node<M> {
    pub fn label(text: impl Into<String>, style: TextStyle) -> Self {
        Self::Label(Label {
            text: text.into(),
            style,
            shrink: false,
        })
    }

    /// A label that may be cut to fit.
    pub fn shrinking(text: impl Into<String>, style: TextStyle) -> Self {
        Self::Label(Label {
            text: text.into(),
            style,
            shrink: true,
        })
    }

    pub fn row(children: Vec<Node<M>>, spacing: f32) -> Self {
        Self::Row(Row { children, spacing })
    }
}

/// Text measuring, at the scale being laid out (physical pixels).
pub trait Fonts {
    fn width(&mut self, text: &str, style: TextStyle) -> f32;
    fn line_height(&mut self, style: TextStyle) -> f32;
    fn ellipsize(&mut self, text: &str, style: TextStyle, max: f32) -> String;
}

/// [`Text`] at a scale.
pub struct Scaled<'a> {
    pub text: &'a mut Text,
    pub scale: f32,
}

impl Fonts for Scaled<'_> {
    fn width(&mut self, text: &str, style: TextStyle) -> f32 {
        self.text.width(text, style, self.scale)
    }
    fn line_height(&mut self, style: TextStyle) -> f32 {
        self.text.line_height(style, self.scale)
    }
    fn ellipsize(&mut self, text: &str, style: TextStyle, max: f32) -> String {
        self.text.ellipsize(text, style, self.scale, max)
    }
}

/// Physical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Fill {
        rect: Rect,
        color: Color,
        radius: f32,
    },
    Text {
        x: f32,
        y: f32,
        text: String,
        style: TextStyle,
        /// Never drawn past this x.
        clip_right: f32,
    },
}

pub struct Region<M> {
    pub rect: Rect,
    pub key: u64,
    pub on_click: Option<M>,
    pub on_scroll: Option<(M, M)>,
}

pub struct Scene<M> {
    pub ops: Vec<Op>,
    pub regions: Vec<Region<M>>,
}

impl<M> Default for Scene<M> {
    fn default() -> Self {
        Self {
            ops: Vec::new(),
            regions: Vec::new(),
        }
    }
}

impl<M> Scene<M> {
    pub fn region_at(&self, x: f32, y: f32) -> Option<&Region<M>> {
        self.regions.iter().rev().find(|r| r.rect.contains(x, y))
    }
}

struct Ctx<'a, F> {
    fonts: &'a mut F,
    scale: f32,
    height: f32,
    hovered: Option<u64>,
}

impl<F: Fonts> Ctx<'_, F> {
    /// Natural width, and how much of it labels could give up.
    fn measure<M>(&mut self, node: &Node<M>) -> (f32, f32) {
        match node {
            Node::Label(l) => {
                let w = self.fonts.width(&l.text, l.style);
                (w, if l.shrink { w } else { 0.0 })
            }
            Node::Row(r) => {
                let (mut w, mut s, mut n) = (0.0, 0.0, 0);
                for child in &r.children {
                    let (cw, cs) = self.measure(child);
                    if cw > 0.0 {
                        w += cw;
                        s += cs;
                        n += 1;
                    }
                }
                if n > 1 {
                    w += r.spacing * self.scale * (n - 1) as f32;
                }
                (w, s)
            }
            Node::Button(b) => {
                let (cw, cs) = self.measure(&b.child);
                let pad = 2.0 * b.padding * self.scale;
                let min = b.min_width * self.scale;
                ((cw + pad).max(min), cs)
            }
        }
    }

    /// Places `node` at `x`, taking up to `*cut` pixels away from shrinking
    /// labels (and lowering `*cut` by what was taken). Returns the width
    /// used.
    fn place<M: Clone>(
        &mut self,
        node: &Node<M>,
        x: f32,
        cut: &mut f32,
        scene: &mut Scene<M>,
    ) -> f32 {
        match node {
            Node::Label(l) => {
                let mut text = l.text.clone();
                let mut w = self.fonts.width(&text, l.style);
                if l.shrink && *cut > 0.0 && w > 0.0 {
                    let max = (w - *cut).max(0.0);
                    text = self.fonts.ellipsize(&text, l.style, max);
                    let new = self.fonts.width(&text, l.style);
                    *cut -= w - new;
                    w = new;
                }
                if w > 0.0 {
                    let lh = self.fonts.line_height(l.style);
                    scene.ops.push(Op::Text {
                        x,
                        y: ((self.height - lh) / 2.0).round(),
                        text,
                        style: l.style,
                        clip_right: x + w + 1.0,
                    });
                }
                w
            }
            Node::Row(r) => {
                let mut cx = x;
                let mut first = true;
                for child in &r.children {
                    if self.measure(child).0 <= 0.0 {
                        continue;
                    }
                    if !first {
                        cx += r.spacing * self.scale;
                    }
                    first = false;
                    cx += self.place(child, cx, cut, scene);
                }
                cx - x
            }
            Node::Button(b) => {
                let pad = b.padding * self.scale;
                let (natural, _) = self.measure(&b.child);
                let min = b.min_width * self.scale;
                // Index of the background op, filled in once the width is known.
                let bg_at = scene.ops.len();
                let child_x = x + pad + ((min - natural - 2.0 * pad).max(0.0) / 2.0);
                let child_w = self.place(&b.child, child_x, cut, scene);
                let w = (child_w + 2.0 * pad).max(min);
                let margin = (self.height * 0.12).round();
                let rect = Rect {
                    x,
                    y: margin,
                    w,
                    h: self.height - 2.0 * margin,
                };
                let hovered = self.hovered == Some(b.key);
                let mut under = Vec::new();
                if let Some(color) = b.background {
                    under.push(Op::Fill {
                        rect,
                        color,
                        radius: b.radius * self.scale,
                    });
                }
                if hovered && let Some(color) = b.hover {
                    under.push(Op::Fill {
                        rect,
                        color,
                        radius: b.radius * self.scale,
                    });
                }
                if let Some(color) = b.indicator {
                    let ih = (2.0 * self.scale).round().max(1.0);
                    let iw = (w * 0.5).max(4.0 * self.scale);
                    under.push(Op::Fill {
                        rect: Rect {
                            x: (x + (w - iw) / 2.0).round(),
                            y: rect.y + rect.h - ih,
                            w: iw.round(),
                            h: ih,
                        },
                        color,
                        radius: ih / 2.0,
                    });
                }
                scene.ops.splice(bg_at..bg_at, under);
                if b.on_click.is_some() || b.on_scroll.is_some() {
                    scene.regions.push(Region {
                        rect: Rect {
                            x,
                            y: 0.0,
                            w,
                            h: self.height,
                        },
                        key: b.key,
                        on_click: b.on_click.clone(),
                        on_scroll: b.on_scroll.clone(),
                    });
                }
                w
            }
        }
    }
}

/// Lays out a bar: `left` from the left end, `right` to the right end,
/// `center` in the middle (pushed aside rather than overlapping). Sizes in
/// physical pixels except `padding` and `spacing` (logical).
#[allow(clippy::too_many_arguments)]
pub fn layout_bar<M: Clone>(
    fonts: &mut impl Fonts,
    [left, center, right]: [&Node<M>; 3],
    width: f32,
    height: f32,
    scale: f32,
    padding: f32,
    spacing: f32,
    hovered: Option<u64>,
) -> Scene<M> {
    let mut ctx = Ctx {
        fonts,
        scale,
        height,
        hovered,
    };
    let pad = padding * scale;
    let gap = spacing * scale;
    let (lw, ls) = ctx.measure(left);
    let (cw, cs) = ctx.measure(center);
    let (rw, rs) = ctx.measure(right);
    let mut scene = Scene::default();

    let inner = (width - 2.0 * pad).max(0.0);
    let gap_after = |w: f32| if w > 0.0 { w + gap } else { 0.0 };
    // The center stays centered: each side gets the room beside it, and
    // cuts its shrinking labels (a long title) to fit there.
    let centered = (width - cw) / 2.0;
    let (left_room, right_room) = if cw > 0.0 {
        (centered - gap - pad, width - pad - (centered + cw) - gap)
    } else {
        // No center: the left side goes first, the right gets the rest.
        let left_room = inner - gap_after(rw);
        let left_w = lw - (lw - left_room).clamp(0.0, ls);
        (left_room, inner - gap_after(left_w))
    };
    let mut cut_left = (lw - left_room).clamp(0.0, ls);
    let mut cut_right = (rw - right_room).clamp(0.0, rs);
    let (left_w, right_w) = (lw - cut_left, rw - cut_right);
    // Sides that still don't fit push the center aside, and cut it.
    let lo = pad + gap_after(left_w);
    let hi = width - pad - gap_after(right_w);
    let cx = centered.clamp(lo.min(hi - cw), (hi - cw).max(lo));
    let mut cut_center = (cx + cw - hi).clamp(0.0, cs);

    ctx.place(left, pad, &mut cut_left, &mut scene);
    ctx.place(center, cx.round(), &mut cut_center, &mut scene);
    ctx.place(
        right,
        (width - pad - right_w).round(),
        &mut cut_right,
        &mut scene,
    );
    scene
}

fn paint_of(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c.r, c.g, c.b, c.a);
    p.anti_alias = true;
    p
}

/// Fills a rectangle with rounded corners (radius 0: square).
pub fn fill_rect(pixmap: &mut Pixmap, rect: Rect, color: Color, radius: f32) {
    let r = radius.min(rect.w / 2.0).min(rect.h / 2.0).max(0.0);
    let paint = paint_of(color);
    if r < 0.5 {
        if let Some(sk) = tiny_skia::Rect::from_xywh(rect.x, rect.y, rect.w, rect.h) {
            pixmap.fill_rect(sk, &paint, Transform::identity(), None);
        }
        return;
    }
    let (x, y, w, h) = (rect.x, rect.y, rect.w, rect.h);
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
    if let Some(path) = pb.finish() {
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

/// Paints `scene` over `background`.
pub fn paint<M>(
    pixmap: &mut Pixmap,
    text: &mut Text,
    scale: f32,
    background: Color,
    scene: &Scene<M>,
) {
    let bg = background;
    pixmap.fill(tiny_skia::Color::from_rgba8(bg.r, bg.g, bg.b, bg.a));
    let h = pixmap.height() as i32;
    for op in &scene.ops {
        match op {
            Op::Fill {
                rect,
                color,
                radius,
            } => fill_rect(pixmap, *rect, *color, *radius),
            Op::Text {
                x,
                y,
                text: t,
                style,
                clip_right,
            } => text.draw(
                pixmap,
                t,
                *style,
                scale,
                *x,
                *y,
                (x.floor() as i32, 0, clip_right.ceil() as i32, h),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every character is 10 pixels wide.
    struct Mono;

    impl Fonts for Mono {
        fn width(&mut self, text: &str, _: TextStyle) -> f32 {
            10.0 * text.chars().count() as f32
        }
        fn line_height(&mut self, _: TextStyle) -> f32 {
            16.0
        }
        fn ellipsize(&mut self, text: &str, s: TextStyle, max: f32) -> String {
            if self.width(text, s) <= max {
                return text.into();
            }
            let n = ((max / 10.0) as usize).saturating_sub(1);
            if n == 0 {
                return String::new();
            }
            text.chars().take(n).collect::<String>() + "…"
        }
    }

    const S: TextStyle = TextStyle {
        size: 13.0,
        bold: false,
        color: Color::rgb(255, 255, 255),
    };

    fn texts<M>(scene: &Scene<M>) -> Vec<(f32, String)> {
        scene
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::Text { x, text, .. } => Some((*x, text.clone())),
                Op::Fill { .. } => None,
            })
            .collect()
    }

    fn button(text: &str, key: u64) -> Node<u64> {
        Node::Button(Box::new(Button {
            child: Node::label(text, S),
            key,
            on_click: Some(key),
            on_scroll: None,
            padding: 5.0,
            min_width: 0.0,
            background: None,
            hover: Some(Color::rgb(1, 1, 1)),
            indicator: None,
            radius: 0.0,
        }))
    }

    #[test]
    fn sections_go_left_center_right() {
        let left = Node::row(vec![Node::label("ab", S)], 0.0);
        let center = Node::<u64>::label("clock", S);
        let right = Node::label("xyz", S);
        let scene = layout_bar(
            &mut Mono,
            [&left, &center, &right],
            500.0,
            30.0,
            1.0,
            4.0,
            8.0,
            None,
        );
        assert_eq!(
            texts(&scene),
            vec![
                (4.0, "ab".into()),
                (225.0, "clock".into()),
                (466.0, "xyz".into())
            ]
        );
    }

    #[test]
    fn long_titles_are_cut_not_the_clock() {
        let left = Node::row(
            vec![Node::label("1", S), Node::shrinking("a".repeat(40), S)],
            10.0,
        );
        let center = Node::<u64>::label("12:00", S);
        let none = Node::row(Vec::new(), 0.0);
        let scene = layout_bar(
            &mut Mono,
            [&left, &center, &none],
            300.0,
            30.0,
            1.0,
            0.0,
            10.0,
            None,
        );
        let t = texts(&scene);
        assert_eq!(t[2], (125.0, "12:00".into()));
        // "1" (10) + gap (10) + title must end before the clock's gap.
        let title = &t[1].1;
        assert!(title.ends_with('…'), "{title}");
        assert!(
            20.0 + 10.0 * title.chars().count() as f32 <= 115.0,
            "{title}"
        );
    }

    #[test]
    fn empty_children_take_no_spacing() {
        let left = Node::<u64>::row(
            vec![Node::label("a", S), Node::label("", S), Node::label("b", S)],
            10.0,
        );
        let none = Node::row(Vec::new(), 0.0);
        let scene = layout_bar(
            &mut Mono,
            [&left, &none, &none],
            300.0,
            30.0,
            1.0,
            0.0,
            0.0,
            None,
        );
        assert_eq!(texts(&scene), vec![(0.0, "a".into()), (20.0, "b".into())]);
    }

    #[test]
    fn buttons_are_clickable_and_hoverable() {
        let left = Node::row(vec![button("1", 1), button("2", 2)], 0.0);
        let none = Node::row(Vec::new(), 0.0);
        let scene = layout_bar(
            &mut Mono,
            [&left, &none, &none],
            300.0,
            30.0,
            2.0,
            0.0,
            0.0,
            Some(2),
        );
        // Each button: 10 text + 2 * 5 * 2 padding = 30 wide, at scale 2.
        assert_eq!(scene.region_at(15.0, 5.0).and_then(|r| r.on_click), Some(1));
        assert_eq!(scene.region_at(45.0, 5.0).and_then(|r| r.on_click), Some(2));
        assert!(scene.region_at(65.0, 5.0).is_none());
        let fills = scene
            .ops
            .iter()
            .filter(|o| matches!(o, Op::Fill { .. }))
            .count();
        assert_eq!(fills, 1, "only the hovered button has a background");
    }
}
