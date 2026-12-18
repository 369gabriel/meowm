//! The notification daemon: serves `org.freedesktop.Notifications` on the
//! session bus, so apps' notifications (and meowm's config errors) reach
//! the shell. The UI keeps them (popups, the center) and decides when they
//! close; this side tells the apps (`NotificationClosed`,
//! `ActionInvoked`).

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::SystemTime,
};

use meowm_config::Color;
use meowm_ui::Image;
use tracing::{debug, info, warn};
use zbus::{
    fdo::{RequestNameFlags, RequestNameReply},
    object_server::SignalEmitter,
    zvariant::{OwnedValue, Value},
};

use super::{Update, Updates, icons::IconLoader};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Urgency {
    Low,
    Normal,
    Critical,
}

#[derive(Debug, Clone)]
pub struct Notification {
    pub id: u32,
    /// The app's name, as it gives it.
    pub app: String,
    pub summary: String,
    /// Plain text (markup removed).
    pub body: String,
    pub icon: Option<Image>,
    /// Buttons: (key, label), without the default action.
    pub actions: Vec<(String, String)>,
    /// Clicking the notification itself does something.
    pub default_action: bool,
    pub urgency: Urgency,
    /// Milliseconds the app asked for: -1 the server's choice, 0 never.
    pub expire_timeout: i32,
    /// Not kept in the center.
    pub transient: bool,
    /// Stays after an action is invoked.
    pub resident: bool,
    pub time: SystemTime,
}

/// From the UI.
#[derive(Debug, Clone)]
pub enum NotifCommand {
    /// Gone from the shell: `reason` 1 expired, 2 dismissed by the user.
    Closed {
        id: u32,
        reason: u32,
    },
    /// A button (or the notification, for "default") was clicked.
    Invoke {
        id: u32,
        action: String,
    },
    Settings {
        theme: String,
        fg: Color,
    },
}

/// Shared between the D-Bus interface and [`command`].
#[derive(Clone)]
pub struct NotifState {
    icons: Arc<Mutex<IconLoader>>,
    /// Notifications the shell still has.
    live: Arc<Mutex<HashSet<u32>>>,
}

impl Default for NotifState {
    fn default() -> Self {
        Self {
            icons: Arc::new(Mutex::new(IconLoader::new(
                "",
                Color::rgb(0xcd, 0xd6, 0xf4),
            ))),
            live: Arc::default(),
        }
    }
}

struct Server {
    state: NotifState,
    updates: Updates,
    last_id: u32,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Server {
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &mut self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> u32 {
        let id = {
            let mut live = self.state.live.lock().expect("not poisoned");
            let id = if replaces_id != 0 && live.contains(&replaces_id) {
                replaces_id
            } else {
                loop {
                    self.last_id = self.last_id.wrapping_add(1).max(1);
                    if !live.contains(&self.last_id) {
                        break self.last_id;
                    }
                }
            };
            live.insert(id);
            id
        };
        let n = {
            let mut icons = self.state.icons.lock().expect("not poisoned");
            notification(
                id, app_name, &app_icon, summary, &body, &actions, &hints, &mut icons,
            )
        };
        let n = Notification {
            expire_timeout,
            ..n
        };
        debug!("notification {id} from {:?}: {:?}", n.app, n.summary);
        self.updates.send(Update::Notification(Box::new(n)));
        id
    }

    async fn close_notification(
        &self,
        id: u32,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) {
        let known = self.state.live.lock().expect("not poisoned").remove(&id);
        if known {
            self.updates.send(Update::NotificationClosed(id));
            let _ = Self::notification_closed(&emitter, id, 3).await;
        }
    }

    fn get_capabilities(&self) -> Vec<&'static str> {
        vec![
            "actions",
            "body",
            "body-markup",
            "icon-static",
            "persistence",
        ]
    }

    fn get_server_information(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        ("meowm-shell", "meowm", env!("CARGO_PKG_VERSION"), "1.2")
    }

    #[zbus(signal)]
    async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;
}

/// Becomes the notification daemon, unless another one already is.
pub async fn serve(conn: &zbus::Connection, state: NotifState, updates: Updates) {
    let server = Server {
        state,
        updates,
        last_id: 0,
    };
    if let Err(err) = conn.object_server().at(PATH, server).await {
        warn!("notifications: cannot serve {PATH}: {err}");
        return;
    }
    match conn
        .request_name_with_flags(NAME, RequestNameFlags::DoNotQueue.into())
        .await
    {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {
            info!("notifications: serving {NAME}");
        }
        Ok(_) => warn!("notifications: another notification daemon is running; not showing any"),
        Err(err) => warn!("notifications: cannot take {NAME}: {err}"),
    }
}

