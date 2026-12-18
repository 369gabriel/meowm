//! Views: a small tree of widgets, rebuilt from the shell's state whenever
//! it changes, then laid out into a [`Scene`]: what to paint and where the
//! interactive regions are.
//!
//! Layout is rows and columns. Every node has a natural size (from its
//! text, icon or fixed size). A row gives its leftover width to flexible
//! children ([`Node::Fill`], sliders, text fields) and, when too narrow,
//! cuts labels with an ellipsis. A column stretches children to its width.
//! Sizes in nodes are logical pixels; the scene is in physical pixels.

use std::rc::Rc;

use meowm_config::Color;
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};

use crate::{
    icons::{self, Icon},
    image::Image,
    text::{Text, TextStyle},
};

pub enum Node<M> {
    Label(Label),
    /// Text wrapped at word boundaries.
    Paragraph(Paragraph),
    Icon {
        icon: Icon,
        size: f32,
        color: Color,
    },
    /// A picture fitted in a `size` square.
    Image {
        image: Image,
        size: f32,
    },
    /// A picture filling `w`×`h` (cropped to keep its shape), its corners
    /// rounded by `radius` (logical pixels).
    Picture {
        image: Image,
        w: f32,
        h: f32,
        radius: f32,
    },
    Row(Stack<M>),
    Column(Stack<M>),
    Button(Box<Button<M>>),
    Toggle(Toggle<M>),
    Slider(Slider<M>),
    Field(Field<M>),
    /// Fixed space.
    Space(f32, f32),
    /// Takes the leftover space in a row or column.
    Fill,
    /// A thin line across a column.
    Separator(Color),
}

pub struct Label {
    pub text: String,
    pub style: TextStyle,
    /// Gives up width first when a row is too narrow.
    pub shrink: bool,
}

/// Text wrapped to `width` logical pixels, at most `max_lines` lines (the
/// last one ends with an ellipsis if cut). Newlines start new lines.
pub struct Paragraph {
    pub text: String,
    pub style: TextStyle,
    pub width: f32,
    pub max_lines: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    Start,
    #[default]
    Center,
    End,
}

pub struct Stack<M> {
    pub children: Vec<Node<M>>,
    pub spacing: f32,
    /// Top, right, bottom, left.
    pub padding: [f32; 4],
    pub background: Option<Color>,
    pub radius: f32,
    /// Cross axis: rows center children vertically; columns stretch them
    /// (`Align::Center` there centers them instead).
    pub align: Align,
}

impl<M> Stack<M> {
    pub fn new(children: Vec<Node<M>>, spacing: f32) -> Self {
        Self {
            children,
            spacing,
            padding: [0.0; 4],
            background: None,
            radius: 0.0,
            align: Align::Center,
        }
    }

    pub fn padding(mut self, p: f32) -> Self {
        self.padding = [p; 4];
        self
    }

    pub fn padding_xy(mut self, x: f32, y: f32) -> Self {
        self.padding = [y, x, y, x];
        self
    }

    pub fn background(mut self, color: Color, radius: f32) -> Self {
        self.background = Some(color);
        self.radius = radius;
        self
    }

    pub fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }
}

pub struct Button<M> {
    pub child: Node<M>,
    /// Identifies the button across rebuilds, for hover.
    pub key: u64,
    pub on_click: Option<M>,
    /// Right click.
    pub on_secondary: Option<M>,
    /// Scrolling up, and down.
    pub on_scroll: Option<(M, M)>,
    /// Logical pixels around the child: horizontal, vertical.
    pub padding: (f32, f32),
    pub min_width: f32,
    pub min_height: f32,
    pub background: Option<Color>,
    pub hover: Option<Color>,
    /// A line 1.5 logical pixels wide just inside the edge.
    pub border: Option<Color>,
    /// A short bar under the child (the active workspace).
    pub indicator: Option<Color>,
    pub radius: f32,
    /// Where the child sits: `Start` lets it take the whole width (list
    /// rows), `Center` centers it.
    pub align: Align,
}

impl<M> Button<M> {
    pub fn new(child: Node<M>, key: u64) -> Self {
        Self {
            child,
            key,
            on_click: None,
            on_secondary: None,
            on_scroll: None,
            padding: (6.0, 4.0),
            min_width: 0.0,
            min_height: 0.0,
            background: None,
            hover: None,
            border: None,
            indicator: None,
            radius: 0.0,
            align: Align::Center,
        }
    }
}

pub struct Toggle<M> {
    pub on: bool,
    pub key: u64,
    pub on_click: M,
    pub accent: Color,
    pub off: Color,
    pub knob: Color,
}

pub struct Slider<M> {
    /// 0.0..=1.0.
    pub value: f32,
    pub key: u64,
    /// The message for a new value (while dragging, or scrolling).
    pub on_change: Rc<dyn Fn(f32) -> M>,
    pub accent: Color,
    pub track: Color,
    pub min_width: f32,
}

pub struct Field<M> {
    pub text: String,
    pub placeholder: String,
    /// Shows dots instead of the text.
    pub password: bool,
    pub focused: bool,
    pub key: u64,
    /// Clicking it.
    pub on_focus: M,
    pub style: TextStyle,
    pub placeholder_color: Color,
    pub background: Color,
    pub accent: Color,
    pub radius: f32,
    pub min_width: f32,
}

impl<M> Node<M> {
    pub fn label(text: impl Into<String>, style: TextStyle) -> Self {
        Self::Label(Label {
            text: text.into(),
            style,
            shrink: false,
        })
    }

    /// `text` wrapped to `width` logical pixels, at most `max_lines` lines.
    pub fn paragraph(
        text: impl Into<String>,
        style: TextStyle,
        width: f32,
        max_lines: usize,
    ) -> Self {
        Self::Paragraph(Paragraph {
            text: text.into(),
            style,
            width,
            max_lines,
        })
    }

