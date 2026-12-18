//! Idle: after `[idle]`'s timeouts without input the screens dim, lock,
//! turn off and the computer suspends; input undoes all but the lock. Also
//! locking (the `lock` action) and locking before sleep.

use std::time::{Duration, Instant};

use meowm_config::{AnimationKind, Curve};
use smithay::{
    backend::renderer::{
        element::{Id, Kind, solid::SolidColorRenderElement},
        utils::CommitCounter,
    },
    output::Output,
    reexports::calloop::{
        RegistrationToken,
        timer::{TimeoutAction, Timer},
    },
    utils::{Physical, Rectangle},
};
use tracing::{debug, info, warn};

use crate::{
    anim::Anim,
    render::MeowElement,
    services::{LOCK_TIMEOUT, ServiceEvent},
    shaders::MeowRenderer,
    state::{Meow, State},
};

pub struct Idle {
    last_activity: Instant,
    dimmed: bool,
    off: bool,
    suspended: bool,
    /// 0 → 1 as the screens darken.
    dim: Anim,
    dim_id: Id,
    /// Bumped whenever the dimming changes, so it gets redrawn.
    dim_commit: std::cell::Cell<(f32, CommitCounter)>,
    timer: Option<RegistrationToken>,
    /// Input before this is ignored: after turning the monitors off by
    /// hand, the key's release would turn them right back on.
    deaf_until: Option<Instant>,
    /// Apps (video players) holding idle off.
    pub inhibited: bool,
}

impl Idle {
    pub fn new() -> Self {
        Self {
            last_activity: Instant::now(),
            dimmed: false,
            off: false,
            suspended: false,
            dim: Anim::fixed(0.0),
            dim_id: Id::new(),
            dim_commit: std::cell::Cell::new((0.0, CommitCounter::default())),
            timer: None,
            deaf_until: None,
            inhibited: false,
        }
    }
}

/// How long after the last input the next idle stage is due: the soonest
/// one not done yet that is still ahead. A stage that was reached but
/// couldn't happen waits for the next input, instead of being tried again
/// and again (a timer firing at once, forever).
fn next_stage(
    stages: impl IntoIterator<Item = (Option<Duration>, bool)>,
    elapsed: Duration,
) -> Option<Duration> {
    stages
        .into_iter()
        .filter_map(|(at, done)| at.filter(|at| !done && *at > elapsed))
        .min()
}

fn fade(duration_ms: u32) -> meowm_config::Animation {
    meowm_config::Animation {
        enable: true,
        kind: AnimationKind::Curve {
            curve: Curve::EaseOutCubic,
            duration_ms,
        },
    }
}

impl State {
    /// Call on every input event.
    pub fn idle_activity(&mut self) {
        let now = Instant::now();
        let idle = &mut self.meow.idle;
        if idle.deaf_until.is_some_and(|t| now < t) {
            return;
        }
        idle.deaf_until = None;
        idle.last_activity = now;
        idle.suspended = false;
        if idle.dimmed || idle.off {
            self.wake_up();
        }
        if self.meow.idle.timer.is_none() {
            self.arm_idle_timer();
        }
    }

    /// Undims and turns the monitors back on.
    fn wake_up(&mut self) {
        let t = self.meow.now();
        let timing = self.meow.timing();
        let idle = &mut self.meow.idle;
        if idle.dimmed {
            idle.dimmed = false;
            idle.dim = idle.dim.retarget(0.0, t, &fade(150), timing, 0.002);
        }
        if idle.off {
            idle.off = false;
            crate::backend::set_monitors_powered(self, true);
        }
        self.queue_redraw_all();
    }

    /// Sets the timer for the next idle stage. Call after activity and
    /// when the config changes.
    pub fn arm_idle_timer(&mut self) {
        if let Some(token) = self.meow.idle.timer.take() {
            self.meow.loop_handle.remove(token);
        }
        let cfg = &self.meow.config.idle;
        let idle = &self.meow.idle;
        let elapsed = idle.last_activity.elapsed();
        let stages = [
            (cfg.dim, idle.dimmed),
            (cfg.lock, self.meow.is_locked()),
            (cfg.screen_off, idle.off),
            (cfg.suspend, idle.suspended),
        ];
        let Some(next) = next_stage(stages, elapsed) else {
            return;
        };
        let delay = next.saturating_sub(elapsed);
        self.meow.idle.timer = self
            .meow
            .loop_handle
            .insert_source(
                Timer::from_duration(delay + Duration::from_millis(10)),
                |_, _, state| {
                    state.meow.idle.timer = None;
                    state.idle_check();
                    TimeoutAction::Drop
                },
            )
            .ok();
    }

