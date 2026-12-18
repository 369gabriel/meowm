//! The lock screen.
//!
//! meowm locks the session itself; no other program takes part. While
//! locked, every monitor shows the lock screen and nothing else (the
//! wallpaper, the time and a password field), no app gets the keyboard or
//! the pointer, and only bindings marked `allow_when_locked` (and VT
//! switching) work. Only the right password unlocks: it is checked by PAM
//! in a helper process (see `auth`), and nothing else unlocks: no protocol,
//! no IPC request. Because the lock is part of the compositor, there is no
//! locker that can crash and leave the screen locked with no way in.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use meowm_config::Color;
use meowm_ui::{Text, TextStyle};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{
                Id, Kind, memory::MemoryRenderBufferRenderElement, solid::SolidColorRenderElement,
            },
            utils::CommitCounter,
        },
    },
    input::{keyboard::keysyms, pointer::CursorImageStatus},
    output::Output,
    reexports::calloop::{
        RegistrationToken,
        timer::{TimeoutAction, Timer},
    },
    utils::{Logical, Physical, Point, Rectangle, Size},
};
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform as SkTransform};
use tracing::{info, warn};

use crate::{
    auth::{Outcome, Secret},
    picture::Picture,
    render::MeowElement,
    shaders::MeowRenderer,
    state::{Meow, State, output_geometry},
};

pub struct Lock {
    password: Secret,
    status: Status,
    caps_lock: bool,
    /// Numbers the checks, so an answer is matched to its question.
    attempt: u64,
    /// Monitors that have drawn a locked frame.
    shown: Vec<Output>,
    /// When every monitor had.
    shown_everywhere: Option<Instant>,
    /// The time, the date and the field, drawn for each monitor's scale.
    cards: HashMap<String, Card>,
    scrim: Id,
    base: Id,
    clock: Option<RegistrationToken>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Status {
    Typing,
    Checking,
    /// The last password was refused, and why.
    Refused(String),
}

struct Card {
    picture: Picture,
    size: Size<i32, Logical>,
}

impl Lock {
    fn new() -> Self {
        Self {
            password: Secret::new(),
            status: Status::Typing,
            caps_lock: false,
            attempt: 0,
            shown: Vec::new(),
            shown_everywhere: None,
            cards: HashMap::new(),
            scrim: Id::new(),
            base: Id::new(),
            clock: None,
        }
    }
}

/// What a key does to the password field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edit {
    Submit,
    DeleteChar,
    Clear,
    Type(char),
    Nothing,
}

/// The edit for a key: `sym` with modifiers applied, the character it
/// types, and whether Ctrl is held.
fn edit_for(sym: u32, ch: Option<char>, ctrl: bool) -> Edit {
    match sym {
        keysyms::KEY_Return | keysyms::KEY_KP_Enter | keysyms::KEY_ISO_Enter => Edit::Submit,
        keysyms::KEY_BackSpace if ctrl => Edit::Clear,
        keysyms::KEY_BackSpace => Edit::DeleteChar,
        keysyms::KEY_Escape => Edit::Clear,
        _ if ctrl => match ch {
            Some('u' | 'U') => Edit::Clear,
            // Shortcuts type nothing.
            _ => Edit::Nothing,
        },
        _ => match ch {
            Some(c) if !c.is_control() => Edit::Type(c),
            _ => Edit::Nothing,
        },
    }
}

/// How the clock on the lock screen reads: 12- or 24-hour like the bar's.
fn time_pattern(bar_format: &str) -> &'static str {
    if ["%I", "%l", "%r", "%p"]
        .iter()
        .any(|f| bar_format.contains(f))
    {
        "%l:%M %p"
    } else {
        "%H:%M"
    }
}

impl Meow {
    pub fn is_locked(&self) -> bool {
        self.lock.is_some()
    }

