//! wlr-output-management: wlr-randr, wdisplays and kanshi see every
//! connected monitor (on or off) and can change mode, position, scale,
//! transform and adaptive sync, or turn monitors on and off.
//!
//! Changes become runtime overrides of the config's settings for those
//! monitors, kept until the config is reloaded. `test` checks a
//! configuration without applying it.

use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use meowm_config::{ModeInfo, ModeSpec, OutputSettings, Vrr};
use smithay::{
    reexports::{
        wayland_protocols_wlr::output_management::v1::server::{
            zwlr_output_configuration_head_v1::{self, ZwlrOutputConfigurationHeadV1},
            zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
            zwlr_output_head_v1::{self, AdaptiveSyncState, ZwlrOutputHeadV1},
            zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
            zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
        },
        wayland_server::{
            Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
            backend::ClientId, protocol::wl_output,
        },
    },
    utils::Transform,
};
use tracing::{info, warn};

use crate::state::{State, is_privileged};

const VERSION: u32 = 4;

/// A connected monitor as output-management clients see it.
#[derive(Clone, Debug, PartialEq)]
pub struct Head {
    /// The connector: `eDP-1`, `DP-2`.
    pub name: String,
    pub description: String,
    pub make: String,
    pub model: String,
    pub serial: String,
    pub size_mm: (i32, i32),
    pub modes: Vec<ModeInfo>,
    /// `None` while the monitor is off.
    pub current: Option<HeadState>,
    /// What it is configured to be (config plus runtime changes).
    pub settings: OutputSettings,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HeadState {
    /// Index into [`Head::modes`].
    pub mode: Option<usize>,
    pub position: (i32, i32),
    pub transform: Transform,
    pub scale: f64,
    pub vrr: bool,
}

pub struct OutputManagementState {
    serial: u32,
    heads: Vec<Head>,
    managers: Vec<Manager>,
    /// The outputs changed: compare and tell clients after this dispatch.
    pub dirty: bool,
}

/// One client's view: its objects for each head and its modes.
struct Manager {
    manager: ZwlrOutputManagerV1,
    heads: Vec<(String, ZwlrOutputHeadV1, Vec<ZwlrOutputModeV1>)>,
}

impl OutputManagementState {
    /// The monitors as last seen.
    pub fn heads(&self) -> Vec<Head> {
        self.heads.clone()
    }

