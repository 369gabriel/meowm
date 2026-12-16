//! Bluetooth: BlueZ's adapter and devices (power, scanning, pairing,
//! connecting, battery levels), and a pairing agent so passkeys can be
//! confirmed in the shell.
//!
//! The picture is read in one call (the object manager's managed objects)
//! after each burst of BlueZ signals.

use std::{
    collections::{HashMap, HashSet},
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
    fdo::ObjectManagerProxy,
    message::Type as MessageType,
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue},
};

use super::{Update, Updates};

const BLUEZ: &str = "org.bluez";

#[derive(Debug, Clone, PartialEq)]
pub struct BtDevice {
    pub path: String,
    pub name: String,
    /// Headphones, speakers, headsets.
    pub audio: bool,
    pub paired: bool,
    /// May connect by itself.
    pub trusted: bool,
    pub connected: bool,
    /// Like `AA:BB:CC:DD:EE:FF`.
    pub address: Option<String>,
    /// Connecting, pairing or disconnecting.
    pub busy: bool,
    pub battery: Option<u8>,
    pub rssi: Option<i16>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Bluetooth {
    pub adapter: Option<String>,
    pub powered: bool,
    pub discovering: bool,
    /// Connected first, then paired, then the rest by signal.
    pub devices: Vec<BtDevice>,
}

impl Bluetooth {
    pub fn connected(&self) -> impl Iterator<Item = &BtDevice> {
        self.devices.iter().filter(|d| d.connected)
    }
}

/// A pairing question from BlueZ.
#[derive(Debug, Clone, PartialEq)]
pub enum BtPrompt {
    /// Does the device show this passkey? (or: allow it at all, `None`).
    Confirm {
        id: u64,
        device: String,
        passkey: Option<u32>,
    },
    /// Type this on the device.
    Show { device: String, code: String },
    /// Type the PIN or passkey the device shows.
    Enter {
        id: u64,
        device: String,
        numeric: bool,
    },
}

impl BtPrompt {
    pub fn id(&self) -> Option<u64> {
        match self {
            Self::Confirm { id, .. } | Self::Enter { id, .. } => Some(*id),
            Self::Show { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum BtCommand {
    Power(bool),
    Scan(bool),
    /// Pairs first if needed, and trusts it.
    Connect(String),
    Disconnect(String),
    Trust(String, bool),
    Forget(String),
    /// The answer to a prompt: `None` rejects, `Some("")` accepts, else
    /// the PIN typed.
    Answer {
        id: u64,
        answer: Option<String>,
    },
}

#[zbus::proxy(interface = "org.bluez.Adapter1", default_service = "org.bluez")]
trait Adapter {
    fn start_discovery(&self) -> zbus::Result<()>;
    fn stop_discovery(&self) -> zbus::Result<()>;
    fn remove_device(&self, device: &ObjectPath<'_>) -> zbus::Result<()>;
    #[zbus(property)]
    fn set_powered(&self, powered: bool) -> zbus::Result<()>;
}

#[zbus::proxy(interface = "org.bluez.Device1", default_service = "org.bluez")]
trait Device {
    fn connect(&self) -> zbus::Result<()>;
    fn disconnect(&self) -> zbus::Result<()>;
    fn pair(&self) -> zbus::Result<()>;
    #[zbus(property)]
    fn set_trusted(&self, trusted: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn paired(&self) -> zbus::Result<bool>;
}

#[zbus::proxy(
    interface = "org.bluez.AgentManager1",
    default_service = "org.bluez",
    default_path = "/org/bluez"
)]
trait AgentManager {
    fn register_agent(&self, agent: &ObjectPath<'_>, capability: &str) -> zbus::Result<()>;
    fn request_default_agent(&self, agent: &ObjectPath<'_>) -> zbus::Result<()>;
}

fn get<T: TryFrom<OwnedValue>>(map: &HashMap<String, OwnedValue>, key: &str) -> Option<T> {
    T::try_from(map.get(key)?.try_clone().ok()?).ok()
}

/// Shared between the watcher, the commands and the agent.
#[derive(Clone, Default)]
pub struct BtState {
    /// Devices being connected, paired or disconnected.
    busy: Arc<Mutex<HashSet<String>>>,
    /// Asks the watcher to read everything again.
    poke: Arc<Mutex<Option<async_channel::Sender<()>>>>,
    pending: Arc<Mutex<HashMap<u64, async_channel::Sender<Option<String>>>>>,
    next: Arc<AtomicU64>,
    /// The adapter in use, from the last snapshot.
    adapter: Arc<Mutex<Option<String>>>,
}

impl BtState {
    fn poke(&self) {
        if let Ok(p) = self.poke.lock()
            && let Some(tx) = p.as_ref()
        {
            let _ = tx.try_send(());
        }
    }

    fn set_busy(&self, path: &str, busy: bool) {
        if let Ok(mut b) = self.busy.lock() {
            if busy {
                b.insert(path.to_owned());
            } else {
                b.remove(path);
            }
        }
        self.poke();
    }

    fn answer(&self, id: u64, answer: Option<String>) {
        let waiting = self.pending.lock().ok().and_then(|mut p| p.remove(&id));
        if let Some(tx) = waiting {
            let _ = tx.try_send(answer);
        }
    }
}

async fn snapshot(conn: &Connection, state: &BtState) -> Option<Bluetooth> {
    let om = ObjectManagerProxy::builder(conn)
        .destination(BLUEZ)
        .ok()?
        .path("/")
        .ok()?
        .build()
        .await
        .ok()?;
    let objects = om.get_managed_objects().await.ok()?;
    let busy = state.busy.lock().map(|b| b.clone()).unwrap_or_default();
    let mut bt = Bluetooth::default();
    let mut paths: Vec<&OwnedObjectPath> = objects.keys().collect();
    paths.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    for path in &paths {
        if let Some(a) = objects[*path].get("org.bluez.Adapter1")
            && bt.adapter.is_none()
        {
            bt.adapter = Some(path.to_string());
            bt.powered = get(a, "Powered").unwrap_or(false);
            bt.discovering = get(a, "Discovering").unwrap_or(false);
        }
    }
    let adapter = bt.adapter.clone()?;
    for path in paths {
        let ifaces = &objects[path];
        let Some(d) = ifaces.get("org.bluez.Device1") else {
            continue;
        };
        if get::<OwnedObjectPath>(d, "Adapter").is_some_and(|a| a.as_str() != adapter) {
            continue;
        }
        let paired: bool = get(d, "Paired").unwrap_or(false);
        let name: Option<String> = get(d, "Name");
        // Nameless strangers are noise.
        if !paired && name.is_none() {
            continue;
        }
        let name = get::<String>(d, "Alias").or(name).unwrap_or_default();
        let icon: String = get(d, "Icon").unwrap_or_default();
        bt.devices.push(BtDevice {
            path: path.to_string(),
            name,
            audio: icon.starts_with("audio-"),
            paired,
            trusted: get(d, "Trusted").unwrap_or(false),
            connected: get(d, "Connected").unwrap_or(false),
            address: get(d, "Address"),
            busy: busy.contains(path.as_str()),
            battery: ifaces
                .get("org.bluez.Battery1")
                .and_then(|b| get(b, "Percentage")),
            rssi: get(d, "RSSI"),
        });
    }
    bt.devices.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then(b.paired.cmp(&a.paired))
            .then(b.rssi.unwrap_or(-200).cmp(&a.rssi.unwrap_or(-200)))
            .then(a.name.cmp(&b.name))
    });
    Some(bt)
}

/// Follows BlueZ, sending a snapshot after each burst of changes.
pub async fn watch(conn: Connection, state: BtState, updates: Updates) {
    let (poke, poked) = async_channel::bounded(1);
    if let Ok(mut p) = state.poke.lock() {
        *p = Some(poke);
    }
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .sender(BLUEZ)
        .map(|b| b.build());
    let mut signals = match rule {
        Ok(rule) => MessageStream::for_match_rule(rule, &conn, Some(64))
            .await
            .ok(),
        Err(_) => None,
    };
    let mut last = None;
    loop {
        let now = snapshot(&conn, &state).await;
        if let Ok(mut a) = state.adapter.lock() {
            *a = now.as_ref().and_then(|b| b.adapter.clone());
        }
        if now != last {
            last = now.clone();
            updates.send(Update::Bluetooth(now));
        }
        let signal = async {
            match &mut signals {
                Some(s) => s.next().await.is_some(),
                None => future::pending().await,
            }
        };
        let poked = async { poked.recv().await.is_ok() };
        if !future::or(signal, poked).await {
            return;
        }
        async_io::Timer::after(Duration::from_millis(250)).await;
        if let Some(s) = &mut signals {
            while let Some(Some(_)) = future::poll_once(s.next()).await {}
        }
    }
}

fn path(p: &str) -> Result<ObjectPath<'static>, String> {
    ObjectPath::try_from(p.to_owned()).map_err(|e| e.to_string())
}

async fn device(conn: &Connection, p: &str) -> Result<DeviceProxy<'static>, String> {
    DeviceProxy::builder(conn)
        .path(path(p)?)
        .map_err(|e| e.to_string())?
        .build()
        .await
        .map_err(|e| e.to_string())
}

async fn adapter(conn: &Connection, p: &str) -> Result<AdapterProxy<'static>, String> {
    AdapterProxy::builder(conn)
        .path(path(p)?)
        .map_err(|e| e.to_string())?
        .build()
        .await
        .map_err(|e| e.to_string())
}

/// The adapter's path: the device's parent.
fn parent(device: &str) -> &str {
    device.rsplit_once('/').map_or(device, |(a, _)| a)
}

pub async fn command(conn: &Connection, state: &BtState, c: BtCommand) -> Result<(), String> {
    let adapter_path = state.adapter.lock().ok().and_then(|a| a.clone());
    let adapter_path = adapter_path.as_deref();
    match c {
        BtCommand::Power(on) => {
            let a = adapter(conn, adapter_path.ok_or("no Bluetooth adapter")?).await?;
            a.set_powered(on).await.map_err(|e| {
                format!(
                    "cannot turn Bluetooth {}: {e}",
                    if on { "on" } else { "off" }
                )
            })
        }
        BtCommand::Scan(on) => {
            let a = adapter(conn, adapter_path.ok_or("no Bluetooth adapter")?).await?;
            // Fails when already in that state; that's fine.
            let _ = if on {
                a.start_discovery().await
            } else {
                a.stop_discovery().await
            };
            Ok(())
        }
        BtCommand::Connect(p) => {
            state.set_busy(&p, true);
            let result = async {
                let d = device(conn, &p).await?;
                if !d.paired().await.unwrap_or(false) {
                    info!("pairing {p}");
                    d.pair().await.map_err(|e| format!("pairing failed: {e}"))?;
                }
                let _ = d.set_trusted(true).await;
                d.connect()
                    .await
                    .map_err(|e| format!("cannot connect: {e}"))
            }
            .await;
            state.set_busy(&p, false);
            result
        }
        BtCommand::Disconnect(p) => {
            state.set_busy(&p, true);
            let result = match device(conn, &p).await {
                Ok(d) => d
                    .disconnect()
                    .await
                    .map_err(|e| format!("cannot disconnect: {e}")),
                Err(e) => Err(e),
            };
            state.set_busy(&p, false);
            result
        }
        BtCommand::Trust(p, on) => device(conn, &p)
            .await?
            .set_trusted(on)
            .await
            .map_err(|e| format!("cannot change trust: {e}")),
        BtCommand::Forget(p) => {
            let a = adapter(conn, parent(&p)).await?;
            a.remove_device(&path(&p)?)
                .await
                .map_err(|e| format!("cannot forget the device: {e}"))
        }
        BtCommand::Answer { id, answer } => {
            state.answer(id, answer);
            Ok(())
        }
    }
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum AgentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Rejected(String),
    Canceled(String),
}

struct Agent {
    conn: Connection,
    state: BtState,
    updates: Updates,
}

impl Agent {
    async fn name(&self, device: &ObjectPath<'_>) -> String {
        let props = async {
            let p = zbus::fdo::PropertiesProxy::builder(&self.conn)
                .destination(BLUEZ)
                .ok()?
                .path(device.to_owned())
                .ok()?
                .build()
                .await
                .ok()?;
            let v = p
                .get(
                    zbus::names::InterfaceName::from_static_str_unchecked("org.bluez.Device1"),
                    "Alias",
                )
                .await
                .ok()?;
            String::try_from(v).ok()
        };
        props.await.unwrap_or_else(|| device.to_string())
    }

