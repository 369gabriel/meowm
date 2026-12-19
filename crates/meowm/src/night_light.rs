//! Night light: warmer colors at night, through each monitor's gamma
//! table, so it costs no drawing and screenshots and screen sharing stay
//! untinted.
//!
//! `[night_light]`'s switch turns it on: all the time, or on a schedule
//! (clock times, or sunset to sunrise at its latitude and longitude),
//! fading over `transition` at both ends of the night. The `night-light`
//! action overrides it (`on`, `off`, `toggle`) until `auto`, a restart, or a
//! change to the section.
//!
//! The color of a temperature: a point on the daylight locus (above
//! 4000 K) or the Planckian locus (below), blended between 2500 and
//! 4000 K, converted to sRGB and scaled so its brightest channel is 1.

use std::time::Duration;

use calloop::{
    RegistrationToken,
    timer::{TimeoutAction, Timer},
};
use meowm_config::{NEUTRAL_TEMPERATURE, NightLight, Schedule};
use meowm_ipc::NightLightMode;
use tracing::info;

use crate::state::State;

/// How often the schedule is looked at.
const TICK: Duration = Duration::from_secs(30);
const DAY_MINUTES: f64 = 24.0 * 60.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Override {
    #[default]
    Auto,
    On,
    Off,
}

#[derive(Default)]
pub struct NightLightState {
    over: Override,
    /// The temperature the monitors show, in kelvin.
    pub current: u32,
    timer: Option<RegistrationToken>,
}

impl NightLightState {
    pub fn new() -> Self {
        Self {
            current: NEUTRAL_TEMPERATURE,
            ..Default::default()
        }
    }
}

impl State {
    /// Applies `[night_light]` (at startup and when the config changes).
    /// A change to it ends any override.
    pub fn apply_night_light_config(&mut self, changed: bool) {
        if changed {
            self.meow.night_light.over = Override::Auto;
        }
        if self.meow.night_light.timer.is_none() {
            let token = self
                .meow
                .loop_handle
                .insert_source(Timer::from_duration(TICK), |_, _, state| {
                    state.update_night_light();
                    TimeoutAction::ToDuration(TICK)
                })
                .ok();
            self.meow.night_light.timer = token;
        }
        self.update_night_light();
    }

    pub fn night_light_action(&mut self, mode: NightLightMode) {
        let nl = &mut self.meow.night_light;
        nl.over = match mode {
            NightLightMode::On => Override::On,
            NightLightMode::Off => Override::Off,
            NightLightMode::Auto => Override::Auto,
            NightLightMode::Toggle if nl.current < NEUTRAL_TEMPERATURE => Override::Off,
            NightLightMode::Toggle => Override::On,
        };
        self.update_night_light();
    }

    /// Sets the temperature the schedule (or override) asks for now.
    pub fn update_night_light(&mut self) {
        let config = &self.meow.config.night_light;
        let target = match self.meow.night_light.over {
            Override::On => config.temperature,
            Override::Off => NEUTRAL_TEMPERATURE,
            Override::Auto if config.enable => scheduled_temperature(config, &LocalTime::now()),
            Override::Auto => NEUTRAL_TEMPERATURE,
        };
        let before = self.meow.night_light.current;
        if target == before {
            return;
        }
        if (target == NEUTRAL_TEMPERATURE) != (before == NEUTRAL_TEMPERATURE) {
            if target == NEUTRAL_TEMPERATURE {
                info!("night light off");
            } else {
                info!("night light on ({target} K)");
            }
        }
        self.meow.night_light.current = target;
        crate::backend::apply_night_light(self);
    }
}

/// Now, in local time.
#[derive(Debug, Clone, Copy)]
pub struct LocalTime {
    /// Minutes since local midnight, with seconds as a fraction.
    pub minutes: f64,
    /// Day of the year, from 1.
    pub day_of_year: u32,
    /// Local time minus UTC, in minutes.
    pub utc_offset: f64,
}

