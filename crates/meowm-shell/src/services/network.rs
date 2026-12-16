//! Network: NetworkManager's Wi-Fi and wired devices, joining networks,
//! and a secret agent so NetworkManager can ask the shell for Wi-Fi
//! passwords.
//!
//! Any signal from NetworkManager marks the state stale; after a short
//! pause the whole picture is read again and sent as one snapshot.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use futures_lite::{StreamExt, future};
use tracing::{debug, info, warn};
use zbus::{
    Connection, MatchRule, MessageStream,
    fdo::PropertiesProxy,
    message::Type as MessageType,
    names::InterfaceName,
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value},
};

use super::{Update, Updates};

const NM: &str = "org.freedesktop.NetworkManager";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Security {
    Open,
    /// WPA/WPA2 personal.
    Psk,
    /// WPA3 personal.
    Sae,
    /// 802.1X: not joinable from the panel.
    Enterprise,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Wifi {
    pub ssid: String,
    pub raw_ssid: Vec<u8>,
    /// 0..=100.
    pub strength: u8,
    pub security: Security,
    /// The access point's object path.
    pub ap: String,
    /// A saved connection for it.
    pub known: Option<String>,
    pub active: bool,
    pub connecting: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Primary {
    #[default]
    None,
    Wifi,
    Wired,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Network {
    pub wifi_enabled: bool,
    /// False when a hardware switch turned Wi-Fi off.
    pub wifi_hardware: bool,
    pub wifi_device: Option<String>,
    /// `Some(connected)` when there is a wired device.
    pub wired: Option<bool>,
    /// Strongest first, the active one at the top; one per name.
    pub networks: Vec<Wifi>,
    pub primary: Primary,
}

impl Network {
    pub fn active(&self) -> Option<&Wifi> {
        self.networks.iter().find(|n| n.active)
    }
}

/// NetworkManager asking for a Wi-Fi password.
#[derive(Debug, Clone, PartialEq)]
pub struct Prompt {
    pub id: u64,
    pub ssid: String,
    /// The last one was wrong.
    pub retry: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum NetCommand {
    SetWifi(bool),
    Scan,
    Connect {
        device: String,
        network: Wifi,
        password: Option<String>,
    },
    Disconnect {
        device: String,
    },
    /// The answer to a [`Prompt`]; `None`: cancelled.
    Secret {
        id: u64,
        password: Option<String>,
    },
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager"
)]
trait NetworkManager {
    fn get_devices(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
    fn activate_connection(
        &self,
        connection: &ObjectPath<'_>,
        device: &ObjectPath<'_>,
        specific_object: &ObjectPath<'_>,
    ) -> zbus::Result<OwnedObjectPath>;
    fn add_and_activate_connection(
        &self,
        connection: HashMap<&str, HashMap<&str, Value<'_>>>,
        device: &ObjectPath<'_>,
        specific_object: &ObjectPath<'_>,
    ) -> zbus::Result<(OwnedObjectPath, OwnedObjectPath)>;
    #[zbus(property)]
    fn wireless_enabled(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_wireless_enabled(&self, enabled: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn wireless_hardware_enabled(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn primary_connection_type(&self) -> zbus::Result<String>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Device",
    default_service = "org.freedesktop.NetworkManager"
)]
trait Device {
    fn disconnect(&self) -> zbus::Result<()>;
    #[zbus(property)]
    fn device_type(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn state(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn active_connection(&self) -> zbus::Result<OwnedObjectPath>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Device.Wireless",
    default_service = "org.freedesktop.NetworkManager"
)]
trait Wireless {
    fn get_all_access_points(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
    fn request_scan(&self, options: HashMap<&str, Value<'_>>) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Connection.Active",
    default_service = "org.freedesktop.NetworkManager"
)]
trait Active {
    #[zbus(property)]
    fn state(&self) -> zbus::Result<u32>;
    #[zbus(property)]
    fn specific_object(&self) -> zbus::Result<OwnedObjectPath>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Settings",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager/Settings"
)]
trait Settings {
    fn list_connections(&self) -> zbus::Result<Vec<OwnedObjectPath>>;
}

type ConnectionSettings = HashMap<String, HashMap<String, OwnedValue>>;

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.Settings.Connection",
    default_service = "org.freedesktop.NetworkManager"
)]
trait SavedConnection {
    fn get_settings(&self) -> zbus::Result<ConnectionSettings>;
}

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager.AgentManager",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager/AgentManager"
)]
trait AgentManager {
    fn register(&self, identifier: &str) -> zbus::Result<()>;
}

fn get<T: TryFrom<OwnedValue>>(map: &HashMap<String, OwnedValue>, key: &str) -> Option<T> {
    T::try_from(map.get(key)?.try_clone().ok()?).ok()
}

/// `NM_802_11_AP_SEC_*` and `NM_802_11_AP_FLAGS_PRIVACY`.
fn security(flags: u32, wpa: u32, rsn: u32) -> Security {
    const PSK: u32 = 0x100;
    const EAP: u32 = 0x200;
    const SAE: u32 = 0x400;
    let all = wpa | rsn;
    if all & EAP != 0 {
        Security::Enterprise
    } else if rsn & SAE != 0 && all & PSK == 0 {
        Security::Sae
    } else if all & PSK != 0 || flags & 1 != 0 {
        Security::Psk
    } else {
        Security::Open
    }
}

/// Saved Wi-Fi connections by SSID.
async fn known(conn: &Connection) -> HashMap<Vec<u8>, String> {
    let mut out = HashMap::new();
    let Ok(settings) = SettingsProxy::new(conn).await else {
        return out;
    };
    let mut newest: HashMap<Vec<u8>, u64> = HashMap::new();
    for path in settings.list_connections().await.unwrap_or_default() {
        let Ok(c) = SavedConnectionProxy::builder(conn)
            .path(path.clone())
            .map(|b| b.cache_properties(zbus::proxy::CacheProperties::No))
        else {
            continue;
        };
        let Ok(c) = c.build().await else { continue };
        let Ok(s) = c.get_settings().await else {
            continue;
        };
        let Some(wifi) = s.get("802-11-wireless") else {
            continue;
        };
        let Some(ssid) = get::<Vec<u8>>(wifi, "ssid") else {
            continue;
        };
        let stamp = s
            .get("connection")
            .and_then(|c| get::<u64>(c, "timestamp"))
            .unwrap_or(0);
        // The most recently used, when there are several.
        if newest.get(&ssid).is_none_or(|t| stamp >= *t) {
            newest.insert(ssid.clone(), stamp);
            out.insert(ssid, path.to_string());
        }
    }
    out
}

async fn props(
    conn: &Connection,
    path: &str,
    iface: &'static str,
) -> Option<HashMap<String, OwnedValue>> {
    let p = PropertiesProxy::builder(conn)
        .destination(NM)
        .ok()?
        .path(path.to_owned())
        .ok()?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .ok()?;
    p.get_all(InterfaceName::from_static_str_unchecked(iface))
        .await
        .ok()
}

fn no_cache<'a, T>(b: zbus::proxy::Builder<'a, T>) -> zbus::proxy::Builder<'a, T> {
    b.cache_properties(zbus::proxy::CacheProperties::No)
}

async fn snapshot(conn: &Connection, known: &HashMap<Vec<u8>, String>) -> Option<Network> {
    let nm = no_cache(NetworkManagerProxy::builder(conn))
        .build()
        .await
        .ok()?;
    let mut net = Network {
        wifi_enabled: nm.wireless_enabled().await.unwrap_or(false),
        wifi_hardware: nm.wireless_hardware_enabled().await.unwrap_or(true),
        primary: match nm
            .primary_connection_type()
            .await
            .unwrap_or_default()
            .as_str()
        {
            "802-11-wireless" => Primary::Wifi,
            "802-3-ethernet" => Primary::Wired,
            _ => Primary::None,
        },
        ..Network::default()
    };
    for path in nm.get_devices().await.ok()? {
        let Ok(dev) = no_cache(DeviceProxy::builder(conn).path(path.clone()).ok()?)
            .build()
            .await
        else {
            continue;
        };
        match dev.device_type().await.unwrap_or(0) {
            // Ethernet.
            1 => {
                let up = dev.state().await.unwrap_or(0) == 100;
                net.wired = Some(net.wired.unwrap_or(false) || up);
            }
            // Wi-Fi: the first one.
            2 if net.wifi_device.is_none() => {
                net.wifi_device = Some(path.to_string());
                net.networks = wifi_networks(conn, &path, &dev, known).await;
            }
            _ => {}
        }
    }
    Some(net)
}

async fn wifi_networks(
    conn: &Connection,
    path: &OwnedObjectPath,
    dev: &DeviceProxy<'_>,
    known: &HashMap<Vec<u8>, String>,
) -> Vec<Wifi> {
    // The access point it is on, or connecting to.
    let mut current: Option<(String, bool)> = None;
    if let Ok(active) = dev.active_connection().await
        && active.as_str() != "/"
        && let Ok(b) = ActiveProxy::builder(conn).path(active)
        && let Ok(a) = no_cache(b).build().await
    {
        let state = a.state().await.unwrap_or(0);
        if let Ok(ap) = a.specific_object().await {
            // 1: activating, 2: activated.
            current = Some((ap.to_string(), state == 2));
        }
    }
    let Ok(wireless) = WirelessProxy::builder(conn).path(path.clone()) else {
        return Vec::new();
    };
    let Ok(wireless) = no_cache(wireless).build().await else {
        return Vec::new();
    };
    let mut out: Vec<Wifi> = Vec::new();
    for ap in wireless.get_all_access_points().await.unwrap_or_default() {
        let Some(p) = props(
            conn,
            ap.as_str(),
            "org.freedesktop.NetworkManager.AccessPoint",
        )
        .await
        else {
            continue;
        };
        let raw: Vec<u8> = get(&p, "Ssid").unwrap_or_default();
        if raw.is_empty() {
            continue; // Hidden.
        }
        let is_current = current.as_ref().filter(|(c, _)| c == ap.as_str());
        let w = Wifi {
            ssid: String::from_utf8_lossy(&raw).into_owned(),
            strength: get(&p, "Strength").unwrap_or(0),
            security: security(
                get(&p, "Flags").unwrap_or(0),
                get(&p, "WpaFlags").unwrap_or(0),
                get(&p, "RsnFlags").unwrap_or(0),
            ),
            ap: ap.to_string(),
            known: known.get(&raw).cloned(),
            active: is_current.is_some_and(|(_, up)| *up),
            connecting: is_current.is_some_and(|(_, up)| !*up),
            raw_ssid: raw,
        };
        // One entry per name: the one in use, else the strongest.
        match out.iter_mut().find(|o| o.raw_ssid == w.raw_ssid) {
            Some(o)
                if (w.active || w.connecting)
                    || (!o.active && !o.connecting && w.strength > o.strength) =>
            {
                *o = w
            }
            Some(_) => {}
            None => out.push(w),
        }
    }
    out.sort_by(|a, b| {
        (b.active || b.connecting)
            .cmp(&(a.active || a.connecting))
            .then(b.known.is_some().cmp(&a.known.is_some()))
            .then(b.strength.cmp(&a.strength))
    });
    out
}

/// Follows NetworkManager, sending a snapshot after each burst of changes.
pub async fn watch(conn: Connection, updates: Updates) {
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .sender(NM)
        .map(|b| b.build());
    let mut signals = match rule {
        Ok(rule) => MessageStream::for_match_rule(rule, &conn, Some(64))
            .await
            .ok(),
        Err(_) => None,
    };
    let mut saved = known(&conn).await;
    let mut last = None;
    loop {
        let now = snapshot(&conn, &saved).await;
        if now != last {
            last = now.clone();
            updates.send(Update::Network(now));
        }
        let Some(stream) = &mut signals else {
            return;
        };
        let Some(Ok(first)) = stream.next().await else {
            return;
        };
        // Changes come in bursts (a scan updates every access point).
        async_io::Timer::after(Duration::from_millis(400)).await;
        let mut settings_changed = is_settings(&first);
        while let Some(Some(Ok(m))) = future::poll_once(stream.next()).await {
            settings_changed |= is_settings(&m);
        }
        if settings_changed {
            saved = known(&conn).await;
        }
    }
}

fn is_settings(m: &zbus::Message) -> bool {
    m.header().path().is_some_and(|p| {
        p.as_str()
            .starts_with("/org/freedesktop/NetworkManager/Settings")
    })
}

fn user() -> String {
    std::env::var("USER")
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| {
            // SAFETY: getpwuid returns a pointer into static storage, or null.
            unsafe {
                let pw = libc::getpwuid(libc::getuid());
                if pw.is_null() {
                    return String::new();
                }
                std::ffi::CStr::from_ptr((*pw).pw_name)
                    .to_string_lossy()
                    .into_owned()
            }
        })
}

