use meowm_ipc::LayoutKind;
use smithay::utils::{Logical, Point, Size};

use meowm_ipc::Adjust;

use super::{
    LayoutElement, Options, Rect,
    arrange::{arrange, column_px, scrolling},
};

/// One window's place in a workspace.
#[derive(Debug, Clone)]
pub struct Tile<W> {
    pub window: W,
    /// Where the window should be, in global logical coordinates. Includes
    /// the border; the compositor insets the window itself.
    pub geometry: Rect,
    /// The window covers its monitor; draw no border.
    pub fullscreen: bool,
    /// Drawn without a border (fullscreen, or alone with smart gaps).
    pub borderless: bool,
    pub floating: bool,
    /// Last floating geometry, relative to the monitor's origin.
    pub(super) float_rect: Option<Rect>,
    /// Still in the middle of the screen, where it opened floating: it
    /// stays centered if its size changes.
    pub(super) centered: bool,
    /// The monitor and workspace this window came from before its monitor was
    /// unplugged; it goes back when that monitor returns.
    pub(super) home: Option<(String, u8)>,
    /// Its column's share of the width in the scrolling layout, once
    /// changed from the default.
    pub(super) column_width: Option<f64>,
}

impl<W> Tile<W> {
    pub(super) fn new(window: W) -> Self {
        Self {
            window,
            geometry: Rect::default(),
            fullscreen: false,
            borderless: false,
            floating: false,
            float_rect: None,
            centered: false,
            home: None,
            column_width: None,
        }
    }
}

#[derive(Debug)]
pub struct Workspace<W> {
    /// 1-based number shown to the user.
    pub id: u8,
    pub kind: LayoutKind,
    pub master_ratio: f64,
    pub master_count: u32,
    tiled: Vec<Tile<W>>,
    /// Bottom to top.
    floating: Vec<Tile<W>>,
    fullscreen: Option<W>,
    /// Most recently focused last; the last entry is the focused window.
    focus_history: Vec<W>,
    /// Scrolling layout: how far into the strip the monitor looks.
    view: i32,
    /// Scrolling layout: the window to bring into view at the next arrange.
    scroll_to: Option<W>,
}

impl<W: LayoutElement> Workspace<W> {
    pub fn new(id: u8, opts: &Options) -> Self {
        Self {
            id,
            kind: opts.default_kind,
            master_ratio: opts.master_ratio,
            master_count: opts.master_count,
            tiled: Vec::new(),
            floating: Vec::new(),
            fullscreen: None,
            focus_history: Vec::new(),
            view: 0,
            scroll_to: None,
        }
    }

    pub fn tiles(&self) -> impl Iterator<Item = &Tile<W>> {
        self.tiled.iter().chain(&self.floating)
    }

    pub(super) fn tiles_mut(&mut self) -> impl Iterator<Item = &mut Tile<W>> {
        self.tiled.iter_mut().chain(&mut self.floating)
    }

    pub fn tiled(&self) -> &[Tile<W>] {
        &self.tiled
    }

    pub fn contains(&self, w: &W) -> bool {
        self.tiles().any(|t| t.window == *w)
    }

    pub fn tile(&self, w: &W) -> Option<&Tile<W>> {
        self.tiles().find(|t| t.window == *w)
    }

    pub(super) fn tile_mut(&mut self, w: &W) -> Option<&mut Tile<W>> {
        self.tiles_mut().find(|t| t.window == *w)
    }

    pub fn focused(&self) -> Option<&W> {
        self.focus_history.last()
    }

    pub fn fullscreen(&self) -> Option<&W> {
        self.fullscreen.as_ref()
    }

    /// Makes `w` the focused window and raises it if it floats.
    pub(super) fn focus(&mut self, w: &W) {
        self.focus_with(w, true);
    }

    /// Makes `w` the focused window, optionally raising it if it floats.
    pub(super) fn focus_with(&mut self, w: &W, raise: bool) {
        if !self.contains(w) {
            return;
        }
        self.focus_history.retain(|x| x != w);
        self.focus_history.push(w.clone());
        if !raise {
            // Focus following the mouse doesn't scroll: the window would
            // slide away under the pointer.
            return;
        }
        self.scroll_to = Some(w.clone());
        if let Some(i) = self.floating.iter().position(|t| t.window == *w) {
            let tile = self.floating.remove(i);
            self.floating.push(tile);
        }
    }

    /// Adds a tile. Tiled windows join the stack (or become the master);
    /// floating ones go on top.
    pub(super) fn add(&mut self, tile: Tile<W>, as_master: bool, focus: bool) {
        let w = tile.window.clone();
        if tile.floating {
            self.floating.push(tile);
        } else if self.kind == LayoutKind::Scrolling {
            // A new column opens next to the focused one.
            let at = self
                .focused()
                .and_then(|f| self.tiled_index(f))
                .map_or(self.tiled.len(), |i| i + 1);
            self.tiled.insert(at, tile);
        } else if as_master {
            self.tiled.insert(0, tile);
        } else {
            self.tiled.push(tile);
        }
        if focus {
            self.scroll_to = Some(w.clone());
            self.focus_history.push(w);
        } else {
            // Unfocused windows still need a place in the history, below the
            // focused one, so closing the focused window can reach them.
            self.focus_history.insert(0, w);
        }
    }

