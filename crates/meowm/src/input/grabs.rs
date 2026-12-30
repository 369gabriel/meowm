//! Interactive move and resize of floating windows.

use smithay::{
    desktop::Window,
    input::pointer::{
        AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
        GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent,
        GestureSwipeEndEvent, GestureSwipeUpdateEvent, GrabStartData, MotionEvent, PointerGrab,
        PointerInnerHandle, RelativeMotionEvent,
    },
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::protocol::wl_surface::WlSurface,
    },
    utils::{Logical, Point},
    wayland::{compositor::with_states, shell::xdg::SurfaceCachedState},
};

use crate::{
    layout::Rect,
    state::{Meow, State},
};

/// Which edges of a window a resize moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResizeEdge(u8);

impl ResizeEdge {
    pub const TOP: u8 = 1;
    pub const BOTTOM: u8 = 2;
    pub const LEFT: u8 = 4;
    pub const RIGHT: u8 = 8;

    fn has(self, edge: u8) -> bool {
        self.0 & edge != 0
    }

    /// The edges nearest to `pos` inside `rect`, for Mod+right-drag.
    pub fn nearest(rect: Rect, pos: Point<f64, Logical>) -> Self {
        let cx = f64::from(rect.loc.x) + f64::from(rect.size.w) / 2.0;
        let cy = f64::from(rect.loc.y) + f64::from(rect.size.h) / 2.0;
        let h = if pos.x < cx { Self::LEFT } else { Self::RIGHT };
        let v = if pos.y < cy { Self::TOP } else { Self::BOTTOM };
        Self(h | v)
    }
}

impl From<xdg_toplevel::ResizeEdge> for ResizeEdge {
    fn from(e: xdg_toplevel::ResizeEdge) -> Self {
        use xdg_toplevel::ResizeEdge as E;
        Self(match e {
            E::Top => Self::TOP,
            E::Bottom => Self::BOTTOM,
            E::Left => Self::LEFT,
            E::Right => Self::RIGHT,
            E::TopLeft => Self::TOP | Self::LEFT,
            E::TopRight => Self::TOP | Self::RIGHT,
            E::BottomLeft => Self::BOTTOM | Self::LEFT,
            E::BottomRight => Self::BOTTOM | Self::RIGHT,
            _ => 0,
        })
    }
}

pub struct MoveGrab {
    start: GrabStartData<State>,
    window: Window,
    initial: Rect,
}

impl MoveGrab {
    pub fn new(meow: &Meow, start: GrabStartData<State>, window: Window) -> Option<Self> {
        let initial = meow.layout.tile(&window)?.geometry;
        Some(Self {
            start,
            window,
            initial,
        })
    }
}

pub struct ResizeGrab {
    start: GrabStartData<State>,
    window: Window,
    edges: ResizeEdge,
    initial: Rect,
}

impl ResizeGrab {
    pub fn new(
        meow: &Meow,
        start: GrabStartData<State>,
        window: Window,
        edges: ResizeEdge,
    ) -> Option<Self> {
        let initial = meow.layout.tile(&window)?.geometry;
        if let Some(toplevel) = window.toplevel() {
            toplevel.with_pending_state(|s| s.states.set(xdg_toplevel::State::Resizing));
        }
        Some(Self {
            start,
            window,
            edges,
            initial,
        })
    }
}

/// Forwards the pointer events a grab doesn't care about.
macro_rules! forward_rest {
    () => {
        fn relative_motion(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            _focus: Option<(WlSurface, Point<f64, Logical>)>,
            event: &RelativeMotionEvent,
        ) {
            handle.relative_motion(data, None, event);
        }

        fn button(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &ButtonEvent,
        ) {
            handle.button(data, event);
            if handle.current_pressed().is_empty() {
                handle.unset_grab(self, data, event.serial, event.time, true);
            }
        }

        fn axis(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            details: AxisFrame,
        ) {
            handle.axis(data, details);
        }

        fn frame(&mut self, data: &mut State, handle: &mut PointerInnerHandle<'_, State>) {
            handle.frame(data);
        }

        fn gesture_swipe_begin(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GestureSwipeBeginEvent,
        ) {
            handle.gesture_swipe_begin(data, event);
        }

        fn gesture_swipe_update(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GestureSwipeUpdateEvent,
        ) {
            handle.gesture_swipe_update(data, event);
        }

        fn gesture_swipe_end(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GestureSwipeEndEvent,
        ) {
            handle.gesture_swipe_end(data, event);
        }

        fn gesture_pinch_begin(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GesturePinchBeginEvent,
        ) {
            handle.gesture_pinch_begin(data, event);
        }

        fn gesture_pinch_update(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GesturePinchUpdateEvent,
        ) {
            handle.gesture_pinch_update(data, event);
        }

        fn gesture_pinch_end(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GesturePinchEndEvent,
        ) {
            handle.gesture_pinch_end(data, event);
        }

        fn gesture_hold_begin(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GestureHoldBeginEvent,
        ) {
            handle.gesture_hold_begin(data, event);
        }

        fn gesture_hold_end(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GestureHoldEndEvent,
        ) {
            handle.gesture_hold_end(data, event);
        }

        fn start_data(&self) -> &GrabStartData<State> {
            &self.start
        }
    };
}

