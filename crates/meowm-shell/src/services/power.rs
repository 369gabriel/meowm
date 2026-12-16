//! Power: the battery (UPower's display device), its charge limit
//! (conservation mode, through UPower), power profiles
//! (power-profiles-daemon, under either of its bus names) and logind's
//! suspend/hibernate/reboot/power off.

use futures_lite::StreamExt;
use tracing::{debug, info};
use zbus::{Connection, fdo::PropertiesProxy, names::InterfaceName, proxy::CacheProperties};

use super::{Update, Updates};

#[derive(Debug, Clone, PartialEq)]
pub struct Battery {
    pub percent: f64,
    pub state: BatteryState,
    /// Seconds until empty (discharging) or full (charging), if known.
    pub time_left: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryState {
    Charging,
    Discharging,
    Full,
    /// Plugged in, not charging (charge limits, or "pending").
    NotCharging,
    Unknown,
}

impl BatteryState {
    fn from_upower(n: u32) -> Self {
        match n {
            1 => Self::Charging,
            2 | 6 => Self::Discharging,
            4 => Self::Full,
            3 | 5 => Self::NotCharging,
            _ => Self::Unknown,
        }
    }

    pub fn plugged(self) -> bool {
        matches!(self, Self::Charging | Self::Full | Self::NotCharging)
    }
}

/// Conservation mode: the battery stops charging early to last longer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChargeLimit {
    pub on: bool,
    /// The charge it stops at, when known.
    pub end: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Profiles {
    pub active: String,
    /// "power-saver", "balanced", "performance", in the daemon's order.
    pub available: Vec<String>,
}

/// What logind allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Capabilities {
    pub suspend: bool,
    pub hibernate: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Suspend,
    Hibernate,
    Reboot,
    PowerOff,
}

