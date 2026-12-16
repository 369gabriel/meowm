//! Builds the list of things to draw on an output.
//!
//! Elements are listed top to bottom, as Smithay's damage tracker expects.
//! Element ids stay stable across frames (window surfaces, cached cursor
//! buffers, one persistent buffer per border side) so the damage tracker
//! only redraws what actually changed.

use std::cell::RefCell;

use smithay::{
    backend::renderer::{
        ImportAll, Renderer,
        element::{
            AsRenderElements, Kind,
            memory::MemoryRenderBufferRenderElement,
            solid::{SolidColorBuffer, SolidColorRenderElement},
            surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
            utils::{CropRenderElement, RescaleRenderElement},
        },
    },
    desktop::{LayerMap, PopupManager, Window, layer_map_for_output},
    input::pointer::{CursorIcon, CursorImageStatus, CursorImageSurfaceData},
    output::Output,
    render_elements,
    utils::{Logical, Physical, Point, Rectangle, Scale, Size},
    wayland::{compositor::with_states, seat::WaylandFocus, shell::wlr_layer::Layer},
};

use crate::{
    anim::lerp,
    layout::{Rect, Tile},
    shaders::{DecorationCache, MeowRenderer, RoundedSurface, ShaderElement, shaders},
    state::Meow,
};

render_elements! {
    pub MeowElement<R> where R: MeowRenderer;
    Surface = WaylandSurfaceRenderElement<R>,
    Solid = SolidColorRenderElement,
    Memory = MemoryRenderBufferRenderElement<R>,
    /// A window cut to its frame while it resizes.
    Cropped = CropRenderElement<WaylandSurfaceRenderElement<R>>,
    /// A window growing as it opens.
    Scaled = RescaleRenderElement<WaylandSurfaceRenderElement<R>>,
    ScaledCropped = RescaleRenderElement<CropRenderElement<WaylandSurfaceRenderElement<R>>>,
    ScaledSolid = RescaleRenderElement<SolidColorRenderElement>,
    /// A closed window's picture, shrinking and fading.
    ScaledMemory = RescaleRenderElement<MemoryRenderBufferRenderElement<R>>,
    /// A window surface with rounded corners.
    Rounded = RoundedSurface<R>,
    ScaledRounded = RescaleRenderElement<RoundedSurface<R>>,
    /// A rounded border or a shadow.
    Shader = ShaderElement,
    ScaledShader = RescaleRenderElement<ShaderElement>,
}

/// A window's surfaces as elements, topmost first: its popups, then the
/// window itself with its subsurfaces. `loc`: where the window's surface
/// origin goes.
pub fn window_surface_elements<R>(
    renderer: &mut R,
    window: &Window,
    loc: Point<i32, Physical>,
    scale: Scale<f64>,
    alpha: f32,
) -> (
    Vec<WaylandSurfaceRenderElement<R>>,
    Vec<WaylandSurfaceRenderElement<R>>,
)
where
    R: Renderer + ImportAll,
    R::TextureId: Clone + 'static,
{
    let Some(surface) = window.wl_surface() else {
        return (Vec::new(), Vec::new());
    };
    let popups = PopupManager::popups_for_surface(&surface)
        .flat_map(|(popup, offset)| {
            let offset = (window.geometry().loc + offset - popup.geometry().loc)
                .to_physical_precise_round(scale);
            render_elements_from_surface_tree(
                renderer,
                popup.wl_surface(),
                loc + offset,
                scale,
                alpha,
                Kind::Unspecified,
            )
        })
        .collect();
    let main =
        render_elements_from_surface_tree(renderer, &surface, loc, scale, alpha, Kind::Unspecified);
    (popups, main)
}

/// Where a window's border and shadow go, and how they look.
struct Frame {
    /// The window itself, border excluded, output-local.
    inner: Rect,
    /// Border width.
    bw: i32,
    /// Corner radius of the window (its border's outer corners are rounder
    /// by `bw`).
    radius: f32,
    alpha: f32,
    zoom: Option<(Point<i32, Physical>, f64)>,
}

