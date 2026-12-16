//! The clock module's text and timer.

use std::{ffi::CString, time::Duration};

use smithay_client_toolkit::reexports::calloop::{
    LoopHandle, RegistrationToken,
    timer::{TimeoutAction, Timer},
};

use crate::App;

#[derive(Default)]
pub struct Clock {
    timer: Option<RegistrationToken>,
}

impl Clock {
    /// Calls [`App::tick_clock`] after `delay`, replacing an earlier timer.
    pub fn arm(&mut self, handle: &LoopHandle<'static, App>, delay: Duration) {
        if let Some(t) = self.timer.take() {
            handle.remove(t);
        }
        self.timer = handle
            .insert_source(Timer::from_duration(delay), |_, _, app| {
                app.clock.timer = None;
                app.tick_clock();
                TimeoutAction::Drop
            })
            .ok();
    }
}

/// Whether `format` shows seconds.
fn has_seconds(format: &str) -> bool {
    ["%S", "%T", "%s", "%r", "%X", "%c", "%+"]
        .iter()
        .any(|f| format.contains(f))
}

/// Time until the text can next change: the next second or minute, just
/// past the boundary.
pub fn until_next_change(format: &str) -> Duration {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let period: u128 = if has_seconds(format) { 1_000 } else { 60_000 };
    let ms = now.as_millis() % period;
    Duration::from_millis((period - ms) as u64 + 5)
}

/// The local time with a strftime pattern.
pub fn format(pattern: &str) -> String {
    format_at(pattern, None)
}

/// A time (`None`: now) in local time, with a strftime pattern.
pub fn format_at(pattern: &str, time: Option<std::time::SystemTime>) -> String {
    let Ok(c_pattern) = CString::new(pattern) else {
        return pattern.to_owned();
    };
    let mut buf = vec![0u8; 256];
    unsafe extern "C" {
        // POSIX; not in the libc crate.
        fn tzset();
    }
    // SAFETY: libc time calls with valid pointers; strftime never writes
    // past the size it is given.
    let n = unsafe {
        tzset();
        let now = match time {
            Some(t) => t
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as libc::time_t),
            None => libc::time(std::ptr::null_mut()),
        };
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return pattern.to_owned();
        }
        libc::strftime(buf.as_mut_ptr().cast(), buf.len(), c_pattern.as_ptr(), &tm)
    };
    buf.truncate(n);
    String::from_utf8_lossy(&buf).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_every_minute_unless_seconds_show() {
        assert!(until_next_change("%H:%M") <= Duration::from_millis(60_005));
        assert!(until_next_change("%H:%M:%S") <= Duration::from_millis(1_005));
        assert_eq!(format("x%%y"), "x%y");
    }
}
