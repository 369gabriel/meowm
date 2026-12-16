//! Starting programs.
//!
//! Programs are double-forked so they never become zombies of the compositor
//! and keep running if it exits. The fork happens on a short-lived thread so
//! the compositor never stalls on it.

use std::{
    io,
    os::unix::process::CommandExt,
    process::{Command, Stdio},
};

use tracing::{debug, warn};

use crate::state::Meow;

pub fn spawn(argv: Vec<String>, meow: &Meow) {
    let Some((program, args)) = argv.split_first() else {
        return;
    };
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .env("WAYLAND_DISPLAY", &meow.socket_name)
        .env("XDG_SESSION_TYPE", "wayland")
        .env("XDG_CURRENT_DESKTOP", "meowm")
        .env("MEOWM_CONFIG", &meow.config_path)
        .envs(&meow.config.environment);
    if let Some(ipc) = &meow.ipc {
        cmd.env("MEOWM_SOCKET", ipc.path());
    }
    if let Some(x) = &meow.xwayland {
        cmd.env("DISPLAY", format!(":{}", x.display));
    }

    // SAFETY: only async-signal-safe calls (sigprocmask, fork, setsid, _exit)
    // run between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            // meowm blocks the signals it handles; programs must not
            // inherit that.
            let mut none: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut none);
            libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
            match libc::fork() {
                -1 => Err(io::Error::last_os_error()),
                0 => {
                    // The grandchild: detach into its own session, then exec.
                    libc::setsid();
                    Ok(())
                }
                // The intermediate child exits at once; init adopts the grandchild.
                _ => libc::_exit(0),
            }
        });
    }

    let name = program.clone();
    let result = std::thread::Builder::new()
        .name("spawn".into())
        .spawn(move || match cmd.spawn() {
            Ok(mut child) => {
                // Reaps the intermediate child, which exits immediately.
                let _ = child.wait();
                debug!("started {name}");
            }
            Err(err) => warn!("cannot start {name}: {err}"),
        });
    if let Err(err) = result {
        warn!("cannot start a spawn thread: {err}");
    }
}
