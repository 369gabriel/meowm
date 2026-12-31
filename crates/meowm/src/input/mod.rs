//! Keyboard and pointer input: bindings first, then clients.

pub mod binds;
pub mod devices;
pub mod gestures;
pub mod grabs;

use std::{collections::HashMap, time::Duration};

use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, ButtonState, Device, Event, InputBackend,
        InputEvent, KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
        PointerMotionEvent,
    },
    desktop::LayerSurface,
    input::{
        keyboard::{FilterResult, KeyboardHandle, Keycode, keysyms},
        pointer::{
            AxisFrame, ButtonEvent, CursorImageStatus, Focus, MotionEvent, RelativeMotionEvent,
        },
    },
    reexports::{
        calloop::{
            RegistrationToken,
            timer::{TimeoutAction, Timer},
        },
        wayland_server::protocol::wl_surface::WlSurface,
    },
    utils::{Logical, Point, SERIAL_COUNTER},
    wayland::{
        keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitorSeat,
        pointer_constraints::{PointerConstraint, with_pointer_constraint},
        shell::wlr_layer::Layer,
    },
};

use self::{
    binds::mods_of,
    grabs::{MasterRatioGrab, MoveGrab, ResizeEdge, ResizeGrab, TiledMoveGrab},
};
use crate::state::{State, output_geometry};

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

/// What a key press meant to the compositor.
enum KeyAction {
    Bind(meowm_config::Bind),
    /// A key for the screenshot region picker.
    Picker(u32),
    /// Ctrl+Alt+F1…F12.
    ChangeVt(i32),
    /// Escape or Enter while the overview is open.
    Overview(u32),
    /// A key for the lock screen's password field: the keysym with
    /// modifiers applied, the character it types, Ctrl, Caps Lock.
    Lock {
        sym: u32,
        ch: Option<char>,
        ctrl: bool,
        caps_lock: bool,
    },
}

/// Keys whose press triggered a binding: their release is swallowed, and a
/// repeating binding keeps a timer here.
#[derive(Debug, Default)]
pub struct HeldKeys(HashMap<Keycode, Option<RegistrationToken>>);

/// The cursor's client surface, if it has one.
pub enum CursorSurface {
    Some(WlSurface),
    None,
}

pub fn cursor_surface(status: &CursorImageStatus) -> CursorSurface {
    match status {
        CursorImageStatus::Surface(s) => CursorSurface::Some(s.clone()),
        _ => CursorSurface::None,
    }
}

/// Turns Num Lock on.
pub fn set_numlock(keyboard: &KeyboardHandle<State>) {
    let mut mods = keyboard.modifier_state();
    if !mods.num_lock {
        mods.num_lock = true;
        keyboard.set_modifier_state(mods);
    }
}

impl State {
    pub fn process_input_event<I: InputBackend>(&mut self, event: InputEvent<I>) {
        if !matches!(
            event,
            InputEvent::DeviceAdded { .. } | InputEvent::DeviceRemoved { .. }
        ) {
            let seat = self.meow.seat.clone();
            self.meow.idle_notifier_state.notify_activity(&seat);
            self.idle_activity();
        }
        match event {
            InputEvent::Keyboard { event } => self.on_key::<I>(event),
            InputEvent::PointerMotion { event } => self.on_pointer_motion::<I>(event),
            InputEvent::PointerMotionAbsolute { event } => {
                self.on_pointer_motion_absolute::<I>(event)
            }
            InputEvent::PointerButton { event } => self.on_pointer_button::<I>(event),
            InputEvent::PointerAxis { event } => self.on_pointer_axis::<I>(event),
            event => self.on_gesture(event),
        }
    }