    /// Adds a tiled tile at `index` among the tiled windows, focused.
    pub(super) fn insert_tiled(&mut self, mut tile: Tile<W>, index: usize) {
        tile.floating = false;
        self.focus_history.push(tile.window.clone());
        self.scroll_to = Some(tile.window.clone());
        self.tiled.insert(index.min(self.tiled.len()), tile);
    }

    pub(super) fn remove(&mut self, w: &W) -> Option<Tile<W>> {
        let tile = if let Some(i) = self.tiled.iter().position(|t| t.window == *w) {
            self.tiled.remove(i)
        } else {
            let i = self.floating.iter().position(|t| t.window == *w)?;
            self.floating.remove(i)
        };
        let was_focused = self.focused() == Some(w);
        self.focus_history.retain(|x| x != w);
        if self.fullscreen.as_ref() == Some(w) {
            self.fullscreen = None;
        }
        if was_focused {
            self.scroll_to = self.focused().cloned();
        }
        Some(tile)
    }

    pub(super) fn set_fullscreen(&mut self, w: &W, on: bool) {
        if on && self.contains(w) {
            self.fullscreen = Some(w.clone());
        } else if self.fullscreen.as_ref() == Some(w) {
            self.fullscreen = None;
        }
    }

    pub(super) fn set_floating(&mut self, w: &W, floating: bool) {
        let in_tiled = self.tiled.iter().position(|t| t.window == *w);
        let in_floating = self.floating.iter().position(|t| t.window == *w);
        match (floating, in_tiled, in_floating) {
            (true, Some(i), _) => {
                let mut tile = self.tiled.remove(i);
                tile.floating = true;
                self.floating.push(tile);
            }
            (false, _, Some(i)) => {
                let mut tile = self.floating.remove(i);
                tile.floating = false;
                self.tiled.push(tile);
                self.scroll_to = Some(w.clone());
            }
            _ => {}
        }
    }

    /// Index of `w` among the tiled windows.
    pub fn tiled_index(&self, w: &W) -> Option<usize> {
        self.tiled.iter().position(|t| t.window == *w)
    }

    pub(super) fn swap_tiled(&mut self, a: usize, b: usize) {
        self.tiled.swap(a, b);
        self.scroll_to = self.focused().cloned();
    }

    /// Brings the focused window into view at the next arrange (scrolling
    /// layout).
    pub(super) fn scroll_to_focused(&mut self) {
        self.scroll_to = self.focused().cloned();
    }

    /// `w`'s column's share of the width (scrolling layout).
    pub(super) fn column_width(&self, w: &W, opts: &Options) -> Option<f64> {
        let tile = self.tiled.iter().find(|t| t.window == *w)?;
        Some(tile.column_width.unwrap_or(opts.column_width))
    }

    /// Sets `w`'s column's share of the width, and keeps it in view.
    pub(super) fn set_column_width(&mut self, w: &W, share: f64) {
        if let Some(tile) = self.tiled.iter_mut().find(|t| t.window == *w) {
            tile.column_width = Some(share.clamp(0.1, 1.0));
            self.scroll_to = Some(w.clone());
        }
    }

    /// Changes the focused column's width.
    pub(super) fn adjust_column_width(&mut self, adjust: Adjust<f64>, opts: &Options) {
        if let Some(w) = self.focused().cloned()
            && let Some(current) = self.column_width(&w, opts)
        {
            // Rounded, so steps land on round shares (0.5, not 0.49999).
            let share = (adjust.apply(current) * 1000.0).round() / 1000.0;
            self.set_column_width(&w, share);
        }
    }

    /// The tiles drawn on screen, bottom to top.
    pub fn visible(&self) -> Vec<&Tile<W>> {
        let focused = self.focused();
        if let Some(fs) = &self.fullscreen {
            // A fullscreen window hides the rest, except a floating window the
            // user focused on purpose.
            let mut out: Vec<&Tile<W>> = self.tile(fs).into_iter().collect();
            if let Some(f) = focused.filter(|f| *f != fs) {
                out.extend(self.floating.iter().filter(|t| t.window == *f));
            }
            return out;
        }

        let mut out: Vec<&Tile<W>> = if self.kind == LayoutKind::Monocle {
            // Only the most recently focused tiled window shows.
            let top = self
                .focus_history
                .iter()
                .rev()
                .find_map(|w| self.tiled.iter().find(|t| t.window == *w))
                .or_else(|| self.tiled.first());
            top.into_iter().collect()
        } else {
            self.tiled.iter().collect()
        };
        out.extend(&self.floating);
        out
    }

