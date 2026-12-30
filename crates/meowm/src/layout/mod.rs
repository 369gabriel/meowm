//! Window placement: monitors, workspaces and tiles.
//!
//! This module is pure logic: it decides where windows go and never talks to
//! clients or the renderer. It is generic over the window type so it can be
//! tested with plain values. The compositor calls [`Layout::arrange`] after
//! a change, then reads each tile's target geometry.

pub mod arrange;
mod workspace;

#[cfg(test)]
mod tests;

use meowm_ipc::{Adjust, Direction, FocusTarget, LayoutKind, LayoutTarget, WorkspaceTarget};
use smithay::utils::{Logical, Point, Rectangle, Size};

pub use workspace::{Tile, Workspace};

pub type Rect = Rectangle<i32, Logical>;

/// What the layout needs to know about a window.
pub trait LayoutElement: Clone + PartialEq + std::fmt::Debug {
    /// The size the window would like when it floats, without its border.
    fn floating_size_hint(&self) -> Size<i32, Logical>;
}

/// Layout settings from the config.
#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    pub default_kind: LayoutKind,
    /// A layout change applies to every workspace.
    pub global: bool,
    pub master_ratio: f64,
    pub master_count: u32,
    pub new_is_master: bool,
    pub gap_inner: i32,
    pub gap_outer: i32,
    /// Width of the border around each window, part of its tile.
    pub border: i32,
    pub smart_gaps: bool,
    pub workspaces: u8,
    /// Only workspaces in use, and one empty one after them, can be
    /// reached; empty ones in between close.
    pub dynamic: bool,
    /// Scrolling layout: a new column's share of the width.
    pub column_width: f64,
    /// Scrolling layout: keep the focused column in the middle.
    pub center_focused: bool,
    /// Workspace id → the monitor it is kept on (connector or description).
    pub pins: Vec<(u8, String)>,
}

impl Options {
    pub fn from_config(config: &meowm_config::Config) -> Self {
        let c = &config.layout;
        Self {
            default_kind: c.default,
            global: c.global,
            master_ratio: c.master_ratio,
            master_count: c.master_count,
            new_is_master: c.new_is_master,
            gap_inner: i32::from(c.gaps.inner),
            gap_outer: i32::from(c.gaps.outer),
            border: i32::from(config.decoration.border.width),
            smart_gaps: c.smart_gaps,
            workspaces: c.workspaces.max(1),
            dynamic: c.dynamic_workspaces,
            column_width: c.scrolling.column_width,
            center_focused: c.scrolling.center_focused,
            pins: config
                .workspaces
                .iter()
                .map(|p| (p.id, p.output.clone()))
                .collect(),
        }
    }
}

impl Default for Options {
    fn default() -> Self {
        Self::from_config(&meowm_config::Config::default())
    }
}

/// How to place a new window.
#[derive(Debug, Clone, Copy, Default)]
pub struct AddOptions {
    pub floating: bool,
    pub fullscreen: bool,
    /// 1-based workspace on the focused monitor; `None` for the active one.
    pub workspace: Option<u8>,
    pub focus: bool,
    /// Initial size if floating.
    pub size: Option<Size<i32, Logical>>,
}

#[derive(Debug)]
pub struct Monitor<W> {
    /// Connector name, e.g. `DP-2`.
    pub name: String,
    /// Stable identity ("make model serial" when known): windows return to
    /// the monitor with the same key even if it comes back on another port.
    pub key: String,
    /// Position and size in the global logical space.
    pub geometry: Rect,
    /// `geometry` minus space reserved by panels.
    pub working_area: Rect,
    pub workspaces: Vec<Workspace<W>>,
    /// The layout its workspaces start with, if its `[[output]]` sets one.
    kind_override: Option<LayoutKind>,
    active: usize,
    previous: usize,
}

impl<W: LayoutElement> Monitor<W> {
    fn new(name: String, key: String, geometry: Rect, opts: &Options) -> Self {
        Self {
            name,
            key,
            geometry,
            working_area: geometry,
            workspaces: (1..=opts.workspaces)
                .map(|id| Workspace::new(id, opts))
                .collect(),
            kind_override: None,
            active: 0,
            previous: 0,
        }
    }

    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn active_workspace(&self) -> &Workspace<W> {
        &self.workspaces[self.active]
    }

    fn active_workspace_mut(&mut self) -> &mut Workspace<W> {
        &mut self.workspaces[self.active]
    }

    /// How many workspaces can be reached: all of them, or with dynamic
    /// workspaces those up to the last in use (or the shown one) and one
    /// empty one after.
    pub fn reachable(&self, dynamic: bool) -> usize {
        let n = self.workspaces.len();
        if !dynamic {
            return n;
        }
        // Past the last used one (an empty spare counts once, even shown).
        let spare = self
            .workspaces
            .iter()
            .rposition(|ws| ws.tiles().next().is_some())
            .map_or(1, |last| last + 2);
        spare.max(self.active + 1).min(n)
    }

