//! Pointer, touchpad, tablet and touch device settings (libinput).
//!
//! Settings are given per device type (`[input.touchpad]`, `[input.mouse]`,
//! …) and can be overridden for one device by name
//! (`[input.device."Logitech G Pro"]`). Anything left unset keeps the
//! device's own default, so an empty config changes nothing.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer};

use crate::Keyboard;

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Input {
    pub keyboard: Keyboard,
    pub touchpad: DeviceSettings,
    pub mouse: DeviceSettings,
    pub trackpoint: DeviceSettings,
    pub trackball: DeviceSettings,
    pub tablet: DeviceSettings,
    pub touch: DeviceSettings,
    /// Overrides for single devices, by the name libinput reports.
    pub device: BTreeMap<String, DeviceSettings>,
}

/// The kinds of device that get their own settings section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Touchpad,
    Mouse,
    Trackpoint,
    Trackball,
    Tablet,
    Touch,
}

impl Input {
    /// The settings for a device: its type's section, with its own
    /// `[input.device."name"]` entry laid over it.
    pub fn settings_for(&self, kind: DeviceKind, name: &str) -> DeviceSettings {
        let base = match kind {
            DeviceKind::Touchpad => &self.touchpad,
            DeviceKind::Mouse => &self.mouse,
            DeviceKind::Trackpoint => &self.trackpoint,
            DeviceKind::Trackball => &self.trackball,
            DeviceKind::Tablet => &self.tablet,
            DeviceKind::Touch => &self.touch,
        };
        let mut s = match self.device.get(name) {
            Some(own) => own.clone().or(base),
            None => base.clone(),
        };
        // Unlike libinput, touchpads tap to click and scroll naturally
        // unless told otherwise.
        if kind == DeviceKind::Touchpad {
            s.tap.get_or_insert(true);
            s.natural_scroll.get_or_insert(true);
        }
        s
    }
}

/// libinput settings. Each is optional: unset means "leave the device's
/// default". Settings a device doesn't support are ignored for it.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DeviceSettings {
    /// Tap to click.
    pub tap: Option<bool>,
    /// Which buttons one/two/three-finger taps press.
    pub tap_button_map: Option<ButtonMap>,
    /// Tap then hold to drag.
    pub tap_drag: Option<bool>,
    /// Keep dragging briefly after lifting the finger.
    pub drag_lock: Option<DragLock>,
    pub natural_scroll: Option<bool>,
    pub accel_profile: Option<AccelProfile>,
    /// Pointer speed, -1 (slowest) to 1 (fastest).
    #[serde(deserialize_with = "accel_speed")]
    pub accel_speed: Option<f64>,
    pub scroll_method: Option<ScrollMethod>,
    /// Button for `scroll_method = "on-button-down"`, as an evdev code
    /// (`274` is the middle button).
    pub scroll_button: Option<u32>,
    /// The scroll button toggles scrolling instead of being held.
    pub scroll_button_lock: Option<bool>,
    /// Multiplies scroll distances (applied by meowm, 0–10).
    #[serde(deserialize_with = "scroll_factor")]
    pub scroll_factor: Option<f64>,
    /// How touchpad clicks pick a button.
    pub click_method: Option<ClickMethod>,
    /// Which buttons clicks with one/two/three fingers press, with
    /// `click_method = "clickfinger"`.
    pub clickfinger_button_map: Option<ButtonMap>,
    /// Pressing left and right together clicks middle.
    pub middle_emulation: Option<bool>,
    pub disable_while_typing: Option<bool>,
    pub disable_while_trackpointing: Option<bool>,
    pub send_events: Option<SendEvents>,
    pub left_handed: Option<bool>,
    /// Clockwise rotation in degrees (0–359), for trackballs and the like.
    #[serde(deserialize_with = "rotation")]
    pub rotation: Option<u32>,
    /// Tablets and touchscreens: the monitor they map to, by connector
    /// (`eDP-1`) or description.
    pub map_to_output: Option<String>,
    /// Tablets and touchscreens: the first two rows of a 3×3 matrix
    /// applied to absolute coordinates.
    pub calibration_matrix: Option<[f32; 6]>,
}

