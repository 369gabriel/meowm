//! `[animations]`: how windows, workspaces and borders move.
//!
//! Every animation is either a spring (interruptible: a new target keeps the
//! current speed) or an easing curve. Both take a `duration_ms`; a spring
//! can be given a stiffness instead. A table may set only some keys, e.g.
//! `[animations.window_open] enable = false` or `duration_ms = 400`; the
//! rest keep that animation's defaults.

use serde::{Deserialize, Deserializer, de::Error as _};

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(try_from = "RawAnimations")]
pub struct Animations {
    /// Off: everything jumps straight to its end.
    pub enable: bool,
    /// Multiplies every duration: 2 is twice as slow, 0.5 twice as fast.
    pub slowdown: f64,
    /// A window appearing: it grows and fades in.
    pub window_open: Animation,
    /// A window going away: it shrinks and fades out.
    pub window_close: Animation,
    /// Windows moving and resizing when the layout changes.
    pub window_movement: Animation,
    /// Sliding from one workspace to another, and settling after a swipe.
    pub workspace_switch: Animation,
    /// The border changing color when focus moves.
    pub focus_ring: Animation,
    /// Zooming out to the overview and back.
    pub overview: Animation,
    /// A window shrinking and fading a little while it is dragged, and
    /// back when dropped.
    pub window_drag: WindowDrag,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowDrag {
    pub animation: Animation,
    /// Size while dragged, relative to normal.
    pub scale: f64,
    /// Opacity while dragged.
    pub opacity: f64,
}

impl Default for Animations {
    fn default() -> Self {
        Self {
            enable: true,
            slowdown: 1.0,
            window_open: Animation::curve(Curve::EaseOutExpo, 150),
            window_close: Animation::curve(Curve::EaseOutQuad, 150),
            window_movement: Animation::spring_ms(1.0, 300),
            workspace_switch: Animation::spring_ms(1.0, 300),
            focus_ring: Animation::curve(Curve::EaseOutCubic, 100),
            overview: Animation::spring_ms(1.0, 350),
            window_drag: WindowDrag {
                animation: Animation::curve(Curve::EaseOutCubic, 150),
                scale: 0.95,
                opacity: 0.8,
            },
        }
    }
}

/// One kind of animation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Animation {
    pub enable: bool,
    pub kind: AnimationKind,
}

impl Animation {
    pub const fn spring(damping_ratio: f64, stiffness: f64) -> Self {
        Self {
            enable: true,
            kind: AnimationKind::Spring(Spring {
                damping_ratio,
                stiffness,
                epsilon: 0.0001,
            }),
        }
    }

    /// A spring that settles in about `duration_ms`.
    pub fn spring_ms(damping_ratio: f64, duration_ms: u32) -> Self {
        Self::spring(damping_ratio, stiffness_for(damping_ratio, duration_ms))
    }

    pub const fn curve(curve: Curve, duration_ms: u32) -> Self {
        Self {
            enable: true,
            kind: AnimationKind::Curve { curve, duration_ms },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AnimationKind {
    Spring(Spring),
    Curve { curve: Curve, duration_ms: u32 },
}

/// A damped spring. `damping_ratio` 1 settles as fast as possible without
/// overshooting; below 1 it bounces. Higher `stiffness` is faster.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring {
    pub damping_ratio: f64,
    pub stiffness: f64,
    /// How close to the end counts as done, as a share of the distance.
    pub epsilon: f64,
}

/// A spring as written: a stiffness or a duration (or neither, keeping the
/// default's speed).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSpring {
    #[serde(default, deserialize_with = "damping_ratio")]
    damping_ratio: Option<f64>,
    #[serde(default, deserialize_with = "stiffness")]
    stiffness: Option<f64>,
    duration_ms: Option<u32>,
    #[serde(default, deserialize_with = "epsilon")]
    epsilon: Option<f64>,
}

/// How far from its target a spring may still be when its duration is up:
/// 0.1% of the distance, too little to see.
const SETTLED: f64 = 0.001;

/// The stiffness (mass 1) that brings a spring with `damping_ratio`, let go
/// at rest, within [`SETTLED`] of its target after `duration_ms`.
pub fn stiffness_for(damping_ratio: f64, duration_ms: u32) -> f64 {
    // Every spring with this damping ratio follows the same path, only
    // faster or slower: settle time scales with 1 / ω, ω = √stiffness.
    // Find it for ω = 1, then scale.
    let z = damping_ratio;
    let at = |t: f64| -> f64 {
        if (z - 1.0).abs() < 1e-6 {
            (1.0 + t) * (-t).exp()
        } else if z < 1.0 {
            let wd = (1.0 - z * z).sqrt();
            (-z * t).exp() * ((wd * t).cos() + z / wd * (wd * t).sin())
        } else {
            let s = (z * z - 1.0).sqrt();
            let (r1, r2) = (-z + s, -z - s);
            (r2 * (r1 * t).exp() - r1 * (r2 * t).exp()) / (r2 - r1)
        }
    };
    let (mut t, mut last) = (0.0, 0.0);
    while t < 400.0 {
        if at(t).abs() >= SETTLED {
            last = t;
        }
        t += 0.002;
    }
    let w = last / (f64::from(duration_ms.max(1)) / 1000.0);
    (w * w).clamp(1.0, 1_000_000.0)
}

/// An easing curve: a name, or `[x1, y1, x2, y2]` for a CSS-style
/// cubic-bezier.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Curve {
    Linear,
    EaseOutQuad,
    EaseOutCubic,
    EaseOutExpo,
    CubicBezier([f64; 4]),
}

