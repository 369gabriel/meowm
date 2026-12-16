//! Icons drawn as vector paths (no icon theme needed): each is designed on
//! a 24×24 grid and scaled to the box it is given.

use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI};

use meowm_config::Color;
use tiny_skia::{FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

use crate::view::Rect;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Icon {
    /// Charge 0..=100.
    Battery {
        level: u8,
        charging: bool,
    },
    /// Signal 0..=4 bars.
    Wifi {
        bars: u8,
    },
    WifiOff,
    Ethernet,
    Bluetooth,
    BluetoothOff,
    /// Level 0..=3 waves.
    Speaker {
        level: u8,
        muted: bool,
    },
    Mic {
        muted: bool,
    },
    Power,
    Reboot,
    Suspend,
    Hibernate,
    Lock,
    Logout,
    /// Performance profile.
    Bolt,
    /// Power saver profile.
    Leaf,
    /// Balanced profile.
    Balance,
    Check,
    ChevronRight,
    Close,
    /// A small padlock (secured networks).
    Padlock,
    Headphones,
    Dots,
    /// Notifications; `off`: do not disturb.
    Bell {
        off: bool,
    },
    Search,
    /// Keyboard and pointer settings.
    Keyboard,
    /// Workspaces, windows in a grid.
    Grid,
    /// A picture: hills and a sun in a frame.
    Picture,
    /// Default apps: a window with a title bar, and an arrow opening it.
    AppWindow,
}

impl Icon {
    /// What the icon means, for screen readers (when it is all a button
    /// shows).
    pub fn description(&self) -> &'static str {
        match self {
            Self::Battery { .. } => "Battery",
            Self::Wifi { .. } => "Wi-Fi",
            Self::WifiOff => "Wi-Fi off",
            Self::Ethernet => "Wired network",
            Self::Bluetooth => "Bluetooth",
            Self::BluetoothOff => "Bluetooth off",
            Self::Speaker { muted: true, .. } => "Volume, muted",
            Self::Speaker { .. } => "Volume",
            Self::Mic { muted: true } => "Microphone, muted",
            Self::Mic { .. } => "Microphone",
            Self::Power => "Power",
            Self::Reboot => "Reboot",
            Self::Suspend => "Suspend",
            Self::Hibernate => "Hibernate",
            Self::Lock => "Lock",
            Self::Logout => "Log out",
            Self::Bolt => "Performance",
            Self::Leaf => "Power saver",
            Self::Balance => "Balanced",
            Self::Check => "Selected",
            Self::ChevronRight => "More",
            Self::Close => "Close",
            Self::Padlock => "Secured",
            Self::Headphones => "Headphones",
            Self::Dots => "More",
            Self::Bell { off: true } => "Notifications, do not disturb",
            Self::Bell { .. } => "Notifications",
            Self::Search => "Search",
            Self::Keyboard => "Keyboard",
            Self::Grid => "Workspaces",
            Self::Picture => "Picture",
            Self::AppWindow => "Default apps",
        }
    }
}

fn stroke(width: f32) -> Stroke {
    Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    }
}

/// A circular arc (radians, clockwise from +x, y down) as a new subpath.
fn arc(pb: &mut PathBuilder, cx: f32, cy: f32, r: f32, from: f32, to: f32) {
    let (sx, sy) = (cx + r * from.cos(), cy + r * from.sin());
    pb.move_to(sx, sy);
    arc_on(pb, cx, cy, r, from, to);
}

/// A circular arc continuing the current subpath (which should end at its
/// start).
fn arc_on(pb: &mut PathBuilder, cx: f32, cy: f32, r: f32, from: f32, to: f32) {
    let steps = ((to - from).abs() / FRAC_PI_2).ceil().max(1.0) as usize;
    let step = (to - from) / steps as f32;
    let k = 4.0 / 3.0 * (step / 4.0).tan();
    let pt = |a: f32| (cx + r * a.cos(), cy + r * a.sin());
    for i in 0..steps {
        let a0 = from + step * i as f32;
        let a1 = a0 + step;
        let (x0, y0) = pt(a0);
        let (x1, y1) = pt(a1);
        pb.cubic_to(
            x0 - k * r * a0.sin(),
            y0 + k * r * a0.cos(),
            x1 + k * r * a1.sin(),
            y1 - k * r * a1.cos(),
            x1,
            y1,
        );
    }
}

