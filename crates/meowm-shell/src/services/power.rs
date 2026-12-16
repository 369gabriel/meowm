//! Power: the battery (UPower's display device), power profiles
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
