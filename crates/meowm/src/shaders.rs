//! Rounded corners, rounded borders and shadows, drawn with GLES shaders.
//!
//! Both renderers meowm uses wrap a [`GlesRenderer`]: nested it is used
//! directly, on a TTY through the multi-GPU renderer. [`MeowRenderer`] gives
//! the shader elements here the GLES renderer and frame underneath either.
//! The shaders compile once per GL context and are kept in its user data.

use std::rc::Rc;

use smithay::{
    backend::renderer::{
        ImportAll, ImportMem, Renderer, RendererSuper, Texture,
        element::{
            Element, Id, Kind, RenderElement, UnderlyingStorage,
            memory::MemoryRenderBufferRenderElement,
            surface::{WaylandSurfaceRenderElement, WaylandSurfaceTexture},
        },
        gles::{
            GlesError, GlesFrame, GlesPixelProgram, GlesRenderer, GlesTexProgram, Uniform,
            UniformName, UniformType, element::PixelShaderElement,
        },
        utils::{CommitCounter, DamageSet, OpaqueRegions},
    },
    utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform},
};
use tracing::warn;

/// A renderer meowm draws with, and the GLES renderer inside it.
pub trait MeowRenderer: Renderer + ImportAll + ImportMem {
    fn gles(&mut self) -> &mut GlesRenderer;

    fn gles_frame<'f, 'a, 'b>(
        frame: &'f mut <Self as RendererSuper>::Frame<'a, 'b>,
    ) -> &'f mut GlesFrame<'a, 'b>
    where
        'b: 'a,
        Self: 'a;

    fn gles_error(err: GlesError) -> <Self as RendererSuper>::Error;
}

impl MeowRenderer for GlesRenderer {
    fn gles(&mut self) -> &mut GlesRenderer {
        self
    }

    fn gles_frame<'f, 'a, 'b>(frame: &'f mut GlesFrame<'a, 'b>) -> &'f mut GlesFrame<'a, 'b>
    where
        'b: 'a,
        Self: 'a,
    {
        frame
    }

    fn gles_error(err: GlesError) -> GlesError {
        err
    }
}

/// The compiled shaders of one GL context.
pub struct Shaders {
    /// Window surfaces clipped to a rounded rectangle.
    pub rounded: GlesTexProgram,
    /// A rounded ring: the border.
    pub border: GlesPixelProgram,
    /// A soft rounded rectangle: the shadow.
    pub shadow: GlesPixelProgram,
}

/// The shaders of `renderer`'s context, compiled on first use. `None` if
/// they don't compile (everything is then drawn square and shadowless).
pub fn shaders(renderer: &mut GlesRenderer) -> Option<Rc<Shaders>> {
    let data = renderer.egl_context().user_data();
    if let Some(s) = data.get::<Option<Rc<Shaders>>>() {
        return s.clone();
    }
    let compiled = compile(renderer)
        .inspect_err(|e| warn!("cannot compile the shaders (no rounded corners or shadows): {e}"))
        .ok()
        .map(Rc::new);
    renderer
        .egl_context()
        .user_data()
        .insert_if_missing(|| compiled.clone());
    compiled
}

fn compile(renderer: &mut GlesRenderer) -> Result<Shaders, GlesError> {
    let rounded = renderer.compile_custom_texture_shader(
        ROUNDED_FRAG,
        &[
            UniformName::new("geo_map", UniformType::_4f),
            UniformName::new("geo_size", UniformType::_2f),
            UniformName::new("radius", UniformType::_1f),
            UniformName::new("cover", UniformType::_1f),
        ],
    )?;
    let border = renderer.compile_custom_pixel_shader(
        BORDER_FRAG,
        &[
            UniformName::new("color", UniformType::_4f),
            UniformName::new("radius", UniformType::_1f),
            UniformName::new("border", UniformType::_1f),
        ],
    )?;
    let shadow = renderer.compile_custom_pixel_shader(
        SHADOW_FRAG,
        &[
            UniformName::new("color", UniformType::_4f),
            UniformName::new("shape", UniformType::_4f),
            UniformName::new("radius", UniformType::_1f),
            UniformName::new("softness", UniformType::_1f),
        ],
    )?;
    Ok(Shaders {
        rounded,
        border,
        shadow,
    })
}

