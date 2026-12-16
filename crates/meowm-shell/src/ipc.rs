//! Talking to meowm: one connection subscribed to events (read on a
//! thread, handed to the event loop), one for actions (written on another
//! thread, so a click never waits on the compositor).

use std::{sync::mpsc, thread};

use meowm_ipc::{Action, EventKind, Request, client::Connection};
use smithay_client_toolkit::reexports::calloop::channel::{self, Channel};
use tracing::warn;

pub enum FromMeowm {
    Event(meowm_ipc::Event),
    /// The connection is gone: meowm quit or restarts.
    Lost(String),
}

/// Subscribes to everything the bar shows.
pub fn subscribe() -> std::io::Result<Channel<FromMeowm>> {
    let mut conn = Connection::connect()?;
    if let Err(e) = conn.send(&Request::Subscribe(EventKind::ALL.to_vec()))? {
        // An older meowm (still running after an update) doesn't know the
        // newer kinds: the bar works without them.
        warn!("meowm refused some events ({e}); without the launcher and notification keys");
        if let Err(e) = conn.send(&Request::Subscribe(EventKind::STATE.to_vec()))? {
            return Err(std::io::Error::other(e));
        }
    }
    let (tx, rx) = channel::channel();
    thread::Builder::new()
        .name("ipc-events".into())
        .spawn(move || {
            loop {
                match conn.next_event() {
                    Ok(event) => {
                        if tx.send(FromMeowm::Event(event)).is_err() {
                            return;
                        }
                    }
                    Err(err) => {
                        let _ = tx.send(FromMeowm::Lost(err.to_string()));
                        return;
                    }
                }
            }
        })?;
    Ok(rx)
}

/// Runs actions in order, on their own connection.
pub fn actions() -> std::io::Result<mpsc::Sender<Vec<Action>>> {
    let mut conn = Connection::connect()?;
    let (tx, rx) = mpsc::channel::<Vec<Action>>();
    thread::Builder::new()
        .name("ipc-actions".into())
        .spawn(move || {
            for batch in rx {
                for action in batch {
                    match conn.send(&Request::Action(action.clone())) {
                        Ok(Ok(_)) => {}
                        Ok(Err(e)) => warn!("`{action}` failed: {e}"),
                        Err(e) => {
                            warn!("lost the connection to meowm: {e}");
                            return;
                        }
                    }
                }
            }
        })?;
    Ok(tx)
}
