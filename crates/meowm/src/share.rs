//! Screen sharing: picking a monitor or a window.
//!
//! Screen sharing itself goes through xdg-desktop-portal-wlr, which copies
//! frames with ext-image-copy-capture (see `image_capture`; older portals
//! use wlr-screencopy, see `screencopy`) into PipeWire. When an app asks to
//! share, the portal runs its chooser, `meowm msg pick-output`, which asks
//! the compositor over IPC; the answer goes back when the user picks.
//!
//! While picking a monitor, every monitor shows a label, the one under the
//! pointer is outlined and the others are dimmed. While picking a window,
//! the window under the pointer is outlined and everything else dimmed.
//! Tab switches between the two when the app accepts both. A click (or
//! Enter) shares what is outlined; Escape or another button cancels.

use std::collections::HashMap;

use meowm_config::Color;
use meowm_ipc::{Reply, ShareSource};
use meowm_ui::{Text, TextStyle};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{Id, Kind, solid::SolidColorRenderElement},
            utils::CommitCounter,
        },
    },
    desktop::Window,
    input::pointer::{CursorIcon, CursorImageStatus},
    output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Scale, Size},
};
use tiny_skia::{FillRule, Paint, Pixmap, Transform as SkTransform};
use tracing::info;

use crate::picture::Picture;
use crate::{
    handlers::toplevel_handle,
    layout::Rect,
    render::MeowElement,
    shaders::MeowRenderer,
    state::{Meow, State},
};

pub struct SharePicker {
    /// The IPC client waiting for the answer.
    pub requester: u64,
    /// It asked with `PickSource` (else `PickOutput`, monitors only).
    source_reply: bool,
    monitors_allowed: bool,
    windows_allowed: bool,
    mode: Mode,
    pointer: Point<f64, Logical>,
    /// The window under the pointer, while picking windows.
    hovered: Option<Window>,
    look: LabelLook,
    /// Per monitor.
    monitors: HashMap<String, Overlay>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Monitor,
    Window,
}

struct Overlay {
    label: Picture,
    /// Logical.
    size: Size<i32, Logical>,
    /// Dimming rectangles, then outline sides.
    ids: [Id; 8],
}

const DIM: [f32; 4] = [0.0, 0.0, 0.0, 0.5];
/// The outline, in logical pixels.
const OUTLINE: i32 = 4;
/// Space under a window-mode label, logical.
const LABEL_MARGIN: i32 = 48;

#[derive(Clone, Copy)]
struct Colors {
    panel: Color,
    fg: Color,
    dim: Color,
}

#[derive(Clone)]
struct LabelLook {
    colors: Colors,
    family: String,
    font_size: f32,
    radius: f32,
}

impl State {
    /// Gives the pointer to `under` (a surface and its position) where it
    /// is, without moving it.
    pub fn pointer_to(&mut self, under: Option<(WlSurface, Point<f64, Logical>)>) {
        if let Some(pointer) = self.meow.seat.get_pointer() {
            pointer.motion(
                self,
                under,
                &smithay::input::pointer::MotionEvent {
                    location: pointer.current_location(),
                    serial: smithay::utils::SERIAL_COUNTER.next_serial(),
                    time: 0,
                },
            );
            pointer.frame(self);
        }
    }

    /// Asks the user what to share, for IPC client `requester`: a monitor
    /// and/or a window. `source_reply`: answer with
    /// [`Reply::PickedSource`] (else [`Reply::Picked`]).
    pub fn start_share_picker(
        &mut self,
        requester: u64,
        monitors: bool,
        windows: bool,
        source_reply: bool,
    ) {
        if self.meow.is_locked() || self.meow.region_picker.is_some() || !(monitors || windows) {
            let reply = if source_reply {
                Reply::PickedSource(None)
            } else {
                Reply::Picked(None)
            };
            self.meow.ipc_reply(requester, Ok(reply));
            return;
        }
        // A newer request wins; the older one is cancelled.
        self.end_share_picker(None);

        let shell = &self.meow.config.shell;
        let look = LabelLook {
            colors: Colors {
                panel: shell.theme.panel,
                fg: shell.theme.foreground,
                dim: shell.theme.dim,
            },
            family: shell.font.clone(),
            font_size: shell.font_size,
            radius: shell.theme.panel_radius,
        };
        let pointer = self
            .meow
            .seat
            .get_pointer()
            .map(|p| p.current_location())
            .unwrap_or_default();
        info!(
            "asking which {} to share",
            match (monitors, windows) {
                (true, true) => "monitor or window",
                (true, false) => "monitor",
                _ => "window",
            }
        );
        self.meow.share_picker = Some(SharePicker {
            requester,
            source_reply,
            monitors_allowed: monitors,
            windows_allowed: windows,
            mode: if monitors {
                Mode::Monitor
            } else {
                Mode::Window
            },
            pointer,
            hovered: None,
            look,
            monitors: HashMap::new(),
        });
        self.meow.update_share_hover();
        self.meow.draw_share_labels();
        self.meow.cursor_status = CursorImageStatus::Named(CursorIcon::Pointer);
        // Nothing under the pointer gets its events meanwhile.
        self.pointer_to(None);
        self.queue_redraw_all();
    }