    pub fn new(dh: &DisplayHandle) -> Self {
        dh.create_global::<State, ZwlrOutputManagerV1, _>(VERSION, ());
        Self {
            serial: 1,
            heads: Vec::new(),
            managers: Vec::new(),
            dirty: true,
        }
    }
}

impl Manager {
    fn send_head(&mut self, dh: &DisplayHandle, head: &Head) {
        let Some(client) = self.manager.client() else {
            return;
        };
        let version = self.manager.version();
        let Ok(h) =
            client.create_resource::<ZwlrOutputHeadV1, _, State>(dh, version, head.name.clone())
        else {
            return;
        };
        self.manager.head(&h);
        h.name(head.name.clone());
        h.description(head.description.clone());
        if head.size_mm.0 > 0 && head.size_mm.1 > 0 {
            h.physical_size(head.size_mm.0, head.size_mm.1);
        }
        let mut modes = Vec::with_capacity(head.modes.len());
        for (i, m) in head.modes.iter().enumerate() {
            let Ok(mode) = client.create_resource::<ZwlrOutputModeV1, _, State>(
                dh,
                version,
                (head.name.clone(), i),
            ) else {
                continue;
            };
            h.mode(&mode);
            mode.size(i32::from(m.width), i32::from(m.height));
            mode.refresh(i32::try_from(m.refresh).unwrap_or(0));
            if m.preferred {
                mode.preferred();
            }
            modes.push(mode);
        }
        if version >= 2 {
            h.make(head.make.clone());
            h.model(head.model.clone());
            h.serial_number(head.serial.clone());
        }
        send_state(&h, &modes, head.current.as_ref(), None);
        self.heads.push((head.name.clone(), h, modes));
    }
}

/// Sends a head's on/off state, mode, position, transform, scale and
/// adaptive sync: all of them, or only what differs from `old`.
fn send_state(
    h: &ZwlrOutputHeadV1,
    modes: &[ZwlrOutputModeV1],
    new: Option<&HeadState>,
    old: Option<Option<&HeadState>>,
) {
    let changed_power = old.is_none_or(|o| o.is_some() != new.is_some());
    if changed_power {
        h.enabled(i32::from(new.is_some()));
    }
    let Some(new) = new else {
        return;
    };
    let old = old.flatten().filter(|_| !changed_power);
    if old.is_none_or(|o| o.mode != new.mode)
        && let Some(mode) = new.mode.and_then(|i| modes.get(i))
    {
        h.current_mode(mode);
    }
    if old.is_none_or(|o| o.position != new.position) {
        h.position(new.position.0, new.position.1);
    }
    if old.is_none_or(|o| o.transform != new.transform) {
        h.transform(wl_transform(new.transform));
    }
    if old.is_none_or(|o| o.scale != new.scale) {
        h.scale(new.scale);
    }
    if h.version() >= 4 && old.is_none_or(|o| o.vrr != new.vrr) {
        h.adaptive_sync(if new.vrr {
            AdaptiveSyncState::Enabled
        } else {
            AdaptiveSyncState::Disabled
        });
    }
}

fn wl_transform(t: Transform) -> wl_output::Transform {
    match t {
        Transform::Normal => wl_output::Transform::Normal,
        Transform::_90 => wl_output::Transform::_90,
        Transform::_180 => wl_output::Transform::_180,
        Transform::_270 => wl_output::Transform::_270,
        Transform::Flipped => wl_output::Transform::Flipped,
        Transform::Flipped90 => wl_output::Transform::Flipped90,
        Transform::Flipped180 => wl_output::Transform::Flipped180,
        Transform::Flipped270 => wl_output::Transform::Flipped270,
    }
}

fn config_transform(t: wl_output::Transform) -> Option<meowm_config::Transform> {
    use meowm_config::Transform as T;
    Some(match t {
        wl_output::Transform::Normal => T::Normal,
        wl_output::Transform::_90 => T::Rotate90,
        wl_output::Transform::_180 => T::Rotate180,
        wl_output::Transform::_270 => T::Rotate270,
        wl_output::Transform::Flipped => T::Flipped,
        wl_output::Transform::Flipped90 => T::Flipped90,
        wl_output::Transform::Flipped180 => T::Flipped180,
        wl_output::Transform::Flipped270 => T::Flipped270,
        _ => return None,
    })
}

impl State {
    /// Tells output-management clients what changed since last time.
    pub fn refresh_output_management(&mut self) {
        if !self.meow.output_management.dirty {
            return;
        }
        self.meow.output_management.dirty = false;
        let heads = crate::backend::output_heads(self);
        let dh = self.meow.display_handle.clone();
        let OutputManagementState {
            serial,
            heads: old_heads,
            managers,
            ..
        } = &mut self.meow.output_management;
        if heads == *old_heads {
            return;
        }
        *serial = serial.wrapping_add(1);
        let old = |name: &str| old_heads.iter().find(|o| o.name == name);
        for m in managers.iter_mut() {
            // Heads that went away, or whose modes changed, are finished
            // (and the latter sent again as new heads).
            m.heads.retain(|(name, h, modes)| {
                let keep = heads.iter().any(|new| {
                    new.name == *name && old(name).is_some_and(|o| o.modes == new.modes)
                });
                if !keep {
                    for mode in modes {
                        mode.finished();
                    }
                    h.finished();
                }
                keep
            });
            for head in &heads {
                match m.heads.iter().find(|(name, ..)| *name == head.name) {
                    Some((_, h, modes)) => {
                        let before = old(&head.name).and_then(|o| o.current.as_ref());
                        send_state(h, modes, head.current.as_ref(), Some(before));
                    }
                    None => m.send_head(&dh, head),
                }
            }
            m.manager.done(*serial);
        }
        *old_heads = heads;
    }

