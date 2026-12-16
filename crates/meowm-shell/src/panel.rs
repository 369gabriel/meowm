//! A panel: a popup under a bar button, sized to its content, with a
//! pointer and keyboard grab, so clicking elsewhere or Escape closes it and
//! typing goes to its text fields.

use meowm_config::{Config, shell::BarPosition};
use meowm_ui::{Scaled, Scene, Text, layout_panel, paint};
use smithay_client_toolkit::{
    compositor::CompositorState,
    reexports::{
        client::{
            QueueHandle,
            protocol::{wl_seat::WlSeat, wl_shm},
        },
        protocols::{
            wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
            xdg::shell::client::xdg_positioner::{Anchor, ConstraintAdjustment, Gravity},
        },
    },
    shell::xdg::{XdgPositioner, XdgShell, popup::Popup},
    shm::{Shm, slot::SlotPool},
};
use tiny_skia::Pixmap;
use tracing::warn;

use crate::{
    App,
    bar::Bar,
    model::{Msg, PanelKind},
};

/// Gap between the bar and the panel, and the panel and the monitor's
/// sides.
const GAP: i32 = 6;

pub struct Panel {
    pub kind: PanelKind,
    /// The bar's monitor.
    pub output: String,
    pub popup: Popup,
    /// Logical width.
    width: u32,
    viewport: Option<WpViewport>,
    /// The button it hangs from, in the bar's logical coordinates.
    anchor: (i32, i32, i32, i32),
    edge: BarPosition,
    pub scale120: u32,
    /// The logical size it was positioned with.
    size: (u32, u32),
    /// Logical; taller content is cut.
    max_height: u32,
    pub configured: bool,
    pub dirty: bool,
    pub frame_pending: bool,
    pub scene: Scene<Msg>,
    pub hovered: Option<u64>,
    /// A slider being dragged.
    pub dragging: Option<u64>,
    pool: SlotPool,
    pixmap: Option<Pixmap>,
    reposition_token: u32,
}