pub async fn command(
    conn: &zbus::Connection,
    state: &NotifState,
    c: NotifCommand,
) -> Result<(), String> {
    match c {
        NotifCommand::Settings { theme, fg } => {
            *state.icons.lock().expect("not poisoned") = IconLoader::new(&theme, fg);
        }
        NotifCommand::Closed { id, reason } => {
            if state.live.lock().expect("not poisoned").remove(&id) {
                let emitter = SignalEmitter::new(conn, PATH).map_err(|e| e.to_string())?;
                Server::notification_closed(&emitter, id, reason)
                    .await
                    .map_err(|e| format!("notifications: {e}"))?;
            }
        }
        NotifCommand::Invoke { id, action } => {
            let emitter = SignalEmitter::new(conn, PATH).map_err(|e| e.to_string())?;
            Server::action_invoked(&emitter, id, &action)
                .await
                .map_err(|e| format!("notifications: {e}"))?;
        }
    }
    Ok(())
}

/// Builds the shell's view of a notification.
#[allow(clippy::too_many_arguments)]
fn notification(
    id: u32,
    app: String,
    app_icon: &str,
    summary: String,
    body: &str,
    actions: &[String],
    hints: &HashMap<String, OwnedValue>,
    icons: &mut IconLoader,
) -> Notification {
    let hint = |k: &str| hints.get(k).map(|v| &**v);
    let string = |k: &str| match hint(k) {
        Some(Value::Str(s)) => Some(s.to_string()),
        _ => None,
    };
    let flag = |k: &str| match hint(k) {
        Some(Value::Bool(b)) => *b,
        // Some apps send numbers.
        Some(Value::U8(n)) => *n != 0,
        Some(Value::I32(n)) => *n != 0,
        Some(Value::U32(n)) => *n != 0,
        _ => false,
    };
    let urgency = match hint("urgency") {
        Some(Value::U8(0)) => Urgency::Low,
        Some(Value::U8(2)) => Urgency::Critical,
        Some(Value::U32(0) | Value::I32(0)) => Urgency::Low,
        Some(Value::U32(2) | Value::I32(2)) => Urgency::Critical,
        _ => Urgency::Normal,
    };
    let desktop = string("desktop-entry").unwrap_or_default();
    // The spec's order: raw pictures, a picture's path, the app's icon.
    let icon = ["image-data", "image_data"]
        .into_iter()
        .find_map(|k| hint(k).and_then(raw_image))
        .or_else(|| {
            ["image-path", "image_path"]
                .into_iter()
                .find_map(|k| string(k).and_then(|p| named(icons, &p)))
        })
        .or_else(|| named(icons, app_icon))
        .or_else(|| hint("icon_data").and_then(raw_image))
        .or_else(|| named(icons, &desktop))
        .or_else(|| named(icons, &app.to_lowercase()));
    let mut pairs: Vec<(String, String)> = actions
        .chunks(2)
        .filter_map(|c| Some((c.first()?.clone(), c.get(1).cloned().unwrap_or_default())))
        .collect();
    let default_action = pairs.iter().any(|(k, _)| k == "default");
    pairs.retain(|(k, _)| k != "default");
    for (key, label) in &mut pairs {
        if label.is_empty() {
            label.clone_from(key);
        }
    }
    let app = if app.is_empty() { desktop } else { app };
    Notification {
        id,
        app,
        summary: plain(&summary),
        body: plain(body),
        icon,
        actions: pairs,
        default_action,
        urgency,
        expire_timeout: -1,
        transient: flag("transient"),
        resident: flag("resident"),
        time: SystemTime::now(),
    }
}