impl PointerGrab<State> for MoveGrab {
    fn motion(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        // No client gets pointer focus while a window is being dragged.
        handle.motion(data, None, event);
        data.meow.drag_motion(event.location);
        let delta = event.location - self.start.location;
        // The window may have changed its size since.
        let size = data
            .meow
            .layout
            .tile(&self.window)
            .map_or(self.initial.size, |t| t.geometry.size);
        let loc = (self.initial.loc.to_f64() + delta).to_i32_round();
        let rect = Rect::new(loc, size);
        data.meow.layout.set_float_geometry(&self.window, rect);
        // Follow the pointer exactly instead of animating.
        data.meow.snap_layout = true;
        data.apply_layout();
        data.meow.snap_layout = false;
    }

    forward_rest!();

    fn unset(&mut self, data: &mut State) {
        data.meow.end_drag();
        data.apply_layout();
    }
}

/// Mod+left-drag of a tiled window that stays tiled (`drag_tiled = "swap"`).
/// The window follows the pointer; its tile trades places with the one
/// under the pointer.
pub struct TiledMoveGrab {
    pub start: GrabStartData<State>,
    pub window: Window,
}

impl PointerGrab<State> for TiledMoveGrab {
    fn motion(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        handle.motion(data, None, event);
        data.meow.drag_motion(event.location);
        if data.meow.layout.drag_tiled(&self.window, event.location) {
            data.layout_changed();
        }
    }

    forward_rest!();

    fn unset(&mut self, data: &mut State) {
        data.meow.end_drag();
        data.apply_layout();
    }
}

/// Mod+right-drag of a tiled window that stays tiled: moves the split
/// between master and stack.
pub struct MasterRatioGrab {
    pub start: GrabStartData<State>,
    pub window: Window,
    pub initial: f64,
}

impl PointerGrab<State> for MasterRatioGrab {
    fn motion(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        handle.motion(data, None, event);
        data.meow.layout.drag_master_ratio(
            &self.window,
            self.initial,
            self.start.location,
            event.location,
        );
        // Follow the pointer exactly instead of animating.
        data.meow.snap_layout = true;
        data.apply_layout();
        data.meow.snap_layout = false;
    }

    forward_rest!();

    fn unset(&mut self, _data: &mut State) {}
}

impl PointerGrab<State> for ResizeGrab {
    fn motion(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        handle.motion(data, None, event);
        let delta = (event.location - self.start.location).to_i32_round::<i32>();
        let (min, max) = size_limits(&self.window);
        let border = 2 * i32::from(data.meow.config.decoration.border.width);

        let mut r = self.initial;
        // A max of 0 means no limit. A client may send a max below its min:
        // the min wins (and `clamp` would panic otherwise).
        let clamp = |v: i32, lo: i32, hi: i32| {
            // Sizes come from the client: never let them overflow.
            let lo = lo.saturating_add(border);
            let hi = if hi > 0 {
                hi.saturating_add(border).max(lo)
            } else {
                i32::MAX
            };
            v.clamp(lo, hi)
        };
        if self.edges.has(ResizeEdge::LEFT) {
            let w = clamp(self.initial.size.w - delta.x, min.0, max.0);
            r.loc.x = self.initial.loc.x + self.initial.size.w - w;
            r.size.w = w;
        } else if self.edges.has(ResizeEdge::RIGHT) {
            r.size.w = clamp(self.initial.size.w + delta.x, min.0, max.0);
        }
        if self.edges.has(ResizeEdge::TOP) {
            let h = clamp(self.initial.size.h - delta.y, min.1, max.1);
            r.loc.y = self.initial.loc.y + self.initial.size.h - h;
            r.size.h = h;
        } else if self.edges.has(ResizeEdge::BOTTOM) {
            r.size.h = clamp(self.initial.size.h + delta.y, min.1, max.1);
        }
        data.meow.layout.set_float_geometry(&self.window, r);
        // Follow the pointer exactly instead of animating.
        data.meow.snap_layout = true;
        data.apply_layout();
        data.meow.snap_layout = false;
    }

    forward_rest!();

    fn unset(&mut self, data: &mut State) {
        if let Some(toplevel) = self.window.toplevel() {
            toplevel.with_pending_state(|s| s.states.unset(xdg_toplevel::State::Resizing));
        }
        data.apply_layout();
    }
}

/// The client's minimum and maximum size (0 = no limit), at least 32 px.
fn size_limits(window: &Window) -> ((i32, i32), (i32, i32)) {
    let Some(toplevel) = window.toplevel() else {
        return ((32, 32), (0, 0));
    };
    with_states(toplevel.wl_surface(), |states| {
        let mut cached = states.cached_state.get::<SurfaceCachedState>();
        let s = cached.current();
        (
            (s.min_size.w.max(32), s.min_size.h.max(32)),
            (s.max_size.w, s.max_size.h),
        )
    })
}
