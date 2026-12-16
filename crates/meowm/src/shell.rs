//! Supervising meowm-shell (the bar): started with meowm, restarted when
//! it exits (backing off if it keeps crashing), stopped or restarted when
//! `[shell]` changes.

use std::{
    fs::{File, OpenOptions},
    io,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use smithay::reexports::calloop::{
    RegistrationToken,
    channel::{self, Channel},
    timer::{TimeoutAction, Timer},
};
use tracing::{info, warn};

use crate::state::State;

pub struct Shell {
    /// The running shell's process id.
    pid: Option<u32>,
    /// Bumped per start; exits of older runs are ignored.
    run: u64,
    started: Option<Instant>,
    /// The next restart's delay; doubles while it keeps crashing.
    backoff: Duration,
    restart: Option<RegistrationToken>,
    /// Which run exited, and how, if not cleanly.
    exited: channel::Sender<(u64, Option<String>)>,
    /// The program and settings it was started with.
    running: Option<(PathBuf, meowm_config::shell::Shell)>,
    /// The log file was cleared this session.
    log_started: bool,
}

const MIN_BACKOFF: Duration = Duration::from_millis(500);
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// Running at least this long counts as healthy: the backoff resets.
const HEALTHY: Duration = Duration::from_secs(20);

impl Shell {
    pub fn new(handle: &smithay::reexports::calloop::LoopHandle<'static, State>) -> Self {
        type Exit = (u64, Option<String>);
        let (exited, channel): (channel::Sender<Exit>, Channel<Exit>) = channel::channel();
        let _ = handle.insert_source(channel, |event, _, state| {
            if let channel::Event::Msg((run, status)) = event {
                state.shell_exited(run, status);
            }
        });
        Self {
            pid: None,
            run: 0,
            started: None,
            backoff: MIN_BACKOFF,
            restart: None,
            exited,
            running: None,
            log_started: false,
        }
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        if let Some(pid) = self.pid.take() {
            // SAFETY: plain kill(2) on our own child.
            unsafe { libc::kill(pid as i32, libc::SIGTERM) };
        }
    }
}

/// Where the program is: a bare name next to the meowm binary first (so a
/// build tree or Nix package runs its own shell), then in `PATH`.
fn resolve(path: &str) -> PathBuf {
    if path.contains('/') {
        return meowm_config::expand_home(path);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let candidate = dir.join(path);
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from(path)
}

impl State {
    /// Starts, stops or restarts the shell to match `[shell]`. Call at
    /// startup and after config reloads.
    pub fn apply_shell_config(&mut self) {
        let cfg = self.meow.config.shell.clone();
        let wanted = cfg.enable.then(|| (resolve(&cfg.path), cfg.clone()));
        let shell = &mut self.meow.shell;
        let same_program = match (&shell.running, &wanted) {
            (Some((p, _)), Some((q, _))) => p == q,
            (None, None) => true,
            _ => false,
        };
        if same_program && shell.pid.is_some() {
            // Settings it reads itself: it reloads them on the config event.
            shell.running = wanted;
            return;
        }
        self.stop_shell();
        if wanted.is_some() {
            self.meow.shell.backoff = MIN_BACKOFF;
            self.start_shell();
        }
    }

    fn stop_shell(&mut self) {
        let shell = &mut self.meow.shell;
        if let Some(t) = shell.restart.take() {
            self.meow.loop_handle.remove(t);
        }
        let shell = &mut self.meow.shell;
        shell.running = None;
        // Its exit (from the old run) will be ignored.
        shell.run += 1;
        if let Some(pid) = shell.pid.take() {
            info!("stopping meowm-shell");
            // SAFETY: plain kill(2) on our own child.
            unsafe { libc::kill(pid as i32, libc::SIGTERM) };
        }
    }

    fn start_shell(&mut self) {
        let cfg = self.meow.config.shell.clone();
        if !cfg.enable {
            return;
        }
        let program = resolve(&cfg.path);
        let mut cmd = Command::new(&program);
        cmd.stdin(Stdio::null())
            .env("WAYLAND_DISPLAY", &self.meow.socket_name)
            .env("MEOWM_CONFIG", &self.meow.config_path)
            .env("XDG_SESSION_TYPE", "wayland")
            .env("XDG_CURRENT_DESKTOP", "meowm")
            .envs(&self.meow.config.environment);
        if let Some(ipc) = &self.meow.ipc {
            cmd.env("MEOWM_SOCKET", ipc.path());
        }
        if let Some(x) = &self.meow.xwayland {
            cmd.env("DISPLAY", format!(":{}", x.display));
        }
        // On a TTY nobody sees stderr: the shell logs next to meowm.log.
        if !self.meow.nested
            && let Some(log) = self.shell_log()
            && let Ok(err) = log.try_clone()
        {
            cmd.stdout(log).stderr(err);
        }
        // SAFETY: sigprocmask and prctl are async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                // meowm blocks the signals it handles; the shell must not
                // inherit that.
                let mut none: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&mut none);
                libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
                // Don't outlive meowm.
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let shell = &mut self.meow.shell;
        shell.run += 1;
        let run = shell.run;
        match cmd.spawn() {
            Ok(mut child) => {
                info!("started {} (pid {})", program.display(), child.id());
                shell.pid = Some(child.id());
                shell.started = Some(Instant::now());
                shell.running = Some((program, cfg));
                let exited = shell.exited.clone();
                let waiter =
                    std::thread::Builder::new()
                        .name("shell-wait".into())
                        .spawn(move || {
                            let status = match child.wait() {
                                Ok(s) if s.success() => None,
                                Ok(s) => Some(s.to_string()),
                                Err(e) => Some(e.to_string()),
                            };
                            let _ = exited.send((run, status));
                        });
                if let Err(err) = waiter {
                    warn!("cannot watch meowm-shell: {err}");
                }
            }
            Err(err) => {
                warn!("cannot start {}: {err}", program.display());
                shell.running = Some((program, cfg));
                self.schedule_shell_restart();
            }
        }
    }

    fn shell_exited(&mut self, run: u64, status: Option<String>) {
        let shell = &mut self.meow.shell;
        if run != shell.run {
            // Stopped on purpose.
            return;
        }
        match status {
            Some(s) => warn!("meowm-shell exited: {s}"),
            None => info!("meowm-shell exited"),
        }
        shell.pid = None;
        if shell.started.is_some_and(|t| t.elapsed() >= HEALTHY) {
            shell.backoff = MIN_BACKOFF;
        }
        self.schedule_shell_restart();
    }

    fn schedule_shell_restart(&mut self) {
        if !self.meow.config.shell.enable {
            return;
        }
        let shell = &mut self.meow.shell;
        let delay = shell.backoff;
        shell.backoff = (shell.backoff * 2).min(MAX_BACKOFF);
        info!("restarting meowm-shell in {:.1} s", delay.as_secs_f32());
        if let Some(t) = shell.restart.take() {
            self.meow.loop_handle.remove(t);
        }
        self.meow.shell.restart = self
            .meow
            .loop_handle
            .insert_source(Timer::from_duration(delay), |_, _, state| {
                state.meow.shell.restart = None;
                if state.meow.shell.pid.is_none() {
                    state.start_shell();
                }
                TimeoutAction::Drop
            })
            .ok();
    }

    /// `meowm-shell.log` beside meowm.log: cleared at the first start,
    /// appended to on restarts.
    fn shell_log(&mut self) -> Option<File> {
        let dir = std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?
            .join("meowm");
        std::fs::create_dir_all(&dir).ok()?;
        let first = !self.meow.shell.log_started;
        self.meow.shell.log_started = true;
        OpenOptions::new()
            .create(true)
            .write(true)
            .append(!first)
            .truncate(first)
            .open(dir.join("meowm-shell.log"))
            .ok()
    }
}