    /// Touchpad gestures go to the app under the pointer (pinch to zoom,
    /// swipe to go back).
    // Each arm runs meowm's handler first, which has side effects: not a
    // match guard.
    #[allow(clippy::collapsible_match)]
    fn on_gesture<I: InputBackend>(&mut self, event: InputEvent<I>) {
        use smithay::{
            backend::input::{
                GestureBeginEvent, GestureEndEvent, GesturePinchUpdateEvent as _,
                GestureSwipeUpdateEvent as _,
            },
            input::pointer::{
                GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
                GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent,
                GestureSwipeEndEvent, GestureSwipeUpdateEvent,
            },
        };
        let pointer = self.meow.seat.get_pointer().expect("seat has a pointer");
        let serial = SERIAL_COUNTER.next_serial();
        match event {
            InputEvent::GestureSwipeBegin { event } => {
                if !self.swipe_begin(event.fingers()) {
                    pointer.gesture_swipe_begin(
                        self,
                        &GestureSwipeBeginEvent {
                            serial,
                            time: event.time_msec(),
                            fingers: event.fingers(),
                        },
                    );
                }
            }
            InputEvent::GestureSwipeUpdate { event } => {
                if !self.swipe_update(event.delta()) {
                    pointer.gesture_swipe_update(
                        self,
                        &GestureSwipeUpdateEvent {
                            time: event.time_msec(),
                            delta: event.delta(),
                        },
                    );
                }
            }
            InputEvent::GestureSwipeEnd { event } => {
                if !self.swipe_end(event.cancelled()) {
                    pointer.gesture_swipe_end(
                        self,
                        &GestureSwipeEndEvent {
                            serial,
                            time: event.time_msec(),
                            cancelled: event.cancelled(),
                        },
                    );
                }
            }
            InputEvent::GesturePinchBegin { event } => {
                if !self.pinch_begin(event.fingers()) {
                    pointer.gesture_pinch_begin(
                        self,
                        &GesturePinchBeginEvent {
                            serial,
                            time: event.time_msec(),
                            fingers: event.fingers(),
                        },
                    );
                }
            }
            InputEvent::GesturePinchUpdate { event } => {
                if !self.pinch_update(event.scale()) {
                    pointer.gesture_pinch_update(
                        self,
                        &GesturePinchUpdateEvent {
                            time: event.time_msec(),
                            delta: event.delta(),
                            scale: event.scale(),
                            rotation: event.rotation(),
                        },
                    );
                }
            }
            InputEvent::GesturePinchEnd { event } => {
                if !self.pinch_end() {
                    pointer.gesture_pinch_end(
                        self,
                        &GesturePinchEndEvent {
                            serial,
                            time: event.time_msec(),
                            cancelled: event.cancelled(),
                        },
                    );
                }
            }
            InputEvent::GestureHoldBegin { event } => {
                if !self.hold_begin(event.fingers()) {
                    pointer.gesture_hold_begin(
                        self,
                        &GestureHoldBeginEvent {
                            serial,
                            time: event.time_msec(),
                            fingers: event.fingers(),
                        },
                    );
                }
            }
            InputEvent::GestureHoldEnd { event } => {
                if !self.hold_end(event.cancelled()) {
                    pointer.gesture_hold_end(
                        self,
                        &GestureHoldEndEvent {
                            serial,
                            time: event.time_msec(),
                            cancelled: event.cancelled(),
                        },
                    );
                }
            }
            _ => {}
        }
    }

