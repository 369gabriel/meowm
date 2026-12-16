//! libinput device settings: which section of the config a device uses,
//! and applying it.
//!
//! Every setting is applied every time, unset ones as the device's own
//! default, so removing a line from the config really undoes it on reload.

use meowm_config::{
    AccelProfile, ButtonMap, ClickMethod, DeviceKind, DeviceSettings, DragLock, ScrollMethod,
    SendEvents,
};
use smithay::reexports::input::{
    self as libinput, AsRaw, DeviceCapability, DeviceConfigError, DeviceConfigResult,
    ScrollButtonLockState, SendEventsMode, TapButtonMap,
};

/// What happened to one setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    Ok,
    /// The device doesn't have this setting.
    Unsupported,
    /// The device rejected the value.
    Invalid,
}

/// The settings meowm applies. `None` means "the device's default". A
/// trait so the mapping from the config can be tested without devices.
pub trait ConfigureDevice {
    fn tap(&mut self, v: Option<bool>) -> Applied;
    fn tap_button_map(&mut self, v: Option<ButtonMap>) -> Applied;
    fn tap_drag(&mut self, v: Option<bool>) -> Applied;
    fn drag_lock(&mut self, v: Option<DragLock>) -> Applied;
    fn natural_scroll(&mut self, v: Option<bool>) -> Applied;
    fn accel_profile(&mut self, v: Option<AccelProfile>) -> Applied;
    fn accel_speed(&mut self, v: Option<f64>) -> Applied;
    fn scroll_method(&mut self, v: Option<ScrollMethod>) -> Applied;
    fn scroll_button(&mut self, v: Option<u32>) -> Applied;
    fn scroll_button_lock(&mut self, v: Option<bool>) -> Applied;
    fn click_method(&mut self, v: Option<ClickMethod>) -> Applied;
    fn clickfinger_button_map(&mut self, v: Option<ButtonMap>) -> Applied;
    fn middle_emulation(&mut self, v: Option<bool>) -> Applied;
    fn disable_while_typing(&mut self, v: Option<bool>) -> Applied;
    fn disable_while_trackpointing(&mut self, v: Option<bool>) -> Applied;
    fn send_events(&mut self, v: Option<SendEvents>) -> Applied;
    fn left_handed(&mut self, v: Option<bool>) -> Applied;
    fn rotation(&mut self, v: Option<u32>) -> Applied;
    fn calibration_matrix(&mut self, v: Option<[f32; 6]>) -> Applied;
}

/// Settings that were set in the config but didn't apply.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub unsupported: Vec<&'static str>,
    pub invalid: Vec<&'static str>,
}

/// Applies `s` to a device.
pub fn apply(dev: &mut impl ConfigureDevice, s: &DeviceSettings) -> Report {
    let mut report = Report::default();
    macro_rules! set {
        ($method:ident, $value:expr) => {{
            let value = $value;
            let explicit = value.is_some();
            match dev.$method(value) {
                Applied::Unsupported if explicit => report.unsupported.push(stringify!($method)),
                Applied::Invalid if explicit => report.invalid.push(stringify!($method)),
                _ => {}
            }
        }};
    }
    // Send-events first: a disabled device ignores the rest anyway.
    set!(send_events, s.send_events);
    set!(tap, s.tap);
    set!(tap_button_map, s.tap_button_map);
    set!(tap_drag, s.tap_drag);
    set!(drag_lock, s.drag_lock);
    set!(natural_scroll, s.natural_scroll);
    set!(accel_profile, s.accel_profile);
    set!(accel_speed, s.accel_speed);
    set!(scroll_method, s.scroll_method);
    set!(scroll_button, s.scroll_button);
    set!(scroll_button_lock, s.scroll_button_lock);
    set!(click_method, s.click_method);
    set!(clickfinger_button_map, s.clickfinger_button_map);
    set!(middle_emulation, s.middle_emulation);
    set!(disable_while_typing, s.disable_while_typing);
    set!(disable_while_trackpointing, s.disable_while_trackpointing);
    set!(left_handed, s.left_handed);
    set!(rotation, s.rotation);
    set!(calibration_matrix, s.calibration_matrix);
    report
}