    /// Checks a requested configuration and, unless `test_only`, applies
    /// it.
    fn apply_output_configuration(
        &mut self,
        changes: Vec<(String, Option<HeadChange>)>,
        test_only: bool,
    ) -> Result<(), String> {
        let heads = &self.meow.output_management.heads;
        let mut overrides: HashMap<String, OutputSettings> = HashMap::new();
        for (name, change) in changes {
            let head = heads
                .iter()
                .find(|h| h.name == name)
                .ok_or_else(|| format!("{name} is gone"))?;
            let mut s = head.settings.clone();
            match change {
                None => s.enabled = false,
                Some(change) => {
                    s.enabled = true;
                    if let Some(i) = change.mode {
                        let m = head.modes.get(i).ok_or("no such mode")?;
                        s.mode = exact(m);
                    } else if let Some((w, h, refresh)) = change.custom_mode {
                        // Only the monitor's own modes; custom timings
                        // aren't supported.
                        let m = head
                            .modes
                            .iter()
                            .filter(|m| i32::from(m.width) == w && i32::from(m.height) == h)
                            .filter(|m| {
                                refresh <= 0
                                    || (i64::from(m.refresh) - i64::from(refresh)).abs() < 500
                            })
                            .max_by_key(|m| m.refresh)
                            .ok_or_else(|| format!("{name} has no {w}x{h} mode at that rate"))?;
                        s.mode = exact(m);
                    }
                    if let Some((x, y)) = change.position {
                        s.position = Some([x, y]);
                    }
                    if let Some(t) = change.transform {
                        s.transform = t;
                    }
                    if let Some(scale) = change.scale {
                        if !(0.25..=8.0).contains(&scale) {
                            return Err(format!("scale {scale} is out of range"));
                        }
                        s.scale = Some(scale);
                    }
                    if let Some(vrr) = change.vrr {
                        s.vrr = if vrr { Vrr::On } else { Vrr::Off };
                    }
                }
            }
            overrides.insert(name, s);
        }

        let any_on = heads.iter().any(|h| {
            overrides
                .get(&h.name)
                .map_or(h.current.is_some(), |s| s.enabled)
        });
        if !any_on {
            return Err("every monitor would be off".into());
        }
        if !crate::backend::can_change_outputs(self) {
            // Nested: the window is the output; nothing to change.
            let unchanged = overrides.iter().all(|(name, s)| {
                heads
                    .iter()
                    .find(|h| h.name == *name)
                    .is_some_and(|h| matches_current(h, s))
            });
            return if unchanged {
                Ok(())
            } else {
                Err("outputs can't be changed while running nested".into())
            };
        }
        if test_only {
            return Ok(());
        }
        for (name, s) in overrides {
            info!("{name}: changed by an output-management client");
            self.meow.output_overrides.insert(name, s);
        }
        crate::backend::apply_outputs(self);
        Ok(())
    }
}

fn exact(m: &ModeInfo) -> ModeSpec {
    ModeSpec::Exact {
        width: m.width,
        height: m.height,
        refresh: Some(f64::from(m.refresh) / 1000.0),
    }
}

/// Whether settings `s` describe what head `h` already shows.
fn matches_current(h: &Head, s: &OutputSettings) -> bool {
    let Some(cur) = &h.current else {
        return !s.enabled;
    };
    let mode_ok = match &s.mode {
        ModeSpec::Exact { width, height, .. } => cur
            .mode
            .and_then(|i| h.modes.get(i))
            .is_some_and(|m| m.width == *width && m.height == *height),
        _ => true,
    };
    s.enabled
        && mode_ok
        && s.position.is_none_or(|[x, y]| (x, y) == cur.position)
        && s.scale.is_none_or(|scale| (scale - cur.scale).abs() < 1e-6)
}

impl GlobalDispatch<ZwlrOutputManagerV1, ()> for State {
    fn bind(
        state: &mut Self,
        dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrOutputManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager = data_init.init(resource, ());
        // Make sure the heads are current before the first `done`.
        state.meow.output_management.dirty = true;
        state.refresh_output_management();
        let om = &mut state.meow.output_management;
        let mut m = Manager {
            manager,
            heads: Vec::new(),
        };
        for head in &om.heads {
            m.send_head(dh, head);
        }
        m.manager.done(om.serial);
        om.managers.push(m);
    }

    fn can_view(client: Client, _global_data: &()) -> bool {
        is_privileged(&client)
    }
}

impl Dispatch<ZwlrOutputManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        manager: &ZwlrOutputManagerV1,
        request: zwlr_output_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_output_manager_v1::Request::CreateConfiguration { id, serial } => {
                data_init.init(
                    id,
                    ConfigData {
                        serial,
                        used: AtomicBool::new(false),
                        heads: Mutex::new(Vec::new()),
                    },
                );
            }
            zwlr_output_manager_v1::Request::Stop => {
                state
                    .meow
                    .output_management
                    .managers
                    .retain(|m| m.manager != *manager);
                manager.finished();
            }
            _ => {}
        }
    }

    fn destroyed(state: &mut Self, _client: ClientId, manager: &ZwlrOutputManagerV1, _data: &()) {
        state
            .meow
            .output_management
            .managers
            .retain(|m| m.manager != *manager);
    }
}

impl Dispatch<ZwlrOutputHeadV1, String> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        head: &ZwlrOutputHeadV1,
        request: zwlr_output_head_v1::Request,
        _data: &String,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        if let zwlr_output_head_v1::Request::Release = request {
            for m in &mut state.meow.output_management.managers {
                m.heads.retain(|(_, h, _)| h != head);
            }
        }
    }
}

impl Dispatch<ZwlrOutputModeV1, (String, usize)> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _mode: &ZwlrOutputModeV1,
        _request: zwlr_output_mode_v1::Request,
        _data: &(String, usize),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }
}

pub struct ConfigData {
    serial: u32,
    used: AtomicBool,
    /// Each head the client mentioned: its changes, or `None` to turn it off.
    heads: Mutex<Vec<(String, Option<ZwlrOutputConfigurationHeadV1>)>>,
}