    /// Shows `prompt` (made with a fresh id) and waits for the answer.
    async fn ask(&self, prompt: impl FnOnce(u64) -> BtPrompt) -> Result<String, AgentError> {
        let id = self.state.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = async_channel::bounded(1);
        if let Ok(mut p) = self.state.pending.lock() {
            p.insert(id, tx);
        }
        self.updates.send(Update::BtPrompt(Some(prompt(id))));
        let answer = rx.recv().await.ok().flatten();
        self.updates.send(Update::BtPrompt(None));
        answer.ok_or_else(|| AgentError::Rejected("declined".into()))
    }
}

#[zbus::interface(name = "org.bluez.Agent1")]
impl Agent {
    async fn release(&self) {
        debug!("the pairing agent was released");
    }

    async fn request_pin_code(&self, device: ObjectPath<'_>) -> Result<String, AgentError> {
        let name = self.name(&device).await;
        self.ask(|id| BtPrompt::Enter {
            id,
            device: name,
            numeric: false,
        })
        .await
    }

    async fn display_pin_code(&self, device: ObjectPath<'_>, pincode: String) {
        let name = self.name(&device).await;
        self.updates.send(Update::BtPrompt(Some(BtPrompt::Show {
            device: name,
            code: pincode,
        })));
    }

    async fn request_passkey(&self, device: ObjectPath<'_>) -> Result<u32, AgentError> {
        let name = self.name(&device).await;
        let typed = self
            .ask(|id| BtPrompt::Enter {
                id,
                device: name,
                numeric: true,
            })
            .await?;
        typed
            .trim()
            .parse()
            .map_err(|_| AgentError::Rejected("not a number".into()))
    }

