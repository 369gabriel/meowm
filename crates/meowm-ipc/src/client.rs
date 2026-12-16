//! A minimal blocking client.

use std::{
    env,
    io::{self, BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
};

use crate::{Event, Request, Response};

/// The socket of the meowm instance this process runs under:
/// `$MEOWM_SOCKET`, or the one named after `$WAYLAND_DISPLAY`.
pub fn socket_path() -> Option<PathBuf> {
    if let Some(path) = env::var_os("MEOWM_SOCKET").filter(|p| !p.is_empty()) {
        return Some(path.into());
    }
    let runtime = env::var_os("XDG_RUNTIME_DIR")?;
    let display = env::var("WAYLAND_DISPLAY").ok()?;
    Some(PathBuf::from(runtime).join(socket_name(&display)))
}

/// The socket's file name for a Wayland display name.
pub fn socket_name(wayland_display: &str) -> String {
    format!("meowm.{wayland_display}.sock")
}

pub struct Connection {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Connection {
    pub fn connect() -> io::Result<Self> {
        let path = socket_path().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "neither MEOWM_SOCKET nor WAYLAND_DISPLAY is set",
            )
        })?;
        let stream = UnixStream::connect(&path)
            .map_err(|err| io::Error::new(err.kind(), format!("{}: {err}", path.display())))?;
        Ok(Self {
            reader: BufReader::new(stream.try_clone()?),
            writer: stream,
        })
    }

    /// Sends a request and waits for its response.
    pub fn send(&mut self, request: &Request) -> io::Result<Response> {
        let mut line = serde_json::to_string(request).map_err(io::Error::other)?;
        line.push('\n');
        self.writer.write_all(line.as_bytes())?;
        self.read_line()
    }

    /// The next event, after [`Request::Subscribe`].
    pub fn next_event(&mut self) -> io::Result<Event> {
        self.read_line()
    }

    /// The next line, raw.
    pub fn next_line(&mut self) -> io::Result<String> {
        let mut line = String::new();
        if self.reader.read_line(&mut line)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(line)
    }

    fn read_line<T: serde::de::DeserializeOwned>(&mut self) -> io::Result<T> {
        let line = self.next_line()?;
        serde_json::from_str(&line).map_err(io::Error::other)
    }
}