    /// A label that gives up width first.
    pub fn shrinking(text: impl Into<String>, style: TextStyle) -> Self {
        Self::Label(Label {
            text: text.into(),
            style,
            shrink: true,
        })
    }

    pub fn icon(icon: Icon, size: f32, color: Color) -> Self {
        Self::Icon { icon, size, color }
    }

    pub fn image(image: Image, size: f32) -> Self {
        Self::Image { image, size }
    }

    pub fn picture(image: Image, w: f32, h: f32, radius: f32) -> Self {
        Self::Picture {
            image,
            w,
            h,
            radius,
        }
    }

    pub fn row(children: Vec<Node<M>>, spacing: f32) -> Self {
        Self::Row(Stack::new(children, spacing))
    }

    pub fn column(children: Vec<Node<M>>, spacing: f32) -> Self {
        Self::Column(Stack::new(children, spacing).align(Align::Start))
    }

    pub fn button(b: Button<M>) -> Self {
        Self::Button(Box::new(b))
    }

    fn flexible(&self) -> bool {
        matches!(self, Self::Fill | Self::Slider(_) | Self::Field(_))
    }

    /// Empty children take no spacing.
    fn is_empty_row(&self) -> bool {
        match self {
            Self::Row(s) | Self::Column(s) => {
                s.children.is_empty() && s.padding == [0.0; 4] && s.background.is_none()
            }
            Self::Label(l) => l.text.is_empty(),
            Self::Paragraph(p) => p.text.trim().is_empty() || p.max_lines == 0,
            _ => false,
        }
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
#[derive(Debug, Clone, Copy, PartialEq, Default)]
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

    fn inset(&self, [t, r, b, l]: [f32; 4]) -> Rect {
        Rect {
            x: self.x + l,
            y: self.y + t,
            w: (self.w - l - r).max(0.0),
            h: (self.h - t - b).max(0.0),
        }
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
    Icon {
        rect: Rect,
        icon: Icon,
        color: Color,
    },
    Image {
        rect: Rect,
        image: Image,
    },
    Picture {
        rect: Rect,
        image: Image,
        radius: f32,
    },
    /// A line `width` wide just inside `rect`'s edge.
    Border {
        rect: Rect,
        color: Color,
        radius: f32,
        width: f32,
    },
}

pub struct Region<M> {
    pub rect: Rect,
    pub key: u64,
    pub on_click: Option<M>,
    pub on_secondary: Option<M>,
    pub on_scroll: Option<(M, M)>,
    /// Sliders: the message for a pointer x (physical) on this region.
    pub on_drag: Option<Rc<dyn Fn(f32) -> M>>,
}

impl<M> Region<M> {
    /// The drag message at pointer x.
    pub fn drag(&self, x: f32) -> Option<M> {
        let f = self.on_drag.as_ref()?;
        Some(f(((x - self.rect.x) / self.rect.w.max(1.0)).clamp(0.0, 1.0)))
    }
}

/// What a screen reader is told about one thing on screen.
#[derive(Debug, Clone, PartialEq)]
pub struct Access {
    /// The widget's key; text gets one of its own.
    pub key: u64,
    pub role: AccessRole,
    /// What it says (a button's labels, a field's placeholder...).
    pub name: String,
    pub rect: Rect,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AccessRole {
    Text,
    Button,
    Toggle {
        on: bool,
    },
    /// 0..=1.
    Slider {
        value: f32,
    },
    Field {
        text: String,
        password: bool,
        focused: bool,
    },
}

/// Keys of text, apart from widgets' own.
const TEXT_KEYS: u64 = 1 << 62;

pub struct Scene<M> {
    pub ops: Vec<Op>,
    pub regions: Vec<Region<M>>,
    /// For screen readers, in reading order.
    pub access: Vec<Access>,
    /// The laid out size.
    pub size: (f32, f32),
}

impl<M> Default for Scene<M> {
    fn default() -> Self {
        Self {
            ops: Vec::new(),
            regions: Vec::new(),
            access: Vec::new(),
            size: (0.0, 0.0),
        }
    }
}

impl<M> Scene<M> {
    /// Text read out where it is; inside a button it names the button.
    fn access_text(&mut self, button: Option<usize>, text: &str, rect: Rect) {
        if text.trim().is_empty() {
            return;
        }
        match button {
            Some(b) => {
                let name = &mut self.access[b].name;
                if !name.is_empty() {
                    name.push(' ');
                }
                name.push_str(text.trim());
            }
            None => {
                let key = TEXT_KEYS + self.access.len() as u64;
                self.access.push(Access {
                    key,
                    role: AccessRole::Text,
                    name: text.trim().to_owned(),
                    rect,
                });
            }
        }
    }

    /// Toggles and sliders have no text of their own: they take the
    /// text just before them on their row ("Do not disturb [toggle]").
    fn name_controls(&mut self) {
        for i in 0..self.access.len() {
            let a = &self.access[i];
            if !a.name.is_empty()
                || !matches!(
                    a.role,
                    AccessRole::Toggle { .. } | AccessRole::Slider { .. }
                )
            {
                continue;
            }
            let mid = a.rect.y + a.rect.h / 2.0;
            let name = self.access[..i]
                .iter()
                .rev()
                .find(|t| {
                    t.role == AccessRole::Text && t.rect.y <= mid && mid <= t.rect.y + t.rect.h
                })
                .map(|t| t.name.clone());
            if let Some(name) = name {
                self.access[i].name = name;
            }
        }
    }

    /// Moves everything by (`dx`, `dy`) physical pixels: for scrolling,
    /// and for putting scenes side by side.
    pub fn translate(&mut self, dx: f32, dy: f32) {
        let shift = |r: &mut Rect| {
            r.x += dx;
            r.y += dy;
        };
        for op in &mut self.ops {
            match op {
                Op::Fill { rect, .. }
                | Op::Icon { rect, .. }
                | Op::Image { rect, .. }
                | Op::Picture { rect, .. }
                | Op::Border { rect, .. } => shift(rect),
                Op::Text {
                    x, y, clip_right, ..
                } => {
                    *x += dx;
                    *y += dy;
                    *clip_right += dx;
                }
            }
        }
        for r in &mut self.regions {
            shift(&mut r.rect);
        }
        for a in &mut self.access {
            shift(&mut a.rect);
        }
    }

    /// Adds `other` on top of this scene. Keys must not clash.
    pub fn append(&mut self, other: Scene<M>) {
        self.ops.extend(other.ops);
        self.regions.extend(other.regions);
        self.access.extend(other.access);
        self.size = (self.size.0.max(other.size.0), self.size.1.max(other.size.1));
    }

    pub fn region_at(&self, x: f32, y: f32) -> Option<&Region<M>> {
        self.regions.iter().rev().find(|r| r.rect.contains(x, y))
    }

    pub fn region(&self, key: u64) -> Option<&Region<M>> {
        self.regions.iter().find(|r| r.key == key)
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Size {
    w: f32,
    h: f32,
    /// Width labels could give up.
    shrink: f32,
}

struct Ctx<'a, F> {
    fonts: &'a mut F,
    scale: f32,
    hovered: Option<u64>,
    /// The access node of the button being placed, which text inside it
    /// names.
    button: Option<usize>,
    /// What the first icon in that button means.
    icon: Option<&'static str>,
}

impl<F: Fonts> Ctx<'_, F> {
    fn s(&self, v: f32) -> f32 {
        v * self.scale
    }

    fn pad(&self, p: [f32; 4]) -> [f32; 4] {
        p.map(|v| (v * self.scale).round())
    }

    fn measure<M>(&mut self, node: &Node<M>) -> Size {
        match node {
            Node::Paragraph(p) => {
                let lines = wrap(self.fonts, &p.text, p.style, self.s(p.width), p.max_lines);
                Size {
                    w: self.s(p.width).round(),
                    h: self.fonts.line_height(p.style) * lines.len() as f32,
                    shrink: 0.0,
                }
            }
            Node::Label(l) => {
                let w = self.fonts.width(&l.text, l.style);
                let h = self.fonts.line_height(l.style);
                Size {
                    w,
                    h,
                    shrink: if l.shrink { w } else { 0.0 },
                }
            }
            Node::Picture { w, h, .. } => Size {
                w: self.s(*w).round(),
                h: self.s(*h).round(),
                shrink: 0.0,
            },
            Node::Icon { size, .. } | Node::Image { size, .. } => {
                let v = self.s(*size).round();
                Size {
                    w: v,
                    h: v,
                    shrink: 0.0,
                }
            }
            Node::Row(st) | Node::Column(st) => {
                let row = matches!(node, Node::Row(_));
                let (mut main, mut cross, mut shrink, mut n) = (0.0f32, 0.0f32, 0.0, 0);
                for child in &st.children {
                    if child.is_empty_row() {
                        continue;
                    }
                    let c = self.measure(child);
                    n += 1;
                    if row {
                        main += c.w;
                        cross = cross.max(c.h);
                        shrink += c.shrink;
                    } else {
                        main += c.h;
                        cross = cross.max(c.w);
                        shrink = f32::max(shrink, c.shrink);
                    }
                }
                if n > 1 {
                    main += self.s(st.spacing) * (n - 1) as f32;
                }
                let [t, r, b, l] = self.pad(st.padding);
                if row {
                    Size {
                        w: main + l + r,
                        h: cross + t + b,
                        shrink,
                    }
                } else {
                    Size {
                        w: cross + l + r,
                        h: main + t + b,
                        shrink,
                    }
                }
            }
            Node::Button(b) => {
                let c = self.measure(&b.child);
                let (px, py) = (self.s(b.padding.0).round(), self.s(b.padding.1).round());
                Size {
                    w: (c.w + 2.0 * px).max(self.s(b.min_width)),
                    h: (c.h + 2.0 * py).max(self.s(b.min_height)),
                    shrink: c.shrink,
                }
            }
            Node::Toggle(_) => Size {
                w: self.s(38.0).round(),
                h: self.s(22.0).round(),
                shrink: 0.0,
            },
            Node::Slider(sl) => Size {
                w: self.s(sl.min_width),
                h: self.s(22.0).round(),
                shrink: 0.0,
            },
            Node::Field(f) => Size {
                w: self.s(f.min_width),
                h: (self.fonts.line_height(f.style) + self.s(14.0)).round(),
                shrink: 0.0,
            },
            Node::Space(w, h) => Size {
                w: self.s(*w),
                h: self.s(*h),
                shrink: 0.0,
            },
            Node::Fill => Size::default(),
            Node::Separator(_) => Size {
                w: 0.0,
                h: self.s(1.0).round().max(1.0),
                shrink: 0.0,
            },
        }
    }

    /// Lays `node` out in `rect`.
    fn place<M: Clone>(&mut self, node: &Node<M>, rect: Rect, scene: &mut Scene<M>) {
        match node {
            Node::Paragraph(p) => {
                let lh = self.fonts.line_height(p.style);
                let width = self.s(p.width).min(rect.w);
                let lines = wrap(self.fonts, &p.text, p.style, width, p.max_lines);
                scene.access_text(self.button, &lines.join(" "), rect);
                for (i, text) in lines.into_iter().enumerate() {
                    scene.ops.push(Op::Text {
                        x: rect.x,
                        y: (rect.y + lh * i as f32).round(),
                        text,
                        style: p.style,
                        clip_right: rect.x + rect.w + 1.0,
                    });
                }
            }
            Node::Label(l) => {
                let lh = self.fonts.line_height(l.style);
                let mut text = l.text.clone();
                let w = self.fonts.width(&text, l.style);
                if w > rect.w + 0.5 {
                    text = self.fonts.ellipsize(&text, l.style, rect.w);
                }
                // The whole text, even where cut short on screen.
                scene.access_text(self.button, &l.text, rect);
                if !text.is_empty() {
                    scene.ops.push(Op::Text {
                        x: rect.x,
                        y: (rect.y + (rect.h - lh) / 2.0).round(),
                        text,
                        style: l.style,
                        clip_right: rect.x + rect.w + 1.0,
                    });
                }
            }
            Node::Icon { icon, size, color } => {
                if self.button.is_some() && self.icon.is_none() {
                    self.icon = Some(icon.description());
                }
                let v = self.s(*size).round();
                scene.ops.push(Op::Icon {
                    rect: Rect {
                        x: (rect.x + (rect.w - v) / 2.0).round(),
                        y: (rect.y + (rect.h - v) / 2.0).round(),
                        w: v,
                        h: v,
                    },
                    icon: *icon,
                    color: *color,
                });
            }
            Node::Picture {
                image,
                w,
                h,
                radius,
            } => {
                let (w, h) = (self.s(*w).round(), self.s(*h).round());
                scene.ops.push(Op::Picture {
                    rect: Rect {
                        x: (rect.x + (rect.w - w) / 2.0).round(),
                        y: (rect.y + (rect.h - h) / 2.0).round(),
                        w,
                        h,
                    },
                    image: image.clone(),
                    radius: self.s(*radius),
                });
            }
            Node::Image { image, size } => {
                let v = self.s(*size).round();
                scene.ops.push(Op::Image {
                    rect: Rect {
                        x: (rect.x + (rect.w - v) / 2.0).round(),
                        y: (rect.y + (rect.h - v) / 2.0).round(),
                        w: v,
                        h: v,
                    },
                    image: image.clone(),
                });
            }
            Node::Row(st) => {
                self.background(st, rect, scene);
                let inner = rect.inset(self.pad(st.padding));
                let kids: Vec<(&Node<M>, Size)> = st
                    .children
                    .iter()
                    .filter(|c| !c.is_empty_row())
                    .map(|c| (c, self.measure(c)))
                    .collect();
                let gap = self.s(st.spacing);
                let natural: f32 = kids.iter().map(|(_, s)| s.w).sum::<f32>()
                    + gap * kids.len().saturating_sub(1) as f32;
                let mut extra = inner.w - natural;
                let flex = kids.iter().filter(|(c, _)| c.flexible()).count();
                let share = if flex > 0 {
                    extra.max(0.0) / flex as f32
                } else {
                    0.0
                };
                let mut x = inner.x;
                for (i, (child, size)) in kids.iter().enumerate() {
                    let mut w = size.w;
                    if extra < 0.0 && size.shrink > 0.0 {
                        let cut = (-extra).min(size.shrink);
                        w -= cut;
                        extra += cut;
                    } else if child.flexible() {
                        w += share;
                    }
                    let h = if matches!(child, Node::Column(_)) {
                        inner.h
                    } else {
                        size.h.min(inner.h)
                    };
                    let y = match st.align {
                        Align::Start => inner.y,
                        Align::Center => inner.y + ((inner.h - h) / 2.0).round(),
                        Align::End => inner.y + inner.h - h,
                    };
                    self.place(child, Rect { x, y, w, h }, scene);
                    x += w;
                    if i + 1 < kids.len() {
                        x += gap;
                    }
                }
            }
            Node::Column(st) => {
                self.background(st, rect, scene);
                let inner = rect.inset(self.pad(st.padding));
                let kids: Vec<(&Node<M>, Size)> = st
                    .children
                    .iter()
                    .filter(|c| !c.is_empty_row())
                    .map(|c| (c, self.measure(c)))
                    .collect();
                let gap = self.s(st.spacing);
                let natural: f32 = kids.iter().map(|(_, s)| s.h).sum::<f32>()
                    + gap * kids.len().saturating_sub(1) as f32;
                let extra = (inner.h - natural).max(0.0);
                let fills = kids.iter().filter(|(c, _)| matches!(c, Node::Fill)).count();
                let mut y = inner.y;
                for (i, (child, size)) in kids.iter().enumerate() {
                    let mut h = size.h;
                    if matches!(child, Node::Fill) {
                        h += extra / fills as f32;
                    }
                    let (x, w) = match st.align {
                        Align::Center if !matches!(child, Node::Separator(_)) => {
                            let w = size.w.min(inner.w);
                            (inner.x + ((inner.w - w) / 2.0).round(), w)
                        }
                        _ => (inner.x, inner.w),
                    };
                    self.place(child, Rect { x, y, w, h }, scene);
                    y += h;
                    if i + 1 < kids.len() {
                        y += gap;
                    }
                }
            }
            Node::Button(b) => {
                let radius = self.s(b.radius);
                if let Some(color) = b.background {
                    scene.ops.push(Op::Fill {
                        rect,
                        color,
                        radius,
                    });
                }
                if self.hovered == Some(b.key)
                    && let Some(color) = b.hover
                {
                    scene.ops.push(Op::Fill {
                        rect,
                        color,
                        radius,
                    });
                }
                if let Some(color) = b.border {
                    scene.ops.push(Op::Border {
                        rect,
                        color,
                        radius,
                        width: self.s(1.5).round().max(1.0),
                    });
                }
                if let Some(color) = b.indicator {
                    let ih = self.s(2.0).round().max(1.0);
                    let iw = (rect.w * 0.5).max(self.s(4.0));
                    scene.ops.push(Op::Fill {
                        rect: Rect {
                            x: (rect.x + (rect.w - iw) / 2.0).round(),
                            y: rect.y + rect.h - ih,
                            w: iw.round(),
                            h: ih,
                        },
                        color,
                        radius: ih / 2.0,
                    });
                }
                let (px, py) = (self.s(b.padding.0).round(), self.s(b.padding.1).round());
                let inner = rect.inset([py, px, py, px]);
                let child = match b.align {
                    Align::Center => {
                        let c = self.measure(&b.child);
                        let w = c.w.min(inner.w);
                        Rect {
                            x: inner.x + ((inner.w - w) / 2.0).round(),
                            w,
                            ..inner
                        }
                    }
                    _ => inner,
                };
                // Before the child's, so buttons inside it come later and
                // win in `region_at`.
                let active =
                    b.on_click.is_some() || b.on_scroll.is_some() || b.on_secondary.is_some();
                if active {
                    scene.regions.push(Region {
                        rect,
                        key: b.key,
                        on_click: b.on_click.clone(),
                        on_secondary: b.on_secondary.clone(),
                        on_scroll: b.on_scroll.clone(),
                        on_drag: None,
                    });
                    let me = scene.access.len();
                    let outer = (self.button.replace(me), self.icon.take());
                    scene.access.push(Access {
                        key: b.key,
                        role: AccessRole::Button,
                        name: String::new(),
                        rect,
                    });
                    self.place(&b.child, child, scene);
                    // The icon tells what the text is about ("Wi-Fi",
                    // "Volume"), unless the text says it already; alone,
                    // it is the name (power, close...).
                    if let Some(icon) = self.icon {
                        let name = &mut scene.access[me].name;
                        if !name.to_lowercase().contains(&icon.to_lowercase()) {
                            *name = if name.is_empty() {
                                icon.to_owned()
                            } else {
                                format!("{icon} {name}")
                            };
                        }
                    }
                    (self.button, self.icon) = outer;
                } else {
                    self.place(&b.child, child, scene);
                }
            }
            Node::Toggle(t) => {
                let size = self.measure(node);
                let r = Rect {
                    x: rect.x + rect.w - size.w,
                    y: (rect.y + (rect.h - size.h) / 2.0).round(),
                    w: size.w,
                    h: size.h,
                };
                scene.ops.push(Op::Fill {
                    rect: r,
                    color: if t.on { t.accent } else { t.off },
                    radius: r.h / 2.0,
                });
                let m = self.s(3.0).round();
                let d = r.h - 2.0 * m;
                scene.ops.push(Op::Fill {
                    rect: Rect {
                        x: if t.on { r.x + r.w - m - d } else { r.x + m },
                        y: r.y + m,
                        w: d,
                        h: d,
                    },
                    color: knob_color(t),
                    radius: d / 2.0,
                });
                scene.access.push(Access {
                    key: t.key,
                    role: AccessRole::Toggle { on: t.on },
                    name: String::new(),
                    rect: r,
                });
                scene.regions.push(Region {
                    rect: r,
                    key: t.key,
                    on_click: Some(t.on_click.clone()),
                    on_secondary: None,
                    on_scroll: None,
                    on_drag: None,
                });
            }
            Node::Slider(sl) => {
                let th = self.s(4.0).round().max(2.0);
                let knob = self.s(14.0).round();
                // The track leaves room for the knob at both ends.
                let track = Rect {
                    x: rect.x + knob / 2.0,
                    y: (rect.y + (rect.h - th) / 2.0).round(),
                    w: (rect.w - knob).max(1.0),
                    h: th,
                };
                let v = sl.value.clamp(0.0, 1.0);
                scene.ops.push(Op::Fill {
                    rect: track,
                    color: sl.track,
                    radius: th / 2.0,
                });
                scene.ops.push(Op::Fill {
                    rect: Rect {
                        w: track.w * v,
                        ..track
                    },
                    color: sl.accent,
                    radius: th / 2.0,
                });
                scene.ops.push(Op::Fill {
                    rect: Rect {
                        x: (track.x + track.w * v - knob / 2.0).round(),
                        y: (rect.y + (rect.h - knob) / 2.0).round(),
                        w: knob,
                        h: knob,
                    },
                    color: sl.accent,
                    radius: knob / 2.0,
                });
                scene.access.push(Access {
                    key: sl.key,
                    role: AccessRole::Slider { value: v },
                    name: String::new(),
                    rect,
                });
                let step = 0.05;
                let f = sl.on_change.clone();
                scene.regions.push(Region {
                    rect: Rect {
                        x: track.x,
                        w: track.w,
                        ..rect
                    },
                    key: sl.key,
                    on_click: None,
                    on_secondary: None,
                    on_scroll: Some((f((v + step).min(1.0)), f((v - step).max(0.0)))),
                    on_drag: Some(sl.on_change.clone()),
                });
            }
            Node::Field(fld) => self.place_field(fld, rect, scene),
            Node::Space(..) | Node::Fill => {}
            Node::Separator(color) => {
                let h = self.s(1.0).round().max(1.0);
                scene.ops.push(Op::Fill {
                    rect: Rect {
                        y: rect.y + ((rect.h - h) / 2.0).round(),
                        h,
                        ..rect
                    },
                    color: *color,
                    radius: 0.0,
                });
            }
        }
    }

    fn place_field<M: Clone>(&mut self, fld: &Field<M>, rect: Rect, scene: &mut Scene<M>) {
        scene.access.push(Access {
            key: fld.key,
            role: AccessRole::Field {
                text: if fld.password {
                    "•".repeat(fld.text.chars().count())
                } else {
                    fld.text.clone()
                },
                password: fld.password,
                focused: fld.focused,
            },
            name: fld.placeholder.clone(),
            rect,
        });
        let radius = self.s(fld.radius);
        scene.ops.push(Op::Fill {
            rect,
            color: fld.background,
            radius,
        });
        if fld.focused {
            scene.ops.push(Op::Border {
                rect,
                color: fld.accent,
                radius,
                width: self.s(1.5).round().max(1.0),
            });
        }
        let pad = self.s(10.0).round();
        let inner = rect.inset([0.0, pad, 0.0, pad]);
        let lh = self.fonts.line_height(fld.style);
        let ty = (rect.y + (rect.h - lh) / 2.0).round();
        let shown = if fld.password {
            "•".repeat(fld.text.chars().count())
        } else {
            fld.text.clone()
        };
        let mut caret_x = inner.x;
        if shown.is_empty() {
            if !fld.placeholder.is_empty() {
                let style = TextStyle {
                    color: fld.placeholder_color,
                    ..fld.style
                };
                let text = self.fonts.ellipsize(&fld.placeholder, style, inner.w);
                scene.ops.push(Op::Text {
                    x: inner.x,
                    y: ty,
                    text,
                    style,
                    clip_right: inner.x + inner.w,
                });
            }
        } else {
            // The end stays visible: long text scrolls left.
            let room = inner.w - self.s(4.0);
            let chars: Vec<char> = shown.chars().collect();
            let mut start = 0;
            let mut visible = shown.clone();
            while start < chars.len() && self.fonts.width(&visible, fld.style) > room {
                start += 1;
                visible = chars[start..].iter().collect();
            }
            caret_x = inner.x + self.fonts.width(&visible, fld.style);
            scene.ops.push(Op::Text {
                x: inner.x,
                y: ty,
                text: visible,
                style: fld.style,
                clip_right: inner.x + inner.w,
            });
        }
        if fld.focused {
            let cw = self.s(1.5).round().max(1.0);
            scene.ops.push(Op::Fill {
                rect: Rect {
                    x: caret_x.round() + 1.0,
                    y: ty + lh * 0.15,
                    w: cw,
                    h: lh * 0.7,
                },
                color: fld.accent,
                radius: 0.0,
            });
        }
        scene.regions.push(Region {
            rect,
            key: fld.key,
            on_click: Some(fld.on_focus.clone()),
            on_secondary: None,
            on_scroll: None,
            on_drag: None,
        });
    }

    fn background<M>(&self, st: &Stack<M>, rect: Rect, scene: &mut Scene<M>) {
        if let Some(color) = st.background {
            scene.ops.push(Op::Fill {
                rect,
                color,
                radius: self.s(st.radius),
            });
        }
    }
}

/// Breaks `text` into lines at most `max` physical pixels wide, at spaces
/// (inside words only when a word alone is too wide). Past `max_lines`, the
/// last line is cut with an ellipsis.
pub fn wrap(
    fonts: &mut impl Fonts,
    text: &str,
    style: TextStyle,
    max: f32,
    max_lines: usize,
) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let space = fonts.width(" ", style);
    // Whether more text follows what fit.
    let mut cut = false;
    'paragraphs: for para in text.split('\n') {
        let mut line = String::new();
        let mut w = 0.0;
        for word in para.split_whitespace() {
            let ww = fonts.width(word, style);
            if !line.is_empty() && w + space + ww <= max {
                line.push(' ');
                line.push_str(word);
                w += space + ww;
                continue;
            }
            if !line.is_empty() {
                if lines.len() + 1 >= max_lines {
                    lines.push(line);
                    cut = true;
                    break 'paragraphs;
                }
                lines.push(std::mem::take(&mut line));
            }
            if ww <= max {
                line = word.to_owned();
                w = ww;
                continue;
            }
            // Too wide alone: as much per line as fits.
            let mut rest: &str = word;
            while !rest.is_empty() {
                let mut end = rest.len();
                while end > 0 && fonts.width(&rest[..end], style) > max {
                    end = rest[..end].char_indices().last().map_or(0, |(i, _)| i);
                }
                if end == 0 {
                    end = rest.chars().next().map_or(rest.len(), char::len_utf8);
                }
                let piece = &rest[..end];
                rest = &rest[end..];
                if rest.is_empty() {
                    line = piece.to_owned();
                    w = fonts.width(piece, style);
                } else {
                    if lines.len() + 1 >= max_lines {
                        lines.push(piece.to_owned());
                        cut = true;
                        break 'paragraphs;
                    }
                    lines.push(piece.to_owned());
                }
            }
        }
        if lines.len() >= max_lines {
            cut = true;
            break;
        }
        if !line.is_empty() || !para.trim().is_empty() {
            lines.push(line);
        }
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        cut = true;
    }
    if cut && let Some(last) = lines.last_mut() {
        let longer = format!("{last} …");
        *last = fonts.ellipsize(&longer, style, max);
        if !last.ends_with('…') {
            last.push('…');
        }
    }
    lines
}

/// Lays out a bar: `left` from the left end, `right` to the right end,
/// `center` in the middle; sizes in physical pixels except `padding` and
/// `spacing` (logical). A long title on a side is cut before the center
/// moves off center.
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
        hovered,
        button: None,
        icon: None,
    };
    let pad = padding * scale;
    let gap = spacing * scale;
    let (l, c, r) = (ctx.measure(left), ctx.measure(center), ctx.measure(right));
    let mut scene = Scene {
        size: (width, height),
        ..Scene::default()
    };
    let inner = (width - 2.0 * pad).max(0.0);
    let gap_after = |w: f32| if w > 0.0 { w + gap } else { 0.0 };
    // The center stays centered: each side gets the room beside it.
    let centered = (width - c.w) / 2.0;
    let (left_room, right_room) = if c.w > 0.0 {
        (centered - gap - pad, width - pad - (centered + c.w) - gap)
    } else {
        // No center: the left side goes first, the right gets the rest.
        let left_room = inner - gap_after(r.w);
        let left_w = l.w - (l.w - left_room).clamp(0.0, l.shrink);
        (left_room, inner - gap_after(left_w))
    };
    let left_w = l.w - (l.w - left_room).clamp(0.0, l.shrink);
    let right_w = r.w - (r.w - right_room).clamp(0.0, r.shrink);
    // Sides that still don't fit push the center aside, and cut it.
    let lo = pad + gap_after(left_w);
    let hi = width - pad - gap_after(right_w);
    let cx = centered.clamp(lo.min(hi - c.w), (hi - c.w).max(lo));
    let center_w = (hi - cx).min(c.w).max(0.0);

    let rect = |x: f32, w: f32| Rect {
        x: x.round(),
        y: 0.0,
        w,
        h: height,
    };
    ctx.place(left, rect(pad, left_w), &mut scene);
    ctx.place(center, rect(cx, center_w), &mut scene);
    ctx.place(right, rect(width - pad - right_w, right_w), &mut scene);
    scene.name_controls();
    scene
}

