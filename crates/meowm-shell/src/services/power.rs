//! Power: the battery (UPower's display device, or `/sys/class/power_supply`
//! when UPower isn't running), its charge limit (conservation mode, through
//! UPower), power profiles (power-profiles-daemon, under either of its bus
//! names, or else auto-cpufreq's forced modes) and logind's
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

    fn from_sysfs(s: &str) -> Self {
        match s.trim() {
            "Charging" => Self::Charging,
            "Discharging" => Self::Discharging,
            "Full" => Self::Full,
            "Not charging" => Self::NotCharging,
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

async fn read_upower_battery(dev: &DeviceProxy<'_>) -> zbus::Result<Option<Battery>> {
    if !dev.is_present().await? {
        return Ok(None);
    }
    let state = BatteryState::from_upower(dev.state().await?);
    let secs = match state {
        BatteryState::Charging => dev.time_to_full().await.ok(),
        BatteryState::Discharging => dev.time_to_empty().await.ok(),
        _ => None,
    };
    Ok(Some(Battery {
        percent: dev.percentage().await?,
        state,
        time_left: secs.filter(|s| *s > 0),
    }))
}

fn sysfs_str(dir: &std::path::Path, name: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(name))
        .ok()
        .map(|s| s.trim().to_owned())
}

fn sysfs_f64(dir: &std::path::Path, name: &str) -> Option<f64> {
    sysfs_str(dir, name)?
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
}

struct SysfsBattery {
    /// Stored energy in µWh (or charge in µAh if voltage isn't reported): `(now, full)`.
    energy: Option<(f64, f64)>,
    /// Discharge/charge rate in matching units per hour (µW or µA), positive.
    rate: Option<f64>,
    /// Fallback charge percentage (0..=100).
    capacity: Option<f64>,
    state: BatteryState,
}

fn read_sysfs_device(dir: &std::path::Path) -> Option<SysfsBattery> {
    if sysfs_str(dir, "type").as_deref() != Some("Battery") {
        return None;
    }
    // Skip peripheral batteries (mice, headphones, controllers...).
    if sysfs_str(dir, "scope").as_deref() == Some("Device") {
        return None;
    }
    if sysfs_str(dir, "present").as_deref() == Some("0") {
        return None;
    }
    let state = sysfs_str(dir, "status")
        .as_deref()
        .map_or(BatteryState::Unknown, BatteryState::from_sysfs);
    let voltage = sysfs_f64(dir, "voltage_now")
        .filter(|v| *v > 0.0)
        .or_else(|| sysfs_f64(dir, "voltage_min_design").filter(|v| *v > 0.0));
    let (energy, rate) = if let (Some(now), Some(full)) = (
        sysfs_f64(dir, "energy_now"),
        sysfs_f64(dir, "energy_full")
            .filter(|v| *v > 0.0)
            .or_else(|| sysfs_f64(dir, "energy_full_design").filter(|v| *v > 0.0)),
    ) {
        let rate = sysfs_f64(dir, "power_now")
            .map(f64::abs)
            .filter(|v| *v > 0.0)
            .or_else(|| {
                let current = sysfs_f64(dir, "current_now")?.abs();
                let v = voltage?;
                Some(current * v / 1_000_000.0).filter(|r| *r > 0.0)
            });
        (Some((now.max(0.0), full)), rate)
    } else if let (Some(now), Some(full)) = (
        sysfs_f64(dir, "charge_now"),
        sysfs_f64(dir, "charge_full")
            .filter(|v| *v > 0.0)
            .or_else(|| sysfs_f64(dir, "charge_full_design").filter(|v| *v > 0.0)),
    ) {
        if let Some(v) = voltage {
            let energy = (now.max(0.0) * v / 1_000_000.0, full * v / 1_000_000.0);
            let rate = sysfs_f64(dir, "power_now")
                .map(f64::abs)
                .filter(|r| *r > 0.0)
                .or_else(|| {
                    let current = sysfs_f64(dir, "current_now")?.abs();
                    Some(current * v / 1_000_000.0).filter(|r| *r > 0.0)
                });
            (Some(energy), rate)
        } else {
            let rate = sysfs_f64(dir, "current_now")
                .map(f64::abs)
                .filter(|r| *r > 0.0);
            (Some((now.max(0.0), full)), rate)
        }
    } else {
        (None, None)
    };
    let capacity = sysfs_f64(dir, "capacity").map(|c| c.clamp(0.0, 100.0));
    if energy.is_none() && capacity.is_none() {
        return None;
    }
    Some(SysfsBattery {
        energy,
        rate,
        capacity,
        state,
    })
}

/// Reads the laptop's system batteries from a `power_supply` directory.
fn read_sysfs_battery_from(root: &std::path::Path) -> Option<Battery> {
    let entries = std::fs::read_dir(root).ok()?;
    let bats: Vec<SysfsBattery> = entries
        .filter_map(|e| read_sysfs_device(&e.ok()?.path()))
        .collect();
    if bats.is_empty() {
        return None;
    }
    let state = if bats.iter().any(|b| b.state == BatteryState::Charging) {
        BatteryState::Charging
    } else if bats.iter().any(|b| b.state == BatteryState::Discharging) {
        BatteryState::Discharging
    } else if bats.iter().all(|b| b.state == BatteryState::Full) {
        BatteryState::Full
    } else if bats
        .iter()
        .any(|b| matches!(b.state, BatteryState::NotCharging | BatteryState::Full))
    {
        BatteryState::NotCharging
    } else {
        BatteryState::Unknown
    };
    let (percent, time_left) = if bats.iter().all(|b| b.energy.is_some()) {
        let (total_now, total_full) = bats
            .iter()
            .filter_map(|b| b.energy)
            .fold((0.0, 0.0), |(an, af), (n, f)| (an + n, af + f));
        let percent = (total_now / total_full * 100.0).clamp(0.0, 100.0).round();
        let total_rate: f64 = bats.iter().filter_map(|b| b.rate).sum();
        let raw_secs = match state {
            BatteryState::Discharging if total_rate > 0.0 && total_now > 0.0 => {
                Some(total_now / total_rate * 3600.0)
            }
            BatteryState::Charging if total_rate > 0.0 && total_full > total_now => {
                Some((total_full - total_now) / total_rate * 3600.0)
            }
            _ => None,
        };
        // Round to whole minutes (matching `views::power::duration`) so small
        // power fluctuations don't redraw the bar every poll, and drop bogus
        // multi-week estimates from near-zero current readings.
        let time_left = raw_secs
            .filter(|s| s.is_finite() && *s >= 30.0 && *s <= (7 * 24 * 3600) as f64)
            .map(|s| ((s + 30.0) / 60.0).floor() as i64 * 60);
        (percent, time_left)
    } else {
        let sum: f64 = bats
            .iter()
            .filter_map(|b| {
                b.capacity.or_else(|| {
                    b.energy
                        .map(|(now, full)| (now / full * 100.0).clamp(0.0, 100.0))
                })
            })
            .sum();
        let percent = (sum / bats.len() as f64).clamp(0.0, 100.0).round();
        (percent, None)
    };
    Some(Battery {
        percent,
        state,
        time_left,
    })
}

fn read_sysfs_battery() -> Option<Battery> {
    read_sysfs_battery_from(std::path::Path::new("/sys/class/power_supply"))
}

async fn watch_sysfs_battery(updates: Updates) {
    let mut last = None;
    loop {
        let now = read_sysfs_battery();
        if last.as_ref() != Some(&now) {
            last = Some(now.clone());
            updates.send(Update::Battery(now));
        }
        async_io::Timer::after(std::time::Duration::from_secs(3)).await;
    }
}

pub async fn watch_battery(conn: Option<Connection>, updates: Updates) {
    if let Some(conn) = conn {
        match DeviceProxy::builder(&conn)
            .cache_properties(CacheProperties::No)
            .build()
            .await
        {
            Ok(dev) => {
                let mut changes = changes(
                    &conn,
                    "org.freedesktop.UPower",
                    "/org/freedesktop/UPower/devices/DisplayDevice",
                )
                .await;
                match read_upower_battery(&dev).await {
                    Ok(first) => {
                        let mut last = Some(first.clone());
                        updates.send(Update::Battery(first));
                        while next_change(&mut changes).await {
                            match read_upower_battery(&dev).await {
                                Ok(now) => {
                                    if last.as_ref() != Some(&now) {
                                        last = Some(now.clone());
                                        updates.send(Update::Battery(now));
                                    }
                                }
                                Err(err) => {
                                    debug!(
                                        "UPower went away ({err}): reading /sys/class/power_supply instead"
                                    );
                                    break;
                                }
                            }
                        }
                    }
                    Err(err) => {
                        debug!("no UPower ({err}): reading /sys/class/power_supply instead");
                    }
                }
            }
            Err(err) => {
                debug!("no UPower ({err}): reading /sys/class/power_supply instead");
            }
        }
    } else {
        debug!("no system bus: reading /sys/class/power_supply for battery");
    }
    watch_sysfs_battery(updates).await;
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

/// auto-cpufreq's mode, when forced (it's automatic otherwise).
const AUTO_CPUFREQ_OVERRIDE: &str = "/run/override.pickle";
/// The profile name for auto-cpufreq choosing by itself.
pub const AUTO: &str = "auto";

/// auto-cpufreq's program, as found on PATH (not resolved: polkit rules
/// name it by this path).
fn auto_cpufreq() -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join("auto-cpufreq"))
        .find(|p| p.is_file())
}

