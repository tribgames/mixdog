//! The attached server links by connection id: one attempt to attach per id, shared by everyone who asks while it runs.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use mixdog_core_api::host::HostChannel;
use mixdog_rt::{CancellationToken, TaskClass};
use mixdog_ssh::connect_failure::ConnectError;
use mixdog_ssh::context::{AttemptContext, Platform, SshEnv};
use mixdog_ssh::session::Progress;
use tokio::sync::{broadcast, watch};
use tokio::task::{AbortHandle, JoinHandle};

use super::{ATTACH_CAPACITY, GRACE_ENV, LinkDialer, LinkSpec, LinkStores, OpenParts, ServerLink, SshDialer, closed_error, locked};
use crate::host_store::SshHostStore;
use crate::model_proxy_relay::LocalModelProxy;
use crate::port_forward_store::PortForwardStore;

/// This PC going to sleep or waking up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkPower {
    Suspend,
    Resume,
}

type Opened = Option<Result<Arc<ServerLink>, ConnectError>>;

/// Only the caller that started a new attachment owns its rollback token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkOpen {
    Reused,
    Owned(u64),
}

/// An attempt to attach, shared by everyone who asks for the same connection while it runs.
struct Flight {
    token: u64,
    result: watch::Receiver<Opened>,
    task: AbortHandle,
}

#[derive(Default)]
struct PoolState {
    /// In the order they attached.
    links: Vec<(u64, Arc<ServerLink>)>,
    opening: HashMap<String, Flight>,
    next_token: u64,
}

struct PoolInner {
    parts: OpenParts,
    state: Mutex<PoolState>,
}

/// The attached server links, keyed by connection id.
#[derive(Clone)]
pub struct LinkPool {
    inner: Arc<PoolInner>,
}

impl LinkPool {
    pub fn new(env: Arc<SshEnv>, stores: LinkStores, local_proxy: Arc<dyn LocalModelProxy>) -> Self {
        let platform = env.platform;
        let grace_env = env.env.get(GRACE_ENV).cloned();
        let dialer = Arc::new(SshDialer { env, payloads: stores.payloads });
        Self::with_dialer(dialer, platform, grace_env, stores.hosts, stores.port_forwards, local_proxy, stores.host)
    }

    pub(crate) fn with_dialer(
        dialer: Arc<dyn LinkDialer>,
        platform: Platform,
        grace_env: Option<String>,
        hosts: Arc<SshHostStore>,
        port_store: Arc<PortForwardStore>,
        local: Arc<dyn LocalModelProxy>,
        host: Arc<dyn HostChannel>,
    ) -> Self {
        let (attached, _) = broadcast::channel(ATTACH_CAPACITY);
        let parts = OpenParts { dialer, local, host, hosts, port_store, platform, grace_env, attached };
        Self { inner: Arc::new(PoolInner { parts, state: Mutex::new(PoolState::default()) }) }
    }

    /// The connection ids whose link attached (the first time or again): the sections of a server window follow them.
    pub fn on_attach(&self) -> broadcast::Receiver<String> {
        self.inner.parts.attached.subscribe()
    }

    pub fn get(&self, id: &str) -> Option<Arc<ServerLink>> {
        locked(&self.inner.state).links.iter().find(|(_, link)| link.id == id).map(|(_, link)| link.clone())
    }

    pub fn list(&self) -> Vec<Arc<ServerLink>> {
        locked(&self.inner.state).links.iter().map(|(_, link)| link.clone()).collect()
    }

    /// Connects (bootstrap, tunnel, attach) when needed. One attempt runs per id, shared by everyone who asks while it runs; a
    /// link that is attached is returned as it is, and a stopped one is opened again behind the same id inside this caller's
    /// context.
    pub async fn open(&self, spec: LinkSpec, context: AttemptContext, progress: Option<Progress>) -> Result<Arc<ServerLink>, ConnectError> {
        self.open_scoped(spec, context, progress, None).await.map(|(link, _)| link)
    }

    pub(crate) async fn open_scoped(
        &self,
        spec: LinkSpec,
        context: AttemptContext,
        progress: Option<Progress>,
        cancel: Option<&CancellationToken>,
    ) -> Result<(Arc<ServerLink>, LinkOpen), ConnectError> {
        loop {
            if cancel.is_some_and(CancellationToken::is_cancelled) {
                return Err(closed_error(&spec.name));
            }
            let existing = locked(&self.inner.state).links.iter().find(|(_, link)| link.id == spec.id).cloned();
            let Some((token, link)) = existing else { break };
            if !link.stopped() {
                return Ok((link, LinkOpen::Reused));
            }
            if !link.client_ended() {
                link.reconnect(context).await?;
                return Ok((link, LinkOpen::Reused));
            }
            // The client of a link that was refused for its version cannot attach again: a new link takes its place.
            self.remove(&spec.id, Some(token)).await;
        }
        let name = spec.name.clone();
        let id = spec.id.clone();
        let (result, ownership) = {
            let mut state = locked(&self.inner.state);
            if let Some((_, link)) = state.links.iter().find(|(_, link)| link.id == spec.id) {
                return Ok((link.clone(), LinkOpen::Reused));
            }
            if cancel.is_some_and(CancellationToken::is_cancelled) {
                return Err(closed_error(&name));
            }
            let joined = state.opening.get(&spec.id).map(|flight| flight.result.clone());
            match joined {
                Some(result) => (result, LinkOpen::Reused),
                None => {
                    state.next_token += 1;
                    let token = state.next_token;
                    let (tx, rx) = watch::channel(None);
                    let id = spec.id.clone();
                    let pool = self.clone();
                    // The attempt is registered before it can finish (it takes this lock to settle).
                    let task = mixdog_rt::spawn("link-open", TaskClass::Control, async move {
                        let opened = pool.attach(spec, context, progress, token).await;
                        tx.send_replace(Some(opened));
                    });
                    state.opening.insert(id, Flight { token, result: rx.clone(), task: task.abort_handle() });
                    (rx, LinkOpen::Owned(token))
                }
            }
        };
        self.await_flight(result, ownership, &id, &name, cancel).await
    }