impl LocalTime {
    pub fn now() -> Self {
        unsafe extern "C" {
            // POSIX; not in the libc crate.
            fn tzset();
        }
        // SAFETY: libc time calls with valid pointers.
        unsafe {
            tzset();
            let now = libc::time(std::ptr::null_mut());
            let mut tm: libc::tm = std::mem::zeroed();
            if libc::localtime_r(&now, &mut tm).is_null() {
                return Self {
                    minutes: 12.0 * 60.0,
                    day_of_year: 1,
                    utc_offset: 0.0,
                };
            }
            Self {
                minutes: f64::from(tm.tm_hour * 60 + tm.tm_min) + f64::from(tm.tm_sec) / 60.0,
                day_of_year: tm.tm_yday as u32 + 1,
                utc_offset: tm.tm_gmtoff as f64 / 60.0,
            }
        }
    }
}

/// The night, in minutes since local midnight.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Night {
    Between {
        start: f64,
        end: f64,
    },
    /// The sun doesn't rise today.
    Always,
    /// Nor set.
    Never,
}

/// The temperature `config` asks for at `now`.
pub fn scheduled_temperature(config: &NightLight, now: &LocalTime) -> u32 {
    let times = Night::Between {
        start: f64::from(config.start.minutes),
        end: f64::from(config.end.minutes),
    };
    let night = match (config.schedule, config.location()) {
        (Schedule::Always, _) => return config.temperature,
        (Schedule::Sun, Some((lat, lon))) => sun_night(lat, lon, now),
        (Schedule::Sun, None) | (Schedule::Times, _) => times,
    };
    let amount = night_amount(night, now.minutes, config.transition.as_secs_f64() / 60.0);
    let day = f64::from(NEUTRAL_TEMPERATURE);
    let night = f64::from(config.temperature);
    (day + (night - day) * amount).round() as u32
}

/// How far into the night `t` is: 0 by day, 1 at night, in between while
/// fading over `transition` minutes after it starts and before it ends.
fn night_amount(night: Night, t: f64, transition: f64) -> f64 {
    let (start, end) = match night {
        Night::Always => return 1.0,
        Night::Never => return 0.0,
        Night::Between { start, end } => (start, end),
    };
    let length = (end - start).rem_euclid(DAY_MINUTES);
    if length == 0.0 {
        return 0.0;
    }
    let since_start = (t - start).rem_euclid(DAY_MINUTES);
    if since_start >= length {
        return 0.0;
    }
    let until_end = length - since_start;
    let fade = transition.min(length / 2.0);
    if fade <= 0.0 {
        return 1.0;
    }
    (since_start / fade).min(until_end / fade).min(1.0)
}

/// Tonight's sunset and tomorrow's sunrise (as today's times) at `lat`,
/// `lon`, NOAA's approximation.
fn sun_night(lat: f64, lon: f64, now: &LocalTime) -> Night {
    use std::f64::consts::PI;
    let g = 2.0 * PI / 365.0 * f64::from(now.day_of_year.saturating_sub(1));
    // Minutes.
    let eqtime = 229.18
        * (0.000075 + 0.001868 * g.cos()
            - 0.032077 * g.sin()
            - 0.014615 * (2.0 * g).cos()
            - 0.040849 * (2.0 * g).sin());
    // Radians.
    let decl = 0.006918 - 0.399912 * g.cos() + 0.070257 * g.sin() - 0.006758 * (2.0 * g).cos()
        + 0.000907 * (2.0 * g).sin()
        - 0.002697 * (3.0 * g).cos()
        + 0.00148 * (3.0 * g).sin();
    let lat = lat.to_radians();
    // The sun's center 0.833° below the horizon: refraction and its size.
    let cos_ha = 90.833_f64.to_radians().cos() / (lat.cos() * decl.cos()) - lat.tan() * decl.tan();
    if cos_ha > 1.0 {
        return Night::Always;
    }
    if cos_ha < -1.0 {
        return Night::Never;
    }
    let ha = cos_ha.acos().to_degrees();
    let sunrise = 720.0 - 4.0 * (lon + ha) - eqtime + now.utc_offset;
    let sunset = 720.0 - 4.0 * (lon - ha) - eqtime + now.utc_offset;
    Night::Between {
        start: sunset.rem_euclid(DAY_MINUTES),
        end: sunrise.rem_euclid(DAY_MINUTES),
    }
}