    fn on_key<I: InputBackend>(&mut self, event: I::KeyboardKeyEvent) {
        let keycode = event.key_code();
        let key_state = event.state();
        let serial = SERIAL_COUNTER.next_serial();
        let time = Event::time_msec(&event);
        let keyboard = self.meow.seat.get_keyboard().expect("seat has a keyboard");
        let locked = self.meow.is_locked();
        // A focused VM or remote desktop that asked for every key.
        let inhibited = !locked
            && keyboard.current_focus().is_some_and(|surface| {
                self.meow
                    .seat
                    .keyboard_shortcuts_inhibitor_for_surface(&surface)
                    .is_some_and(|i| i.is_active())
            });

        let bind = keyboard.input(
            self,
            keycode,
            key_state,
            serial,
            time,
            |state, mods, keysym| {
                if key_state == KeyState::Released {
                    return match state.meow.held_keys.0.remove(&keycode) {
                        Some(token) => {
                            if let Some(token) = token {
                                state.meow.loop_handle.remove(token);
                            }
                            FilterResult::Intercept(None)
                        }
                        None => FilterResult::Forward,
                    };
                }
                // The keymap turns Ctrl+Alt+Fn into these. Always handled,
                // so a broken session can be left.
                let modified = keysym.modified_sym().raw();
                if state.backend.has_vts()
                    && (keysyms::KEY_XF86Switch_VT_1..=keysyms::KEY_XF86Switch_VT_12)
                        .contains(&modified)
                {
                    state.meow.held_keys.0.insert(keycode, None);
                    let vt = (modified - keysyms::KEY_XF86Switch_VT_1 + 1) as i32;
                    return FilterResult::Intercept(Some(KeyAction::ChangeVt(vt)));
                }
                let latin = keysym.raw_latin_sym_or_raw_current_sym();
                if locked {
                    // Every key belongs to the lock screen, but for the
                    // bindings allowed while locked (volume, media keys).
                    state.meow.held_keys.0.insert(keycode, None);
                    if let Some(bind) = latin
                        .and_then(|sym| state.meow.binds.lookup(mods_of(mods), sym))
                        .filter(|b| b.allow_when_locked)
                    {
                        return FilterResult::Intercept(Some(KeyAction::Bind(bind.clone())));
                    }
                    let sym = keysym.modified_sym();
                    return FilterResult::Intercept(Some(KeyAction::Lock {
                        sym: sym.raw(),
                        ch: sym.key_char(),
                        ctrl: mods.ctrl,
                        caps_lock: mods.caps_lock,
                    }));
                }
                let Some(sym) = latin else {
                    return FilterResult::Forward;
                };
                if state.meow.region_picker.is_some() || state.meow.share_picker.is_some() {
                    // Every key belongs to the picker while it is open.
                    state.meow.held_keys.0.insert(keycode, None);
                    return FilterResult::Intercept(Some(KeyAction::Picker(sym.raw())));
                }
                if inhibited {
                    return FilterResult::Forward;
                }
                if state.meow.overview_open
                    && matches!(
                        sym.raw(),
                        keysyms::KEY_Escape | keysyms::KEY_Return | keysyms::KEY_KP_Enter
                    )
                {
                    state.meow.held_keys.0.insert(keycode, None);
                    return FilterResult::Intercept(Some(KeyAction::Overview(sym.raw())));
                }
                let found = state.meow.binds.lookup(mods_of(mods), sym);
                tracing::debug!(
                    target: "meowm::keys",
                    "{} {:?}: {}",
                    smithay::input::keyboard::xkb::keysym_get_name(sym),
                    mods_of(mods),
                    found.map_or("not bound".into(), |b| b.action.to_string()),
                );
                match found {
                    Some(bind) => {
                        state.meow.held_keys.0.insert(keycode, None);
                        FilterResult::Intercept(Some(KeyAction::Bind(bind.clone())))
                    }
                    _ => FilterResult::Forward,
                }
            },
        );

        match bind {
            Some(Some(KeyAction::Bind(bind))) => {
                self.do_action(bind.action.clone());
                if bind.repeat {
                    self.start_bind_repeat(keycode, bind.action, bind.allow_when_locked);
                }
            }
            Some(Some(KeyAction::ChangeVt(vt))) => self.backend.change_vt(vt),
            Some(Some(KeyAction::Lock {
                sym,
                ch,
                ctrl,
                caps_lock,
            })) => self.lock_key(sym, ch, ctrl, caps_lock),
            Some(Some(KeyAction::Overview(sym))) => {
                self.overview_key(sym);
            }
            Some(Some(KeyAction::Picker(sym))) => {
                if !self.region_picker_key(sym) {
                    self.share_picker_key(sym);
                }
                self.queue_redraw_all();
            }
            _ => {}
        }
    }

    /// Repeats a held binding at the keyboard's repeat rate. One not
    /// allowed while locked stops when the screen locks under it.
    fn start_bind_repeat(
        &mut self,
        keycode: Keycode,
        action: meowm_config::Action,
        allowed_when_locked: bool,
    ) {
        let kb = &self.meow.config.input.keyboard;
        if kb.repeat_rate == 0 || !self.meow.held_keys.0.contains_key(&keycode) {
            return;
        }
        let delay = Duration::from_millis(u64::from(kb.repeat_delay));
        let interval = Duration::from_secs_f64(1.0 / f64::from(kb.repeat_rate));
        let token = self
            .meow
            .loop_handle
            .insert_source(Timer::from_duration(delay), move |_, _, state| {
                if state.meow.is_locked() && !allowed_when_locked {
                    return TimeoutAction::Drop;
                }
                state.do_action(action.clone());
                TimeoutAction::ToDuration(interval)
            })
            .ok();
        self.meow.held_keys.0.insert(keycode, token);
    }