/// auto-cpufreq's modes as profiles: power saver, automatic, performance.
fn auto_cpufreq_profiles() -> Profiles {
    let forced = std::fs::read(AUTO_CPUFREQ_OVERRIDE).unwrap_or_default();
    let has = |word: &[u8]| forced.windows(word.len()).any(|w| w == word);
    let active = if has(b"performance") {
        "performance"
    } else if has(b"powersave") {
        "power-saver"
    } else {
        AUTO
    };
    Profiles {
        active: active.into(),
        available: vec!["power-saver".into(), AUTO.into(), "performance".into()],
    }
}

pub async fn watch_profiles(conn: Connection, updates: Updates) {
    let Some(proxy) = profiles_proxy(&conn).await else {
        if auto_cpufreq().is_none() {
            debug!("no power-profiles daemon, nor auto-cpufreq");
            updates.send(Update::Profiles(None));
            return;
        }
        debug!("no power-profiles daemon: auto-cpufreq's modes instead");
        // Nothing to watch: look now and then (it can be forced from a
        // terminal too).
        let mut last = None;
        loop {
            let now = auto_cpufreq_profiles();
            if last.as_ref() != Some(&now) {
                updates.send(Update::Profiles(Some(now.clone())));
                last = Some(now);
            }
            async_io::Timer::after(std::time::Duration::from_secs(3)).await;
        }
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

pub async fn set_profile(
    conn: &Connection,
    profile: &str,
    updates: &Updates,
) -> Result<(), String> {
    let Some(proxy) = profiles_proxy(conn).await else {
        let result = force_auto_cpufreq(profile).await;
        updates.send(Update::ProfileNote(result.as_ref().err().map(|_| {
            "Switching needs permission: see “Power modes” in meowm's README".to_owned()
        })));
        updates.send(Update::Profiles(Some(auto_cpufreq_profiles())));
        return result;
    };
    proxy
        .set_active_profile(profile)
        .await
        .map_err(|e| format!("cannot switch to the {profile} profile: {e}"))
}

/// Forces auto-cpufreq into a mode (or back to automatic), as root through
/// pkexec.
async fn force_auto_cpufreq(profile: &str) -> Result<(), String> {
    let program = auto_cpufreq().ok_or("neither power-profiles-daemon nor auto-cpufreq")?;
    let mode = match profile {
        "performance" => "performance",
        "power-saver" => "powersave",
        _ => "reset",
    };
    let (send, receive) = async_channel::bounded(1);
    // pkexec may wait for a password: not on the executor.
    std::thread::spawn(move || {
        let out = std::process::Command::new("pkexec")
            .arg(&program)
            .arg(format!("--force={mode}"))
            .stdin(std::process::Stdio::null())
            .output();
        let _ = send.send_blocking(out);
    });
    match receive.recv().await {
        Ok(Ok(out)) if out.status.success() => {
            info!("auto-cpufreq forced to {mode}");
            Ok(())
        }
        Ok(Ok(out)) => Err(format!(
            "auto-cpufreq --force={mode} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )),
        Ok(Err(err)) => Err(format!("cannot run pkexec: {err}")),
        Err(_) => Err("pkexec went away".into()),
    }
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("meowm-power-test-{tag}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn supply(&self, name: &str, files: &[(&str, &str)]) {
            let dir = self.0.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            for (k, v) in files {
                std::fs::write(dir.join(k), format!("{v}\n")).unwrap();
            }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn sysfs_reads_energy_battery_and_ignores_peripherals() {
        let dir = TempDir::new("energy");
        dir.supply("ADP0", &[("type", "Mains"), ("online", "1")]);
        dir.supply(
            "hidpp_battery_0",
            &[
                ("type", "Battery"),
                ("scope", "Device"),
                ("present", "1"),
                ("status", "Discharging"),
                ("capacity", "10"),
            ],
        );
        dir.supply(
            "BAT1",
            &[
                ("type", "Battery"),
                ("present", "0"),
                ("status", "Discharging"),
                ("capacity", "0"),
            ],
        );
        dir.supply(
            "BAT0",
            &[
                ("type", "Battery"),
                ("present", "1"),
                ("status", "Discharging"),
                ("energy_full", "50000000"),
                ("energy_now", "37500000"),
                ("power_now", "15000000"),
            ],
        );
        assert_eq!(
            read_sysfs_battery_from(&dir.0),
            Some(Battery {
                percent: 75.0,
                state: BatteryState::Discharging,
                time_left: Some(9000),
            })
        );
    }

    #[test]
    fn sysfs_reads_charge_battery_with_negative_current() {
        let dir = TempDir::new("charge");
        dir.supply(
            "BAT0",
            &[
                ("type", "Battery"),
                ("present", "1"),
                ("status", "Charging"),
                ("charge_full", "4000000"),
                ("charge_now", "2000000"),
                ("current_now", "-2000000"),
                ("voltage_now", "12000000"),
            ],
        );
        assert_eq!(
            read_sysfs_battery_from(&dir.0),
            Some(Battery {
                percent: 50.0,
                state: BatteryState::Charging,
                time_left: Some(3600),
            })
        );
    }

    #[test]
    fn sysfs_combines_multiple_batteries_and_handles_capacity_only() {
        let multi = TempDir::new("multi");
        multi.supply(
            "BAT0",
            &[
                ("type", "Battery"),
                ("status", "Discharging"),
                ("energy_full", "20000000"),
                ("energy_now", "10000000"),
                ("power_now", "10000000"),
            ],
        );
        multi.supply(
            "BAT1",
            &[
                ("type", "Battery"),
                ("status", "Not charging"),
                ("energy_full", "60000000"),
                ("energy_now", "30000000"),
                ("power_now", "0"),
            ],
        );
        assert_eq!(
            read_sysfs_battery_from(&multi.0),
            Some(Battery {
                percent: 50.0,
                state: BatteryState::Discharging,
                time_left: Some(14400),
            })
        );

        let cap = TempDir::new("capacity");
        cap.supply(
            "BAT0",
            &[
                ("type", "Battery"),
                ("status", "Not charging"),
                ("capacity", "75"),
            ],
        );
        assert_eq!(
            read_sysfs_battery_from(&cap.0),
            Some(Battery {
                percent: 75.0,
                state: BatteryState::NotCharging,
                time_left: None,
            })
        );

        let desktop = TempDir::new("desktop");
        desktop.supply("ADP0", &[("type", "Mains"), ("online", "1")]);
        assert_eq!(read_sysfs_battery_from(&desktop.0), None);
    }
}