    pub fn share_picker_motion(&mut self, pos: Point<f64, Logical>) {
        let Some(picker) = &mut self.meow.share_picker else {
            return;
        };
        picker.pointer = pos;
        if self.meow.update_share_hover() {
            self.meow.draw_share_labels();
        }
        // The outline follows the pointer.
        self.queue_redraw_all();
    }

    /// The left button picks, the others cancel.
    pub fn share_picker_button(&mut self, button: u32, pressed: bool) {
        if !pressed {
            return;
        }
        if button == 0x110 {
            // Clicking next to the windows picks nothing.
            if let Some(choice) = self.share_picker_choice() {
                self.end_share_picker(Some(choice));
            }
        } else {
            self.end_share_picker(None);
        }
    }

    /// Enter picks, Tab switches between monitors and windows, Escape
    /// cancels. Returns whether the key was the picker's.
    pub fn share_picker_key(&mut self, keysym: u32) -> bool {
        use smithay::input::keyboard::keysyms;
        let Some(picker) = &mut self.meow.share_picker else {
            return false;
        };
        match keysym {
            keysyms::KEY_Escape => self.end_share_picker(None),
            keysyms::KEY_Return | keysyms::KEY_KP_Enter | keysyms::KEY_space => {
                if let Some(choice) = self.share_picker_choice() {
                    self.end_share_picker(Some(choice));
                }
            }
            keysyms::KEY_Tab | keysyms::KEY_ISO_Left_Tab
                if picker.monitors_allowed && picker.windows_allowed =>
            {
                picker.mode = match picker.mode {
                    Mode::Monitor => Mode::Window,
                    Mode::Window => Mode::Monitor,
                };
                self.meow.update_share_hover();
                self.meow.draw_share_labels();
                self.queue_redraw_all();
            }
            _ => {}
        }
        true
    }

    fn share_picker_choice(&self) -> Option<ShareSource> {
        let picker = self.meow.share_picker.as_ref()?;
        match picker.mode {
            Mode::Monitor => self
                .meow
                .layout
                .monitor_at(picker.pointer)
                .map(|m| ShareSource::Monitor(m.name.clone())),
            Mode::Window => {
                let handle = toplevel_handle(picker.hovered.as_ref()?)?;
                Some(ShareSource::Window {
                    identifier: handle.identifier(),
                    title: handle.title(),
                })
            }
        }
    }

    /// Closes the picker and answers with `choice`.
    pub fn end_share_picker(&mut self, choice: Option<ShareSource>) {
        let Some(picker) = self.meow.share_picker.take() else {
            return;
        };
        match &choice {
            Some(ShareSource::Monitor(name)) => info!("sharing {name}"),
            Some(ShareSource::Window { title, .. }) => info!("sharing the window {title:?}"),
            None => info!("screen sharing cancelled"),
        }
        self.meow.cursor_status = CursorImageStatus::default_named();
        // Give the pointer back to whatever is under it.
        let under = self
            .meow
            .seat
            .get_pointer()
            .and_then(|p| self.meow.surface_under(p.current_location()));
        self.pointer_to(under);
        self.queue_redraw_all();
        let reply = if picker.source_reply {
            Reply::PickedSource(choice)
        } else {
            Reply::Picked(choice.and_then(|c| match c {
                ShareSource::Monitor(name) => Some(name),
                ShareSource::Window { .. } => None,
            }))
        };
        self.meow.ipc_reply(picker.requester, Ok(reply));
    }
}