    fn on_pointer_motion<I: InputBackend>(&mut self, event: I::PointerMotionEvent) {
        let pointer = self.meow.seat.get_pointer().expect("seat has a pointer");
        let current = pointer.current_location();
        let pos = self.clamp_to_outputs(current + event.delta());

        // A game that locked or confined the pointer keeps it in place
        // (still getting relative motion).
        let held = self
            .meow
            .surface_under(current)
            .is_some_and(|(surface, origin)| {
                if pointer.current_focus().as_ref() != Some(&surface) {
                    return false;
                }
                // `with_pointer_constraint` locks the surface's state, so
                // `surface_under(pos)` (which locks it again via
                // `Window::geometry`) must run after it returns.
                let confined = with_pointer_constraint(&surface, &pointer, |c| {
                    let c = c.filter(|c| c.is_active())?;
                    match &*c {
                        PointerConstraint::Locked(_) => Some(true),
                        PointerConstraint::Confined(confined) => {
                            let local = (pos - origin).to_i32_round();
                            Some(confined.region().is_some_and(|r| !r.contains(local)))
                        }
                    }
                });
                match confined {
                    None => false,
                    Some(true) => true,
                    Some(false) => !self
                        .meow
                        .surface_under(pos)
                        .is_some_and(|(s, _)| s == surface),
                }
            });

        let under = self.meow.surface_under(if held { current } else { pos });
        pointer.relative_motion(
            self,
            under,
            &RelativeMotionEvent {
                delta: event.delta(),
                delta_unaccel: event.delta_unaccel(),
                utime: event.time(),
            },
        );
        if held {
            pointer.frame(self);
        } else {
            self.pointer_moved(pos, event.time_msec());
        }
    }

    /// Turns on the pointer lock or confinement the surface under the
    /// pointer asked for, once the pointer is inside its region.
    pub fn maybe_activate_pointer_constraint(&mut self) {
        let pointer = self.meow.seat.get_pointer().expect("seat has a pointer");
        let pos = pointer.current_location();
        let Some((surface, origin)) = self.meow.surface_under(pos) else {
            return;
        };
        if pointer.current_focus().as_ref() != Some(&surface) {
            return;
        }
        with_pointer_constraint(&surface, &pointer, |c| {
            if let Some(c) = c
                && !c.is_active()
            {
                let local = (pos - origin).to_i32_round();
                if c.region().is_none_or(|r| r.contains(local)) {
                    c.activate();
                }
            }
        });
    }

    fn on_pointer_motion_absolute<I: InputBackend>(
        &mut self,
        event: I::PointerMotionAbsoluteEvent,
    ) {
        // Absolute events come from the nested backend, which has one output.
        let Some(output) = self.meow.outputs.first() else {
            return;
        };
        let geo = output_geometry(output);
        let pos = event.position_transformed(geo.size) + geo.loc.to_f64();
        self.pointer_moved(pos, event.time_msec());
    }

    fn clamp_to_outputs(&self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        if self.meow.layout.monitor_at(pos).is_some() {
            return pos;
        }
        // Snap to the nearest point on any output.
        self.meow
            .outputs
            .iter()
            .map(|o| {
                let g = output_geometry(o).to_f64();
                // max(0): an output with no size must not invert the range.
                let x = pos.x.clamp(g.loc.x, g.loc.x + (g.size.w - 1.0).max(0.0));
                let y = pos.y.clamp(g.loc.y, g.loc.y + (g.size.h - 1.0).max(0.0));
                Point::<f64, Logical>::from((x, y))
            })
            .min_by(|a, b| {
                let da = (a.x - pos.x).powi(2) + (a.y - pos.y).powi(2);
                let db = (b.x - pos.x).powi(2) + (b.y - pos.y).powi(2);
                da.total_cmp(&db)
            })
            .unwrap_or(pos)
    }

    /// The pointer moved: shown again, and hidden `[cursor] hide_after`
    /// from now.
    pub fn cursor_woke(&mut self) {
        self.meow.cursor_moved = std::time::Instant::now();
        let Some(after) = self.meow.config.cursor.hide_after else {
            return;
        };
        if self.meow.cursor_timer.is_some() {
            return;
        }
        use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
        self.meow.cursor_timer = self
            .meow
            .loop_handle
            .insert_source(Timer::from_duration(after), |_, _, state| {
                let Some(after) = state.meow.config.cursor.hide_after else {
                    state.meow.cursor_timer = None;
                    return TimeoutAction::Drop;
                };
                let still = state.meow.cursor_moved.elapsed();
                if still >= after {
                    state.meow.cursor_timer = None;
                    state.queue_redraw_pointer_output();
                    TimeoutAction::Drop
                } else {
                    TimeoutAction::ToDuration(after - still)
                }
            })
            .ok();
    }

