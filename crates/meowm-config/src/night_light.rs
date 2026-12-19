//! `[night_light]`: warmer colors at night.

use std::{fmt, time::Duration};

use serde::{Deserialize, Deserializer, de::Error as _};

/// The temperature of plain white: no change.
pub const NEUTRAL_TEMPERATURE: u32 = 6500;
/// The warmest temperature allowed.
pub const MIN_TEMPERATURE: u32 = 1000;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NightLight {
    /// The switch: on, the screens are warmer (all the time, or as
    /// `schedule` says).
    pub enable: bool,
    /// The color temperature, in kelvin: 6500 is no change, lower is
    /// warmer.
    #[serde(deserialize_with = "temperature")]
    pub temperature: u32,
    pub schedule: Schedule,
    /// When the night starts and ends, local time, for `schedule =
    /// "times"`.
    pub start: ClockTime,
    pub end: ClockTime,
    /// Where you are, for `schedule = "sun"`.
    #[serde(deserialize_with = "latitude")]
    pub latitude: Option<f64>,
    #[serde(deserialize_with = "longitude")]
    pub longitude: Option<f64>,
    /// How long the change takes, at both ends of a scheduled night.
    #[serde(deserialize_with = "transition")]
    pub transition: Duration,
}

/// When the night light is on, while switched on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Schedule {
    /// All the time.
    #[default]
    Always,
    /// From `start` to `end`.
    Times,
    /// From sunset to sunrise at `latitude` and `longitude` (without them,
    /// from `start` to `end`).
    Sun,
}

impl Schedule {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Times => "times",
            Self::Sun => "sun",
        }
    }
}

impl Default for NightLight {
    fn default() -> Self {
        Self {
            enable: false,
            temperature: 4000,
            schedule: Schedule::Always,
            start: ClockTime::new(20, 0),
            end: ClockTime::new(7, 0),
            latitude: None,
            longitude: None,
            transition: Duration::from_secs(30 * 60),
        }
    }
}

impl NightLight {
    /// Where to follow the sun from, when both are set.
    pub fn location(&self) -> Option<(f64, f64)> {
        self.latitude.zip(self.longitude)
    }
}

/// A time of day, to the minute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ClockTime {
    /// Minutes since midnight.
    pub minutes: u16,
}

impl ClockTime {
    pub const fn new(hour: u16, minute: u16) -> Self {
        Self {
            minutes: hour * 60 + minute,
        }
    }

    /// Parses "HH:MM" (24-hour).
    pub fn parse(s: &str) -> Result<Self, String> {
        let bad = || format!("bad time \"{s}\": use \"HH:MM\", e.g. \"20:30\"");
        let (h, m) = s.trim().split_once(':').ok_or_else(bad)?;
        let h: u16 = h.parse().map_err(|_| bad())?;
        let m: u16 = m.parse().map_err(|_| bad())?;
        if h > 23 || m > 59 {
            return Err(bad());
        }
        Ok(Self::new(h, m))
    }

    /// This time `minutes` later (or earlier), around the clock.
    pub fn add_minutes(self, minutes: i32) -> Self {
        let m = (i32::from(self.minutes) + minutes).rem_euclid(24 * 60);
        Self { minutes: m as u16 }
    }
}

impl fmt::Display for ClockTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.minutes / 60, self.minutes % 60)
    }
}

impl<'de> Deserialize<'de> for ClockTime {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::parse(&s).map_err(D::Error::custom)
    }
}

fn temperature<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let t = u32::deserialize(d)?;
    if !(MIN_TEMPERATURE..=NEUTRAL_TEMPERATURE).contains(&t) {
        return Err(D::Error::custom(format!(
            "temperature must be from {MIN_TEMPERATURE} to {NEUTRAL_TEMPERATURE} (kelvin)"
        )));
    }
    Ok(t)
}

fn degrees<'de, D: Deserializer<'de>>(d: D, max: f64, what: &str) -> Result<Option<f64>, D::Error> {
    let v = f64::deserialize(d)?;
    if !(-max..=max).contains(&v) {
        return Err(D::Error::custom(format!(
            "{what} must be from -{max} to {max}"
        )));
    }
    Ok(Some(v))
}

fn latitude<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    degrees(d, 90.0, "latitude")
}

fn longitude<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    degrees(d, 180.0, "longitude")
}

/// Like other durations, but "0" or "off" means at once.
fn transition<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Secs(u64),
        Text(String),
    }
    match Raw::deserialize(d)? {
        Raw::Secs(n) => Ok(Duration::from_secs(n)),
        Raw::Text(s) if s.trim() == "0" => Ok(Duration::ZERO),
        Raw::Text(s) => crate::parse_duration(&s)
            .map(Option::unwrap_or_default)
            .map_err(D::Error::custom),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<NightLight, toml::de::Error> {
        toml::from_str(text)
    }

    #[test]
    fn times_parse() {
        assert_eq!(ClockTime::parse("20:30"), Ok(ClockTime::new(20, 30)));
        assert_eq!(ClockTime::parse("7:05"), Ok(ClockTime::new(7, 5)));
        assert!(ClockTime::parse("24:00").is_err());
        assert!(ClockTime::parse("8pm").is_err());
        assert_eq!(ClockTime::new(7, 5).to_string(), "07:05");
        assert_eq!(
            ClockTime::new(23, 30).add_minutes(60),
            ClockTime::new(0, 30)
        );
        assert_eq!(
            ClockTime::new(0, 15).add_minutes(-30),
            ClockTime::new(23, 45)
        );
    }

    #[test]
    fn settings_parse_and_check() {
        let n = parse(
            "enable = true\ntemperature = 3500\nschedule = \"sun\"\nstart = \"21:00\"\ntransition = \"0\"\n\
             latitude = 48.85\nlongitude = 2.35",
        )
        .unwrap();
        assert!(n.enable);
        assert_eq!(n.temperature, 3500);
        assert_eq!(n.schedule, Schedule::Sun);
        assert_eq!(parse("").unwrap().schedule, Schedule::Always);
        assert!(parse("schedule = \"sometimes\"").is_err());
        assert_eq!(n.start, ClockTime::new(21, 0));
        assert_eq!(n.end, ClockTime::new(7, 0));
        assert_eq!(n.transition, Duration::ZERO);
        assert_eq!(n.location(), Some((48.85, 2.35)));
        assert!(parse("temperature = 9000").is_err());
        assert!(parse("latitude = 100.0").is_err());
        assert!(parse("start = \"25:00\"").is_err());
        // Only half a location: the clock times are used.
        assert_eq!(parse("latitude = 10.0").unwrap().location(), None);
    }
}