/// Lays out a panel `width` physical pixels wide, as tall as its content
/// (at most `max_height`).
pub fn layout_panel<M: Clone>(
    fonts: &mut impl Fonts,
    root: &Node<M>,
    width: f32,
    max_height: f32,
    scale: f32,
    hovered: Option<u64>,
) -> Scene<M> {
    let mut ctx = Ctx {
        fonts,
        scale,
        hovered,
        button: None,
        icon: None,
    };
    let size = ctx.measure(root);
    let height = size.h.min(max_height).max(1.0).ceil();
    let mut scene = Scene {
        size: (width, height),
        ..Scene::default()
    };
    ctx.place(
        root,
        Rect {
            x: 0.0,
            y: 0.0,
            w: width,
            h: height,
        },
        &mut scene,
    );
    scene.name_controls();
    scene
}

/// The natural size of `root`, in physical pixels.
pub fn measure<M>(fonts: &mut impl Fonts, root: &Node<M>, scale: f32) -> (f32, f32) {
    let mut ctx = Ctx {
        fonts,
        scale,
        hovered: None,
        button: None,
        icon: None,
    };
    let s = ctx.measure(root);
    (s.w, s.h)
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
    if let Some(path) = rounded(rect, r) {
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

/// Strokes a rounded rectangle `width` wide, inside `rect`.
pub fn border_rect(pixmap: &mut Pixmap, rect: Rect, color: Color, radius: f32, width: f32) {
    let half = width / 2.0;
    let inner = rect.inset([half; 4]);
    let r = (radius - half)
        .min(inner.w / 2.0)
        .min(inner.h / 2.0)
        .max(0.0);
    let Some(path) = rounded(inner, r) else {
        return;
    };
    let stroke = tiny_skia::Stroke {
        width,
        ..Default::default()
    };
    pixmap.stroke_path(
        &path,
        &paint_of(color),
        &stroke,
        Transform::identity(),
        None,
    );
}

/// A rounded rectangle's outline.
fn rounded(rect: Rect, r: f32) -> Option<tiny_skia::Path> {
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
    pb.finish()
}

/// Paints `scene` over `background`, its corners rounded by `corner`
/// physical pixels (outside them stays transparent).
pub fn paint<M>(
    pixmap: &mut Pixmap,
    text: &mut Text,
    scale: f32,
    background: Color,
    corner: f32,
    scene: &Scene<M>,
) {
    pixmap.fill(tiny_skia::Color::TRANSPARENT);
    let (w, h) = (pixmap.width() as f32, pixmap.height() as f32);
    fill_rect(
        pixmap,
        Rect {
            x: 0.0,
            y: 0.0,
            w,
            h,
        },
        background,
        corner,
    );
    let ph = pixmap.height() as i32;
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
                (x.floor() as i32, 0, clip_right.ceil() as i32, ph),
            ),
            Op::Icon { rect, icon, color } => icons::draw(pixmap, *icon, *rect, *color),
            Op::Image { rect, image } => image.draw(pixmap, *rect),
            Op::Picture {
                rect,
                image,
                radius,
            } => {
                if let Some(path) = rounded(*rect, radius.min(rect.w / 2.0).min(rect.h / 2.0)) {
                    image.draw_cover(pixmap, *rect, &path);
                }
            }
            Op::Border {
                rect,
                color,
                radius,
                width,
            } => border_rect(pixmap, *rect, *color, *radius, *width),
        }
    }
}