const ROUNDED_FRAG: &str = concat!(
    r"
//_DEFINES_

#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif

precision highp float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif

uniform float alpha;
varying vec2 v_coords;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

// Texture coordinates to pixels within the window's frame: xy scale, zw add.
uniform vec4 geo_map;
uniform vec2 geo_size;
uniform float radius;
// How opaque what the surface draws over this is, at its edges (0 for
// windows: unknown). The blur behind a translucent shell surface fades
// out faster there, so stacked smoothed edges show no more wallpaper than
// its inside does.
uniform float cover;
",
    r"
float rounded_box(vec2 p, vec2 half_size, float r) {
    r = min(r, min(half_size.x, half_size.y));
    vec2 q = abs(p) - half_size + vec2(r);
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

void main() {
    vec4 color = texture2D(tex, v_coords);
#if defined(NO_ALPHA)
    color = vec4(color.rgb, 1.0);
#endif
    vec2 p = v_coords * geo_map.xy + geo_map.zw;
    float d = rounded_box(p - geo_size * 0.5, geo_size * 0.5, radius);
    float c = clamp(0.5 - d, 0.0, 1.0);
    // Under something drawn c-covered and cover-opaque, blur at c would
    // show c*(1 - cover*c) of the wallpaper, not c*(1 - cover): this fixes c.
    if (c < 1.0) {
        c = c * (1.0 - cover) / max(1.0 - c * cover, 1e-4);
    }
    color = color * alpha * c;
#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
#endif
    gl_FragColor = color;
}
"
);

const BORDER_FRAG: &str = r"
precision highp float;
#if defined(DEBUG_FLAGS)
uniform float tint;
#endif
uniform float alpha;
uniform vec2 size;
varying vec2 v_coords;

uniform vec4 color;
// The inner corner radius; the outer one is radius + border.
uniform float radius;
uniform float border;

float rounded_box(vec2 p, vec2 half_size, float r) {
    r = min(r, min(half_size.x, half_size.y));
    vec2 q = abs(p) - half_size + vec2(r);
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

void main() {
    vec2 p = v_coords * size - size * 0.5;
    float outer = rounded_box(p, size * 0.5, radius + border);
    float inner = rounded_box(p, size * 0.5 - vec2(border), radius);
    float a = clamp(0.5 - outer, 0.0, 1.0) * clamp(0.5 + inner, 0.0, 1.0);
    vec4 c = color * a * alpha;
#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        c = vec4(0.0, 0.2, 0.0, 0.2) + c * 0.8;
#endif
    gl_FragColor = c;
}
";

const SHADOW_FRAG: &str = r"
precision highp float;
#if defined(DEBUG_FLAGS)
uniform float tint;
#endif
uniform float alpha;
uniform vec2 size;
varying vec2 v_coords;

uniform vec4 color;
// The shadow's box within the area: x, y, width, height.
uniform vec4 shape;
uniform float radius;
uniform float softness;

float rounded_box(vec2 p, vec2 half_size, float r) {
    r = min(r, min(half_size.x, half_size.y));
    vec2 q = abs(p) - half_size + vec2(r);
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

void main() {
    vec2 p = v_coords * size - (shape.xy + shape.zw * 0.5);
    float d = rounded_box(p, shape.zw * 0.5, radius);
    // Fades from full at the box's edge to nothing `softness` further out.
    float a = 1.0 - smoothstep(-0.5 * softness, softness, d);
    vec4 c = color * a * alpha;
#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        c = vec4(0.0, 0.2, 0.0, 0.2) + c * 0.8;
#endif
    gl_FragColor = c;
}
";

/// A pixel shader element (border, shadow) that draws on any
/// [`MeowRenderer`].
#[derive(Debug, Clone)]
pub struct ShaderElement(pub PixelShaderElement);

impl Element for ShaderElement {
    fn id(&self) -> &Id {
        self.0.id()
    }
    fn current_commit(&self) -> CommitCounter {
        self.0.current_commit()
    }
    fn src(&self) -> Rectangle<f64, Buffer> {
        self.0.src()
    }
    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.0.geometry(scale)
    }
    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        self.0.opaque_regions(scale)
    }
    fn alpha(&self) -> f32 {
        self.0.alpha()
    }
    fn kind(&self) -> Kind {
        self.0.kind()
    }
}

impl<R: MeowRenderer> RenderElement<R> for ShaderElement {
    fn draw(
        &self,
        frame: &mut <R as RendererSuper>::Frame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), <R as RendererSuper>::Error> {
        RenderElement::<GlesRenderer>::draw(
            &self.0,
            R::gles_frame(frame),
            src,
            dst,
            damage,
            opaque_regions,
        )
        .map_err(R::gles_error)
    }

    fn underlying_storage(&self, _renderer: &mut R) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

/// A window surface clipped to its window's rounded frame.
pub struct RoundedSurface<R: Renderer> {
    inner: WaylandSurfaceRenderElement<R>,
    program: GlesTexProgram,
    /// The surface's and the frame's rectangles when created (before any
    /// rescaling), output-local physical pixels.
    surface: Rectangle<i32, Physical>,
    frame: Rectangle<i32, Physical>,
    radius: f32,
    /// Set while the frame changes under an unchanged surface (resizing):
    /// the damage tracker can't see that, so the element is new each frame.
    id: Option<Id>,
    /// Drawn stretched by this much from this point (output-local
    /// physical), as a shrinking window that is already at its new size.
    stretch: Option<(Point<i32, Physical>, Scale<f64>)>,
    /// Drawn at another size than its own (opening, the overview).
    zoomed: bool,
}

impl<R: Renderer + ImportAll> RoundedSurface<R> {
    /// `frame`: the rectangle to clip to, output-local; `radius` in
    /// physical pixels. `changing`: the frame changes while the surface
    /// stays the same (resizing).
    pub fn new(
        inner: WaylandSurfaceRenderElement<R>,
        program: GlesTexProgram,
        frame: Rectangle<i32, Physical>,
        radius: f32,
        scale: Scale<f64>,
        changing: bool,
    ) -> Self {
        let surface = inner.geometry(scale);
        Self {
            inner,
            program,
            surface,
            frame,
            radius,
            id: changing.then(Id::new),
            stretch: None,
            zoomed: false,
        }
    }

    /// Call when this is drawn zoomed. Its edges then fall between pixels
    /// and blend with what's behind, so no part of it counts as opaque.
    pub fn zoomed(mut self) -> Self {
        self.zoomed = true;
        self
    }

    /// Draws the surface stretched by `by` away from `origin`
    /// (output-local physical). Only while the frame changes: the element
    /// must be new each frame.
    pub fn stretched(mut self, origin: Point<i32, Physical>, by: Scale<f64>) -> Self {
        self.id.get_or_insert_with(Id::new);
        self.stretch = Some((origin, by));
        self.surface = self.stretch_rect(self.surface);
        self
    }

    fn stretch_rect(&self, r: Rectangle<i32, Physical>) -> Rectangle<i32, Physical> {
        let Some((o, by)) = self.stretch else {
            return r;
        };
        let x = |v: i32| (f64::from(o.x) + f64::from(v - o.x) * by.x).round() as i32;
        let y = |v: i32| (f64::from(o.y) + f64::from(v - o.y) * by.y).round() as i32;
        let (x0, y0) = (x(r.loc.x), y(r.loc.y));
        let (x1, y1) = (x(r.loc.x + r.size.w), y(r.loc.y + r.size.h));
        Rectangle::new((x0, y0).into(), (x1 - x0, y1 - y0).into())
    }
}

impl<R: Renderer + ImportAll> Element for RoundedSurface<R> {
    fn id(&self) -> &Id {
        self.id.as_ref().unwrap_or_else(|| self.inner.id())
    }
    fn current_commit(&self) -> CommitCounter {
        self.inner.current_commit()
    }
    fn location(&self, scale: Scale<f64>) -> Point<i32, Physical> {
        self.geometry(scale).loc
    }
    fn src(&self) -> Rectangle<f64, Buffer> {
        self.inner.src()
    }
    fn transform(&self) -> Transform {
        self.inner.transform()
    }
    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.stretch_rect(self.inner.geometry(scale))
    }
    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        if self.stretch.is_some() {
            let size = self.geometry(scale).size;
            return DamageSet::from_slice(&[Rectangle::from_size(size)]);
        }
        self.inner.damage_since(scale, commit)
    }
    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        if self.zoomed || self.stretch.is_some() {
            return OpaqueRegions::default();
        }
        // Without these, everything behind the window (wallpaper, shadow,
        // border, blur) is drawn in full under it on every frame.
        let frame = Rectangle::new(self.frame.loc - self.surface.loc, self.frame.size);
        opaque_in_frame(self.inner.opaque_regions(scale), frame, self.radius)
            .into_iter()
            .collect()
    }
    fn alpha(&self) -> f32 {
        self.inner.alpha()
    }
    fn kind(&self) -> Kind {
        self.inner.kind()
    }
}

