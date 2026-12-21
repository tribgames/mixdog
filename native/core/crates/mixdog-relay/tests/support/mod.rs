#![allow(dead_code, reason = "each suite uses its own part of the support")]

use std::net::Ipv4Addr;
use std::time::Duration;

use mixdog_rt::time::{Instant, sleep};
use tokio::net::{TcpListener, TcpStream};

pub async fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        sleep(Duration::from_millis(10)).await;
    }
}

/// True when `0.0.0.0:port`, the address the relay binds, could be bound at this moment, or a loopback connection to it failed.
/// False means that something answers there, which may be another process that took the freed port. The bind comes first:
/// Windows takes 2 s to refuse a connection to a closed port.
pub async fn nothing_listens_on(port: u16) -> bool {
    TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await.is_ok() || TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.is_err()
}