    /// Whether every monitor has shown the lock screen for at least
    /// `grace` (so the computer can sleep without showing what was on
    /// screen when it wakes up).
    pub fn lock_settled(&self, grace: Duration) -> bool {
        self.lock
            .as_ref()
            .and_then(|l| l.shown_everywhere)
            .is_some_and(|t| t.elapsed() >= grace)
    }

    /// Draws each monitor's card again: after typing, a check, the minute
    /// changing, or a monitor coming or changing scale.
    pub fn draw_lock_cards(&mut self) {
        let Meow {
            lock,
            text,
            config,
            outputs,
            ..
        } = self;
        let Some(lock) = lock else {
            return;
        };
        let shell = &config.shell;
        let text = text.get_or_insert_with(|| Text::new(&shell.font));
        text.set_family(&shell.font);
        let theme = &shell.theme;
        let look = Look {
            time: meowm_ui::time::format(time_pattern(&shell.clock.format))
                .trim()
                .to_owned(),
            date: meowm_ui::time::format("%A %d %B"),
            font_size: shell.font_size,
            fg: theme.foreground,
            dim: theme.dim,
            field: theme.panel,
            accent: theme.accent.unwrap_or(config.decoration.border.active),
            warning: theme.warning,
            danger: theme.danger,
        };
        lock.cards.clear();
        for output in outputs.iter() {
            let scale = output.current_scale().fractional_scale() as f32;
            match draw_card(text, scale, &look, lock) {
                Some(card) => {
                    lock.cards.insert(output.name(), card);
                }
                None => warn!("{}: cannot draw the lock screen", output.name()),
            }
        }
    }

    /// A monitor went away while locked.
    pub fn lock_output_gone(&mut self, output: &Output) {
        let outputs = self.outputs.clone();
        if let Some(lock) = &mut self.lock {
            lock.shown.retain(|o| o != output);
            lock.cards.remove(&output.name());
            // The ones left may all have shown it now.
            if lock.shown_everywhere.is_none()
                && outputs
                    .iter()
                    .filter(|o| *o != output)
                    .all(|o| lock.shown.contains(o))
            {
                lock.shown_everywhere = Some(Instant::now());
            }
        }
    }

    /// The lock screen on `output`, front to back: the card, a scrim, the
    /// wallpaper (blurred, if blurring is on), and under all of it the
    /// background color, so nothing else can ever show through.
    pub fn lock_elements<R>(&self, renderer: &mut R, output: &Output, out: &mut Vec<MeowElement<R>>)
    where
        R: MeowRenderer,
        R::TextureId: Clone + Send + 'static,
    {
        let Some(lock) = &self.lock else {
            return;
        };
        let Some(mode) = output.current_mode() else {
            return;
        };
        let scale = output.current_scale().fractional_scale();
        let size = output_geometry(output).size;
        let px = Rectangle::<i32, Physical>::from_size(
            output.current_transform().transform_size(mode.size),
        );

        if let Some(card) = lock.cards.get(&output.name()) {
            let loc = Point::<i32, Logical>::from((
                (size.w - card.size.w) / 2,
                ((size.h - card.size.h) / 2 - size.h / 12).max(0),
            ));
            if let Ok(e) = card.picture.element(
                renderer,
                loc.to_f64().to_physical(scale),
                None,
                card.size,
                Kind::Unspecified,
            ) {
                out.push(MeowElement::Memory(e));
            }
        }
        let solid = |id: &Id, color: [f32; 4]| {
            MeowElement::Solid(SolidColorRenderElement::new(
                id.clone(),
                px,
                CommitCounter::default(),
                color,
                Kind::Unspecified,
            ))
        };
        out.push(solid(&lock.scrim, [0.0, 0.0, 0.0, 0.4]));

        // `wallpaper` starts loading what `backdrop` returns.
        let wallpaper = self.wallpaper(output);
        let picture = self
            .backdrop(output)
            .map(|b| {
                let px = Size::<i32, Physical>::from((b.size.w, b.size.h));
                (b.buffer, px, Kind::Unspecified)
            })
            .or_else(|| wallpaper.map(|(buffer, px)| (buffer, px, crate::wallpaper::KIND)));
        if let Some((buffer, px, kind)) = picture
            && let Ok(e) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                (0.0, 0.0),
                &buffer,
                None,
                Some(crate::picture::whole(px)),
                Some(size),
                kind,
            )
        {
            out.push(MeowElement::Memory(e));
        }
        let background = crate::wallpaper::look(output)
            .background
            .unwrap_or(self.config.decoration.background);
        let opaque = Color {
            a: 255,
            ..background
        };
        out.push(solid(&lock.base, opaque.premultiplied()));
    }
}

