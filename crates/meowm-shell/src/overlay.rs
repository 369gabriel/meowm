//! A layer surface sized to its content: notification popups and the
//! launcher. Like a bar, it is drawn on the CPU at the monitor's exact
//! scale; unlike one, its height follows what it shows (a new height is
//! asked for, and drawn once the compositor agrees).

use meowm_config::Color;
use meowm_ui::{Node, Rect, Scaled, Scene, Text, layout_panel, paint};
use smithay_client_toolkit::{
    compositor::{CompositorState, Region},
    reexports::{
        client::{
            QueueHandle,
            protocol::{wl_output::WlOutput, wl_shm},
        },
        protocols::wp::{
            fractional_scale::v1::client::{
                wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
                wp_fractional_scale_v1::WpFractionalScaleV1,
            },
            viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
        },
    },
    shell::{
        WaylandSurface,
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface},
    },
    shm::{Shm, slot::SlotPool},
};
use tiny_skia::Pixmap;
use tracing::warn;
use wayland_protocols::ext::background_effect::v1::client::{
    ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1,
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};

use crate::{App, model::Msg};

/// Where in a laid out scene (physical pixels) the blur goes.
pub type BlurRegion = fn(&Scene<Msg>) -> Vec<Rect>;

/// Where and how an overlay sits.
pub struct Placement {
    pub namespace: &'static str,
    pub layer: Layer,
    pub anchor: Anchor,
    /// Top, right, bottom, left; logical pixels.
    pub margin: (i32, i32, i32, i32),
    pub keyboard: KeyboardInteractivity,
    /// Logical width.
    pub width: u32,
    /// Tell meowm where to blur behind it (if blurred at all), instead of
    /// behind all of it: for content with see-through gaps.
    pub blur_region: Option<BlurRegion>,
}

pub struct Overlay {
    pub output: WlOutput,
    pub layer: LayerSurface,
    viewport: Option<WpViewport>,
    fractional: Option<WpFractionalScaleV1>,
    pub scale120: u32,
    width: u32,
    /// The logical height asked for.
    height: u32,
    /// The compositor configured the size asked for.
    pub configured: bool,
    pub dirty: bool,
    pub frame_pending: bool,
    pub scene: Scene<Msg>,
    pub hovered: Option<u64>,
    pool: SlotPool,
    pixmap: Option<Pixmap>,
    /// Gives the blur region, when the placement asked for one.
    effect: Option<(ExtBackgroundEffectSurfaceV1, BlurRegion)>,
}

