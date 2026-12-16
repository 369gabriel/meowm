//! Animated values: springs and easing curves.
//!
//! An [`Anim`] moves one number from `from` to `to`. Springs are solved in
//! closed form, so their value and speed are exact at any time and a new
//! target can start from the current speed ([`Anim::retarget`]): hammering
//! a key never makes anything jump. Time is the monotonic clock, as a
//! [`Duration`]; `slowdown` stretches it.

use std::time::Duration;

use meowm_config::{Animation, AnimationKind, Curve, Spring};

#[derive(Debug, Clone, Copy)]
pub struct Anim {
    from: f64,
    to: f64,
    start: Duration,
    /// Starting speed, in units per (stretched) second.
    v0: f64,
    /// `to` is close enough when within this, and the speed below 10× this
    /// per second.
    precision: f64,
    slowdown: f64,
    kind: Kind,
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    /// Already at `to`.
    Done,
    Spring(Spring),
    Curve {
        curve: Curve,
        duration: f64,
    },
}

/// The global animation settings an [`Anim`] needs.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub enable: bool,
    pub slowdown: f64,
}

impl Anim {
    /// A value sitting at `to`.
    pub const fn fixed(to: f64) -> Self {
        Self {
            from: to,
            to,
            start: Duration::ZERO,
            v0: 0.0,
            precision: 0.0,
            slowdown: 1.0,
            kind: Kind::Done,
        }
    }

    /// Starts moving from `from` to `to` at `now`, with starting speed
    /// `velocity` (units per second). `precision`: differences smaller than
    /// this don't show (half a pixel, say).
    pub fn new(
        from: f64,
        to: f64,
        velocity: f64,
        now: Duration,
        config: &Animation,
        timing: Timing,
        precision: f64,
    ) -> Self {
        if !timing.enable || !config.enable || ((from - to).abs() < precision && velocity == 0.0) {
            return Self::fixed(to);
        }
        let kind = match config.kind {
            AnimationKind::Spring(spring) => Kind::Spring(spring),
            AnimationKind::Curve { duration_ms: 0, .. } => Kind::Done,
            AnimationKind::Curve { curve, duration_ms } => Kind::Curve {
                curve,
                duration: f64::from(duration_ms) / 1000.0,
            },
        };
        Self {
            from,
            to,
            start: now,
            v0: velocity * timing.slowdown,
            precision: precision.max(1e-9),
            slowdown: timing.slowdown,
            kind,
        }
    }

    /// Heads for `to` from wherever this is at `now`, keeping its speed
    /// (springs) or starting over (curves). Same target: unchanged.
    pub fn retarget(
        &self,
        to: f64,
        now: Duration,
        config: &Animation,
        timing: Timing,
        precision: f64,
    ) -> Self {
        if to == self.to {
            return *self;
        }
        Self::new(
            self.value(now),
            to,
            self.velocity(now),
            now,
            config,
            timing,
            precision,
        )
    }

    /// Stretched seconds since the start.
    fn t(&self, now: Duration) -> f64 {
        now.saturating_sub(self.start).as_secs_f64() / self.slowdown
    }

    pub fn value(&self, now: Duration) -> f64 {
        if self.is_done(now) {
            return self.to;
        }
        let t = self.t(now);
        match self.kind {
            Kind::Done => self.to,
            Kind::Spring(s) => self.to + spring(s, self.from - self.to, self.v0, t).0,
            Kind::Curve { curve, duration } => {
                let p = ease(curve, (t / duration).min(1.0)).0;
                self.from + (self.to - self.from) * p
            }
        }
    }

    /// Units per real second.
    pub fn velocity(&self, now: Duration) -> f64 {
        if self.is_done(now) {
            return 0.0;
        }
        let t = self.t(now);
        let v = match self.kind {
            Kind::Done => 0.0,
            Kind::Spring(s) => spring(s, self.from - self.to, self.v0, t).1,
            Kind::Curve { curve, duration } => {
                (self.to - self.from) * ease(curve, (t / duration).min(1.0)).1 / duration
            }
        };
        v / self.slowdown
    }

    pub fn is_done(&self, now: Duration) -> bool {
        let t = self.t(now);
        match self.kind {
            Kind::Done => true,
            Kind::Curve { duration, .. } => t >= duration,
            Kind::Spring(s) => {
                if t > 10.0 {
                    return true;
                }
                let (x, v) = spring(s, self.from - self.to, self.v0, t);
                // The share of the distance that counts as there, but never
                // finer than what shows.
                let span = (self.from - self.to).abs().max(self.precision);
                let close = self.precision.max(s.epsilon * span);
                x.abs() < close && v.abs() < close * 10.0
            }
        }
    }
}