pub async fn command(conn: &Connection, agent: &AgentState, c: NetCommand) -> Result<(), String> {
    let nm = NetworkManagerProxy::new(conn)
        .await
        .map_err(|e| format!("no NetworkManager: {e}"))?;
    let path = |p: &str| ObjectPath::try_from(p.to_owned()).map_err(|e| e.to_string());
    match c {
        NetCommand::SetWifi(on) => nm
            .set_wireless_enabled(on)
            .await
            .map_err(|e| format!("cannot turn Wi-Fi {}: {e}", if on { "on" } else { "off" })),
        NetCommand::Scan => {
            let devices = nm.get_devices().await.unwrap_or_default();
            for d in devices {
                if let Ok(b) = WirelessProxy::builder(conn).path(d)
                    && let Ok(w) = b.build().await
                {
                    // Fails when scanned very recently; that's fine.
                    let _ = w.request_scan(HashMap::new()).await;
                }
            }
            Ok(())
        }
        NetCommand::Disconnect { device } => {
            let dev = DeviceProxy::builder(conn)
                .path(path(&device)?)
                .map_err(|e| e.to_string())?
                .build()
                .await
                .map_err(|e| e.to_string())?;
            dev.disconnect()
                .await
                .map_err(|e| format!("cannot disconnect: {e}"))
        }
        NetCommand::Connect {
            device,
            network,
            password,
        } => {
            info!("joining {}", network.ssid);
            let device = path(&device)?;
            let ap = path(&network.ap)?;
            if let Some(saved) = &network.known
                && password.is_none()
            {
                return nm
                    .activate_connection(&path(saved)?, &device, &ap)
                    .await
                    .map(|_| ())
                    .map_err(|e| format!("cannot join {}: {e}", network.ssid));
            }
            // A new connection, the user's own: joining needs no admin
            // password then.
            let mut settings: HashMap<&str, HashMap<&str, Value<'_>>> = HashMap::new();
            settings.insert(
                "connection",
                HashMap::from([
                    ("type", Value::from("802-11-wireless")),
                    ("id", Value::from(network.ssid.clone())),
                    ("permissions", Value::from(vec![format!("user:{}", user())])),
                ]),
            );
            settings.insert(
                "802-11-wireless",
                HashMap::from([
                    ("ssid", Value::from(network.raw_ssid.clone())),
                    ("mode", Value::from("infrastructure")),
                ]),
            );
            let key_mgmt = match network.security {
                Security::Psk => Some("wpa-psk"),
                Security::Sae => Some("sae"),
                Security::Open => None,
                Security::Enterprise => {
                    return Err(format!(
                        "{} needs a username and certificates: set it up with nmcli",
                        network.ssid
                    ));
                }
            };
            if let Some(k) = key_mgmt {
                let mut sec = HashMap::from([("key-mgmt", Value::from(k))]);
                if let Some(p) = password.clone() {
                    sec.insert("psk", Value::from(p));
                }
                settings.insert("802-11-wireless-security", sec);
            }
            nm.add_and_activate_connection(settings, &device, &ap)
                .await
                .map(|_| ())
                .map_err(|e| format!("cannot join {}: {e}", network.ssid))
        }
        NetCommand::Secret { id, password } => {
            agent.answer(id, password);
            Ok(())
        }
    }
}

