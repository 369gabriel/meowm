//! What each [`Action`] does.

use meowm_config::Action;
use meowm_ipc::split_command_line;
use smithay::{
    desktop::Window,
    utils::{Logical, Point},
};
use tracing::{info, warn};

use crate::{
    layout::{Layout, LayoutElement},
    spawn::spawn,
    state::State,
};

/// Active monitor, workspace and focused window before a layout change, used
/// to tell whether focus moved and the pointer should follow it.
pub(crate) struct FocusBefore {
    monitor: Option<String>,
    workspace: Option<usize>,
    window: Option<Window>,
}

impl State {
    pub fn do_action(&mut self, action: Action) {
        // A binding means the user is back to managing windows: a panel
        // they clicked into gives the keyboard back.
        self.meow.layer_focus = None;
        let before = self.focus_before();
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
        self.warp_to_focus(before);
    }

    pub(crate) fn focus_before(&self) -> FocusBefore {
        let mon = self.meow.layout.active_monitor();
        FocusBefore {
            monitor: mon.map(|m| m.name.clone()),
            workspace: mon.map(|m| m.active_index()),
            window: self.meow.layout.focused().cloned(),
        }
    }

    /// Moves the pointer to the focused window's center after focus changed
    /// (not by the pointer itself, and not when switching workspaces on the
    /// same monitor), or to the active monitor's center when switching to an
    /// empty monitor. Returns whether the pointer moved.
    pub(crate) fn warp_to_focus(&mut self, before: FocusBefore) -> bool {
        if !self.meow.config.general.warp_pointer
            || self.meow.is_locked()
            || self.meow.overview_open
            || self.meow.region_picker.is_some()
            || self.meow.share_picker.is_some()
            || self.meow.layer_keyboard_focus().is_some()
        {
            return false;
        }
        let pointer = self.meow.seat.get_pointer().expect("seat has a pointer");
        if pointer.is_grabbed() {
            return false;
        }
        let Some(center) = warp_target(
            &self.meow.layout,
            before.monitor.as_deref(),
            before.workspace,
            before.window.as_ref(),
            pointer.current_location(),
        ) else {
            return false;
        };
        self.warp_pointer(center);
        true
    }
}

/// Where the pointer should jump after a focus change, if anywhere: the
/// center of the newly focused window (clipped to its monitor) when focus
/// changed on the same workspace or onto another monitor, or the center of
/// the newly focused monitor when it has no windows and the pointer isn't on
/// it yet. Switching workspaces on the same monitor never warps.
fn warp_target<W: LayoutElement>(
    layout: &Layout<W>,
    before_monitor: Option<&str>,
    before_workspace: Option<usize>,
    before_focus: Option<&W>,
    pointer: Point<f64, Logical>,
) -> Option<Point<f64, Logical>> {
    let mon = layout.active_monitor()?;
    let monitor_changed = before_monitor != Some(mon.name.as_str());
    let workspace_changed = before_workspace != Some(mon.active_index());
    let ws = mon.active_workspace();
    let focused = ws.focused();
    let focus_changed = before_focus != focused;

    let area = match focused {
        Some(w) if monitor_changed || (focus_changed && !workspace_changed) => ws
            .tile(w)
            .and_then(|t| t.geometry.intersection(mon.geometry))
            .unwrap_or(mon.geometry),
        None if monitor_changed && !mon.geometry.to_f64().contains(pointer) => mon.geometry,
        _ => return None,
    };
    Some(area.to_f64().loc + area.size.to_f64().downscale(2.0).to_point())
}

#[cfg(test)]
mod tests {
    use meowm_ipc::{Direction, FocusTarget, LayoutKind, LayoutTarget, WorkspaceTarget};
    use smithay::utils::{Logical, Point, Size};

    use super::warp_target;
    use crate::layout::{AddOptions, Layout, LayoutElement, Options, Rect};

    #[derive(Debug, Clone, Copy, PartialEq)]
    struct Win(u32);

    impl LayoutElement for Win {
        fn floating_size_hint(&self) -> Size<i32, Logical> {
            (400, 300).into()
        }
    }