/// Displacement from the target and speed of a spring (mass 1) at time `t`,
/// starting displaced by `x0` with speed `v0`.
fn spring(s: Spring, x0: f64, v0: f64, t: f64) -> (f64, f64) {
    let w0 = s.stiffness.sqrt();
    let zeta = s.damping_ratio;
    if (zeta - 1.0).abs() < 1e-6 {
        // Critically damped: x = (c1 + c2 t) e^(-w0 t).
        let c1 = x0;
        let c2 = v0 + w0 * x0;
        let e = (-w0 * t).exp();
        let x = (c1 + c2 * t) * e;
        let v = (c2 - w0 * (c1 + c2 * t)) * e;
        (x, v)
    } else if zeta < 1.0 {
        // Underdamped: decaying oscillation.
        let wd = w0 * (1.0 - zeta * zeta).sqrt();
        let a = zeta * w0;
        let c1 = x0;
        let c2 = (v0 + a * x0) / wd;
        let e = (-a * t).exp();
        let (sin, cos) = (wd * t).sin_cos();
        let x = e * (c1 * cos + c2 * sin);
        let v = e * ((c2 * wd - a * c1) * cos - (c1 * wd + a * c2) * sin);
        (x, v)
    } else {
        // Overdamped: two decaying exponentials.
        let r = (zeta * zeta - 1.0).sqrt();
        let r1 = -w0 * (zeta - r);
        let r2 = -w0 * (zeta + r);
        let c2 = (v0 - r1 * x0) / (r2 - r1);
        let c1 = x0 - c2;
        let (e1, e2) = ((r1 * t).exp(), (r2 * t).exp());
        (c1 * e1 + c2 * e2, c1 * r1 * e1 + c2 * r2 * e2)
    }
}

/// Progress and its derivative at `u` (0–1) along `curve`.
fn ease(curve: Curve, u: f64) -> (f64, f64) {
    match curve {
        Curve::Linear => (u, 1.0),
        Curve::EaseOutQuad => (1.0 - (1.0 - u).powi(2), 2.0 * (1.0 - u)),
        Curve::EaseOutCubic => (1.0 - (1.0 - u).powi(3), 3.0 * (1.0 - u).powi(2)),
        Curve::EaseOutExpo => {
            if u >= 1.0 {
                (1.0, 0.0)
            } else {
                // Scaled so it ends exactly at 1.
                let k = 1.0 / (1.0 - 2f64.powi(-10));
                let p = 2f64.powf(-10.0 * u);
                (k * (1.0 - p), k * 10.0 * std::f64::consts::LN_2 * p)
            }
        }
        Curve::CubicBezier([x1, y1, x2, y2]) => bezier(x1, y1, x2, y2, u),
    }
}

/// A CSS cubic-bezier from (0,0) to (1,1): y and dy/dx where x = `u`.
fn bezier(x1: f64, y1: f64, x2: f64, y2: f64, u: f64) -> (f64, f64) {
    let coord = |a: f64, b: f64, s: f64| {
        let m = 1.0 - s;
        3.0 * m * m * s * a + 3.0 * m * s * s * b + s * s * s
    };
    let slope = |a: f64, b: f64, s: f64| {
        let m = 1.0 - s;
        3.0 * m * m * a + 6.0 * m * s * (b - a) + 3.0 * s * s * (1.0 - b)
    };
    // Find s with x(s) = u: Newton steps, falling back to bisection.
    let mut s = u;
    for _ in 0..8 {
        let dx = slope(x1, x2, s);
        if dx.abs() < 1e-6 {
            break;
        }
        s = (s - (coord(x1, x2, s) - u) / dx).clamp(0.0, 1.0);
    }
    if (coord(x1, x2, s) - u).abs() > 1e-5 {
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..40 {
            s = (lo + hi) / 2.0;
            if coord(x1, x2, s) < u {
                lo = s;
            } else {
                hi = s;
            }
        }
    }
    let dx = slope(x1, x2, s);
    let dy = slope(y1, y2, s);
    let d = if dx.abs() < 1e-9 { 0.0 } else { dy / dx };
    (coord(y1, y2, s), d)
}