#[derive(Default, Clone)]
pub struct HeadChange {
    mode: Option<usize>,
    custom_mode: Option<(i32, i32, i32)>,
    position: Option<(i32, i32)>,
    transform: Option<meowm_config::Transform>,
    scale: Option<f64>,
    vrr: Option<bool>,
}

pub struct ConfigHeadData {
    name: String,
    change: Mutex<HeadChange>,
}

impl Dispatch<ZwlrOutputConfigurationV1, ConfigData> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        config: &ZwlrOutputConfigurationV1,
        request: zwlr_output_configuration_v1::Request,
        data: &ConfigData,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use zwlr_output_configuration_v1::{Error, Request};
        let mention = |head: &ZwlrOutputHeadV1| -> Option<String> {
            let name = head.data::<String>()?.clone();
            let heads = data.heads.lock().unwrap();
            if heads.iter().any(|(n, _)| *n == name) {
                config.post_error(Error::AlreadyConfiguredHead, "head configured twice");
                return None;
            }
            Some(name)
        };
        match request {
            Request::EnableHead { id, head } => {
                let name = head.data::<String>().cloned().unwrap_or_default();
                let config_head = data_init.init(
                    id,
                    ConfigHeadData {
                        name: name.clone(),
                        change: Mutex::new(HeadChange::default()),
                    },
                );
                if mention(&head).is_some() {
                    data.heads.lock().unwrap().push((name, Some(config_head)));
                }
            }
            Request::DisableHead { head } => {
                if let Some(name) = mention(&head) {
                    data.heads.lock().unwrap().push((name, None));
                }
            }
            Request::Apply | Request::Test => {
                if data.used.swap(true, Ordering::Relaxed) {
                    config.post_error(Error::AlreadyUsed, "configuration already used");
                    return;
                }
                if data.serial != state.meow.output_management.serial {
                    config.cancelled();
                    return;
                }
                let changes = data
                    .heads
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|(name, head)| {
                        let change = head.as_ref().map(|h| {
                            h.data::<ConfigHeadData>()
                                .map(|d| d.change.lock().unwrap().clone())
                                .unwrap_or_default()
                        });
                        (name.clone(), change)
                    })
                    .collect();
                let test_only = matches!(request, Request::Test);
                match state.apply_output_configuration(changes, test_only) {
                    Ok(()) => config.succeeded(),
                    Err(err) => {
                        if !test_only {
                            warn!("output configuration refused: {err}");
                        }
                        config.failed();
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationHeadV1, ConfigHeadData> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        resource: &ZwlrOutputConfigurationHeadV1,
        request: zwlr_output_configuration_head_v1::Request,
        data: &ConfigHeadData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        use zwlr_output_configuration_head_v1::{Error, Request};
        let mut change = data.change.lock().unwrap();
        let already = |set: bool| {
            if set {
                resource.post_error(Error::AlreadySet, "property already set");
            }
            set
        };
        match request {
            Request::SetMode { mode } => {
                if already(change.mode.is_some() || change.custom_mode.is_some()) {
                    return;
                }
                match mode.data::<(String, usize)>() {
                    Some((name, i)) if *name == data.name => change.mode = Some(*i),
                    _ => resource.post_error(Error::InvalidMode, "mode of another head"),
                }
            }
            Request::SetCustomMode {
                width,
                height,
                refresh,
            } => {
                if already(change.mode.is_some() || change.custom_mode.is_some()) {
                    return;
                }
                if width <= 0 || height <= 0 || refresh < 0 {
                    resource.post_error(Error::InvalidCustomMode, "invalid custom mode");
                    return;
                }
                change.custom_mode = Some((width, height, refresh));
            }
            Request::SetPosition { x, y } => {
                if !already(change.position.is_some()) {
                    change.position = Some((x, y));
                }
            }
            Request::SetTransform { transform } => {
                if already(change.transform.is_some()) {
                    return;
                }
                match transform.into_result().ok().and_then(config_transform) {
                    Some(t) => change.transform = Some(t),
                    None => resource.post_error(Error::InvalidTransform, "invalid transform"),
                }
            }
            Request::SetScale { scale } => {
                if already(change.scale.is_some()) {
                    return;
                }
                if scale <= 0.0 || !scale.is_finite() {
                    resource.post_error(Error::InvalidScale, "invalid scale");
                    return;
                }
                change.scale = Some(scale);
            }
            Request::SetAdaptiveSync { state } => {
                if already(change.vrr.is_some()) {
                    return;
                }
                match state {
                    WEnum::Value(AdaptiveSyncState::Enabled) => change.vrr = Some(true),
                    WEnum::Value(AdaptiveSyncState::Disabled) => change.vrr = Some(false),
                    _ => resource.post_error(
                        Error::InvalidAdaptiveSyncState,
                        "invalid adaptive sync state",
                    ),
                }
            }
            _ => {}
        }
    }
}
