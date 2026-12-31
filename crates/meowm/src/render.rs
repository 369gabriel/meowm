//! Builds the list of things to draw on an output.
//!
//! Elements are listed top to bottom, as Smithay's damage tracker expects.
//! Element ids stay stable across frames (window surfaces, cached cursor
//! buffers, one persistent buffer per border side) so the damage tracker
//! only redraws what actually changed.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
};

use smithay::{
    backend::renderer::{
        ImportAll, Renderer,
        element::{
            Id, Kind,
            memory::MemoryRenderBufferRenderElement,
            solid::{SolidColorBuffer, SolidColorRenderElement},
            surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
            utils::{CropRenderElement, RescaleRenderElement},
        },
        gles::GlesTexProgram,
    },
    desktop::{LayerMap, LayerSurface, PopupManager, Window, layer_map_for_output},
    input::pointer::{CursorIcon, CursorImageStatus, CursorImageSurfaceData},
    output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    render_elements,
    utils::{Logical, Physical, Point, Rectangle, Scale, Size},
    wayland::{compositor::with_states, seat::WaylandFocus, shell::wlr_layer::Layer},
};

use crate::{
    anim::lerp,
    layout::{Rect, Tile},
    shaders::{BlurElement, DecorationCache, MeowRenderer, RoundedSurface, ShaderElement, shaders},
    state::Meow,
    wallpaper::Backdrop,
};

/// What blurring needs on one output, looked up once per frame.
pub struct BlurCtx {
    backdrop: Backdrop,
    /// The output's size in pixels, which the backdrop covers.
    size: Size<i32, Physical>,
    program: GlesTexProgram,
    /// Strength-independent; for rules.
    generation: u64,
}

/// A window's or layer surface's blur element id and whether its rules
/// blur it (as of a config generation), kept in its user data.
#[derive(Default)]
struct BlurState {
    /// One per blurred rectangle (a surface's blur region may have several).
    ids: RefCell<Vec<Id>>,
    rule: Cell<Option<(u64, bool, BlurLook)>>,
}

/// How a layer surface's blur looks: its corner radius (logical) and how
/// opaque the surface's own background is (0-1, 0 when unknown).
#[derive(Debug, Clone, Copy, Default)]
struct BlurLook {
    radius: f32,
    cover: f32,
}

impl BlurLook {
    fn of(rules: meowm_config::ResolvedLayerRules) -> Self {
        Self {
            radius: f32::from(rules.corner_radius),
            cover: f32::from(rules.background_alpha) / 255.0,
        }
    }
}

impl BlurState {
    fn id(&self) -> Id {
        self.id_at(0)
    }

    fn id_at(&self, i: usize) -> Id {
        let mut ids = self.ids.borrow_mut();
        while ids.len() <= i {
            ids.push(Id::new());
        }
        ids[i].clone()
    }
}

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
    /// The blurred wallpaper behind a window or layer surface.
    Blur = BlurElement<R>,
    ScaledBlur = RescaleRenderElement<BlurElement<R>>,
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
/// Where a workspace is drawn: a point `x` of it (global) shows at
/// `monitor origin + offset + (x - monitor origin) * zoom`. Workspaces
/// sliding move by `offset`; the overview also shrinks them.
#[derive(Debug, Clone, Copy)]
struct View {
    offset: Point<f64, Logical>,
    zoom: f64,
}