impl Meow {
    /// Finds the window under the pointer while picking windows. Returns
    /// whether it changed.
    fn update_share_hover(&mut self) -> bool {
        let Some(picker) = &self.share_picker else {
            return false;
        };
        let hovered = match picker.mode {
            Mode::Monitor => None,
            Mode::Window => self
                .window_under(picker.pointer)
                .filter(|w| toplevel_handle(w).is_some()),
        };
        let picker = self.share_picker.as_mut().expect("checked above");
        if picker.hovered == hovered {
            return false;
        }
        picker.hovered = hovered;
        true
    }

    /// Draws each monitor's label for what is being picked.
    fn draw_share_labels(&mut self) {
        let Some(picker) = &self.share_picker else {
            return;
        };
        let look = picker.look.clone();
        let (mode, both) = (
            picker.mode,
            picker.monitors_allowed && picker.windows_allowed,
        );
        let hovered = picker.hovered.as_ref().and_then(toplevel_handle).map(|h| {
            let (title, app) = (h.title(), h.app_id());
            match (title.is_empty(), app.is_empty()) {
                (false, false) => format!("{title} · {app}"),
                (false, true) => title,
                (true, false) => app,
                (true, true) => "A window".to_owned(),
            }
        });
        let text = self.text.get_or_insert_with(|| Text::new(&look.family));
        text.set_family(&look.family);
        let mut monitors = HashMap::new();
        for output in &self.outputs {
            let name = output.name();
            let (title, what, hint) = match mode {
                Mode::Monitor => {
                    let props = output.physical_properties();
                    let model = format!("{} {}", props.make, props.model);
                    let what = if model.trim().is_empty() || props.make == "Unknown" {
                        name.clone()
                    } else {
                        format!("{name} · {}", model.trim())
                    };
                    let hint = if both {
                        "Click it to share it · Tab to pick a window · Escape to cancel"
                    } else {
                        "Click it to share it, or press Escape to cancel"
                    };
                    ("Share this screen?", what, hint)
                }
                Mode::Window => {
                    let what = hovered
                        .clone()
                        .unwrap_or_else(|| "Point at a window".to_owned());
                    let hint = if both {
                        "Click it to share it · Tab to pick a screen · Escape to cancel"
                    } else {
                        "Click it to share it, or press Escape to cancel"
                    };
                    ("Share this window?", what, hint)
                }
            };
            let scale = output.current_scale().fractional_scale() as f32;
            let label = draw_label(
                text,
                scale,
                look.font_size,
                look.radius,
                look.colors,
                title,
                &what,
                hint,
            );
            if let Some((label, size)) = label {
                // Keep the element ids, so redrawing a label isn't a new
                // element each time.
                let ids = self
                    .share_picker
                    .as_mut()
                    .and_then(|p| p.monitors.remove(&name))
                    .map_or_else(|| std::array::from_fn(|_| Id::new()), |o| o.ids);
                monitors.insert(name, Overlay { label, size, ids });
            }
        }
        if let Some(picker) = &mut self.share_picker {
            picker.monitors = monitors;
        }
    }

