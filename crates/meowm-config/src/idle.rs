//! `[idle]`: what happens when nobody touches the computer, and around
//! sleep.

use std::time::Duration;

use serde::{Deserialize, Deserializer, de::Error as _};

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Idle {
    /// Darken the screens after this long without input.
    #[serde(deserialize_with = "duration")]
    pub dim: Option<Duration>,
    /// Lock the screen.
    #[serde(deserialize_with = "duration")]
    pub lock: Option<Duration>,
    /// Turn the monitors off.
    #[serde(deserialize_with = "duration")]
    pub screen_off: Option<Duration>,
    /// Suspend the computer.
    #[serde(deserialize_with = "duration")]
    pub suspend: Option<Duration>,
    /// Was the command of an external screen locker. meowm locks the
    /// screen itself now; still accepted so older configs load, ignored.
    pub locker: Option<serde::de::IgnoredAny>,
    /// Lock before the computer sleeps (lid closed, suspend), so it wakes
    /// up locked.
    pub lock_before_sleep: bool,
    /// How dark dimming makes the screens, 0–1.
    #[serde(deserialize_with = "dim_amount")]
    pub dim_amount: f64,
}

impl Default for Idle {
    fn default() -> Self {
        Self {
            dim: None,
            lock: None,
            screen_off: None,
            suspend: None,
            locker: None,
            lock_before_sleep: false,
            dim_amount: 0.5,
        }
    }
}

/// Parses `"30s"`, `"5m"`, `"1h"`, `"1h30m"`, a number of seconds, or
/// `"off"`.
pub fn parse_duration(s: &str) -> Result<Option<Duration>, String> {
    let s = s.trim();
    if s == "off" || s == "never" {
        return Ok(None);
    }
    let mut total = 0u64;
    let mut num = String::new();
    let mut any = false;
    for c in s.chars() {
        if c.is_ascii_digit() {
            num.push(c);
            continue;
        }
        let unit = match c {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            ' ' => continue,
            _ => {
                return Err(format!(
                    "bad duration \"{s}\": use e.g. \"30s\", \"5m\" or \"1h\""
                ));
            }
        };
        let n: u64 = num
            .parse()
            .map_err(|_| format!("bad duration \"{s}\": a number must come before `{c}`"))?;
        total += n * unit;
        num.clear();
        any = true;
    }
    if !num.is_empty() {
        // A bare number at the end: seconds.
        total += num.parse::<u64>().map_err(|e| e.to_string())?;
        any = true;
    }
    if !any || total == 0 {
        return Err(format!("bad duration \"{s}\": it must be longer than 0"));
    }
    Ok(Some(Duration::from_secs(total)))
}

pub(crate) fn duration<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Duration>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Secs(u64),
        Text(String),
    }
    match Raw::deserialize(d)? {
        Raw::Secs(0) => Err(D::Error::custom("a duration must be longer than 0")),
        Raw::Secs(n) => Ok(Some(Duration::from_secs(n))),
        Raw::Text(s) => parse_duration(&s).map_err(D::Error::custom),
    }
}

fn dim_amount<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    crate::ranged(d, 0.0, 1.0, "dim_amount")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(
            parse_duration("30s").unwrap(),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            parse_duration("5m").unwrap(),
            Some(Duration::from_secs(300))
        );
        assert_eq!(
            parse_duration("1h30m").unwrap(),
            Some(Duration::from_secs(5400))
        );
        assert_eq!(parse_duration("90").unwrap(), Some(Duration::from_secs(90)));
        assert_eq!(parse_duration("off").unwrap(), None);
        assert!(parse_duration("5 minutes").is_err());
        assert!(parse_duration("0s").is_err());
        assert!(parse_duration("m").is_err());
    }

    #[test]
    fn parses_table() {
        #[derive(Deserialize)]
        struct Wrap {
            idle: Idle,
        }
        let w: Wrap = toml::from_str(
            "[idle]\ndim = \"4m\"\nlock = 300\nscreen_off = \"off\"\nlocker = [\"swaylock\"]\n",
        )
        .unwrap();
        assert_eq!(w.idle.dim, Some(Duration::from_secs(240)));
        assert_eq!(w.idle.lock, Some(Duration::from_secs(300)));
        assert_eq!(w.idle.screen_off, None);
        // Left over from when meowm used an external locker: still loads.
        assert!(w.idle.locker.is_some());
        assert!(!w.idle.lock_before_sleep);
    }
}
