//! Monitor helpers that need no hardware: identity, scale and placement in
//! the global space.

use meowm_config::Side;
use smithay::{
    output::Output,
    utils::{Logical, Point, Size},
};

use crate::layout::Rect;

/// A monitor's "make model serial", kept in its `Output`'s user data.
pub struct OutputDescription(pub String);

/// A monitor's stable identity: its description, or its connector name if
/// it reported none.
pub fn description(output: &Output) -> String {
    output
        .user_data()
        .get::<OutputDescription>()
        .map(|d| d.0.clone())
        .unwrap_or_else(|| output.name())
}

/// "make model serial" with `Unknown` for missing parts, formatted as niri
/// does so its output names carry over. `None` if the monitor reported
/// none of them.
pub fn format_description(
    make: Option<&str>,
    model: Option<&str>,
    serial: Option<&str>,
) -> Option<String> {
    if make.is_none() && model.is_none() && serial.is_none() {
        return None;
    }
    let part = |s: Option<&str>| {
        s.map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Unknown")
            .to_owned()
    };
    Some(format!("{} {} {}", part(make), part(model), part(serial)))
}

/// A scale for a monitor whose config sets none, from its pixel density.
///
/// Aims for about 125 pixels per inch at scale 1, in steps of 0.25, never
/// below 1. Among close candidates it prefers one that gives a whole
/// logical size, which keeps fractional scaling crisp. Monitors that report
/// no (or a nonsensical) physical size get 1.
pub fn guess_scale(mode: Size<i32, Logical>, physical_mm: Size<i32, Logical>) -> f64 {
    const TARGET_DPI: f64 = 125.0;
    if physical_mm.w < 100 || physical_mm.h < 60 || mode.w <= 0 || mode.h <= 0 {
        return 1.0;
    }
    let dpi = f64::from(mode.w) / (f64::from(physical_mm.w) / 25.4);
    let ideal = (dpi / TARGET_DPI).clamp(1.0, 4.0);
    let whole = |s: f64| {
        let (w, h) = (f64::from(mode.w) / s, f64::from(mode.h) / s);
        w.fract() == 0.0 && h.fract() == 0.0
    };
    let nearest = (ideal * 4.0).round() / 4.0;
    // The nearest quarter step, or a neighbor within 0.25 that divides evenly.
    [nearest, nearest - 0.25, nearest + 0.25]
        .into_iter()
        .filter(|s| *s >= 1.0 && *s <= 4.0)
        .find(|s| whole(*s))
        .unwrap_or(nearest.max(1.0))
}

/// A monitor's logical size and, if configured, its position.
pub type Placement = (Size<i32, Logical>, Option<Point<i32, Logical>>);

/// Positions for monitors, given their logical sizes and configured
/// positions. Monitors without one go on `side` of the others, in order.
pub fn arrange(monitors: &[Placement], side: Side) -> Vec<Point<i32, Logical>> {
    let mut placed: Vec<Rect> = monitors
        .iter()
        .filter_map(|(size, pos)| pos.map(|p| Rect::new(p, *size)))
        .collect();
    monitors
        .iter()
        .map(|(size, pos)| {
            if let Some(p) = pos {
                return *p;
            }
            let p = next_to(&placed, *size, side);
            placed.push(Rect::new(p, *size));
            p
        })
        .collect()
}

fn next_to(placed: &[Rect], size: Size<i32, Logical>, side: Side) -> Point<i32, Logical> {
    if placed.is_empty() {
        return (0, 0).into();
    }
    let left = placed.iter().map(|r| r.loc.x).min().unwrap_or(0);
    let top = placed.iter().map(|r| r.loc.y).min().unwrap_or(0);
    let right = placed.iter().map(|r| r.loc.x + r.size.w).max().unwrap_or(0);
    let bottom = placed.iter().map(|r| r.loc.y + r.size.h).max().unwrap_or(0);
    match side {
        Side::Right => (right, top),
        Side::Left => (left - size.w, top),
        Side::Below => (left, bottom),
        Side::Above => (left, top - size.h),
    }
    .into()
}

/// Problems with an arrangement worth a warning: monitors that overlap,
/// and monitors that touch no other (the pointer can't cross to them).
pub fn check_arrangement(monitors: &[(String, Rect)]) -> Vec<String> {
    let mut problems = Vec::new();
    for (i, (a, ra)) in monitors.iter().enumerate() {
        for (b, rb) in &monitors[i + 1..] {
            if ra.overlaps(*rb) {
                problems.push(format!("monitors {a} and {b} overlap"));
            }
        }
    }
    if monitors.len() > 1 {
        for (a, ra) in monitors {
            let touches = monitors.iter().any(|(b, rb)| b != a && touching(*ra, *rb));
            if !touches {
                problems.push(format!(
                    "monitor {a} doesn't touch any other: the pointer can't move onto it"
                ));
            }
        }
    }
    problems
}

