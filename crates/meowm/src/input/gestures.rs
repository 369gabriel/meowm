//! Touchpad gestures. When a gesture starts, meowm decides once who gets
//! it: itself, if the kind and finger count match the workspace swipe or a
//! gesture binding, or else the app under the pointer (pinch-to-zoom, swipe
//! back). The decision, and a swipe's axis once it is clear, hold until the
//! fingers lift.
//!
//! The workspace swipe moves the workspaces with the fingers. Past the
//! first or last workspace it stretches like a rubber band. On release, the
//! position the swipe was heading for (from the finger speed) picks the
//! workspace, and the spring takes over from the current position and speed.

use std::{collections::VecDeque, time::Duration};

use meowm_config::{Dir, Mods, PinchDir, SwipeAxis, Trigger};
use meowm_ipc::WorkspaceTarget;
use smithay::utils::{Logical, Point};

use super::binds::{GestureKind, mods_of};
use crate::{anim::Anim, state::State};

/// Movement (touchpad units) before a swipe's axis is decided.
const AXIS_LOCK: f64 = 12.0;
/// Movement along the axis that fires a swipe binding.
const BIND_DISTANCE: f64 = 80.0;
/// Pinch scale that fires a binding: in below, out above.
const PINCH_IN: f64 = 0.75;
const PINCH_OUT: f64 = 1.35;
/// Finger travel per workspace at sensitivity 1.
const WORKSPACE_DISTANCE: f64 = 400.0;
/// How far past the first or last workspace the rubber band stretches.
const RUBBER_BAND: f64 = 0.12;
/// How long finger speed is measured over.
const VELOCITY_WINDOW: Duration = Duration::from_millis(150);
/// Where a released swipe is considered to be heading: its position this
/// many seconds ahead at the release speed.
const PROJECTION: f64 = 0.12;

#[derive(Debug, Default)]
pub enum Gesture {
    #[default]
    None,
    /// The app under the pointer gets it.
    Client,
    Swipe {
        fingers: u32,
        mods: Mods,
        total: Point<f64, Logical>,
        axis: Option<SwipeAxis>,
        /// A binding already fired.
        fired: bool,
        /// Could become the workspace swipe.
        workspace: bool,
    },
    Pinch {
        fingers: u32,
        mods: Mods,
        fired: bool,
    },
    Hold {
        fingers: u32,
        mods: Mods,
    },
}

/// A workspace swipe in progress.
#[derive(Debug)]
pub struct WorkspaceSwipe {
    pub monitor: String,
    /// Where the pointer was: the monitor to switch on release.
    pointer: Point<f64, Logical>,
    /// The view position when the swipe started.
    start: f64,
    count: usize,
    /// (time, position without the rubber band), recent ones only.
    samples: VecDeque<(Duration, f64)>,
}

impl WorkspaceSwipe {
    fn velocity(&self) -> f64 {
        match (self.samples.front(), self.samples.back()) {
            (Some(&(t0, p0)), Some(&(t1, p1))) if t1 > t0 => (p1 - p0) / (t1 - t0).as_secs_f64(),
            _ => 0.0,
        }
    }
}

/// `x` if within `lo..=hi`, else stretched towards at most `RUBBER_BAND`
/// beyond.
fn rubber_band(x: f64, lo: f64, hi: f64) -> f64 {
    let band = |d: f64| RUBBER_BAND * d / (d + RUBBER_BAND);
    if x < lo {
        lo - band(lo - x)
    } else if x > hi {
        hi + band(x - hi)
    } else {
        x
    }
}

/// Which workspace a released swipe settles on.
fn swipe_target(start: f64, raw: f64, velocity: f64, count: usize, cancelled: bool) -> usize {
    let last = count.saturating_sub(1) as f64;
    let from = start.round();
    let target = if cancelled {
        from
    } else {
        (raw + velocity * PROJECTION)
            .round()
            .clamp(from - 1.0, from + 1.0)
    };
    target.clamp(0.0, last) as usize
}

impl State {
    fn gesture_mods(&self) -> Mods {
        self.meow
            .seat
            .get_keyboard()
            .map_or(Mods::NONE, |k| mods_of(&k.modifier_state()))
    }

    fn fire_gesture(&mut self, mods: Mods, trigger: &Trigger) {
        let locked = self.meow.is_locked();
        if let Some(bind) = self.meow.binds.lookup_gesture(mods, trigger)
            && (!locked || bind.allow_when_locked)
        {
            let action = bind.action.clone();
            self.do_action(action);
        }
    }

