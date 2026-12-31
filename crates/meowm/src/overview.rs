//! The overview: each monitor zooms out to show its workspaces side by
//! side (along the axis workspaces slide on), the focused one in the
//! middle. Clicking a window goes to it, clicking a workspace switches to
//! it; the wheel moves between workspaces; Escape or Enter goes back.

use std::time::Duration;

use meowm_ipc::{OverviewTarget, WorkspaceTarget};
use smithay::{
    desktop::Window,
    input::keyboard::keysyms,
    utils::{Logical, Point, Rectangle, Size},
};

use crate::{
    anim::{Anim, lerp},
    layout::Tile,
    state::{Meow, State},
};

/// Space between workspaces in the overview, logical pixels.
const GAP: f64 = 32.0;

/// One workspace as the overview draws it now.
#[derive(Debug, Clone, Copy)]
pub struct Card {
    /// Index among the monitor's workspaces.
    pub ws: usize,
    /// Where the workspace (the whole monitor, scaled) is drawn, global.
    pub rect: Rectangle<f64, Logical>,
    /// Its scale: 1 when the overview is closed.
    pub zoom: f64,
}

impl Card {
    /// Maps a point inside the card to where it is in the workspace.
    pub fn workspace_point(
        &self,
        pos: Point<f64, Logical>,
        monitor: Rectangle<i32, Logical>,
    ) -> Point<f64, Logical> {
        monitor.loc.to_f64() + (pos - self.rect.loc).downscale(self.zoom)
    }
}

impl Meow {
    /// How far the overview is open: 0 closed, 1 open.
    pub fn overview_progress(&self, now: Duration) -> f64 {
        self.overview.value(now).clamp(0.0, 1.0)
    }

    /// Whether the overview shows, even partly (it takes the pointer).
    pub fn overview_shown(&self) -> bool {
        self.overview_open || self.overview_progress(self.now()) > 0.0
    }

    pub fn overview_animating(&self, now: Duration) -> bool {
        !self.overview.is_done(now)
    }

    pub(crate) fn set_overview(&mut self, open: bool) {
        if open == self.overview_open {
            return;
        }
        self.overview_open = open;
        let now = self.now();
        let target = if open { 1.0 } else { 0.0 };
        self.overview = self.overview.retarget(
            target,
            now,
            &self.config.animations.overview,
            self.timing(),
            0.0005,
        );
    }

    /// The workspaces of `monitor` the overview draws now, or `None` when
    /// it is closed (workspaces then slide as usual).
    pub fn overview_cards(&self, monitor: &str, now: Duration) -> Option<Vec<Card>> {
        let p = self.overview_progress(now);
        if p <= 0.0 {
            return None;
        }
        let mon = self.layout.monitor(monitor)?;
        let geo = mon.geometry.to_f64();
        let work = mon.working_area.to_f64();
        let zoom = self.config.overview.zoom;
        let vertical = self.config.layout.workspace_direction == meowm_config::SwipeAxis::Vertical;
        let view = self
            .workspace_view(monitor, now)
            .unwrap_or(mon.active_index() as f64);

        // Workspaces up to the last one in use (or the focused one), and
        // an empty one after it to move to.
        let last_used = mon
            .workspaces
            .iter()
            .rposition(|ws| ws.tiles().next().is_some())
            .unwrap_or(0)
            .max(mon.active_index());
        let shown = if self.config.layout.dynamic_workspaces {
            mon.reachable(true)
        } else {
            (last_used + 2).min(mon.workspaces.len())
        };

        let size: Size<f64, Logical> = geo.size.upscale(zoom);
        // Fit within the space panels leave (the bar stays usable).
        let center = work.loc + work.size.downscale(2.0).to_point();
        let step = |d: f64| -> Point<f64, Logical> {
            if vertical {
                (0.0, d * (size.h + GAP)).into()
            } else {
                (d * (size.w + GAP), 0.0).into()
            }
        };
        let full_step = |d: f64| -> Point<f64, Logical> {
            if vertical {
                (0.0, d * geo.size.h).into()
            } else {
                (d * geo.size.w, 0.0).into()
            }
        };
        let cards = (0..shown)
            .map(|i| {
                let d = i as f64 - view;
                let closed = Rectangle::new(geo.loc + full_step(d), geo.size);
                let open = Rectangle::new(center - size.downscale(2.0).to_point() + step(d), size);
                let rect = Rectangle::new(
                    (
                        lerp(closed.loc.x, open.loc.x, p),
                        lerp(closed.loc.y, open.loc.y, p),
                    )
                        .into(),
                    (
                        lerp(closed.size.w, open.size.w, p),
                        lerp(closed.size.h, open.size.h, p),
                    )
                        .into(),
                );
                Card {
                    ws: i,
                    rect,
                    zoom: lerp(1.0, zoom, p),
                }
            })
            .filter(|c| c.rect.overlaps(geo))
            .collect();
        Some(cards)
    }