    fn resolve(&self, target: WorkspaceTarget, dynamic: bool) -> Option<usize> {
        let n = self.reachable(dynamic);
        match target {
            // Past the reachable ones: the empty one after them.
            WorkspaceTarget::Index(id) if dynamic => {
                usize::from(id).checked_sub(1).map(|i| i.min(n - 1))
            }
            WorkspaceTarget::Index(id) => usize::from(id).checked_sub(1).filter(|i| *i < n),
            // Dynamic workspaces have ends: no wrapping round.
            WorkspaceTarget::Next if dynamic => Some((self.active + 1).min(n - 1)),
            WorkspaceTarget::Prev if dynamic => Some(self.active.saturating_sub(1)),
            WorkspaceTarget::Next => Some((self.active + 1) % n),
            WorkspaceTarget::Prev => Some((self.active + n - 1) % n),
            WorkspaceTarget::Last => Some(self.previous.min(n - 1)),
        }
    }

    fn switch_to(&mut self, idx: usize) {
        if idx != self.active && idx < self.workspaces.len() {
            self.previous = self.active;
            self.active = idx;
        }
    }

    fn arrange(&mut self, opts: &Options) {
        for ws in &mut self.workspaces {
            ws.arrange(self.geometry, self.working_area, opts);
        }
    }

    /// The workspace for a 1-based id, clamped to the ones that exist.
    fn workspace_for_id(&mut self, id: u8) -> &mut Workspace<W> {
        let i = usize::from(id.max(1) - 1).min(self.workspaces.len() - 1);
        &mut self.workspaces[i]
    }
}

#[derive(Debug)]
pub struct Layout<W> {
    monitors: Vec<Monitor<W>>,
    active: usize,
    opts: Options,
    /// Windows with nowhere to go because no monitor is connected, with the
    /// workspace they belong on.
    detached: Vec<(u8, Tile<W>)>,
    /// With a global layout, the one last chosen: every workspace uses it,
    /// new ones too.
    global_kind: Option<LayoutKind>,
}

impl<W: LayoutElement> Layout<W> {
    pub fn new(opts: Options) -> Self {
        Self {
            monitors: Vec::new(),
            active: 0,
            opts,
            detached: Vec::new(),
            global_kind: None,
        }
    }

    /// Applies new settings from a config reload.
    pub fn set_options(&mut self, opts: Options) {
        let old = std::mem::replace(&mut self.opts, opts.clone());
        // Turning the global layout on spreads the focused workspace's;
        // a new default (or turning it off) lets workspaces go their own way.
        if !opts.global || old.default_kind != opts.default_kind {
            self.global_kind = None;
        } else if !old.global {
            self.global_kind = self.active_monitor().map(|m| m.active_workspace().kind);
        }
        let global = self.global_kind;
        for mon in &mut self.monitors {
            let want = usize::from(opts.workspaces);
            while mon.workspaces.len() < want {
                let id = mon.workspaces.len() as u8 + 1;
                let mut ws = Workspace::new(id, &opts);
                ws.kind = global.or(mon.kind_override).unwrap_or(opts.default_kind);
                mon.workspaces.push(ws);
            }
            if mon.workspaces.len() > want {
                // Windows on removed workspaces move to the new last one.
                let removed: Vec<Tile<W>> = mon.workspaces[want..]
                    .iter_mut()
                    .flat_map(|ws| ws.take_all())
                    .collect();
                mon.workspaces.truncate(want);
                let last = mon.workspaces.last_mut().expect("at least one workspace");
                for tile in removed {
                    last.add(tile, false, false);
                }
                mon.active = mon.active.min(want - 1);
                mon.previous = mon.previous.min(want - 1);
            }
            for ws in &mut mon.workspaces {
                if old.default_kind != opts.default_kind && mon.kind_override.is_none() {
                    ws.kind = opts.default_kind;
                }
                if let Some(kind) = global {
                    ws.kind = kind;
                }
                if old.master_ratio != opts.master_ratio {
                    ws.master_ratio = opts.master_ratio;
                }
                if old.master_count != opts.master_count {
                    ws.master_count = opts.master_count;
                }
            }
        }
        self.apply_pins();
        self.arrange();
    }

    /// Sets the layout a monitor's workspaces use by default (`None`: the
    /// global default). Workspaces switch to it when it changes.
    pub fn set_monitor_layout(&mut self, name: &str, kind: Option<LayoutKind>) {
        let default = self.opts.default_kind;
        let Some(mon) = self.monitors.iter_mut().find(|m| m.name == name) else {
            return;
        };
        if mon.kind_override == kind {
            return;
        }
        mon.kind_override = kind;
        if self.global_kind.is_some() {
            // The layout chosen for all wins.
            return;
        }
        for ws in &mut mon.workspaces {
            ws.kind = kind.unwrap_or(default);
        }
        mon.arrange(&self.opts);
    }

    /// Focuses the monitor called `name` (connector or description).
    pub fn focus_monitor_named(&mut self, name: &str) -> bool {
        match self
            .monitors
            .iter()
            .position(|m| m.name.eq_ignore_ascii_case(name) || m.key.eq_ignore_ascii_case(name))
        {
            Some(i) => {
                self.active = i;
                true
            }
            None => false,
        }
    }