/// Which settings section a device uses; `None` for devices that have
/// none (keyboards, switches).
pub fn device_kind(device: &libinput::Device) -> Option<DeviceKind> {
    if device.has_capability(DeviceCapability::TabletTool) {
        return Some(DeviceKind::Tablet);
    }
    if device.has_capability(DeviceCapability::Touch) {
        return Some(DeviceKind::Touch);
    }
    if !device.has_capability(DeviceCapability::Pointer) {
        return None;
    }
    if device.config_tap_finger_count() > 0 {
        return Some(DeviceKind::Touchpad);
    }
    // SAFETY: the udev device is only read here, on the libinput thread.
    let udev = unsafe { device.udev_device() };
    let prop = |name: &str| {
        udev.as_ref()
            .and_then(|d| d.property_value(name))
            .is_some_and(|v| v == "1")
    };
    Some(if prop("ID_INPUT_POINTINGSTICK") {
        DeviceKind::Trackpoint
    } else if prop("ID_INPUT_TRACKBALL") {
        DeviceKind::Trackball
    } else {
        DeviceKind::Mouse
    })
}

fn status(r: DeviceConfigResult) -> Applied {
    match r {
        Ok(()) => Applied::Ok,
        Err(DeviceConfigError::Unsupported) => Applied::Unsupported,
        Err(_) => Applied::Invalid,
    }
}

/// A raw `libinput_config_status`.
fn raw_status(r: u32) -> Applied {
    match r {
        0 => Applied::Ok,
        1 => Applied::Unsupported,
        _ => Applied::Invalid,
    }
}

fn button_map(m: ButtonMap) -> TapButtonMap {
    match m {
        ButtonMap::Lrm => TapButtonMap::LeftRightMiddle,
        ButtonMap::Lmr => TapButtonMap::LeftMiddleRight,
    }
}

/// `libinput_device_config_click_set_clickfinger_button_map` (libinput
/// 1.26+), looked up at runtime so older libinput still works.
fn set_clickfinger_map()
-> Option<unsafe extern "C" fn(*mut libinput::ffi::libinput_device, u32) -> u32> {
    use std::sync::OnceLock;
    static F: OnceLock<usize> = OnceLock::new();
    let addr = *F.get_or_init(|| {
        // SAFETY: dlsym with a valid NUL-terminated name.
        unsafe {
            libc::dlsym(
                libc::RTLD_DEFAULT,
                c"libinput_device_config_click_set_clickfinger_button_map".as_ptr(),
            ) as usize
        }
    });
    // SAFETY: the symbol has this signature in every libinput that has it.
    (addr != 0).then(|| unsafe { std::mem::transmute::<usize, _>(addr) })
}

impl ConfigureDevice for libinput::Device {
    fn tap(&mut self, v: Option<bool>) -> Applied {
        if self.config_tap_finger_count() == 0 {
            return Applied::Unsupported;
        }
        let v = v.unwrap_or_else(|| self.config_tap_default_enabled());
        status(self.config_tap_set_enabled(v))
    }

    fn tap_button_map(&mut self, v: Option<ButtonMap>) -> Applied {
        let Some(map) = v
            .map(button_map)
            .or_else(|| self.config_tap_default_button_map())
        else {
            return Applied::Unsupported;
        };
        status(self.config_tap_set_button_map(map))
    }

    fn tap_drag(&mut self, v: Option<bool>) -> Applied {
        let v = v.unwrap_or_else(|| self.config_tap_default_drag_enabled());
        status(self.config_tap_set_drag_enabled(v))
    }

    fn drag_lock(&mut self, v: Option<DragLock>) -> Applied {
        // 2 (sticky) exists since libinput 1.27; older versions reject it.
        let state = match v {
            None => u32::from(self.config_tap_default_drag_lock_enabled()),
            Some(DragLock::Off) => 0,
            Some(DragLock::Timeout) => 1,
            Some(DragLock::Sticky) => 2,
        };
        // SAFETY: the device pointer is valid for the call.
        raw_status(unsafe {
            libinput::ffi::libinput_device_config_tap_set_drag_lock_enabled(
                self.as_raw_mut(),
                state,
            )
        })
    }