impl<R> RenderElement<R> for RoundedSurface<R>
where
    R: MeowRenderer,
    R::TextureId: Texture + 'static,
{
    fn draw(
        &self,
        frame: &mut <R as RendererSuper>::Frame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), <R as RendererSuper>::Error> {
        let WaylandSurfaceTexture::Texture(texture) = self.inner.texture() else {
            return self.inner.draw(frame, src, dst, damage, opaque_regions);
        };
        if self.inner.transform() != Transform::Normal {
            // Rotated buffers: their texture coordinates don't run along
            // the frame. Rare enough to just leave square.
            return self.inner.draw(frame, src, dst, damage, opaque_regions);
        }
        let uniforms = rounded_uniforms(
            texture.size(),
            src,
            self.surface,
            self.frame,
            self.radius,
            0.0,
        );
        R::gles_frame(frame).override_default_tex_program(self.program.clone(), uniforms);
        let result = self.inner.draw(frame, src, dst, damage, opaque_regions);
        R::gles_frame(frame).clear_tex_program_override();
        result
    }

    fn underlying_storage(&self, _renderer: &mut R) -> Option<UnderlyingStorage<'_>> {
        // Shown straight on a plane it would lose its corners.
        None
    }
}

/// The parts of `opaque` that stay opaque once clipped to `frame` with
/// rounded corners: what's inside it, except a square at each corner, where
/// what's behind shows through.
fn opaque_in_frame(
    opaque: impl IntoIterator<Item = Rectangle<i32, Physical>>,
    frame: Rectangle<i32, Physical>,
    radius: f32,
) -> Vec<Rectangle<i32, Physical>> {
    let inside = opaque.into_iter().filter_map(|r| r.intersection(frame));
    let r = radius.ceil() as i32;
    if r <= 0 {
        return inside.collect();
    }
    let (left, top) = (frame.loc.x, frame.loc.y);
    let (right, bottom) = (left + frame.size.w - r, top + frame.size.h - r);
    let corners = [(left, top), (right, top), (left, bottom), (right, bottom)]
        .map(|loc| Rectangle::new(loc.into(), (r, r).into()));
    Rectangle::subtract_rects_many(inside, corners)
}

