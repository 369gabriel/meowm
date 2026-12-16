//! The system services the shell shows and controls: power (UPower, power
//! profiles, logind), network, Bluetooth, the tray and notifications over
//! D-Bus, on one thread with a small async executor; audio (libpulse) and
//! the installed apps on their own. State comes back to the UI as [`Update`]s (whole snapshots, never
//! diffs), and the UI sends [`Command`]s. The UI never waits on either.

pub mod apps;
pub mod audio;
pub mod bluetooth;
pub mod icons;
pub mod network;
pub mod notifications;
pub mod portal;
pub mod power;
pub mod thumbnails;
pub mod tray;

use std::{sync::Arc, thread};

use smithay_client_toolkit::reexports::calloop::{
    LoopHandle,
    channel::{self, Sender},
};
use tracing::{info, warn};

use crate::App;

/// State from a service.
#[derive(Debug, Clone)]
pub enum Update {
    /// `None`: no battery (a desktop) or no UPower.
    Battery(Option<power::Battery>),
    /// `None`: no power-profiles daemon.
    Profiles(Option<power::Profiles>),
    /// A picture's thumbnail; `None`: it isn't one after all.
    Thumbnail(std::path::PathBuf, Option<meowm_ui::Image>),
    /// Why switching profiles didn't work, until it does.
    ProfileNote(Option<String>),
    /// `None`: the battery's charge can't be limited.
    ChargeLimit(Option<power::ChargeLimit>),
    Power(power::Capabilities),
    /// `None`: no sound server (yet).
    Audio(Option<audio::Audio>),
    /// `None`: no NetworkManager.
    Network(Option<network::Network>),
    /// NetworkManager wants a Wi-Fi password (`None`: not anymore).
    Prompt(Option<network::Prompt>),
    /// `None`: no BlueZ, or no adapter.
    Bluetooth(Option<bluetooth::Bluetooth>),
    /// BlueZ asks about pairing (`None`: not anymore).
    BtPrompt(Option<bluetooth::BtPrompt>),
    /// The tray's icons, in order.
    Tray(Vec<tray::TrayItem>),
    /// The layout of the open tray menu (`None`: it can't be read).
    TrayMenu {
        key: String,
        menu: Option<tray::MenuItem>,
    },
    /// A new notification, or one replacing another with its ID.
    Notification(Box<notifications::Notification>),
    /// Its app closed it.
    NotificationClosed(u32),
    /// The installed apps, by name.
    Apps(Arc<Vec<apps::DesktopApp>>),
    /// The folder picked to add to the wallpaper picker (`None`:
    /// cancelled), or why there's no folder picker.
    WallpaperFolder(Result<Option<std::path::PathBuf>, String>),
}

/// Something for a service to do.
#[derive(Debug, Clone)]
pub enum Command {
    SetProfile(String),
    ChargeLimit(bool),
    Power(power::Action),
    Audio(audio::AudioCommand),
    Net(network::NetCommand),
    Bt(bluetooth::BtCommand),
    Tray(tray::TrayCommand),
    Notif(notifications::NotifCommand),
    Apps(apps::AppsRequest),
    /// Opens the portal's folder picker, for the wallpapers.
    PickWallpaperFolder,
}

/// Where services send updates.
#[derive(Clone)]
pub struct Updates(Sender<Update>);

impl Updates {
    pub fn send(&self, update: Update) {
        // Fails only when the shell is exiting.
        let _ = self.0.send(update);
    }
}

pub struct Services {
    pub thumbnails: thumbnails::Thumbnails,
    commands: async_channel::Sender<Command>,
    audio: Option<audio::AudioHandle>,
    apps: Option<apps::AppsHandle>,
}

impl Services {
    /// `agents`: answer NetworkManager's password requests, and BlueZ's
    /// pairing questions.
    pub fn start(handle: &LoopHandle<'static, App>, agents: Agents) -> Self {
        let (updates, channel) = channel::channel::<Update>();
        if let Err(err) = handle.insert_source(channel, |event, _, app| {
            if let channel::Event::Msg(update) = event {
                app.on_update(update);
            }
        }) {
            warn!("cannot listen for service updates: {err}");
        }
        let (commands, rx) = async_channel::unbounded();
        let updates = Updates(updates);
        let audio = audio::start(updates.clone());
        let apps = apps::start(updates.clone());
        let thumbnails = thumbnails::Thumbnails::start(updates.clone());
        let spawned = thread::Builder::new()
            .name("dbus".into())
            .spawn(move || run(updates, rx, agents));
        if let Err(err) = spawned {
            warn!("cannot start the D-Bus thread: {err}");
        }
        Self {
            thumbnails,
            commands,
            audio,
            apps,
        }
    }