    /// Moves the windows of pinned workspaces to their monitor, if it is
    /// connected.
    fn apply_pins(&mut self) {
        for (id, _) in self.opts.pins.clone() {
            let Some(dst) = self.pinned_monitor(id) else {
                continue;
            };
            for src in 0..self.monitors.len() {
                if src == dst {
                    continue;
                }
                let tiles = self.monitors[src].workspace_for_id(id).take_all();
                for mut tile in tiles {
                    // The pin wins over where the window used to live.
                    tile.home = None;
                    self.monitors[dst]
                        .workspace_for_id(id)
                        .add(tile, false, false);
                }
            }
        }
    }

    pub fn monitors(&self) -> &[Monitor<W>] {
        &self.monitors
    }

    pub fn monitor(&self, name: &str) -> Option<&Monitor<W>> {
        self.monitors.iter().find(|m| m.name == name)
    }

    pub fn active_monitor(&self) -> Option<&Monitor<W>> {
        self.monitors.get(self.active)
    }

    fn active_monitor_mut(&mut self) -> Option<&mut Monitor<W>> {
        self.monitors.get_mut(self.active)
    }

    /// Adds a monitor (or updates its geometry if it exists). Windows that
    /// lived on it before it was unplugged come back.
    pub fn add_monitor(&mut self, name: &str, key: &str, geometry: Rect) {
        if self.monitors.iter().any(|m| m.name == name) {
            self.set_monitor_geometry(name, geometry, geometry);
            return;
        }
        let mut mon = Monitor::new(name.to_owned(), key.to_owned(), geometry, &self.opts);
        if let Some(kind) = self.global_kind {
            for ws in &mut mon.workspaces {
                ws.kind = kind;
            }
        }

        for (id, tile) in self.detached.drain(..) {
            mon.workspace_for_id(id).add(tile, false, false);
        }

        // Bring back windows whose home is this monitor.
        for other in &mut self.monitors {
            for ws in &mut other.workspaces {
                let returning: Vec<W> = ws
                    .tiles()
                    .filter(|t| t.home.as_ref().is_some_and(|(m, _)| m == key))
                    .map(|t| t.window.clone())
                    .collect();
                for w in returning {
                    let mut tile = ws.remove(&w).expect("tile listed above");
                    let (_, id) = tile.home.take().expect("filtered on home");
                    mon.workspace_for_id(id).add(tile, false, true);
                }
            }
        }

        self.monitors.push(mon);
        self.apply_pins();
        self.arrange();
    }

    /// Removes a monitor. Its windows move to the focused monitor's
    /// same-numbered workspaces and remember where they came from.
    pub fn remove_monitor(&mut self, name: &str) {
        let Some(idx) = self.monitors.iter().position(|m| m.name == name) else {
            return;
        };
        let mut mon = self.monitors.remove(idx);
        if self.active > idx || self.active >= self.monitors.len() {
            self.active = self.active.saturating_sub(1);
        }

        for ws in &mut mon.workspaces {
            let id = ws.id;
            for mut tile in ws.take_all() {
                tile.home.get_or_insert_with(|| (mon.key.clone(), id));
                match self.monitors.get_mut(self.active) {
                    Some(target) => target.workspace_for_id(id).add(tile, false, false),
                    None => self.detached.push((id, tile)),
                }
            }
        }
        self.arrange();
    }

    pub fn set_monitor_geometry(&mut self, name: &str, geometry: Rect, working_area: Rect) {
        if let Some(mon) = self.monitors.iter_mut().find(|m| m.name == name) {
            mon.geometry = geometry;
            mon.working_area = working_area;
            mon.arrange(&self.opts);
        }
    }

    /// Recomputes every tile's geometry.
    pub fn arrange(&mut self) {
        for mon in &mut self.monitors {
            mon.arrange(&self.opts);
        }
    }

    pub fn add_window(&mut self, w: W, opts: AddOptions) {
        let mut tile = Tile::new(w.clone());
        tile.floating = opts.floating;

        let new_is_master = self.opts.new_is_master;
        let target = self.monitor_for_workspace(opts.workspace);
        let Some(mon) = self.monitors.get_mut(target) else {
            self.detached.push((opts.workspace.unwrap_or(1), tile));
            return;
        };
        let idx = opts
            .workspace
            .and_then(|id| usize::from(id).checked_sub(1))
            .filter(|i| *i < mon.workspaces.len())
            .unwrap_or(mon.active);
        if let (true, Some(size)) = (opts.floating, opts.size) {
            tile.float_rect = Some(workspace::centered(mon.working_area, mon.geometry, size));
            tile.centered = true;
        }
        let ws = &mut mon.workspaces[idx];
        ws.add(tile, new_is_master, opts.focus);
        if opts.fullscreen {
            ws.set_fullscreen(&w, true);
        }
        self.arrange();
    }