/// The toggle's knob: its own color, but dark on a light track (a white
/// accent with light text would hide it).
fn knob_color<M>(t: &Toggle<M>) -> Color {
    let light = |c: Color| {
        0.2126 * f32::from(c.r) + 0.7152 * f32::from(c.g) + 0.0722 * f32::from(c.b) > 160.0
    };
    if t.on && light(t.accent) && light(t.knob) {
        Color::rgba(0x00, 0x00, 0x00, 0xd0)
    } else {
        t.knob
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knob_stays_visible_on_a_light_track() {
        let toggle = |on, accent| Toggle {
            on,
            key: 0,
            on_click: (),
            accent,
            off: Color::rgba(0xff, 0xff, 0xff, 0x12),
            knob: Color::rgb(0xee, 0xee, 0xee),
        };
        let white = Color::rgb(0xff, 0xff, 0xff);
        let lavender = Color::rgb(0x6d, 0x4a, 0xa8);
        assert_eq!(knob_color(&toggle(true, white)).r, 0);
        assert_eq!(
            knob_color(&toggle(false, white)),
            Color::rgb(0xee, 0xee, 0xee)
        );
        assert_eq!(
            knob_color(&toggle(true, lavender)),
            Color::rgb(0xee, 0xee, 0xee)
        );
    }

    /// Every character is 10 pixels wide, lines 16 high.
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
                _ => None,
            })
            .collect()
    }

    #[test]
    fn paragraphs_wrap_at_spaces() {
        let w = |t: &str, max: f32, n: usize| wrap(&mut Mono, t, S, max, n);
        assert_eq!(w("one two three", 80.0, 5), ["one two", "three"]);
        assert_eq!(w("a\nb", 80.0, 5), ["a", "b"]);
        // Too long a word is broken.
        assert_eq!(w("abcdefghij", 40.0, 5), ["abcd", "efgh", "ij"]);
        // Cut at two lines, with an ellipsis.
        let cut = w("one two three four five", 80.0, 2);
        assert_eq!(cut.len(), 2);
        assert_eq!(cut[0], "one two");
        assert!(cut[1].ends_with('…'), "{cut:?}");
        assert!(w("", 80.0, 3).is_empty());
    }

    fn button(text: &str, key: u64) -> Node<u64> {
        let mut b = Button::new(Node::label(text, S), key);
        b.on_click = Some(key);
        b.padding = (5.0, 0.0);
        b.hover = Some(Color::rgb(1, 1, 1));
        Node::button(b)
    }

    #[test]
    fn screen_readers_get_names_and_roles() {
        let toggle = Node::Toggle(Toggle {
            on: true,
            key: 7,
            on_click: 7,
            accent: Color::rgb(1, 1, 1),
            off: Color::rgb(0, 0, 0),
            knob: Color::rgb(2, 2, 2),
        });
        let mut close = Button::new(
            Node::Icon {
                icon: crate::Icon::Close,
                size: 12.0,
                color: Color::rgb(1, 1, 1),
            },
            9,
        );
        close.on_click = Some(9);
        let root = Node::column(
            vec![
                Node::row(
                    vec![Node::label("Do not disturb", S), Node::Fill, toggle],
                    0.0,
                ),
                button("Clear all", 3),
                Node::button(close),
            ],
            0.0,
        );
        let scene = layout_panel(&mut Mono, &root, 300.0, 500.0, 1.0, None);
        let got: Vec<(AccessRole, &str)> = scene
            .access
            .iter()
            .map(|a| (a.role.clone(), a.name.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (AccessRole::Text, "Do not disturb"),
                (AccessRole::Toggle { on: true }, "Do not disturb"),
                (AccessRole::Button, "Clear all"),
                (AccessRole::Button, "Close"),
            ]
        );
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
        assert_eq!(
            scene.region_at(15.0, 15.0).and_then(|r| r.on_click),
            Some(1)
        );
        assert_eq!(
            scene.region_at(45.0, 15.0).and_then(|r| r.on_click),
            Some(2)
        );
        assert!(scene.region_at(65.0, 15.0).is_none());
        let fills = scene
            .ops
            .iter()
            .filter(|o| matches!(o, Op::Fill { .. }))
            .count();
        assert_eq!(fills, 1, "only the hovered button has a background");
    }

    #[test]
    fn buttons_inside_buttons_win() {
        let mut inner = Button::new(Node::label("x", S), 2);
        inner.on_click = Some(2);
        inner.padding = (0.0, 0.0);
        let mut outer = Button::new(
            Node::row(
                vec![Node::label("ab", S), Node::Fill, Node::button(inner)],
                0.0,
            ),
            1,
        );
        outer.on_click = Some(1);
        outer.padding = (0.0, 0.0);
        outer.align = Align::Start;
        let scene = layout_panel(&mut Mono, &Node::button(outer), 100.0, 500.0, 1.0, None);
        assert_eq!(scene.region_at(5.0, 5.0).and_then(|r| r.on_click), Some(1));
        assert_eq!(scene.region_at(95.0, 5.0).and_then(|r| r.on_click), Some(2));
    }

    #[test]
    fn rows_give_leftover_width_to_fill() {
        let root = Node::<u64>::row(
            vec![Node::label("ab", S), Node::Fill, Node::label("cd", S)],
            0.0,
        );
        let scene = layout_panel(&mut Mono, &root, 200.0, 500.0, 1.0, None);
        assert_eq!(
            texts(&scene),
            vec![(0.0, "ab".into()), (180.0, "cd".into())]
        );
        assert_eq!(scene.size, (200.0, 16.0));
    }

    #[test]
    fn columns_stack_and_pad() {
        let root = Node::<u64>::Column(
            Stack::new(vec![Node::label("a", S), Node::label("b", S)], 4.0).padding(10.0),
        );
        let scene = layout_panel(&mut Mono, &root, 100.0, 500.0, 1.0, None);
        let ys: Vec<f32> = scene
            .ops
            .iter()
            .filter_map(|o| match o {
                Op::Text { y, .. } => Some(*y),
                _ => None,
            })
            .collect();
        assert_eq!(ys, vec![10.0, 30.0]);
        assert_eq!(scene.size.1, 10.0 + 16.0 + 4.0 + 16.0 + 10.0);
    }

    #[test]
    fn sliders_map_pointer_to_value() {
        let root = Node::<u64>::Slider(Slider {
            value: 0.5,
            key: 7,
            on_change: Rc::new(|v| (v * 100.0).round() as u64),
            accent: Color::rgb(1, 1, 1),
            track: Color::rgb(0, 0, 0),
            min_width: 100.0,
        });
        let scene = layout_panel(&mut Mono, &root, 114.0, 500.0, 1.0, None);
        let r = scene.region(7).unwrap();
        // The track runs from 7 to 107 (room for the 14 px knob).
        assert_eq!(r.drag(7.0), Some(0));
        assert_eq!(r.drag(57.0), Some(50));
        assert_eq!(r.drag(500.0), Some(100));
        assert_eq!(r.on_scroll, Some((55, 45)));
    }
}
