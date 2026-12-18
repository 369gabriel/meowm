//! The clock module's timer. The text itself comes from
//! [`meowm_ui::time`], shared with the lock screen.

use std::time::Duration;

pub use meowm_ui::time::{format, format_at, until_next_change};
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
