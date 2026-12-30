//! What is moving on screen. The layout only knows where things should end
//! up; this keeps, per window and per monitor, where they are drawn now and
//! retargets that whenever the layout changes ([`Meow::update_animations`]).

use std::{cell::RefCell, time::Duration};

use smithay::{
    desktop::Window,
    output::Output,
    utils::{Logical, Point, Rectangle, Size},
};

use crate::{
    anim::{Anim, Timing},
    layout::{Rect, Tile},
    state::Meow,
};

/// Precision of positions and sizes, in logical pixels.
const PIXEL: f64 = 0.25;

/// Animation state of one window, kept in its user data.
pub struct WindowAnims {
    /// x, y, width, height of the tile (border included), global.
    rect: [Anim; 4],
    /// Opening progress, 0 → 1, once the window has something to show.
    open: Option<Anim>,
    /// Whether the opening animation was started (or skipped).
    opened: bool,
    /// 0 = unfocused border color, 1 = focused.
    focus: Anim,
    /// 0 = normal, 1 = lifted (smaller and see-through) while dragged.
    lift: Anim,
    /// The monitor its tile is on.
    monitor: String,
    /// It is moving from one monitor to another (sent there, or dropped
    /// after a drag), so it is drawn over other monitors too until it
    /// lands. A tile that moves within its monitor stays on it: the
    /// scrolling layout's columns past the edge must not show on the
    /// monitor next to it while they slide.
    crossing: bool,
}

/// A window being dragged with the mouse.
pub struct Drag {
    pub window: Window,
    /// Where the pointer is now, global.
    pub pointer: Point<f64, Logical>,
    /// For a tiled window, which follows the pointer while its tile stays
    /// in the layout: where the pointer holds it, as a share of its width
    /// and height. Floating windows are moved by the layout itself.
    pub grip: Option<(f64, f64)>,
}

impl WindowAnims {
    fn new(target: Rect, focused: bool, monitor: &str) -> Self {
        Self {
            rect: rect_values(target).map(Anim::fixed),
            open: None,
            opened: false,
            focus: Anim::fixed(if focused { 1.0 } else { 0.0 }),
            lift: Anim::fixed(0.0),
            monitor: monitor.to_owned(),
            crossing: false,
        }
    }

    fn is_animating(&self, now: Duration) -> bool {
        self.rect.iter().any(|a| !a.is_done(now))
            || self.open.is_some_and(|a| !a.is_done(now))
            || !self.focus.is_done(now)
            || !self.lift.is_done(now)
    }
}

fn rect_values(r: Rect) -> [f64; 4] {
    [
        f64::from(r.loc.x),
        f64::from(r.loc.y),
        f64::from(r.size.w),
        f64::from(r.size.h),
    ]
}

fn slot(window: &Window) -> &RefCell<Option<WindowAnims>> {
    window
        .user_data()
        .get_or_insert(|| RefCell::new(None::<WindowAnims>))
}

/// Whether the window has drawn anything yet.
fn has_content(window: &Window) -> bool {
    let size = window.bbox().size;
    size.w > 0 && size.h > 0
}

impl Meow {
    pub fn now(&self) -> Duration {
        self.clock.now().into()
    }

    pub fn timing(&self) -> Timing {
        Timing {
            enable: self.config.animations.enable,
            slowdown: self.config.animations.slowdown,
        }
    }

    /// Points every animation at the layout's current state. Call after
    /// any layout change.
    pub fn update_animations(&mut self) {
        let now = self.now();
        let timing = self.timing();
        let Self {
            layout,
            config,
            workspace_view,
            snap_layout,
            workspace_swipe,
            ..
        } = self;
        let cfg = &config.animations;
        let focused = layout.focused().cloned();

        for mon in layout.monitors() {
            let active = mon.active_index();
            let target = active as f64;
            let view = workspace_view
                .entry(mon.name.clone())
                .or_insert(Anim::fixed(target));
            // Under a swipe the fingers decide.
            if workspace_swipe
                .as_ref()
                .is_none_or(|s| s.monitor != mon.name)
            {
                *view = view.retarget(target, now, &cfg.workspace_switch, timing, 0.0005);
            }

            for (i, ws) in mon.workspaces.iter().enumerate() {
                let visible = if i == active {
                    ws.visible()
                } else {
                    Vec::new()
                };
                for tile in ws.tiles() {
                    let shown = visible.iter().any(|t| t.window == tile.window);
                    let is_focused = focused.as_ref() == Some(&tile.window);
                    let mut slot = slot(&tile.window).borrow_mut();
                    let anims = slot.get_or_insert_with(|| {
                        WindowAnims::new(tile.geometry, is_focused, &mon.name)
                    });
                    if anims.monitor != mon.name {
                        anims.monitor.clone_from(&mon.name);
                        anims.crossing = true;
                    } else if anims.rect.iter().all(|a| a.is_done(now)) {
                        // Landed: what moves it next stays on this monitor.
                        anims.crossing = false;
                    }
                    let target = rect_values(tile.geometry);
                    if shown && !*snap_layout {
                        for (a, to) in anims.rect.iter_mut().zip(target) {
                            *a = a.retarget(to, now, &cfg.window_movement, timing, PIXEL);
                        }
                    } else {
                        // Hidden windows (and ones following the pointer)
                        // just sit where they belong.
                        anims.rect = target.map(Anim::fixed);
                    }
                    if !shown && has_content(&tile.window) {
                        // Opened somewhere out of sight: no animation later.
                        anims.opened = true;
                    }
                    let f = if is_focused { 1.0 } else { 0.0 };
                    anims.focus = anims.focus.retarget(f, now, &cfg.focus_ring, timing, 0.002);
                }
            }
        }
        workspace_view.retain(|name, _| layout.monitor(name).is_some());
    }