    /// Returns whether meowm takes the gesture (else it goes to the app).
    pub(super) fn swipe_begin(&mut self, fingers: u32) -> bool {
        let cfg = &self.meow.config.gestures.workspace_swipe;
        let workspace = cfg.enable && u32::from(cfg.fingers) == fingers && !self.meow.is_locked();
        if workspace || self.meow.binds.claims_gesture(GestureKind::Swipe, fingers) {
            self.meow.gesture = Gesture::Swipe {
                fingers,
                mods: self.gesture_mods(),
                total: Point::default(),
                axis: None,
                fired: false,
                workspace,
            };
            true
        } else {
            self.meow.gesture = Gesture::Client;
            false
        }
    }

    pub(super) fn swipe_update(&mut self, delta: Point<f64, Logical>) -> bool {
        let Gesture::Swipe {
            fingers,
            mods,
            total,
            axis,
            fired,
            workspace,
        } = &mut self.meow.gesture
        else {
            return false;
        };
        *total += delta;
        if axis.is_none() && total.x.hypot(total.y) >= AXIS_LOCK {
            *axis = Some(if total.x.abs() >= total.y.abs() {
                SwipeAxis::Horizontal
            } else {
                SwipeAxis::Vertical
            });
        }
        let Some(ax) = *axis else {
            return true;
        };
        let along = match ax {
            SwipeAxis::Horizontal => total.x,
            SwipeAxis::Vertical => total.y,
        };
        let workspace = *workspace && ax == self.meow.config.workspace_swipe_axis();
        let fire = !workspace && !*fired && along.abs() >= BIND_DISTANCE;
        if fire {
            *fired = true;
        }
        let (fingers, mods) = (*fingers, *mods);

        if workspace {
            if self.meow.workspace_swipe.is_none() {
                self.start_workspace_swipe();
            }
            self.move_workspace_swipe(along);
        } else if fire {
            let dir = match (ax, along < 0.0) {
                (SwipeAxis::Horizontal, true) => Dir::Left,
                (SwipeAxis::Horizontal, false) => Dir::Right,
                (SwipeAxis::Vertical, true) => Dir::Up,
                (SwipeAxis::Vertical, false) => Dir::Down,
            };
            self.fire_gesture(mods, &Trigger::Swipe(fingers as u8, dir));
        }
        true
    }

    pub(super) fn swipe_end(&mut self, cancelled: bool) -> bool {
        let ours = matches!(self.meow.gesture, Gesture::Swipe { .. });
        self.meow.gesture = Gesture::None;
        if self.meow.workspace_swipe.is_some() {
            self.end_workspace_swipe(cancelled);
        }
        ours
    }

    pub(super) fn pinch_begin(&mut self, fingers: u32) -> bool {
        if self.meow.binds.claims_gesture(GestureKind::Pinch, fingers) {
            self.meow.gesture = Gesture::Pinch {
                fingers,
                mods: self.gesture_mods(),
                fired: false,
            };
            true
        } else {
            self.meow.gesture = Gesture::Client;
            false
        }
    }

    pub(super) fn pinch_update(&mut self, scale: f64) -> bool {
        let Gesture::Pinch {
            fingers,
            mods,
            fired,
        } = &mut self.meow.gesture
        else {
            return false;
        };
        if !*fired && !(PINCH_IN..=PINCH_OUT).contains(&scale) {
            *fired = true;
            let dir = if scale < PINCH_IN {
                PinchDir::In
            } else {
                PinchDir::Out
            };
            let (fingers, mods) = (*fingers, *mods);
            self.fire_gesture(mods, &Trigger::Pinch(fingers as u8, dir));
        }
        true
    }

    pub(super) fn pinch_end(&mut self) -> bool {
        let ours = matches!(self.meow.gesture, Gesture::Pinch { .. });
        self.meow.gesture = Gesture::None;
        ours
    }

    pub(super) fn hold_begin(&mut self, fingers: u32) -> bool {
        if self.meow.binds.claims_gesture(GestureKind::Hold, fingers) {
            self.meow.gesture = Gesture::Hold {
                fingers,
                mods: self.gesture_mods(),
            };
            true
        } else {
            // A hold often comes first and is cancelled when the fingers
            // start moving: let the swipe or pinch that follows decide anew.
            self.meow.gesture = Gesture::Client;
            false
        }
    }

    pub(super) fn hold_end(&mut self, cancelled: bool) -> bool {
        let gesture = std::mem::take(&mut self.meow.gesture);
        match gesture {
            Gesture::Hold { fingers, mods } => {
                if !cancelled {
                    self.fire_gesture(mods, &Trigger::Hold(fingers as u8));
                }
                true
            }
            _ => false,
        }
    }