    /// The tile a new tiled or fullscreen window would get if added now,
    /// without adding it, and whether it would be borderless. `None` for
    /// floating windows without a size (the client picks its own size).
    pub fn predict_tile(&self, opts: &AddOptions) -> Option<(Rect, bool)> {
        let mon = self
            .monitors
            .get(self.monitor_for_workspace(opts.workspace))?;
        if opts.fullscreen {
            return Some((mon.geometry, true));
        }
        if opts.floating {
            return opts.size.map(|s| (Rect::from_size(s), false));
        }
        let idx = opts
            .workspace
            .and_then(|id| usize::from(id).checked_sub(1))
            .filter(|i| *i < mon.workspaces.len())
            .unwrap_or(mon.active);
        Some(mon.workspaces[idx].predict_new_tiled(mon.working_area, &self.opts))
    }

    /// The monitor a window added with `opts` would open on.
    pub fn target_monitor(&self, opts: &AddOptions) -> Option<&Monitor<W>> {
        self.monitors
            .get(self.monitor_for_workspace(opts.workspace))
    }

    /// Removes a window; returns whether it was found.
    pub fn remove_window(&mut self, w: &W) -> bool {
        if let Some(i) = self.detached.iter().position(|(_, t)| t.window == *w) {
            self.detached.remove(i);
            return true;
        }
        let Some((m, ws)) = self.find(w) else {
            return false;
        };
        self.monitors[m].workspaces[ws].remove(w);
        self.arrange();
        true
    }

    /// Monitor and workspace indices holding `w`.
    pub fn find(&self, w: &W) -> Option<(usize, usize)> {
        self.monitors.iter().enumerate().find_map(|(m, mon)| {
            mon.workspaces
                .iter()
                .position(|ws| ws.contains(w))
                .map(|ws| (m, ws))
        })
    }

    #[cfg(test)]
    pub fn contains(&self, w: &W) -> bool {
        self.find(w).is_some() || self.detached.iter().any(|(_, t)| t.window == *w)
    }

    pub fn tile(&self, w: &W) -> Option<&Tile<W>> {
        let (m, ws) = self.find(w)?;
        self.monitors[m].workspaces[ws].tile(w)
    }

    /// The monitor showing (or holding) `w`.
    pub fn monitor_of(&self, w: &W) -> Option<&Monitor<W>> {
        self.find(w).map(|(m, _)| &self.monitors[m])
    }

    /// Every tile on every monitor and workspace.
    pub fn tiles(&self) -> impl Iterator<Item = &Tile<W>> {
        self.monitors
            .iter()
            .flat_map(|m| m.workspaces.iter())
            .flat_map(|ws| ws.tiles())
    }

    /// Whether `w` is on screen (on an active workspace and not hidden).
    pub fn is_visible(&self, w: &W) -> bool {
        self.monitors.iter().any(|m| {
            m.active_workspace()
                .visible()
                .iter()
                .any(|t| t.window == *w)
        })
    }

    pub fn focused(&self) -> Option<&W> {
        self.active_monitor()?.active_workspace().focused()
    }

    /// Focuses `w`, switching to its monitor and workspace.
    pub fn activate_window(&mut self, w: &W) {
        if let Some((m, ws)) = self.find(w) {
            self.active = m;
            let mon = &mut self.monitors[m];
            mon.switch_to(ws);
            mon.workspaces[ws].focus(w);
            self.arrange();
        }
    }

    /// Focuses a visible window the pointer moved onto, without raising it
    /// or switching workspaces (focus follows mouse).
    pub fn hover_window(&mut self, w: &W) {
        if let Some((m, ws)) = self.find(w)
            && self.monitors[m].active == ws
        {
            self.active = m;
            self.monitors[m].workspaces[ws].focus_with(w, false);
        }
    }

    /// Makes the monitor under `pos` the active one. Returns whether it changed.
    pub fn activate_monitor_at(&mut self, pos: Point<f64, Logical>) -> bool {
        match self.monitor_index_at(pos) {
            Some(i) if i != self.active => {
                self.active = i;
                true
            }
            _ => false,
        }
    }

    fn monitor_index_at(&self, pos: Point<f64, Logical>) -> Option<usize> {
        self.monitors
            .iter()
            .position(|m| m.geometry.to_f64().contains(pos))
    }

    pub fn monitor_at(&self, pos: Point<f64, Logical>) -> Option<&Monitor<W>> {
        self.monitor_index_at(pos).map(|i| &self.monitors[i])
    }

    #[cfg(test)]
    /// The topmost visible window under `pos`.
    pub fn window_under(&self, pos: Point<f64, Logical>) -> Option<&Tile<W>> {
        let mon = self.monitor_at(pos)?;
        mon.active_workspace()
            .visible()
            .into_iter()
            .rev()
            .find(|t| t.geometry.to_f64().contains(pos))
    }