fn rounded(pb: &mut PathBuilder, x: f32, y: f32, w: f32, h: f32, r: f32) {
    let r = r.min(w / 2.0).min(h / 2.0);
    let k = 0.552_284_8 * r;
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
}

fn path(f: impl FnOnce(&mut PathBuilder)) -> Option<Path> {
    let mut pb = PathBuilder::new();
    f(&mut pb);
    pb.finish()
}

/// Strokes and fills on the 24×24 grid.
struct Pen<'a> {
    pixmap: &'a mut Pixmap,
    t: Transform,
    paint: Paint<'static>,
}

impl Pen<'_> {
    fn stroke(&mut self, width: f32, f: impl FnOnce(&mut PathBuilder)) {
        if let Some(p) = path(f) {
            self.pixmap
                .stroke_path(&p, &self.paint, &stroke(width), self.t, None);
        }
    }

    fn fill(&mut self, f: impl FnOnce(&mut PathBuilder)) {
        if let Some(p) = path(f) {
            self.pixmap
                .fill_path(&p, &self.paint, FillRule::Winding, self.t, None);
        }
    }

    fn with_alpha(&mut self, a: f32, f: impl FnOnce(&mut Self)) {
        let old = self.paint.clone();
        let c = old.shader.clone();
        if let tiny_skia::Shader::SolidColor(mut color) = c {
            color.apply_opacity(a);
            self.paint.set_color(color);
        }
        f(self);
        self.paint = old;
    }
}

