//! One bar: a layer surface along a monitor's edge, drawn into shared
//! memory at the monitor's exact (fractional) scale.

use meowm_config::{Config, shell::BarPosition};
use meowm_ui::{Scaled, Scene, Text, layout_bar, paint};
use smithay_client_toolkit::{
    compositor::CompositorState,
    reexports::{
        client::{
            QueueHandle,
            protocol::{wl_output::WlOutput, wl_shm},
        },
        protocols::wp::{
            fractional_scale::v1::client::wp_fractional_scale_v1::WpFractionalScaleV1,
            viewporter::client::wp_viewport::WpViewport,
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

use crate::{
    App,
    model::{Model, Msg},
    views::{Look, bar_view},
};

pub struct Bar {
    pub output: WlOutput,
    /// The connector (`eDP-1`), as meowm names it in IPC.
    pub name: String,
    pub layer: LayerSurface,
    viewport: Option<WpViewport>,
    fractional: Option<WpFractionalScaleV1>,
    /// From fractional-scale (in 120ths), else the integer buffer scale.
    pub scale120: u32,
    /// Logical size, once configured.
    pub size: Option<(u32, u32)>,
    pub dirty: bool,
    pub frame_pending: bool,
    pub scene: Scene<Msg>,
    pub hovered: Option<u64>,
    /// Takes the keyboard (for a password prompt nobody clicked for).
    keyboard: bool,
    pool: SlotPool,
    pixmap: Option<Pixmap>,
}

impl Bar {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        qh: &QueueHandle<App>,
        compositor: &CompositorState,
        layer_shell: &LayerShell,
        shm: &Shm,
        viewporter: Option<&smithay_client_toolkit::reexports::protocols::wp::viewporter::client::wp_viewporter::WpViewporter>,
        fractional: Option<&smithay_client_toolkit::reexports::protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
        output: WlOutput,
        name: String,
        config: &Config,
        integer_scale: i32,
    ) -> Option<Self> {
        let surface = compositor.create_surface(qh);
        let viewport = viewporter.map(|v| v.get_viewport(&surface, qh, ()));
        let fractional = fractional.map(|f| f.get_fractional_scale(&surface, qh, surface.clone()));
        let layer = layer_shell.create_layer_surface(
            qh,
            surface,
            Layer::Top,
            Some("meowm-bar"),
            Some(&output),
        );
        let bar = &config.shell.bar;
        let edge = match bar.position {
            BarPosition::Top => Anchor::TOP,
            BarPosition::Bottom => Anchor::BOTTOM,
        };
        layer.set_anchor(edge | Anchor::LEFT | Anchor::RIGHT);
        layer.set_size(0, bar.height);
        layer.set_exclusive_zone(bar.height as i32);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        let pool = match SlotPool::new(1920 * bar.height as usize * 4, shm) {
            Ok(p) => p,
            Err(err) => {
                warn!("cannot allocate shared memory for the bar: {err}");
                return None;
            }
        };
        Some(Self {
            output,
            name,
            layer,
            viewport,
            fractional,
            scale120: integer_scale.max(1) as u32 * 120,
            size: None,
            dirty: true,
            frame_pending: false,
            scene: Scene::default(),
            hovered: None,
            keyboard: false,
            pool,
            pixmap: None,
        })
    }

    /// Takes the keyboard while `on`, for a panel opened without a click
    /// (and so without a grab).
    pub fn set_keyboard(&mut self, on: bool) {
        if self.keyboard != on {
            self.keyboard = on;
            self.layer.set_keyboard_interactivity(if on {
                KeyboardInteractivity::Exclusive
            } else {
                KeyboardInteractivity::None
            });
            self.layer.commit();
        }
    }

    pub fn scale(&self) -> f32 {
        self.scale120 as f32 / 120.0
    }

    /// Lays out and draws, if something changed and the last frame is out.
    pub fn draw(&mut self, qh: &QueueHandle<App>, text: &mut Text, model: &Model, config: &Config) {
        let Some((w, h)) = self.size else {
            return;
        };
        if !self.dirty || self.frame_pending {
            return;
        }
        self.dirty = false;
        let scale = self.scale();
        // Without a viewport only whole scales work (wl_surface.set_buffer_scale).
        let scale = if self.viewport.is_some() {
            scale
        } else {
            scale.ceil()
        };
        let (pw, ph) = (
            (w as f32 * scale).round() as u32,
            (h as f32 * scale).round() as u32,
        );
        if pw == 0 || ph == 0 {
            return;
        }
        let look = Look::new(config);
        let shell = &config.shell;
        let [left, center, right] = bar_view(model, shell, &look, &self.name);
        self.scene = layout_bar(
            &mut Scaled { text, scale },
            [&left, &center, &right],
            pw as f32,
            ph as f32,
            scale,
            shell.bar.padding as f32,
            shell.bar.spacing as f32,
            self.hovered,
        );
        let pixmap = match &mut self.pixmap {
            Some(p) if p.width() == pw && p.height() == ph => p,
            slot => match Pixmap::new(pw, ph) {
                Some(p) => slot.insert(p),
                None => return,
            },
        };
        paint(
            pixmap,
            text,
            scale,
            shell.theme.background,
            0.0,
            &self.scene,
        );

        let stride = pw as i32 * 4;
        let (buffer, canvas) =
            match self
                .pool
                .create_buffer(pw as i32, ph as i32, stride, wl_shm::Format::Argb8888)
            {
                Ok(b) => b,
                Err(err) => {
                    warn!("cannot get a buffer for the bar: {err}");
                    return;
                }
            };
        // tiny-skia is RGBA; Argb8888 is BGRA in memory. Both premultiplied.
        let (dst, _) = canvas.as_chunks_mut::<4>();
        let (src, _) = pixmap.data().as_chunks::<4>();
        for (dst, src) in dst.iter_mut().zip(src) {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = src[3];
        }
        let surface = self.layer.wl_surface();
        match &self.viewport {
            Some(v) => {
                surface.set_buffer_scale(1);
                v.set_destination(w as i32, h as i32);
            }
            None => surface.set_buffer_scale(scale as i32),
        }
        surface.damage_buffer(0, 0, pw as i32, ph as i32);
        surface.frame(qh, surface.clone());
        self.frame_pending = true;
        if let Err(err) = buffer.attach_to(surface) {
            warn!("cannot attach the bar's buffer: {err}");
            return;
        }
        self.layer.commit();
    }
}

impl Drop for Bar {
    fn drop(&mut self) {
        if let Some(v) = self.viewport.take() {
            v.destroy();
        }
        if let Some(f) = self.fractional.take() {
            f.destroy();
        }
    }
}