    pub fn focus(&mut self, target: FocusTarget) {
        let Some(mon) = self.active_monitor_mut() else {
            return;
        };
        let ws = mon.active_workspace_mut();
        let order: Vec<W> = ws.tiles().map(|t| t.window.clone()).collect();
        if order.is_empty() {
            if let FocusTarget::Dir(d) = target {
                self.focus_monitor(d);
            }
            return;
        }
        let current = ws.focused().cloned();
        let pos = current
            .as_ref()
            .and_then(|c| order.iter().position(|w| w == c));

        let next = match (target, pos) {
            (_, None) => Some(order[0].clone()),
            (FocusTarget::Next, Some(i)) => Some(order[(i + 1) % order.len()].clone()),
            (FocusTarget::Prev, Some(i)) => {
                Some(order[(i + order.len() - 1) % order.len()].clone())
            }
            (FocusTarget::Master, Some(_)) => ws.tiled().first().map(|t| t.window.clone()),
            (FocusTarget::Dir(d), Some(_)) => {
                let cur = current.as_ref().expect("pos implies current");
                let found = if ws.fullscreen().is_some() {
                    None
                } else {
                    neighbor_tile(ws, cur, d, false)
                };
                if found.is_none() {
                    self.focus_monitor(d);
                    return;
                }
                found
            }
        };
        if let Some(w) = next {
            ws.focus(&w);
            // The scrolling layout brings it into view.
            self.arrange();
        }
    }

    /// Swaps the focused window with the target (tiled windows), or nudges it
    /// (floating windows).
    pub fn move_focused(&mut self, target: FocusTarget) {
        let Some(mon) = self.monitors.get_mut(self.active) else {
            return;
        };
        let geometry = mon.geometry;
        let ws = mon.active_workspace_mut();
        let Some(cur) = ws.focused().cloned() else {
            return;
        };

        let Some(i) = ws.tiled_index(&cur) else {
            // Floating: nudge by a twentieth of the monitor.
            if let (FocusTarget::Dir(d), Some(tile)) = (target, ws.tile(&cur)) {
                let mut r = tile.geometry;
                let (dx, dy) = (geometry.size.w / 20, geometry.size.h / 20);
                match d {
                    Direction::Left => r.loc.x -= dx,
                    Direction::Right => r.loc.x += dx,
                    Direction::Up => r.loc.y -= dy,
                    Direction::Down => r.loc.y += dy,
                }
                ws.set_float_rect(&cur, r, geometry);
                self.arrange();
            }
            return;
        };

        let n = ws.tiled().len();
        let j = match target {
            FocusTarget::Next => Some((i + 1) % n),
            FocusTarget::Prev => Some((i + n - 1) % n),
            FocusTarget::Master => Some(0),
            FocusTarget::Dir(d) => {
                let other = neighbor_tile(ws, &cur, d, true);
                match other.and_then(|o| ws.tiled_index(&o)) {
                    Some(j) => Some(j),
                    None => {
                        self.move_to_monitor(d);
                        return;
                    }
                }
            }
        };
        if let Some(j) = j.filter(|j| *j != i) {
            ws.swap_tiled(i, j);
            self.arrange();
        }
    }

    /// Swaps the focused window with the master. If it already is the master,
    /// swaps it with the next window and focuses the new master.
    pub fn swap_master(&mut self) {
        let Some(ws) = self.active_monitor_mut().map(Monitor::active_workspace_mut) else {
            return;
        };
        let Some(cur) = ws.focused().cloned() else {
            return;
        };
        match ws.tiled_index(&cur) {
            Some(0) if ws.tiled().len() > 1 => {
                ws.swap_tiled(0, 1);
                let master = ws.tiled()[0].window.clone();
                ws.focus(&master);
            }
            Some(i) if i > 0 => ws.swap_tiled(0, i),
            _ => return,
        }
        self.arrange();
    }

    /// The connected monitor workspace `id` is pinned to, if any.
    fn pinned_monitor(&self, id: u8) -> Option<usize> {
        let (_, target) = self.opts.pins.iter().find(|(pin, _)| *pin == id)?;
        self.monitors
            .iter()
            .position(|m| m.name.eq_ignore_ascii_case(target) || m.key.eq_ignore_ascii_case(target))
    }

    /// The monitor a window for workspace `id` goes to: the one the
    /// workspace is pinned to, else the focused one.
    fn monitor_for_workspace(&self, id: Option<u8>) -> usize {
        id.and_then(|id| self.pinned_monitor(id))
            .unwrap_or(self.active)
    }

    pub fn switch_workspace(&mut self, target: WorkspaceTarget) {
        // A pinned workspace is shown on its own monitor, which gets focus.
        if let WorkspaceTarget::Index(id) = target
            && let Some(m) = self.pinned_monitor(id)
        {
            self.active = m;
        }
        let dynamic = self.opts.dynamic;
        if let Some(mon) = self.active_monitor_mut()
            && let Some(idx) = mon.resolve(target, dynamic)
        {
            mon.switch_to(idx);
        }
    }

    pub fn move_to_workspace(&mut self, target: WorkspaceTarget) {
        let pinned = match target {
            WorkspaceTarget::Index(id) => self.pinned_monitor(id),
            _ => None,
        };
        let src = self.active;
        let dst = pinned.unwrap_or(src);
        let Some(mon) = self.monitors.get(src) else {
            return;
        };
        let Some(w) = mon.active_workspace().focused().cloned() else {
            return;
        };
        let Some(idx) = self.monitors[dst]
            .resolve(target, self.opts.dynamic)
            .filter(|i| dst != src || *i != mon.active)
        else {
            return;
        };
        let mut tile = self.monitors[src]
            .active_workspace_mut()
            .remove(&w)
            .expect("focused window is in its workspace");
        tile.home = None;
        // The window follows its workspace's monitor, but focus stays here.
        self.monitors[dst].workspaces[idx].add(tile, false, true);
        self.arrange();
    }