pub fn draw(pixmap: &mut Pixmap, icon: Icon, rect: Rect, color: Color) {
    let s = rect.w.min(rect.h) / 24.0;
    let t = Transform::from_row(
        s,
        0.0,
        0.0,
        s,
        rect.x + (rect.w - 24.0 * s) / 2.0,
        rect.y + (rect.h - 24.0 * s) / 2.0,
    );
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.r, color.g, color.b, color.a);
    paint.anti_alias = true;
    let mut pen = Pen { pixmap, t, paint };
    let p = &mut pen;
    match icon {
        Icon::Battery { level, charging } => {
            p.stroke(1.8, |b| rounded(b, 2.5, 7.0, 17.0, 10.0, 2.5));
            p.fill(|b| rounded(b, 20.5, 10.0, 2.0, 4.0, 0.8));
            let w = 13.0 * f32::from(level.min(100)) / 100.0;
            if w > 0.5 {
                p.fill(|b| rounded(b, 4.5, 9.0, w, 6.0, 1.2));
            }
            if charging {
                p.with_alpha(1.0, |p| {
                    p.fill(|b| {
                        b.move_to(12.5, 4.0);
                        b.line_to(8.0, 13.0);
                        b.line_to(11.5, 13.0);
                        b.line_to(10.5, 20.0);
                        b.line_to(15.5, 11.0);
                        b.line_to(12.0, 11.0);
                        b.close();
                    });
                });
            }
        }
        Icon::Wifi { bars } => {
            let arcs = [(1, 3.0), (2, 7.0), (3, 11.0), (4, 15.0)];
            p.fill(|b| b.push_circle(12.0, 19.0, 1.6));
            for (n, r) in arcs.into_iter().skip(1) {
                let draw = |b: &mut PathBuilder| arc(b, 12.0, 19.0, r, -PI + FRAC_PI_4, -FRAC_PI_4);
                if bars >= n {
                    p.stroke(2.0, draw);
                } else {
                    p.with_alpha(0.2, |p| p.stroke(2.0, draw));
                }
            }
        }
        Icon::WifiOff => {
            p.with_alpha(0.4, |p| {
                p.fill(|b| b.push_circle(12.0, 19.0, 1.6));
                for r in [7.0, 11.0, 15.0] {
                    p.stroke(2.0, |b| arc(b, 12.0, 19.0, r, -PI + FRAC_PI_4, -FRAC_PI_4));
                }
            });
            p.stroke(2.0, |b| {
                b.move_to(4.0, 4.0);
                b.line_to(20.0, 20.0);
            });
        }
        Icon::Ethernet => {
            p.stroke(1.8, |b| {
                rounded(b, 8.5, 3.0, 7.0, 6.0, 1.0);
                b.move_to(12.0, 9.0);
                b.line_to(12.0, 13.0);
                b.move_to(5.0, 13.0);
                b.line_to(19.0, 13.0);
                b.move_to(5.0, 13.0);
                b.line_to(5.0, 16.0);
                b.move_to(19.0, 13.0);
                b.line_to(19.0, 16.0);
                rounded(b, 2.0, 16.0, 6.0, 5.0, 1.0);
                rounded(b, 16.0, 16.0, 6.0, 5.0, 1.0);
            });
        }
        Icon::Bluetooth | Icon::BluetoothOff => {
            let off = icon == Icon::BluetoothOff;
            let rune = |b: &mut PathBuilder| {
                b.move_to(7.0, 7.5);
                b.line_to(17.0, 16.5);
                b.line_to(12.0, 21.0);
                b.line_to(12.0, 3.0);
                b.line_to(17.0, 7.5);
                b.line_to(7.0, 16.5);
            };
            if off {
                p.with_alpha(0.4, |p| p.stroke(1.8, rune));
                p.stroke(2.0, |b| {
                    b.move_to(4.0, 4.0);
                    b.line_to(20.0, 20.0);
                });
            } else {
                p.stroke(1.8, rune);
            }
        }
        Icon::Speaker { level, muted } => {
            p.fill(|b| {
                b.move_to(3.0, 9.0);
                b.line_to(7.0, 9.0);
                b.line_to(12.0, 4.5);
                b.line_to(12.0, 19.5);
                b.line_to(7.0, 15.0);
                b.line_to(3.0, 15.0);
                b.close();
            });
            if muted {
                p.stroke(2.0, |b| {
                    b.move_to(16.0, 9.0);
                    b.line_to(22.0, 15.0);
                    b.move_to(22.0, 9.0);
                    b.line_to(16.0, 15.0);
                });
            } else {
                for (n, r) in [(1, 4.0), (2, 7.0), (3, 10.0)] {
                    if level >= n {
                        p.stroke(2.0, |b| arc(b, 12.5, 12.0, r, -FRAC_PI_4, FRAC_PI_4));
                    }
                }
            }
        }
        Icon::Mic { muted } => {
            p.fill(|b| rounded(b, 8.5, 2.5, 7.0, 12.5, 3.5));
            p.stroke(2.0, |b| {
                arc(b, 12.0, 11.0, 6.5, 0.0, PI);
                b.move_to(12.0, 17.5);
                b.line_to(12.0, 21.0);
                b.move_to(8.5, 21.0);
                b.line_to(15.5, 21.0);
                if muted {
                    b.move_to(4.0, 3.0);
                    b.line_to(20.0, 21.0);
                }
            });
        }
        Icon::Power => p.stroke(2.0, |b| {
            arc(b, 12.0, 13.0, 8.0, -PI / 2.0 + 0.7, 3.0 * PI / 2.0 - 0.7);
            b.move_to(12.0, 3.0);
            b.line_to(12.0, 12.0);
        }),
        Icon::Reboot => {
            p.stroke(2.0, |b| {
                arc(b, 12.0, 12.0, 8.0, -PI / 2.0 + 0.5, 3.0 * PI / 2.0 - 0.2)
            });
            p.fill(|b| {
                b.move_to(11.0, 1.0);
                b.line_to(16.0, 4.5);
                b.line_to(11.0, 8.0);
                b.close();
            });
        }
        Icon::Suspend => p.fill(|b| {
            // A crescent: the long way round a circle of radius 9, back
            // along a circle of radius 7 bulging into it.
            b.move_to(11.21, 3.0);
            arc_on(b, 12.0, 12.0, 9.0, -1.658, 0.0875 - 2.0 * PI);
            arc_on(b, 16.84, 7.16, 7.0, 0.934, 3.778);
            b.close();
        }),
        Icon::Hibernate => p.stroke(1.8, |b| {
            for i in 0..3 {
                let a = i as f32 * PI / 3.0;
                let (dx, dy) = (9.0 * a.cos(), 9.0 * a.sin());
                b.move_to(12.0 - dx, 12.0 - dy);
                b.line_to(12.0 + dx, 12.0 + dy);
            }
        }),
        Icon::Lock | Icon::Padlock => {
            p.fill(|b| rounded(b, 5.0, 11.0, 14.0, 10.0, 2.0));
            p.stroke(2.0, |b| {
                b.move_to(8.0, 11.0);
                b.line_to(8.0, 8.0);
                arc(b, 12.0, 8.0, 4.0, PI, 2.0 * PI);
                b.line_to(16.0, 11.0);
            });
        }
        Icon::Logout => p.stroke(2.0, |b| {
            b.move_to(10.0, 4.0);
            b.line_to(5.0, 4.0);
            b.line_to(5.0, 20.0);
            b.line_to(10.0, 20.0);
            b.move_to(10.0, 12.0);
            b.line_to(20.0, 12.0);
            b.move_to(16.0, 8.0);
            b.line_to(20.0, 12.0);
            b.line_to(16.0, 16.0);
        }),
        Icon::Bolt => p.fill(|b| {
            b.move_to(13.5, 2.0);
            b.line_to(5.0, 14.0);
            b.line_to(11.0, 14.0);
            b.line_to(10.0, 22.0);
            b.line_to(19.0, 10.0);
            b.line_to(13.0, 10.0);
            b.close();
        }),
        Icon::Leaf => {
            p.fill(|b| {
                b.move_to(20.0, 4.0);
                b.cubic_to(8.0, 3.0, 3.0, 10.0, 6.0, 18.0);
                b.cubic_to(14.0, 20.0, 20.0, 14.0, 20.0, 4.0);
                b.close();
            });
            p.stroke(1.6, |b| {
                b.move_to(3.0, 21.0);
                b.line_to(13.0, 11.0);
            });
        }
        Icon::Balance => p.stroke(1.8, |b| {
            b.move_to(12.0, 3.0);
            b.line_to(12.0, 20.0);
            b.move_to(7.0, 20.0);
            b.line_to(17.0, 20.0);
            b.move_to(4.0, 7.0);
            b.line_to(20.0, 7.0);
            b.move_to(4.0, 7.0);
            b.line_to(2.0, 13.0);
            b.line_to(6.0, 13.0);
            b.close();
            b.move_to(20.0, 7.0);
            b.line_to(18.0, 13.0);
            b.line_to(22.0, 13.0);
            b.close();
        }),
        Icon::Check => p.stroke(2.4, |b| {
            b.move_to(5.0, 12.5);
            b.line_to(10.0, 17.5);
            b.line_to(19.0, 7.0);
        }),
        Icon::ChevronRight => p.stroke(2.2, |b| {
            b.move_to(9.0, 5.0);
            b.line_to(16.0, 12.0);
            b.line_to(9.0, 19.0);
        }),
        Icon::Close => p.stroke(2.2, |b| {
            b.move_to(6.0, 6.0);
            b.line_to(18.0, 18.0);
            b.move_to(18.0, 6.0);
            b.line_to(6.0, 18.0);
        }),
        Icon::Headphones => {
            p.stroke(2.0, |b| {
                b.move_to(4.0, 15.0);
                b.line_to(4.0, 12.0);
                arc(b, 12.0, 12.0, 8.0, PI, 2.0 * PI);
                b.line_to(20.0, 15.0);
            });
            p.fill(|b| {
                rounded(b, 3.0, 13.0, 5.0, 8.0, 2.0);
                rounded(b, 16.0, 13.0, 5.0, 8.0, 2.0);
            });
        }
        Icon::Dots => p.fill(|b| {
            for x in [5.0, 12.0, 19.0] {
                b.push_circle(x, 12.0, 2.0);
            }
        }),
        Icon::Bell { off } => {
            p.stroke(2.0, |b| {
                b.move_to(4.5, 17.0);
                b.line_to(19.5, 17.0);
                b.move_to(5.5, 17.0);
                b.cubic_to(6.8, 15.5, 7.0, 14.0, 7.0, 11.0);
                b.cubic_to(7.0, 7.8, 9.2, 5.0, 12.0, 5.0);
                b.cubic_to(14.8, 5.0, 17.0, 7.8, 17.0, 11.0);
                b.cubic_to(17.0, 14.0, 17.2, 15.5, 18.5, 17.0);
                b.move_to(12.0, 3.0);
                b.line_to(12.0, 5.0);
                b.move_to(10.0, 20.0);
                b.cubic_to(10.6, 21.3, 13.4, 21.3, 14.0, 20.0);
                if off {
                    b.move_to(3.5, 3.5);
                    b.line_to(20.5, 20.5);
                }
            });
        }
        Icon::Search => p.stroke(2.2, |b| {
            b.push_circle(10.5, 10.5, 6.5);
            b.move_to(15.5, 15.5);
            b.line_to(20.5, 20.5);
        }),
        Icon::Keyboard => {
            p.stroke(1.8, |b| rounded(b, 2.5, 6.0, 19.0, 12.0, 2.0));
            p.fill(|b| {
                for y in [9.5, 12.5] {
                    for x in [6.0, 9.33, 12.67, 16.0] {
                        b.push_rect(
                            tiny_skia::Rect::from_xywh(x - 0.9, y - 0.9, 1.8, 1.8).unwrap(),
                        );
                    }
                }
                b.push_rect(tiny_skia::Rect::from_xywh(8.0, 14.6, 8.0, 1.8).unwrap());
            });
        }
        Icon::Grid => p.stroke(1.8, |b| {
            rounded(b, 3.5, 3.5, 7.0, 7.0, 1.5);
            rounded(b, 13.5, 3.5, 7.0, 7.0, 1.5);
            rounded(b, 3.5, 13.5, 7.0, 7.0, 1.5);
            rounded(b, 13.5, 13.5, 7.0, 7.0, 1.5);
        }),
        Icon::Picture => p.stroke(1.8, |b| {
            rounded(b, 3.0, 4.5, 18.0, 15.0, 2.5);
            b.move_to(3.5, 17.0);
            b.line_to(9.0, 11.5);
            b.line_to(13.0, 15.5);
            b.line_to(15.5, 13.0);
            b.line_to(20.5, 18.0);
            arc(b, 15.5, 9.0, 1.6, 0.0, std::f32::consts::TAU);
        }),
        Icon::AppWindow => p.stroke(1.8, |b| {
            rounded(b, 3.0, 4.0, 18.0, 16.0, 2.5);
            b.move_to(3.5, 8.5);
            b.line_to(20.5, 8.5);
            // An arrow, up and to the right.
            b.move_to(9.0, 16.5);
            b.line_to(15.0, 11.5);
            b.move_to(11.0, 11.5);
            b.line_to(15.0, 11.5);
            b.line_to(15.0, 15.5);
        }),
    }
}

