//! TCP connections with `SO_KEEPALIVE` set before the first request byte.

use std::io;
use std::net::SocketAddr;

use mixdog_core_api::domain::keepalive::TcpKeepalive;
use socket2::SockRef;
use tokio::net::TcpSocket;
use tokio::net::TcpStream;

fn options(keepalive: &TcpKeepalive) -> socket2::TcpKeepalive {
    socket2::TcpKeepalive::new().with_time(keepalive.idle).with_interval(keepalive.interval).with_retries(keepalive.count)
}

/// Connects to `addr` with the keepalive schedule applied to the socket
/// before the SYN is sent. A failed connect ends by the OS SYN retry
/// schedule; there is no application connect timer.
pub async fn connect(addr: SocketAddr, keepalive: &TcpKeepalive) -> io::Result<TcpStream> {
    let socket = if addr.is_ipv4() { TcpSocket::new_v4()? } else { TcpSocket::new_v6()? };
    SockRef::from(&socket).set_tcp_keepalive(&options(keepalive))?;
    let stream = socket.connect(addr).await?;
    stream.set_nodelay(true)?;
    Ok(stream)
}

/// Applies the schedule to an already accepted or connected stream.
pub fn apply(stream: &TcpStream, keepalive: &TcpKeepalive) -> io::Result<()> {
    SockRef::from(stream).set_tcp_keepalive(&options(keepalive))
}

/// Whether the OS reports `SO_KEEPALIVE` on for `stream` (the idle and
/// interval getters do not exist on every platform).
pub fn is_enabled(stream: &TcpStream) -> io::Result<bool> {
    SockRef::from(stream).keepalive()
}

/// A name lookup that gave no address: `definite` when the resolver answered that the name does not exist (so until the
/// name or the network settings change), otherwise no answer came, which may pass by itself.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Unresolved {
    pub definite: bool,
}

/// The addresses `host` resolves to for `port`, through the system resolver (`tokio::net::lookup_host`). An empty list is
/// the resolver's answer that the name has no address. A lookup that fails states no definite answer on any OS: Linux
/// and macOS report no resolver code through std, and Winsock's `WSAHOST_NOT_FOUND` is also what an offline PC gets.
pub async fn lookup(host: &str, port: u16) -> Result<Vec<SocketAddr>, Unresolved> {
    tokio::net::lookup_host((host, port)).await.map(|addrs| addrs.collect()).map_err(|_| Unresolved { definite: false })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression: a lookup that fails is not a definite answer (an offline PC fails the same way), so it is never told
    /// as the user's to fix.
    #[tokio::test]
    async fn a_failed_lookup_states_no_definite_answer() {
        assert_eq!(lookup("bad\0name", 443).await, Err(Unresolved { definite: false }));
    }

    /// A literal address is its own answer, with no resolver asked.
    #[tokio::test]
    async fn a_literal_address_resolves_to_itself() {
        assert_eq!(lookup("127.0.0.1", 9).await, Ok(vec!["127.0.0.1:9".parse().unwrap()]));
        assert_eq!(lookup("::1", 9).await, Ok(vec!["[::1]:9".parse().unwrap()]));
    }
}