/// The RGB multipliers for white at `kelvin`, the brightest one 1.
pub fn whitepoint(kelvin: u32) -> [f64; 3] {
    if kelvin >= NEUTRAL_TEMPERATURE {
        return [1.0; 3];
    }
    let t = f64::from(kelvin.max(1000));
    let (x, y) = if t >= 4000.0 {
        daylight(t)
    } else if t >= 2500.0 {
        // Blend the two curves smoothly where they meet.
        let (x1, y1) = daylight(t);
        let (x2, y2) = planckian(t);
        let f = (4000.0 - t) / 1500.0;
        let s = ((std::f64::consts::PI * f).cos() + 1.0) / 2.0;
        (x1 * s + x2 * (1.0 - s), y1 * s + y2 * (1.0 - s))
    } else {
        planckian(t)
    };
    let z = 1.0 - x - y;
    // xyY (Y = 1) to XYZ to linear sRGB.
    let (xx, yy, zz) = (x / y, 1.0, z / y);
    let rgb = [
        3.2404542 * xx - 1.5371385 * yy - 0.4985314 * zz,
        -0.9692660 * xx + 1.8760108 * yy + 0.0415560 * zz,
        0.0556434 * xx - 0.2040259 * yy + 1.0572252 * zz,
    ]
    .map(|c| srgb_encode(c.clamp(0.0, 1.0)));
    let max = rgb.iter().copied().fold(f64::MIN, f64::max);
    if max <= 0.0 {
        return [1.0; 3];
    }
    rgb.map(|c| c / max)
}

/// CIE daylight locus (valid 4000–25000 K).
fn daylight(t: f64) -> (f64, f64) {
    let x = if t <= 7000.0 {
        0.244063 + 0.09911e3 / t + 2.9678e6 / t.powi(2) - 4.6070e9 / t.powi(3)
    } else {
        0.237040 + 0.24748e3 / t + 1.9018e6 / t.powi(2) - 2.0064e9 / t.powi(3)
    };
    (x, -3.0 * x * x + 2.870 * x - 0.275)
}

/// The Planckian locus (Kim et al., valid 1667–25000 K).
fn planckian(t: f64) -> (f64, f64) {
    let t = t.max(1667.0);
    if t <= 4000.0 {
        let x = -0.2661239e9 / t.powi(3) - 0.2343589e6 / t.powi(2) + 0.8776956e3 / t + 0.179910;
        let y = if t <= 2222.0 {
            -1.1064814 * x.powi(3) - 1.34811020 * x * x + 2.18555832 * x - 0.20219683
        } else {
            -0.9549476 * x.powi(3) - 1.37418593 * x * x + 2.09137015 * x - 0.16748867
        };
        (x, y)
    } else {
        let x = -3.0258469e9 / t.powi(3) + 2.1070379e6 / t.powi(2) + 0.2226347e3 / t + 0.240390;
        let y = 3.0817580 * x.powi(3) - 5.87338670 * x * x + 3.75112997 * x - 0.37001483;
        (x, y)
    }
}