    fn idle_check(&mut self) {
        let now = Instant::now();
        if self.meow.idle.inhibited {
            self.meow.idle.last_activity = now;
        }
        let elapsed = now - self.meow.idle.last_activity;
        let reached = |t: Option<Duration>| t.is_some_and(|t| elapsed >= t);
        let cfg = self.meow.config.idle.clone();

        if reached(cfg.dim) && !self.meow.idle.dimmed {
            debug!("idle: dimming");
            let t = self.meow.now();
            let timing = self.meow.timing();
            let idle = &mut self.meow.idle;
            idle.dimmed = true;
            idle.dim = idle.dim.retarget(1.0, t, &fade(1000), timing, 0.002);
            self.queue_redraw_all();
        }
        if reached(cfg.lock) && !self.meow.is_locked() {
            debug!("idle: locking");
            self.lock();
        }
        if reached(cfg.screen_off) && !self.meow.idle.off {
            debug!("idle: monitors off");
            self.power_off_monitors();
        }
        if reached(cfg.suspend) && !self.meow.idle.suspended {
            debug!("idle: suspending");
            self.meow.idle.suspended = true;
            self.meow.services.suspend();
        }
        self.arm_idle_timer();
    }

    /// Locks the screen (see `lock`).
    pub fn lock(&mut self) {
        self.lock_screen();
    }

    pub fn power_off_monitors(&mut self) {
        if self.meow.idle.off {
            return;
        }
        self.meow.idle.off = true;
        self.meow.idle.deaf_until = Some(Instant::now() + Duration::from_millis(800));
        crate::backend::set_monitors_powered(self, false);
    }

    pub fn service_event(&mut self, event: ServiceEvent) {
        match event {
            ServiceEvent::Volume { percent, muted } => {
                self.show_osd(crate::osd::OsdKind::Volume, percent, muted);
            }
            ServiceEvent::Mic { muted } => {
                self.show_osd(crate::osd::OsdKind::Mic, if muted { 0 } else { 100 }, muted);
            }
            ServiceEvent::Brightness { percent } => {
                self.show_osd(crate::osd::OsdKind::Brightness, percent, false);
            }
            ServiceEvent::PrepareForSleep => self.lock_for_sleep(),
            ServiceEvent::Resumed => {
                self.meow.idle.deaf_until = None;
                self.idle_activity();
                self.queue_redraw_all();
            }
        }
    }

    /// Locks, then lets the computer sleep once every monitor shows the
    /// lock screen (or after `LOCK_TIMEOUT`, for monitors that are off and
    /// draw nothing), so it wakes up showing the lock and not the desktop.
    fn lock_for_sleep(&mut self) {
        if !self.meow.config.idle.lock_before_sleep {
            self.meow.services.sleep_ready();
            return;
        }
        self.lock();
        let started = Instant::now();
        let polled = self.meow.loop_handle.insert_source(
            Timer::from_duration(Duration::from_millis(20)),
            move |_, _, state| {
                // A frame or two on screen after it was drawn.
                if state.meow.lock_settled(Duration::from_millis(50)) {
                    info!("locked; sleeping");
                } else if started.elapsed() < LOCK_TIMEOUT {
                    return TimeoutAction::ToDuration(Duration::from_millis(20));
                } else {
                    warn!("the lock screen wasn't drawn in time; sleeping anyway");
                }
                state.meow.services.sleep_ready();
                TimeoutAction::Drop
            },
        );
        if polled.is_err() {
            self.meow.services.sleep_ready();
        }
    }

    /// Applies `[idle]` after the config changed (and at startup).
    pub fn apply_idle_config(&mut self) {
        self.meow
            .services
            .lock_before_sleep(self.meow.config.idle.lock_before_sleep);
        self.arm_idle_timer();
    }
}

impl Meow {
    /// The dimming over `output`, if any.
    pub fn dim_elements<R>(&self, output: &Output, out: &mut Vec<MeowElement<R>>)
    where
        R: MeowRenderer,
        R::TextureId: Clone + Send + 'static,
    {
        let amount = self.idle.dim.value(self.now()) * self.config.idle.dim_amount;
        if amount <= 0.001 {
            return;
        }
        let Some(mode) = output.current_mode() else {
            return;
        };
        let size = output.current_transform().transform_size(mode.size);
        let (last, mut commit) = self.idle.dim_commit.get();
        if last != amount as f32 {
            commit.increment();
            self.idle.dim_commit.set((amount as f32, commit));
        }
        out.push(MeowElement::Solid(SolidColorRenderElement::new(
            self.idle.dim_id.clone(),
            Rectangle::<i32, Physical>::from_size(size),
            commit,
            [0.0, 0.0, 0.0, amount as f32],
            Kind::Unspecified,
        )));
    }

    pub fn dim_animating(&self, now: std::time::Duration) -> bool {
        !self.idle.dim.is_done(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_come_in_order_and_never_twice() {
        let s = Duration::from_secs;
        let stages = |locked| {
            [
                (Some(s(240)), false),
                (Some(s(300)), locked),
                (Some(s(360)), false),
                (None, false),
            ]
        };
        assert_eq!(next_stage(stages(false), s(0)), Some(s(240)));
        assert_eq!(next_stage(stages(false), s(250)), Some(s(300)));
        // Lock time passed without locking: on to the next stage, not
        // the lock again right away.
        assert_eq!(next_stage(stages(false), s(310)), Some(s(360)));
        assert_eq!(next_stage(stages(true), s(250)), Some(s(360)));
        assert_eq!(next_stage(stages(false), s(400)), None);
    }
}