    pub fn share_picker_elements<R>(
        &self,
        renderer: &mut R,
        output: &Output,
        out: &mut Vec<MeowElement<R>>,
    ) where
        R: MeowRenderer,
        R::TextureId: Clone + Send + 'static,
    {
        let Some(picker) = &self.share_picker else {
            return;
        };
        let name = output.name();
        let (Some(overlay), Some(mon)) = (picker.monitors.get(&name), self.layout.monitor(&name))
        else {
            return;
        };
        let fractional = output.current_scale().fractional_scale();
        let scale = Scale::from(fractional);
        let size = mon.geometry.size;
        let label_at = match picker.mode {
            Mode::Monitor => Point::<i32, Logical>::from((
                (size.w - overlay.size.w) / 2,
                (size.h - overlay.size.h) / 2,
            )),
            // Out of the way of the windows, mostly.
            Mode::Window => Point::<i32, Logical>::from((
                (size.w - overlay.size.w) / 2,
                (size.h - overlay.size.h - LABEL_MARGIN).max(0),
            )),
        };
        if let Ok(elem) = overlay.label.element(
            renderer,
            label_at.to_f64().to_physical(fractional),
            None,
            overlay.size,
            Kind::Unspecified,
        ) {
            out.push(MeowElement::Memory(elem));
        }
        let solid = |id: &Id, r: Rect, color: [f32; 4]| {
            MeowElement::Solid(SolidColorRenderElement::new(
                id.clone(),
                r.to_physical_precise_round(scale),
                CommitCounter::default(),
                color,
                Kind::Unspecified,
            ))
        };
        let accent = self
            .config
            .shell
            .theme
            .accent
            .unwrap_or(self.config.decoration.border.active)
            .premultiplied();
        let whole = Rect::from_size(size);

        // What gets outlined on this monitor, in its coordinates.
        let lit = match picker.mode {
            Mode::Monitor => mon
                .geometry
                .to_f64()
                .contains(picker.pointer)
                .then_some(whole),
            Mode::Window => picker.hovered.as_ref().and_then(|w| {
                if self.layout.monitor_of(w)?.name != name {
                    return None;
                }
                let r = self
                    .window_rect(self.layout.tile(w)?)
                    .intersection(mon.geometry)?;
                Some(Rect::new(r.loc - mon.geometry.loc, r.size))
            }),
        };
        let Some(lit) = lit else {
            out.push(solid(&overlay.ids[0], whole, DIM));
            return;
        };
        let (x, y, w, h, o) = (lit.loc.x, lit.loc.y, lit.size.w, lit.size.h, OUTLINE);
        let rect = |x: i32, y: i32, w: i32, h: i32| Rect::new((x, y).into(), (w, h).into());
        // The outline, inside the lit rectangle.
        let sides = [
            rect(x, y, w, o),
            rect(x, y + h - o, w, o),
            rect(x, y + o, o, h - 2 * o),
            rect(x + w - o, y + o, o, h - 2 * o),
        ];
        for (r, id) in sides.into_iter().zip(&overlay.ids[4..]) {
            out.push(solid(id, r, accent));
        }
        // Dim around it: above, below, left, right.
        let around = [
            rect(0, 0, size.w, y),
            rect(0, y + h, size.w, size.h - y - h),
            rect(0, y, x, h),
            rect(x + w, y, size.w - x - w, h),
        ];
        for (r, id) in around.into_iter().zip(&overlay.ids[..4]) {
            if r.size.w > 0 && r.size.h > 0 {
                out.push(solid(id, r, DIM));
            }
        }
    }
}

fn paint(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c.r, c.g, c.b, c.a);
    p.anti_alias = true;
    p
}

/// The label: a rounded card with a title and two lines under it.
#[allow(clippy::too_many_arguments)]
fn draw_label(
    text: &mut Text,
    scale: f32,
    font_size: f32,
    radius: f32,
    c: Colors,
    title: &str,
    what: &str,
    hint: &str,
) -> Option<(Picture, Size<i32, Logical>)> {
    let title_style = TextStyle {
        size: font_size * 1.4,
        bold: true,
        color: c.fg,
    };
    let what_style = TextStyle {
        size: font_size,
        bold: true,
        color: c.fg,
    };
    let hint_style = TextStyle {
        size: font_size,
        bold: false,
        color: c.dim,
    };
    let lines = [(title, title_style), (what, what_style), (hint, hint_style)];
    // Logical sizes.
    let (pad_x, pad_y, gap) = (28.0, 20.0, 6.0);
    let width = lines
        .iter()
        .map(|(t, s)| text.width(t, *s, scale) / scale)
        .fold(0.0_f32, f32::max);
    let heights: Vec<f32> = lines
        .iter()
        .map(|(_, s)| text.line_height(*s, scale) / scale)
        .collect();
    let w = (width + 2.0 * pad_x).ceil();
    let h = (heights.iter().sum::<f32>() + gap * 2.0 + 2.0 * pad_y).ceil();
    let (pw, ph) = ((w * scale).round() as u32, (h * scale).round() as u32);
    let mut pix = Pixmap::new(pw, ph)?;
    let card = crate::osd::rounded(0.0, 0.0, w, h, radius)?;
    pix.fill_path(
        &card,
        &paint(Color { a: 0xf5, ..c.panel }),
        FillRule::Winding,
        SkTransform::from_scale(scale, scale),
        None,
    );
    let clip = (0, 0, pw as i32, ph as i32);
    let mut y = pad_y;
    for ((t, style), lh) in lines.iter().zip(&heights) {
        let tw = text.width(t, *style, scale) / scale;
        let x = (w - tw) / 2.0;
        text.draw(&mut pix, t, *style, scale, x * scale, y * scale, clip);
        y += lh + gap;
    }
    let buffer = Picture::new(pix.data(), Fourcc::Abgr8888, (pw as i32, ph as i32));
    Some((buffer, Size::from((w as i32, h as i32))))
}
