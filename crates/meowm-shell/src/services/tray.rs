//! The system tray: StatusNotifierItems (the icons apps put in a tray) and
//! their dbusmenu menus, on the session bus.
//!
//! The shell is the tray's host, and also its watcher (the registry apps
//! announce their icons to) unless another program already is. Items are
//! read whole after each burst of their signals.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_lite::{StreamExt, future};
use meowm_config::Color;
use meowm_ui::Image;
use serde::Deserialize;
use tracing::{debug, info, warn};
use zbus::{
    Connection, MessageStream,
    fdo::{DBusProxy, RequestNameFlags, RequestNameReply},
    message::{Header, Type as MessageType},
    names::{BusName, InterfaceName},
    object_server::SignalEmitter,
    proxy::CacheProperties,
    zvariant::{OwnedValue, Type, Value},
};

use super::{
    Update, Updates,
    icons::{self, IconLoader},
};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Nothing to see: hidden unless `shell.tray.passive`.
    Passive,
    Active,
    NeedsAttention,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrayItem {
    /// Bus name and object path, together.
    pub key: String,
    pub service: String,
    pub path: String,
    pub title: String,
    pub status: Status,
    pub icon: Option<Image>,
    /// Clicking it shows its menu (it has no action of its own).
    pub item_is_menu: bool,
    /// Its dbusmenu object.
    pub menu: Option<String>,
}

