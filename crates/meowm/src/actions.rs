//! What each [`Action`] does.

use meowm_config::Action;
use meowm_ipc::split_command_line;
use tracing::{info, warn};

use crate::{spawn::spawn, state::State};

impl State {
    pub fn do_action(&mut self, action: Action) {
        // A binding means the user is back to managing windows: a panel
        // they clicked into gives the keyboard back.
        self.meow.layer_focus = None;
        let layout = &mut self.meow.layout;
        match action {
            Action::None => return,
            Action::Spawn(argv) => {
                spawn(argv, &self.meow);
                return;
            }
            Action::SpawnSh(cmd) => {
                spawn(vec!["sh".into(), "-c".into(), cmd], &self.meow);
                return;
            }
            Action::SpawnTerminal => {
                match split_command_line(&self.meow.config.general.terminal) {
                    Ok(argv) if !argv.is_empty() => spawn(argv, &self.meow),
                    _ => warn!("general.terminal is not a valid command line"),
                }
                return;
            }
            Action::Close => {
                if let Some(toplevel) = layout.focused().and_then(|w| w.toplevel().cloned()) {
                    toplevel.send_close();
                }
                return;
            }
            Action::Quit => {
                info!("quitting");
                self.meow.loop_signal.stop();
                return;
            }
            Action::ReloadConfig => {
                self.reload_config(true);
                return;
            }
            Action::Focus(t) => layout.focus(t),
            Action::Move(t) => layout.move_focused(t),
            Action::SwapMaster => layout.swap_master(),
            Action::Workspace(t) => layout.switch_workspace(t),
            Action::MoveToWorkspace(t) => layout.move_to_workspace(t),
            Action::ToggleFloating => layout.toggle_floating(),
            Action::ToggleFullscreen => layout.toggle_fullscreen(),
            Action::Layout(t) => layout.set_layout(t),
            Action::MasterRatio(a) => layout.adjust_master_ratio(a),
            Action::MasterCount(a) => layout.adjust_master_count(a),
            Action::FocusMonitor(meowm_ipc::MonitorTarget::Dir(d)) => layout.focus_monitor(d),
            Action::FocusMonitor(meowm_ipc::MonitorTarget::Name(n)) => {
                if !layout.focus_monitor_named(&n) {
                    warn!("focus-monitor: no monitor named `{n}`");
                }
            }
            Action::MoveToMonitor(d) => layout.move_to_monitor(d),
            Action::MoveWorkspaceToMonitor(d) => layout.move_workspace_to_monitor(d),
            Action::Screenshot(t) => {
                self.screenshot(t);
                return;
            }
            Action::Volume(a) => {
                self.meow.services.volume(a);
                return;
            }
            Action::Mute => {
                self.meow.services.mute();
                return;
            }
            Action::MicMute => {
                self.meow.services.mic_mute();
                return;
            }
            Action::Media(c) => {
                self.meow.services.media(c);
                return;
            }
            Action::Brightness(a) => {
                self.meow.services.brightness(a);
                return;
            }
            Action::Lock => {
                self.lock();
                return;
            }
            Action::PowerOffMonitors => {
                self.power_off_monitors();
                return;
            }
            Action::Suspend => {
                self.meow.services.suspend();
                return;
            }
        }
        self.layout_changed();
    }
}
