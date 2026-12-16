//! Pure tiling functions: given a window count and an area, return one
//! rectangle per window. No state, no side effects.

use meowm_ipc::LayoutKind;

use super::Rect;

/// Arranges `n` tiled windows inside `area` (already shrunk by the outer
/// gaps), with `gap` logical pixels between neighbors.
pub fn arrange(
    kind: LayoutKind,
    n: usize,
    area: Rect,
    master_ratio: f64,
    master_count: usize,
    gap: i32,
) -> Vec<Rect> {
    if n == 0 {
        return Vec::new();
    }
    match kind {
        LayoutKind::MasterStack => master_stack(n, area, master_ratio, master_count, gap),
        LayoutKind::Monocle => vec![area; n],
        LayoutKind::Grid => grid(n, area, gap),
        LayoutKind::CenteredMaster => centered_master(n, area, master_ratio, master_count, gap),
    }
}

/// Splits `total` into `parts` lengths separated by `gap`, distributing the
/// remainder to the first parts so the lengths add up exactly.
fn split_lengths(total: i32, parts: usize, gap: i32) -> Vec<i32> {
    let parts_i = parts as i32;
    let usable = (total - gap * (parts_i - 1)).max(parts_i);
    let base = usable / parts_i;
    let extra = usable % parts_i;
    (0..parts_i).map(|i| base + i32::from(i < extra)).collect()
}

fn column(area: Rect, n: usize, gap: i32) -> Vec<Rect> {
    let mut y = area.loc.y;
    split_lengths(area.size.h, n, gap)
        .into_iter()
        .map(|h| {
            let r = Rect::new((area.loc.x, y).into(), (area.size.w, h).into());
            y += h + gap;
            r
        })
        .collect()
}

/// Splits `area` horizontally into columns with the given widths.
fn columns(area: Rect, widths: &[i32], gap: i32) -> Vec<Rect> {
    let mut x = area.loc.x;
    widths
        .iter()
        .map(|&w| {
            let r = Rect::new((x, area.loc.y).into(), (w, area.size.h).into());
            x += w + gap;
            r
        })
        .collect()
}

/// Width of the master column: `ratio` of the width left after the gap.
fn master_width(total: i32, ratio: f64, gap: i32, other_columns: i32) -> i32 {
    let usable = total - gap * other_columns;
    ((f64::from(usable) * ratio).round() as i32).clamp(1, usable.max(1))
}

fn master_stack(n: usize, area: Rect, ratio: f64, master_count: usize, gap: i32) -> Vec<Rect> {
    let masters = master_count.min(n);
    let stack = n - masters;
    if masters == 0 || stack == 0 {
        return column(area, n, gap);
    }
    let mw = master_width(area.size.w, ratio, gap, 1);
    let sw = (area.size.w - gap - mw).max(1);
    let cols = columns(area, &[mw, sw], gap);
    let mut out = column(cols[0], masters, gap);
    out.extend(column(cols[1], stack, gap));
    out
}

fn grid(n: usize, area: Rect, gap: i32) -> Vec<Rect> {
    let cols = (n as f64).sqrt().ceil() as usize;
    let rows = n.div_ceil(cols);
    let row_rects = column(area, rows, gap);
    let mut out = Vec::with_capacity(n);
    for (i, row) in row_rects.into_iter().enumerate() {
        // The last row may hold fewer windows; they stretch to fill it.
        let in_row = if i == rows - 1 {
            n - cols * (rows - 1)
        } else {
            cols
        };
        let widths = split_lengths(row.size.w, in_row, gap);
        out.extend(columns(row, &widths, gap));
    }
    out
}