#[zbus::proxy(
    interface = "org.freedesktop.UPower.Device",
    default_service = "org.freedesktop.UPower",
    default_path = "/org/freedesktop/UPower/devices/DisplayDevice"
)]
trait Device {
    #[zbus(property)]
    fn percentage(&self) -> zbus::Result<f64>;
    #[zbus(property)]
    fn state(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn time_to_empty(&self) -> zbus::Result<i64>;
    #[zbus(property)]
    fn time_to_full(&self) -> zbus::Result<i64>;
    #[zbus(property)]
    fn is_present(&self) -> zbus::Result<bool>;
    #[zbus(property, name = "Type")]
    fn kind(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn power_supply(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn native_path(&self) -> zbus::Result<String>;
    /// UPower 1.90 and later.
    #[zbus(property)]
    fn charge_threshold_supported(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn charge_threshold_enabled(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn charge_end_threshold(&self) -> zbus::Result<u32>;
    fn enable_charge_threshold(&self, enable: bool) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.UPower",
    default_service = "org.freedesktop.UPower",
    default_path = "/org/freedesktop/UPower"
)]
trait UPower {
    fn enumerate_devices(&self) -> zbus::Result<Vec<zbus::zvariant::OwnedObjectPath>>;
}

#[zbus::proxy(
    interface = "org.freedesktop.UPower.PowerProfiles",
    default_service = "org.freedesktop.UPower.PowerProfiles",
    default_path = "/org/freedesktop/UPower/PowerProfiles"
)]
trait PowerProfiles {
    #[zbus(property)]
    fn active_profile(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn set_active_profile(&self, profile: &str) -> zbus::Result<()>;
    #[zbus(property)]
    fn profiles(
        &self,
    ) -> zbus::Result<Vec<std::collections::HashMap<String, zbus::zvariant::OwnedValue>>>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Manager {
    fn can_suspend(&self) -> zbus::Result<String>;
    fn can_hibernate(&self) -> zbus::Result<String>;
    fn suspend(&self, interactive: bool) -> zbus::Result<()>;
    fn hibernate(&self, interactive: bool) -> zbus::Result<()>;
    fn reboot(&self, interactive: bool) -> zbus::Result<()>;
    fn power_off(&self, interactive: bool) -> zbus::Result<()>;
}

/// A stream that yields whenever `path`'s properties change, if it can be
/// watched.
pub async fn changes(
    conn: &Connection,
    service: &str,
    path: &str,
) -> Option<zbus::fdo::PropertiesChangedStream> {
    let props = PropertiesProxy::builder(conn)
        .destination(service.to_owned())
        .ok()?
        .path(path.to_owned())
        .ok()?
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .ok()?;
    props.receive_properties_changed().await.ok()
}

/// Waits for the next change; false when there won't be any.
pub async fn next_change(changes: &mut Option<zbus::fdo::PropertiesChangedStream>) -> bool {
    match changes {
        Some(c) => c.next().await.is_some(),
        None => false,
    }
}

async fn read_battery(dev: &DeviceProxy<'_>) -> Option<Battery> {
    if !dev.is_present().await.ok()? {
        return None;
    }
    let state = BatteryState::from_upower(dev.state().await.ok()?);
    let secs = match state {
        BatteryState::Charging => dev.time_to_full().await.ok(),
        BatteryState::Discharging => dev.time_to_empty().await.ok(),
        _ => None,
    };
    Some(Battery {
        percent: dev.percentage().await.ok()?,
        state,
        time_left: secs.filter(|s| *s > 0),
    })
}

pub async fn watch_battery(conn: Connection, updates: Updates) {
    let dev = match DeviceProxy::builder(&conn)
        .cache_properties(CacheProperties::No)
        .build()
        .await
    {
        Ok(d) => d,
        Err(err) => {
            debug!("no UPower: {err}");
            updates.send(Update::Battery(None));
            return;
        }
    };
    let mut changes = changes(
        &conn,
        "org.freedesktop.UPower",
        "/org/freedesktop/UPower/devices/DisplayDevice",
    )
    .await;
    let mut last = None;
    loop {
        let now = read_battery(&dev).await;
        if last.as_ref() != Some(&now) {
            last = Some(now.clone());
            updates.send(Update::Battery(now));
        }
        if !next_change(&mut changes).await {
            return;
        }
    }
}

/// The laptop's own battery, if UPower can limit its charge.
async fn limitable_battery(conn: &Connection) -> Option<DeviceProxy<'static>> {
    let upower = UPowerProxy::new(conn).await.ok()?;
    for path in upower.enumerate_devices().await.ok()? {
        let Ok(dev) = DeviceProxy::builder(conn)
            .path(path)
            .ok()?
            .cache_properties(CacheProperties::No)
            .build()
            .await
        else {
            continue;
        };
        // 2: a battery; power_supply: the laptop's, not a mouse's.
        if dev.kind().await.ok() == Some(2)
            && dev.power_supply().await.unwrap_or(false)
            && dev.charge_threshold_supported().await.unwrap_or(false)
        {
            return Some(dev);
        }
    }
    None
}

/// Whether the battery's driver limits charging now (`None`: can't
/// tell). Read from the kernel, as UPower only knows what it set itself.
fn kernel_limit(native: &str) -> Option<(bool, Option<u32>)> {
    if native.is_empty() || native.contains('/') || native.starts_with('.') {
        return None;
    }
    let dir = std::path::Path::new("/sys/class/power_supply").join(native);
    let end = std::fs::read_to_string(dir.join("charge_control_end_threshold"))
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok());
    if let Some(end) = end {
        return Some((end < 100, (end < 100).then_some(end)));
    }
    // "Fast Standard [Long_Life]": conservation modes (IdeaPads...).
    let types = std::fs::read_to_string(dir.join("charge_types")).ok()?;
    types
        .contains('[')
        .then(|| (types.contains("[Long_Life]"), None))
}

async fn read_limit(dev: &DeviceProxy<'_>) -> Option<ChargeLimit> {
    let native = dev.native_path().await.unwrap_or_default();
    if let Some((on, end)) = kernel_limit(&native) {
        return Some(ChargeLimit { on, end });
    }
    let on = dev.charge_threshold_enabled().await.ok()?;
    let end = dev
        .charge_end_threshold()
        .await
        .ok()
        .filter(|e| (1..100).contains(e));
    Some(ChargeLimit { on, end })
}

pub async fn watch_charge_limit(conn: Connection, updates: Updates) {
    let Some(dev) = limitable_battery(&conn).await else {
        debug!("no battery with a charge limit");
        updates.send(Update::ChargeLimit(None));
        return;
    };
    let path = dev.inner().path().to_string();
    let mut changes = changes(&conn, "org.freedesktop.UPower", &path).await;
    let mut last = None;
    loop {
        let now = read_limit(&dev).await;
        if last != Some(now) {
            last = Some(now);
            updates.send(Update::ChargeLimit(now));
        }
        if !next_change(&mut changes).await {
            return;
        }
    }
}

pub async fn set_charge_limit(conn: &Connection, on: bool) -> Result<(), String> {
    let dev = limitable_battery(conn)
        .await
        .ok_or("no battery with a charge limit")?;
    dev.enable_charge_threshold(on)
        .await
        .map_err(|e| format!("cannot change the battery's charge limit: {e}"))
}

/// The daemon under its current name, or its old one.
async fn profiles_proxy(conn: &Connection) -> Option<PowerProfilesProxy<'static>> {
    for (service, path, iface) in [
        (
            "org.freedesktop.UPower.PowerProfiles",
            "/org/freedesktop/UPower/PowerProfiles",
            "org.freedesktop.UPower.PowerProfiles",
        ),
        (
            "net.hadess.PowerProfiles",
            "/net/hadess/PowerProfiles",
            "net.hadess.PowerProfiles",
        ),
    ] {
        let proxy = PowerProfilesProxy::builder(conn)
            .destination(service)
            .ok()?
            .path(path)
            .ok()?
            .interface(InterfaceName::try_from(iface).ok()?)
            .ok()?
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .ok()?;
        if proxy.active_profile().await.is_ok() {
            return Some(proxy);
        }
    }
    None
}

async fn read_profiles(p: &PowerProfilesProxy<'_>) -> Option<Profiles> {
    let active = p.active_profile().await.ok()?;
    let available = p
        .profiles()
        .await
        .ok()?
        .into_iter()
        .filter_map(|m| {
            let v = m.get("Profile")?;
            String::try_from(v.try_clone().ok()?).ok()
        })
        .collect();
    Some(Profiles { active, available })
}

pub async fn watch_profiles(conn: Connection, updates: Updates) {
    let Some(proxy) = profiles_proxy(&conn).await else {
        debug!("no power-profiles daemon");
        updates.send(Update::Profiles(None));
        return;
    };
    let service = proxy.inner().destination().to_string();
    let path = proxy.inner().path().to_string();
    let mut changes = changes(&conn, &service, &path).await;
    loop {
        updates.send(Update::Profiles(read_profiles(&proxy).await));
        if !next_change(&mut changes).await {
            return;
        }
    }
}

pub async fn set_profile(conn: &Connection, profile: &str) -> Result<(), String> {
    let proxy = profiles_proxy(conn)
        .await
        .ok_or("no power-profiles daemon")?;
    proxy
        .set_active_profile(profile)
        .await
        .map_err(|e| format!("cannot switch to the {profile} profile: {e}"))
}

pub async fn capabilities(conn: Connection, updates: Updates) {
    let Ok(m) = ManagerProxy::new(&conn).await else {
        return;
    };
    let yes = |r: zbus::Result<String>| r.is_ok_and(|s| s == "yes" || s == "challenge");
    updates.send(Update::Power(Capabilities {
        suspend: yes(m.can_suspend().await),
        hibernate: yes(m.can_hibernate().await),
    }));
}

pub async fn act(conn: &Connection, action: Action) -> Result<(), String> {
    let m = ManagerProxy::new(conn)
        .await
        .map_err(|e| format!("no logind: {e}"))?;
    info!("{action:?}");
    // interactive: polkit may ask for a password (in a polkit agent).
    let r = match action {
        Action::Suspend => m.suspend(true).await,
        Action::Hibernate => m.hibernate(true).await,
        Action::Reboot => m.reboot(true).await,
        Action::PowerOff => m.power_off(true).await,
    };
    r.map_err(|e| format!("{action:?} failed: {e}"))
}