    pub fn pointer_moved(&mut self, pos: Point<f64, Logical>, time: u32) {
        self.move_pointer(pos, time, true);
    }

    /// Moves the pointer programmatically (warping) without letting
    /// focus-follows-mouse undo the focus change that caused the warp.
    pub fn warp_pointer(&mut self, pos: Point<f64, Logical>) {
        let time = self.meow.start_time.elapsed().as_millis() as u32;
        self.move_pointer(pos, time, false);
    }

    fn move_pointer(&mut self, pos: Point<f64, Logical>, time: u32, focus_follows_mouse: bool) {
        self.cursor_woke();
        let pointer = self.meow.seat.get_pointer().expect("seat has a pointer");
        let before = pointer.current_location();
        let redraw_all = self.meow.region_picker.is_some()
            || self.meow.share_picker.is_some()
            || self.meow.drag.is_some();
        let under = if self.meow.region_picker.is_some() {
            self.region_picker_motion(pos);
            None
        } else if self.meow.share_picker.is_some() {
            self.share_picker_motion(pos);
            None
        } else {
            self.meow.surface_under(pos)
        };
        pointer.motion(
            self,
            under,
            &MotionEvent {
                location: pos,
                serial: SERIAL_COUNTER.next_serial(),
                time,
            },
        );
        pointer.frame(self);
        self.maybe_activate_pointer_constraint();

        if focus_follows_mouse
            && self.meow.config.general.focus_follows_mouse
            && !pointer.is_grabbed()
            && !self.meow.is_locked()
        {
            match self.meow.window_under(pos) {
                Some(w) if self.meow.layout.focused() != Some(&w) => {
                    self.meow.layout.hover_window(&w);
                    self.layout_changed();
                }
                Some(_) => {}
                None => {
                    if self.meow.layout.activate_monitor_at(pos) {
                        self.layout_changed();
                    }
                }
            }
        }
        // The cursor moved: redraw the monitor(s) it left and entered
        // (pickers and dragged windows can span multiple monitors).
        if redraw_all {
            self.queue_redraw_all();
        } else {
            self.queue_redraw_at(before);
            self.queue_redraw_at(pos);
        }
    }

    /// A press anywhere but on the program that owns a panel's or bar's
    /// popups (meowm-shell's applets, a bar's menus) closes them, as
    /// clicking off a menu does. Popups that grabbed the pointer get this
    /// from their grab too; this also covers ones opened by a key, which
    /// have none.
    fn close_layer_popups_elsewhere(&mut self, pos: Point<f64, Logical>) {
        use smithay::{desktop::PopupManager, reexports::wayland_server::Resource};
        let client = |s: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface| {
            s.client().map(|c| c.id())
        };
        let under = self.meow.surface_under(pos).and_then(|(s, _)| client(&s));
        let mut open = Vec::new();
        for output in &self.meow.outputs {
            let map = smithay::desktop::layer_map_for_output(output);
            for layer in map.layers() {
                let surface = layer.wl_surface();
                if under.is_some() && client(surface) == under {
                    continue;
                }
                for (popup, _) in PopupManager::popups_for_surface(surface) {
                    open.push((surface.clone(), popup));
                }
            }
        }
        for (surface, popup) in open {
            let _ = PopupManager::dismiss_popup(&surface, &popup);
        }
    }

