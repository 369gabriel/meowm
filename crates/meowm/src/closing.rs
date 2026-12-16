//! Windows fading out after they close. The client's buffers go away with
//! the window, so just before that a picture of it (border included) is
//! drawn into memory; that picture then shrinks and fades where the window
//! was.

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            ExportMem, Offscreen,
            element::{
                Id, Kind,
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                solid::SolidColorRenderElement,
                surface::WaylandSurfaceRenderElement,
                utils::RescaleRenderElement,
            },
            gles::GlesTexture,
            utils::CommitCounter,
        },
    },
    desktop::Window,
    render_elements,
    utils::{Logical, Physical, Point, Rectangle, Scale, Size, Transform},
};
use tracing::debug;

use crate::{
    anim::{Anim, lerp},
    render::{MeowElement, window_surface_elements},
    shaders::{DecorationCache, MeowRenderer, RoundedSurface, ShaderElement, shaders},
    state::{Meow, State},
};

/// Size of a closed window at the end of its animation, relative to its
/// size before.
const CLOSE_SCALE: f64 = 0.8;

pub struct Closing {
    monitor: String,
    /// Where it was, border included, global.
    rect: Rectangle<f64, Logical>,
    picture: MemoryRenderBuffer,
    anim: Anim,
}

render_elements! {
    SnapshotElement<R> where R: MeowRenderer;
    Surface = WaylandSurfaceRenderElement<R>,
    Solid = SolidColorRenderElement,
    Rounded = RoundedSurface<R>,
    Shader = ShaderElement,
}

/// Draws `window` with a border of `border` logical pixels in `color`
/// into memory. `size`: the whole thing, border included. `radius`: the
/// window's corner radius, logical.
pub fn draw_picture<R>(
    renderer: &mut R,
    window: &Window,
    size: Size<i32, Logical>,
    border: i32,
    color: [f32; 4],
    radius: f32,
    scale: f64,
) -> Result<crate::screenshot::Image, String>
where
    R: MeowRenderer + Offscreen<GlesTexture> + ExportMem,
    R::TextureId: Clone + Send + 'static,
{
    let px: Size<i32, Physical> = size.to_physical_precise_round(scale);
    if px.w <= 0 || px.h <= 0 {
        return Err("empty window".into());
    }
    let s = Scale::from(scale);
    let loc = (Point::<i32, Logical>::from((border, border)) - window.geometry().loc)
        .to_physical_precise_round(scale);
    let shaders = if radius > 0.0 {
        shaders(renderer.gles())
    } else {
        None
    };
    // The window without its popups (they close with it, no need to show
    // them going).
    let (_, main) = window_surface_elements(renderer, window, loc, s, 1.0);
    let mut elements: Vec<SnapshotElement<R>> = match &shaders {
        Some(shaders) => {
            let inner = Rectangle::<i32, Logical>::new(
                (border, border).into(),
                (size.w - 2 * border, size.h - 2 * border).into(),
            )
            .to_physical_precise_round(scale);
            main.into_iter()
                .map(|e| {
                    SnapshotElement::Rounded(RoundedSurface::new(
                        e,
                        shaders.rounded.clone(),
                        inner,
                        radius * scale as f32,
                        s,
                        false,
                    ))
                })
                .collect()
        }
        None => main.into_iter().map(SnapshotElement::Surface).collect(),
    };
    if let Some(shaders) = &shaders
        && border > 0
    {
        elements.push(SnapshotElement::Shader(DecorationCache::default().border(
            shaders,
            Rectangle::from_size(size),
            color,
            radius,
            border as f32,
            1.0,
        )));
    } else if border > 0 {
        let (w, h, b) = (size.w, size.h, border);
        for (x, y, sw, sh) in [
            (0, 0, w, b),
            (0, h - b, w, b),
            (0, b, b, h - 2 * b),
            (w - b, b, b, h - 2 * b),
        ] {
            let rect = Rectangle::<i32, Logical>::new((x, y).into(), (sw, sh).into())
                .to_physical_precise_round(scale);
            elements.push(SnapshotElement::Solid(SolidColorRenderElement::new(
                Id::new(),
                rect,
                CommitCounter::default(),
                color,
                Kind::Unspecified,
            )));
        }
    }
    // Topmost first, like everything else: the border sits around, not
    // over, the window, so the order only matters for popups.
    elements.reverse();

    let pixels = crate::screenshot::render_to_memory(renderer, px, scale, &elements, [0.0; 4])?;
    Ok(crate::screenshot::Image { pixels, size: px })
}

