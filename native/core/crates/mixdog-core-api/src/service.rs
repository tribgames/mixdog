//! Domain services: every non-thread namespace of the method table (config, account, agent,
//! project, terminal, git, remote, …), registered by the composition root. A service that
//! streams to subscribers (`fs/watch`, `search/start`) is given a
//! [`crate::feed::ScopedFeeds`] at construction and answers the subscribing request with
//! [`Reply::Subscribe`] over the feed it created.

use std::future::Future;
use std::pin::Pin;

use async_trait::async_trait;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::call::CoreRequest;
use crate::call::Reply;
use crate::error::CoreError;
use crate::handle::RequestGuard;
use crate::ids::ConnectionId;
use crate::ids::Method;

#[async_trait]
pub trait DomainService: Send + Sync {
    /// The exact methods this service serves: requests for [`DomainService::call`], client
    /// notifications for [`DomainService::notify`]. The core routes by exact method name, so a
    /// method listed here must be in the protocol's method table and listed by no other service;
    /// a method nobody lists answers `capabilityUnavailable`.
    fn methods(&self) -> &'static [&'static str];

    /// Requests of this service's methods. Mutations carry `req.op` and their op record commits with
    /// the effect, in the scope owner's store (P §9.2).
    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError>;

    /// Called when the server accepts a request for one of this service's methods, before
    /// queueing or dispatch. Returning `Some((cancel, guard))` attaches a per-request child
    /// cancellation token (passed as `CoreRequest.ctx.cancel`) and a guard held until the
    /// request finishes or is dropped unrun.
    fn accept_request(
        &self,
        _method: Method,
        _params: Option<&Value>,
        _from: ConnectionId,
        _connection_cancel: &CancellationToken,
    ) -> Option<(CancellationToken, RequestGuard)> {
        None
    }

    /// Client notifications of this namespace (`terminal/input`, `process/input`,
    /// `client/activity`, `host/*` notifications). They take no admission slot and are never
    /// dropped: the input is always taken, and [`Admit::Pause`] tells the connection reader to
    /// stop reading that socket until the future resolves (P §7.3 TCP backpressure).
    fn notify(&self, method: Method, params: Value, from: ConnectionId) -> Admit;
}

/// Outcome of a client notification.
pub enum Admit {
    Accepted,
    /// The domain's bounded input buffer is full; resume reading when this resolves.
    Pause(Pin<Box<dyn Future<Output = ()> + Send>>),
}

impl std::fmt::Debug for Admit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Admit::Accepted => f.write_str("Accepted"),
            Admit::Pause(_) => f.write_str("Pause"),
        }
    }
}