impl State {
    /// Locks the session, at once: the next frame of every monitor is the
    /// lock screen.
    pub fn lock_screen(&mut self) {
        if self.meow.is_locked() {
            return;
        }
        info!("session locked");
        self.meow.lock = Some(Lock::new());

        // Nothing else may keep the keyboard or the pointer.
        self.end_share_picker(None);
        self.end_region_picker(None);
        self.meow.set_overview(false);
        if let Some(pointer) = self.meow.seat.get_pointer() {
            pointer.unset_grab(self, smithay::utils::SERIAL_COUNTER.next_serial(), 0);
        }
        if let Some(keyboard) = self.meow.seat.get_keyboard() {
            keyboard.unset_grab(self);
        }
        self.update_focus();
        self.pointer_to(None);
        // An app's own cursor would show over the lock screen.
        self.meow.cursor_status = CursorImageStatus::default_named();

        self.meow.draw_lock_cards();
        self.arm_lock_clock();
        self.queue_redraw_all();
    }

    /// A key pressed on the lock screen: `sym` with modifiers applied and
    /// the character it types.
    pub fn lock_key(&mut self, sym: u32, ch: Option<char>, ctrl: bool, caps_lock: bool) {
        let Some(lock) = &mut self.meow.lock else {
            return;
        };
        let mut changed = lock.caps_lock != caps_lock;
        lock.caps_lock = caps_lock;
        if lock.status != Status::Checking {
            let edit = edit_for(sym, ch, ctrl);
            match edit {
                Edit::Submit if !lock.password.is_empty() => {
                    lock.attempt += 1;
                    lock.status = Status::Checking;
                    let password = std::mem::take(&mut lock.password);
                    self.meow.auth.check(lock.attempt, password);
                    changed = true;
                }
                Edit::DeleteChar => {
                    lock.password.pop();
                    changed = true;
                }
                Edit::Clear => {
                    lock.password.clear();
                    changed = true;
                }
                // Too long: the rest is dropped.
                Edit::Type(c) => changed |= lock.password.push(c),
                Edit::Submit | Edit::Nothing => {}
            }
            if matches!(edit, Edit::DeleteChar | Edit::Clear | Edit::Type(_)) {
                // Typing again: the last refusal is old news.
                lock.status = Status::Typing;
            }
        }
        if changed {
            self.meow.draw_lock_cards();
            self.queue_redraw_all();
        }
    }

    /// The answer to password check `attempt`.
    pub fn lock_checked(&mut self, attempt: u64, outcome: Outcome) {
        let Some(lock) = &mut self.meow.lock else {
            return;
        };
        if attempt != lock.attempt || lock.status != Status::Checking {
            return;
        }
        match outcome {
            Outcome::Accepted => {
                self.unlock();
                return;
            }
            Outcome::Denied(message) => {
                info!("lock screen: wrong password");
                lock.status = Status::Refused(message.unwrap_or_else(|| "Wrong password".into()));
            }
            Outcome::Failed(message) => {
                warn!("lock screen: {message}");
                lock.status = Status::Refused(message);
            }
        }
        self.meow.draw_lock_cards();
        self.queue_redraw_all();
    }