    /// Puts `window` where its tile is, without animating.
    pub fn snap_to_tile(&self, window: &Window) {
        if let Some(tile) = self.layout.tile(window)
            && let Some(anims) = slot(window).borrow_mut().as_mut()
        {
            anims.rect = rect_values(tile.geometry).map(Anim::fixed);
        }
    }

    /// Which workspace a monitor shows, as a position: 2.5 is halfway
    /// between the third and fourth.
    pub fn workspace_view(&self, monitor: &str, now: Duration) -> Option<f64> {
        self.workspace_view.get(monitor).map(|a| a.value(now))
    }

    /// A tile's rectangle (border included) as drawn now, global.
    pub fn animated_geometry(&self, tile: &Tile<Window>, now: Duration) -> Rectangle<f64, Logical> {
        let slot = slot(&tile.window).borrow();
        let mut rect = match slot.as_ref() {
            Some(a) => {
                let [x, y, w, h] = a.rect.map(|a| a.value(now));
                Rectangle::new(Point::from((x, y)), Size::from((w.max(1.0), h.max(1.0))))
            }
            None => tile.geometry.to_f64(),
        };
        if let Some(drag) = &self.drag
            && drag.window == tile.window
            && let Some((fx, fy)) = drag.grip
        {
            rect.loc = drag.pointer - Point::from((fx * rect.size.w, fy * rect.size.h));
        }
        rect
    }

    /// Whether `tile` is drawn over monitors other than its own, where it
    /// overlaps them: while dragged, or while it slides from one monitor
    /// to another. A floating window moving across an edge shows on both
    /// sides. A tiled one moving within its monitor never leaves it.
    pub fn drawn_on_other_monitors(&self, tile: &Tile<Window>, now: Duration) -> bool {
        if self.drag.as_ref().is_some_and(|d| d.window == tile.window) {
            return true;
        }
        slot(&tile.window).borrow().as_ref().is_some_and(|a| {
            (a.crossing || tile.floating) && a.rect.iter().any(|r| !r.is_done(now))
        })
    }

    /// `window` starts being dragged, the pointer at `pointer`. `follow`:
    /// it is tiled and should follow the pointer.
    pub fn start_drag(&mut self, window: &Window, pointer: Point<f64, Logical>, follow: bool) {
        self.end_drag();
        let now = self.now();
        let grip = if follow {
            self.layout.tile(window).map(|t| {
                let r = self.animated_geometry(t, now);
                (
                    ((pointer.x - r.loc.x) / r.size.w).clamp(0.0, 1.0),
                    ((pointer.y - r.loc.y) / r.size.h).clamp(0.0, 1.0),
                )
            })
        } else {
            None
        };
        self.set_lift(window, 1.0);
        self.drag = Some(Drag {
            window: window.clone(),
            pointer,
            grip,
        });
    }

    /// The pointer moved during a drag.
    pub fn drag_motion(&mut self, pointer: Point<f64, Logical>) {
        if let Some(drag) = &mut self.drag {
            drag.pointer = pointer;
        }
    }

