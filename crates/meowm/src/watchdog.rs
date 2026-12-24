//! Notices when meowm's main loop stops turning.
//!
//! With a game running on a Radeon 680M, everything has frozen at once:
//! both monitors, the cursor, Caps Lock's light, with nothing in any log.
//! That is either meowm stuck or the whole machine stuck, and the logs
//! couldn't tell which. A thread of its own watches a timer on the main
//! loop. When the timer stops firing it writes down what the main thread
//! is blocked in, as the kernel reports it, makes sure that line reaches
//! the disk, and aborts. The core dump then shows where meowm was stuck,
//! and the session ends instead of leaving a frozen screen. If the whole
//! machine is stuck, the thread never gets to write anything, which tells
//! that apart.

use std::{
    fs::File,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use smithay::reexports::calloop::{
    LoopHandle,
    timer::{TimeoutAction, Timer},
};
use tracing::{error, warn};

use crate::state::State;

/// How often the main loop shows it's alive.
const BEAT: Duration = Duration::from_millis(500);
/// How long it may go quiet before meowm gives up on itself. Far longer
/// than anything meowm does on purpose (a modeset, encoding a screenshot),
/// so this only catches a real hang.
const STUCK_AFTER: Duration = Duration::from_secs(10);

/// A second handle on meowm's log file, to flush it to the disk before
/// aborting: after a freeze the computer usually gets powered off, which
/// loses whatever was still waiting in memory.
static LOG_FILE: OnceLock<File> = OnceLock::new();

pub fn set_log_file(file: File) {
    let _ = LOG_FILE.set(file);
}

pub fn start(handle: &LoopHandle<'static, State>) {
    let epoch = Instant::now();
    let last_beat = Arc::new(AtomicU64::new(0));

    let beat = last_beat.clone();
    let inserted = handle.insert_source(Timer::from_duration(BEAT), move |_, _, _| {
        beat.store(millis_since(epoch), Ordering::Relaxed);
        TimeoutAction::ToDuration(BEAT)
    });
    if let Err(err) = inserted {
        warn!("no watchdog: {err}");
        return;
    }

    // SAFETY: gettid has no preconditions.
    let main_tid = unsafe { libc::gettid() };
    let spawned = std::thread::Builder::new()
        .name("watchdog".into())
        .spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let quiet = millis_since(epoch).saturating_sub(last_beat.load(Ordering::Relaxed));
                if quiet >= STUCK_AFTER.as_millis() as u64 {
                    give_up(main_tid, quiet);
                }
            }
        });
    if let Err(err) = spawned {
        warn!("no watchdog: {err}");
    }
}

fn give_up(main_tid: libc::pid_t, quiet_ms: u64) -> ! {
    let task = format!("/proc/self/task/{main_tid}");
    let read = |name: &str| {
        std::fs::read_to_string(format!("{task}/{name}"))
            .map(|s| s.trim().to_owned())
            .unwrap_or_else(|err| format!("unreadable ({err})"))
    };
    // wchan: the kernel function the thread sleeps in. syscall: its number
    // and arguments (16 is ioctl, whose first argument is the fd).
    error!(
        "the main loop has been stuck for {:.1}s; it waits in the kernel at \
         \"{}\" (state {}, syscall {}). Aborting, so the core dump shows \
         where: `coredumpctl info meowm`",
        quiet_ms as f64 / 1000.0,
        read("wchan"),
        read("stat")
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().next().map(str::to_owned))
            .unwrap_or_default(),
        read("syscall"),
    );
    if let Some(file) = LOG_FILE.get() {
        let _ = file.sync_all();
    }
    std::process::abort();
}

fn millis_since(epoch: Instant) -> u64 {
    u64::try_from(epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
}