    fn start_workspace_swipe(&mut self) {
        let Some(pointer) = self.meow.seat.get_pointer() else {
            return;
        };
        let pos = pointer.current_location();
        let Some(mon) = self.meow.layout.monitor_at(pos) else {
            return;
        };
        let now = self.meow.now();
        let start = self
            .meow
            .workspace_view(&mon.name, now)
            .unwrap_or(mon.active_index() as f64);
        self.meow.workspace_swipe = Some(WorkspaceSwipe {
            monitor: mon.name.clone(),
            pointer: pos,
            start,
            count: mon.reachable(self.meow.config.layout.dynamic_workspaces),
            samples: VecDeque::new(),
        });
    }

    /// The fingers have moved `along` (touchpad units) since the start.
    fn move_workspace_swipe(&mut self, along: f64) {
        let now = self.meow.now();
        let cfg = &self.meow.config.gestures.workspace_swipe;
        let distance = WORKSPACE_DISTANCE / cfg.sensitivity;
        let sign = if cfg.natural { -1.0 } else { 1.0 };
        let Some(swipe) = &mut self.meow.workspace_swipe else {
            return;
        };
        let raw = swipe.start + sign * along / distance;
        swipe.samples.push_back((now, raw));
        while swipe
            .samples
            .front()
            .is_some_and(|&(t, _)| now.saturating_sub(t) > VELOCITY_WINDOW)
        {
            swipe.samples.pop_front();
        }
        let last = swipe.count.saturating_sub(1) as f64;
        let pos = rubber_band(raw, 0.0, last);
        let monitor = swipe.monitor.clone();
        self.meow
            .workspace_view
            .insert(monitor.clone(), Anim::fixed(pos));
        if let Some(output) = self.meow.output_by_name(&monitor).cloned() {
            self.backend.queue_redraw(&output);
        }
    }

    fn end_workspace_swipe(&mut self, cancelled: bool) {
        let Some(swipe) = self.meow.workspace_swipe.take() else {
            return;
        };
        let now = self.meow.now();
        let raw = swipe.samples.back().map_or(swipe.start, |&(_, p)| p);
        let last = swipe.count.saturating_sub(1) as f64;
        let pos = rubber_band(raw, 0.0, last);
        // Past the ends the fingers' speed doesn't carry over.
        let velocity = if (0.0..=last).contains(&raw) {
            swipe.velocity()
        } else {
            0.0
        };
        let target = swipe_target(swipe.start, raw, velocity, swipe.count, cancelled);

        let cfg = self.meow.config.animations.workspace_switch;
        let anim = Anim::new(
            pos,
            target as f64,
            velocity,
            now,
            &cfg,
            self.meow.timing(),
            0.0005,
        );
        let before = self.focus_before();
        self.meow.workspace_view.insert(swipe.monitor.clone(), anim);
        self.meow.layout.activate_monitor_at(swipe.pointer);
        if let Ok(id) = u8::try_from(target + 1) {
            self.meow
                .layout
                .switch_workspace(WorkspaceTarget::Index(id));
        }
        self.layout_changed();
        self.warp_to_focus(before);
        if let Some(output) = self.meow.output_by_name(&swipe.monitor).cloned() {
            self.backend.queue_redraw(&output);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rubber_band_stretches_but_never_far() {
        assert_eq!(rubber_band(2.0, 0.0, 8.0), 2.0);
        let past = rubber_band(-0.5, 0.0, 8.0);
        assert!(past < 0.0 && past > -RUBBER_BAND, "{past}");
        assert!(rubber_band(-100.0, 0.0, 8.0) > -RUBBER_BAND);
        assert!(rubber_band(8.3, 0.0, 8.0) < 8.0 + RUBBER_BAND);
        // More pull, more stretch.
        assert!(rubber_band(-1.0, 0.0, 8.0) < rubber_band(-0.5, 0.0, 8.0));
    }

    #[test]
    fn a_flick_switches_and_a_slow_drag_snaps_back() {
        // A short, quick flick towards the next workspace.
        assert_eq!(swipe_target(2.0, 2.15, 4.0, 9, false), 3);
        // The same distance, slowly: back to where it started.
        assert_eq!(swipe_target(2.0, 2.15, 0.1, 9, false), 2);
        // Dragged most of the way and let go: the next one.
        assert_eq!(swipe_target(2.0, 2.7, 0.0, 9, false), 3);
        // A flick back while past halfway: returns.
        assert_eq!(swipe_target(2.0, 2.6, -3.0, 9, false), 2);
        // Never more than one workspace per swipe, and never past the ends.
        assert_eq!(swipe_target(2.0, 2.9, 30.0, 9, false), 3);
        assert_eq!(swipe_target(0.0, -0.1, -5.0, 9, false), 0);
        assert_eq!(swipe_target(8.0, 8.1, 5.0, 9, false), 8);
        // Cancelled: where it started.
        assert_eq!(swipe_target(2.0, 2.9, 3.0, 9, true), 2);
    }
}
