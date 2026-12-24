//! meowm: a fast, minimal, dynamic-tiling Wayland compositor.

mod actions;
mod anim;
mod animations;
mod auth;
mod backend;
mod background_effect;
mod closing;
mod config_watch;
mod cursor;
mod drm_info;
mod handlers;
mod idle;
mod image_capture;
mod input;
mod ipc;
mod layout;
mod lock;
mod msg;
mod night_light;
mod osd;
mod output;
mod output_management;
mod overview;
mod picture;
mod render;
mod screencopy;
mod screenshot;
mod services;
mod shaders;
mod share;
mod shell;
mod spawn;
mod state;
mod wallpaper;
mod watchdog;
mod xwayland;

use std::{fs::File, path::PathBuf, process::ExitCode, sync::Arc};

use clap::{Parser, Subcommand, ValueEnum};
use meowm_config::{Config, DEFAULT_CONFIG};
use smithay::reexports::{calloop::EventLoop, wayland_server::Display};
use tracing::{error, info, warn};

use crate::{
    backend::{Backend, udev::UdevBackend, winit::WinitBackend},
    state::{Meow, State},
};

#[derive(Parser)]
#[command(version, about = "A fast, minimal, dynamic-tiling Wayland compositor")]
struct Cli {
    /// Config file to use instead of ~/.config/meowm/meowm.toml.
    #[arg(short, long, global = true)]
    config: Option<PathBuf>,

    /// Where to run. Default: nested if a Wayland or X11 session is running,
    /// otherwise on the TTY.
    #[arg(long, value_enum)]
    backend: Option<BackendKind>,

    /// Run as the desktop session (from a display manager): share
    /// WAYLAND_DISPLAY with systemd and D-Bus so services such as portals
    /// find meowm.
    #[arg(long)]
    session: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum BackendKind {
    /// A window inside the current Wayland or X11 session.
    Winit,
    /// Real monitors and input devices, from a TTY.
    Udev,
}

#[derive(Subcommand)]
enum Command {
    /// Check a config file for errors without starting.
    Validate {
        /// File to check; default: the usual config path.
        path: Option<PathBuf>,
    },
    /// Print the commented default config.
    DefaultConfig,
    /// List connected monitors with the names `[[output]]` accepts, and
    /// their modes.
    Outputs,
    /// Talk to the running meowm (the one in $MEOWM_SOCKET or
    /// $WAYLAND_DISPLAY).
    Msg {
        /// Print the raw JSON reply.
        #[arg(long)]
        json: bool,
        #[command(subcommand)]
        cmd: msg::MsgCommand,
    },
    /// Checks the lock screen's password with PAM: meowm runs this
    /// itself, with the password on stdin.
    #[command(hide = true)]
    AuthHelper,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Some(Command::AuthHelper) = cli.command {
        // No logging setup: it would open meowm's log file.
        return auth::helper_main();
    }
    // On a TTY nobody sees stderr while meowm runs: log to a file too.
    let log_file = (cli.command.is_none() && pick_backend(cli.backend) == BackendKind::Udev)
        .then(open_log_file)
        .flatten();
    if let Some(file) = log_file.as_ref().and_then(|(_, f)| f.try_clone().ok()) {
        watchdog::set_log_file(file);
    }
    init_logging(log_file);

    match cli.command {
        Some(Command::DefaultConfig) => {
            print!("{DEFAULT_CONFIG}");
            ExitCode::SUCCESS
        }
        Some(Command::Validate { path }) => validate(path.or(cli.config)),
        Some(Command::Msg { json, cmd }) => match msg::run(cmd, json) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("{err:#}");
                ExitCode::FAILURE
            }
        },
        Some(Command::AuthHelper) => auth::helper_main(),
        Some(Command::Outputs) => match drm_info::print_outputs() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("{err:#}");
                ExitCode::FAILURE
            }
        },
        None => match run(cli.config, pick_backend(cli.backend), cli.session) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                error!("{err:#}");
                ExitCode::FAILURE
            }
        },
    }
}

fn init_logging(file: Option<(PathBuf, File)>) {
    use tracing_subscriber::fmt::writer::{BoxMakeWriter, MakeWriterExt};

    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("meowm=info,smithay=warn"));
    let (writer, ansi, path) = match file {
        Some((path, file)) => (
            BoxMakeWriter::new(std::io::stderr.and(Arc::new(file))),
            false,
            Some(path),
        ),
        None => (
            BoxMakeWriter::new(std::io::stderr),
            std::io::IsTerminal::is_terminal(&std::io::stderr()),
            None,
        ),
    };
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer)
        .with_ansi(ansi)
        .init();
    if let Some(path) = path {
        info!("logging to {}", path.display());
    }
}

/// `$XDG_STATE_HOME/meowm/meowm.log`; the previous run's log is kept as
/// `meowm.log.old`.
fn open_log_file() -> Option<(PathBuf, File)> {
    let dir = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?
        .join("meowm");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("meowm.log");
    let _ = std::fs::rename(&path, dir.join("meowm.log.old"));
    let file = File::create(&path).ok()?;
    Some((path, file))
}

/// The backend asked for, or nested when a session is running and the TTY
/// otherwise.
fn pick_backend(asked: Option<BackendKind>) -> BackendKind {
    let in_session =
        std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some();
    asked.unwrap_or(if in_session {
        BackendKind::Winit
    } else {
        BackendKind::Udev
    })
}

