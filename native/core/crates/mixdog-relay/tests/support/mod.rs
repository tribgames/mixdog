#![allow(dead_code, reason = "each suite uses its own part of the support")]

use std::net::Ipv4Addr;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use bytes::Bytes;
use mixdog_relay::legs::hub::LegSocket;
use mixdog_relay::ws::FlushCallback;
use mixdog_rt::time::sleep;
use tokio::net::{TcpListener, TcpStream};

/// Waits for `condition` with no limit of its own: nextest ends a test that hangs, and shows what it waited for.
pub async fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
    if condition() {
        return;
    }
    eprintln!("waiting for: {what}");
    while !condition() {
        sleep(Duration::from_millis(10)).await;
    }
}

/// Stops the clock of the test's current-thread runtime until the returned sender is dropped: it moves only by
/// `tokio::time::advance`. A paused clock moves by itself whenever the runtime waits on a socket, except while a blocking task runs.
#[must_use]
#[allow(clippy::disallowed_methods, reason = "a live blocking task is tokio's one hold on a paused clock's auto-advance")]
pub fn hold_clock() -> mpsc::Sender<()> {
    tokio::time::pause();
    let (release, held) = mpsc::channel::<()>();
    drop(tokio::task::spawn_blocking(move || held.recv()));
    release
}

/// True when `0.0.0.0:port`, the address the relay binds, could be bound at this moment, or a loopback connection to it failed.
/// False means that something answers there, which may be another process that took the freed port. The bind comes first:
/// Windows takes 2 s to refuse a connection to a closed port.
pub async fn nothing_listens_on(port: u16) -> bool {
    TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await.is_ok() || TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.is_err()
}

/// An open leg socket that records the text frames it is sent.
pub struct Fake {
    sent: Mutex<Vec<String>>,
}

impl Fake {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { sent: Mutex::new(Vec::new()) })
    }

    pub fn lock(&self) -> MutexGuard<'_, Vec<String>> {
        self.sent.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl LegSocket for Fake {
    fn is_open(&self) -> bool {
        true
    }

    fn buffered_amount(&self) -> usize {
        0
    }

    fn send_text(&self, text: Bytes, on_flushed: Option<FlushCallback>) {
        self.lock().push(String::from_utf8_lossy(&text).into_owned());
        if let Some(callback) = on_flushed {
            callback(Ok(()));
        }
    }

    fn send_binary(&self, _data: Bytes, on_flushed: Option<FlushCallback>) {
        if let Some(callback) = on_flushed {
            callback(Ok(()));
        }
    }

    fn ping(&self) {}

    fn close(&self, _code: u16, _reason: &[u8]) {}

    fn terminate(&self) {}

    fn hold_uplink(&self, _hold: bool) {}

    fn read_held(&self) -> bool {
        false
    }
}

/// The text of a chunked response body.
pub fn dechunk(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some((size, tail)) = rest.split_once("\r\n") {
        let Ok(size) = usize::from_str_radix(size.split(';').next().unwrap_or("").trim(), 16) else { break };
        if size == 0 || tail.len() < size {
            break;
        }
        out.push_str(&tail[..size]);
        rest = tail[size..].strip_prefix("\r\n").unwrap_or("");
    }
    out
}