    /// Waits for the shared attempt; a cancel gives up the wait and, for the caller that started it, rolls the attempt back.
    async fn await_flight(
        &self,
        mut result: watch::Receiver<Opened>,
        ownership: LinkOpen,
        id: &str,
        name: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<(Arc<ServerLink>, LinkOpen), ConnectError> {
        let wait = async {
            match result.wait_for(Option::is_some).await {
                Ok(opened) => opened.clone().unwrap_or_else(|| Err(closed_error(name))),
                Err(_) => Err(closed_error(name)),
            }
        };
        let opened = if let Some(cancel) = cancel {
            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    if let LinkOpen::Owned(token) = ownership {
                        self.remove(id, Some(token)).await;
                    }
                    return Err(closed_error(name));
                }
                opened = wait => opened,
            }
        } else {
            wait.await
        };
        opened.map(|link| (link, ownership))
    }

    pub(crate) async fn rollback(&self, id: &str, token: u64) {
        self.remove(id, Some(token)).await;
    }

    /// Retire precisely the link associated with a window, not a newer generation with the same id.
    pub(crate) async fn close_identity(&self, id: &str, identity: usize) {
        let token =
            locked(&self.inner.state).links.iter().find_map(|(token, link)| (link.id == id && Arc::as_ptr(link) as usize == identity).then_some(*token));
        if let Some(token) = token {
            self.remove(id, Some(token)).await;
        }
    }

    /// The attempt itself: a link that attached after its connection was closed meanwhile is closed again.
    async fn attach(&self, spec: LinkSpec, context: AttemptContext, progress: Option<Progress>, token: u64) -> Result<Arc<ServerLink>, ConnectError> {
        let name = spec.name.clone();
        let id = spec.id.clone();
        let opened = ServerLink::open(&self.inner.parts, spec, context, progress).await;
        let current = {
            let mut state = locked(&self.inner.state);
            let current = state.opening.get(&id).is_some_and(|flight| flight.token == token);
            if current {
                state.opening.remove(&id);
                if let Ok(link) = &opened {
                    state.links.push((token, link.clone()));
                }
            }
            current
        };
        match opened {
            Ok(link) if !current => {
                link.close().await;
                Err(closed_error(&name))
            }
            other => other,
        }
    }

    async fn remove(&self, id: &str, token: Option<u64>) -> Option<Arc<ServerLink>> {
        let (link, flight) = {
            let mut state = locked(&self.inner.state);
            let at = state.links.iter().position(|(held, link)| link.id == id && token.is_none_or(|token| token == *held));
            let flight =
                if state.opening.get(id).is_some_and(|flight| token.is_none_or(|token| token == flight.token)) { state.opening.remove(id) } else { None };
            (at.map(|at| state.links.remove(at).1), flight)
        };
        if let Some(flight) = flight {
            flight.task.abort();
        }
        if let Some(link) = &link {
            link.close().await;
        }
        link
    }

    /// Detaches: the tunnel and forwards close, the server's daemon keeps running; an attempt in flight is cancelled.
    pub async fn close(&self, id: &str) {
        self.remove(id, None).await;
    }

    pub async fn close_all(&self) {
        let ids: Vec<String> = {
            let state = locked(&self.inner.state);
            state.links.iter().map(|(_, link)| link.id.clone()).chain(state.opening.keys().cloned()).collect()
        };
        for id in ids {
            self.remove(&id, None).await;
        }
    }

    /// This PC goes to sleep or wakes up: every link pauses, or is probed before anything is touched.
    pub async fn power(&self, event: LinkPower) {
        let links = self.list();
        match event {
            LinkPower::Suspend => links.iter().for_each(|link| link.suspend()),
            LinkPower::Resume => {
                let wakes: Vec<JoinHandle<()>> =
                    links.into_iter().map(|link| mixdog_rt::spawn("link-resume", TaskClass::Control, async move { link.resume().await })).collect();
                for wake in wakes {
                    let _ = wake.await;
                }
            }
        }
    }
}