/// The rounded program's uniforms for drawing `src` of a `tex`-sized
/// texture over `surface`, clipped to `frame` (physical pixels).
fn rounded_uniforms(
    tex: Size<i32, Buffer>,
    src: Rectangle<f64, Buffer>,
    surface: Rectangle<i32, Physical>,
    frame: Rectangle<i32, Physical>,
    radius: f32,
    cover: f32,
) -> Vec<Uniform<'static>> {
    // Texture coordinates → pixels in the frame. A texture coordinate v
    // is (src.loc + t · src.size) / tex_size for t across the surface,
    // and t across the surface is surface.loc + t · surface.size.
    let (s, e, f) = (src, surface, frame);
    let ax = f64::from(tex.w) * f64::from(e.size.w) / s.size.w.max(1e-6);
    let ay = f64::from(tex.h) * f64::from(e.size.h) / s.size.h.max(1e-6);
    let bx = f64::from(e.loc.x - f.loc.x) - s.loc.x * f64::from(e.size.w) / s.size.w.max(1e-6);
    let by = f64::from(e.loc.y - f.loc.y) - s.loc.y * f64::from(e.size.h) / s.size.h.max(1e-6);
    vec![
        Uniform::new("geo_map", [ax as f32, ay as f32, bx as f32, by as f32]),
        Uniform::new("geo_size", [f.size.w as f32, f.size.h as f32]),
        Uniform::new("radius", radius),
        Uniform::new("cover", cover),
    ]
}

/// The blurred wallpaper behind a window or layer surface, cut to its
/// rounded shape.
pub struct BlurElement<R: Renderer> {
    inner: MemoryRenderBufferRenderElement<R>,
    program: GlesTexProgram,
    /// The backdrop's size in pixels.
    tex: Size<i32, Buffer>,
    frame: Rectangle<i32, Physical>,
    radius: f32,
    /// How opaque what is drawn over it is, at the edges; see the shader.
    cover: f32,
    /// The window's own: elements from one buffer would share its id.
    id: Id,
}