    /// With dynamic workspaces: closes the empty workspaces on `monitor`
    /// that sit before one in use (but not the shown one), moving the
    /// later ones up. Returns whether any closed.
    pub fn compact_workspaces(&mut self, monitor: &str) -> bool {
        if !self.opts.dynamic {
            return false;
        }
        let (opts, global) = (self.opts.clone(), self.global_kind);
        let Some(mon) = self.monitors.iter_mut().find(|m| m.name == monitor) else {
            return false;
        };
        let used = |ws: &Workspace<W>| ws.tiles().next().is_some();
        let Some(last) = mon.workspaces.iter().rposition(used) else {
            return false;
        };
        let mut changed = false;
        let mut i = 0;
        while i < last.min(mon.workspaces.len()) {
            let ws = &mon.workspaces[i];
            if i == mon.active || used(ws) || !mon.workspaces[i + 1..].iter().any(used) {
                i += 1;
                continue;
            }
            mon.workspaces.remove(i);
            let mut fresh = Workspace::new(0, &opts);
            fresh.kind = global.or(mon.kind_override).unwrap_or(opts.default_kind);
            mon.workspaces.push(fresh);
            if mon.active > i {
                mon.active -= 1;
            }
            if mon.previous > i {
                mon.previous -= 1;
            }
            changed = true;
        }
        if changed {
            for (i, ws) in mon.workspaces.iter_mut().enumerate() {
                ws.id = i as u8 + 1;
            }
            self.arrange();
        }
        changed
    }

    pub fn toggle_floating(&mut self) {
        if let Some(w) = self.focused().cloned() {
            let floating = self.tile(&w).is_some_and(|t| t.floating);
            self.set_floating(&w, !floating);
        }
    }

    pub fn set_floating(&mut self, w: &W, floating: bool) {
        let Some((m, wsi)) = self.find(w) else {
            return;
        };
        let mon = &mut self.monitors[m];
        let (working, geometry) = (mon.working_area, mon.geometry);
        let ws = &mut mon.workspaces[wsi];
        let Some(tile) = ws.tile_mut(w) else {
            return;
        };
        if tile.floating == floating {
            return;
        }
        if floating && tile.float_rect.is_none() {
            // Keep the tiled size, but no more than 60% of the screen.
            let size = Size::from((
                tile.geometry.size.w.min(working.size.w * 3 / 5),
                tile.geometry.size.h.min(working.size.h * 3 / 5),
            ));
            tile.float_rect = Some(workspace::centered(working, geometry, size));
            tile.centered = true;
        }
        ws.set_floating(w, floating);
        self.arrange();
    }

    pub fn toggle_fullscreen(&mut self) {
        if let Some(w) = self.focused().cloned() {
            let on = self.tile(&w).is_some_and(|t| !t.fullscreen);
            self.set_fullscreen(&w, on);
        }
    }

    pub fn set_fullscreen(&mut self, w: &W, on: bool) {
        if let Some((m, ws)) = self.find(w) {
            self.monitors[m].workspaces[ws].set_fullscreen(w, on);
            self.arrange();
        }
    }

    pub fn set_layout(&mut self, target: LayoutTarget) {
        let Some(ws) = self.active_monitor_mut().map(Monitor::active_workspace_mut) else {
            return;
        };
        let kind = match target {
            LayoutTarget::Set(k) => k,
            LayoutTarget::Next => ws.kind.cycle(true),
            LayoutTarget::Prev => ws.kind.cycle(false),
        };
        ws.kind = kind;
        ws.scroll_to_focused();
        if self.opts.global {
            self.global_kind = Some(kind);
            for ws in self.monitors.iter_mut().flat_map(|m| &mut m.workspaces) {
                ws.kind = kind;
                ws.scroll_to_focused();
            }
        }
        self.arrange();
    }

    /// The focused column's width in the scrolling layout.
    pub fn adjust_column_width(&mut self, adjust: Adjust<f64>) {
        let opts = self.opts.clone();
        if let Some(ws) = self.active_monitor_mut().map(Monitor::active_workspace_mut) {
            ws.adjust_column_width(adjust, &opts);
            self.arrange();
        }
    }

    /// What a Mod+right drag on `w` starts from: the master ratio, or its
    /// column's width in the scrolling layout.
    pub fn drag_ratio(&self, w: &W) -> Option<f64> {
        let (m, wsi) = self.find(w)?;
        let ws = &self.monitors[m].workspaces[wsi];
        if ws.kind == LayoutKind::Scrolling {
            ws.column_width(w, &self.opts)
        } else {
            Some(ws.master_ratio)
        }
    }

    pub fn adjust_master_ratio(&mut self, adjust: Adjust<f64>) {
        if self
            .active_monitor()
            .is_some_and(|m| m.active_workspace().kind == LayoutKind::Scrolling)
        {
            return self.adjust_column_width(adjust);
        }
        if let Some(ws) = self.active_monitor_mut().map(Monitor::active_workspace_mut) {
            ws.master_ratio = adjust.apply(ws.master_ratio).clamp(0.05, 0.95);
            self.arrange();
        }
    }