impl<'de> Deserialize<'de> for Curve {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Name(String),
            Bezier([f64; 4]),
        }
        match Raw::deserialize(d)? {
            Raw::Name(name) => match name.as_str() {
                "linear" => Ok(Self::Linear),
                "ease-out-quad" => Ok(Self::EaseOutQuad),
                "ease-out-cubic" => Ok(Self::EaseOutCubic),
                "ease-out-expo" => Ok(Self::EaseOutExpo),
                other => Err(D::Error::custom(format!(
                    "unknown curve \"{other}\": use \"linear\", \"ease-out-quad\", \
                     \"ease-out-cubic\", \"ease-out-expo\" or [x1, y1, x2, y2]"
                ))),
            },
            Raw::Bezier([x1, y1, x2, y2]) => {
                if !(0.0..=1.0).contains(&x1) || !(0.0..=1.0).contains(&x2) {
                    return Err(D::Error::custom(
                        "a cubic-bezier's x values must be between 0 and 1",
                    ));
                }
                Ok(Self::CubicBezier([x1, y1, x2, y2]))
            }
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawAnimations {
    enable: Option<bool>,
    slowdown: Option<f64>,
    window_open: Option<RawAnimation>,
    window_close: Option<RawAnimation>,
    window_movement: Option<RawAnimation>,
    workspace_switch: Option<RawAnimation>,
    focus_ring: Option<RawAnimation>,
    overview: Option<RawAnimation>,
    window_drag: Option<RawAnimation>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAnimation {
    enable: Option<bool>,
    spring: Option<RawSpring>,
    curve: Option<Curve>,
    duration_ms: Option<u32>,
    // Only for window_drag.
    scale: Option<f64>,
    opacity: Option<f64>,
}

fn check_ms(name: &str, ms: Option<u32>) -> Result<(), String> {
    match ms {
        Some(ms) if ms > 10_000 => Err(format!(
            "{name}: duration_ms must be at most 10000, got {ms}"
        )),
        _ => Ok(()),
    }
}

impl RawAnimation {
    fn over(self, base: Animation, name: &str) -> Result<Animation, String> {
        if self.scale.is_some() || self.opacity.is_some() {
            return Err(format!(
                "{name}: scale and opacity are only for window_drag"
            ));
        }
        self.animation(base, name)
    }

    fn animation(&self, base: Animation, name: &str) -> Result<Animation, String> {
        let enable = self.enable.unwrap_or(base.enable);
        check_ms(name, self.duration_ms)?;
        let kind = match (&self.spring, self.curve) {
            (Some(_), Some(_)) => {
                return Err(format!("{name}: give either a spring or a curve, not both"));
            }
            (Some(raw), None) => {
                check_ms(name, raw.duration_ms)?;
                let duration = match (raw.duration_ms, self.duration_ms) {
                    (Some(_), Some(_)) => {
                        return Err(format!(
                            "{name}: duration_ms is given twice, inside and outside the spring"
                        ));
                    }
                    (a, b) => a.or(b),
                };
                let base = match base.kind {
                    AnimationKind::Spring(s) => s,
                    AnimationKind::Curve { .. } => Spring {
                        damping_ratio: 1.0,
                        stiffness: 800.0,
                        epsilon: 0.0001,
                    },
                };
                let damping_ratio = raw.damping_ratio.unwrap_or(base.damping_ratio);
                let stiffness = match (raw.stiffness, duration) {
                    (Some(_), Some(_)) => {
                        return Err(format!(
                            "{name}: give the spring a stiffness or a duration_ms, not both"
                        ));
                    }
                    (Some(k), None) => k,
                    (None, Some(ms)) => stiffness_for(damping_ratio, ms),
                    (None, None) => base.stiffness,
                };
                AnimationKind::Spring(Spring {
                    damping_ratio,
                    stiffness,
                    epsilon: raw.epsilon.unwrap_or(base.epsilon),
                })
            }
            (None, Some(curve)) => AnimationKind::Curve {
                curve,
                duration_ms: self.duration_ms.unwrap_or(match base.kind {
                    AnimationKind::Curve { duration_ms, .. } => duration_ms,
                    AnimationKind::Spring(_) => 250,
                }),
            },
            // Only a duration: same kind of animation, new length.
            (None, None) => match (base.kind, self.duration_ms) {
                (kind, None) => kind,
                (AnimationKind::Curve { curve, .. }, Some(ms)) => AnimationKind::Curve {
                    curve,
                    duration_ms: ms,
                },
                (AnimationKind::Spring(s), Some(ms)) => AnimationKind::Spring(Spring {
                    stiffness: stiffness_for(s.damping_ratio, ms),
                    ..s
                }),
            },
        };
        Ok(Animation { enable, kind })
    }

    fn drag(self, base: WindowDrag) -> Result<WindowDrag, String> {
        let scale = self.scale.unwrap_or(base.scale);
        if !(0.5..=1.0).contains(&scale) {
            return Err(format!(
                "window_drag: scale must be between 0.5 and 1, got {scale}"
            ));
        }
        let opacity = self.opacity.unwrap_or(base.opacity);
        if !(0.1..=1.0).contains(&opacity) {
            return Err(format!(
                "window_drag: opacity must be between 0.1 and 1, got {opacity}"
            ));
        }
        Ok(WindowDrag {
            animation: self.animation(base.animation, "window_drag")?,
            scale,
            opacity,
        })
    }
}

impl TryFrom<RawAnimations> for Animations {
    type Error = String;

    fn try_from(raw: RawAnimations) -> Result<Self, String> {
        let base = Self::default();
        let slowdown = raw.slowdown.unwrap_or(base.slowdown);
        if !(0.05..=20.0).contains(&slowdown) {
            return Err(format!(
                "slowdown must be between 0.05 and 20, got {slowdown}"
            ));
        }
        let pick = |raw: Option<RawAnimation>, base: Animation, name: &str| match raw {
            Some(r) => r.over(base, name),
            None => Ok(base),
        };
        Ok(Self {
            enable: raw.enable.unwrap_or(base.enable),
            slowdown,
            window_open: pick(raw.window_open, base.window_open, "window_open")?,
            window_close: pick(raw.window_close, base.window_close, "window_close")?,
            window_movement: pick(raw.window_movement, base.window_movement, "window_movement")?,
            workspace_switch: pick(
                raw.workspace_switch,
                base.workspace_switch,
                "workspace_switch",
            )?,
            focus_ring: pick(raw.focus_ring, base.focus_ring, "focus_ring")?,
            overview: pick(raw.overview, base.overview, "overview")?,
            window_drag: match raw.window_drag {
                Some(r) => r.drag(base.window_drag)?,
                None => base.window_drag,
            },
        })
    }
}

fn damping_ratio<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    crate::ranged(d, 0.1, 10.0, "damping_ratio").map(Some)
}

fn stiffness<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    crate::ranged(d, 1.0, 100_000.0, "stiffness").map(Some)
}