    /// The dragged window is dropped: it grows back, and a tiled one slides
    /// from where it was let go into its tile.
    pub fn end_drag(&mut self) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        self.set_lift(&drag.window, 0.0);
        if drag.grip.is_none() {
            return;
        }
        let Some(tile) = self.layout.tile(&drag.window) else {
            return;
        };
        let now = self.now();
        let timing = self.timing();
        let let_go = {
            self.drag = Some(drag);
            let r = self.animated_geometry(tile, now);
            self.drag = None;
            [r.loc.x, r.loc.y, r.size.w, r.size.h]
        };
        let target = rect_values(tile.geometry);
        let cfg = &self.config.animations.window_movement;
        if let Some(anims) = slot(&tile.window).borrow_mut().as_mut() {
            // Let go over another monitor, it flies back across.
            anims.crossing = true;
            for ((a, from), to) in anims.rect.iter_mut().zip(let_go).zip(target).take(2) {
                *a = Anim::fixed(from).retarget(to, now, cfg, timing, PIXEL);
            }
        }
    }

    fn set_lift(&self, window: &Window, to: f64) {
        let now = self.now();
        let cfg = &self.config.animations.window_drag.animation;
        if let Some(anims) = slot(window).borrow_mut().as_mut() {
            anims.lift = anims.lift.retarget(to, now, cfg, self.timing(), 0.001);
        }
    }

    /// How far `window` is lifted for dragging: 0 normal, 1 fully.
    pub fn drag_lift(&self, window: &Window, now: Duration) -> f64 {
        slot(window)
            .borrow()
            .as_ref()
            .map_or(0.0, |a| a.lift.value(now))
    }

    /// How far a window has opened (0–1), or `None` when fully open. The
    /// animation starts the first time it is asked for once the window
    /// has content.
    pub fn open_progress(&self, window: &Window, now: Duration) -> Option<f64> {
        let mut slot = slot(window).borrow_mut();
        let anims = slot.as_mut()?;
        if !anims.opened && has_content(window) {
            anims.opened = true;
            let anim = Anim::new(
                0.0,
                1.0,
                0.0,
                now,
                &self.config.animations.window_open,
                self.timing(),
                0.001,
            );
            anims.open = Some(anim);
        }
        let open = anims.open?;
        if open.is_done(now) {
            anims.open = None;
            return None;
        }
        Some(open.value(now))
    }

    /// 0 = unfocused border color, 1 = focused, in between while fading.
    pub fn focus_amount(&self, window: &Window, now: Duration) -> f32 {
        slot(window)
            .borrow()
            .as_ref()
            .map_or(0.0, |a| a.focus.value(now) as f32)
    }

    /// The workspaces a monitor shows now, with their offset in logical
    /// pixels: one normally, two while sliding (up and down, or sideways
    /// as `[layout] workspace_direction` says).
    pub fn shown_workspaces(
        &self,
        monitor: &str,
        now: Duration,
    ) -> Vec<(usize, Point<f64, Logical>)> {
        let Some(mon) = self.layout.monitor(monitor) else {
            return Vec::new();
        };
        let vertical = self.config.layout.workspace_direction == meowm_config::SwipeAxis::Vertical;
        let step = if vertical {
            Point::from((0.0, f64::from(mon.geometry.size.h)))
        } else {
            Point::from((f64::from(mon.geometry.size.w), 0.0))
        };
        let view = self
            .workspace_view(monitor, now)
            .unwrap_or(mon.active_index() as f64);
        let count = mon.workspaces.len();
        let first = view.floor().max(0.0) as usize;
        [first, first + 1]
            .into_iter()
            .filter(|&i| i < count && (i as f64 - view).abs() < 1.0)
            .map(|i| (i, step.upscale(i as f64 - view)))
            .collect()
    }

    /// Whether anything on `output` is still moving.
    pub fn is_animating(&self, output: &Output, now: Duration) -> bool {
        let name = output.name();
        if self
            .workspace_view
            .get(&name)
            .is_some_and(|a| !a.is_done(now))
            || self.is_closing_on(&name, now)
            || self.osd_animating(output, now)
            || self.dim_animating(now)
            || self.overview_animating(now)
        {
            return true;
        }
        let Some(mon) = self.layout.monitor(&name) else {
            return false;
        };
        // Another monitor's window sliding over this one (see render):
        // drawn here too until it has left.
        let here = mon.geometry.to_f64();
        let crossing = self
            .layout
            .monitors()
            .iter()
            .filter(|m| m.name != name)
            .flat_map(|m| m.active_workspace().visible())
            .any(|t| {
                self.drawn_on_other_monitors(t, now)
                    && self.animated_geometry(t, now).overlaps(here)
            });
        if crossing {
            return true;
        }
        self.shown_workspaces(&name, now).into_iter().any(|(i, _)| {
            mon.workspaces[i].visible().into_iter().any(|t| {
                slot(&t.window)
                    .borrow()
                    .as_ref()
                    .is_some_and(|a| a.is_animating(now))
            })
        })
    }
}
