//! The settings window (`meowm-settings`, the `settings` action): an
//! ordinary window with the pages listed on the left and the chosen one on
//! the right, scrolled with the wheel. It shows the shell's own live state
//! (audio, Bluetooth, power...) and writes config changes into meowm.toml.

use meowm_config::Color;
use meowm_ui::{Node, Op, Rect, Scaled, Scene, Text, layout_panel, paint};
use smithay_client_toolkit::{
    compositor::CompositorState,
    reexports::{
        client::{QueueHandle, protocol::wl_shm},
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
        xdg::{
            XdgShell, XdgSurface,
            window::{Window, WindowConfigure, WindowDecorations},
        },
    },
    shm::{Shm, slot::SlotPool},
};
use tiny_skia::Pixmap;
use tracing::warn;

use crate::{App, model::Msg};

/// The page list's width, logical.
pub const SIDEBAR: f32 = 200.0;
/// The page's widest, logical.
const MAX_PAGE: f32 = 760.0;
/// The size asked for when the compositor leaves it to us.
const DEFAULT_SIZE: (u32, u32) = (880, 640);

pub struct SettingsWindow {
    pub window: Window,
    viewport: Option<WpViewport>,
    fractional: Option<WpFractionalScaleV1>,
    pub scale120: u32,
    /// Logical.
    size: (u32, u32),
    pub configured: bool,
    pub dirty: bool,
    pub frame_pending: bool,
    pub scene: Scene<Msg>,
    pub hovered: Option<u64>,
    /// A slider being dragged.
    pub dragging: Option<u64>,
    /// How far the page is scrolled down, logical.
    pub scroll: f32,
    /// The page's full height, logical.
    page_height: f32,
    pool: SlotPool,
    pixmap: Option<Pixmap>,
}

impl SettingsWindow {
    pub fn new(
        qh: &QueueHandle<App>,
        compositor: &CompositorState,
        xdg: &XdgShell,
        shm: &Shm,
        viewporter: Option<&WpViewporter>,
        fractional: Option<&WpFractionalScaleManagerV1>,
        integer_scale: i32,
    ) -> Option<Self> {
        let surface = compositor.create_surface(qh);
        let viewport = viewporter.map(|v| v.get_viewport(&surface, qh, ()));
        let fractional = fractional.map(|f| f.get_fractional_scale(&surface, qh, surface.clone()));
        let window = xdg.create_window(surface, WindowDecorations::RequestServer, qh);
        window.set_title("Settings");
        window.set_app_id("meowm-settings");
        window.set_min_size(Some((560, 360)));
        window.commit();
        let pool = match SlotPool::new((DEFAULT_SIZE.0 * DEFAULT_SIZE.1 * 4) as usize, shm) {
            Ok(p) => p,
            Err(err) => {
                warn!("cannot allocate shared memory for the settings: {err}");
                return None;
            }
        };
        Some(Self {
            window,
            viewport,
            fractional,
            scale120: integer_scale.max(1) as u32 * 120,
            size: DEFAULT_SIZE,
            configured: false,
            dirty: true,
            frame_pending: false,
            scene: Scene::default(),
            hovered: None,
            dragging: None,
            scroll: 0.0,
            page_height: 0.0,
            pool,
            pixmap: None,
        })
    }

    pub fn scale(&self) -> f32 {
        self.scale120 as f32 / 120.0
    }

    fn draw_scale(&self) -> f32 {
        if self.viewport.is_some() {
            self.scale()
        } else {
            self.scale().ceil()
        }
    }

    pub fn configure(&mut self, configure: &WindowConfigure) {
        let (w, h) = configure.new_size;
        self.size = (
            w.map_or(self.size.0, |w| w.get()),
            h.map_or(self.size.1, |h| h.get()),
        );
        self.configured = true;
        self.dirty = true;
    }

    pub fn wants_draw(&self) -> bool {
        self.configured && self.dirty && !self.frame_pending
    }