impl TrayItem {
    /// Ayatana indicators only have menus.
    pub fn menu_on_click(&self) -> bool {
        self.menu.is_some()
            && (self.item_is_menu || self.path.starts_with("/org/ayatana/NotificationItem"))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MenuItem {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub separator: bool,
    /// Radio button (or checkbox), and whether it is on.
    pub toggle: Option<(bool, bool)>,
    /// A submenu's entries.
    pub children: Vec<MenuItem>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TrayCommand {
    /// The icon theme and the color for symbolic icons.
    Settings {
        theme: String,
        fg: Color,
    },
    Activate {
        service: String,
        path: String,
    },
    Scroll {
        service: String,
        path: String,
        delta: i32,
    },
    /// The menu is shown: its layout is sent, and sent again when it
    /// changes.
    OpenMenu {
        key: String,
        service: String,
        menu: String,
    },
    CloseMenu,
    /// A submenu is about to be shown.
    AboutToShow {
        service: String,
        menu: String,
        id: i32,
    },
    Click {
        service: String,
        menu: String,
        id: i32,
    },
}

/// The open menu: item key, service, menu path.
type OpenMenu = (String, String, String);

/// Shared by the tray's loop and the commands.
#[derive(Clone)]
pub struct TrayState {
    open: Arc<Mutex<Option<OpenMenu>>>,
    settings: async_channel::Sender<(String, Color)>,
    settings_rx: async_channel::Receiver<(String, Color)>,
}

impl Default for TrayState {
    fn default() -> Self {
        let (settings, settings_rx) = async_channel::unbounded();
        Self {
            open: Arc::default(),
            settings,
            settings_rx,
        }
    }
}

/// The watcher, when the shell is it.
struct Watcher {
    items: Arc<Mutex<Vec<String>>>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    async fn register_status_notifier_item(
        &self,
        service: String,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) {
        let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
        let entry = entry(&service, &sender);
        let new = self.items.lock().is_ok_and(|mut items| {
            let new = !items.contains(&entry);
            if new {
                items.push(entry.clone());
            }
            new
        });
        if new {
            debug!("tray item {entry}");
            let _ = Self::status_notifier_item_registered(&emitter, &entry).await;
        }
    }

    async fn register_status_notifier_host(
        &self,
        _service: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) {
        let _ = Self::status_notifier_host_registered(&emitter).await;
    }

    #[zbus(property)]
    async fn registered_status_notifier_items(&self) -> Vec<String> {
        self.items.lock().map(|i| i.clone()).unwrap_or_default()
    }

    #[zbus(property)]
    async fn is_status_notifier_host_registered(&self) -> bool {
        true
    }

    #[zbus(property)]
    async fn protocol_version(&self) -> i32 {
        0
    }

    #[zbus(signal)]
    async fn status_notifier_item_registered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_item_unregistered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_registered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.kde.StatusNotifierWatcher",
    default_service = "org.kde.StatusNotifierWatcher",
    default_path = "/StatusNotifierWatcher"
)]
trait WatcherClient {
    fn register_status_notifier_host(&self, service: &str) -> zbus::Result<()>;
    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> zbus::Result<Vec<String>>;
}

/// What the watcher lists for a registration: "bus name/path". Apps give
/// either their bus name or their object path (then the bus name is the
/// sender's).
fn entry(service: &str, sender: &str) -> String {
    if service.starts_with('/') {
        format!("{sender}{service}")
    } else if service.contains('/') {
        service.to_owned()
    } else {
        format!("{service}/StatusNotifierItem")
    }
}

/// An entry's bus name and object path.
fn split(entry: &str) -> (String, String) {
    match entry.find('/') {
        Some(i) => (entry[..i].to_owned(), entry[i..].to_owned()),
        None => (entry.to_owned(), "/StatusNotifierItem".to_owned()),
    }
}

struct Tray {
    conn: Connection,
    state: TrayState,
    updates: Updates,
    loader: IconLoader,
    /// The watcher's list, when the shell is the watcher.
    own: Option<Arc<Mutex<Vec<String>>>>,
    served: bool,
    host: String,
    /// Per entry: the unique name owning it, and the item.
    items: HashMap<String, (String, TrayItem)>,
    order: Vec<String>,
    last: Option<Vec<TrayItem>>,
}

/// Runs the tray: watcher, host, items. Never returns while the bus is up.
pub async fn run(conn: Connection, state: TrayState, updates: Updates) {
    let host = format!("org.kde.StatusNotifierHost-{}", std::process::id());
    let mut tray = Tray {
        conn: conn.clone(),
        state: state.clone(),
        updates,
        loader: IconLoader::new("", Color::rgb(0xcd, 0xd6, 0xf4)),
        own: None,
        served: false,
        host,
        items: HashMap::new(),
        order: Vec::new(),
        last: None,
    };
    let _ = conn.request_name(tray.host.as_str()).await;
    if let Ok(dbus) = DBusProxy::new(&conn).await {
        for rule in [
            "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged'".to_owned(),
            format!("type='signal',interface='{WATCHER}'"),
            format!("type='signal',interface='{ITEM}'"),
            format!("type='signal',interface='{MENU}'"),
        ] {
            if let Ok(parsed) = zbus::MatchRule::try_from(rule.as_str())
                && let Err(err) = dbus.add_match_rule(parsed).await
            {
                warn!("tray: cannot listen for {rule}: {err}");
            }
        }
    }
    let mut stream = MessageStream::from(&conn);
    tray.become_watcher().await;

    let mut list_dirty = true;
    let mut dirty: HashSet<String> = HashSet::new();
    let mut menu_dirty = false;
    loop {
        if list_dirty || !dirty.is_empty() {
            tray.refresh(list_dirty, &dirty).await;
            list_dirty = false;
            dirty.clear();
        }
        if menu_dirty {
            menu_dirty = false;
            send_menu(&tray.conn, &tray.state, &tray.updates).await;
        }
        // Wait for something, then take the whole burst.
        let settings = async { Err(tray.state.settings_rx.recv().await) };
        let message = async { Ok(stream.next().await) };
        let first = match future::or(message, settings).await {
            Ok(Some(Ok(m))) => Some(m),
            Ok(Some(Err(_))) => None,
            Ok(None) => return,
            Err(Ok((theme, fg))) => {
                tray.loader = IconLoader::new(&theme, fg);
                tray.items.clear();
                list_dirty = true;
                None
            }
            Err(Err(_)) => return,
        };
        let mut burst = Vec::from_iter(first);
        async_io::Timer::after(Duration::from_millis(80)).await;
        while let Some(Some(m)) = future::poll_once(stream.next()).await {
            if let Ok(m) = m {
                burst.push(m);
            }
        }
        for m in burst {
            let header = m.header();
            if header.message_type() != MessageType::Signal {
                continue;
            }
            let interface = header
                .interface()
                .map(|i| i.to_string())
                .unwrap_or_default();
            let member = header.member().map(|m| m.to_string()).unwrap_or_default();
            let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
            match (interface.as_str(), member.as_str()) {
                ("org.freedesktop.DBus", "NameOwnerChanged") => {
                    let Ok((name, _old, new)) = m.body().deserialize::<(String, String, String)>()
                    else {
                        continue;
                    };
                    if name == WATCHER && new.is_empty() {
                        // The other watcher left: take over.
                        tray.become_watcher().await;
                        list_dirty = true;
                    } else if name == WATCHER && tray.own.is_none() {
                        tray.register_host().await;
                        list_dirty = true;
                    }
                    if new.is_empty() && tray.forget(&name).await {
                        list_dirty = true;
                    }
                }
                (WATCHER, _) => list_dirty = true,
                (ITEM, _) => {
                    dirty.insert(sender);
                }
                (MENU, "LayoutUpdated" | "ItemsPropertiesUpdated") => {
                    let open = tray.state.open.lock().ok().and_then(|o| o.clone());
                    if let Some((key, _, _)) = open
                        && tray
                            .items
                            .get(&key)
                            .is_some_and(|(owner, _)| *owner == sender)
                    {
                        menu_dirty = true;
                    }
                }
                _ => {}
            }
        }
    }
}

impl Tray {
    /// Serves the watcher if nobody does, then registers as the host.
    async fn become_watcher(&mut self) {
        let items = self
            .own
            .clone()
            .unwrap_or_else(|| Arc::new(Mutex::new(Vec::new())));
        if !self.served {
            let watcher = Watcher {
                items: items.clone(),
            };
            match self.conn.object_server().at(WATCHER_PATH, watcher).await {
                Ok(_) => self.served = true,
                Err(err) => warn!("tray: cannot serve the watcher: {err}"),
            }
        }
        let reply = self
            .conn
            .request_name_with_flags(WATCHER, RequestNameFlags::DoNotQueue.into())
            .await;
        match reply {
            Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {
                info!("tray: watching for tray icons");
                self.own = Some(items);
            }
            Ok(_) => {
                info!("tray: another program watches for tray icons; showing its");
                self.own = None;
            }
            Err(err) => warn!("tray: {err}"),
        }
        self.register_host().await;
    }

    async fn register_host(&self) {
        let proxy = WatcherClientProxy::builder(&self.conn)
            .cache_properties(CacheProperties::No)
            .build()
            .await;
        if let Ok(p) = proxy
            && let Err(err) = p.register_status_notifier_host(&self.host).await
        {
            debug!("tray: cannot register as a host: {err}");
        }
    }

    /// Bus name `name` is gone: its items go too. True if it had any.
    async fn forget(&mut self, name: &str) -> bool {
        let mut gone = Vec::new();
        if let Some(own) = &self.own
            && let Ok(mut list) = own.lock()
        {
            list.retain(|e| {
                let keep = split(e).0 != name;
                if !keep {
                    gone.push(e.clone());
                }
                keep
            });
        }
        if let Ok(emitter) = SignalEmitter::new(&self.conn, WATCHER_PATH) {
            for e in &gone {
                let _ = Watcher::status_notifier_item_unregistered(&emitter, e).await;
            }
        }
        !gone.is_empty()
            || self
                .items
                .values()
                .any(|(owner, item)| owner == name || item.service == name)
    }

    /// Reads the list (if `list` changed) and the items that changed, and
    /// sends the result if it differs.
    async fn refresh(&mut self, list: bool, dirty: &HashSet<String>) {
        if list {
            self.order = match &self.own {
                Some(own) => own.lock().map(|l| l.clone()).unwrap_or_default(),
                None => {
                    let proxy = WatcherClientProxy::builder(&self.conn)
                        .cache_properties(CacheProperties::No)
                        .build()
                        .await;
                    match proxy {
                        Ok(p) => p
                            .registered_status_notifier_items()
                            .await
                            .unwrap_or_default(),
                        Err(_) => Vec::new(),
                    }
                }
            };
            self.order.dedup();
            let order = self.order.clone();
            self.items.retain(|k, _| order.contains(k));
        }
        for e in self.order.clone() {
            let stale = match self.items.get(&e) {
                None => true,
                Some((owner, _)) => dirty.contains(owner),
            };
            if stale {
                match self.read(&e).await {
                    Some(found) => {
                        self.items.insert(e, found);
                    }
                    None => {
                        self.items.remove(&e);
                    }
                }
            }
        }
        let now: Vec<TrayItem> = self
            .order
            .iter()
            .filter_map(|e| self.items.get(e).map(|(_, i)| i.clone()))
            .collect();
        if self.last.as_ref() != Some(&now) {
            self.last = Some(now.clone());
            self.updates.send(Update::Tray(now));
        }
    }

    /// Reads an item: its owner and its properties.
    async fn read(&mut self, entry: &str) -> Option<(String, TrayItem)> {
        let (service, path) = split(entry);
        let owner = if service.starts_with(':') {
            service.clone()
        } else {
            let dbus = DBusProxy::new(&self.conn).await.ok()?;
            let name = BusName::try_from(service.as_str()).ok()?;
            dbus.get_name_owner(name).await.ok()?.to_string()
        };
        let props = zbus::fdo::PropertiesProxy::builder(&self.conn)
            .destination(service.clone())
            .ok()?
            .path(path.clone())
            .ok()?
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .ok()?;
        let all = props
            .get_all(InterfaceName::from_static_str_unchecked(ITEM))
            .await
            .map_err(|err| debug!("tray: cannot read {entry}: {err}"))
            .ok()?;
        let s = |k: &str| {
            all.get(k)
                .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
                .unwrap_or_default()
        };
        let status = match s("Status").as_str() {
            "Passive" => Status::Passive,
            "NeedsAttention" => Status::NeedsAttention,
            _ => Status::Active,
        };
        let theme_path = s("IconThemePath");
        let extra = Some(theme_path.as_str()).filter(|p| !p.is_empty());
        let icon_of = |loader: &mut IconLoader, name: &str, pixmap: &str| {
            loader
                .named(&s(name), extra)
                .or_else(|| all.get(pixmap).and_then(|v| icons::from_argb(&pictures(v))))
        };
        let mut icon = None;
        if status == Status::NeedsAttention {
            icon = icon_of(&mut self.loader, "AttentionIconName", "AttentionIconPixmap");
        }
        let icon = icon.or_else(|| icon_of(&mut self.loader, "IconName", "IconPixmap"));
        let mut title = s("Title");
        if title.is_empty() {
            title = tooltip_title(all.get("ToolTip")).unwrap_or_else(|| s("Id"));
        }
        let menu = all
            .get("Menu")
            .and_then(|v| match &**v {
                Value::ObjectPath(p) => Some(p.to_string()),
                _ => None,
            })
            .filter(|p| p != "/");
        let item_is_menu = all
            .get("ItemIsMenu")
            .and_then(|v| bool::try_from(&**v).ok())
            .unwrap_or(false);
        Some((
            owner,
            TrayItem {
                key: entry.to_owned(),
                service,
                path,
                title,
                status,
                icon,
                item_is_menu,
                menu,
            },
        ))
    }
}

/// `IconPixmap`: (width, height, ARGB bytes) for each size.
fn pictures(v: &OwnedValue) -> Vec<(i32, i32, Vec<u8>)> {
    let Value::Array(a) = &**v else {
        return Vec::new();
    };
    a.iter()
        .filter_map(|p| {
            let Value::Structure(s) = p else {
                return None;
            };
            match s.fields() {
                [Value::I32(w), Value::I32(h), Value::Array(bytes)] => {
                    let data = bytes
                        .iter()
                        .map(|b| match b {
                            Value::U8(b) => *b,
                            _ => 0,
                        })
                        .collect();
                    Some((*w, *h, data))
                }
                _ => None,
            }
        })
        .collect()
}

/// The tooltip's title: `ToolTip` is (icon name, pictures, title, text).
fn tooltip_title(v: Option<&OwnedValue>) -> Option<String> {
    let Value::Structure(s) = &**v? else {
        return None;
    };
    match s.fields().get(2) {
        Some(Value::Str(t)) if !t.is_empty() => Some(t.to_string()),
        _ => None,
    }
}

/// A menu layout as GetLayout returns it: (id, properties, children).
#[derive(Deserialize, Type)]
struct Layout(i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

fn menu_item<'a>(
    id: i32,
    props: impl Iterator<Item = (&'a str, &'a Value<'a>)>,
    children: &[Value<'_>],
) -> Option<MenuItem> {
    let mut item = MenuItem {
        id,
        label: String::new(),
        enabled: true,
        separator: false,
        toggle: None,
        children: Vec::new(),
    };
    let (mut visible, mut toggle_type, mut toggle_state) = (true, String::new(), 0);
    for (k, v) in props {
        let v = match v {
            Value::Value(inner) => inner,
            v => v,
        };
        match (k, v) {
            ("label", Value::Str(s)) => item.label = mnemonic(s),
            ("enabled", Value::Bool(b)) => item.enabled = *b,
            ("visible", Value::Bool(b)) => visible = *b,
            ("type", Value::Str(s)) => item.separator = s.as_str() == "separator",
            ("toggle-type", Value::Str(s)) => toggle_type = s.to_string(),
            ("toggle-state", Value::I32(n)) => toggle_state = *n,
            _ => {}
        }
    }
    if !visible {
        return None;
    }
    item.toggle = match toggle_type.as_str() {
        "checkmark" => Some((false, toggle_state == 1)),
        "radio" => Some((true, toggle_state == 1)),
        _ => None,
    };
    item.children = children.iter().filter_map(child).collect();
    Some(item)
}

fn child(v: &Value<'_>) -> Option<MenuItem> {
    let v = match v {
        Value::Value(inner) => inner,
        v => v,
    };
    let Value::Structure(s) = v else {
        return None;
    };
    let [Value::I32(id), Value::Dict(props), Value::Array(children)] = s.fields() else {
        return None;
    };
    let props = props.iter().filter_map(|(k, v)| match k {
        Value::Str(k) => Some((k.as_str(), v)),
        _ => None,
    });
    menu_item(*id, props, children)
}

/// Drops the underscore that marks a keyboard shortcut ("__" is one "_").
fn mnemonic(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '_' {
            if chars.peek() == Some(&'_') {
                out.push('_');
                chars.next();
            }
            continue;
        }
        out.push(c);
    }
    out
}

async fn get_layout(conn: &Connection, service: &str, menu: &str) -> zbus::Result<MenuItem> {
    let reply = conn
        .call_method(
            Some(service),
            menu,
            Some(MENU),
            "GetLayout",
            &(0i32, -1i32, Vec::<String>::new()),
        )
        .await?;
    let (_revision, Layout(id, props, children)): (u32, Layout) = reply.body().deserialize()?;
    let children: Vec<Value> = children
        .iter()
        .map(|c| (**c).try_clone())
        .collect::<Result<_, _>>()?;
    let props = props.iter().map(|(k, v)| (k.as_str(), &**v));
    menu_item(id, props, &children).ok_or_else(|| zbus::Error::Failure("the menu is hidden".into()))
}

/// Sends the open menu's layout.
async fn send_menu(conn: &Connection, state: &TrayState, updates: &Updates) {
    let open = state.open.lock().ok().and_then(|o| o.clone());
    let Some((key, service, menu)) = open else {
        return;
    };
    let layout = get_layout(conn, &service, &menu).await;
    if let Err(err) = &layout {
        debug!("tray: cannot read the menu of {key}: {err}");
    }
    // Still the one open?
    let still = state
        .open
        .lock()
        .is_ok_and(|o| o.as_ref().is_some_and(|o| o.0 == key));
    if still {
        updates.send(Update::TrayMenu {
            key,
            menu: layout.ok(),
        });
    }
}

pub async fn command(
    conn: &Connection,
    state: &TrayState,
    updates: &Updates,
    c: TrayCommand,
) -> Result<(), String> {
    match c {
        TrayCommand::Settings { theme, fg } => {
            let _ = state.settings.try_send((theme, fg));
            Ok(())
        }
        TrayCommand::Activate { service, path } => conn
            .call_method(
                Some(service.as_str()),
                path.as_str(),
                Some(ITEM),
                "Activate",
                &(0i32, 0i32),
            )
            .await
            .map(|_| ())
            .map_err(|e| format!("tray: {service} didn't take the click: {e}")),
        TrayCommand::Scroll {
            service,
            path,
            delta,
        } => conn
            .call_method(
                Some(service.as_str()),
                path.as_str(),
                Some(ITEM),
                "Scroll",
                &(delta, "vertical"),
            )
            .await
            .map(|_| ())
            .map_err(|e| format!("tray: {e}")),
        TrayCommand::OpenMenu { key, service, menu } => {
            // Apps may fill the menu just now.
            let _ = conn
                .call_method(
                    Some(service.as_str()),
                    menu.as_str(),
                    Some(MENU),
                    "AboutToShow",
                    &(0i32,),
                )
                .await;
            if let Ok(mut o) = state.open.lock() {
                *o = Some((key, service, menu));
            }
            send_menu(conn, state, updates).await;
            Ok(())
        }
        TrayCommand::CloseMenu => {
            if let Ok(mut o) = state.open.lock() {
                *o = None;
            }
            Ok(())
        }
        TrayCommand::AboutToShow { service, menu, id } => {
            let changed = conn
                .call_method(
                    Some(service.as_str()),
                    menu.as_str(),
                    Some(MENU),
                    "AboutToShow",
                    &(id,),
                )
                .await
                .ok()
                .and_then(|r| r.body().deserialize::<bool>().ok())
                .unwrap_or(false);
            if changed {
                send_menu(conn, state, updates).await;
            }
            Ok(())
        }
        TrayCommand::Click { service, menu, id } => {
            let timestamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as u32)
                .unwrap_or(0);
            conn.call_method(
                Some(service.as_str()),
                menu.as_str(),
                Some(MENU),
                "Event",
                &(id, "clicked", Value::from(0i32), timestamp),
            )
            .await
            .map(|_| ())
            .map_err(|e| format!("tray: the menu entry failed: {e}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_name_bus_and_path() {
        assert_eq!(
            entry("/org/ayatana/NotificationItem/x", ":1.5"),
            ":1.5/org/ayatana/NotificationItem/x"
        );
        assert_eq!(
            entry("org.kde.StatusNotifierItem-12-1", ":1.5"),
            "org.kde.StatusNotifierItem-12-1/StatusNotifierItem"
        );
        assert_eq!(split(":1.5/org/a/b"), (":1.5".into(), "/org/a/b".into()));
        assert_eq!(
            split("org.x"),
            ("org.x".into(), "/StatusNotifierItem".into())
        );
    }

    #[test]
    fn mnemonics_are_dropped() {
        assert_eq!(mnemonic("_Quit"), "Quit");
        assert_eq!(mnemonic("snake__case"), "snake_case");
    }
}