    fn natural_scroll(&mut self, v: Option<bool>) -> Applied {
        let v = v.unwrap_or_else(|| self.config_scroll_default_natural_scroll_enabled());
        status(self.config_scroll_set_natural_scroll_enabled(v))
    }

    fn accel_profile(&mut self, v: Option<AccelProfile>) -> Applied {
        let profile = match v {
            Some(AccelProfile::Flat) => Some(libinput::AccelProfile::Flat),
            Some(AccelProfile::Adaptive) => Some(libinput::AccelProfile::Adaptive),
            None => self.config_accel_default_profile(),
        };
        match profile {
            Some(p) => status(self.config_accel_set_profile(p)),
            None => Applied::Unsupported,
        }
    }

    fn accel_speed(&mut self, v: Option<f64>) -> Applied {
        if !self.config_accel_is_available() {
            return Applied::Unsupported;
        }
        let v = v.unwrap_or_else(|| self.config_accel_default_speed());
        status(self.config_accel_set_speed(v))
    }

    fn scroll_method(&mut self, v: Option<ScrollMethod>) -> Applied {
        let method = match v {
            Some(ScrollMethod::None) => Some(libinput::ScrollMethod::NoScroll),
            Some(ScrollMethod::TwoFinger) => Some(libinput::ScrollMethod::TwoFinger),
            Some(ScrollMethod::Edge) => Some(libinput::ScrollMethod::Edge),
            Some(ScrollMethod::OnButtonDown) => Some(libinput::ScrollMethod::OnButtonDown),
            None => self.config_scroll_default_method(),
        };
        match method {
            Some(m) => status(self.config_scroll_set_method(m)),
            None => Applied::Unsupported,
        }
    }

    fn scroll_button(&mut self, v: Option<u32>) -> Applied {
        let v = v.unwrap_or_else(|| self.config_scroll_default_button());
        status(self.config_scroll_set_button(v))
    }

    fn scroll_button_lock(&mut self, v: Option<bool>) -> Applied {
        let state = match v {
            Some(true) => ScrollButtonLockState::Enabled,
            Some(false) => ScrollButtonLockState::Disabled,
            None => self.config_scroll_default_button_lock(),
        };
        status(self.config_scroll_set_button_lock(state))
    }

    fn click_method(&mut self, v: Option<ClickMethod>) -> Applied {
        let method = match v {
            Some(ClickMethod::ButtonAreas) => Some(libinput::ClickMethod::ButtonAreas),
            Some(ClickMethod::Clickfinger) => Some(libinput::ClickMethod::Clickfinger),
            None => self.config_click_default_method(),
        };
        match method {
            Some(m) => status(self.config_click_set_method(m)),
            None => Applied::Unsupported,
        }
    }

    fn clickfinger_button_map(&mut self, v: Option<ButtonMap>) -> Applied {
        let Some(set) = set_clickfinger_map() else {
            return Applied::Unsupported;
        };
        // libinput's default is left-right-middle.
        let map = match v.unwrap_or(ButtonMap::Lrm) {
            ButtonMap::Lrm => 0,
            ButtonMap::Lmr => 1,
        };
        // SAFETY: the device pointer is valid for the call.
        raw_status(unsafe { set(self.as_raw_mut(), map) })
    }

    fn middle_emulation(&mut self, v: Option<bool>) -> Applied {
        let v = v.unwrap_or_else(|| self.config_middle_emulation_default_enabled());
        status(self.config_middle_emulation_set_enabled(v))
    }

    fn disable_while_typing(&mut self, v: Option<bool>) -> Applied {
        let v = v.unwrap_or_else(|| self.config_dwt_default_enabled());
        status(self.config_dwt_set_enabled(v))
    }

    fn disable_while_trackpointing(&mut self, v: Option<bool>) -> Applied {
        let v = v.unwrap_or_else(|| self.config_dwtp_default_enabled());
        status(self.config_dwtp_set_enabled(v))
    }