/// A prompt's connection path, and where its answer goes.
type Waiting = (String, async_channel::Sender<Option<String>>);

/// Prompts waiting for the user, shared with the agent's D-Bus methods.
#[derive(Clone, Default)]
pub struct AgentState {
    pending: Arc<Mutex<HashMap<u64, Waiting>>>,
    next: Arc<AtomicU64>,
}

impl AgentState {
    fn answer(&self, id: u64, password: Option<String>) {
        let waiting = self.pending.lock().ok().and_then(|mut p| p.remove(&id));
        if let Some((_, tx)) = waiting {
            let _ = tx.try_send(password);
        }
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.NetworkManager.SecretAgent")]
enum AgentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    UserCanceled(String),
    NoSecrets(String),
}

struct Agent {
    state: AgentState,
    updates: Updates,
}

/// `NM_SECRET_AGENT_GET_SECRETS_FLAG_*`.
const ALLOW_INTERACTION: u32 = 0x1;
const REQUEST_NEW: u32 = 0x2;

#[zbus::interface(name = "org.freedesktop.NetworkManager.SecretAgent")]
impl Agent {
    async fn get_secrets(
        &self,
        connection: ConnectionSettings,
        connection_path: OwnedObjectPath,
        setting_name: String,
        _hints: Vec<String>,
        flags: u32,
    ) -> Result<ConnectionSettings, AgentError> {
        debug!("secrets for {connection_path} ({setting_name}), flags {flags:#x}");
        let key_mgmt = connection
            .get("802-11-wireless-security")
            .and_then(|s| get::<String>(s, "key-mgmt"))
            .unwrap_or_default();
        if setting_name != "802-11-wireless-security"
            || !matches!(key_mgmt.as_str(), "wpa-psk" | "sae")
            || flags & ALLOW_INTERACTION == 0
        {
            return Err(AgentError::NoSecrets("not one the shell asks for".into()));
        }
        let ssid = connection
            .get("802-11-wireless")
            .and_then(|w| get::<Vec<u8>>(w, "ssid"))
            .map(|s| String::from_utf8_lossy(&s).into_owned())
            .unwrap_or_default();
        let id = self.state.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = async_channel::bounded(1);
        if let Ok(mut p) = self.state.pending.lock() {
            p.insert(id, (connection_path.to_string(), tx));
        }
        self.updates.send(Update::Prompt(Some(Prompt {
            id,
            ssid,
            retry: flags & REQUEST_NEW != 0,
        })));
        let answer = rx.recv().await.ok().flatten();
        self.updates.send(Update::Prompt(None));
        let password = answer.ok_or_else(|| AgentError::UserCanceled("cancelled".into()))?;
        let value = OwnedValue::try_from(Value::from(password))
            .map_err(|e| AgentError::NoSecrets(format!("cannot encode the password: {e}")))?;
        Ok(HashMap::from([(
            "802-11-wireless-security".to_owned(),
            HashMap::from([("psk".to_owned(), value)]),
        )]))
    }

