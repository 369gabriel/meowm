//! Picking a folder with the desktop portal's file chooser
//! (`org.freedesktop.portal.FileChooser`); its backend (GTK, GNOME, KDE...)
//! draws the dialog as an ordinary window.

use std::{
    collections::HashMap,
    os::unix::ffi::OsStringExt,
    path::PathBuf,
    sync::atomic::{AtomicU32, Ordering},
};

use futures_lite::StreamExt;
use zbus::{
    Connection, MatchRule, MessageStream,
    message::Type as MessageType,
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};

const DESKTOP: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";

/// Asks for a folder; `None` if the dialog was cancelled.
pub async fn pick_folder(conn: &Connection, title: &str) -> Result<Option<PathBuf>, String> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let token = format!("meowm{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let sender = conn
        .unique_name()
        .ok_or("no name on the session bus")?
        .trim_start_matches(':')
        .replace('.', "_");
    // The answer comes as a signal on a request object whose path is known
    // before asking: listen first, so it can't be missed.
    let expected = format!("{PATH}/request/{sender}/{token}");
    let mut responses = responses(conn, &expected).await?;

    let options: HashMap<&str, Value> = HashMap::from([
        ("handle_token", Value::from(token.as_str())),
        ("directory", Value::from(true)),
        ("accept_label", Value::from("Add")),
    ]);
    let reply = conn
        .call_method(
            Some(DESKTOP),
            PATH,
            Some("org.freedesktop.portal.FileChooser"),
            "OpenFile",
            &("", title, options),
        )
        .await
        .map_err(|e| format!("no folder picker (is xdg-desktop-portal running?): {e}"))?;
    let handle: OwnedObjectPath = reply.body().deserialize().map_err(|e| e.to_string())?;
    // Portals older than 0.9 choose the path themselves.
    if handle.as_str() != expected {
        responses = self::responses(conn, handle.as_str()).await?;
    }

    let message = responses
        .next()
        .await
        .ok_or("the folder picker went away")?
        .map_err(|e| e.to_string())?;
    let (code, results): (u32, HashMap<String, OwnedValue>) =
        message.body().deserialize().map_err(|e| e.to_string())?;
    // 1: cancelled; 2: closed some other way.
    if code != 0 {
        return Ok(None);
    }
    let uris: Vec<String> = results
        .get("uris")
        .and_then(|v| v.try_clone().ok())
        .and_then(|v| Vec::<String>::try_from(v).ok())
        .unwrap_or_default();
    Ok(uris.first().and_then(|u| file_path(u)))
}

async fn responses(conn: &Connection, path: &str) -> Result<MessageStream, String> {
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface("org.freedesktop.portal.Request")
        .and_then(|b| b.member("Response"))
        .and_then(|b| b.path(path.to_owned()))
        .map_err(|e| e.to_string())?
        .build();
    MessageStream::for_match_rule(rule, conn, Some(4))
        .await
        .map_err(|e| e.to_string())
}

/// The path in a `file://` URI, `%XX` decoded.
fn file_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    // An empty or `localhost` host; another machine's files aren't ours.
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        match (bytes[i], bytes.get(i + 1), bytes.get(i + 2)) {
            (b'%', Some(&h), Some(&l)) if hex(h).is_some() && hex(l).is_some() => {
                out.push((hex(h)? * 16 + hex(l)?) as u8);
                i += 3;
            }
            (b, _, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uris_to_paths() {
        assert_eq!(
            file_path("file:///home/me/My%20Art/caf%C3%A9"),
            Some(PathBuf::from("/home/me/My Art/café"))
        );
        assert_eq!(
            file_path("file://localhost/srv/pics"),
            Some(PathBuf::from("/srv/pics"))
        );
        // A stray % stays as it is.
        assert_eq!(file_path("file:///a/100%"), Some(PathBuf::from("/a/100%")));
        assert_eq!(file_path("file://otherhost/x"), None);
        assert_eq!(file_path("https://example.com/x"), None);
    }
}