impl State {
    /// Call just before `window` goes away: it fades out where it was.
    pub fn start_close_animation(&mut self, window: &Window) {
        let meow = &self.meow;
        let cfg = &meow.config.animations;
        if !cfg.enable || !cfg.window_close.enable || !meow.layout.is_visible(window) {
            return;
        }
        let (Some(tile), Some(mon)) = (meow.layout.tile(window), meow.layout.monitor_of(window))
        else {
            return;
        };
        let Some(output) = meow.output_by_name(&mon.name).cloned() else {
            return;
        };
        let now = meow.now();
        let geo = meow.animated_geometry(tile, now);
        let rect = Rectangle::new(
            Point::from((geo.loc.x.round(), geo.loc.y.round())),
            Size::from((geo.size.w.round(), geo.size.h.round())),
        );
        let border = meow.border_width(tile);
        let focus = meow.focus_amount(window, now);
        let b = &meow.config.decoration.border;
        let (on, off) = (b.active.premultiplied(), b.inactive.premultiplied());
        let color: [f32; 4] = std::array::from_fn(|i| off[i] + (on[i] - off[i]) * focus);
        let scale = output.current_scale().fractional_scale();
        let monitor = mon.name.clone();
        let anim = Anim::new(0.0, 1.0, 0.0, now, &cfg.window_close, meow.timing(), 0.001);

        let size = rect.size.to_i32_round();
        let radius = meow.corner_radius(tile);
        let picture =
            match crate::backend::draw_picture(self, window, size, border, color, radius, scale) {
                Ok(p) => MemoryRenderBuffer::from_slice(
                    &p.pixels,
                    Fourcc::Abgr8888,
                    (p.size.w, p.size.h),
                    1,
                    Transform::Normal,
                    None,
                ),
                Err(err) => {
                    debug!("no close animation: {err}");
                    return;
                }
            };
        self.meow.closing.borrow_mut().push(Closing {
            monitor,
            rect,
            picture,
            anim,
        });
        self.backend.queue_redraw(&output);
    }
}

impl Meow {
    /// The closing windows on `monitor`, topmost first. Finished ones are
    /// dropped.
    pub fn closing_elements<R>(
        &self,
        renderer: &mut R,
        monitor: &str,
        origin: Point<i32, Logical>,
        scale: Scale<f64>,
        out: &mut Vec<MeowElement<R>>,
    ) where
        R: MeowRenderer,
        R::TextureId: Clone + Send + 'static,
    {
        let now = self.now();
        let mut closing = self.closing.borrow_mut();
        closing.retain(|c| !c.anim.is_done(now));
        for c in closing.iter().rev().filter(|c| c.monitor == monitor) {
            let p = c.anim.value(now);
            let local = c.rect.loc - origin.to_f64();
            let center = (local + Point::from((c.rect.size.w / 2.0, c.rect.size.h / 2.0)))
                .to_physical(scale)
                .to_i32_round();
            let Ok(elem) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                local.to_physical(scale),
                &c.picture,
                Some((1.0 - p) as f32),
                None,
                Some(c.rect.size.to_i32_round()),
                Kind::Unspecified,
            ) else {
                continue;
            };
            out.push(MeowElement::ScaledMemory(
                RescaleRenderElement::from_element(elem, center, lerp(1.0, CLOSE_SCALE, p)),
            ));
        }
    }

    pub fn is_closing_on(&self, monitor: &str, now: std::time::Duration) -> bool {
        self.closing
            .borrow()
            .iter()
            .any(|c| c.monitor == monitor && !c.anim.is_done(now))
    }
}