    pub fn send(&self, command: Command) {
        if let Command::Audio(c) = command {
            if let Some(a) = &self.audio {
                a.send(c);
            }
            return;
        }
        if let Command::Apps(r) = command {
            if let Some(a) = &self.apps {
                a.send(r);
            }
            return;
        }
        if self.commands.try_send(command).is_err() {
            warn!("the D-Bus thread is gone");
        }
    }
}

/// Which agents to register (and whether to be the notification daemon).
#[derive(Debug, Clone, Copy)]
pub struct Agents {
    pub network: bool,
    pub bluetooth: bool,
    pub notifications: bool,
}

fn run(updates: Updates, commands: async_channel::Receiver<Command>, agents: Agents) {
    let ex = async_executor::LocalExecutor::new();
    async_io::block_on(ex.run(async {
        let tray_state = tray::TrayState::default();
        let notif_state = notifications::NotifState::default();
        let session = match zbus::Connection::session().await {
            Ok(c) => {
                if agents.notifications {
                    notifications::serve(&c, notif_state.clone(), updates.clone()).await;
                }
                ex.spawn(tray::run(c.clone(), tray_state.clone(), updates.clone()))
                    .detach();
                Some(c)
            }
            Err(err) => {
                warn!("no session bus ({err}): no tray or notifications");
                None
            }
        };
        let system = match zbus::Connection::system().await {
            Ok(c) => Some(c),
            Err(err) => {
                warn!("no system bus ({err}): no battery, network or Bluetooth");
                None
            }
        };
        let agent = network::AgentState::default();
        let bt = bluetooth::BtState::default();
        if let Some(system) = &system {
            start_system(&ex, system, &updates, agents, &agent, &bt).await;
        }

        while let Ok(command) = commands.recv().await {
            let system = system.clone();
            let session = session.clone();
            let agent = agent.clone();
            let bt = bt.clone();
            let tray_state = tray_state.clone();
            let notif_state = notif_state.clone();
            let updates = updates.clone();
            // Each command runs on its own, so a slow one (connecting to a
            // network) doesn't hold up the others.
            ex.spawn(async move {
                let result = match (command, &system, &session) {
                    (Command::Tray(c), _, Some(session)) => {
                        tray::command(session, &tray_state, &updates, c).await
                    }
                    (Command::Notif(c), _, Some(session)) => {
                        notifications::command(session, &notif_state, c).await
                    }
                    (Command::PickWallpaperFolder, _, session) => {
                        let picked = match session {
                            Some(s) => portal::pick_folder(s, "Add a wallpaper folder").await,
                            None => Err("no session bus, so no folder picker".into()),
                        };
                        updates.send(Update::WallpaperFolder(picked));
                        Ok(())
                    }
                    (Command::Tray(_) | Command::Notif(_), _, None)
                    | (Command::Audio(_) | Command::Apps(_), _, _) => Ok(()),
                    (_, None, _) => Ok(()),
                    (Command::SetProfile(p), Some(system), _) => {
                        power::set_profile(system, &p, &updates).await
                    }
                    (Command::ChargeLimit(on), Some(system), _) => {
                        power::set_charge_limit(system, on).await
                    }
                    (Command::Power(a), Some(system), _) => power::act(system, a).await,
                    (Command::Net(c), Some(system), _) => network::command(system, &agent, c).await,
                    (Command::Bt(c), Some(system), _) => bluetooth::command(system, &bt, c).await,
                };
                if let Err(err) = result {
                    warn!("{err}");
                }
            })
            .detach();
        }
    }));
}

/// Starts watching the system bus's services, and the agents.
async fn start_system(
    ex: &async_executor::LocalExecutor<'_>,
    system: &zbus::Connection,
    updates: &Updates,
    agents: Agents,
    agent: &network::AgentState,
    bt: &bluetooth::BtState,
) {
    {
        info!("connected to the system bus");
        let system = system.clone();
        let updates = updates.clone();
        ex.spawn(power::watch_battery(system.clone(), updates.clone()))
            .detach();
        ex.spawn(power::watch_profiles(system.clone(), updates.clone()))
            .detach();
        ex.spawn(power::watch_charge_limit(system.clone(), updates.clone()))
            .detach();
        ex.spawn(power::capabilities(system.clone(), updates.clone()))
            .detach();
        ex.spawn(network::watch(system.clone(), updates.clone()))
            .detach();
        if agents.network {
            network::register_agent(&system, agent.clone(), updates.clone()).await;
        }
        ex.spawn(bluetooth::watch(
            system.clone(),
            bt.clone(),
            updates.clone(),
        ))
        .detach();
        if agents.bluetooth {
            bluetooth::register_agent(&system, bt.clone(), updates.clone()).await;
        }
    }
}