fn validate(path: Option<PathBuf>) -> ExitCode {
    let path = path.unwrap_or_else(Config::default_path);
    let config = match Config::load(&path) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("{}: {}", path.display(), err.detail);
            return ExitCode::FAILURE;
        }
    };
    let (_, errors) = input::binds::BindTable::compile_checked(&config, false);
    if errors.is_empty() {
        println!("{}: ok", path.display());
        ExitCode::SUCCESS
    } else {
        for e in errors {
            eprintln!("{}: {e}", path.display());
        }
        ExitCode::FAILURE
    }
}

/// On the first start, writes the default config (every setting, with its
/// explanation) where meowm looks for it, to edit from there. Never
/// replaces a file, or a link, that is already there.
fn create_config(path: &std::path::Path) {
    use std::io::Write;
    if path.symlink_metadata().is_ok() {
        return;
    }
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
        })
        .and_then(|mut f| f.write_all(DEFAULT_CONFIG.as_bytes()));
    match written {
        Ok(()) => info!(
            "first start: wrote the default config to {}",
            path.display()
        ),
        Err(e) => warn!("cannot write the default config to {}: {e}", path.display()),
    }
}

fn run(config_path: Option<PathBuf>, kind: BackendKind, session: bool) -> anyhow::Result<()> {
    // `kill`, Ctrl+C and a closed terminal end meowm cleanly (removing its
    // sockets). Blocked here, before any thread exists, so no thread is
    // left for the signals to land on.
    let signals = calloop::signals::Signals::new(&[
        calloop::signals::Signal::SIGTERM,
        calloop::signals::Signal::SIGINT,
        calloop::signals::Signal::SIGHUP,
    ])?;
    let config_path = config_path.unwrap_or_else(|| {
        let path = Config::default_path();
        create_config(&path);
        path
    });
    // File watch events carry absolute paths.
    let config_path = std::path::absolute(&config_path).unwrap_or(config_path);
    let config_text = std::fs::read_to_string(&config_path).ok();
    let mut config_error = None;
    let config = match config_watch::load(&config_path) {
        Ok(c) => {
            if config_text.is_none() {
                info!("no config at {}; using the defaults", config_path.display());
            }
            c
        }
        Err(err) => {
            warn!("config has errors, using the defaults:\n{}", err.detail);
            config_error = Some(err);
            Config::default()
        }
    };

    let nested = kind == BackendKind::Winit;

    let mut event_loop: EventLoop<'static, State> = EventLoop::try_new()?;
    let display: Display<State> = Display::new()?;
    let mut meow = Meow::new(
        &event_loop,
        display,
        config,
        config_path.clone(),
        nested,
        "seat0",
    )?;
    meow.config_text = config_text;

    let mut state = match kind {
        BackendKind::Winit => {
            let backend = Backend::Winit(Box::new(WinitBackend::init(&event_loop, &mut meow)?));
            State { backend, meow }
        }
        BackendKind::Udev => {
            let backend = Backend::Udev(Box::new(UdevBackend::init(&event_loop)?));
            let mut state = State { backend, meow };
            backend::udev::start(&mut state)?;
            state
        }
    };

    if let Some(err) = &config_error {
        state.meow.services.config_problem(Some(err));
    }
    let _watcher = config_watch::watch(&config_path, &state.meow.loop_handle);
    state
        .meow
        .loop_handle
        .insert_source(signals, |event, _, state| {
            info!("got {:?}, quitting", event.signal());
            state.meow.loop_signal.stop();
        })
        .map_err(|e| anyhow::anyhow!("cannot listen for signals: {e}"))?;
    if let Err(err) = ipc::start(&mut state.meow) {
        warn!("no IPC (meowm msg won't work): {err}");
    }

    xwayland::start(&mut state);
    info!(
        "WAYLAND_DISPLAY={} (start apps with this to put them in meowm)",
        state.meow.socket_name.to_string_lossy()
    );
    if session {
        // Services started by systemd or D-Bus (portals, notification
        // daemons) need to know where the session is. Portals already
        // running (from an earlier session) restart to use meowm's: the
        // wlr one serves screen sharing and must reach this display.
        spawn::spawn(
            vec![
                "sh".into(),
                "-c".into(),
                "dbus-update-activation-environment --systemd WAYLAND_DISPLAY DISPLAY \
                 XDG_CURRENT_DESKTOP XDG_SESSION_TYPE; \
                 systemctl --user stop xdg-desktop-portal-wlr.service 2>/dev/null; \
                 systemctl --user try-restart xdg-desktop-portal.service 2>/dev/null; true"
                    .into(),
            ],
            &state.meow,
        );
    }
    state.apply_idle_config();
    state.apply_night_light_config(false);
    state.cursor_woke();
    state.apply_shell_config();
    for cmd in state.meow.config.general.autostart.clone() {
        spawn::spawn(vec!["sh".into(), "-c".into(), cmd], &state.meow);
    }

    if kind == BackendKind::Udev {
        watchdog::start(&event_loop.handle());
    }
    event_loop.run(None, &mut state, |state| state.refresh_and_flush())?;
    // The monitors keep their gamma tables after meowm exits.
    backend::reset_night_light(&mut state);
    info!("bye");
    Ok(())
}

#[cfg(test)]
mod first_start {
    use super::*;

    #[test]
    fn writes_the_default_config_once() {
        let dir = std::env::temp_dir().join(format!("meowm-first-start-{}", std::process::id()));
        let path = dir.join("meowm").join("meowm.toml");
        create_config(&path);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), DEFAULT_CONFIG);
        // Edited later: a second start leaves it alone.
        std::fs::write(&path, "# mine\n").unwrap();
        create_config(&path);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# mine\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