    async fn cancel_get_secrets(&self, connection_path: OwnedObjectPath, _setting_name: String) {
        let ids: Vec<u64> = self
            .state
            .pending
            .lock()
            .map(|p| {
                p.iter()
                    .filter(|(_, (path, _))| *path == connection_path.as_str())
                    .map(|(id, _)| *id)
                    .collect()
            })
            .unwrap_or_default();
        for id in ids {
            self.state.answer(id, None);
        }
    }

    /// NetworkManager keeps the secrets of the connections the shell makes.
    async fn save_secrets(&self, _connection: ConnectionSettings, _path: OwnedObjectPath) {}

    async fn delete_secrets(&self, _connection: ConnectionSettings, _path: OwnedObjectPath) {}
}

/// Serves the agent and registers it with NetworkManager.
pub async fn register_agent(conn: &Connection, state: AgentState, updates: Updates) {
    let served = conn
        .object_server()
        .at(
            "/org/freedesktop/NetworkManager/SecretAgent",
            Agent { state, updates },
        )
        .await;
    if let Err(err) = served {
        warn!("cannot serve the Wi-Fi password agent: {err}");
        return;
    }
    match AgentManagerProxy::new(conn).await {
        Ok(m) => match m.register("org.meowm.shell").await {
            Ok(()) => info!("asking for Wi-Fi passwords for NetworkManager"),
            Err(err) => warn!("cannot register the Wi-Fi password agent: {err}"),
        },
        Err(err) => debug!("no NetworkManager agent manager: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn security_from_flags() {
        assert_eq!(security(0, 0, 0), Security::Open);
        assert_eq!(security(1, 0, 0x188), Security::Psk);
        assert_eq!(security(1, 0, 0x400), Security::Sae);
        // WPA2/WPA3 transition networks join with a PSK.
        assert_eq!(security(1, 0, 0x588), Security::Psk);
        assert_eq!(security(1, 0x200, 0x200), Security::Enterprise);
    }
}