    fn on_pointer_button<I: InputBackend>(&mut self, event: I::PointerButtonEvent) {
        let pointer = self.meow.seat.get_pointer().expect("seat has a pointer");
        let keyboard = self.meow.seat.get_keyboard().expect("seat has a keyboard");
        let serial = SERIAL_COUNTER.next_serial();
        let button = event.button_code();
        let state = event.state();

        if self.meow.region_picker.is_some() {
            self.region_picker_button(button, state == ButtonState::Pressed);
            self.queue_redraw_all();
            return;
        }
        if self.meow.share_picker.is_some() {
            self.share_picker_button(button, state == ButtonState::Pressed);
            self.queue_redraw_all();
            return;
        }

        // Mouse button bindings: the app sees neither the press nor the
        // release.
        if state == ButtonState::Released {
            if let Some(i) = self.meow.bound_buttons.iter().position(|&b| b == button) {
                self.meow.bound_buttons.swap_remove(i);
                return;
            }
        } else if !pointer.is_grabbed() {
            let mods = mods_of(&keyboard.modifier_state());
            let locked = self.meow.is_locked();
            if let Some(bind) = self.meow.binds.lookup_button(mods, button)
                && (!locked || bind.allow_when_locked)
            {
                let action = bind.action.clone();
                self.meow.bound_buttons.push(button);
                self.do_action(action);
                return;
            }
        }

        if state == ButtonState::Pressed {
            self.close_layer_popups_elsewhere(pointer.current_location());
        }
        if state == ButtonState::Pressed && !pointer.is_grabbed() && !self.meow.is_locked() {
            let pos = pointer.current_location();
            let upper = self
                .meow
                .layout
                .monitor_at(pos)
                .and_then(|m| self.meow.output_by_name(&m.name))
                .map(|o| self.meow.upper_layers(o))
                .unwrap_or(&[]);
            if let Some((layer, ..)) = self.meow.layer_at(pos, upper) {
                self.layer_clicked(layer);
            } else if self.meow.overview_shown() {
                // The click is the overview's; apps see neither it nor
                // its release.
                self.overview_click(pos);
                self.meow.bound_buttons.push(button);
                return;
            } else if let Some(window) = self.meow.window_under(pos) {
                self.meow.layer_focus = None;
                let mod_held =
                    mods_of(&keyboard.modifier_state()).contains(self.meow.binds.mod_key);
                if mod_held && (button == BTN_LEFT || button == BTN_RIGHT) {
                    // Mod+drag: left moves, right resizes. Tiles either stay
                    // tiled or float first, as the config says.
                    let start = smithay::input::pointer::GrabStartData {
                        focus: None,
                        button,
                        location: pos,
                    };
                    let tiled = self.meow.layout.tile(&window).is_some_and(|t| !t.floating);
                    if tiled && self.meow.config.general.drag_tiled == meowm_config::DragTiled::Swap
                    {
                        self.meow.layout.activate_window(&window);
                        self.layout_changed();
                        if button == BTN_LEFT {
                            self.meow.start_drag(&window, pos, true);
                            let grab = TiledMoveGrab { start, window };
                            pointer.set_grab(self, grab, serial, Focus::Clear);
                        } else if let Some(initial) = self.meow.layout.drag_ratio(&window) {
                            let grab = MasterRatioGrab {
                                start,
                                window,
                                initial,
                            };
                            pointer.set_grab(self, grab, serial, Focus::Clear);
                        }
                        return;
                    }
                    self.meow.layout.set_floating(&window, true);
                    self.meow.layout.activate_window(&window);
                    self.layout_changed();
                    if button == BTN_LEFT {
                        self.meow.start_drag(&window, pos, false);
                        if let Some(grab) = MoveGrab::new(&self.meow, start, window) {
                            pointer.set_grab(self, grab, serial, Focus::Clear);
                        }
                    } else if let Some(rect) = self.meow.layout.tile(&window).map(|t| t.geometry) {
                        let edges = ResizeEdge::nearest(rect, pos);
                        if let Some(grab) = ResizeGrab::new(&self.meow, start, window, edges) {
                            pointer.set_grab(self, grab, serial, Focus::Clear);
                        }
                    }
                    return;
                }
                if self.meow.layout.focused() != Some(&window) {
                    self.meow.layout.activate_window(&window);
                    self.layout_changed();
                }
            } else if let Some((layer, ..)) =
                self.meow.layer_at(pos, &[Layer::Bottom, Layer::Background])
            {
                self.layer_clicked(layer);
            } else if self.meow.layout.activate_monitor_at(pos) {
                self.layout_changed();
            }
        }

        pointer.button(
            self,
            &ButtonEvent {
                button,
                state,
                serial,
                time: event.time_msec(),
            },
        );
        pointer.frame(self);
    }

    /// A click on a panel or other layer surface: it gets the keyboard if
    /// it takes any.
    fn layer_clicked(&mut self, layer: LayerSurface) {
        if layer.can_receive_keyboard_focus() {
            self.meow.layer_focus = Some(layer);
            self.update_focus();
        }
    }

