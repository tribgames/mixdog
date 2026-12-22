//! The in-process dialer (SPEC R25): when the target is this PC's own core, a phone's channel is
//! one relay connection (`ConnectionOrigin::Relay { peer_id }`) in the core's connection table,
//! and no socket is involved. The server's own heartbeat pings it at relay level; the relay
//! server's sweep owns a silent phone, so the bridge answers the ping while the connection lives,
//! and says it is alive on its own while it reads nothing (`Upstream::keep_alive`); meanwhile the connection's writer tells it
//! the connection's end apart from what it still holds (`Upstream::end_signal`).

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_app_server_transport::relay::{RelayEndpoint, RelayOut, open_relay};
use mixdog_app_server_transport::{AcceptedConnection, ConnectionHub, ConnectionWriter};
use tokio_util::sync::CancellationToken;

use super::{AwayCore, DialError, Dialer, Frame, UpEvent, Upstream};
use crate::registry::DeviceRegistry;

/// Hands an accepted connection to the server that drives it.
pub type Accept = Arc<dyn Fn(AcceptedConnection) + Send + Sync>;

pub struct LocalDialer {
    hub: ConnectionHub,
    accept: Accept,
    /// Told of each connection this dialer opens, before the server drives it: the one place a
    /// relay connection is born, so the registry knows it before its first frame.
    devices: Arc<DeviceRegistry>,
}

impl LocalDialer {
    pub fn new(hub: ConnectionHub, accept: Accept, devices: Arc<DeviceRegistry>) -> Self {
        Self { hub, accept, devices }
    }
}

pub struct LocalUpstream {
    /// `None` once closed: dropping the endpoint ends the connection as a peer close.
    endpoint: Option<RelayEndpoint>,
}

#[async_trait]
impl Dialer for LocalDialer {
    async fn dial(&self, peer_id: &str) -> Result<Box<dyn Upstream>, DialError> {
        let (accepted, endpoint) = open_relay(&self.hub, peer_id.to_owned()).map_err(|_| DialError)?;
        self.devices.connect_relay(accepted.id.0, peer_id);
        (self.accept)(accepted);
        Ok(Box::new(LocalUpstream { endpoint: Some(endpoint) }))
    }

    async fn dial_open(&self, peer_id: &str, generation: u64) -> Result<Box<dyn Upstream>, DialError> {
        let (mut accepted, endpoint) = open_relay(&self.hub, peer_id.to_owned()).map_err(|_| DialError)?;
        self.devices.connect_relay_in(accepted.id.0, peer_id, generation);
        accepted.authenticated_relay_credential =
            self.devices.describe(accepted.id.0).map(|device| device.credential).filter(|credential| !credential.is_empty());
        (self.accept)(accepted);
        Ok(Box::new(LocalUpstream { endpoint: Some(endpoint) }))
    }
}

#[async_trait]
impl Upstream for LocalUpstream {
    /// The relay connection carries JSON-RPC text only; a binary frame ends it, as a binary frame
    /// does on any other transport of the core.
    async fn send(&mut self, frame: Frame) -> Result<(), DialError> {
        match (frame, self.endpoint.as_ref()) {
            (Frame::Text(text), Some(endpoint)) => endpoint.send_text(text).await.map_err(|_| DialError),
            _ => Err(DialError),
        }
    }

    async fn recv(&mut self) -> Option<UpEvent> {
        loop {
            match self.endpoint.as_mut()?.recv().await? {
                RelayOut::Text(bytes) => {
                    return Some(UpEvent::Frame(Frame::Text(String::from_utf8_lossy(&bytes).into_owned())));
                }
                RelayOut::Ping => {
                    self.endpoint.as_ref()?.send_activity().await.ok()?;
                }
                RelayOut::Close(code) => return Some(UpEvent::Closed { code: code.code(), reason: code.reason().to_owned() }),
            }
        }
    }

    async fn close(&mut self, _code: u16) {
        self.endpoint = None;
    }

    async fn keep_alive(&mut self) -> Result<(), DialError> {
        self.endpoint.as_ref().ok_or(DialError)?.send_activity().await.map_err(|_| DialError)
    }

    /// The connection's writer, cancelled as soon as the connection starts closing for any reason, ahead of what it still writes.
    fn end_signal(&self) -> Option<CancellationToken> {
        self.endpoint.as_ref().map(|endpoint| endpoint.connection().closed())
    }

    fn away_core(&self) -> Option<Arc<dyn AwayCore>> {
        Some(Arc::new(self.endpoint.as_ref()?.connection().clone()))
    }
}

impl AwayCore for ConnectionWriter {
    fn set_away(&self, away: bool) {
        Self::set_away(self, away);
    }

    fn waiting_bytes(&self) -> u64 {
        Self::waiting_bytes(self) as u64
    }
}