    async fn display_passkey(&self, device: ObjectPath<'_>, passkey: u32, _entered: u16) {
        let name = self.name(&device).await;
        self.updates.send(Update::BtPrompt(Some(BtPrompt::Show {
            device: name,
            code: format!("{passkey:06}"),
        })));
    }

    async fn request_confirmation(
        &self,
        device: ObjectPath<'_>,
        passkey: u32,
    ) -> Result<(), AgentError> {
        let name = self.name(&device).await;
        self.ask(|id| BtPrompt::Confirm {
            id,
            device: name,
            passkey: Some(passkey),
        })
        .await
        .map(|_| ())
    }

    async fn request_authorization(&self, device: ObjectPath<'_>) -> Result<(), AgentError> {
        let name = self.name(&device).await;
        self.ask(|id| BtPrompt::Confirm {
            id,
            device: name,
            passkey: None,
        })
        .await
        .map(|_| ())
    }

    /// Services of devices already paired (and so trusted) are fine.
    async fn authorize_service(&self, _device: ObjectPath<'_>, _uuid: String) {}

    async fn cancel(&self) {
        let ids: Vec<u64> = self
            .state
            .pending
            .lock()
            .map(|p| p.keys().copied().collect())
            .unwrap_or_default();
        for id in ids {
            self.state.answer(id, None);
        }
        self.updates.send(Update::BtPrompt(None));
    }
}

const AGENT_PATH: &str = "/org/meowm/shell/bluetooth_agent";

/// Serves the pairing agent and makes it BlueZ's default.
pub async fn register_agent(conn: &Connection, state: BtState, updates: Updates) {
    let agent = Agent {
        conn: conn.clone(),
        state,
        updates,
    };
    if let Err(err) = conn.object_server().at(AGENT_PATH, agent).await {
        warn!("cannot serve the Bluetooth pairing agent: {err}");
        return;
    }
    let Ok(m) = AgentManagerProxy::new(conn).await else {
        return;
    };
    let p = ObjectPath::from_static_str_unchecked(AGENT_PATH);
    match m.register_agent(&p, "KeyboardDisplay").await {
        Ok(()) => {
            let _ = m.request_default_agent(&p).await;
            info!("pairing Bluetooth devices through the shell");
        }
        Err(err) => debug!("cannot register the Bluetooth pairing agent: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_belong_to_their_adapter() {
        assert_eq!(parent("/org/bluez/hci0/dev_41_42"), "/org/bluez/hci0");
    }
}