impl DeviceSettings {
    /// These settings, with unset ones taken from `base`.
    pub fn or(self, base: &Self) -> Self {
        Self {
            tap: self.tap.or(base.tap),
            tap_button_map: self.tap_button_map.or(base.tap_button_map),
            tap_drag: self.tap_drag.or(base.tap_drag),
            drag_lock: self.drag_lock.or(base.drag_lock),
            natural_scroll: self.natural_scroll.or(base.natural_scroll),
            accel_profile: self.accel_profile.or(base.accel_profile),
            accel_speed: self.accel_speed.or(base.accel_speed),
            scroll_method: self.scroll_method.or(base.scroll_method),
            scroll_button: self.scroll_button.or(base.scroll_button),
            scroll_button_lock: self.scroll_button_lock.or(base.scroll_button_lock),
            scroll_factor: self.scroll_factor.or(base.scroll_factor),
            click_method: self.click_method.or(base.click_method),
            clickfinger_button_map: self.clickfinger_button_map.or(base.clickfinger_button_map),
            middle_emulation: self.middle_emulation.or(base.middle_emulation),
            disable_while_typing: self.disable_while_typing.or(base.disable_while_typing),
            disable_while_trackpointing: self
                .disable_while_trackpointing
                .or(base.disable_while_trackpointing),
            send_events: self.send_events.or(base.send_events),
            left_handed: self.left_handed.or(base.left_handed),
            rotation: self.rotation.or(base.rotation),
            map_to_output: self.map_to_output.or_else(|| base.map_to_output.clone()),
            calibration_matrix: self.calibration_matrix.or(base.calibration_matrix),
        }
    }
}

/// Buttons for one, two and three fingers: left-right-middle or
/// left-middle-right.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ButtonMap {
    Lrm,
    Lmr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DragLock {
    Off,
    /// Ends a short while after the finger lifts.
    Timeout,
    /// Ends only with another tap.
    Sticky,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AccelProfile {
    Adaptive,
    Flat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScrollMethod {
    None,
    TwoFinger,
    Edge,
    OnButtonDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClickMethod {
    /// The bottom of the touchpad is split into left/middle/right areas.
    ButtonAreas,
    /// The number of fingers on the pad picks the button.
    Clickfinger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SendEvents {
    Enabled,
    Disabled,
    /// Off while an external mouse is plugged in (touchpads).
    DisabledOnExternalMouse,
}

fn optional_ranged<'de, D>(d: D, lo: f64, hi: f64, what: &str) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    let v = f64::deserialize(d)?;
    if !(lo..=hi).contains(&v) {
        return Err(serde::de::Error::custom(format!(
            "{what} must be between {lo} and {hi}, got {v}"
        )));
    }
    Ok(Some(v))
}

fn accel_speed<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    optional_ranged(d, -1.0, 1.0, "accel_speed")
}

fn scroll_factor<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    optional_ranged(d, 0.0, 10.0, "scroll_factor")
}

fn rotation<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    let v = u32::deserialize(d)?;
    if v >= 360 {
        return Err(serde::de::Error::custom(format!(
            "rotation must be between 0 and 359, got {v}"
        )));
    }
    Ok(Some(v))
}

#[cfg(test)]
mod tests {
    use crate::Config;

    use super::*;

    #[test]
    fn device_overrides_layer_over_type_settings() {
        let c = Config::parse(
            r#"
            [input.touchpad]
            tap = true
            natural_scroll = true
            accel_speed = 0.2
            click_method = "clickfinger"
            send_events = "disabled-on-external-mouse"

            [input.mouse]
            accel_profile = "flat"

            [input.device."Logitech G Pro"]
            accel_speed = -0.2

            [input.device."ELAN0001:00 04F3:3140 Touchpad"]
            natural_scroll = false
            "#,
        )
        .unwrap();

        let mouse = c.input.settings_for(DeviceKind::Mouse, "Logitech G Pro");
        assert_eq!(mouse.accel_profile, Some(AccelProfile::Flat));
        assert_eq!(mouse.accel_speed, Some(-0.2));

        let pad = c
            .input
            .settings_for(DeviceKind::Touchpad, "ELAN0001:00 04F3:3140 Touchpad");
        assert_eq!(pad.tap, Some(true));
        assert_eq!(pad.natural_scroll, Some(false));
        assert_eq!(pad.click_method, Some(ClickMethod::Clickfinger));
        assert_eq!(pad.send_events, Some(SendEvents::DisabledOnExternalMouse));

        let other = c
            .input
            .settings_for(DeviceKind::Trackpoint, "TPPS/2 IBM TrackPoint");
        assert_eq!(other, DeviceSettings::default());
    }

    #[test]
    fn bad_device_settings_are_rejected() {
        for text in [
            "[input.touchpad]\naccel_speed = 1.5\n",
            "[input.touchpad]\nscroll_method = \"three-finger\"\n",
            "[input.mouse]\nrotation = 360\n",
            "[input.mouse]\nnatual_scroll = true\n",
            "[input.device.\"x\"]\ntapp = true\n",
        ] {
            assert!(Config::parse(text).is_err(), "`{text}` should be rejected");
        }
    }
}