impl Overlay {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        qh: &QueueHandle<App>,
        compositor: &CompositorState,
        layer_shell: &LayerShell,
        shm: &Shm,
        viewporter: Option<&WpViewporter>,
        fractional: Option<&WpFractionalScaleManagerV1>,
        effects: Option<&ExtBackgroundEffectManagerV1>,
        output: &WlOutput,
        integer_scale: i32,
        place: &Placement,
    ) -> Option<Self> {
        let surface = compositor.create_surface(qh);
        let viewport = viewporter.map(|v| v.get_viewport(&surface, qh, ()));
        let fractional = fractional.map(|f| f.get_fractional_scale(&surface, qh, surface.clone()));
        let effect = effects
            .zip(place.blur_region)
            .map(|(m, region)| (m.get_background_effect(&surface, qh, ()), region));
        let layer = layer_shell.create_layer_surface(
            qh,
            surface,
            place.layer,
            Some(place.namespace),
            Some(output),
        );
        layer.set_anchor(place.anchor);
        let (t, r, b, l) = place.margin;
        layer.set_margin(t, r, b, l);
        layer.set_keyboard_interactivity(place.keyboard);
        layer.set_size(place.width, 1);
        layer.commit();
        let pool = match SlotPool::new(place.width as usize * 600 * 4, shm) {
            Ok(p) => p,
            Err(err) => {
                warn!(
                    "cannot allocate shared memory for {}: {err}",
                    place.namespace
                );
                return None;
            }
        };
        Some(Self {
            output: output.clone(),
            layer,
            viewport,
            fractional,
            scale120: integer_scale.max(1) as u32 * 120,
            width: place.width,
            height: 1,
            configured: false,
            dirty: true,
            frame_pending: false,
            scene: Scene::default(),
            hovered: None,
            pool,
            pixmap: None,
            effect,
        })
    }

    pub fn scale(&self) -> f32 {
        self.scale120 as f32 / 120.0
    }

    pub fn wants_draw(&self) -> bool {
        self.configured && self.dirty && !self.frame_pending
    }

    /// Lays out `view` and draws it on `background` with corners rounded
    /// by `radius` (logical). A new height is asked for first, if needed.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        qh: &QueueHandle<App>,
        compositor: &CompositorState,
        text: &mut Text,
        view: &Node<Msg>,
        background: Color,
        radius: f32,
        max_height: u32,
    ) {
        if !self.wants_draw() {
            return;
        }
        self.dirty = false;
        let scale = if self.viewport.is_some() {
            self.scale()
        } else {
            self.scale().ceil()
        };
        let pw = (self.width as f32 * scale).round();
        self.scene = layout_panel(
            &mut Scaled { text, scale },
            view,
            pw,
            max_height as f32 * scale,
            scale,
            self.hovered,
        );
        let height = ((self.scene.size.1 / scale).ceil() as u32).max(1);
        if height != self.height {
            // Drawn again once the compositor sends the new size.
            self.height = height;
            self.layer.set_size(self.width, height);
            self.layer.commit();
            self.configured = false;
            self.dirty = true;
            return;
        }
        let ph = (height as f32 * scale).round();
        let (pw, ph) = (pw as u32, ph as u32);
        let pixmap = match &mut self.pixmap {
            Some(p) if p.width() == pw && p.height() == ph => p,
            slot => match Pixmap::new(pw, ph) {
                Some(p) => slot.insert(p),
                None => return,
            },
        };
        paint(pixmap, text, scale, background, radius * scale, &self.scene);
        let stride = pw as i32 * 4;
        let Ok((buffer, canvas)) =
            self.pool
                .create_buffer(pw as i32, ph as i32, stride, wl_shm::Format::Argb8888)
        else {
            warn!("cannot get a buffer to draw in");
            return;
        };
        let (dst, _) = canvas.as_chunks_mut::<4>();
        let (src, _) = pixmap.data().as_chunks::<4>();
        for (d, s) in dst.iter_mut().zip(src) {
            *d = [s[2], s[1], s[0], s[3]];
        }
        let surface = self.layer.wl_surface();
        match &self.viewport {
            Some(v) => {
                surface.set_buffer_scale(1);
                v.set_destination(self.width as i32, height as i32);
            }
            None => surface.set_buffer_scale(scale as i32),
        }
        surface.damage_buffer(0, 0, pw as i32, ph as i32);
        if let Some((effect, blur_region)) = &self.effect
            && let Ok(region) = Region::new(compositor)
        {
            // In surface coordinates: logical pixels.
            for r in blur_region(&self.scene) {
                let (x, y) = ((r.x / scale).round(), (r.y / scale).round());
                let w = ((r.x + r.w) / scale).round() - x;
                let h = ((r.y + r.h) / scale).round() - y;
                region.add(x as i32, y as i32, w as i32, h as i32);
            }
            effect.set_blur_region(Some(region.wl_region()));
        }
        surface.frame(qh, surface.clone());
        self.frame_pending = true;
        if buffer.attach_to(surface).is_ok() {
            self.layer.commit();
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        if let Some((effect, _)) = self.effect.take() {
            effect.destroy();
        }
        if let Some(v) = self.viewport.take() {
            v.destroy();
        }
        if let Some(f) = self.fractional.take() {
            f.destroy();
        }
    }
}