    fn send_events(&mut self, v: Option<SendEvents>) -> Applied {
        let mode = match v {
            Some(SendEvents::Enabled) => SendEventsMode::ENABLED,
            Some(SendEvents::Disabled) => SendEventsMode::DISABLED,
            Some(SendEvents::DisabledOnExternalMouse) => SendEventsMode::DISABLED_ON_EXTERNAL_MOUSE,
            // libinput's default is always "enabled".
            None => SendEventsMode::ENABLED,
        };
        status(self.config_send_events_set_mode(mode))
    }

    fn left_handed(&mut self, v: Option<bool>) -> Applied {
        let v = v.unwrap_or_else(|| self.config_left_handed_default());
        status(self.config_left_handed_set(v))
    }

    fn rotation(&mut self, v: Option<u32>) -> Applied {
        let v = v.unwrap_or_else(|| self.config_rotation_default_angle());
        status(self.config_rotation_set_angle(v))
    }

    fn calibration_matrix(&mut self, v: Option<[f32; 6]>) -> Applied {
        match v.or_else(|| self.config_calibration_default_matrix()) {
            Some(m) => status(self.config_calibration_set_matrix(m)),
            None => Applied::Unsupported,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use meowm_config::Config;

    use super::*;

    /// Records what was set; `None` values are recorded as "default".
    #[derive(Default)]
    struct Mock {
        set: BTreeMap<&'static str, String>,
        unsupported: Vec<&'static str>,
    }

    macro_rules! mock_methods {
        ($($name:ident: $ty:ty),* $(,)?) => {
            impl ConfigureDevice for Mock {
                $(fn $name(&mut self, v: Option<$ty>) -> Applied {
                    if self.unsupported.contains(&stringify!($name)) {
                        return Applied::Unsupported;
                    }
                    let shown = v.map_or_else(|| "default".to_owned(), |v| format!("{v:?}"));
                    self.set.insert(stringify!($name), shown);
                    Applied::Ok
                })*
            }
        };
    }

    mock_methods! {
        tap: bool, tap_button_map: ButtonMap, tap_drag: bool, drag_lock: DragLock,
        natural_scroll: bool, accel_profile: AccelProfile, accel_speed: f64,
        scroll_method: ScrollMethod, scroll_button: u32, scroll_button_lock: bool,
        click_method: ClickMethod, clickfinger_button_map: ButtonMap, middle_emulation: bool,
        disable_while_typing: bool, disable_while_trackpointing: bool, send_events: SendEvents,
        left_handed: bool, rotation: u32, calibration_matrix: [f32; 6],
    }

    #[test]
    fn touchpad_settings_reach_the_device() {
        let config = Config::parse(
            r#"
            [input.touchpad]
            tap = true
            natural_scroll = true
            accel_speed = 0.2
            click_method = "clickfinger"
            drag_lock = "sticky"

            [input.device."ELAN Touchpad"]
            natural_scroll = false
            "#,
        )
        .unwrap();
        let settings = config
            .input
            .settings_for(DeviceKind::Touchpad, "ELAN Touchpad");
        let mut dev = Mock::default();
        let report = apply(&mut dev, &settings);

        assert_eq!(report, Report::default());
        assert_eq!(dev.set["tap"], "true");
        assert_eq!(
            dev.set["natural_scroll"], "false",
            "the device's own entry wins"
        );
        assert_eq!(dev.set["accel_speed"], "0.2");
        assert_eq!(dev.set["click_method"], "Clickfinger");
        assert_eq!(dev.set["drag_lock"], "Sticky");
        // Everything else is reset to the device's default.
        assert_eq!(dev.set["left_handed"], "default");
        assert_eq!(dev.set["send_events"], "default");
        assert_eq!(dev.set.len(), 19, "every setting is applied");
    }

    #[test]
    fn unsupported_settings_are_reported_only_when_set() {
        let config = Config::parse("[input.mouse]\nleft_handed = true\ntap = true\n").unwrap();
        let settings = config
            .input
            .settings_for(DeviceKind::Mouse, "Logitech G Pro");
        let mut dev = Mock {
            unsupported: vec!["tap", "tap_drag", "rotation"],
            ..Mock::default()
        };
        let report = apply(&mut dev, &settings);
        // tap_drag and rotation aren't set, so their absence is no news.
        assert_eq!(report.unsupported, vec!["tap"]);
        assert_eq!(dev.set["left_handed"], "true");
    }
}
