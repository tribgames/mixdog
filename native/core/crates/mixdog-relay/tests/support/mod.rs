#![allow(dead_code, reason = "each suite uses its own part of the support")]

use std::net::Ipv4Addr;
use std::sync::mpsc;
use std::time::Duration;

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