/// Size of a window when it starts opening, relative to its full size.
const OPEN_SCALE: f64 = 0.5;

/// The surfaces of one layer on an output, topmost first, with their popups.
fn layer_elements<R>(
    renderer: &mut R,
    map: &LayerMap,
    layer: Layer,
    scale: Scale<f64>,
    out: &mut Vec<MeowElement<R>>,
) where
    R: MeowRenderer,
    R::TextureId: Clone + Send + 'static,
{
    for surface in map.layers_on(layer).rev() {
        let Some(geo) = map.layer_geometry(surface) else {
            continue;
        };
        let loc = geo.loc.to_physical_precise_round(scale);
        out.extend(surface.render_elements::<MeowElement<R>>(renderer, loc, scale, 1.0));
    }
}

/// The four border sides of a window, kept across frames.
#[derive(Default)]
struct BorderBuffers([SolidColorBuffer; 4]);

impl Meow {
    /// Everything on `output`, topmost first. `cursor`: include the pointer
    /// (screenshots may leave it out).
    pub fn render_elements<R>(
        &self,
        renderer: &mut R,
        output: &Output,
        cursor: bool,
    ) -> Vec<MeowElement<R>>
    where
        R: MeowRenderer,
        R::TextureId: Clone + Send + 'static,
    {
        let scale = Scale::from(output.current_scale().fractional_scale());
        let Some(mon) = self.layout.monitor(&output.name()) else {
            return Vec::new();
        };
        let origin = mon.geometry.loc;
        let mut elements = Vec::new();

        if cursor {
            self.cursor_elements(renderer, output, origin, scale, &mut elements);
        }
        self.osd_elements(renderer, output, &mut elements);
        self.dim_elements(output, &mut elements);

        if self.is_locked() {
            // Only the locker; until it has drawn, a blank screen.
            if let Some(lock) = self.lock_surface(output) {
                elements.extend(render_elements_from_surface_tree(
                    renderer,
                    lock.wl_surface(),
                    (0, 0),
                    scale,
                    1.0,
                    Kind::Unspecified,
                ));
            }
            return elements;
        }
        if self.region_picker.is_some() {
            self.region_picker_elements(renderer, output, &mut elements);
            return elements;
        }
        // Above everything but the cursor; what's below stays live.
        self.share_picker_elements(renderer, output, &mut elements);

        let map = layer_map_for_output(output);
        for &layer in self.upper_layers(output) {
            layer_elements(renderer, &map, layer, scale, &mut elements);
        }

        let now = self.now();
        self.closing_elements(renderer, &mon.name, origin, scale, &mut elements);
        let focused = self.layout.focused();
        for (ws, offset) in self.shown_workspaces(&mon.name, now) {
            let mut tiles = mon.workspaces[ws].visible();
            // The focused tile above the other tiles (it is usually the one
            // moving), floating windows still above all of them.
            let floating_from = tiles.iter().position(|t| t.floating).unwrap_or(tiles.len());
            if let Some(i) = tiles[..floating_from]
                .iter()
                .position(|t| Some(&t.window) == focused)
            {
                let t = tiles.remove(i);
                tiles.insert(floating_from - 1, t);
            }
            for tile in tiles.into_iter().rev() {
                self.tile_elements(renderer, tile, origin, offset, scale, now, &mut elements);
            }
        }

        for layer in [Layer::Bottom, Layer::Background] {
            layer_elements(renderer, &map, layer, scale, &mut elements);
        }
        if let Some((buffer, px)) = self.wallpaper(output)
            && let Ok(elem) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                (0.0, 0.0),
                &buffer,
                None,
                // The whole buffer, stretched over the monitor if it was
                // made for another size.
                Some(Rectangle::from_size(
                    (f64::from(px.w), f64::from(px.h)).into(),
                )),
                Some(mon.geometry.size),
                crate::wallpaper::KIND,
            )
        {
            elements.push(MeowElement::Memory(elem));
        }
        elements
    }

    /// A window, its border and its shadow, where its animations put it
    /// now. `offset` shifts it (workspaces sliding).
    #[allow(clippy::too_many_arguments)]
    fn tile_elements<R>(
        &self,
        renderer: &mut R,
        tile: &Tile<Window>,
        origin: Point<i32, Logical>,
        offset: Point<f64, Logical>,
        scale: Scale<f64>,
        now: std::time::Duration,
        out: &mut Vec<MeowElement<R>>,
    ) where
        R: MeowRenderer,
        R::TextureId: Clone + Send + 'static,
    {
        let geo = self.animated_geometry(tile, now);
        let bw = self.border_width(tile);
        let x = (geo.loc.x + offset.x).round() as i32;
        let y = (geo.loc.y + offset.y).round() as i32;
        let w = geo.size.w.round() as i32;
        let h = geo.size.h.round() as i32;
        let frame = Rect::new(
            (x + bw, y + bw).into(),
            ((w - 2 * bw).max(1), (h - 2 * bw).max(1)).into(),
        );
        let target = self.window_rect(tile);
        // While the frame and the window's own size differ, cut the window
        // to the frame instead of letting it spill over its neighbours.
        let resizing = frame.size != target.size;
        // Hug the window's actual size when it is smaller than its frame
        // (terminals round to whole cells).
        let size = tile.window.geometry().size;
        let inner = Rect::new(
            frame.loc - origin,
            if size.w > 0 && size.h > 0 {
                (size.w.min(frame.size.w), size.h.min(frame.size.h)).into()
            } else {
                frame.size
            },
        );
        let radius = self.corner_radius(tile);

        let open = self.open_progress(&tile.window, now);
        let lift = self.drag_lift(&tile.window, now);
        let drag = &self.config.animations.window_drag;
        let alpha = (open.unwrap_or(1.0) * lerp(1.0, drag.opacity, lift)) as f32;
        let zoom = open.map_or(1.0, |p| lerp(OPEN_SCALE, 1.0, p)) * lerp(1.0, drag.scale, lift);
        let zoom = (zoom != 1.0).then_some(zoom);
        let local = |p: Point<i32, Logical>| p - origin;
        let center = local(frame.loc + Point::from((frame.size.w / 2, frame.size.h / 2)))
            .to_physical_precise_round(scale);
        let crop = Rectangle::<i32, Physical>::new(
            local(frame.loc).to_physical_precise_round(scale),
            frame.size.to_physical_precise_round(scale),
        );
        let program = if radius > 0.0 || resizing {
            shaders(renderer.gles()).map(|s| s.rounded.clone())
        } else {
            None
        };

        let loc = local(frame.loc - tile.window.geometry().loc).to_physical_precise_round(scale);
        let (popups, main) = window_surface_elements(renderer, &tile.window, loc, scale, alpha);
        for e in popups {
            out.push(match zoom {
                None => MeowElement::Surface(e),
                Some(z) => MeowElement::Scaled(RescaleRenderElement::from_element(e, center, z)),
            });
        }
        for e in main {
            let e = match (&program, resizing, zoom) {
                (Some(program), _, zoom) => {
                    let clip = Rectangle::<i32, Physical>::new(
                        inner.loc.to_physical_precise_round(scale),
                        inner.size.to_physical_precise_round(scale),
                    );
                    let r = RoundedSurface::new(
                        e,
                        program.clone(),
                        clip,
                        (f64::from(radius) * scale.x) as f32,
                        scale,
                        resizing,
                    );
                    match zoom {
                        None => MeowElement::Rounded(r),
                        Some(z) => MeowElement::ScaledRounded(RescaleRenderElement::from_element(
                            r, center, z,
                        )),
                    }
                }
                (None, false, None) => MeowElement::Surface(e),
                (None, false, Some(z)) => {
                    MeowElement::Scaled(RescaleRenderElement::from_element(e, center, z))
                }
                (None, true, zoom) => {
                    let Some(c) = CropRenderElement::from_element(e, scale, crop) else {
                        continue;
                    };
                    match zoom {
                        None => MeowElement::Cropped(c),
                        Some(z) => MeowElement::ScaledCropped(RescaleRenderElement::from_element(
                            c, center, z,
                        )),
                    }
                }
            };
            out.push(e);
        }

        let focus = self.focus_amount(&tile.window, now);
        let deco = Frame {
            inner,
            bw,
            radius,
            alpha,
            zoom: zoom.map(|z| (center, z)),
        };
        self.border_elements(renderer, tile, &deco, focus, scale, out);
        self.shadow_elements(renderer, tile, &deco, out);
    }

    /// The corner radius of a window, in logical pixels.
    pub fn corner_radius(&self, tile: &Tile<Window>) -> f32 {
        if tile.fullscreen {
            0.0
        } else {
            f32::from(self.config.decoration.corner_radius)
        }
    }

    fn border_elements<R>(
        &self,
        renderer: &mut R,
        tile: &Tile<Window>,
        deco: &Frame,
        focus: f32,
        scale: Scale<f64>,
        out: &mut Vec<MeowElement<R>>,
    ) where
        R: MeowRenderer,
        R::TextureId: Clone + Send + 'static,
    {
        let bw = deco.bw;
        if bw <= 0 {
            return;
        }
        let border = &self.config.decoration.border;
        let (on, off) = (
            border.active.premultiplied(),
            border.inactive.premultiplied(),
        );
        let color: [f32; 4] = std::array::from_fn(|i| off[i] + (on[i] - off[i]) * focus);
        let Rect {
            loc: Point { x, y, .. },
            size: Size { w, h, .. },
        } = deco.inner;

        if deco.radius > 0.0
            && let Some(shaders) = shaders(renderer.gles())
        {
            let area = Rect::new((x - bw, y - bw).into(), (w + 2 * bw, h + 2 * bw).into());
            let cache = tile
                .window
                .user_data()
                .get_or_insert(|| RefCell::new(DecorationCache::default()));
            let elem = cache.borrow_mut().border(
                &shaders,
                area,
                color,
                deco.radius,
                bw as f32,
                deco.alpha,
            );
            out.push(match deco.zoom {
                None => MeowElement::Shader(elem),
                Some((center, z)) => {
                    MeowElement::ScaledShader(RescaleRenderElement::from_element(elem, center, z))
                }
            });
            return;
        }

        let sides: [(i32, i32, i32, i32); 4] = [
            (x - bw, y - bw, w + 2 * bw, bw), // top
            (x - bw, y + h, w + 2 * bw, bw),  // bottom
            (x - bw, y, bw, h),               // left
            (x + w, y, bw, h),                // right
        ];
        let bufs = tile
            .window
            .user_data()
            .get_or_insert(|| RefCell::new(BorderBuffers::default()));
        let mut bufs = bufs.borrow_mut();
        for ((sx, sy, sw, sh), buf) in sides.into_iter().zip(bufs.0.iter_mut()) {
            buf.update(Size::<i32, Logical>::from((sw, sh)), color);
            let loc = Point::<i32, Logical>::from((sx, sy)).to_physical_precise_round(scale);
            let solid = SolidColorRenderElement::from_buffer(
                buf,
                loc,
                scale,
                deco.alpha,
                Kind::Unspecified,
            );
            out.push(match deco.zoom {
                None => MeowElement::Solid(solid),
                Some((center, z)) => {
                    MeowElement::ScaledSolid(RescaleRenderElement::from_element(solid, center, z))
                }
            });
        }
    }

    fn shadow_elements<R>(
        &self,
        renderer: &mut R,
        tile: &Tile<Window>,
        deco: &Frame,
        out: &mut Vec<MeowElement<R>>,
    ) where
        R: MeowRenderer,
        R::TextureId: Clone + Send + 'static,
    {
        let cfg = &self.config.decoration.shadow;
        if !cfg.enable || tile.fullscreen || (cfg.floating_only && !tile.floating) {
            return;
        }
        let Some(shaders) = shaders(renderer.gles()) else {
            return;
        };
        let soft = i32::from(cfg.softness);
        let spread = i32::from(cfg.spread);
        let (bw, inner) = (deco.bw, deco.inner);
        // The window with its border, grown by `spread` and shifted.
        let shape = Rect::new(
            (
                inner.loc.x - bw - spread + i32::from(cfg.offset[0]),
                inner.loc.y - bw - spread + i32::from(cfg.offset[1]),
            )
                .into(),
            (
                (inner.size.w + 2 * (bw + spread)).max(1),
                (inner.size.h + 2 * (bw + spread)).max(1),
            )
                .into(),
        );
        let area = Rect::new(
            shape.loc - Point::from((soft, soft)),
            shape.size + Size::from((2 * soft, 2 * soft)),
        );
        let cache = tile
            .window
            .user_data()
            .get_or_insert(|| RefCell::new(DecorationCache::default()));
        let elem = cache.borrow_mut().shadow(
            &shaders,
            area,
            [
                soft as f32,
                soft as f32,
                shape.size.w as f32,
                shape.size.h as f32,
            ],
            cfg.color.premultiplied(),
            (deco.radius + (bw + spread) as f32).max(0.0),
            f32::from(cfg.softness).max(1.0),
            deco.alpha,
        );
        out.push(match deco.zoom {
            None => MeowElement::Shader(elem),
            Some((center, z)) => {
                MeowElement::ScaledShader(RescaleRenderElement::from_element(elem, center, z))
            }
        });
    }

    fn cursor_elements<R>(
        &self,
        renderer: &mut R,
        output: &Output,
        origin: Point<i32, Logical>,
        scale: Scale<f64>,
        out: &mut Vec<MeowElement<R>>,
    ) where
        R: MeowRenderer,
        R::TextureId: Clone + Send + 'static,
    {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let pos = pointer.current_location();
        if self.layout.monitor_at(pos).map(|m| &m.name) != Some(&output.name()) {
            return;
        }
        let local = pos - origin.to_f64();

        if let Some(icon) = &self.dnd_icon {
            let loc = local.to_physical(scale).to_i32_round();
            out.extend(render_elements_from_surface_tree(
                renderer,
                icon,
                loc,
                scale,
                1.0,
                Kind::Unspecified,
            ));
        }

        match &self.cursor_status {
            CursorImageStatus::Hidden => {}
            CursorImageStatus::Surface(surface) => {
                let hotspot = with_states(surface, |states| {
                    states
                        .data_map
                        .get::<CursorImageSurfaceData>()
                        .map(|d| d.lock().unwrap().hotspot)
                        .unwrap_or_default()
                });
                let loc = (local - hotspot.to_f64()).to_physical(scale).to_i32_round();
                out.extend(render_elements_from_surface_tree(
                    renderer,
                    surface,
                    loc,
                    scale,
                    1.0,
                    Kind::Cursor,
                ));
            }
            CursorImageStatus::Named(icon) => {
                self.named_cursor_element(renderer, *icon, local, scale, out);
            }
        }
    }

    fn named_cursor_element<R>(
        &self,
        renderer: &mut R,
        icon: CursorIcon,
        local: Point<f64, Logical>,
        scale: Scale<f64>,
        out: &mut Vec<MeowElement<R>>,
    ) where
        R: MeowRenderer,
        R::TextureId: Clone + Send + 'static,
    {
        let cursor = self.cursor.get(icon, scale.x);
        let millis = self.start_time.elapsed().as_millis() as u32;
        let (buffer, hotspot, img) = cursor.frame(millis);
        // The image is already rasterized for this scale: show it 1:1.
        let logical = Size::<f64, Logical>::from((
            f64::from(img.width) / scale.x,
            f64::from(img.height) / scale.y,
        ));
        let pos: Point<f64, Physical> = local.to_physical(scale) - hotspot.to_f64();
        if let Ok(elem) = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            pos,
            buffer,
            None,
            None,
            Some(logical.to_i32_round()),
            Kind::Cursor,
        ) {
            out.push(MeowElement::Memory(elem));
        }
    }

    /// Whether the cursor needs redrawing on every frame (animated themes).
    pub fn cursor_is_animated(&self, scale: f64) -> bool {
        match &self.cursor_status {
            CursorImageStatus::Named(icon) => self.cursor.get(*icon, scale).is_animated(),
            _ => false,
        }
    }
}