/// Linear interpolation.
pub fn lerp(a: f64, b: f64, p: f64) -> f64 {
    a + (b - a) * p
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: Timing = Timing {
        enable: true,
        slowdown: 1.0,
    };

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    fn spring_cfg(damping_ratio: f64, stiffness: f64) -> Animation {
        Animation::spring(damping_ratio, stiffness)
    }

    #[test]
    fn springs_settle_on_the_target() {
        for damping in [0.5, 1.0, 2.0] {
            let a = Anim::new(0.0, 100.0, 0.0, ms(0), &spring_cfg(damping, 800.0), ON, 0.5);
            assert!(!a.is_done(ms(0)));
            assert_eq!(a.value(ms(0)), 0.0);
            assert!(a.value(ms(50)) > 0.0 && a.value(ms(50)) < 101.0);
            let end = (0..5000).map(ms).find(|&t| a.is_done(t)).expect("settles");
            assert!(end < ms(2000), "damping {damping}: {end:?}");
            assert_eq!(a.value(end), 100.0);
        }
    }

    #[test]
    fn critically_damped_springs_do_not_overshoot() {
        let a = Anim::new(0.0, 100.0, 0.0, ms(0), &spring_cfg(1.0, 800.0), ON, 0.5);
        let mut last = 0.0;
        for t in 0..1000 {
            let v = a.value(ms(t));
            assert!(v <= 100.0 + 1e-9 && v >= last - 1e-9, "t={t}: {v}");
            last = v;
        }
    }

    #[test]
    fn retargeting_keeps_the_speed() {
        let cfg = spring_cfg(1.0, 800.0);
        let a = Anim::new(0.0, 100.0, 0.0, ms(0), &cfg, ON, 0.5);
        let now = ms(40);
        let (pos, vel) = (a.value(now), a.velocity(now));
        assert!(vel > 0.0);
        let b = a.retarget(-100.0, now, &cfg, ON, 0.5);
        assert!((b.value(now) - pos).abs() < 1e-9);
        assert!((b.velocity(now) - vel).abs() < 1e-6);
        // Still moving forward for a moment before turning back.
        assert!(b.value(ms(42)) > pos);
    }

    #[test]
    fn spring_velocity_matches_its_position() {
        for damping in [0.5, 1.0, 2.0] {
            let a = Anim::new(
                10.0,
                90.0,
                300.0,
                ms(0),
                &spring_cfg(damping, 500.0),
                ON,
                0.01,
            );
            for t in [5u64, 30, 80, 150] {
                let numeric = (a.value(ms(t) + Duration::from_micros(10))
                    - a.value(ms(t) - Duration::from_micros(10)))
                    / 20e-6;
                let v = a.velocity(ms(t));
                assert!(
                    (numeric - v).abs() < 0.5 + v.abs() * 1e-3,
                    "{damping} {t}: {numeric} vs {v}"
                );
            }
        }
    }

    #[test]
    fn curves_run_for_their_duration() {
        for curve in [
            Curve::Linear,
            Curve::EaseOutQuad,
            Curve::EaseOutCubic,
            Curve::EaseOutExpo,
            Curve::CubicBezier([0.25, 0.1, 0.25, 1.0]),
        ] {
            let cfg = Animation::curve(curve, 200);
            let a = Anim::new(0.0, 1.0, 0.0, ms(1000), &cfg, ON, 0.001);
            assert_eq!(a.value(ms(1000)), 0.0, "{curve:?}");
            let mid = a.value(ms(1100));
            assert!(mid > 0.0 && mid < 1.0, "{curve:?}: {mid}");
            assert!(!a.is_done(ms(1199)));
            assert!(a.is_done(ms(1200)));
            assert_eq!(a.value(ms(1200)), 1.0);
        }
    }

    #[test]
    fn slowdown_stretches_time() {
        let cfg = Animation::curve(Curve::Linear, 100);
        let slow = Timing {
            enable: true,
            slowdown: 2.0,
        };
        let a = Anim::new(0.0, 1.0, 0.0, ms(0), &cfg, slow, 0.001);
        assert!((a.value(ms(100)) - 0.5).abs() < 1e-9);
        assert!((a.velocity(ms(100)) - 5.0).abs() < 1e-9);
        assert!(a.is_done(ms(200)));
    }

    #[test]
    fn disabled_animations_jump() {
        let off = Timing {
            enable: false,
            slowdown: 1.0,
        };
        let a = Anim::new(0.0, 50.0, 0.0, ms(0), &spring_cfg(1.0, 800.0), off, 0.5);
        assert!(a.is_done(ms(0)));
        assert_eq!(a.value(ms(0)), 50.0);
        let mut cfg = spring_cfg(1.0, 800.0);
        cfg.enable = false;
        assert!(Anim::new(0.0, 50.0, 0.0, ms(0), &cfg, ON, 0.5).is_done(ms(0)));
    }
}