/// Masters in a centered column, the stack alternating right then left.
fn centered_master(n: usize, area: Rect, ratio: f64, master_count: usize, gap: i32) -> Vec<Rect> {
    let masters = master_count.min(n);
    let stack = n - masters;
    if masters == 0 || stack <= 1 {
        return master_stack(n, area, ratio, master_count, gap);
    }
    let mw = master_width(area.size.w, ratio, gap, 2);
    let side_total = (area.size.w - mw - 2 * gap).max(2);
    let left_w = side_total / 2;
    let right_w = side_total - left_w;
    let cols = columns(area, &[left_w, mw, right_w], gap);

    let right_n = stack.div_ceil(2);
    let left_n = stack / 2;
    let mut right = column(cols[2], right_n, gap).into_iter();
    let mut left = column(cols[0], left_n, gap).into_iter();

    let mut out = column(cols[1], masters, gap);
    for i in 0..stack {
        let next = if i % 2 == 0 {
            right.next()
        } else {
            left.next()
        };
        out.push(next.expect("column sizes match the stack"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> Rect {
        Rect::new((10, 20).into(), (1900, 1040).into())
    }

    fn assert_sane(rects: &[Rect], area: Rect, gap: i32, kind: LayoutKind) {
        for r in rects {
            assert!(r.size.w > 0 && r.size.h > 0, "{kind:?}: empty rect {r:?}");
            assert!(area.contains_rect(*r), "{kind:?}: {r:?} outside {area:?}");
        }
        if kind == LayoutKind::Monocle {
            return;
        }
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                assert!(!a.overlaps(*b), "{kind:?}: {a:?} overlaps {b:?}");
                // Neighbors keep at least the gap between them.
                let grown = Rect::new(
                    (a.loc.x - gap + 1, a.loc.y - gap + 1).into(),
                    (a.size.w + 2 * gap - 2, a.size.h + 2 * gap - 2).into(),
                );
                if gap > 0 {
                    assert!(
                        !grown.overlaps(*b),
                        "{kind:?}: gap too small between {a:?} and {b:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn every_layout_fills_without_overlap() {
        for kind in LayoutKind::ALL {
            for gap in [0, 6] {
                for masters in [0, 1, 2, 3] {
                    for n in 0..=20 {
                        let rects = arrange(kind, n, area(), 0.55, masters, gap);
                        assert_eq!(rects.len(), n);
                        assert_sane(&rects, area(), gap, kind);
                    }
                }
            }
        }
    }

    #[test]
    fn single_window_fills_the_area() {
        for kind in LayoutKind::ALL {
            assert_eq!(arrange(kind, 1, area(), 0.55, 1, 6), vec![area()]);
        }
    }

    #[test]
    fn master_stack_splits_by_ratio() {
        let r = arrange(LayoutKind::MasterStack, 3, area(), 0.5, 1, 10);
        // (1900 - 10) / 2 = 945 for the master, the rest for the stack.
        assert_eq!(r[0], Rect::new((10, 20).into(), (945, 1040).into()));
        assert_eq!(r[1].loc.x, 10 + 945 + 10);
        assert_eq!(r[1].size.w, 945);
        assert_eq!(r[1].size.h + r[2].size.h + 10, 1040);
        assert_eq!(r[2].loc.y + r[2].size.h, 20 + 1040);
    }

    #[test]
    fn lengths_add_up_exactly() {
        for total in [1000, 1001, 1003] {
            for parts in 1..7 {
                let l = split_lengths(total, parts, 7);
                assert_eq!(l.iter().sum::<i32>() + 7 * (parts as i32 - 1), total);
            }
        }
    }

    #[test]
    fn grid_last_row_stretches() {
        let r = arrange(LayoutKind::Grid, 5, area(), 0.5, 1, 0);
        // 3 columns, 2 rows: the last row holds 2 wider windows.
        assert!(
            (r[0].size.w - r[1].size.w).abs() <= 1,
            "leftover pixels spread out"
        );
        assert!(r[3].size.w > r[0].size.w);
        assert_eq!(r[3].size.w + r[4].size.w, area().size.w);
    }

    #[test]
    fn centered_master_puts_master_in_the_middle() {
        let r = arrange(LayoutKind::CenteredMaster, 4, area(), 0.5, 1, 0);
        assert!(r[0].loc.x > area().loc.x);
        assert!(r[1].loc.x > r[0].loc.x, "first stack window goes right");
        assert!(r[2].loc.x < r[0].loc.x, "second stack window goes left");
    }
}