    /// The tiling area and inner gap for `n` tiled windows, and whether smart
    /// gaps are in effect.
    fn tiling_area(&self, n: usize, working: Rect, opts: &Options) -> (Rect, i32, bool) {
        let alone = n == 1 || self.kind == LayoutKind::Monocle;
        let smart = opts.smart_gaps && alone;
        let (outer, inner) = if smart {
            (0, 0)
        } else {
            (opts.gap_outer, opts.gap_inner)
        };
        let area = Rect::new(
            (working.loc.x + outer, working.loc.y + outer).into(),
            (
                (working.size.w - 2 * outer).max(1),
                (working.size.h - 2 * outer).max(1),
            )
                .into(),
        );
        (area, inner, smart)
    }

    /// The tile a new tiled window would get, and whether it is borderless.
    pub(super) fn predict_new_tiled(&self, working: Rect, opts: &Options) -> (Rect, bool) {
        let n = self.tiled.len() + 1;
        let (area, inner, smart) = self.tiling_area(n, working, opts);
        let rects = arrange(
            self.kind,
            n,
            area,
            self.master_ratio,
            self.master_count as usize,
            inner,
        );
        if self.kind == LayoutKind::Scrolling {
            let w = column_px(opts.column_width, area, inner);
            return (Rect::new(area.loc, (w, area.size.h).into()), smart);
        }
        let idx = if opts.new_is_master { 0 } else { n - 1 };
        (rects[idx], smart)
    }

    /// Computes every tile's geometry.
    pub(super) fn arrange(&mut self, monitor: Rect, working: Rect, opts: &Options) {
        let n = self.tiled.len();
        let (area, inner, smart) = self.tiling_area(n, working, opts);
        let rects = if self.kind == LayoutKind::Scrolling {
            let widths: Vec<f64> = self
                .tiled
                .iter()
                .map(|t| t.column_width.unwrap_or(opts.column_width))
                .collect();
            let show = self.scroll_to.take().and_then(|w| self.tiled_index(&w));
            let (rects, view) =
                scrolling(&widths, show, opts.center_focused, self.view, area, inner);
            self.view = view;
            rects
        } else {
            self.scroll_to = None;
            arrange(
                self.kind,
                n,
                area,
                self.master_ratio,
                self.master_count as usize,
                inner,
            )
        };
        for (tile, rect) in self.tiled.iter_mut().zip(rects) {
            tile.geometry = rect;
            tile.fullscreen = false;
            tile.borderless = smart;
        }

        for tile in &mut self.floating {
            let rel = tile.float_rect.unwrap_or_else(|| {
                tile.centered = true;
                let border = Size::from((2 * opts.border, 2 * opts.border));
                centered(working, monitor, tile.window.floating_size_hint() + border)
            });
            let rel = clamp_into(rel, Rect::from_size(monitor.size));
            tile.float_rect = Some(rel);
            tile.geometry = Rect::new(rel.loc + monitor.loc, rel.size);
            tile.fullscreen = false;
            tile.borderless = false;
        }

        if let Some(fs) = self.fullscreen.clone()
            && let Some(tile) = self.tile_mut(&fs)
        {
            tile.geometry = monitor;
            tile.fullscreen = true;
            tile.borderless = true;
        }
    }

    /// Sets a floating tile's geometry from global coordinates.
    pub(super) fn set_float_rect(&mut self, w: &W, global: Rect, monitor: Rect) {
        if let Some(tile) = self.floating.iter_mut().find(|t| t.window == *w) {
            tile.float_rect = Some(Rect::new(global.loc - monitor.loc, global.size));
            tile.centered = false;
        }
    }

    pub(super) fn take_all(&mut self) -> Vec<Tile<W>> {
        self.fullscreen = None;
        self.focus_history.clear();
        let mut out = std::mem::take(&mut self.tiled);
        out.append(&mut self.floating);
        out
    }
}

/// A rect of `size` centered in `working`, relative to `monitor`'s origin.
/// Oversized windows are shrunk to fit.
pub(super) fn centered(working: Rect, monitor: Rect, size: Size<i32, Logical>) -> Rect {
    let size = Size::from((
        size.w.clamp(1, working.size.w.max(1)),
        size.h.clamp(1, working.size.h.max(1)),
    ));
    Rect::new(center_in(working, size) - monitor.loc, size)
}

/// Where a rect of `size` goes to be in the middle of `working`. One that
/// is too big starts at its top left, so its top stays on screen.
pub(super) fn center_in(working: Rect, size: Size<i32, Logical>) -> Point<i32, Logical> {
    Point::from((
        working.loc.x + ((working.size.w - size.w) / 2).max(0),
        working.loc.y + ((working.size.h - size.h) / 2).max(0),
    ))
}

/// Moves `r` so at least part of it stays inside `bounds` (a window dragged
/// off-screen can always be grabbed again).
fn clamp_into(r: Rect, bounds: Rect) -> Rect {
    const KEEP: i32 = 32;
    let min_x = bounds.loc.x - r.size.w + KEEP;
    let max_x = bounds.loc.x + bounds.size.w - KEEP;
    let min_y = bounds.loc.y;
    let max_y = bounds.loc.y + bounds.size.h - KEEP;
    let x = r.loc.x.clamp(min_x.min(max_x), max_x.max(min_x));
    let y = r.loc.y.clamp(min_y.min(max_y), max_y.max(min_y));
    Rect::new((x, y).into(), r.size)
}