/// The overview's backgrounds on one monitor (kept so their ids last).
#[derive(Default)]
pub struct OverviewDeco {
    backdrop: DecorationCache,
    ring: DecorationCache,
    cards: HashMap<usize, DecorationCache>,
}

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
    blur: Option<(&BlurCtx, &meowm_config::Config)>,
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
        let wl = surface.wl_surface();
        // Each popup with the blur behind it, above the surface (as
        // Smithay's LayerSurface::render_elements draws them).
        let popup_blur = blur.and_then(|(ctx, config)| {
            config
                .layer_popup_blur(surface.namespace())
                .map(|r| (ctx, BlurLook::of(r)))
        });
        for (popup, offset) in PopupManager::popups_for_surface(wl) {
            let popup_geo = popup.geometry();
            let origin = loc
                + (offset - popup_geo.loc)
                    .to_f64()
                    .to_physical(scale)
                    .to_i32_round();
            out.extend(render_elements_from_surface_tree(
                renderer,
                popup.wl_surface(),
                origin,
                scale,
                1.0,
                Kind::Unspecified,
            ));
            if let Some((ctx, look)) = popup_blur {
                let ids = |i| {
                    with_states(popup.wl_surface(), |s| {
                        s.data_map.insert_if_missing(BlurState::default);
                        s.data_map.get::<BlurState>().map(|b| b.id_at(i))
                    })
                    .unwrap_or_else(Id::new)
                };
                push_blur(
                    renderer,
                    ctx,
                    popup.wl_surface(),
                    origin,
                    popup_geo,
                    scale,
                    look,
                    ids,
                    out,
                );
            }
        }
        out.extend(render_elements_from_surface_tree(
            renderer,
            wl,
            loc,
            scale,
            1.0,
            Kind::Unspecified,
        ));
        if let Some((ctx, config)) = blur
            && let Some(look) = layer_blur(surface, ctx.generation, config)
        {
            let state = surface.user_data().get_or_insert(BlurState::default);
            push_blur(
                renderer,
                ctx,
                wl,
                loc,
                Rectangle::from_size(geo.size),
                scale,
                look,
                |i| state.id_at(i),
                out,
            );
        }
    }
}

/// The blurred wallpaper behind `surface` (whose origin is at `origin`,
/// output-local): behind the blur region it gives, else behind `bounds`
/// (in its own coordinates), with corners rounded by `radius` (logical).
/// `id(i)`: a lasting id for the i-th rectangle.
#[allow(clippy::too_many_arguments)]
fn push_blur<R>(
    renderer: &mut R,
    ctx: &BlurCtx,
    surface: &WlSurface,
    origin: Point<i32, Physical>,
    bounds: Rectangle<i32, Logical>,
    scale: Scale<f64>,
    look: BlurLook,
    id: impl Fn(usize) -> Id,
    out: &mut Vec<MeowElement<R>>,
) where
    R: MeowRenderer,
    R::TextureId: Clone + Send + 'static,
{
    let rects =
        crate::background_effect::blur_rects(surface, bounds).unwrap_or_else(|| vec![bounds]);
    for (i, rect) in rects.into_iter().enumerate() {
        let loc = origin + rect.loc.to_physical_precise_round(scale);
        let area = Rectangle::new(loc, rect.size.to_physical_precise_round(scale));
        if let Some(e) = BlurElement::new(
            renderer,
            &ctx.backdrop,
            ctx.size,
            area,
            scale,
            ctx.program.clone(),
            look.radius * scale.x as f32,
            look.cover,
            1.0,
            id(i),
        ) {
            out.push(MeowElement::Blur(e));
        }
    }
}