    /// Mouse wheel bindings. High-resolution wheels report fractions of a
    /// notch: they add up, and each whole notch fires once. Returns whether
    /// the event was used (and so must not reach the app).
    fn wheel_binds<I: InputBackend>(&mut self, event: &I::PointerAxisEvent) -> bool {
        let Some(keyboard) = self.meow.seat.get_keyboard() else {
            return false;
        };
        let mods = mods_of(&keyboard.modifier_state());
        let locked = self.meow.is_locked();
        let mut used = false;
        for (i, axis) in [Axis::Horizontal, Axis::Vertical].into_iter().enumerate() {
            let vertical = axis == Axis::Vertical;
            if !self.meow.binds.wheel_axis_bound(mods, vertical) {
                self.meow.wheel_notches[i] = 0.0;
                continue;
            }
            let v120 = event
                .amount_v120(axis)
                .or_else(|| event.amount(axis).map(|v| v.signum() * 120.0))
                .unwrap_or(0.0);
            if v120 == 0.0 {
                continue;
            }
            used = true;
            let acc = &mut self.meow.wheel_notches[i];
            // Turning back starts counting afresh.
            if acc.signum() != v120.signum() {
                *acc = 0.0;
            }
            *acc += v120;
            while self.meow.wheel_notches[i].abs() >= 120.0 {
                let forward = self.meow.wheel_notches[i] > 0.0;
                self.meow.wheel_notches[i] -= 120f64.copysign(self.meow.wheel_notches[i]);
                let dir = match (vertical, forward) {
                    (true, true) => meowm_config::Dir::Down,
                    (true, false) => meowm_config::Dir::Up,
                    (false, true) => meowm_config::Dir::Right,
                    (false, false) => meowm_config::Dir::Left,
                };
                if let Some(bind) = self.meow.binds.lookup_wheel(mods, dir)
                    && (!locked || bind.allow_when_locked)
                {
                    let action = bind.action.clone();
                    self.do_action(action);
                }
            }
        }
        used
    }

    fn on_pointer_axis<I: InputBackend>(&mut self, event: I::PointerAxisEvent) {
        let source = event.source();
        if self.meow.overview_shown() {
            let pointer = self.meow.seat.get_pointer().expect("seat has a pointer");
            let pos = pointer.current_location();
            let upper = self
                .meow
                .layout
                .monitor_at(pos)
                .and_then(|m| self.meow.output_by_name(&m.name))
                .map(|o| self.meow.upper_layers(o))
                .unwrap_or(&[]);
            if self.meow.layer_at(pos, upper).is_none() {
                // Either axis: down or right goes to later workspaces.
                let amount = [Axis::Vertical, Axis::Horizontal]
                    .into_iter()
                    .map(|axis| match event.amount_v120(axis) {
                        Some(v120) => v120 / 120.0,
                        None => event.amount(axis).unwrap_or(0.0) / 50.0,
                    })
                    .sum::<f64>();
                if amount != 0.0 {
                    self.overview_scroll(pos, amount);
                }
                return;
            }
        }
        if matches!(source, AxisSource::Wheel | AxisSource::WheelTilt)
            && self.wheel_binds::<I>(&event)
        {
            return;
        }
        // The device's scroll_factor from the config.
        let factor = self
            .meow
            .scroll_factors
            .get(&event.device().id())
            .copied()
            .unwrap_or(1.0);
        let amount = |axis| {
            factor
                * event
                    .amount(axis)
                    .unwrap_or_else(|| event.amount_v120(axis).unwrap_or(0.0) * 15.0 / 120.0)
        };
        let mut frame = AxisFrame::new(event.time_msec()).source(source);
        for axis in [Axis::Horizontal, Axis::Vertical] {
            let value = amount(axis);
            if value != 0.0 {
                frame = frame.value(axis, value);
                if let Some(v120) = event.amount_v120(axis) {
                    frame = frame.v120(axis, (v120 * factor).round() as i32);
                }
            }
            if source == AxisSource::Finger && event.amount(axis) == Some(0.0) {
                frame = frame.stop(axis);
            }
        }
        let pointer = self.meow.seat.get_pointer().expect("seat has a pointer");
        pointer.axis(self, frame);
        pointer.frame(self);
    }
}