/// The battery's look for a charge level.
pub fn battery(level: f64, charging: bool) -> Icon {
    Icon::Battery {
        level: level.clamp(0.0, 100.0).round() as u8,
        charging,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_draws_something() {
        let all = [
            Icon::Battery {
                level: 50,
                charging: true,
            },
            Icon::Wifi { bars: 2 },
            Icon::WifiOff,
            Icon::Ethernet,
            Icon::Bluetooth,
            Icon::BluetoothOff,
            Icon::Speaker {
                level: 2,
                muted: false,
            },
            Icon::Speaker {
                level: 0,
                muted: true,
            },
            Icon::Mic { muted: true },
            Icon::Power,
            Icon::Reboot,
            Icon::Suspend,
            Icon::Hibernate,
            Icon::Lock,
            Icon::Logout,
            Icon::Bolt,
            Icon::Leaf,
            Icon::Balance,
            Icon::Check,
            Icon::ChevronRight,
            Icon::Close,
            Icon::Padlock,
            Icon::Headphones,
            Icon::Dots,
            Icon::Bell { off: false },
            Icon::Bell { off: true },
            Icon::Search,
            Icon::Keyboard,
            Icon::Grid,
            Icon::Picture,
            Icon::AppWindow,
        ];
        for icon in all {
            let mut pix = Pixmap::new(24, 24).unwrap();
            draw(
                &mut pix,
                icon,
                Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 24.0,
                    h: 24.0,
                },
                Color::rgb(255, 255, 255),
            );
            assert!(pix.data().chunks(4).any(|p| p[3] > 0), "{icon:?} is empty");
        }
    }
}