    pub fn adjust_master_count(&mut self, adjust: Adjust<i32>) {
        if let Some(ws) = self.active_monitor_mut().map(Monitor::active_workspace_mut) {
            let current = i32::try_from(ws.master_count).unwrap_or(i32::MAX);
            let wanted = match adjust {
                Adjust::Set(v) => v,
                Adjust::Delta(d) => current.saturating_add(d),
            };
            ws.master_count = wanted.clamp(0, 64) as u32;
            self.arrange();
        }
    }

    fn monitor_neighbor(&self, d: Direction) -> Option<usize> {
        let cur = self.monitors.get(self.active)?;
        neighbor(
            cur.geometry,
            self.monitors
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != self.active)
                .map(|(i, m)| (i, m.geometry)),
            d,
        )
    }

    pub fn focus_monitor(&mut self, d: Direction) {
        if let Some(i) = self.monitor_neighbor(d) {
            self.active = i;
        }
    }

    /// Moves the focused window to the active workspace of the monitor in
    /// direction `d`, and follows it there.
    pub fn move_to_monitor(&mut self, d: Direction) {
        let Some(target) = self.monitor_neighbor(d) else {
            return;
        };
        let Some(w) = self.focused().cloned() else {
            return;
        };
        let ws = self.monitors[self.active].active_workspace_mut();
        let mut tile = ws.remove(&w).expect("focused window is in its workspace");
        tile.home = None;
        self.monitors[target]
            .active_workspace_mut()
            .add(tile, false, true);
        self.active = target;
        self.arrange();
    }

    /// Moves every window of the active workspace to the same-numbered
    /// workspace of the monitor in direction `d`, and shows it there.
    pub fn move_workspace_to_monitor(&mut self, d: Direction) {
        let Some(target) = self.monitor_neighbor(d) else {
            return;
        };
        let src = &mut self.monitors[self.active];
        let id = src.active_workspace().id;
        let focused = src.active_workspace().focused().cloned();
        let tiles = src.active_workspace_mut().take_all();

        let dst = &mut self.monitors[target];
        let idx = usize::from(id - 1).min(dst.workspaces.len() - 1);
        for mut tile in tiles {
            tile.home = None;
            let focus = Some(&tile.window) == focused.as_ref();
            dst.workspaces[idx].add(tile, false, focus);
        }
        dst.switch_to(idx);
        self.active = target;
        self.arrange();
    }

    /// Mod+drag of tiled window `w` with the pointer at `pos`: it trades
    /// places with the tiled window under the pointer, or joins the monitor
    /// the pointer is on (at that window's place, or at the end of an empty
    /// workspace). Returns whether anything moved.
    pub fn drag_tiled(&mut self, w: &W, pos: Point<f64, Logical>) -> bool {
        let Some((m, wsi)) = self.find(w) else {
            return false;
        };
        let Some(from) = self.monitors[m].workspaces[wsi].tiled_index(w) else {
            return false;
        };
        let Some(target) = self.monitor_index_at(pos) else {
            return false;
        };
        let dst = self.monitors[target].active_workspace();
        let over = dst
            .visible()
            .into_iter()
            .rev()
            .find(|t| t.geometry.to_f64().contains(pos))
            .filter(|t| !t.floating && t.window != *w)
            .and_then(|t| dst.tiled_index(&t.window));

        if target == m && self.monitors[m].active == wsi {
            let Some(to) = over else {
                return false;
            };
            self.monitors[m].workspaces[wsi].swap_tiled(from, to);
        } else {
            let index = match over {
                Some(i) => i,
                None if dst.tiled().is_empty() => 0,
                None => return false,
            };
            let mut tile = self.monitors[m].workspaces[wsi]
                .remove(w)
                .expect("found above");
            tile.home = None;
            self.monitors[target]
                .active_workspace_mut()
                .insert_tiled(tile, index);
            self.active = target;
        }
        self.arrange();
        true
    }

    /// Mod+right-drag of tiled window `w`: the edge of the master area
    /// follows the pointer, which moved from `start` to `pos`. `initial` is
    /// the master ratio when the drag started.
    pub fn drag_master_ratio(
        &mut self,
        w: &W,
        initial: f64,
        start: Point<f64, Logical>,
        pos: Point<f64, Logical>,
    ) {
        let Some((m, wsi)) = self.find(w) else {
            return;
        };
        let area = self.monitors[m].working_area;
        let ws = &mut self.monitors[m].workspaces[wsi];
        let dx = (pos.x - start.x) / f64::from(area.size.w.max(1));
        let ratio = match ws.kind {
            LayoutKind::MasterStack => initial + dx,
            // The master column is centered: the edge on the side where the
            // drag started moves, the other mirrors it.
            LayoutKind::CenteredMaster => {
                let center = f64::from(area.loc.x) + f64::from(area.size.w) / 2.0;
                if start.x >= center {
                    initial + 2.0 * dx
                } else {
                    initial - 2.0 * dx
                }
            }
            // The dragged column's width.
            LayoutKind::Scrolling => {
                ws.set_column_width(w, initial + dx);
                self.arrange();
                return;
            }
            LayoutKind::Monocle | LayoutKind::Grid => return,
        };
        ws.master_ratio = ratio.clamp(0.05, 0.95);
        self.arrange();
    }

    /// `size` (without the border), or as much of it as fits on `w`'s
    /// monitor.
    pub fn fit_float_size(&self, w: &W, size: Size<i32, Logical>) -> Size<i32, Logical> {
        let Some(mon) = self.monitor_of(w) else {
            return size;
        };
        let max = mon.working_area.size;
        let border = 2 * self.opts.border;
        Size::from((
            size.w.min((max.w - border).max(1)),
            size.h.min((max.h - border).max(1)),
        ))
    }

    /// A floating window now has `size` (without the border), of its own
    /// accord. Its tile follows: around its center until the window is
    /// first moved, from its top left corner after that.
    pub fn set_float_size(&mut self, w: &W, size: Size<i32, Logical>) {
        let Some((m, wsi)) = self.find(w) else {
            return;
        };
        let border = 2 * self.opts.border;
        let size = Size::from((size.w.saturating_add(border), size.h.saturating_add(border)));
        let mon = &mut self.monitors[m];
        let (working, geometry) = (mon.working_area, mon.geometry);
        let Some(tile) = mon.workspaces[wsi].tile_mut(w).filter(|t| t.floating) else {
            return;
        };
        let loc = match tile.float_rect {
            Some(r) if !tile.centered => r.loc,
            _ => workspace::center_in(working, size) - geometry.loc,
        };
        tile.float_rect = Some(Rect::new(loc, size));
        self.arrange();
    }

    /// Moves a floating window to `global` (interactive move or resize). A
    /// window dragged onto another monitor, or held while the workspace
    /// switches, joins the workspace shown under it.
    pub fn set_float_geometry(&mut self, w: &W, global: Rect) {
        let Some((m, wsi)) = self.find(w) else {
            return;
        };
        if !self.monitors[m].workspaces[wsi]
            .tile(w)
            .is_some_and(|t| t.floating)
        {
            return;
        }
        let center = Point::<i32, Logical>::from((
            global.loc.x + global.size.w / 2,
            global.loc.y + global.size.h / 2,
        ));
        let target = self.monitor_index_at(center.to_f64()).unwrap_or(m);
        if target == m && self.monitors[m].active == wsi {
            let geo = self.monitors[m].geometry;
            self.monitors[m].workspaces[wsi].set_float_rect(w, global, geo);
        } else {
            let mut tile = self.monitors[m].workspaces[wsi]
                .remove(w)
                .expect("found above");
            let dst = &mut self.monitors[target];
            tile.float_rect = Some(Rect::new(global.loc - dst.geometry.loc, global.size));
            tile.centered = false;
            tile.home = None;
            dst.active_workspace_mut().add(tile, false, true);
            self.active = target;
        }
        self.arrange();
    }
}