    /// Scrolls the page by `dy` logical pixels (down is positive).
    /// How wide the page beside the list is, in logical pixels.
    pub fn page_width(&self) -> f32 {
        (self.size.0 as f32 - SIDEBAR).clamp(0.0, MAX_PAGE)
    }

    pub fn scroll_by(&mut self, dy: f32) {
        let max = (self.page_height - self.size.1 as f32).max(0.0);
        let to = (self.scroll + dy).clamp(0.0, max);
        if to != self.scroll {
            self.scroll = to;
            self.dirty = true;
        }
    }

    /// Back to the top, for a new page.
    pub fn reset_scroll(&mut self) {
        self.scroll = 0.0;
        self.dirty = true;
    }

    /// Lays out the page list and the page, and draws them.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        qh: &QueueHandle<App>,
        text: &mut Text,
        sidebar: &Node<Msg>,
        page: &Node<Msg>,
        background: Color,
        sidebar_background: Color,
    ) {
        if !self.wants_draw() {
            return;
        }
        self.dirty = false;
        let scale = self.draw_scale();
        let (w, h) = self.size;
        let (pw, ph) = ((w as f32 * scale).round(), (h as f32 * scale).round());
        let side = (SIDEBAR * scale).round();

        let mut scene = Scene {
            ops: vec![Op::Fill {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: side,
                    h: ph,
                },
                color: sidebar_background,
                radius: 0.0,
            }],
            size: (pw, ph),
            ..Scene::default()
        };
        let fonts = &mut Scaled { text, scale };
        scene.append(layout_panel(fonts, sidebar, side, ph, scale, self.hovered));
        // Not wider than this, so controls stay near their labels.
        let page_w = (pw - side).min((MAX_PAGE * scale).round());
        let mut content = layout_panel(fonts, page, page_w, 1.0e6, scale, self.hovered);
        self.page_height = content.size.1 / scale;
        // The page may have got shorter (a device left).
        self.scroll = self
            .scroll
            .clamp(0.0, (self.page_height - h as f32).max(0.0));
        content.translate(side, -(self.scroll * scale).round());
        scene.append(content);
        scene.size = (pw, ph);
        self.scene = scene;

        let (pw, ph) = (pw as u32, ph as u32);
        let pixmap = match &mut self.pixmap {
            Some(p) if p.width() == pw && p.height() == ph => p,
            slot => match Pixmap::new(pw, ph) {
                Some(p) => slot.insert(p),
                None => return,
            },
        };
        paint(pixmap, text, scale, background, 0.0, &self.scene);
        let stride = pw as i32 * 4;
        let Ok((buffer, canvas)) =
            self.pool
                .create_buffer(pw as i32, ph as i32, stride, wl_shm::Format::Argb8888)
        else {
            warn!("cannot get a buffer for the settings");
            return;
        };
        let (dst, _) = canvas.as_chunks_mut::<4>();
        let (src, _) = pixmap.data().as_chunks::<4>();
        for (d, s) in dst.iter_mut().zip(src) {
            *d = [s[2], s[1], s[0], s[3]];
        }
        let surface = self.window.wl_surface();
        match &self.viewport {
            Some(v) => {
                surface.set_buffer_scale(1);
                v.set_destination(w as i32, h as i32);
            }
            None => surface.set_buffer_scale(scale as i32),
        }
        self.window
            .xdg_surface()
            .set_window_geometry(0, 0, w as i32, h as i32);
        surface.damage_buffer(0, 0, pw as i32, ph as i32);
        surface.frame(qh, surface.clone());
        self.frame_pending = true;
        if buffer.attach_to(surface).is_ok() {
            self.window.commit();
        }
    }
}

impl Drop for SettingsWindow {
    fn drop(&mut self) {
        if let Some(v) = self.viewport.take() {
            v.destroy();
        }
        if let Some(f) = self.fractional.take() {
            f.destroy();
        }
    }
}