    fn unlock(&mut self) {
        let Some(lock) = self.meow.lock.take() else {
            return;
        };
        info!("session unlocked");
        if let Some(token) = lock.clock {
            self.meow.loop_handle.remove(token);
        }
        self.update_focus();
        self.refresh_pointer_focus();
        self.idle_activity();
        self.queue_redraw_all();
    }

    /// After `output` drew a frame.
    pub fn lock_frame_drawn(&mut self, output: &Output) {
        let outputs = &self.meow.outputs;
        let Some(lock) = &mut self.meow.lock else {
            return;
        };
        if !lock.shown.contains(output) {
            lock.shown.push(output.clone());
        }
        if lock.shown_everywhere.is_none() && outputs.iter().all(|o| lock.shown.contains(o)) {
            lock.shown_everywhere = Some(Instant::now());
        }
    }

    /// Redraws the time when the minute changes.
    fn arm_lock_clock(&mut self) {
        let pattern = time_pattern(&self.meow.config.shell.clock.format);
        let delay = meowm_ui::time::until_next_change(pattern);
        let token = self
            .meow
            .loop_handle
            .insert_source(Timer::from_duration(delay), |_, _, state| {
                if state.meow.is_locked() {
                    state.meow.draw_lock_cards();
                    state.queue_redraw_all();
                    state.arm_lock_clock();
                }
                TimeoutAction::Drop
            })
            .ok();
        if let Some(lock) = &mut self.meow.lock {
            lock.clock = token;
        }
    }
}

/// What the card shows, besides the field's state.
struct Look {
    time: String,
    date: String,
    font_size: f32,
    fg: Color,
    dim: Color,
    field: Color,
    accent: Color,
    warning: Color,
    danger: Color,
}

/// The field's size, in logical pixels.
const WIDTH: f32 = 340.0;
const FIELD_HEIGHT: f32 = 44.0;
const DOT_RADIUS: f32 = 4.5;
const DOT_STEP: f32 = 16.0;

fn paint(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(c.r, c.g, c.b, c.a);
    p.anti_alias = true;
    p
}