impl<R: Renderer> BlurElement<R> {
    /// `area`: what to cover, output-local physical pixels. `backdrop`
    /// covers the whole `output_size` (physical). `cover`: how opaque the
    /// surface's own background is (0 when unknown), so its rounded edge
    /// shows no more wallpaper than its inside.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        renderer: &mut R,
        backdrop: &crate::wallpaper::Backdrop,
        output_size: Size<i32, Physical>,
        area: Rectangle<i32, Physical>,
        scale: Scale<f64>,
        program: GlesTexProgram,
        radius: f32,
        cover: f32,
        alpha: f32,
        id: Id,
    ) -> Option<Self>
    where
        R: ImportMem,
        R::TextureId: Send + Clone + 'static,
    {
        let fx = f64::from(backdrop.size.w) / f64::from(output_size.w.max(1));
        let fy = f64::from(backdrop.size.h) / f64::from(output_size.h.max(1));
        // Inside the backdrop, or its edge would be sampled smeared.
        let src = Rectangle::<f64, Logical>::new(
            (f64::from(area.loc.x) * fx, f64::from(area.loc.y) * fy).into(),
            (f64::from(area.size.w) * fx, f64::from(area.size.h) * fy).into(),
        );
        let size = area.size.to_f64().to_logical(scale).to_i32_round();
        let inner = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            area.loc.to_f64(),
            &backdrop.buffer,
            Some(alpha),
            Some(src),
            Some(size),
            Kind::Unspecified,
        )
        .ok()?;
        Some(Self {
            inner,
            program,
            tex: backdrop.size,
            frame: area,
            radius,
            cover,
            id,
        })
    }
}

impl<R: Renderer> Element for BlurElement<R> {
    fn id(&self) -> &Id {
        &self.id
    }
    fn current_commit(&self) -> CommitCounter {
        self.inner.current_commit()
    }
    fn location(&self, scale: Scale<f64>) -> Point<i32, Physical> {
        self.inner.location(scale)
    }
    fn src(&self) -> Rectangle<f64, Buffer> {
        self.inner.src()
    }
    fn transform(&self) -> Transform {
        self.inner.transform()
    }
    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.inner.geometry(scale)
    }
    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        self.inner.damage_since(scale, commit)
    }
    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::default()
    }
    fn alpha(&self) -> f32 {
        self.inner.alpha()
    }
    fn kind(&self) -> Kind {
        self.inner.kind()
    }
}