fn epsilon<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    crate::ranged(d, 0.000_001, 0.1, "epsilon").map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Animations, String> {
        #[derive(Deserialize)]
        struct Wrap {
            animations: Animations,
        }
        toml::from_str::<Wrap>(text)
            .map(|w| w.animations)
            .map_err(|e| e.message().to_owned())
    }

    #[test]
    fn a_partial_table_keeps_the_other_defaults() {
        let a = parse("[animations.window_open]\nenable = false\n").unwrap();
        assert!(!a.window_open.enable);
        assert_eq!(a.window_open.kind, Animations::default().window_open.kind);
        assert_eq!(a.window_movement, Animations::default().window_movement);

        let a = parse("[animations.window_open]\nduration_ms = 300\n").unwrap();
        assert_eq!(
            a.window_open.kind,
            AnimationKind::Curve {
                curve: Curve::EaseOutExpo,
                duration_ms: 300
            }
        );
    }

    #[test]
    fn springs_and_curves_parse() {
        let a = parse(
            "[animations]\nslowdown = 0.3\n\
             window_movement = { spring = { damping_ratio = 0.8, stiffness = 600 } }\n\
             focus_ring = { curve = [0.2, 0.0, 0.0, 1.0], duration_ms = 80 }\n",
        )
        .unwrap();
        assert_eq!(a.slowdown, 0.3);
        assert_eq!(
            a.window_movement.kind,
            AnimationKind::Spring(Spring {
                damping_ratio: 0.8,
                stiffness: 600.0,
                epsilon: 0.0001
            })
        );
        assert_eq!(
            a.focus_ring.kind,
            AnimationKind::Curve {
                curve: Curve::CubicBezier([0.2, 0.0, 0.0, 1.0]),
                duration_ms: 80
            }
        );
    }

    #[test]
    fn bad_animations_are_errors() {
        assert!(
            parse("[animations.window_open]\nspring = { damping_ratio = 1, stiffness = 800 }\ncurve = \"linear\"\n")
                .is_err()
        );
        assert!(parse("[animations.window_open]\ncurve = \"wobbly\"\n").is_err());
        assert!(parse("[animations]\nslowdown = 0\n").is_err());
        assert!(parse("[animations.window_open]\nspeed = 2\n").is_err());
        assert!(parse("[animations.window_open]\nscale = 0.9\n").is_err());
        assert!(parse("[animations.window_drag]\nscale = 0.1\n").is_err());
        assert!(
            parse(
                "[animations.window_movement]\nspring = { stiffness = 800, duration_ms = 300 }\n"
            )
            .is_err()
        );
    }

    #[test]
    fn durations_work_for_springs_too() {
        // A bare duration keeps a spring a spring.
        let a = parse("[animations.window_movement]\nduration_ms = 600\n").unwrap();
        let AnimationKind::Spring(slow) = a.window_movement.kind else {
            panic!("not a spring");
        };
        let AnimationKind::Spring(normal) = Animations::default().window_movement.kind else {
            panic!("not a spring");
        };
        // Twice as long: ω halves, stiffness quarters.
        assert!((normal.stiffness / slow.stiffness - 4.0).abs() < 0.05);

        let a = parse(
            "[animations.window_movement]\nspring = { damping_ratio = 0.7, duration_ms = 400 }\n",
        )
        .unwrap();
        let AnimationKind::Spring(s) = a.window_movement.kind else {
            panic!("not a spring");
        };
        assert_eq!(s.damping_ratio, 0.7);
        assert_eq!(s.stiffness, stiffness_for(0.7, 400));

        let a = parse("[animations.window_drag]\nduration_ms = 200\nopacity = 0.6\n").unwrap();
        assert_eq!(a.window_drag.opacity, 0.6);
        assert_eq!(a.window_drag.scale, 0.95);
        assert_eq!(
            a.window_drag.animation.kind,
            AnimationKind::Curve {
                curve: Curve::EaseOutCubic,
                duration_ms: 200
            }
        );
    }

    #[test]
    fn spring_durations_match_their_stiffness() {
        // Critically damped, stiffness 800 (ω ≈ 28.3) is within 0.1% after
        // about 9.23 / ω ≈ 326 ms.
        let k = stiffness_for(1.0, 326);
        assert!((k - 800.0).abs() < 10.0, "{k}");
        // Bouncier springs take longer to settle at the same stiffness.
        assert!(stiffness_for(0.5, 300) > stiffness_for(1.0, 300));
    }
}