    /// The card under `pos`, with its monitor's name.
    fn card_at(&self, pos: Point<f64, Logical>) -> Option<(String, Card)> {
        let mon = self.layout.monitor_at(pos)?;
        let cards = self.overview_cards(&mon.name, self.now())?;
        let card = cards.into_iter().find(|c| c.rect.contains(pos))?;
        Some((mon.name.clone(), card))
    }

    /// The window under `pos` in the overview.
    fn overview_window_at(&self, pos: Point<f64, Logical>) -> Option<(usize, Tile<Window>)> {
        let (name, card) = self.card_at(pos)?;
        let mon = self.layout.monitor(&name)?;
        let at = card.workspace_point(pos, mon.geometry);
        mon.workspaces[card.ws]
            .visible()
            .into_iter()
            .rev()
            .find(|t| t.geometry.to_f64().contains(at))
            .map(|t| (card.ws, t.clone()))
    }
}

impl State {
    /// Re-picks what the pointer is over, as if it had moved.
    pub(crate) fn refresh_pointer_focus(&mut self) {
        let pointer = self.meow.seat.get_pointer().expect("seat has a pointer");
        let pos = pointer.current_location();
        let time = self.meow.start_time.elapsed().as_millis() as u32;
        self.pointer_moved(pos, time);
    }

    pub fn overview_action(&mut self, target: OverviewTarget) {
        let open = match target {
            OverviewTarget::Toggle => !self.meow.overview_open,
            OverviewTarget::Open => true,
            OverviewTarget::Close => false,
        };
        if open && self.meow.is_locked() {
            return;
        }
        self.meow.set_overview(open);
        self.meow.overview_scroll = 0.0;
        // Windows under the pointer get it back (or lose it).
        self.refresh_pointer_focus();
        self.queue_redraw_all();
    }

    /// A click while the overview is open: goes to the window or
    /// workspace under the pointer, and closes the overview.
    pub fn overview_click(&mut self, pos: Point<f64, Logical>) {
        let before = self.focus_before();
        if let Some((_, tile)) = self.meow.overview_window_at(pos) {
            self.meow.layout.activate_window(&tile.window);
        } else if let Some((name, card)) = self.meow.card_at(pos)
            && self.meow.layout.focus_monitor_named(&name)
        {
            let id = u8::try_from(card.ws + 1).unwrap_or(u8::MAX);
            self.meow
                .layout
                .switch_workspace(WorkspaceTarget::Index(id));
        }
        self.meow.set_overview(false);
        self.meow.overview_scroll = 0.0;
        self.layout_changed();
        if !self.warp_to_focus(before) {
            self.refresh_pointer_focus();
        }
    }

    /// Scrolling while the overview is open moves between workspaces of
    /// the monitor under the pointer. `amount`: wheel notches (or a
    /// touchpad's pixels / 50), positive towards later workspaces.
    pub fn overview_scroll(&mut self, pos: Point<f64, Logical>, amount: f64) {
        self.meow.overview_scroll += amount;
        let steps = self.meow.overview_scroll.trunc();
        if steps == 0.0 {
            return;
        }
        self.meow.overview_scroll -= steps;
        if let Some(mon) = self.meow.layout.monitor_at(pos) {
            let name = mon.name.clone();
            self.meow.layout.focus_monitor_named(&name);
        }
        let target = if steps > 0.0 {
            WorkspaceTarget::Next
        } else {
            WorkspaceTarget::Prev
        };
        for _ in 0..(steps.abs() as usize).min(5) {
            self.meow.layout.switch_workspace(target);
        }
        self.layout_changed();
    }

    /// Keys of the overview's own: Escape and Enter close it. Returns
    /// whether the key was used.
    pub fn overview_key(&mut self, sym: u32) -> bool {
        match sym {
            keysyms::KEY_Escape | keysyms::KEY_Return | keysyms::KEY_KP_Enter => {
                self.overview_action(OverviewTarget::Close);
                true
            }
            _ => false,
        }
    }
}

/// The overview's animation, at rest and closed.
pub fn closed() -> Anim {
    Anim::fixed(0.0)
}