fn srgb_encode(c: f64) -> f64 {
    if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// A gamma table of `size` entries per channel for `kelvin`.
pub fn gamma_ramp(kelvin: u32, size: usize) -> [Vec<u16>; 3] {
    let white = whitepoint(kelvin);
    let last = size.saturating_sub(1).max(1) as f64;
    white.map(|w| {
        (0..size)
            .map(|i| (i as f64 / last * w * 65535.0).round().clamp(0.0, 65535.0) as u16)
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(hour: f64) -> f64 {
        hour * 60.0
    }

    #[test]
    fn neutral_is_white_and_warm_is_red() {
        assert_eq!(whitepoint(6500), [1.0; 3]);
        let [r, g, b] = whitepoint(4000);
        assert_eq!(r, 1.0);
        assert!(g < 1.0 && b < g, "{g} {b}");
        let [_, g2, b2] = whitepoint(2500);
        assert!(g2 < g && b2 < b);
        // Close to plain white just under neutral.
        let [_, g3, b3] = whitepoint(6400);
        assert!(g3 > 0.97 && b3 > 0.93, "{g3} {b3}");
        assert!(whitepoint(1000).iter().all(|c| c.is_finite() && *c >= 0.0));
    }

    #[test]
    fn ramps_scale_each_channel() {
        let [r, g, b] = gamma_ramp(6500, 256);
        assert_eq!((r[0], r[255], g[255], b[255]), (0, 65535, 65535, 65535));
        let [r, _, b] = gamma_ramp(3000, 4);
        assert_eq!(r[3], 65535);
        assert!(b[3] < 40000);
        assert!(b.windows(2).all(|w| w[0] <= w[1]));
    }

    #[test]
    fn the_night_fades_in_and_out() {
        // 20:00 to 07:00, an hour to fade.
        let night = Night::Between {
            start: at(20.0),
            end: at(7.0),
        };
        let amount = |h| night_amount(night, at(h), 60.0);
        assert_eq!(amount(12.0), 0.0);
        assert_eq!(amount(19.99), 0.0);
        assert!((amount(20.5) - 0.5).abs() < 1e-9);
        assert_eq!(amount(23.0), 1.0);
        assert_eq!(amount(3.0), 1.0);
        assert!((amount(6.5) - 0.5).abs() < 1e-9);
        assert_eq!(amount(7.0), 0.0);
        // No fade.
        assert_eq!(night_amount(night, at(20.01), 0.0), 1.0);
        // A night shorter than two fades peaks in the middle.
        let short = Night::Between {
            start: at(1.0),
            end: at(2.0),
        };
        assert!((night_amount(short, at(1.5), 120.0) - 1.0).abs() < 1e-9);
        assert_eq!(night_amount(Night::Always, 0.0, 30.0), 1.0);
        assert_eq!(night_amount(Night::Never, 0.0, 30.0), 0.0);
    }

    #[test]
    fn the_sun_sets_where_it_should() {
        // Paris on the summer solstice (UTC+2): sunset about 21:58, sunrise
        // about 05:47.
        let june = LocalTime {
            minutes: 0.0,
            day_of_year: 172,
            utc_offset: 120.0,
        };
        let Night::Between { start, end } = sun_night(48.85, 2.35, &june) else {
            panic!("the sun sets in Paris");
        };
        assert!(
            (start - at(21.0 + 58.0 / 60.0)).abs() < 10.0,
            "sunset {start}"
        );
        assert!((end - at(5.0 + 47.0 / 60.0)).abs() < 10.0, "sunrise {end}");
        // Tromsø: midnight sun in June, polar night in December.
        assert_eq!(sun_night(69.65, 18.96, &june), Night::Never);
        let december = LocalTime {
            day_of_year: 355,
            utc_offset: 60.0,
            ..june
        };
        assert_eq!(sun_night(69.65, 18.96, &december), Night::Always);
    }

    #[test]
    fn the_schedule_picks_a_temperature() {
        let config = NightLight {
            enable: true,
            temperature: 3500,
            schedule: Schedule::Times,
            transition: Duration::ZERO,
            ..Default::default()
        };
        let time = |h: f64| LocalTime {
            minutes: at(h),
            day_of_year: 100,
            utc_offset: 0.0,
        };
        assert_eq!(scheduled_temperature(&config, &time(12.0)), 6500);
        assert_eq!(scheduled_temperature(&config, &time(22.0)), 3500);
        let fading = NightLight {
            transition: Duration::from_secs(60 * 60),
            ..config
        };
        assert_eq!(scheduled_temperature(&fading, &time(20.5)), 5000);
        // Switched on with no schedule: warm at noon too.
        let always = NightLight {
            schedule: Schedule::Always,
            ..config
        };
        assert_eq!(scheduled_temperature(&always, &time(12.0)), 3500);
        // The sun without a location: the clock times.
        let sun = NightLight {
            schedule: Schedule::Sun,
            ..config
        };
        assert_eq!(scheduled_temperature(&sun, &time(12.0)), 6500);
        assert_eq!(scheduled_temperature(&sun, &time(22.0)), 3500);
    }
}