/// Whether two rectangles share an edge segment (or overlap).
fn touching(a: Rect, b: Rect) -> bool {
    let (ax2, ay2) = (a.loc.x + a.size.w, a.loc.y + a.size.h);
    let (bx2, by2) = (b.loc.x + b.size.w, b.loc.y + b.size.h);
    let x_overlap = a.loc.x < bx2 && b.loc.x < ax2;
    let y_overlap = a.loc.y < by2 && b.loc.y < ay2;
    let x_adjacent = ax2 == b.loc.x || bx2 == a.loc.x;
    let y_adjacent = ay2 == b.loc.y || by2 == a.loc.y;
    (x_adjacent && y_overlap) || (y_adjacent && x_overlap) || (x_overlap && y_overlap)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(w: i32, h: i32) -> Size<i32, Logical> {
        (w, h).into()
    }

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn descriptions_match_niri() {
        assert_eq!(
            format_description(
                Some("LG Electronics"),
                Some("LG ULTRAGEAR"),
                Some("606AZFM93011")
            )
            .as_deref(),
            Some("LG Electronics LG ULTRAGEAR 606AZFM93011")
        );
        assert_eq!(
            format_description(Some("BOE"), Some("0x0BCA"), None).as_deref(),
            Some("BOE 0x0BCA Unknown")
        );
        assert_eq!(format_description(None, None, None), None);
    }

    #[test]
    fn scale_follows_pixel_density() {
        // 14" 1920x1200 laptop (~162 dpi).
        assert_eq!(guess_scale(size(1920, 1200), size(301, 188)), 1.25);
        // 24" 1080p desktop monitor.
        assert_eq!(guess_scale(size(1920, 1080), size(531, 299)), 1.0);
        // 13" 2560x1600 (~227 dpi): 1.75 gives fractional sizes, 2 doesn't.
        let s = guess_scale(size(2560, 1600), size(286, 179));
        assert!(s == 1.75 || s == 2.0, "{s}");
        // 15.6" 4K.
        assert_eq!(guess_scale(size(3840, 2160), size(344, 194)), 2.0);
        // Projectors and TVs often report no or bogus sizes.
        assert_eq!(guess_scale(size(3840, 2160), size(0, 0)), 1.0);
        assert_eq!(guess_scale(size(1920, 1080), size(16, 9)), 1.0);
    }

    #[test]
    fn unpositioned_monitors_are_arranged() {
        let p = arrange(
            &[(size(1920, 1080), None), (size(1536, 960), None)],
            Side::Right,
        );
        assert_eq!(p, vec![(0, 0).into(), (1920, 0).into()]);

        // Fixed positions are kept; the others go next to them.
        let p = arrange(
            &[
                (size(1536, 960), None),
                (size(1920, 1080), Some((0, 0).into())),
                (size(1920, 1080), Some((1920, 0).into())),
            ],
            Side::Below,
        );
        assert_eq!(p[0], (0, 1080).into());
        assert_eq!(p[1], (0, 0).into());

        let p = arrange(
            &[(size(100, 100), Some((0, 0).into())), (size(50, 80), None)],
            Side::Left,
        );
        assert_eq!(p[1], (-50, 0).into());
        let p = arrange(
            &[(size(100, 100), Some((0, 0).into())), (size(50, 80), None)],
            Side::Above,
        );
        assert_eq!(p[1], (0, -80).into());
    }

    #[test]
    fn arrangement_problems_are_found() {
        // LG top left, laptop below it, Philips right of the laptop.
        let ok = [
            ("LG".to_owned(), rect(0, 0, 1920, 1080)),
            ("eDP-1".to_owned(), rect(0, 1080, 1536, 960)),
            ("Philips".to_owned(), rect(1536, 1080, 1920, 1080)),
        ];
        let problems = check_arrangement(&ok);
        assert!(problems.is_empty(), "{problems:?}");

        // Philips placed for an unscaled laptop: it meets the others only
        // at a corner, which the pointer can't cross.
        let corner = [
            ("LG".to_owned(), rect(0, 0, 1920, 1080)),
            ("eDP-1".to_owned(), rect(0, 1080, 1536, 960)),
            ("Philips".to_owned(), rect(1920, 1080, 1920, 1080)),
        ];
        let problems = check_arrangement(&corner);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("Philips"));

        let overlapping = [
            ("A".to_owned(), rect(0, 0, 1920, 1080)),
            ("B".to_owned(), rect(1000, 0, 1920, 1080)),
        ];
        assert!(check_arrangement(&overlapping)[0].contains("overlap"));

        let apart = [
            ("A".to_owned(), rect(0, 0, 1920, 1080)),
            ("B".to_owned(), rect(2000, 0, 1920, 1080)),
        ];
        let problems = check_arrangement(&apart);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[0].contains("doesn't touch"));
        assert!(check_arrangement(&apart[..1]).is_empty());
    }
}
