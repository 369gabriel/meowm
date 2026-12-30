use meowm_ipc::{Adjust, Direction, FocusTarget, LayoutKind, LayoutTarget, WorkspaceTarget};
use smithay::utils::{Logical, Point, Size};

use super::*;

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
        global: false,
        master_ratio: 0.5,
        master_count: 1,
        new_is_master: false,
        gap_inner: 0,
        gap_outer: 0,
        border: 0,
        smart_gaps: false,
        workspaces: 9,
        dynamic: false,
        column_width: 0.5,
        center_focused: false,
        pins: Vec::new(),
    }
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect::new((x, y).into(), (w, h).into())
}

fn one_monitor() -> Layout<Win> {
    let mut l = Layout::new(opts());
    l.add_monitor("A", "A", rect(0, 0, 1000, 800));
    l
}

fn two_monitors() -> Layout<Win> {
    let mut l = one_monitor();
    l.add_monitor("B", "B", rect(1000, 0, 1000, 800));
    l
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

fn add_floating(l: &mut Layout<Win>, id: u32) {
    l.add_window(
        Win(id),
        AddOptions {
            floating: true,
            focus: true,
            ..Default::default()
        },
    );
}

fn geo(l: &Layout<Win>, id: u32) -> Rect {
    l.tile(&Win(id)).unwrap().geometry
}

fn pt(x: f64, y: f64) -> Point<f64, Logical> {
    (x, y).into()
}

#[test]
fn master_stack_basics() {
    let mut l = one_monitor();
    add(&mut l, 1);
    assert_eq!(geo(&l, 1), rect(0, 0, 1000, 800));
    add(&mut l, 2);
    add(&mut l, 3);
    assert_eq!(geo(&l, 1), rect(0, 0, 500, 800));
    assert_eq!(geo(&l, 2), rect(500, 0, 500, 400));
    assert_eq!(geo(&l, 3), rect(500, 400, 500, 400));
    assert_eq!(l.focused(), Some(&Win(3)));
}

#[test]
fn closing_focuses_previous_window() {
    let mut l = one_monitor();
    for id in 1..=3 {
        add(&mut l, id);
    }
    l.activate_window(&Win(1));
    l.activate_window(&Win(3));
    assert!(l.remove_window(&Win(3)));
    assert_eq!(l.focused(), Some(&Win(1)));
    assert!(!l.remove_window(&Win(3)));
}

#[test]
fn directional_focus_and_move() {
    let mut l = one_monitor();
    for id in 1..=3 {
        add(&mut l, id);
    }
    // Focused: 3 (bottom right).
    l.focus(FocusTarget::Dir(Direction::Up));
    assert_eq!(l.focused(), Some(&Win(2)));
    l.focus(FocusTarget::Dir(Direction::Left));
    assert_eq!(l.focused(), Some(&Win(1)));
    l.focus(FocusTarget::Dir(Direction::Left)); // nothing there, no second monitor
    assert_eq!(l.focused(), Some(&Win(1)));
    l.focus(FocusTarget::Next);
    assert_eq!(l.focused(), Some(&Win(2)));
    l.focus(FocusTarget::Prev);
    l.focus(FocusTarget::Prev);
    assert_eq!(l.focused(), Some(&Win(3)), "prev wraps");

    // Move 3 left: it swaps with the master.
    l.move_focused(FocusTarget::Dir(Direction::Left));
    assert_eq!(geo(&l, 3), rect(0, 0, 500, 800));
    assert_eq!(
        l.focused(),
        Some(&Win(3)),
        "focus stays on the moved window"
    );
}

#[test]
fn swap_master_toggles() {
    let mut l = one_monitor();
    for id in 1..=3 {
        add(&mut l, id);
    }
    l.swap_master();
    assert_eq!(geo(&l, 3).loc, (0, 0).into());
    // Order is now 3, 2, 1 with 3 focused as master: it swaps with 2.
    l.swap_master();
    assert_eq!(
        geo(&l, 2).loc,
        (0, 0).into(),
        "master swaps with the next window"
    );
    assert_eq!(l.focused(), Some(&Win(2)), "the new master takes focus");
}

#[test]
fn workspaces_switch_move_and_go_back() {
    let mut l = one_monitor();
    add(&mut l, 1);
    add(&mut l, 2);
    l.move_to_workspace(WorkspaceTarget::Index(3));
    assert_eq!(l.focused(), Some(&Win(1)));
    assert!(!l.is_visible(&Win(2)));
    assert_eq!(
        geo(&l, 1),
        rect(0, 0, 1000, 800),
        "remaining window fills the screen"
    );

    l.switch_workspace(WorkspaceTarget::Index(3));
    assert_eq!(l.focused(), Some(&Win(2)));
    assert!(l.is_visible(&Win(2)));
    l.switch_workspace(WorkspaceTarget::Last);
    assert_eq!(l.focused(), Some(&Win(1)));
    l.switch_workspace(WorkspaceTarget::Prev);
    assert_eq!(
        l.active_monitor().unwrap().active_index(),
        8,
        "prev wraps to the last workspace"
    );
    l.switch_workspace(WorkspaceTarget::Index(42));
    assert_eq!(
        l.active_monitor().unwrap().active_index(),
        8,
        "out-of-range ids are ignored"
    );
}

#[test]
fn floating_toggle_and_rules() {
    let mut l = one_monitor();
    add(&mut l, 1);
    add(&mut l, 2);
    l.toggle_floating();
    let t = l.tile(&Win(2)).unwrap();
    assert!(t.floating);
    // The 500x800 tile keeps its width; its height is capped at 60%.
    assert_eq!(t.geometry, rect(250, 160, 500, 480));
    assert_eq!(geo(&l, 1), rect(0, 0, 1000, 800));
    l.toggle_floating();
    assert!(!l.tile(&Win(2)).unwrap().floating);

    l.add_window(
        Win(3),
        AddOptions {
            floating: true,
            focus: true,
            size: Some((200, 100).into()),
            ..Default::default()
        },
    );
    assert_eq!(geo(&l, 3), rect(400, 350, 200, 100));

    l.add_window(
        Win(4),
        AddOptions {
            floating: true,
            focus: true,
            ..Default::default()
        },
    );
    assert_eq!(
        geo(&l, 4),
        rect(300, 250, 400, 300),
        "size hint when no size given"
    );
}

#[test]
fn floating_windows_are_on_top_and_hit_first() {
    let mut l = one_monitor();
    add(&mut l, 1);
    l.add_window(
        Win(2),
        AddOptions {
            floating: true,
            focus: true,
            ..Default::default()
        },
    );
    assert_eq!(l.window_under(pt(500.0, 400.0)).unwrap().window, Win(2));
    assert_eq!(l.window_under(pt(10.0, 10.0)).unwrap().window, Win(1));
    assert!(l.window_under(pt(5000.0, 10.0)).is_none());
}

#[test]
fn fullscreen_hides_the_rest() {
    let mut l = one_monitor();
    add(&mut l, 1);
    add(&mut l, 2);
    l.toggle_fullscreen();
    let t = l.tile(&Win(2)).unwrap();
    assert!(t.fullscreen && t.borderless);
    assert_eq!(t.geometry, rect(0, 0, 1000, 800));
    assert!(!l.is_visible(&Win(1)));
    l.toggle_fullscreen();
    assert!(l.is_visible(&Win(1)));
    assert_eq!(geo(&l, 2), rect(500, 0, 500, 800));
}

#[test]
fn monocle_shows_only_the_focused_window() {
    let mut l = one_monitor();
    for id in 1..=3 {
        add(&mut l, id);
    }
    l.set_layout(LayoutTarget::Set(LayoutKind::Monocle));
    assert!(l.is_visible(&Win(3)));
    assert!(!l.is_visible(&Win(1)));
    l.focus(FocusTarget::Next);
    assert!(l.is_visible(&Win(1)));
    assert!(!l.is_visible(&Win(3)));
    l.set_layout(LayoutTarget::Next);
    assert_eq!(
        l.active_monitor().unwrap().active_workspace().kind,
        LayoutKind::Grid
    );
}

#[test]
fn master_ratio_and_count() {
    let mut l = one_monitor();
    for id in 1..=3 {
        add(&mut l, id);
    }
    l.adjust_master_ratio(Adjust::Delta(0.1));
    assert_eq!(geo(&l, 1).size.w, 600);
    l.adjust_master_ratio(Adjust::Set(5.0));
    assert_eq!(
        l.active_monitor().unwrap().active_workspace().master_ratio,
        0.95
    );
    l.adjust_master_count(Adjust::Delta(1));
    assert_eq!(geo(&l, 2).loc.x, 0, "second window joins the master column");
    l.adjust_master_count(Adjust::Delta(-5));
    assert_eq!(
        l.active_monitor().unwrap().active_workspace().master_count,
        0
    );
}

#[test]
fn gaps_and_smart_gaps() {
    let mut l = Layout::new(Options {
        gap_inner: 10,
        gap_outer: 20,
        smart_gaps: true,
        ..opts()
    });
    l.add_monitor("A", "A", rect(0, 0, 1000, 800));
    add(&mut l, 1);
    assert_eq!(geo(&l, 1), rect(0, 0, 1000, 800));
    assert!(l.tile(&Win(1)).unwrap().borderless);
    add(&mut l, 2);
    assert_eq!(geo(&l, 1), rect(20, 20, 475, 760));
    assert_eq!(geo(&l, 2), rect(505, 20, 475, 760));
    assert!(!l.tile(&Win(1)).unwrap().borderless);
}

#[test]
fn monitors_focus_and_move_by_position() {
    let mut l = two_monitors();
    add(&mut l, 1);
    assert_eq!(l.monitor_of(&Win(1)).unwrap().name, "A");

    // Focusing right with nothing to the right on this monitor crosses over.
    l.focus(FocusTarget::Dir(Direction::Right));
    assert_eq!(l.active_monitor().unwrap().name, "B");
    l.focus_monitor(Direction::Left);
    assert_eq!(l.active_monitor().unwrap().name, "A");

    l.move_to_monitor(Direction::Right);
    assert_eq!(l.monitor_of(&Win(1)).unwrap().name, "B");
    assert_eq!(
        l.active_monitor().unwrap().name,
        "B",
        "focus follows the window"
    );
    assert_eq!(geo(&l, 1), rect(1000, 0, 1000, 800));

    // Moving further right has nowhere to go.
    l.move_focused(FocusTarget::Dir(Direction::Right));
    assert_eq!(l.monitor_of(&Win(1)).unwrap().name, "B");

    assert!(l.activate_monitor_at(pt(10.0, 10.0)));
    assert_eq!(l.active_monitor().unwrap().name, "A");
    assert!(!l.activate_monitor_at(pt(20.0, 10.0)));
}

#[test]
fn unplugged_monitor_windows_come_back() {
    let mut l = two_monitors();
    l.focus_monitor(Direction::Right);
    add(&mut l, 1);
    l.move_to_workspace(WorkspaceTarget::Index(4));
    add(&mut l, 2);
    l.focus_monitor(Direction::Left);
    add(&mut l, 3);

    l.remove_monitor("B");
    assert_eq!(l.monitors().len(), 1);
    assert_eq!(l.monitor_of(&Win(1)).unwrap().name, "A");
    assert_eq!(l.find(&Win(1)), Some((0, 3)), "keeps its workspace number");
    assert_eq!(l.find(&Win(2)), Some((0, 0)));
    assert_eq!(l.focused(), Some(&Win(3)), "focus is undisturbed");

    l.add_monitor("B", "B", rect(1000, 0, 1000, 800));
    assert_eq!(l.monitor_of(&Win(1)).unwrap().name, "B");
    assert_eq!(l.monitor_of(&Win(2)).unwrap().name, "B");
    assert_eq!(l.monitor_of(&Win(3)).unwrap().name, "A");
    assert_eq!(l.find(&Win(1)), Some((1, 3)));
}

#[test]
fn moving_a_window_forgets_its_home() {
    let mut l = two_monitors();
    l.focus_monitor(Direction::Right);
    add(&mut l, 1);
    l.remove_monitor("B");
    l.activate_window(&Win(1));
    l.move_to_workspace(WorkspaceTarget::Index(2));
    l.add_monitor("B", "B", rect(1000, 0, 1000, 800));
    assert_eq!(l.monitor_of(&Win(1)).unwrap().name, "A");
}

#[test]
fn windows_wait_for_a_monitor() {
    let mut l: Layout<Win> = Layout::new(opts());
    add(&mut l, 1);
    assert!(l.contains(&Win(1)));
    assert!(l.focused().is_none());
    l.add_monitor("A", "A", rect(0, 0, 1000, 800));
    assert_eq!(geo(&l, 1), rect(0, 0, 1000, 800));
}

#[test]
fn dragging_floating_window_across_monitors() {
    let mut l = two_monitors();
    l.add_window(
        Win(1),
        AddOptions {
            floating: true,
            focus: true,
            size: Some((200, 100).into()),
            ..Default::default()
        },
    );
    l.set_float_geometry(&Win(1), rect(50, 60, 200, 100));
    assert_eq!(geo(&l, 1), rect(50, 60, 200, 100));
    l.set_float_geometry(&Win(1), rect(1500, 60, 200, 100));
    assert_eq!(l.monitor_of(&Win(1)).unwrap().name, "B");
    assert_eq!(geo(&l, 1), rect(1500, 60, 200, 100));
    assert_eq!(l.active_monitor().unwrap().name, "B");
}

#[test]
fn floating_window_gets_its_size_inside_the_border() {
    let mut l = Layout::new(Options {
        border: 2,
        ..opts()
    });
    l.add_monitor("A", "A", rect(0, 0, 1000, 800));
    add_floating(&mut l, 1);
    assert_eq!(geo(&l, 1), rect(298, 248, 404, 304));
}

#[test]
fn floating_window_follows_its_own_size() {
    let mut l = Layout::new(Options {
        border: 2,
        ..opts()
    });
    l.add_monitor("A", "A", rect(1000, 0, 1000, 800));
    add_floating(&mut l, 1);

    // Untouched, it stays centered.
    l.set_float_size(&Win(1), (596, 496).into());
    assert_eq!(geo(&l, 1), rect(1200, 150, 600, 500));

    // Where the user put it, it stays there.
    l.set_float_geometry(&Win(1), rect(1050, 60, 600, 500));
    l.set_float_size(&Win(1), (296, 196).into());
    assert_eq!(geo(&l, 1), rect(1050, 60, 300, 200));

    // Tiles keep the size the layout gives them.
    add(&mut l, 2);
    l.set_float_size(&Win(2), (100, 100).into());
    assert_eq!(geo(&l, 2), rect(1000, 0, 1000, 800));
}

#[test]
fn floating_window_too_big_for_the_screen() {
    let mut l = Layout::new(Options {
        border: 2,
        ..opts()
    });
    l.add_monitor("A", "A", rect(0, 0, 1000, 800));
    add_floating(&mut l, 1);
    assert_eq!(
        l.fit_float_size(&Win(1), (500, 2000).into()),
        (500, 796).into()
    );
    // It won't shrink: its top still shows.
    l.set_float_size(&Win(1), (496, 1996).into());
    assert_eq!(geo(&l, 1), rect(250, 0, 500, 2000));
}

#[test]
fn dragged_floating_window_follows_a_workspace_switch() {
    let mut l = one_monitor();
    l.add_window(
        Win(1),
        AddOptions {
            floating: true,
            focus: true,
            size: Some((200, 100).into()),
            ..Default::default()
        },
    );
    l.set_float_geometry(&Win(1), rect(50, 60, 200, 100));
    // Switched mid-drag: the next move brings it along.
    l.switch_workspace(WorkspaceTarget::Index(3));
    l.set_float_geometry(&Win(1), rect(70, 80, 200, 100));
    assert_eq!(l.find(&Win(1)), Some((0, 2)));
    assert_eq!(geo(&l, 1), rect(70, 80, 200, 100));
    assert!(l.is_visible(&Win(1)));
    assert_eq!(l.focused(), Some(&Win(1)));
}

#[test]
fn move_workspace_to_monitor() {
    let mut l = two_monitors();
    add(&mut l, 1);
    add(&mut l, 2);
    l.switch_workspace(WorkspaceTarget::Index(2));
    add(&mut l, 3);
    l.move_workspace_to_monitor(Direction::Right);
    assert_eq!(l.active_monitor().unwrap().name, "B");
    assert_eq!(l.active_monitor().unwrap().active_index(), 1);
    assert_eq!(l.find(&Win(3)), Some((1, 1)));
    assert_eq!(l.focused(), Some(&Win(3)));
    assert_eq!(l.find(&Win(1)), Some((0, 0)));
}

#[test]
fn reloading_options_resizes_workspaces() {
    let mut l = one_monitor();
    l.switch_workspace(WorkspaceTarget::Index(9));
    add(&mut l, 1);
    l.set_options(Options {
        workspaces: 4,
        gap_outer: 5,
        ..opts()
    });
    let mon = l.active_monitor().unwrap();
    assert_eq!(mon.workspaces.len(), 4);
    assert_eq!(mon.active_index(), 3);
    assert_eq!(l.find(&Win(1)), Some((0, 3)));
    assert_eq!(geo(&l, 1), rect(5, 5, 990, 790));

    l.set_options(Options {
        master_ratio: 0.7,
        ..opts()
    });
    assert_eq!(l.active_monitor().unwrap().workspaces[0].master_ratio, 0.7);
    assert_eq!(l.active_monitor().unwrap().workspaces.len(), 9);
}

#[test]
fn windows_return_to_a_monitor_on_another_port() {
    let mut l = one_monitor();
    l.add_monitor("DP-2", "LG ULTRAGEAR 606AZ", rect(1000, 0, 1000, 800));
    l.focus_monitor(Direction::Right);
    add(&mut l, 1);
    l.focus_monitor(Direction::Left);

    l.remove_monitor("DP-2");
    assert_eq!(l.monitor_of(&Win(1)).unwrap().name, "A");
    // Same monitor, different connector.
    l.add_monitor("DP-3", "LG ULTRAGEAR 606AZ", rect(1000, 0, 1000, 800));
    assert_eq!(l.monitor_of(&Win(1)).unwrap().name, "DP-3");
}

#[test]
fn pinned_workspaces_live_on_their_monitor() {
    let mut o = opts();
    o.pins = vec![(1, "B".into()), (2, "missing".into())];
    let mut l = Layout::new(o);
    l.add_monitor("A", "A", rect(0, 0, 1000, 800));
    l.add_monitor("B", "Bee Monitor", rect(1000, 0, 1000, 800));
    add(&mut l, 1);
    assert_eq!(l.monitor_of(&Win(1)).unwrap().name, "A");

    // Going to workspace 1 goes to monitor B.
    l.switch_workspace(WorkspaceTarget::Index(1));
    assert_eq!(l.active_monitor().unwrap().name, "B");
    // Workspace 2's monitor isn't connected: the focused monitor's is used.
    l.switch_workspace(WorkspaceTarget::Index(2));
    assert_eq!(l.active_monitor().unwrap().name, "B");
    assert_eq!(l.active_monitor().unwrap().active_index(), 1);

    // Moving a window to workspace 1 sends it to B; focus stays on A.
    l.focus_monitor(Direction::Left);
    l.move_to_workspace(WorkspaceTarget::Index(1));
    assert_eq!(l.find(&Win(1)), Some((1, 0)));
    assert_eq!(l.active_monitor().unwrap().name, "A");

    // A rule placing a window on workspace 1 does the same.
    l.add_window(
        Win(2),
        AddOptions {
            workspace: Some(1),
            ..Default::default()
        },
    );
    assert_eq!(l.find(&Win(2)), Some((1, 0)));

    // Pins also match the monitor's description.
    let mut o = opts();
    o.pins = vec![(3, "Bee Monitor".into())];
    l.set_options(o);
    l.switch_workspace(WorkspaceTarget::Index(3));
    assert_eq!(l.active_monitor().unwrap().name, "B");
}

#[test]
fn pinned_workspaces_move_when_their_monitor_connects() {
    let mut o = opts();
    o.pins = vec![(1, "LG".into())];
    let mut l = Layout::new(o);
    l.add_monitor("eDP-1", "eDP-1", rect(0, 0, 1000, 800));
    // Workspace 1 lives on the laptop while the LG is away.
    add(&mut l, 1);
    l.switch_workspace(WorkspaceTarget::Index(2));
    add(&mut l, 2);
    assert_eq!(l.find(&Win(1)), Some((0, 0)));

    l.add_monitor("DP-1", "LG", rect(1000, 0, 1000, 800));
    assert_eq!(l.find(&Win(1)), Some((1, 0)), "workspace 1 moved to the LG");
    assert_eq!(l.find(&Win(2)), Some((0, 1)), "unpinned workspaces stay");

    // Unplugged, it comes back to the laptop; replugged, it returns.
    l.remove_monitor("DP-1");
    assert_eq!(l.find(&Win(1)), Some((0, 0)));
    l.add_monitor("DP-1", "LG", rect(1000, 0, 1000, 800));
    assert_eq!(l.find(&Win(1)), Some((1, 0)));
}

#[test]
fn monitors_can_have_their_own_layout() {
    let mut l = two_monitors();
    l.set_monitor_layout("B", Some(LayoutKind::Monocle));
    l.focus_monitor(Direction::Right);
    add(&mut l, 1);
    add(&mut l, 2);
    // Monocle: both windows fill the monitor.
    assert_eq!(geo(&l, 1), rect(1000, 0, 1000, 800));
    assert_eq!(geo(&l, 2), rect(1000, 0, 1000, 800));

    // A new global default doesn't override the monitor's own.
    let mut o = opts();
    o.default_kind = LayoutKind::Grid;
    l.set_options(o);
    assert_eq!(geo(&l, 1), rect(1000, 0, 1000, 800));

    l.set_monitor_layout("B", None);
    assert_ne!(geo(&l, 1), rect(1000, 0, 1000, 800), "back to the default");

    assert!(l.focus_monitor_named("a"));
    assert_eq!(l.active_monitor().unwrap().name, "A");
    assert!(!l.focus_monitor_named("nope"));
}

#[test]
fn a_global_layout_changes_everywhere() {
    let kinds = |l: &Layout<Win>| -> Vec<LayoutKind> {
        l.monitors()
            .iter()
            .flat_map(|m| m.workspaces.iter().map(|w| w.kind))
            .collect()
    };
    let mut l = two_monitors();
    l.set_layout(LayoutTarget::Set(LayoutKind::Grid));
    assert_eq!(
        kinds(&l).iter().filter(|k| **k == LayoutKind::Grid).count(),
        1,
        "off: only the focused workspace"
    );

    // Turned on, the focused workspace's layout spreads.
    let mut o = opts();
    o.global = true;
    l.set_options(o.clone());
    assert!(kinds(&l).iter().all(|k| *k == LayoutKind::Grid));

    l.set_layout(LayoutTarget::Set(LayoutKind::Monocle));
    assert!(kinds(&l).iter().all(|k| *k == LayoutKind::Monocle));

    // A monitor plugged in later and new workspaces get it too.
    l.add_monitor("C", "C", rect(2000, 0, 1000, 800));
    o.workspaces = 10;
    l.set_options(o);
    assert_eq!(kinds(&l).len(), 30);
    assert!(kinds(&l).iter().all(|k| *k == LayoutKind::Monocle));
}

fn tiled_order(l: &Layout<Win>, m: usize) -> Vec<u32> {
    l.monitors()[m]
        .active_workspace()
        .tiled()
        .iter()
        .map(|t| t.window.0)
        .collect()
}

#[test]
fn dragging_a_tile_swaps_it_with_the_one_under_the_pointer() {
    let mut l = one_monitor();
    for id in 1..=3 {
        add(&mut l, id);
    }
    assert_eq!(tiled_order(&l, 0), [1, 2, 3]);
    // Window 1 is the master (left half); 3 is the bottom of the stack.
    let over_3 = center_of(&l, 3);
    assert!(l.drag_tiled(&Win(1), over_3));
    assert_eq!(tiled_order(&l, 0), [3, 2, 1]);
    // Still over itself now: nothing more happens.
    assert!(!l.drag_tiled(&Win(1), over_3));
    assert!(!l.tile(&Win(1)).unwrap().floating);
}

#[test]
fn dragging_a_tile_to_another_monitor_moves_it_there() {
    let mut l = two_monitors();
    add(&mut l, 1);
    add(&mut l, 2);
    // Empty monitor B: the window joins it.
    assert!(l.drag_tiled(&Win(2), (1500.0, 400.0).into()));
    assert_eq!(tiled_order(&l, 0), [1]);
    assert_eq!(tiled_order(&l, 1), [2]);
    assert_eq!(l.focused(), Some(&Win(2)));
    // Back over window 1 on A: it takes 1's place.
    let over_1 = center_of(&l, 1);
    assert!(l.drag_tiled(&Win(2), over_1));
    assert_eq!(tiled_order(&l, 0), [2, 1]);
    assert!(tiled_order(&l, 1).is_empty());
}

#[test]
fn right_dragging_a_tile_moves_the_master_split() {
    let mut l = one_monitor();
    add(&mut l, 1);
    add(&mut l, 2);
    let ratio = l.monitors()[0].active_workspace().master_ratio;
    l.drag_master_ratio(&Win(2), ratio, (500.0, 400.0).into(), (600.0, 400.0).into());
    let after = l.monitors()[0].active_workspace().master_ratio;
    assert!((after - (ratio + 0.1)).abs() < 1e-9, "{after}");
    l.drag_master_ratio(
        &Win(2),
        ratio,
        (500.0, 400.0).into(),
        (-5000.0, 400.0).into(),
    );
    assert!((l.monitors()[0].active_workspace().master_ratio - 0.05).abs() < 1e-9);
}

fn center_of(l: &Layout<Win>, id: u32) -> Point<f64, Logical> {
    let g = l.tile(&Win(id)).unwrap().geometry;
    (
        f64::from(g.loc.x + g.size.w / 2),
        f64::from(g.loc.y + g.size.h / 2),
    )
        .into()
}

#[test]
fn scrolling_follows_focus() {
    let mut l = one_monitor();
    l.set_layout(LayoutTarget::Set(LayoutKind::Scrolling));
    // One half-width column, in the middle.
    add(&mut l, 1);
    assert_eq!(geo(&l, 1), rect(250, 0, 500, 800));
    add(&mut l, 2);
    assert_eq!(geo(&l, 1), rect(0, 0, 500, 800));
    assert_eq!(geo(&l, 2), rect(500, 0, 500, 800));

    // A third column: the view scrolls so it shows, at the right edge.
    add(&mut l, 3);
    assert_eq!(geo(&l, 3), rect(500, 0, 500, 800));
    assert_eq!(geo(&l, 1).loc.x, -500, "scrolled off the left");

    // Focusing left twice brings the first back.
    l.focus(FocusTarget::Dir(Direction::Left));
    l.focus(FocusTarget::Dir(Direction::Left));
    assert_eq!(l.focused(), Some(&Win(1)));
    assert_eq!(geo(&l, 1).loc.x, 0);

    // A new window opens next to the focused one, not at the end.
    add(&mut l, 4);
    let order: Vec<i32> = [1, 4, 2, 3].iter().map(|i| geo(&l, *i).loc.x).collect();
    assert!(order.windows(2).all(|p| p[0] < p[1]), "{order:?}");

    // Focus following the mouse doesn't scroll; the width keys do.
    let before = geo(&l, 2);
    l.hover_window(&Win(2));
    assert_eq!(geo(&l, 2), before);
    l.adjust_master_ratio(Adjust::Set(1.0));
    assert_eq!(geo(&l, 2), rect(0, 0, 1000, 800));
    l.adjust_column_width(Adjust::Delta(-0.5));
    assert_eq!(geo(&l, 2).size.w, 500);
    assert_eq!(l.drag_ratio(&Win(2)), Some(0.5));

    // Closing the focused column focuses another, in view.
    l.remove_window(&Win(2));
    let f = l.focused().cloned().unwrap();
    let g = l.tile(&f).unwrap().geometry;
    assert!(g.loc.x >= 0 && g.loc.x + g.size.w <= 1000, "{g:?}");
}

#[test]
fn dynamic_workspaces_reach_one_past_the_last_used() {
    let mut o = opts();
    o.dynamic = true;
    let mut l = Layout::new(o);
    l.add_monitor("A", "A", rect(0, 0, 1000, 800));
    let active = |l: &Layout<Win>| l.monitors()[0].active_index();
    let reachable = |l: &Layout<Win>| l.monitors()[0].reachable(true);

    // Nothing open: only 1, itself the empty one.
    assert_eq!(reachable(&l), 1);
    l.switch_workspace(WorkspaceTarget::Next);
    assert_eq!(active(&l), 0);
    add(&mut l, 1);
    assert_eq!(reachable(&l), 2);
    // Next stops at the empty one; it doesn't wrap round.
    l.switch_workspace(WorkspaceTarget::Next);
    assert_eq!(active(&l), 1);
    l.switch_workspace(WorkspaceTarget::Next);
    assert_eq!(active(&l), 1);
    l.switch_workspace(WorkspaceTarget::Prev);
    l.switch_workspace(WorkspaceTarget::Prev);
    assert_eq!(active(&l), 0);
    // Too far: the empty one after the used ones.
    l.switch_workspace(WorkspaceTarget::Index(7));
    assert_eq!(active(&l), 1);
    add(&mut l, 2);
    assert_eq!(reachable(&l), 3);

    // Windows on 1 and 3, 2 emptied and left: 2 closes, 3 becomes 2.
    l.switch_workspace(WorkspaceTarget::Index(3));
    add(&mut l, 3);
    l.switch_workspace(WorkspaceTarget::Index(2));
    l.remove_window(&Win(2));
    l.switch_workspace(WorkspaceTarget::Index(3));
    assert!(l.compact_workspaces("A"));
    let m = &l.monitors()[0];
    assert_eq!(m.active_index(), 1, "still showing the same workspace");
    assert!(m.workspaces[1].tiles().any(|t| t.window == Win(3)));
    assert_eq!(m.workspaces.len(), 9);
    assert!(
        m.workspaces
            .iter()
            .enumerate()
            .all(|(i, w)| w.id as usize == i + 1)
    );
    assert!(!l.compact_workspaces("A"), "nothing left to close");
}

#[test]
fn fixed_workspaces_wrap_and_stay() {
    let mut l = one_monitor();
    l.switch_workspace(WorkspaceTarget::Prev);
    assert_eq!(l.monitors()[0].active_index(), 8);
    assert!(!l.compact_workspaces("A"));
}