/// The time, the date, the password field and a line for news (a refused
/// password, Caps Lock), centered in a transparent picture.
fn draw_card(text: &mut Text, scale: f32, look: &Look, lock: &Lock) -> Option<Card> {
    let style = |size: f32, bold: bool, color: Color| TextStyle { size, bold, color };
    let time_style = style(look.font_size * 5.0, true, look.fg);
    let date_style = style(look.font_size * 1.3, false, look.fg);
    let hint_style = style(look.font_size * 1.1, false, look.dim);
    let note = match &lock.status {
        Status::Refused(why) => Some((why.as_str(), look.danger)),
        _ if lock.caps_lock => Some(("Caps Lock is on", look.warning)),
        _ => None,
    };
    let note_style = style(look.font_size, true, note.map_or(look.dim, |(_, c)| c));

    // Logical sizes.
    let lh = |text: &mut Text, s: TextStyle| text.line_height(s, scale) / scale;
    let tw = |text: &mut Text, t: &str, s: TextStyle| text.width(t, s, scale) / scale;
    let (time_h, date_h, note_h) = (
        lh(text, time_style),
        lh(text, date_style),
        lh(text, note_style),
    );
    let w = WIDTH
        .max(tw(text, &look.time, time_style))
        .max(tw(text, &look.date, date_style))
        .ceil();
    let field_y = time_h + 2.0 + date_h + 36.0;
    let note_y = field_y + FIELD_HEIGHT + 14.0;
    let h = (note_y + note_h).ceil();

    let (pw, ph) = ((w * scale).round() as u32, (h * scale).round() as u32);
    let mut pix = Pixmap::new(pw.max(1), ph.max(1))?;
    let clip = (0, 0, pw as i32, ph as i32);
    let to_px = SkTransform::from_scale(scale, scale);
    let line = |text: &mut Text, pix: &mut Pixmap, t: &str, s: TextStyle, y: f32| {
        let x = (w - text.width(t, s, scale) / scale) / 2.0;
        text.draw(pix, t, s, scale, x * scale, y * scale, clip);
    };
    line(text, &mut pix, &look.time, time_style, 0.0);
    line(text, &mut pix, &look.date, date_style, time_h + 2.0);

    // The field.
    let fx = (w - WIDTH) / 2.0;
    let field = crate::osd::rounded(fx, field_y, WIDTH, FIELD_HEIGHT, FIELD_HEIGHT / 2.0)?;
    pix.fill_path(
        &field,
        &paint(Color {
            a: 0xe0,
            ..look.field
        }),
        FillRule::Winding,
        to_px,
        None,
    );
    let outline = match lock.status {
        Status::Refused(_) => look.danger,
        _ => look.accent,
    };
    pix.stroke_path(
        &field,
        &paint(outline),
        &Stroke {
            width: 2.0,
            ..Stroke::default()
        },
        to_px,
        None,
    );
    let center_y = field_y + FIELD_HEIGHT / 2.0;
    let hint_y = center_y - lh(text, hint_style) / 2.0;
    let chars = lock.password.chars();
    if lock.status == Status::Checking {
        line(text, &mut pix, "Checking…", hint_style, hint_y);
    } else if chars == 0 {
        line(text, &mut pix, "Type your password", hint_style, hint_y);
    } else {
        // One dot a character, as many as fit.
        let fit = ((WIDTH - 2.0 * FIELD_HEIGHT) / DOT_STEP).floor().max(1.0) as usize;
        let n = chars.min(fit);
        let row = (n - 1) as f32 * DOT_STEP;
        let mut pb = PathBuilder::new();
        for i in 0..n {
            let cx = w / 2.0 - row / 2.0 + i as f32 * DOT_STEP;
            pb.push_circle(cx, center_y, DOT_RADIUS);
        }
        if let Some(dots) = pb.finish() {
            pix.fill_path(&dots, &paint(look.fg), FillRule::Winding, to_px, None);
        }
    }

    if let Some((note, _)) = note {
        let note = text.ellipsize(note, note_style, scale, w * scale);
        line(text, &mut pix, &note, note_style, note_y);
    }

    Some(Card {
        picture: Picture::new(pix.data(), Fourcc::Abgr8888, (pw as i32, ph as i32)),
        size: Size::from((w as i32, h as i32)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_edit_the_field() {
        use keysyms::*;
        assert_eq!(edit_for(KEY_Return, Some('\r'), false), Edit::Submit);
        assert_eq!(edit_for(KEY_KP_Enter, None, false), Edit::Submit);
        assert_eq!(
            edit_for(KEY_BackSpace, Some('\u{8}'), false),
            Edit::DeleteChar
        );
        assert_eq!(edit_for(KEY_BackSpace, None, true), Edit::Clear);
        assert_eq!(edit_for(KEY_Escape, Some('\u{1b}'), false), Edit::Clear);
        assert_eq!(edit_for(KEY_u, Some('u'), true), Edit::Clear);
        assert_eq!(edit_for(KEY_c, Some('c'), true), Edit::Nothing);
        assert_eq!(edit_for(KEY_A, Some('A'), false), Edit::Type('A'));
        assert_eq!(edit_for(KEY_space, Some(' '), false), Edit::Type(' '));
        assert_eq!(edit_for(KEY_Shift_L, None, false), Edit::Nothing);
        assert_eq!(edit_for(KEY_Tab, Some('\t'), false), Edit::Nothing);
    }

    #[test]
    fn the_clock_follows_the_bar() {
        assert_eq!(time_pattern("%a %d %b  %H:%M"), "%H:%M");
        assert_eq!(time_pattern("%I:%M %p"), "%l:%M %p");
    }
}