    fn opts() -> Options {
        Options {
            default_kind: LayoutKind::MasterStack,
            master_ratio: 0.5,
            master_count: 1,
            gap_inner: 0,
            gap_outer: 0,
            border: 0,
            smart_gaps: false,
            dynamic: false,
            ..Options::default()
        }
    }

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect::new((x, y).into(), (w, h).into())
    }

    fn add(l: &mut Layout<Win>, id: u32) {
        l.add_window(
            Win(id),
            AddOptions {
                focus: true,
                ..Default::default()
            },
        );
    }

    fn snapshot(l: &Layout<Win>) -> (Option<String>, Option<usize>, Option<Win>) {
        let mon = l.active_monitor();
        (
            mon.map(|m| m.name.clone()),
            mon.map(|m| m.active_index()),
            l.focused().cloned(),
        )
    }

    #[test]
    fn warps_to_focused_window_on_same_monitor() {
        let mut l = Layout::new(opts());
        l.add_monitor("A", "A", rect(0, 0, 1000, 800));
        add(&mut l, 1);
        add(&mut l, 2);
        // Win(2) is focused on the right half [500..1000, 0..800].
        let (mon, ws, focus) = snapshot(&l);
        l.focus(FocusTarget::Dir(Direction::Left));
        assert_eq!(
            warp_target(
                &l,
                mon.as_deref(),
                ws,
                focus.as_ref(),
                (750.0, 400.0).into()
            ),
            Some((250.0, 400.0).into()),
            "focusing the left window jumps to its center"
        );

        // Focusing left again at the edge doesn't change focus or warp.
        let (mon, ws, focus) = snapshot(&l);
        l.focus(FocusTarget::Dir(Direction::Left));
        assert_eq!(
            warp_target(
                &l,
                mon.as_deref(),
                ws,
                focus.as_ref(),
                (250.0, 400.0).into()
            ),
            None
        );
    }

    #[test]
    fn warps_across_monitors_and_onto_empty_monitor() {
        let mut l = Layout::new(opts());
        l.add_monitor("A", "A", rect(0, 0, 1000, 800));
        l.add_monitor("B", "B", rect(1000, 0, 1000, 800));
        add(&mut l, 1);

        // Focus empty monitor B.
        let (mon, ws, focus) = snapshot(&l);
        l.focus(FocusTarget::Dir(Direction::Right));
        assert_eq!(
            warp_target(
                &l,
                mon.as_deref(),
                ws,
                focus.as_ref(),
                (500.0, 400.0).into()
            ),
            Some((1500.0, 400.0).into()),
            "empty monitor warps to the monitor's center"
        );
        assert_eq!(
            warp_target(
                &l,
                mon.as_deref(),
                ws,
                focus.as_ref(),
                (1200.0, 100.0).into()
            ),
            None,
            "pointer already on the empty monitor doesn't jump"
        );

        // Open a window on B, then jump back to A's window.
        add(&mut l, 2);
        let (mon, ws, focus) = snapshot(&l);
        l.focus(FocusTarget::Dir(Direction::Left));
        assert_eq!(
            warp_target(
                &l,
                mon.as_deref(),
                ws,
                focus.as_ref(),
                (1500.0, 400.0).into()
            ),
            Some((500.0, 400.0).into())
        );

        // Move window to monitor B: focus stays Win(1), monitor changes.
        let (mon, ws, focus) = snapshot(&l);
        l.move_to_monitor(Direction::Right);
        // Win(2) is master on B [1000..1500], Win(1) is stack [1500..2000].
        assert_eq!(
            warp_target(
                &l,
                mon.as_deref(),
                ws,
                focus.as_ref(),
                (500.0, 400.0).into()
            ),
            Some((1750.0, 400.0).into())
        );
    }

    #[test]
    fn workspace_switch_on_same_monitor_does_not_warp() {
        let mut o = opts();
        o.pins = vec![(4, "B".into())];
        let mut l = Layout::new(o);
        l.add_monitor("A", "A", rect(0, 0, 1000, 800));
        l.add_monitor("B", "B", rect(1000, 0, 1000, 800));
        add(&mut l, 1);
        l.switch_workspace(WorkspaceTarget::Index(2));
        add(&mut l, 2);
        add(&mut l, 3); // focused on right half [500..1000]

        // Switch to ws 1 on the same monitor: pointer stays put.
        let (mon, ws, focus) = snapshot(&l);
        l.switch_workspace(WorkspaceTarget::Index(1));
        assert_eq!(
            warp_target(
                &l,
                mon.as_deref(),
                ws,
                focus.as_ref(),
                (750.0, 400.0).into()
            ),
            None
        );

        // Switch to empty ws 3 on the same monitor: pointer stays put.
        let (mon, ws, focus) = snapshot(&l);
        l.switch_workspace(WorkspaceTarget::Index(3));
        assert_eq!(
            warp_target(
                &l,
                mon.as_deref(),
                ws,
                focus.as_ref(),
                (500.0, 400.0).into()
            ),
            None
        );

        // Switch from empty ws 3 to ws 2 on the same monitor: pointer stays put.
        let (mon, ws, focus) = snapshot(&l);
        l.switch_workspace(WorkspaceTarget::Index(2));
        assert_eq!(
            warp_target(
                &l,
                mon.as_deref(),
                ws,
                focus.as_ref(),
                (100.0, 100.0).into()
            ),
            None
        );

        // Sending Win(3) to another workspace keeps us on ws 2 and focuses Win(2) -> warps.
        let (mon, ws, focus) = snapshot(&l);
        l.move_to_workspace(WorkspaceTarget::Index(3));
        assert_eq!(
            warp_target(
                &l,
                mon.as_deref(),
                ws,
                focus.as_ref(),
                (750.0, 400.0).into()
            ),
            Some((500.0, 400.0).into())
        );

        // Switching to a pinned workspace on monitor B changes monitors -> warps.
        let (mon, ws, focus) = snapshot(&l);
        l.switch_workspace(WorkspaceTarget::Index(4));
        assert_eq!(
            warp_target(
                &l,
                mon.as_deref(),
                ws,
                focus.as_ref(),
                (500.0, 400.0).into()
            ),
            Some((1500.0, 400.0).into())
        );
    }

    #[test]
    fn monocle_and_scrolling_and_offscreen_floating_warp_properly() {
        let mut l = Layout::new(opts());
        l.add_monitor("A", "A", rect(0, 0, 1000, 800));
        l.set_layout(LayoutTarget::Set(LayoutKind::Monocle));
        add(&mut l, 1);
        add(&mut l, 2);
        // Pointer is already inside the monocle rect, away from center.
        let (mon, ws, focus) = snapshot(&l);
        l.focus(FocusTarget::Next);
        assert_eq!(
            warp_target(&l, mon.as_deref(), ws, focus.as_ref(), (50.0, 50.0).into()),
            Some((500.0, 400.0).into()),
            "monocle focus change still jumps to the window's center"
        );

        // Scrolling layout brings the focused column into view before warping.
        l.set_layout(LayoutTarget::Set(LayoutKind::Scrolling));
        add(&mut l, 3);
        let (mon, ws, focus) = snapshot(&l);
        l.focus(FocusTarget::Dir(Direction::Left));
        let target = warp_target(
            &l,
            mon.as_deref(),
            ws,
            focus.as_ref(),
            (750.0, 400.0).into(),
        )
        .expect("should warp");
        assert!(rect(0, 0, 1000, 800).to_f64().contains(target));

        // Floating window dragged mostly off the left edge: center is clamped
        // to the visible part inside the monitor.
        l.add_window(
            Win(4),
            AddOptions {
                floating: true,
                focus: true,
                ..Default::default()
            },
        );
        l.set_float_geometry(&Win(4), rect(-300, 100, 400, 300));
        l.focus(FocusTarget::Prev);
        let (mon, ws, focus) = snapshot(&l);
        l.activate_window(&Win(4));
        // Visible part on A is [0..100, 100..400] -> center (50, 250).
        assert_eq!(
            warp_target(
                &l,
                mon.as_deref(),
                ws,
                focus.as_ref(),
                (500.0, 400.0).into()
            ),
            Some(Point::from((50.0, 250.0)))
        );
    }

    #[test]
    fn move_on_same_monitor_does_not_warp_when_focus_stays() {
        let mut l = Layout::new(opts());
        l.add_monitor("A", "A", rect(0, 0, 1000, 800));
        add(&mut l, 1);
        add(&mut l, 2);
        let (mon, ws, focus) = snapshot(&l);
        l.move_focused(FocusTarget::Dir(Direction::Left));
        assert_eq!(
            warp_target(
                &l,
                mon.as_deref(),
                ws,
                focus.as_ref(),
                (750.0, 400.0).into()
            ),
            None
        );

        // swap_master from master changes focus to the new master -> warps.
        let (mon, ws, focus) = snapshot(&l);
        l.swap_master();
        assert_eq!(
            warp_target(
                &l,
                mon.as_deref(),
                ws,
                focus.as_ref(),
                (750.0, 400.0).into()
            ),
            Some((250.0, 400.0).into())
        );
    }
}