impl Panel {
    /// Opens a panel under the button at `anchor` (physical pixels on
    /// `bar`), grabbing with the click's `serial`.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        qh: &QueueHandle<App>,
        compositor: &CompositorState,
        xdg: &XdgShell,
        shm: &Shm,
        viewporter: Option<&WpViewporter>,
        seat: Option<&WlSeat>,
        serial: u32,
        bar: &Bar,
        anchor: meowm_ui::Rect,
        kind: PanelKind,
        width: u32,
        height: u32,
        max_height: u32,
        config: &Config,
    ) -> Option<Self> {
        let s = bar.scale();
        // Centered under the button, kept GAP from the monitor's sides;
        // the anchor is a sliver at that x, the bar's full height.
        let (bar_w, bar_h) = bar.size.unwrap_or((width, config.shell.bar.height));
        let center = (anchor.x + anchor.w / 2.0) / s;
        let x = (center - width as f32 / 2.0)
            .min(bar_w as f32 - width as f32 - GAP as f32)
            .max(GAP as f32)
            .round() as i32;
        let anchor = (x, 0, 1, bar_h.max(1) as i32);
        let edge = config.shell.bar.position;
        let size = (width, height.clamp(1, max_height.max(1)));
        let positioner = positioner(xdg, anchor, size, edge)?;
        let surface = compositor.create_surface(qh);
        let viewport = viewporter.map(|v| v.get_viewport(&surface, qh, ()));
        let popup = match Popup::from_surface(None, &positioner, qh, surface, xdg) {
            Ok(p) => p,
            Err(err) => {
                warn!("cannot open a panel: {err}");
                return None;
            }
        };
        bar.layer.get_popup(popup.xdg_popup());
        // Serial 0: opened without a click (MEOWM_SHELL_DEBUG_PANEL).
        if let Some(seat) = seat.filter(|_| serial != 0) {
            popup.xdg_popup().grab(seat, serial);
        }
        popup.wl_surface().commit();
        let pool = SlotPool::new((width * 400 * 4) as usize, shm).ok()?;
        Some(Self {
            kind,
            output: bar.name.clone(),
            popup,
            width,
            viewport,
            anchor,
            edge,
            scale120: bar.scale120,
            size,
            max_height,
            configured: false,
            dirty: true,
            frame_pending: false,
            scene: Scene::default(),
            hovered: None,
            dragging: None,
            pool,
            pixmap: None,
            reposition_token: 0,
        })
    }

    pub fn scale(&self) -> f32 {
        self.scale120 as f32 / 120.0
    }

    /// Whether [`Panel::draw`] would draw now.
    pub fn wants_draw(&self) -> bool {
        self.configured && self.dirty && !self.frame_pending
    }

    /// Lays out `view` and draws it, moving the popup if its height
    /// changed.
    pub fn draw(
        &mut self,
        qh: &QueueHandle<App>,
        xdg: &XdgShell,
        text: &mut Text,
        view: &meowm_ui::Node<Msg>,
        config: &Config,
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
            self.max_height as f32 * scale,
            scale,
            self.hovered,
        );
        let ph = self.scene.size.1.ceil().max(1.0);
        let logical_h = (ph / scale).ceil() as u32;
        if logical_h != self.size.1 {
            self.size.1 = logical_h;
            if let Some(p) = positioner(xdg, self.anchor, self.size, self.edge) {
                self.reposition_token += 1;
                self.popup.reposition(&p, self.reposition_token);
            }
        }
        let (pw, ph) = (pw as u32, ph as u32);
        let pixmap = match &mut self.pixmap {
            Some(p) if p.width() == pw && p.height() == ph => p,
            slot => match Pixmap::new(pw, ph) {
                Some(p) => slot.insert(p),
                None => return,
            },
        };
        let theme = &config.shell.theme;
        paint(
            pixmap,
            text,
            scale,
            theme.panel,
            theme.panel_radius * scale,
            &self.scene,
        );
        let stride = pw as i32 * 4;
        let Ok((buffer, canvas)) =
            self.pool
                .create_buffer(pw as i32, ph as i32, stride, wl_shm::Format::Argb8888)
        else {
            warn!("cannot get a buffer for the panel");
            return;
        };
        let (dst, _) = canvas.as_chunks_mut::<4>();
        let (src, _) = pixmap.data().as_chunks::<4>();
        for (d, s) in dst.iter_mut().zip(src) {
            *d = [s[2], s[1], s[0], s[3]];
        }
        let surface = self.popup.wl_surface();
        match &self.viewport {
            Some(v) => {
                surface.set_buffer_scale(1);
                v.set_destination(self.width as i32, logical_h as i32);
            }
            None => surface.set_buffer_scale(scale as i32),
        }
        self.popup
            .xdg_surface()
            .set_window_geometry(0, 0, self.width as i32, logical_h as i32);
        surface.damage_buffer(0, 0, pw as i32, ph as i32);
        surface.frame(qh, surface.clone());
        self.frame_pending = true;
        if buffer.attach_to(surface).is_ok() {
            surface.commit();
        }
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        if let Some(v) = self.viewport.take() {
            v.destroy();
        }
    }
}

fn positioner(
    xdg: &XdgShell,
    (x, y, w, h): (i32, i32, i32, i32),
    (pw, ph): (u32, u32),
    edge: BarPosition,
) -> Option<XdgPositioner> {
    let p = XdgPositioner::new(xdg).ok()?;
    p.set_size(pw as i32, ph as i32);
    p.set_anchor_rect(x, y, w, h);
    match edge {
        BarPosition::Top => {
            p.set_anchor(Anchor::BottomLeft);
            p.set_gravity(Gravity::BottomRight);
            p.set_offset(0, GAP);
        }
        BarPosition::Bottom => {
            p.set_anchor(Anchor::TopLeft);
            p.set_gravity(Gravity::TopRight);
            p.set_offset(0, -GAP);
        }
    }
    p.set_constraint_adjustment(
        ConstraintAdjustment::SlideX | ConstraintAdjustment::SlideY | ConstraintAdjustment::FlipY,
    );
    Some(p)
}