impl<R> RenderElement<R> for BlurElement<R>
where
    R: MeowRenderer,
    R::TextureId: Texture + 'static,
{
    fn draw(
        &self,
        frame: &mut <R as RendererSuper>::Frame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), <R as RendererSuper>::Error> {
        // In the element's own (unscaled) space, like the frame: a zoom
        // around it scales both alike.
        let uniforms = rounded_uniforms(
            self.tex,
            src,
            self.frame,
            self.frame,
            self.radius,
            self.cover,
        );
        R::gles_frame(frame).override_default_tex_program(self.program.clone(), uniforms);
        let result = self.inner.draw(frame, src, dst, damage, opaque_regions);
        R::gles_frame(frame).clear_tex_program_override();
        result
    }

    fn underlying_storage(&self, _renderer: &mut R) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

/// The persistent border and shadow elements of one window, so the damage
/// tracker sees the same ids frame after frame.
#[derive(Default)]
pub struct DecorationCache {
    border: Option<(BorderKey, PixelShaderElement)>,
    shadow: Option<(ShadowKey, PixelShaderElement)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct BorderKey {
    area: Rectangle<i32, Logical>,
    color: [f32; 4],
    radius: f32,
    border: f32,
    alpha: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ShadowKey {
    area: Rectangle<i32, Logical>,
    color: [f32; 4],
    shape: [f32; 4],
    radius: f32,
    softness: f32,
    alpha: f32,
}

impl DecorationCache {
    /// A rounded border ring filling `area` (output-local, logical).
    pub fn border(
        &mut self,
        shaders: &Shaders,
        area: Rectangle<i32, Logical>,
        color: [f32; 4],
        radius: f32,
        border: f32,
        alpha: f32,
    ) -> ShaderElement {
        let key = BorderKey {
            area,
            color,
            radius,
            border,
            alpha,
        };
        let uniforms = || {
            vec![
                Uniform::new("color", color),
                Uniform::new("radius", radius),
                Uniform::new("border", border),
            ]
        };
        match &mut self.border {
            Some((k, elem)) if *k == key => ShaderElement(elem.clone()),
            Some((k, elem)) if k.alpha == alpha => {
                elem.resize(area, None);
                if (k.color, k.radius, k.border) != (color, radius, border) {
                    elem.update_uniforms(uniforms());
                }
                *k = key;
                ShaderElement(elem.clone())
            }
            slot => {
                let elem = PixelShaderElement::new(
                    shaders.border.clone(),
                    area,
                    None,
                    alpha,
                    uniforms(),
                    Kind::Unspecified,
                );
                *slot = Some((key, elem.clone()));
                ShaderElement(elem)
            }
        }
    }

    /// A shadow filling `area`, darkest inside `shape` (x, y, w, h within
    /// the area).
    #[allow(clippy::too_many_arguments)]
    pub fn shadow(
        &mut self,
        shaders: &Shaders,
        area: Rectangle<i32, Logical>,
        shape: [f32; 4],
        color: [f32; 4],
        radius: f32,
        softness: f32,
        alpha: f32,
    ) -> ShaderElement {
        let key = ShadowKey {
            area,
            color,
            shape,
            radius,
            softness,
            alpha,
        };
        let uniforms = || {
            vec![
                Uniform::new("color", color),
                Uniform::new("shape", shape),
                Uniform::new("radius", radius),
                Uniform::new("softness", softness),
            ]
        };
        match &mut self.shadow {
            Some((k, elem)) if *k == key => ShaderElement(elem.clone()),
            Some((k, elem)) if k.alpha == alpha => {
                elem.resize(area, None);
                if (k.color, k.shape, k.radius, k.softness) != (color, shape, radius, softness) {
                    elem.update_uniforms(uniforms());
                }
                *k = key;
                ShaderElement(elem.clone())
            }
            slot => {
                let elem = PixelShaderElement::new(
                    shaders.shadow.clone(),
                    area,
                    None,
                    alpha,
                    uniforms(),
                    Kind::Unspecified,
                );
                *slot = Some((key, elem.clone()));
                ShaderElement(elem)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Rect = Rectangle<i32, Physical>;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    /// How many of `rects` cover the pixel at `x`, `y`.
    fn covering(rects: &[Rect], x: i32, y: i32) -> usize {
        rects
            .iter()
            .filter(|r| r.overlaps(rect(x, y, 1, 1)))
            .count()
    }

    /// How much of the pixel at `x`, `y` the shader shows, as ROUNDED_FRAG
    /// computes it.
    fn shown(frame: Rect, radius: f32, x: i32, y: i32) -> f32 {
        let half = (frame.size.w as f32 / 2.0, frame.size.h as f32 / 2.0);
        let r = radius.min(half.0.min(half.1));
        let q = |p: i32, loc: i32, half: f32| ((p - loc) as f32 + 0.5 - half).abs() - half + r;
        let (qx, qy) = (q(x, frame.loc.x, half.0), q(y, frame.loc.y, half.1));
        let d = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r;
        (0.5 - d).clamp(0.0, 1.0)
    }

    #[test]
    fn only_the_corners_of_an_opaque_window_show_what_is_behind() {
        // A window whose surface is bigger than its frame (its own shadow
        // around it), at a few radii, whole and fractional.
        let surface = rect(0, 0, 60, 50);
        for frame in [surface, rect(5, 3, 40, 30)] {
            for radius in [0.0, 1.0, 8.0, 10.0, 12.5] {
                let opaque = opaque_in_frame([surface], frame, radius);
                let mut clear = 0;
                for y in -2..52 {
                    for x in -2..62 {
                        let n = covering(&opaque, x, y);
                        assert!(n <= 1, "{x},{y} is covered {n} times");
                        if n == 1 {
                            assert_eq!(shown(frame, radius, x, y), 1.0, "{x},{y} r {radius}");
                        } else if frame.overlaps(rect(x, y, 1, 1)) {
                            clear += 1;
                        }
                    }
                }
                let r = radius.ceil() as i32;
                assert_eq!(clear, 4 * r * r, "radius {radius}");
            }
        }
    }

    #[test]
    fn what_a_window_leaves_translucent_stays_translucent() {
        let frame = rect(0, 0, 100, 80);
        assert!(opaque_in_frame([], frame, 8.0).is_empty());
        // Only the bottom half is opaque: its corners go, the top half was
        // never part of it.
        let opaque = opaque_in_frame([rect(0, 40, 100, 40)], frame, 8.0);
        assert_eq!(covering(&opaque, 50, 39), 0);
        assert_eq!(covering(&opaque, 0, 40), 1);
        assert_eq!(covering(&opaque, 0, 79), 0);
        assert_eq!(covering(&opaque, 50, 79), 1);
    }

    #[test]
    fn corners_bigger_than_the_window_leave_nothing_opaque() {
        let frame = rect(0, 0, 10, 10);
        assert!(opaque_in_frame([frame], frame, 20.0).is_empty());
    }
}
