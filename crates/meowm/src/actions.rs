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
        let monitor_before = self.meow.layout.active_monitor().map(|m| m.name.clone());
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
                match split_command_line(&self.meow.config.general.terminal_command()) {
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
            Action::ColumnWidth(a) => layout.adjust_column_width(a),
            Action::FocusMonitor(meowm_ipc::MonitorTarget::Dir(d)) => layout.focus_monitor(d),
            Action::FocusMonitor(meowm_ipc::MonitorTarget::Name(n)) => {
                if !layout.focus_monitor_named(&n) {
                    warn!("focus-monitor: no monitor named `{n}`");
                }
            }
            Action::MoveToMonitor(d) => layout.move_to_monitor(d),
            Action::MoveWorkspaceToMonitor(d) => layout.move_workspace_to_monitor(d),
            Action::Screenshot(t, d) => {
                self.screenshot(t, d);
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
            Action::NightLight(mode) => {
                self.night_light_action(mode);
                return;
            }
            Action::Suspend => {
                self.meow.services.suspend();
                return;
            }
            Action::Shell(a) => {
                self.shell_action(a);
                return;
            }
            Action::Overview(t) => {
                self.overview_action(t);
                return;
            }
        }
        self.layout_changed();
        self.warp_to_active_monitor(monitor_before);
    }

    /// After a binding focused another monitor, puts the pointer on it: on
    /// the focused window's center, or the monitor's.
    fn warp_to_active_monitor(&mut self, before: Option<String>) {
        if !self.meow.config.general.warp_pointer {
            return;
        }
        let Some(mon) = self.meow.layout.active_monitor() else {
            return;
        };
        if before.as_deref() == Some(mon.name.as_str()) {
            return;
        }
        let pointer = self.meow.seat.get_pointer().expect("seat has a pointer");
        if pointer.is_grabbed() || mon.geometry.to_f64().contains(pointer.current_location()) {
            return;
        }
        let ws = mon.active_workspace();
        let area = ws
            .focused()
            .and_then(|w| ws.tiles().find(|t| &t.window == w))
            .map_or(mon.geometry, |t| t.geometry);
        let center = area.to_f64().loc + area.size.to_f64().downscale(2.0).to_point();
        let time = self.meow.start_time.elapsed().as_millis() as u32;
        self.pointer_moved(center, time);
    }
}
