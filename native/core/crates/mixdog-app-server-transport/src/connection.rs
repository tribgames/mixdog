//! What a transport hands the server for each accepted connection (P §2.3).

use std::future::Future;
use std::sync::Arc;

use bytes::Bytes;
use mixdog_app_protocol::JsonRpcMessage;
use mixdog_core_api::HostMediaSink;
use mixdog_core_api::ids::ConnectionId;
use mixdog_protocol::Origin;
use tokio::sync::mpsc;

use crate::writer::ConnectionWriter;

/// Where a connection came from, known from the listener or relay channel that accepted it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionOrigin {
    /// The loopback listener (desktop, TUI, CLI on this machine).
    Loopback,
    /// The listener an SSH port forward targets.
    SshTunnel,
    /// One paired phone's relay channel.
    Relay { peer_id: String },
    /// A client in this process (headless `mixdogd exec`). It holds the local user's authority,
    /// so the method table scopes it as `Origin::Local`: the protocol has no separate origin.
    InProcess,
    /// One desktop window's socket: it named itself with `Mixdog-Window` on the loopback
    /// listener, or on the one an SSH port forward targets (`tunnel`). It keeps the rights of
    /// the listener it came through, so the method table scopes it as `Local` or `Ssh`.
    Window { window_id: String, tunnel: bool, role: WindowRole },
}

/// What a window's socket is for, from `Mixdog-Window-Role`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowRole {
    /// The window's own main connection (no role header means this).
    Main,
    /// A socket the window keeps for the server connection `connection_id`.
    Server { connection_id: String },
}

impl ConnectionOrigin {
    /// The window id of a [`Self::Window`] connection.
    pub fn window_id(&self) -> Option<&str> {
        match self {
            Self::Window { window_id, .. } => Some(window_id),
            _ => None,
        }
    }

    /// The role of a [`Self::Window`] connection.
    pub fn window_role(&self) -> Option<&WindowRole> {
        match self {
            Self::Window { role, .. } => Some(role),
            _ => None,
        }
    }

    /// The origin the method table scopes calls by.
    pub fn origin(&self) -> Origin {
        match self {
            Self::Loopback | Self::InProcess => Origin::Local,
            Self::SshTunnel | Self::Window { tunnel: true, .. } => Origin::Ssh,
            Self::Window { tunnel: false, .. } => Origin::Local,
            Self::Relay { .. } => Origin::Relay,
        }
    }
}

/// One inbound frame in its place of arrival.
pub enum Arrived {
    Message(JsonRpcMessage),
    Media(MediaFrame),
}

/// A validated media frame (X17) and where it goes. A reader that holds back the messages before it holds it back with them: what the
/// host said of a picture is handled before the picture.
pub struct MediaFrame {
    pub from: ConnectionId,
    pub sink: Arc<dyn HostMediaSink>,
    pub frame: Bytes,
}

impl MediaFrame {
    pub fn deliver(self) {
        self.sink.frame(self.from, self.frame);
    }
}

/// Decoded inbound requests, notifications and media frames of one connection, in arrival order.
///
/// The reader stops reading the socket while this queue is full, so a connection whose
/// processing falls behind slows only its own peer. [`Self::recv`] answers `None` once the
/// connection is closed. Dropping it closes the connection with 1000.
pub struct InboundFrames {
    rx: mpsc::Receiver<Arrived>,
    writer: ConnectionWriter,
}

impl InboundFrames {
    pub(crate) fn new(rx: mpsc::Receiver<Arrived>, writer: ConnectionWriter) -> Self {
        Self { rx, writer }
    }

    pub async fn next(&mut self) -> Option<Arrived> {
        self.rx.recv().await
    }

    /// The next message, for a reader that handles each before it asks for another: the media frames before it are delivered.
    pub async fn recv(&mut self) -> Option<JsonRpcMessage> {
        loop {
            match self.next().await? {
                Arrived::Message(message) => return Some(message),
                Arrived::Media(media) => media.deliver(),
            }
        }
    }
}

impl Drop for InboundFrames {
    fn drop(&mut self) {
        self.writer.close(mixdog_app_protocol::limits::CloseCode::Normal);
    }
}

pub struct AcceptedConnection {
    pub id: ConnectionId,
    pub origin: ConnectionOrigin,
    /// The paired credential authenticated by the in-process relay bridge. SSH routing headers
    /// may narrow the origin to Relay, but do not carry this identity.
    pub authenticated_relay_credential: Option<String>,
    pub inbound: InboundFrames,
    pub sink: ConnectionWriter,
}

/// A source of authenticated connections.
pub trait Transport: Send + 'static {
    /// The next authenticated connection; `None` when the listener is closed (drain).
    fn accept(&mut self) -> impl Future<Output = Option<AcceptedConnection>> + Send;
}
