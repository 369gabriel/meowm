//! Screen sharing: the monitor picker.
//!
//! Screen sharing itself goes through xdg-desktop-portal-wlr, which copies
//! frames with wlr-screencopy (see `screencopy`) into PipeWire. When an app
//! asks to share a screen, the portal runs its chooser, `meowm msg
//! pick-output`, which asks the compositor over IPC; the answer goes back
//! when the user picks.
//!
//! While picking, every monitor shows a label, the one under the pointer is
//! outlined and the others are dimmed. A click (or Enter) shares the monitor
//! under the pointer; Escape or another button cancels.

use std::collections::HashMap;

use meowm_config::Color;
use meowm_ipc::Reply;
use meowm_ui::{Text, TextStyle};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{
                Id, Kind,
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                solid::SolidColorRenderElement,
            },
            utils::CommitCounter,
        },
    },
    input::pointer::{CursorIcon, CursorImageStatus},
    output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Scale, Size, Transform},
};
use tiny_skia::{FillRule, Paint, Pixmap, Transform as SkTransform};
use tracing::info;

use crate::{
    layout::Rect,
    render::MeowElement,
    shaders::MeowRenderer,
    state::{Meow, State},
};

pub struct SharePicker {
    /// The IPC client waiting for the answer.
    pub requester: u64,
    pointer: Point<f64, Logical>,
    monitors: HashMap<String, Overlay>,
}

struct Overlay {
    label: MemoryRenderBuffer,
    /// Logical.
    size: Size<i32, Logical>,
    /// The dimming rectangle, then the outline's 4 sides.
    ids: [Id; 5],
}

const DIM: [f32; 4] = [0.0, 0.0, 0.0, 0.5];
/// The outline, in logical pixels.
const OUTLINE: i32 = 4;

#[derive(Clone, Copy)]
struct Colors {
    panel: Color,
    fg: Color,
    dim: Color,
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

    /// Asks the user which monitor to share, for IPC client `requester`.
    pub fn start_share_picker(&mut self, requester: u64) {
        if self.meow.is_locked() || self.meow.region_picker.is_some() {
            self.meow.ipc_reply(requester, Ok(Reply::Picked(None)));
            return;
        }
        // A newer request wins; the older one is cancelled.
        self.end_share_picker(None);

        let shell = &self.meow.config.shell;
        let colors = Colors {
            panel: shell.theme.panel,
            fg: shell.theme.foreground,
            dim: shell.theme.dim,
        };
        let (family, font_size, radius) = (
            shell.font.clone(),
            shell.font_size,
            shell.theme.panel_radius,
        );
        let text = self.meow.text.get_or_insert_with(|| Text::new(&family));
        text.set_family(&family);
        let mut monitors = HashMap::new();
        for output in &self.meow.outputs {
            let name = output.name();
            let props = output.physical_properties();
            let model = format!("{} {}", props.make, props.model);
            let what = if model.trim().is_empty() || props.make == "Unknown" {
                name.clone()
            } else {
                format!("{name} · {}", model.trim())
            };
            let scale = output.current_scale().fractional_scale() as f32;
            let label = draw_label(
                text,
                scale,
                font_size,
                radius,
                colors,
                "Share this screen?",
                &what,
                "Click it to share it, or press Escape to cancel",
            );
            if let Some((label, size)) = label {
                monitors.insert(
                    name,
                    Overlay {
                        label,
                        size,
                        ids: std::array::from_fn(|_| Id::new()),
                    },
                );
            }
        }
        let pointer = self
            .meow
            .seat
            .get_pointer()
            .map(|p| p.current_location())
            .unwrap_or_default();
        info!("asking which monitor to share");
        self.meow.share_picker = Some(SharePicker {
            requester,
            pointer,
            monitors,
        });
        self.meow.cursor_status = CursorImageStatus::Named(CursorIcon::Pointer);
        // Nothing under the pointer gets its events meanwhile.
        self.pointer_to(None);
        self.queue_redraw_all();
    }

    pub fn share_picker_motion(&mut self, pos: Point<f64, Logical>) {
        if let Some(picker) = &mut self.meow.share_picker {
            picker.pointer = pos;
        }
    }

    /// The left button picks, the others cancel.
    pub fn share_picker_button(&mut self, button: u32, pressed: bool) {
        if !pressed {
            return;
        }
        if button == 0x110 {
            let choice = self.share_picker_choice();
            self.end_share_picker(choice);
        } else {
            self.end_share_picker(None);
        }
    }

    /// Enter picks, Escape cancels. Returns whether the key was the
    /// picker's.
    pub fn share_picker_key(&mut self, keysym: u32) -> bool {
        use smithay::input::keyboard::keysyms;
        if self.meow.share_picker.is_none() {
            return false;
        }
        match keysym {
            keysyms::KEY_Escape => self.end_share_picker(None),
            keysyms::KEY_Return | keysyms::KEY_KP_Enter | keysyms::KEY_space => {
                let choice = self.share_picker_choice();
                self.end_share_picker(choice);
            }
            _ => {}
        }
        true
    }

    fn share_picker_choice(&self) -> Option<String> {
        let picker = self.meow.share_picker.as_ref()?;
        self.meow
            .layout
            .monitor_at(picker.pointer)
            .map(|m| m.name.clone())
    }

    /// Closes the picker and answers with `choice`.
    pub fn end_share_picker(&mut self, choice: Option<String>) {
        let Some(picker) = self.meow.share_picker.take() else {
            return;
        };
        match &choice {
            Some(name) => info!("sharing {name}"),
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
        self.meow
            .ipc_reply(picker.requester, Ok(Reply::Picked(choice)));
    }
}

impl Meow {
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
        let label_at = Point::<i32, Logical>::from((
            (size.w - overlay.size.w) / 2,
            (size.h - overlay.size.h) / 2,
        ));
        if let Ok(elem) = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            label_at.to_f64().to_physical(fractional),
            &overlay.label,
            None,
            None,
            Some(overlay.size),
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
        let rect = |x: i32, y: i32, w: i32, h: i32| Rect::new((x, y).into(), (w, h).into());
        if mon.geometry.to_f64().contains(picker.pointer) {
            let accent = self
                .config
                .shell
                .theme
                .accent
                .unwrap_or(self.config.decoration.border.active)
                .premultiplied();
            let (w, h, o) = (size.w, size.h, OUTLINE);
            let sides = [
                rect(0, 0, w, o),
                rect(0, h - o, w, o),
                rect(0, o, o, h - 2 * o),
                rect(w - o, o, o, h - 2 * o),
            ];
            for (r, id) in sides.into_iter().zip(&overlay.ids[1..]) {
                out.push(solid(id, r, accent));
            }
        } else {
            out.push(solid(&overlay.ids[0], rect(0, 0, size.w, size.h), DIM));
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
) -> Option<(MemoryRenderBuffer, Size<i32, Logical>)> {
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
    let buffer = MemoryRenderBuffer::from_slice(
        pix.data(),
        Fourcc::Abgr8888,
        (pw as i32, ph as i32),
        1,
        Transform::Normal,
        None,
    );
    Some((buffer, Size::from((w as i32, h as i32))))
}
