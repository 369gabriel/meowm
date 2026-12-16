//! ext-session-lock: screen lockers such as swaylock.
//!
//! While locked, outputs show only the locker's surfaces, it alone gets
//! input, and only bindings marked `allow_when_locked` (and VT switching)
//! work. The lock is confirmed to the locker only once every output has
//! drawn a locked frame, so nothing private shows while it starts. If the
//! locker dies, the session stays locked and a new locker may take over.

use smithay::{
    delegate_session_lock,
    output::Output,
    reexports::{
        wayland_protocols::ext::session_lock::v1::server::ext_session_lock_v1::ExtSessionLockV1,
        wayland_server::{
            Resource,
            protocol::{wl_output::WlOutput, wl_surface::WlSurface},
        },
    },
    wayland::{
        fractional_scale::with_fractional_scale,
        session_lock::{LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker},
    },
};
use tracing::info;

use crate::state::{Meow, State, output_geometry};

/// Whether the session is locked.
#[derive(Default)]
pub enum LockState {
    #[default]
    Unlocked,
    /// Locked, waiting for every output to show it before telling the
    /// locker.
    Locking {
        locker: SessionLocker,
        drawn: Vec<Output>,
    },
    Locked(ExtSessionLockV1),
}

impl LockState {
    /// Whether a locker currently holds the lock (as opposed to having
    /// crashed while holding it).
    fn has_live_locker(&self) -> bool {
        match self {
            LockState::Unlocked => false,
            LockState::Locking { locker, .. } => locker.ext_session_lock().is_alive(),
            LockState::Locked(lock) => lock.is_alive(),
        }
    }
}

impl Meow {
    pub fn is_locked(&self) -> bool {
        !matches!(self.lock, LockState::Unlocked)
    }

    /// The locker's surface on `output`.
    pub fn lock_surface(&self, output: &Output) -> Option<&LockSurface> {
        self.lock_surfaces
            .iter()
            .find(|(o, _)| o == output)
            .map(|(_, s)| s)
    }

    /// The output showing the lock surface `surface`.
    pub fn lock_surface_output(&self, surface: &WlSurface) -> Option<Output> {
        self.lock_surfaces
            .iter()
            .find(|(_, s)| s.wl_surface() == surface)
            .map(|(o, _)| o.clone())
    }
}

impl SessionLockHandler for State {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.meow.session_lock_state
    }

    fn lock(&mut self, locker: SessionLocker) {
        if self.meow.lock.has_live_locker() {
            // Someone else holds the lock: dropping the locker refuses it.
            return;
        }
        if self.meow.is_locked() {
            // The previous locker died. The screen already shows nothing
            // private, so the new one takes over at once.
            info!("a new locker took over the session lock");
            self.meow.lock_surfaces.clear();
            let lock = locker.ext_session_lock().clone();
            locker.lock();
            self.meow.lock = LockState::Locked(lock);
        } else {
            info!("session locked");
            self.meow.lock = LockState::Locking {
                locker,
                drawn: Vec::new(),
            };
            self.confirm_lock_if_shown();
        }
        // The locker needs the keyboard: no more picking.
        self.end_share_picker(None);
        // Popup grabs and the like end; the keyboard goes to the locker.
        if let Some(pointer) = self.meow.seat.get_pointer() {
            pointer.unset_grab(self, smithay::utils::SERIAL_COUNTER.next_serial(), 0);
        }
        if let Some(keyboard) = self.meow.seat.get_keyboard() {
            keyboard.unset_grab(self);
        }
        self.update_focus();
        self.queue_redraw_all();
    }

    fn unlock(&mut self) {
        info!("session unlocked");
        self.meow.lock = LockState::Unlocked;
        self.meow.lock_surfaces.clear();
        self.update_focus();
        self.queue_redraw_all();
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        let Some(output) = Output::from_resource(&output) else {
            return;
        };
        let size = output_geometry(&output).size;
        surface.with_pending_state(|s| {
            s.size = Some((size.w.max(1) as u32, size.h.max(1) as u32).into());
        });
        let scale = output.current_scale().fractional_scale();
        smithay::wayland::compositor::with_states(surface.wl_surface(), |states| {
            with_fractional_scale(states, |fs| fs.set_preferred_scale(scale));
        });
        output.enter(surface.wl_surface());
        surface.send_configure();
        self.meow.lock_surfaces.retain(|(o, _)| *o != output);
        self.meow.lock_surfaces.push((output.clone(), surface));
        self.update_focus();
        self.queue_redraw(&output);
    }
}
delegate_session_lock!(State);

impl State {
    /// After `output` drew a frame: confirms the lock once every output
    /// shows it.
    pub fn lock_frame_drawn(&mut self, output: &Output) {
        let LockState::Locking { drawn, .. } = &mut self.meow.lock else {
            return;
        };
        if !drawn.contains(output) {
            drawn.push(output.clone());
        }
        self.confirm_lock_if_shown();
    }

    /// Tells the locker the session is locked once every output (if any)
    /// has drawn a locked frame. Also called when an output goes away.
    pub fn confirm_lock_if_shown(&mut self) {
        let LockState::Locking { drawn, .. } = &self.meow.lock else {
            return;
        };
        if !self.meow.outputs.iter().all(|o| drawn.contains(o)) {
            return;
        }
        let LockState::Locking { locker, .. } =
            std::mem::replace(&mut self.meow.lock, LockState::Unlocked)
        else {
            unreachable!()
        };
        let lock = locker.ext_session_lock().clone();
        locker.lock();
        self.meow.lock = LockState::Locked(lock);
    }
}

impl Meow {
    /// A lock surface follows its output's size.
    pub fn resize_lock_surface(&self, output: &Output) {
        if let Some(surface) = self.lock_surface(output) {
            let size = output_geometry(output).size;
            surface.with_pending_state(|s| {
                s.size = Some((size.w.max(1) as u32, size.h.max(1) as u32).into());
            });
            surface.send_configure();
        }
    }
}