/// An icon name, a path, or a `file://` URI.
fn named(icons: &mut IconLoader, name: &str) -> Option<Image> {
    let name = name.trim();
    if let Some(path) = name.strip_prefix("file://") {
        return icons.named(&percent_decode(path), None);
    }
    icons.named(name, None)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(h) = s.get(i + 1..i + 3)
            && let Ok(b) = u8::from_str_radix(h, 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `(iiibiiay)`: width, height, row stride, has alpha, bits per sample,
/// channels, pixels. Becomes premultiplied RGBA.
fn raw_image(value: &Value<'_>) -> Option<Image> {
    let Value::Structure(s) = value else {
        return None;
    };
    let f = s.fields();
    let int = |i: usize| match f.get(i)? {
        Value::I32(v) => Some(*v),
        _ => None,
    };
    let (w, h, stride) = (int(0)?, int(1)?, int(2)?);
    let alpha = matches!(f.get(3)?, Value::Bool(true));
    let (bits, channels) = (int(4)?, int(5)?);
    let data: Vec<u8> = match f.get(6)? {
        Value::Array(a) => a
            .iter()
            .map(|v| match v {
                Value::U8(b) => Some(*b),
                _ => None,
            })
            .collect::<Option<_>>()?,
        _ => return None,
    };
    if w <= 0 || h <= 0 || w > 4096 || h > 4096 || bits != 8 || !(3..=4).contains(&channels) {
        return None;
    }
    if alpha && channels != 4 {
        return None;
    }
    // The sender's numbers: a row must fit in its stride, and the rows in
    // the data (checked, so a huge stride can't overflow).
    let (w, h, channels) = (w as usize, h as usize, channels as usize);
    let stride = usize::try_from(stride)
        .ok()
        .filter(|s| *s >= w * channels)?;
    let needed = stride.checked_mul(h - 1)?.checked_add(w * channels)?;
    if data.len() < needed {
        return None;
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let o = y * stride + x * channels;
            let px = &data[o..o + channels];
            let a = if alpha { px[3] } else { 255 };
            let pm = |c: u8| ((u16::from(c) * u16::from(a) + 127) / 255) as u8;
            rgba.extend_from_slice(&[pm(px[0]), pm(px[1]), pm(px[2]), a]);
        }
    }
    Image::from_rgba(w as u32, h as u32, rgba)
}

/// Body markup (a few HTML-like tags and entities) as plain text.
pub fn plain(markup: &str) -> String {
    let mut out = String::with_capacity(markup.len());
    let mut rest = markup;
    while let Some(i) = rest.find(['<', '&']) {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        if rest.starts_with('<') {
            let tag = rest[1..].trim_start_matches('/');
            let looks_like_tag = tag.starts_with(|c: char| c.is_ascii_alphabetic());
            if let (true, Some(end)) = (looks_like_tag, rest.find('>')) {
                let name: String = tag
                    .chars()
                    .take_while(char::is_ascii_alphanumeric)
                    .collect::<String>()
                    .to_ascii_lowercase();
                if name == "br" {
                    out.push('\n');
                } else if name == "img"
                    && let Some(alt) = attribute(&rest[..end], "alt")
                {
                    out.push_str(&alt);
                }
                rest = &rest[end + 1..];
                continue;
            }
            out.push('<');
            rest = &rest[1..];
            continue;
        }
        // An entity.
        let end = rest.find(';').filter(|&e| e <= 10);
        let decoded = end.and_then(|e| entity(&rest[1..e]));
        match (end, decoded) {
            (Some(e), Some(c)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out.trim().to_owned()
}

fn entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        n if n.starts_with("#x") || n.starts_with("#X") => {
            char::from_u32(u32::from_str_radix(&n[2..], 16).ok()?)?
        }
        n if n.starts_with('#') => char::from_u32(n[1..].parse().ok()?)?,
        _ => return None,
    })
}

/// `name="value"` (or single quotes) inside a tag.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let at = tag.find(&format!("{name}="))? + name.len() + 1;
    let rest = &tag[at..];
    let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let value = &rest[1..];
    Some(plain(&value[..value.find(quote)?]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_becomes_text() {
        assert_eq!(plain("<b>Hi</b> &amp; <i>bye</i>"), "Hi & bye");
        assert_eq!(plain("a<br/>b"), "a\nb");
        assert_eq!(plain("1 < 2 &unknown; &#65;&#x42;"), "1 < 2 &unknown; AB");
        assert_eq!(
            plain("<a href=\"https://x\">link</a> <img src=\"x\" alt=\"pic\"/>"),
            "link pic"
        );
    }

    #[test]
    fn raw_pictures_are_premultiplied() {
        let s = zbus::zvariant::StructureBuilder::new()
            .add_field(1i32)
            .add_field(1i32)
            .add_field(4i32)
            .add_field(true)
            .add_field(8i32)
            .add_field(4i32)
            .add_field(vec![255u8, 0, 0, 128])
            .build()
            .unwrap();
        let image = raw_image(&Value::Structure(s)).unwrap();
        assert_eq!((image.width(), image.height()), (1, 1));
    }

    #[test]
    fn bad_strides_are_refused() {
        // A stride shorter than a row, negative, or so big the offsets
        // would overflow: no picture, and no panic.
        for stride in [3i32, -1, i32::MIN, i32::MAX] {
            let s = zbus::zvariant::StructureBuilder::new()
                .add_field(2i32)
                .add_field(2i32)
                .add_field(stride)
                .add_field(false)
                .add_field(8i32)
                .add_field(3i32)
                .add_field(vec![0u8; 12])
                .build()
                .unwrap();
            assert!(raw_image(&Value::Structure(s)).is_none(), "stride {stride}");
        }
    }

    #[test]
    fn file_uris_are_decoded() {
        assert_eq!(percent_decode("/a%20b/c.png"), "/a b/c.png");
    }
}