/// How to blur behind `surface`, if its rules blur it.
fn layer_blur(
    surface: &LayerSurface,
    generation: u64,
    config: &meowm_config::Config,
) -> Option<BlurLook> {
    let state = surface.user_data().get_or_insert(BlurState::default);
    if let Some((g, blur, look)) = state.rule.get()
        && g == generation
    {
        return blur.then_some(look);
    }
    let rules = config.layer_rules_for(surface.namespace());
    let look = BlurLook::of(rules);
    state.rule.set(Some((generation, rules.blur, look)));
    rules.blur.then_some(look)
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
            // The lock screen and nothing else.
            self.lock_elements(renderer, output, &mut elements);
            return elements;
        }
        if self.region_picker.is_some() {
            self.region_picker_elements(renderer, output, &mut elements);
            return elements;
        }
        // Above everything but the cursor; what's below stays live.
        self.share_picker_elements(renderer, output, &mut elements);

        let blur = self.blur_ctx(renderer, output);
        let layer_blur = blur.as_ref().map(|b| (b, &self.config));
        let map = layer_map_for_output(output);
        for &layer in self.upper_layers(output) {
            layer_elements(renderer, &map, layer, scale, layer_blur, &mut elements);
        }

        let now = self.now();
        let cards = self.overview_cards(&mon.name, now);
        let shown: Vec<(usize, View)> = match &cards {
            None => {
                self.closing_elements(renderer, &mon.name, origin, scale, &mut elements);
                self.shown_workspaces(&mon.name, now)
                    .into_iter()
                    .map(|(ws, offset)| (ws, View { offset, zoom: 1.0 }))
                    .collect()
            }
            Some(cards) => cards
                .iter()
                .map(|c| {
                    let offset = c.rect.loc - origin.to_f64();
                    (
                        c.ws,
                        View {
                            offset,
                            zoom: c.zoom,
                        },
                    )
                })
                .collect(),
        };
        // Windows of other monitors that are being dragged, or are sliding
        // (dropped, moved to another monitor): the part of them over this
        // one, above its own windows, so they cross over instead of
        // jumping from one monitor to the next.
        if cards.is_none() {
            let here = mon.geometry.to_f64();
            for other in self.layout.monitors().iter().filter(|m| m.name != mon.name) {
                for tile in other.active_workspace().visible() {
                    if self.drawn_on_other_monitors(tile, now)
                        && self.animated_geometry(tile, now).overlaps(here)
                    {
                        self.tile_elements(
                            renderer,
                            tile,
                            origin,
                            View {
                                offset: Point::default(),
                                zoom: 1.0,
                            },
                            scale,
                            now,
                            None,
                            &mut elements,
                        );
                    }
                }
            }
        }
        let focused = self.layout.focused();
        for (ws, view) in shown {
            let offset = view.offset;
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
            // While workspaces slide (or zoom out), the scrolling layout's
            // columns off the monitor would come into view with them.
            let sliding = offset.x != 0.0 || offset.y != 0.0 || view.zoom != 1.0;
            let strip = sliding && mon.workspaces[ws].kind == meowm_ipc::LayoutKind::Scrolling;
            let monitor = mon.geometry.to_f64();
            for tile in tiles.into_iter().rev() {
                if strip && !tile.floating && !self.animated_geometry(tile, now).overlaps(monitor) {
                    continue;
                }
                self.tile_elements(
                    renderer,
                    tile,
                    origin,
                    view,
                    scale,
                    now,
                    // The blur shows the wallpaper behind the window's
                    // place on screen, which zooming would move.
                    blur.as_ref().filter(|_| view.zoom == 1.0),
                    &mut elements,
                );
            }
            if cards.is_some() {
                self.overview_card_elements(renderer, &mon.name, ws, view, &mut elements);
            }
        }
        if cards.is_some() {
            self.overview_backdrop_elements(renderer, &mon.name, mon.geometry, &mut elements);
        }

        for layer in [Layer::Bottom, Layer::Background] {
            layer_elements(renderer, &map, layer, scale, layer_blur, &mut elements);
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

    /// A workspace's background and, for the focused one, its outline,
    /// in the overview.
    fn overview_card_elements<R>(
        &self,
        renderer: &mut R,
        monitor: &str,
        ws: usize,
        view: View,
        out: &mut Vec<MeowElement<R>>,
    ) where
        R: MeowRenderer,
        R::TextureId: Clone + Send + 'static,
    {
        let Some(shaders) = shaders(renderer.gles()) else {
            return;
        };
        let Some(mon) = self.layout.monitor(monitor) else {
            return;
        };
        let p = self.overview_progress(self.now()) as f32;
        let cfg = &self.config.overview;
        let size = mon.geometry.size.to_f64().upscale(view.zoom);
        let area = Rect::new(view.offset.to_i32_round(), size.to_i32_round());
        let radius = f32::from(cfg.corner_radius);
        let mut decos = self.overview_deco.borrow_mut();
        let deco = decos.entry(monitor.to_owned()).or_default();
        let fill = (area.size.w.max(area.size.h)) as f32;
        if ws == mon.active_index()
            && self
                .layout
                .active_monitor()
                .is_some_and(|m| m.name == monitor)
        {
            let w = 2;
            let ring = Rect::new(
                (area.loc.x - w, area.loc.y - w).into(),
                (area.size.w + 2 * w, area.size.h + 2 * w).into(),
            );
            let e = deco.ring.border(
                &shaders,
                ring,
                cfg.active.premultiplied(),
                radius,
                w as f32,
                p,
            );
            out.push(MeowElement::Shader(e));
        }
        let card = deco.cards.entry(ws).or_default();
        // A ring thicker than the card fills it.
        let e = card.border(
            &shaders,
            area,
            cfg.workspace.premultiplied(),
            radius - fill,
            fill,
            p,
        );
        out.push(MeowElement::Shader(e));
    }

    /// The overview's backdrop over the wallpaper and bottom panels.
    fn overview_backdrop_elements<R>(
        &self,
        renderer: &mut R,
        monitor: &str,
        geometry: Rect,
        out: &mut Vec<MeowElement<R>>,
    ) where
        R: MeowRenderer,
        R::TextureId: Clone + Send + 'static,
    {
        let Some(shaders) = shaders(renderer.gles()) else {
            return;
        };
        let p = self.overview_progress(self.now()) as f32;
        let area = Rect::from_size(geometry.size);
        let fill = (area.size.w.max(area.size.h)) as f32;
        let mut decos = self.overview_deco.borrow_mut();
        let deco = decos.entry(monitor.to_owned()).or_default();
        let e = deco.backdrop.border(
            &shaders,
            area,
            self.config.overview.backdrop.premultiplied(),
            -fill,
            fill,
            p,
        );
        out.push(MeowElement::Shader(e));
    }

    /// A window, its border and its shadow, where its animations put it
    /// now. `view` moves it with its workspace (sliding, the overview).
    #[allow(clippy::too_many_arguments)]
    fn tile_elements<R>(
        &self,
        renderer: &mut R,
        tile: &Tile<Window>,
        origin: Point<i32, Logical>,
        view: View,
        scale: Scale<f64>,
        now: std::time::Duration,
        blur: Option<&BlurCtx>,
        out: &mut Vec<MeowElement<R>>,
    ) where
        R: MeowRenderer,
        R::TextureId: Clone + Send + 'static,
    {
        // Barely zoomed: just moved (a scale about a far-away point would
        // lose precision).
        let (offset, outer) = if 1.0 - view.zoom < 1e-3 {
            (view.offset, None)
        } else {
            (Point::default(), Some(view))
        };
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
        let radius = self.corner_radius(tile);
        let program = if radius > 0.0 || resizing {
            shaders(renderer.gles()).map(|s| s.rounded.clone())
        } else {
            None
        };
        let size = tile.window.geometry().size;
        // A shrinking window that already drew at its new size (floating
        // one, say): stretched over the frame until the frame gets there,
        // rather than jumping to that size and sliding inside the frame.
        // Growing ones are cut to the frame instead.
        let stretch = (resizing
            && program.is_some()
            && size.w > 0
            && size.h > 0
            && size.w <= target.size.w
            && size.h <= target.size.h)
            .then(|| {
                let by = |f: i32, t: i32| (f64::from(f) / f64::from(t.max(1))).max(1.0);
                (
                    by(frame.size.w, target.size.w),
                    by(frame.size.h, target.size.h),
                )
            })
            .filter(|&(x, y)| x > 1.0 || y > 1.0);
        // Hug the window's actual size when it is smaller than its frame
        // (terminals round to whole cells).
        let inner = Rect::new(
            frame.loc - origin,
            match stretch {
                Some((x, y)) => (
                    ((f64::from(size.w) * x).round() as i32).min(frame.size.w),
                    ((f64::from(size.h) * y).round() as i32).min(frame.size.h),
                )
                    .into(),
                None if size.w > 0 && size.h > 0 => {
                    (size.w.min(frame.size.w), size.h.min(frame.size.h)).into()
                }
                None => frame.size,
            },
        );

        let open = self.open_progress(&tile.window, now);
        let lift = self.drag_lift(&tile.window, now);
        let drag = &self.config.animations.window_drag;
        let alpha = (open.unwrap_or(1.0) * lerp(1.0, drag.opacity, lift)) as f32;
        let own = open.map_or(1.0, |p| lerp(OPEN_SCALE, 1.0, p)) * lerp(1.0, drag.scale, lift);
        let local = |p: Point<i32, Logical>| p - origin;
        let own_center = local(frame.loc + Point::from((frame.size.w / 2, frame.size.h / 2)))
            .to_physical_precise_round(scale);
        // The window's own scale (opening, dragged) about its center, then
        // the workspace's: together one scale about one point.
        let (center, zoom) = match outer {
            None => (own_center, (own != 1.0).then_some(own)),
            Some(v) => {
                let s = own * v.zoom;
                let t: Point<f64, Physical> = v.offset.to_physical(scale);
                let c1: Point<f64, Physical> = own_center.to_f64();
                let moved = t + c1.upscale((1.0 - own) * v.zoom);
                (moved.downscale(1.0 - s).to_i32_round(), Some(s))
            }
        };
        let crop = Rectangle::<i32, Physical>::new(
            local(frame.loc).to_physical_precise_round(scale),
            frame.size.to_physical_precise_round(scale),
        );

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
                    let r = match stretch {
                        Some(by) => r.stretched(
                            local(frame.loc).to_physical_precise_round(scale),
                            Scale::from(by),
                        ),
                        None => r,
                    };
                    let r = if zoom.is_some() { r.zoomed() } else { r };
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

        if !tile.fullscreen
            && let Some(ctx) = blur
            && self.window_blurred(&tile.window, ctx.generation)
        {
            let area = Rectangle::new(
                inner.loc.to_physical_precise_round(scale),
                inner.size.to_physical_precise_round(scale),
            );
            let state = tile.window.user_data().get_or_insert(BlurState::default);
            if let Some(e) = BlurElement::new(
                renderer,
                &ctx.backdrop,
                ctx.size,
                area,
                scale,
                ctx.program.clone(),
                (f64::from(radius) * scale.x) as f32,
                // A window's own opacity is unknown.
                0.0,
                alpha,
                state.id(),
            ) {
                out.push(match zoom {
                    None => MeowElement::Blur(e),
                    Some(z) => {
                        MeowElement::ScaledBlur(RescaleRenderElement::from_element(e, center, z))
                    }
                });
            }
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

    /// What blurring needs on `output`, if anything may be blurred and the
    /// blurred wallpaper is ready.
    fn blur_ctx<R: MeowRenderer>(&self, renderer: &mut R, output: &Output) -> Option<BlurCtx> {
        if !self.blur_in_use() {
            return None;
        }
        let mode = output.current_mode()?;
        Some(BlurCtx {
            backdrop: self.backdrop(output)?,
            size: output.current_transform().transform_size(mode.size),
            program: shaders(renderer.gles())?.rounded.clone(),
            generation: self.config_generation,
        })
    }

    /// Whether the rules (or `[decoration.blur] enable`) blur `window`.
    fn window_blurred(&self, window: &Window, generation: u64) -> bool {
        let state = window.user_data().get_or_insert(BlurState::default);
        if let Some((g, blur, _)) = state.rule.get()
            && g == generation
        {
            return blur;
        }
        let (app_id, title) = crate::state::window_ids(window);
        let blur = self
            .config
            .rules_for(app_id.as_deref(), title.as_deref())
            .blur
            .unwrap_or(self.config.decoration.blur.enable);
        state
            .rule
            .set(Some((generation, blur, BlurLook::default())));
        blur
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
        if !pointer.is_grabbed()
            && self
                .config
                .cursor
                .hide_after
                .is_some_and(|d| self.cursor_moved.elapsed() >= d)
        {
            return;
        }
        let pos = pointer.current_location();
        if self.layout.monitor_at(pos).map(|m| &m.name) != Some(&output.name()) {
            return;
        }
        self.pointer_elements(renderer, origin.to_f64(), scale, out);
    }

    /// The pointer (and a dragged icon), drawn relative to `origin`
    /// (global), wherever it is: for capturing a single window.
    pub fn pointer_elements<R>(
        &self,
        renderer: &mut R,
        origin: Point<f64, Logical>,
        scale: Scale<f64>,
        out: &mut Vec<MeowElement<R>>,
    ) where
        R: MeowRenderer,
        R::TextureId: Clone + Send + 'static,
    {
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let local = pointer.current_location() - origin;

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
            // All of it: without this the logical size would be read as
            // pixels and cut the cursor on scaled monitors.
            Some(crate::picture::whole(
                (img.width as i32, img.height as i32).into(),
            )),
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