/// The visible tile nearest to `from` in direction `d`, optionally only
/// among tiled windows.
fn neighbor_tile<W: LayoutElement>(
    ws: &Workspace<W>,
    from: &W,
    d: Direction,
    tiled_only: bool,
) -> Option<W> {
    let visible = ws.visible();
    let cur = visible.iter().find(|t| t.window == *from)?.geometry;
    let candidates: Vec<&Tile<W>> = visible
        .into_iter()
        .filter(|t| t.window != *from && (!tiled_only || !t.floating))
        .collect();
    neighbor(
        cur,
        candidates.iter().enumerate().map(|(i, t)| (i, t.geometry)),
        d,
    )
    .map(|i| candidates[i].window.clone())
}

/// Picks the rectangle nearest to `from` in direction `d`. Rectangles that
/// overlap `from` on the other axis win over ones that don't.
fn neighbor(
    from: Rect,
    candidates: impl Iterator<Item = (usize, Rect)>,
    d: Direction,
) -> Option<usize> {
    let center = |r: Rect| (r.loc.x * 2 + r.size.w, r.loc.y * 2 + r.size.h);
    let (cx, cy) = center(from);
    let overlaps_y =
        |r: Rect| r.loc.y < from.loc.y + from.size.h && from.loc.y < r.loc.y + r.size.h;
    let overlaps_x =
        |r: Rect| r.loc.x < from.loc.x + from.size.w && from.loc.x < r.loc.x + r.size.w;

    candidates
        .filter_map(|(i, r)| {
            let (rx, ry) = center(r);
            let (primary, secondary, overlap) = match d {
                Direction::Left => (cx - rx, (ry - cy).abs(), overlaps_y(r)),
                Direction::Right => (rx - cx, (ry - cy).abs(), overlaps_y(r)),
                Direction::Up => (cy - ry, (rx - cx).abs(), overlaps_x(r)),
                Direction::Down => (ry - cy, (rx - cx).abs(), overlaps_x(r)),
            };
            (primary > 0).then_some((!overlap, primary + secondary, i))
        })
        .min()
        .map(|(_, _, i)| i)
}
