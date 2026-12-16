//! X11 apps, through xwayland-satellite, started on demand.
//!
//! meowm opens an X11 display (`:N`) itself and waits. When the first X
//! client connects, it starts `xwayland-satellite :N -listenfd ...` with the
//! listening sockets, which hands them to Xwayland; the waiting client is
//! then served. Satellite stays up from then on; if it exits (crash, kill),
//! meowm listens again. Nothing X11 runs until an X11 app is opened.

use std::{
    fs,
    io::{self, Write},
    os::{
        fd::{AsFd, AsRawFd},
        linux::net::SocketAddrExt,
        unix::{
            net::{SocketAddr, UnixListener},
            process::CommandExt,
        },
    },
    path::PathBuf,
    process::{Command, Stdio},
    sync::Arc,
};

use smithay::reexports::calloop::{
    Interest, Mode, PostAction, RegistrationToken,
    channel::{self, Channel},
    generic::Generic,
};
use tracing::{debug, info, warn};

use crate::state::State;

pub struct Xwayland {
    /// The display number: `DISPLAY=:N`.
    pub display: u32,
    /// The abstract socket and the one in /tmp/.X11-unix.
    sockets: Arc<[UnixListener; 2]>,
    watching: Vec<RegistrationToken>,
    lock_path: PathBuf,
    socket_path: PathBuf,
    /// Tells the compositor that satellite exited.
    exited: channel::Sender<()>,
}

impl Drop for Xwayland {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket_path);
        let _ = fs::remove_file(&self.lock_path);
    }
}

/// Opens a free X11 display and starts listening on it.
pub fn start(state: &mut State) {
    let cfg = &state.meow.config.xwayland;
    if !cfg.enable {
        return;
    }
    match Command::new(&cfg.path)
        .arg("--test-listenfd-support")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Ok(status) if status.success() => {}
        Ok(_) => {
            warn!(
                "{} is too old for on-demand Xwayland (no -listenfd); X11 apps won't run",
                cfg.path
            );
            return;
        }
        Err(err) => {
            info!("no X11 apps: cannot run {}: {err}", cfg.path);
            return;
        }
    }

    let Some((display, sockets, lock_path, socket_path)) = (0..33).find_map(open_display) else {
        warn!("no free X11 display: X11 apps won't run");
        return;
    };
    let (exited, channel): (channel::Sender<()>, Channel<()>) = channel::channel();
    let ok = state
        .meow
        .loop_handle
        .insert_source(channel, |event, _, state| {
            if let channel::Event::Msg(()) = event {
                debug!("xwayland-satellite exited; waiting for X11 clients again");
                watch(state);
            }
        });
    if ok.is_err() {
        return;
    }
    let n = display;
    info!("X11 apps can use DISPLAY=:{n}");
    state.meow.xwayland = Some(Xwayland {
        display,
        sockets: Arc::new(sockets),
        watching: Vec::new(),
        lock_path,
        socket_path,
        exited,
    });
    watch(state);
}

/// Claims display `n`: its lock file and both sockets.
fn open_display(n: u32) -> Option<(u32, [UnixListener; 2], PathBuf, PathBuf)> {
    let lock_path = PathBuf::from(format!("/tmp/.X{n}-lock"));
    let socket_path = PathBuf::from(format!("/tmp/.X11-unix/X{n}"));
    let mut lock = match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock_path)
    {
        Ok(f) => f,
        Err(_) if stale_lock(&lock_path) => {
            let _ = fs::remove_file(&lock_path);
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
                .ok()?
        }
        Err(_) => return None,
    };
    // The X convention: the owner's PID, right-aligned in 10 columns.
    if writeln!(lock, "{:>10}", std::process::id()).is_err() {
        let _ = fs::remove_file(&lock_path);
        return None;
    }
    let bind = || -> io::Result<[UnixListener; 2]> {
        let name = format!("/tmp/.X11-unix/X{n}");
        let abs = UnixListener::bind_addr(&SocketAddr::from_abstract_name(name.as_bytes())?)?;
        let _ = fs::create_dir_all("/tmp/.X11-unix");
        let _ = fs::remove_file(&socket_path);
        let path = UnixListener::bind(&socket_path)?;
        abs.set_nonblocking(true)?;
        path.set_nonblocking(true)?;
        Ok([abs, path])
    };
    match bind() {
        Ok(sockets) => Some((n, sockets, lock_path, socket_path)),
        Err(_) => {
            let _ = fs::remove_file(&lock_path);
            None
        }
    }
}

/// A lock file whose owner is gone.
fn stale_lock(path: &PathBuf) -> bool {
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    let Ok(pid) = text.trim().parse::<i32>() else {
        return false;
    };
    // SAFETY: kill with signal 0 only checks that the process exists.
    let alive = unsafe { libc::kill(pid, 0) } == 0
        || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
    !alive
}

/// Waits for the first X11 client on either socket.
fn watch(state: &mut State) {
    let Some(x) = &mut state.meow.xwayland else {
        return;
    };
    if !x.watching.is_empty() {
        return;
    }
    for i in 0..2 {
        let sockets = x.sockets.clone();
        let fd = match sockets[i].as_fd().try_clone_to_owned() {
            Ok(fd) => fd,
            Err(_) => continue,
        };
        let token = state.meow.loop_handle.insert_source(
            Generic::new(fd, Interest::READ, Mode::Level),
            |_, _, state| {
                start_satellite(state);
                Ok(PostAction::Continue)
            },
        );
        if let Ok(token) = token {
            x.watching.push(token);
        }
    }
}

fn start_satellite(state: &mut State) {
    let Some(x) = &mut state.meow.xwayland else {
        return;
    };
    // Satellite takes over the sockets until it exits.
    for token in x.watching.drain(..) {
        state.meow.loop_handle.remove(token);
    }
    let fds = [x.sockets[0].as_raw_fd(), x.sockets[1].as_raw_fd()];
    let mut cmd = Command::new(&state.meow.config.xwayland.path);
    cmd.arg(format!(":{}", x.display));
    for fd in fds {
        cmd.arg("-listenfd").arg(fd.to_string());
    }
    cmd.stdin(Stdio::null())
        .env("WAYLAND_DISPLAY", &state.meow.socket_name)
        .envs(&state.meow.config.environment);
    // SAFETY: fcntl and sigprocmask are async-signal-safe.
    unsafe {
        cmd.pre_exec(move || {
            let mut none: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut none);
            libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
            // Let the sockets through exec.
            for fd in fds {
                if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let exited = x.exited.clone();
    info!("an X11 app connected: starting xwayland-satellite");
    let result = std::thread::Builder::new()
        .name("xwayland".into())
        .spawn(move || match cmd.spawn() {
            Ok(mut child) => {
                let status = child.wait();
                debug!("xwayland-satellite exited: {status:?}");
                // Don't spin if it keeps dying at once.
                std::thread::sleep(std::time::Duration::from_secs(1));
                let _ = exited.send(());
            }
            Err(err) => warn!("cannot start xwayland-satellite: {err}"),
        });
    if let Err(err) = result {
        warn!("cannot start the xwayland thread: {err}");
    }
}
