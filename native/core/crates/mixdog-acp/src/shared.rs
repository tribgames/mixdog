//! One process of an agent that serves every session of its preset ([`ProcessScope::Shared`]): started when the first
//! session needs it, kept while a session runs on it or is being opened on it, and closed once none does. The agent
//! tells its sessions apart by their ids, and so does this client: what the agent sends of a session reaches that
//! session alone, and each session keeps its own tool server, folder and settings.
//!
//! A server that advertises no `session/close` keeps what it holds for each session that leaves it until it exits. From the
//! first such leave it takes no new session: it serves the sessions it has until the last of them leaves, and exits then,
//! while the sessions after go to the next server it left its place to.
//!
//! [`ProcessScope::Shared`]: crate::preset::ProcessScope::Shared

use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::Weak;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use mixdog_core_api::domain::common::AbsPath;
use mixdog_protocol::ThreadId;
use mixdog_rt::TaskClass;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::agents::Agents;
use crate::agents::lock;
use crate::connection::Connection;
use crate::connection::Fault;
use crate::connection::Incoming;
use crate::connection::RpcError;
use crate::connection::Temp;
use crate::connection::remove_folder;
use crate::files::TextFiles;
use crate::files::read_text_file_with;
use crate::preset::AgentPreset;
use crate::session::AgentSession;
use crate::session::Program;
use crate::session::Routed;
use crate::session::close_session;
use crate::session::initialize_with;
use crate::session::launch;
use crate::session::not_offered;
use crate::session::offered;
use crate::session::unheld;

/// How long a server is given to end after its input ended: it ends the process it keeps for each session first.
pub(crate) fn grace(harnesses: usize) -> Duration {
    Duration::from_secs((2 + harnesses as u64).clamp(5, 12))
}

/// Numbers the temporary folders of this daemon's server starts.
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// What the agents hold of a preset's shared server.
pub(crate) enum SharedSlot {
    /// Being started: every open that needs the server meanwhile waits for this one start on `tell`, which `stop` ends
    /// gracefully. A start no open waits for any more is stopped.
    Starting {
        id: u64,
        tell: watch::Sender<Option<Started>>,
        stop: CancellationToken,
    },
    Running(Arc<SharedServer>),
}

/// The start `id` of `preset`'s server, held by its task: a task that ends without telling its outcome (it panicked) takes
/// the start out of the servers, which ends its outcome's channel, so the opens that wait for it are told it ended.
struct StartSlot {
    agents: Arc<Agents>,
    preset: String,
    id: u64,
}

impl Drop for StartSlot {
    fn drop(&mut self) {
        let mut shared = lock(&self.agents.shared);
        if matches!(shared.get(&self.preset), Some(SharedSlot::Starting { id, .. }) if *id == self.id) {
            shared.remove(&self.preset);
        }
    }
}

/// Maximum abandoned session ids retained per shared server while sibling sessions keep it alive.
const MAX_ABANDONED: usize = 256;

struct AbandonedSessions {
    ids: HashSet<String>,
    order: VecDeque<String>,
    limit: usize,
}

impl Default for AbandonedSessions {
    fn default() -> Self {
        Self::with_limit(MAX_ABANDONED)
    }
}

impl AbandonedSessions {
    fn with_limit(limit: usize) -> Self {
        Self { ids: HashSet::new(), order: VecDeque::new(), limit }
    }

    fn insert(&mut self, session_id: &str) {
        if self.limit == 0 || self.ids.contains(session_id) {
            return;
        }
        while self.order.len() >= self.limit {
            if let Some(oldest) = self.order.pop_front() {
                self.ids.remove(&oldest);
            }
        }
        let owned = session_id.to_owned();
        self.order.push_back(owned.clone());
        self.ids.insert(owned);
    }

    fn contains(&self, session_id: &str) -> bool {
        self.ids.contains(session_id)
    }

    fn clear(&mut self) {
        self.ids.clear();
        self.order.clear();
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.ids.len()
    }
}

/// How a server's start ended.
#[derive(Clone)]
pub(crate) enum Started {
    Up(Arc<SharedServer>),
    Failed(Fault),
    /// Its stop came first, and it exited: an open that waited for it goes round.
    Stopped,
}

#[derive(Default)]
struct State {
    /// The sessions it serves, by the agent's id of each.
    sessions: HashMap<String, Weak<AgentSession>>,
    /// The prompts it has not answered yet, each with the id of its session.
    prompts: HashMap<u64, String>,
    /// Session ids detached while a prompt or cancel of theirs was still open: this server never resumes them.
    unclosed: HashSet<String>,
    /// The leases on it: opens of a session under way, and holds of it for one.
    opening: usize,
    /// The opens' requests (`session/new`, `session/resume`, `session/load`) by id, each with the session a reopen names,
    /// until the open takes the answer: the answer to one whose open left first arrives as a response, and what it opened
    /// all the same is closed.
    asked: HashMap<u64, Option<String>>,
    /// Active turn/RPC uses of sessions on this server (e.g. handover, `select_model`, prompt turn).
    active_uses: usize,
    /// The threads that had it started ahead of the sessions their sub-agents open: it serves none yet and stays.
    ahead: usize,
    /// The sessions it opened or reopened.
    opened: usize,
    /// A session left it that it could not release: it advertises no `session/close`, the protocol's one release of a
    /// session, so what it keeps for that session stays until it exits. It takes no session from here and exits once the
    /// last session it serves has left; the sessions after go to a new server.
    leaked: bool,
    /// Session ids left behind after a stuck cancel or interrupted setup, never to be reopened on this server.
    abandoned: AbandonedSessions,
    /// It takes no more sessions: it is being closed, or it has exited.
    retired: bool,
    /// What it sent of a session it does not serve while an open is under way, in order: the session being opened
    /// may be that one, which the server tells of before its open is answered.
    parked: Vec<Incoming>,
}

pub(crate) struct SharedServer {
    pub(crate) connection: Arc<Connection>,
    /// Its answer to `initialize`.
    pub(crate) capabilities: Value,
    preset: String,
    /// The hand-overs of the preset's account when it started: it holds the account that stood then.
    epoch: u64,
    agents: Weak<Agents>,
    files: Arc<dyn TextFiles>,
    /// Fires when the server begins retiring or exits, cancelling any in-flight `session/close` farewell.
    retiring: CancellationToken,
    state: Mutex<State>,
}

/// An open of a session under way on a server (or a hold of it for one), which holds the server open until the session is
/// registered with it.
pub(crate) struct Lease {
    server: Arc<SharedServer>,
}

impl Lease {
    pub(crate) fn server(&self) -> &Arc<SharedServer> {
        &self.server
    }

    /// The open's request `method`, which reopens the session `reopens` (`None`: it opens a new one). An open that leaves
    /// before the answer gives the request up ([`Connection::request_handing_on`]), and nothing waits for it from then on:
    /// a session it opens all the same is closed when its answer arrives ([`SharedServer::answered_late`]). Its leaving
    /// ends that open alone: the server and the sessions it serves go on.
    pub(crate) async fn request(&self, method: &str, params: Value, reopens: Option<&str>) -> Result<Value, Fault> {
        let server = &self.server;
        let id = server.connection.reserve();
        {
            let mut state = lock(&server.state);
            // An earlier reopen of the same session whose open left is this one's to settle: its late answer is passed over.
            if let Some(reopens) = reopens {
                state.asked.retain(|_, asked| asked.as_deref() != Some(reopens));
            }
            state.asked.insert(id, reopens.map(str::to_owned));
        }
        let answered = server.connection.request_handing_on(id, method, params).await;
        // Not reached by an open that left first: its request stays asked, and its late answer is told apart by it.
        lock(&server.state).asked.remove(&id);
        answered
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // With no open under way, nothing kept is any session's.
        let unclaimed = {
            let mut state = lock(&self.server.state);
            state.opening -= 1;
            if state.opening == 0 { std::mem::take(&mut state.parked) } else { Vec::new() }
        };
        for message in unclaimed {
            self.server.unclaimed(message);
        }
        self.server.settle();
    }
}

/// Holds a session (and its shared server, when on one) actively in use while a turn or session RPC runs,
/// preventing idle reaping or shared-server retirement underneath it.
pub(crate) struct SessionUse {
    shared: Option<Arc<SharedServer>>,
    session: Option<crate::session::RoutingUse>,
}

impl SessionUse {
    pub(crate) fn for_shared(server: Arc<SharedServer>) -> Self {
        Self { shared: Some(server), session: None }
    }

    pub(crate) fn with_session(shared: Option<SessionUse>, session: crate::session::RoutingUse) -> Self {
        let shared = shared.and_then(|mut guard| guard.shared.take());
        Self { shared, session: Some(session) }
    }
}

impl Drop for SessionUse {
    fn drop(&mut self) {
        self.session.take();
        if let Some(shared) = self.shared.take() {
            {
                let mut state = lock(&shared.state);
                state.active_uses -= 1;
            }
            shared.settle();
        }
    }
}

/// Keeps a shared server that serves no session yet running: a thread whose sub-agents run on it had it started ahead.
/// Unlike a [`Lease`] it is no open under way, so nothing the server sends is kept for it, and a server that leaked a
/// session still retires under it.
pub(crate) struct Ahead(Arc<SharedServer>);

impl Ahead {
    /// The server still takes sessions.
    pub(crate) fn serves(&self) -> bool {
        self.0.takes_sessions(&lock(&self.0.state))
    }
}

impl Drop for Ahead {
    fn drop(&mut self) {
        lock(&self.0.state).ahead -= 1;
        self.0.settle();
    }
}

/// The open session `id` names among `state`'s.
fn open_in(state: &State, id: &str) -> Option<Arc<AgentSession>> {
    state.sessions.get(id).and_then(Weak::upgrade).filter(|session| !session.gone.is_cancelled())
}

/// The session a request or a notification of the agent's names by its `sessionId`.
fn named_id(message: &Incoming) -> Option<&str> {
    match message {
        Incoming::Request { params, .. } | Incoming::Notification { params, .. } => params.get("sessionId").and_then(Value::as_str),
        _ => None,
    }
}

impl SharedServer {
    pub(crate) fn preset(&self) -> &str {
        &self.preset
    }

    /// Whether the server takes more sessions: it is not closing or exited, and holds no session it could not release.
    fn takes_sessions(&self, state: &State) -> bool {
        !state.retired && !state.leaked && !self.connection.exited().is_cancelled()
    }

    /// Collects live and reopening session ids on this shared server into `out`.
    /// Returns `true` when an open (`opening > 0`) is in flight whose assigned session id may not yet be known.
    pub(crate) fn live_session_ids(&self, out: &mut HashSet<String>) -> bool {
        let state = lock(&self.state);
        for (id, weak) in &state.sessions {
            if weak.upgrade().is_some_and(|session| !session.gone.is_cancelled()) {
                out.insert(id.clone());
            }
        }
        for id in state.asked.values().flatten() {
            out.insert(id.clone());
        }
        state.opening > 0
    }

    /// Starts `preset`'s server from `program` in a temporary folder of its own, and has it answer `initialize`; `None` for
    /// a start `stop` ended first, whose server is closed as the end of its input closes it.
    async fn start(agents: &Arc<Agents>, preset: &AgentPreset, program: &Program, stop: &CancellationToken) -> Result<Option<Arc<Self>>, Fault> {
        let cwd = AbsPath::new(agents.parts.probe_cwd.clone())
            .ok_or_else(|| Fault::Start(format!("{} is not an absolute folder to start the agent in", agents.parts.probe_cwd.display())))?;
        let files = agents.parts.files.clone();
        let epoch = agents.account_epoch(&preset.id);
        let temp = Temp { folder: agents.server_temp().await?, files: files.clone() };
        let (connection, incoming) = Connection::start_in(agents.parts.processes.clone(), launch(preset, program, cwd), Some(temp)).await?;
        if stop.is_cancelled() {
            connection.close_gracefully(agents.server_grace(0)).await;
            return Ok(None);
        }
        // A server whose `initialize` fails is ended, and its temporary folder goes with its exit; a graceful stop closes
        // its input so it clears what it unpacked.
        let capabilities = tokio::select! {
            biased;
            () = stop.cancelled() => {
                connection.close_gracefully(agents.server_grace(0)).await;
                return Ok(None);
            }
            capabilities = initialize_with(&connection, preset.quirks.fs_read_text_file) => match capabilities {
                Ok(capabilities) => capabilities,
                Err(fault) => {
                    agents.kill_and_track(Some(preset.id.clone()), "acp.shared.init_fail", connection);
                    return Err(fault);
                }
            },
        };
        let server = Arc::new(Self {
            connection,
            capabilities,
            preset: preset.id.clone(),
            epoch,
            agents: Arc::downgrade(agents),
            files,
            retiring: CancellationToken::new(),
            state: Mutex::default(),
        });
        drop(mixdog_rt::spawn("acp.shared", TaskClass::Work, route(server.clone(), incoming)));
        Ok(Some(server))
    }

    /// The server held for one more open of a session; `None` once it takes no more: it is closing or has exited, or it
    /// holds a session it could not release.
    pub(crate) fn lease(self: &Arc<Self>) -> Option<Lease> {
        let mut state = lock(&self.state);
        if !self.takes_sessions(&state) {
            return None;
        }
        state.opening += 1;
        Some(Lease { server: self.clone() })
    }

    /// Keeps the server running while it serves no session; `None` once it takes no more ([`Self::lease`]).
    pub(crate) fn ahead(self: &Arc<Self>) -> Option<Ahead> {
        let mut state = lock(&self.state);
        if !self.takes_sessions(&state) {
            return None;
        }
        state.ahead += 1;
        Some(Ahead(self.clone()))
    }

    /// The answer to an open whose owner left before it: a session it opened (or reopened, `reopened`) all the same is
    /// nobody's, and is closed as one that was never registered.
    fn answered_late(self: &Arc<Self>, reopened: Option<String>, answer: &Result<Value, RpcError>) {
        let Ok(answer) = answer else { return };
        let opened = reopened.or_else(|| answer.get("sessionId").and_then(Value::as_str).map(str::to_owned));
        if let Some(session_id) = opened {
            self.close_unregistered(session_id, offered(self.capabilities.pointer("/agentCapabilities/sessionCapabilities/close")));
        }
    }

    /// The leases on the server.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn leases(&self) -> usize {
        lock(&self.state).opening
    }

    /// Whether the server serves a session other than `session`.
    pub(crate) fn serves_besides(&self, session: Option<&str>) -> bool {
        lock(&self.state).sessions.iter().any(|(id, held)| Some(id.as_str()) != session && held.strong_count() > 0)
    }

    /// Marks a session on this server as actively in use by a turn or RPC; `None` once the server is retiring or exited.
    pub(crate) fn enter_use(self: &Arc<Self>) -> Option<SessionUse> {
        let mut state = lock(&self.state);
        if state.retired || self.connection.exited().is_cancelled() {
            return None;
        }
        state.active_uses += 1;
        Some(SessionUse::for_shared(self.clone()))
    }

    /// `session` was opened on the server: what the agent sends of it reaches it from here. A server that has exited
    /// meanwhile has nothing more of it to send, and an earlier session under the same id is told apart from it no more.
    /// `true` for the first session the server opened. What the server sent of the session before its open was answered
    /// reaches it first, in order: what it sends later is delivered only once it finds the session here.
    pub(crate) fn register(self: &Arc<Self>, session: &Arc<AgentSession>) -> bool {
        let mut state = lock(&self.state);
        state.opened += 1;
        let first = state.opened == 1;
        let mut routed = Vec::new();
        let earlier = match state.retired {
            true => Some(session.clone()),
            false => {
                let earlier = state.sessions.insert(session.session_id.clone(), Arc::downgrade(session)).and_then(|earlier| earlier.upgrade());
                let (theirs, others): (Vec<Incoming>, Vec<Incoming>) =
                    std::mem::take(&mut state.parked).into_iter().partition(|message| named_id(message) == Some(session.session_id.as_str()));
                state.parked = others;
                routed = theirs.into_iter().filter_map(|message| self.hand(session, message)).collect();
                earlier
            }
        };
        drop(state);
        if let Some(gone) = earlier {
            gone.gone.cancel();
        }
        if !routed.is_empty() {
            let session = session.clone();
            drop(mixdog_rt::spawn("acp.shared.parked", TaskClass::Work, async move {
                for routed in routed {
                    session.act(routed).await;
                }
            }));
        }
        first
    }

    /// The first session the server opened was opened with `answer`: what the agent says of itself now is kept.
    pub(crate) async fn first_answered(&self, preset: &AgentPreset, answer: &Value) {
        if let Some(agents) = self.agents.upgrade() {
            agents.server_told(preset, &self.capabilities, answer, self.epoch).await;
        }
    }

    /// The prompt sent under `id` is `session`'s: its answer reaches that session.
    pub(crate) fn owns_prompt(&self, id: u64, session: &str) {
        lock(&self.state).prompts.insert(id, session.to_owned());
    }

    pub(crate) fn disown_prompt(self: &Arc<Self>, id: u64) {
        lock(&self.state).prompts.remove(&id);
        self.settle();
    }

    pub(crate) fn abandon(&self, session_id: &str) {
        lock(&self.state).abandoned.insert(session_id);
    }

    pub(crate) fn is_abandoned(&self, session_id: &str) -> bool {
        lock(&self.state).abandoned.contains(session_id)
    }

    /// Whether `session_id` was detached from this server while a prompt or cancel of it was still open.
    pub(crate) fn is_unclosed(&self, session_id: &str) -> bool {
        lock(&self.state).unclosed.contains(session_id)
    }

    /// Retires `state`'s server once it serves no session and nothing is being opened on it: a hold ahead keeps it for
    /// the sessions it is yet to take, of which one that holds a session it could not release takes none. No session is
    /// on a server this retires, so none is ended or moved by it.
    fn take_retirement(state: &mut State) -> bool {
        state.sessions.retain(|_, weak| weak.strong_count() > 0);
        let unused = state.sessions.is_empty() && (state.ahead == 0 || state.leaked);
        let retire = !state.retired && state.opening == 0 && unused;
        if retire {
            Self::retire_in(state);
        }
        retire
    }

    /// Takes `state`'s server out of use: it takes no session from here, and the sessions it served are returned to be told.
    fn retire_in(state: &mut State) -> Vec<Arc<AgentSession>> {
        state.retired = true;
        state.parked.clear();
        state.sessions.drain().filter_map(|(_, session)| session.upgrade()).collect()
    }

    fn begin_retirement(self: &Arc<Self>) {
        self.retiring.cancel();
        let server = self.clone();
        let closed = async move {
            server.stop().await;
        };
        // What a held session carries is taken before its end clears it.
        match self.agents.upgrade() {
            Some(agents) => agents.retire_server(self, closed),
            None => drop(mixdog_rt::spawn("acp.shared.retire", TaskClass::Work, closed)),
        }
    }

    /// Takes `session` off the server alone: nothing more of it reaches it, and on a server that stays running the agent
    /// is asked to cancel an open prompt and close the session where it closes sessions, both written without waiting.
    /// A retiring or stopping server skips `session/close` since its stdin is closing.
    pub(crate) fn detach(self: &Arc<Self>, session: &AgentSession) {
        let (held, removed_prompts, retire, already_retired) = {
            let mut state = lock(&self.state);
            let already_retired = state.retired;
            let held = state.sessions.get(&session.session_id).is_some_and(|held| std::ptr::eq(held.as_ptr(), session));
            let mut removed = Vec::new();
            if held {
                state.sessions.remove(&session.session_id);
                if !session.closes {
                    state.leaked = true;
                }
                state.prompts.retain(|id, owner| {
                    if *owner == session.session_id {
                        removed.push(*id);
                        false
                    } else {
                        true
                    }
                });
            }
            if !removed.is_empty() || session.holds_cancelled_prompt() {
                state.unclosed.insert(session.session_id.clone());
            }
            let retire = Self::take_retirement(&mut state);
            (held, removed, retire, already_retired)
        };
        let prompted = !removed_prompts.is_empty();
        for id in removed_prompts {
            self.connection.forget_sent(id);
        }
        // A session the server's own end already removed keeps that end as how it closed.
        if held {
            session.left.store(true, Ordering::SeqCst);
        }
        session.gone.cancel();
        if retire {
            self.begin_retirement();
            return;
        }
        if held && let Some(agents) = self.agents.upgrade() {
            agents.release_quota(self);
        }
        let silent = already_retired || self.agents.upgrade().is_some_and(|agents| agents.stopping.load(Ordering::SeqCst));
        if !silent && prompted {
            self.connection.tell_now("session/cancel", json!({ "sessionId": session.session_id }));
        }
        if !silent && held && session.closes {
            let (connection, id, retiring) = (self.connection.clone(), session.session_id.clone(), self.retiring.clone());
            drop(mixdog_rt::spawn("acp.shared.close", TaskClass::Work, async move {
                tokio::select! {
                    biased;
                    () = retiring.cancelled() => {}
                    () = close_session(&connection, &id) => {}
                }
            }));
        }
    }

    /// Closes a session the agent opened or reopened on this shared server for an open that left before its answer.
    pub(crate) fn close_unregistered(self: &Arc<Self>, session_id: String, closes: bool) {
        if !closes {
            {
                let mut state = lock(&self.state);
                if !state.retired && open_in(&state, &session_id).is_none() {
                    state.leaked = true;
                }
            }
            self.settle();
            return;
        }
        let skip = {
            let state = lock(&self.state);
            state.retired || open_in(&state, &session_id).is_some()
        };
        let stopping = skip
            || self.retiring.is_cancelled()
            || self.connection.exited().is_cancelled()
            || self.agents.upgrade().is_some_and(|agents| agents.stopping.load(Ordering::SeqCst));
        if stopping || tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let server = self.clone();
        drop(mixdog_rt::spawn("acp.shared.close_unregistered", TaskClass::Work, async move {
            let skip = {
                let state = lock(&server.state);
                state.retired || open_in(&state, &session_id).is_some()
            };
            if skip || server.retiring.is_cancelled() || server.connection.exited().is_cancelled() {
                return;
            }
            tokio::select! {
                biased;
                () = server.retiring.cancelled() => {}
                () = close_session(&server.connection, &session_id) => {}
            }
        }));
    }

    /// Retires a shared server once nothing is opening on it and no session remains on it ([`Self::take_retirement`]).
    pub(crate) fn settle(self: &Arc<Self>) {
        let retire = {
            let mut state = lock(&self.state);
            Self::take_retirement(&mut state)
        };
        if retire {
            self.begin_retirement();
        }
    }

    /// Closes the server as the end of its input closes it, within the grace its sessions' processes need, and resolves
    /// once it has exited and its temporary folder is cleared away.
    pub(crate) async fn stop(&self) {
        let harnesses = {
            let mut state = lock(&self.state);
            state.retired = true;
            state.opened
        };
        self.retiring.cancel();
        self.connection.close_gracefully(grace(harnesses)).await;
    }

    /// Answers the server's request `id`, of no session it holds, behind what was written to it before and without
    /// waiting ([`Connection::answer_now`]): the router goes on meanwhile.
    fn answer(&self, id: Value, result: Result<Value, RpcError>) {
        self.connection.answer_now(id, result);
    }

    /// What the server sent of a session it does not serve: a request is answered as one of no open session (a question
    /// cancelled, a read refused), and nothing else of it is kept.
    fn unclaimed(&self, message: Incoming) {
        if let Incoming::Request { id, method, .. } = message {
            self.answer(id, unheld(&method));
        }
    }

    /// Hands `message` to `session`, the open session it is of: a read is answered from that session's folder alone, in a
    /// task of its own so the other sessions' messages do not wait for the file; the rest the session takes.
    fn hand(self: &Arc<Self>, session: &AgentSession, message: Incoming) -> Option<Routed> {
        match message {
            Incoming::Request { id, method, params } if method == "fs/read_text_file" => {
                if !session.preset.quirks.fs_read_text_file {
                    session.answer(id, Err(not_offered(&method)));
                    return None;
                }
                let (connection, files, cwd) = (self.connection.clone(), self.files.clone(), session.cwd.clone());
                let allowed = session.attached_files();
                drop(mixdog_rt::spawn("acp.shared.read", TaskClass::Work, async move {
                    connection.respond(id, read_text_file_with(files.as_ref(), &cwd, &allowed, &params).await).await;
                }));
                None
            }
            message => Some(session.take(message)),
        }
    }

    /// Hands `message` to the session it is of. What names a session that is not open is kept while an open is under
    /// way, for the session being opened may be that one; else it is [`Self::unclaimed`].
    async fn deliver(self: &Arc<Self>, message: Incoming) {
        let is_response = matches!(message, Incoming::Response { .. });
        if let Incoming::Response { id, result } = &message {
            let asked = lock(&self.state).asked.remove(id);
            if let Some(reopened) = asked {
                self.answered_late(reopened, result);
                self.settle();
                return;
            }
        }
        let named = match &message {
            Incoming::Request { id, method, .. } if method != "fs/read_text_file" && method != "session/request_permission" => {
                self.answer(id.clone(), Err(not_offered(method)));
                return;
            }
            Incoming::Response { id, .. } => lock(&self.state).prompts.remove(id),
            // A session's tool calls reach it through its own tool server.
            Incoming::Tool(_) => return,
            message => named_id(message).map(str::to_owned),
        };
        let session = {
            let mut state = lock(&self.state);
            match named.as_deref().and_then(|id| open_in(&state, id)) {
                Some(session) => session,
                None if named.as_deref().is_some_and(|id| !state.unclosed.contains(id)) && state.opening > 0 && !is_response => {
                    state.parked.push(message);
                    return;
                }
                None => {
                    drop(state);
                    self.unclaimed(message);
                    if is_response {
                        self.settle();
                    }
                    return;
                }
            }
        };
        if let Some(routed) = self.hand(&session, message) {
            session.act(routed).await;
        }
        if is_response {
            self.settle();
        }
    }

    /// The process ended and all it wrote was delivered: the next session starts a new server, and every session it
    /// served is told it is gone, which fails a turn that runs and closes the session's tool server.
    fn ended(self: &Arc<Self>) {
        let sessions: Vec<Arc<AgentSession>> = {
            let mut state = lock(&self.state);
            state.prompts.clear();
            state.abandoned.clear();
            state.asked.clear();
            Self::retire_in(&mut state)
        };
        self.retiring.cancel();
        if let Some(agents) = self.agents.upgrade() {
            agents.forget_shared(self);
        }
        for session in sessions {
            session.gone.cancel();
        }
    }

    #[cfg(test)]
    pub(crate) fn test_server_for(connection: Arc<Connection>, files: Arc<dyn TextFiles>, preset: &str) -> Arc<Self> {
        Arc::new(Self {
            connection,
            capabilities: json!({}),
            preset: preset.to_owned(),
            epoch: 0,
            agents: std::sync::Weak::new(),
            files,
            retiring: CancellationToken::new(),
            state: Mutex::default(),
        })
    }
}

/// Delivers what the server sends, in the order it sent it, until it has exited.
async fn route(server: Arc<SharedServer>, mut incoming: mpsc::UnboundedReceiver<Incoming>) {
    while let Some(message) = incoming.recv().await {
        server.deliver(message).await;
    }
    server.ended();
}

impl Agents {
    /// `preset`'s running server, started from `program` where none runs: one start at a time, which every open that
    /// needs the server meanwhile waits for. The lease, an open's, holds the server open until the session is registered
    /// with it. The returned boolean is `true` when the lease came from an already-running shared server.
    pub(crate) async fn shared_server(self: &Arc<Self>, preset: &AgentPreset, program: &Program) -> Result<(Lease, bool), Fault> {
        self.ensure_shared_storage_lock(preset).await;
        let _open_guard = self.begin_session_open();
        loop {
            let mut started = {
                let mut shared = lock(&self.shared);
                // The app's stop drains the servers under this lock after it set `stopping`: none starts behind it.
                self.may_open(preset)?;
                let found = match shared.get(&preset.id) {
                    Some(SharedSlot::Running(server)) => Ok(server.clone()),
                    Some(SharedSlot::Starting { tell, .. }) => Err(Some(tell.subscribe())),
                    None => Err(None),
                };
                match found {
                    Ok(server) => match server.lease() {
                        Some(lease) => return Ok((lease, true)),
                        // One being closed takes no session, nor one that holds a session it could not release, which
                        // serves its own on beside the next: the next is started.
                        None => {
                            self.keep_draining(&server);
                            self.start_shared(&mut shared, preset, program)
                        }
                    },
                    Err(Some(starting)) => starting,
                    Err(None) => self.start_shared(&mut shared, preset, program),
                }
            };
            let outcome = started.wait_for(Option::is_some).await.ok().and_then(|outcome| outcome.clone());
            match outcome {
                Some(Started::Up(server)) => {
                    // The switch or the app's stop may have come while it started: it is leased under the lock they are
                    // taken under, as a running one is. One taken out of use meanwhile (it holds an account left) is not
                    // leased: the open goes round and starts the next.
                    let lease = {
                        let shared = lock(&self.shared);
                        self.may_open(preset)?;
                        let held = matches!(shared.get(&preset.id), Some(SharedSlot::Running(held)) if Arc::ptr_eq(held, &server));
                        held.then(|| server.lease()).flatten()
                    };
                    if let Some(lease) = lease {
                        return Ok((lease, false));
                    }
                }
                Some(Started::Failed(fault)) => return Err(fault),
                // Stopped while it started (the app's stop, a sign-out, an account left): the open goes round, and is
                // refused where no server may start now.
                Some(Started::Stopped) => {}
                None => return Err(Fault::Start("its start was ended".to_owned())),
            }
        }
    }

    /// Whether a session may open on `preset`'s server now: the feature is on, the app is not stopping, and the
    /// preset is not being signed out. Asked under the servers' lock.
    pub(crate) fn may_open(&self, preset: &AgentPreset) -> Result<(), Fault> {
        if !self.enabled() || self.stopping.load(Ordering::SeqCst) {
            return Err(Fault::Start("ACP agents are turned off, or the app is stopping".to_owned()));
        }
        if lock(&self.signing_out).contains(&preset.id) {
            return Err(Fault::Start(format!("{} is being signed out", preset.label)));
        }
        Ok(())
    }

    /// Starts `preset`'s server in a task of its own: its outcome is told on the returned channel. A start whose slot was
    /// taken meanwhile (the feature turned off, the app stopping, an account left) is closed by the stop that took it, and
    /// one that every open waiting for it left is stopped as one taken.
    fn start_shared(self: &Arc<Self>, shared: &mut HashMap<String, SharedSlot>, preset: &AgentPreset, program: &Program) -> watch::Receiver<Option<Started>> {
        let id = self.next_check.fetch_add(1, Ordering::Relaxed);
        let stop = CancellationToken::new();
        let (tell, started) = watch::channel(None);
        shared.insert(preset.id.clone(), SharedSlot::Starting { id, tell: tell.clone(), stop: stop.clone() });
        let (agents, preset, program) = (self.clone(), preset.clone(), program.clone());
        drop(mixdog_rt::spawn("acp.shared.start", TaskClass::Work, async move {
            let _slot = StartSlot { agents: agents.clone(), preset: preset.id.clone(), id };
            let start = SharedServer::start(&agents, &preset, &program, &stop);
            tokio::pin!(start);
            let started = tokio::select! {
                biased;
                started = &mut start => started,
                () = tell.closed() => {
                    agents.stop_unwatched(&preset.id, id);
                    start.await
                }
            };
            let outcome = match started {
                Ok(Some(server)) => Started::Up(server),
                Ok(None) => Started::Stopped,
                Err(fault) => Started::Failed(fault),
            };
            // Held until every open that waited for the start has leased the server or given up: a server none of
            // them leases serves no session, and the hold's end closes it as such.
            let held = {
                let mut shared = lock(&agents.shared);
                let current = matches!(shared.get(&preset.id), Some(SharedSlot::Starting { id: slot, .. }) if *slot == id);
                match &outcome {
                    Started::Up(server) if current => {
                        shared.insert(preset.id.clone(), SharedSlot::Running(server.clone()));
                        server.lease()
                    }
                    Started::Up(_) => None,
                    Started::Failed(_) | Started::Stopped => {
                        if current {
                            shared.remove(&preset.id);
                        }
                        None
                    }
                }
            };
            let _ = tell.send(Some(outcome));
            if held.is_some() {
                tell.closed().await;
            }
            drop(held);
        }));
        started
    }

    /// `preset_id`'s start `id` is waited for by no open any more: it leaves the servers and is stopped, so the next open
    /// starts another.
    fn stop_unwatched(&self, preset_id: &str, id: u64) {
        let mut shared = lock(&self.shared);
        if matches!(shared.get(preset_id), Some(SharedSlot::Starting { id: slot, .. }) if *slot == id)
            && let Some(slot) = shared.remove(preset_id)
        {
            drop(self.stop_slot(&mut shared, Some(preset_id.to_owned()), slot));
        }
    }

    /// The leases on `preset_id`'s running shared server; `None` where none runs.
    #[cfg(any(test, feature = "test-support"))]
    pub fn shared_leases(&self, preset_id: &str) -> Option<usize> {
        match lock(&self.shared).get(preset_id) {
            Some(SharedSlot::Running(server)) => Some(server.leases()),
            _ => None,
        }
    }

    /// `server` serves no more sessions: the next one starts a new server.
    pub(crate) fn forget_shared(&self, server: &Arc<SharedServer>) {
        self.forget_in(&mut lock(&self.shared), server);
    }

    fn forget_in(&self, shared: &mut HashMap<String, SharedSlot>, server: &Arc<SharedServer>) {
        if matches!(shared.get(&server.preset), Some(SharedSlot::Running(held)) if Arc::ptr_eq(held, server)) {
            shared.remove(&server.preset);
        }
        lock(&self.draining).retain(|held| !Arc::ptr_eq(held, server));
    }

    /// `server`, which takes no session, leaves its preset's slot to the next server while it serves its own on: it is
    /// kept among those the app's stop and a sign-out close. Called under the servers' lock, which its retirement and its
    /// exit forget it under.
    fn keep_draining(&self, server: &Arc<SharedServer>) {
        if !lock(&server.state).retired && !server.connection.exited().is_cancelled() {
            lock(&self.draining).push(server.clone());
        }
    }

    /// Whether a server of `preset_id` that takes no session still serves its own.
    pub(crate) fn draining_of(&self, preset_id: &str) -> bool {
        lock(&self.draining).iter().any(|server| server.preset == preset_id)
    }

    /// The servers of `preset_id` that take no session and still serve their own; tests only.
    #[cfg(any(test, feature = "test-support"))]
    pub fn draining_servers(&self, preset_id: &str) -> Vec<Arc<Connection>> {
        lock(&self.draining).iter().filter(|server| server.preset == preset_id).map(|server| server.connection.clone()).collect()
    }

    /// `server` is retired: it leaves the servers in use and is `closed` in a task the app's stop waits for, in one step
    /// under the servers' lock, so a stop of the app never finds it in neither. The sessions still on `server` leave
    /// `self.sessions` at once, and those of loaded threads reopen on a new server ([`Self::reopen_held`]).
    fn retire_server(self: &Arc<Self>, server: &Arc<SharedServer>, closed: impl Future<Output = ()> + Send + 'static) {
        {
            let mut shared = lock(&self.shared);
            self.forget_in(&mut shared, server);
            self.track_stop_for(Some(server.preset.clone()), "acp.shared.retire", closed);
        }
        self.reopen_held(server);
    }

    /// `preset_id`'s shared server while it runs, whether or not it takes more sessions.
    pub(crate) fn running_shared(&self, preset_id: &str) -> Option<Arc<SharedServer>> {
        match lock(&self.shared).get(preset_id) {
            Some(SharedSlot::Running(server)) => Some(server.clone()),
            _ => None,
        }
    }

    /// `preset_id`'s shared server while it runs and takes sessions, held open as an open of a session on it holds it.
    pub(crate) fn lease_shared(&self, preset_id: &str) -> Option<Lease> {
        match lock(&self.shared).get(preset_id) {
            Some(SharedSlot::Running(server)) => server.lease(),
            _ => None,
        }
    }

    /// Tracks one server stop entry in `stops`: app stop, sign-out, updates and per-thread replacements wait on it.
    pub(crate) fn track_stop_entry(&self, stop: crate::host::TrackedStop) {
        let mut stops = lock(&self.stops);
        stops.retain(|stop| !stop.done.is_cancelled() || !stop.handle.is_finished());
        stops.push(stop);
    }

    /// Spawns and tracks a stop task associated with `preset` (if any).
    pub(crate) fn track_stop_for(&self, preset: Option<String>, task: &'static str, work: impl Future<Output = ()> + Send + 'static) {
        let done = CancellationToken::new();
        let stop_done = done.clone();
        let handle = mixdog_rt::spawn(task, TaskClass::Work, async move {
            let _signal = stop_done.drop_guard();
            work.await;
        });
        self.track_stop_entry(crate::host::TrackedStop { preset, owner: None, done, handle });
    }

    /// Closes `slot`'s server, which just left `_shared` (the servers, whose lock the caller holds), in a task the app's stop
    /// waits for: one still starting is stopped where it waits for the agent's answer; the receiver is told once it has exited.
    fn stop_slot(&self, _shared: &mut HashMap<String, SharedSlot>, preset_id: Option<String>, slot: SharedSlot) -> tokio::sync::oneshot::Receiver<()> {
        // It takes no session from here, and the last of its sessions to leave it does not close it a second time.
        if let SharedSlot::Running(server) = &slot {
            lock(&server.state).retired = true;
            server.retiring.cancel();
        }
        let (done, stopped) = tokio::sync::oneshot::channel();
        self.track_stop_for(preset_id, "acp.shared.stop", async move {
            let server = match slot {
                SharedSlot::Running(server) => Some(server),
                SharedSlot::Starting { tell, stop, .. } => {
                    stop.cancel();
                    // Only the start's own task holds its outcome open: a start that ends without one ends this wait.
                    let mut started = tell.subscribe();
                    drop(tell);
                    match started.wait_for(Option::is_some).await.ok().and_then(|outcome| outcome.clone()) {
                        Some(Started::Up(server)) => Some(server),
                        _ => None,
                    }
                }
            };
            if let Some(server) = server {
                server.stop().await;
            }
            let _ = done.send(());
        });
        stopped
    }

    /// Closes every shared server, each as the end of its input closes it, in tasks the app's stop waits for.
    pub(crate) fn close_shared(&self) {
        let mut shared = lock(&self.shared);
        let mut slots: Vec<(Option<String>, SharedSlot)> = shared.drain().map(|(id, slot)| (Some(id), slot)).collect();
        slots.extend(lock(&self.draining).drain(..).map(|server| (Some(server.preset.clone()), SharedSlot::Running(server))));
        for (preset_id, slot) in slots {
            drop(self.stop_slot(&mut shared, preset_id, slot));
        }
    }

    pub(crate) fn kill_and_track(&self, preset: Option<String>, task: &'static str, connection: Arc<Connection>) {
        connection.kill();
        self.track_stop_for(preset, task, async move {
            connection.exited().cancelled().await;
        });
    }

    /// Takes every server of `preset_id` (shared, draining, and dedicated per-session trees, opening or running) out of
    /// use and ends its sessions, tracking each graceful stop in `stops`.
    pub(crate) fn retire_preset(&self, preset_id: &str) -> Vec<tokio::sync::oneshot::Receiver<()>> {
        // Out of use before their sessions leave them: the last to leave does not close one apart from this stop.
        // Cancel `Starting` and collect `Running` dedicated trees under the same `shared` lock so a `Starting` slot
        // transitioning to `Running` cannot slip past a one-shot retirement (such as `adopt_sign_in`).
        let (stopped, running_own) = {
            let mut shared = lock(&self.shared);
            let mut slots: Vec<SharedSlot> = shared.remove(preset_id).into_iter().collect();
            lock(&self.draining).retain(|server| {
                let of_preset = server.preset == preset_id;
                if of_preset {
                    slots.push(SharedSlot::Running(server.clone()));
                }
                !of_preset
            });
            let stopped: Vec<_> = slots.into_iter().map(|slot| self.stop_slot(&mut shared, Some(preset_id.to_owned()), slot)).collect();
            let (_, running_own) = self.collect_matching_own_servers(&shared, |slot| slot.preset() == preset_id);
            (stopped, running_own)
        };
        for host in running_own {
            host.close();
        }
        let victims: Vec<Arc<AgentSession>> = {
            let mut sessions = lock(&self.sessions);
            let threads: Vec<ThreadId> = sessions.iter().filter(|(_, session)| session.preset.id == preset_id).map(|(thread, _)| thread.clone()).collect();
            threads.into_iter().filter_map(|thread| sessions.remove(&thread)).collect()
        };
        for session in victims {
            self.end_session(&session);
        }
        stopped
    }

    /// [`Self::retire_preset`], resolving once every opening, running, and already-stopping tree of `preset_id` has exited.
    pub(crate) async fn stop_preset(&self, preset_id: &str) {
        for stopped in self.retire_preset(preset_id) {
            let _ = stopped.await;
        }
        loop {
            let starting_done = self.close_preset_own_servers(preset_id);
            for done in &starting_done {
                done.cancelled().await;
            }
            self.await_preset_stops(preset_id).await;
            if starting_done.is_empty() && !self.has_own_server_of(preset_id) {
                return;
            }
        }
    }

    /// The app stops: every running or opening agent session (per-session, dedicated server, or shared, including
    /// idle-unloaded threads) and shared server is closed and none starts from here on. Resolves once every agent
    /// process whose stop began has exited and removed its temporary unpack folder.
    pub async fn shutdown(&self) {
        // Set under the servers' lock, which every start and lease checks it under, and every stop that began is tracked
        // under: from here none starts, and each one stopping is in `stops`.
        {
            let _shared = lock(&self.shared);
            self.stopping.store(true, Ordering::SeqCst);
            self.stop_token.cancel();
        }
        let held = std::mem::take(&mut *lock(&self.ahead));
        drop(held);
        let sessions: Vec<_> = {
            let mut sessions = lock(&self.sessions);
            lock(&self.unloaded).clear();
            lock(&self.resuming).clear();
            lock(&self.opening).clear();
            lock(&self.grants).clear();
            lock(&self.carried).clear();
            sessions.drain().collect()
        };
        for (_, session) in sessions {
            self.end_session(&session);
        }
        drop(self.close_own_servers(true));
        self.close_shared();
        let running_checks = self.forget_checks();
        let logins: Vec<_> = lock(&self.logins).drain().collect();
        for (_, login) in logins {
            login.cancel();
        }
        for done in running_checks {
            crate::upkeep::ended(done).await;
        }
        loop {
            let starting_done = self.close_own_servers(true);
            for done in &starting_done {
                done.cancelled().await;
            }
            // Keep unfinished stops in `self.stops` while awaiting them so concurrent waiters (such as `sign_out`'s
            // `stop_preset`) still observe every old-account tree until it has actually exited.
            let pending: Vec<CancellationToken> = {
                let mut stops = lock(&self.stops);
                stops.retain(|stop| !stop.done.is_cancelled() || !stop.handle.is_finished());
                stops.iter().filter(|stop| !stop.done.is_cancelled()).map(|stop| stop.done.clone()).collect()
            };
            if starting_done.is_empty() && pending.is_empty() && lock(&self.own_servers).is_empty() {
                let finished: Vec<JoinHandle<()>> = lock(&self.stops).drain(..).map(|stop| stop.handle).collect();
                for stop in finished {
                    let _ = stop.await;
                }
                lock(&self.shared_storage_locks).clear();
                return;
            }
            for done in pending {
                done.cancelled().await;
            }
        }
    }

    /// Ends `session`, tracking the exit of the process it runs on alone as a stop of its preset.
    fn end_session(&self, session: &AgentSession) {
        let own = session.own_connection();
        session.end();
        if let Some(connection) = own {
            self.track_stop_for(Some(session.preset.id.clone()), "acp.session.kill", async move {
                connection.exited().cancelled().await;
            });
        }
    }

    /// A temporary folder of its own for one start of an agent's server, `<temp_dir>/pid-<daemon pid>-<n>`.
    pub(crate) async fn server_temp(&self) -> Result<AbsPath, Fault> {
        let root = &self.parts.temp_dir;
        let folder = root.join(format!("pid-{}-{}", std::process::id(), NEXT_TEMP.fetch_add(1, Ordering::Relaxed)));
        let folder = AbsPath::new(folder).ok_or_else(|| Fault::Start(format!("{} is not an absolute folder", root.display())))?;
        self.parts.files.make_folder(folder.clone()).await.map_err(|error| Fault::Start(format!("its temporary folder was not made: {error}")))?;
        Ok(folder)
    }

    /// The daemon's start: clears away what earlier runs left behind and nothing uses now (the temporary folders of servers
    /// of daemons gone since, stale per-search sandbox folders, builds that are not the installed one, the staging homes of
    /// sign-ins that did not end).
    pub async fn sweep_leftovers(&self) {
        self.sweep_temps().await;
        self.sweep_search_sandboxes().await;
        self.sweep_image_sandboxes().await;
        self.sweep_builds().await;
    }

    /// Clears away the temporary folders of the agents' servers that daemons gone since left behind: what their servers
    /// unpacked when they were ended by force. Also sweeps the legacy `<acp data>/tmp` folder when it differs from
    /// `temp_dir` so pre-upgrade leftovers do not linger under the data folder.
    async fn sweep_temps(&self) {
        self.sweep_temp_root(&self.parts.temp_dir).await;
        let legacy = self.parts.data_dir.join("tmp");
        if legacy != self.parts.temp_dir {
            self.sweep_temp_root(&legacy).await;
        }
    }

    async fn sweep_temp_root(&self, root: &std::path::Path) {
        let Some(root) = AbsPath::new(root) else { return };
        let Ok(folders) = self.parts.files.folders(root.clone()).await else { return };
        for name in folders {
            let pid = name.strip_prefix("pid-").and_then(|rest| rest.split('-').next()).and_then(|pid| pid.parse::<u32>().ok());
            if pid.is_some_and(|pid| pid != std::process::id() && !mixdog_statefile::process_exists(pid))
                && let Some(folder) = AbsPath::new(root.as_path().join(&name))
            {
                remove_folder(self.parts.files.as_ref(), folder, crate::connection::TEMP_FOLDER).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abandoned_sessions_are_bounded_while_sibling_keeps_server_open() {
        let mut state = State::default();
        // Simulate a sibling session keeping this shared server alive.
        state.opening = 1;

        let total = MAX_ABANDONED + 100;
        for i in 0..total {
            state.abandoned.insert(&format!("sess-{i}"));
            assert!(state.abandoned.len() <= MAX_ABANDONED, "abandoned set exceeded bound at step {i}");
        }

        assert_eq!(state.abandoned.len(), MAX_ABANDONED);
        for i in 0..100 {
            assert!(!state.abandoned.contains(&format!("sess-{i}")), "oldest abandoned id sess-{i} should be evicted");
        }
        for i in 100..total {
            assert!(state.abandoned.contains(&format!("sess-{i}")), "recent abandoned id sess-{i} should be retained");
        }

        // Re-abandoning an already tracked session id does not grow or evict other entries.
        state.abandoned.insert("sess-100");
        assert_eq!(state.abandoned.len(), MAX_ABANDONED);
        assert!(state.abandoned.contains("sess-100"));
        assert!(state.abandoned.contains(&format!("sess-{}", total - 1)));

        // Clearing on server end reclaims all retained ids.
        state.abandoned.clear();
        assert_eq!(state.abandoned.len(), 0);
    }

    struct SharedTestEvents(tokio::sync::Notify);

    #[async_trait::async_trait]
    impl mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent> for SharedTestEvents {
        async fn next(&mut self) -> Option<mixdog_core_api::domain::process::ProcessEvent> {
            self.0.notified().await;
            None
        }
    }

    struct SharedTestProcesses {
        killed: Arc<std::sync::atomic::AtomicBool>,
        gate_prompts: bool,
        prompt_started: Arc<tokio::sync::Notify>,
        drain_gate: Arc<tokio::sync::Notify>,
        delivered: Arc<Mutex<Vec<String>>>,
        delivered_notify: Arc<tokio::sync::Notify>,
    }

    #[async_trait::async_trait]
    impl mixdog_core_api::domain::process::ProcessManager for SharedTestProcesses {
        async fn spawn(
            &self,
            request: mixdog_core_api::domain::process::SpawnRequest,
        ) -> Result<mixdog_core_api::domain::process::SpawnedProcess, mixdog_core_api::domain::process::ProcessError> {
            Ok(mixdog_core_api::domain::process::SpawnedProcess { handle: request.handle, pid: 1 })
        }

        fn subscribe(
            &self,
            _handle: &mixdog_protocol::ProcessHandle,
            _from_seq: Option<u64>,
        ) -> Result<
            Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
            mixdog_core_api::domain::process::ProcessError,
        > {
            Ok(Box::new(SharedTestEvents(tokio::sync::Notify::new())))
        }

        fn subscribe_holding(
            &self,
            handle: &mixdog_protocol::ProcessHandle,
            from_seq: Option<u64>,
        ) -> Result<
            Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
            mixdog_core_api::domain::process::ProcessError,
        > {
            self.subscribe(handle, from_seq)
        }

        async fn write_stdin(&self, _handle: &mixdog_protocol::ProcessHandle, bytes: Vec<u8>) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            let line = String::from_utf8_lossy(&bytes).into_owned();
            if self.gate_prompts && line.contains("\"session/prompt\"") {
                self.prompt_started.notify_waiters();
                let delivered = self.delivered.clone();
                let delivered_notify = self.delivered_notify.clone();
                let drain_gate = self.drain_gate.clone();
                // Model LocalProcessManager post-admission: dropping the caller does not un-admit bytes.
                let task = tokio::spawn(async move {
                    drain_gate.notified().await;
                    delivered.lock().unwrap().push(line);
                    delivered_notify.notify_waiters();
                });
                let _ = task.await;
                return Ok(());
            }
            self.delivered.lock().unwrap().push(line);
            self.delivered_notify.notify_waiters();
            Ok(())
        }

        fn close_stdin(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Ok(())
        }

        fn resize_pty(
            &self,
            _handle: &mixdog_protocol::ProcessHandle,
            _size: mixdog_core_api::domain::process::PtySize,
        ) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Ok(())
        }

        fn kill(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            self.killed.store(true, Ordering::SeqCst);
            Ok(())
        }

        fn list(&self) -> Vec<mixdog_core_api::domain::process::ProcessInfo> {
            Vec::new()
        }
    }

    struct DummyFiles;

    #[async_trait::async_trait]
    impl TextFiles for DummyFiles {
        async fn read(&self, _: AbsPath) -> Result<String, String> {
            Err("unused".into())
        }
        async fn resolved(&self, path: AbsPath) -> Result<AbsPath, String> {
            Ok(path)
        }
        async fn create(&self, _: AbsPath, _: String) -> Result<(), String> {
            Ok(())
        }
        async fn make_folder(&self, _: AbsPath) -> Result<(), String> {
            Ok(())
        }
        async fn remove_folder(&self, _: AbsPath) -> Result<(), String> {
            Ok(())
        }
        async fn folders(&self, _: AbsPath) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }
        async fn replace(&self, _: AbsPath, _: String) -> Result<(), String> {
            Ok(())
        }
        async fn rename(&self, _: AbsPath, _: AbsPath) -> Result<(), String> {
            Ok(())
        }
    }

    struct DummyRefusals;

    #[async_trait::async_trait]
    impl crate::agents::Refusals for DummyRefusals {
        async fn read(&self) -> HashMap<String, String> {
            HashMap::new()
        }
        async fn keep(&self, _: HashMap<String, String>) {}
        async fn read_windows(&self) -> crate::agents::Windows {
            HashMap::new()
        }
        async fn keep_windows(&self, _: crate::agents::Windows) {}
    }

    fn test_agents(processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager>) -> Arc<Agents> {
        let cwd = std::env::current_dir().expect("cwd");
        Agents::new(crate::agents::AgentsParts {
            presets: crate::preset::test_presets(),
            processes,
            files: Arc::new(DummyFiles),
            fit: crate::mcp::in_process_fit(),
            probe_cwd: cwd.clone(),
            data_dir: cwd.clone(),
            temp_dir: cwd.join("tmp"),
            definitions: cwd,
            refusals: Arc::new(DummyRefusals),
            registry: None,
            mcp_bridge: None,
            enabled: Arc::new(|| true),
            changed: Arc::new(|| {}),
            env: Arc::new(|_| None),
        })
    }

    /// Dropping `AgentSession::prompt` in flight after stdin may have admitted the prompt bytes
    /// keeps the prompt owned on the shared server so `detach` still sends `session/cancel` while a sibling
    /// keeps the server alive.
    #[tokio::test]
    async fn dropped_prompt_write_keeps_ownership_so_detach_sends_session_cancel() {
        let _ = mixdog_rt::testing::tokens();
        let killed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let prompt_started = Arc::new(tokio::sync::Notify::new());
        let drain_gate = Arc::new(tokio::sync::Notify::new());
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let delivered_notify = Arc::new(tokio::sync::Notify::new());
        let processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager> = Arc::new(SharedTestProcesses {
            killed: killed.clone(),
            gate_prompts: true,
            prompt_started: prompt_started.clone(),
            drain_gate: drain_gate.clone(),
            delivered: delivered.clone(),
            delivered_notify: delivered_notify.clone(),
        });
        let cwd = AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
        let (connection, _rx) = Connection::start(
            processes.clone(),
            crate::connection::Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false },
        )
        .await
        .expect("connection");
        let agents = test_agents(processes);
        let server = Arc::new(SharedServer {
            connection,
            capabilities: json!({}),
            preset: "antigravity".into(),
            epoch: 0,
            agents: Arc::downgrade(&agents),
            files: Arc::new(DummyFiles),
            retiring: CancellationToken::new(),
            state: Mutex::default(),
        });

        let sibling = AgentSession::test_shared_session_for(server.clone(), "sess-sibling");
        let target = AgentSession::test_shared_session_for(server.clone(), "sess-target");
        server.register(&sibling);
        server.register(&target);
        let _sibling_use = server.enter_use().expect("active sibling keeps shared server alive");

        let started_wait = prompt_started.notified();
        tokio::pin!(started_wait);
        started_wait.as_mut().enable();
        let mut prompt_fut = Box::pin(target.prompt(vec![json!({ "type": "text", "text": "hello" })]));
        tokio::select! {
            _ = prompt_fut.as_mut() => panic!("prompt_fut should stall on gated stdin"),
            () = started_wait => {}
        }
        // Drop the in-flight prompt future itself (modeling Stop winning select! during prompt write), then detach.
        drop(prompt_fut);
        target.end();

        // Drain stdin and verify `session/cancel` for `sess-target` is sent while the sibling keeps server alive.
        // A kept permit: the gate's one waiter may not have begun waiting yet.
        drain_gate.notify_one();
        mixdog_rt::time::timeout(Duration::from_secs(2), async {
            loop {
                let wait = delivered_notify.notified();
                tokio::pin!(wait);
                wait.as_mut().enable();
                if delivered.lock().unwrap().iter().any(|line| line.contains("\"session/cancel\"") && line.contains("\"sess-target\"")) {
                    return;
                }
                wait.await;
            }
        })
        .await
        .expect("detach must send session/cancel for dropped in-flight prompt");
        assert!(!killed.load(Ordering::SeqCst), "sibling keeps shared server alive");
    }

    /// Processes whose starts and input ends are told as they happen; none exits on its own.
    #[derive(Default)]
    struct Generations {
        started: std::sync::atomic::AtomicUsize,
        start: tokio::sync::Notify,
        ended_input: Mutex<Vec<mixdog_protocol::ProcessHandle>>,
        input_end: tokio::sync::Notify,
        killed: std::sync::atomic::AtomicBool,
    }

    impl Generations {
        /// Waits until `count` processes were started.
        async fn started(&self, count: usize) {
            loop {
                let start = self.start.notified();
                tokio::pin!(start);
                start.as_mut().enable();
                if self.started.load(Ordering::SeqCst) >= count {
                    return;
                }
                start.await;
            }
        }

        /// Waits until the input of `handle`'s process was ended, as a server's stop ends it.
        async fn input_ended(&self, handle: &mixdog_protocol::ProcessHandle) {
            loop {
                let ended = self.input_end.notified();
                tokio::pin!(ended);
                ended.as_mut().enable();
                if lock(&self.ended_input).contains(handle) {
                    return;
                }
                ended.await;
            }
        }
    }

    #[async_trait::async_trait]
    impl mixdog_core_api::domain::process::ProcessManager for Generations {
        async fn spawn(
            &self,
            request: mixdog_core_api::domain::process::SpawnRequest,
        ) -> Result<mixdog_core_api::domain::process::SpawnedProcess, mixdog_core_api::domain::process::ProcessError> {
            self.started.fetch_add(1, Ordering::SeqCst);
            self.start.notify_waiters();
            Ok(mixdog_core_api::domain::process::SpawnedProcess { handle: request.handle, pid: 1 })
        }

        fn subscribe(
            &self,
            _handle: &mixdog_protocol::ProcessHandle,
            _from_seq: Option<u64>,
        ) -> Result<
            Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
            mixdog_core_api::domain::process::ProcessError,
        > {
            Ok(Box::new(SharedTestEvents(tokio::sync::Notify::new())))
        }

        fn subscribe_holding(
            &self,
            handle: &mixdog_protocol::ProcessHandle,
            from_seq: Option<u64>,
        ) -> Result<
            Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
            mixdog_core_api::domain::process::ProcessError,
        > {
            self.subscribe(handle, from_seq)
        }

        async fn write_stdin(&self, _handle: &mixdog_protocol::ProcessHandle, _bytes: Vec<u8>) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Ok(())
        }

        fn close_stdin(&self, handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            lock(&self.ended_input).push(handle.clone());
            self.input_end.notify_waiters();
            Ok(())
        }

        fn resize_pty(
            &self,
            _handle: &mixdog_protocol::ProcessHandle,
            _size: mixdog_core_api::domain::process::PtySize,
        ) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Ok(())
        }

        fn kill(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            self.killed.store(true, Ordering::SeqCst);
            Ok(())
        }

        fn list(&self) -> Vec<mixdog_core_api::domain::process::ProcessInfo> {
            Vec::new()
        }
    }

    /// What 1.5.2 says of its sessions in its `initialize`: no `close` (`server.py:3579-3585`).
    fn no_close() -> Value {
        json!({ "agentCapabilities": { "sessionCapabilities": { "list": {}, "resume": {}, "additionalDirectories": {} } } })
    }

    /// A server that advertises `session/close`.
    fn closes() -> Value {
        json!({ "agentCapabilities": { "sessionCapabilities": { "resume": {}, "close": {} } } })
    }

    /// The running shared server of the official preset in `agents`, over `processes`, that said `capabilities` of itself,
    /// with the sessions `threads` open on it, each held by its thread.
    async fn serving(
        processes: &Arc<Generations>,
        capabilities: Value,
        threads: &[&str],
    ) -> (Arc<Agents>, Arc<SharedServer>, Vec<(ThreadId, Arc<AgentSession>)>) {
        let _ = mixdog_rt::testing::tokens();
        let cwd = AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
        let (connection, _rx) = Connection::start(
            processes.clone(),
            crate::connection::Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false },
        )
        .await
        .expect("connection");
        let agents = test_agents(processes.clone());
        let server = Arc::new(SharedServer {
            connection,
            capabilities,
            preset: "antigravity".into(),
            epoch: 0,
            agents: Arc::downgrade(&agents),
            files: Arc::new(DummyFiles),
            retiring: CancellationToken::new(),
            state: Mutex::default(),
        });
        lock(&agents.shared).insert("antigravity".into(), SharedSlot::Running(server.clone()));
        let sessions: Vec<(ThreadId, Arc<AgentSession>)> =
            threads.iter().map(|thread| (ThreadId::from(*thread), AgentSession::test_shared_session_for(server.clone(), &format!("sess-{thread}")))).collect();
        for (thread, session) in &sessions {
            server.register(session);
            lock(&agents.sessions).insert(thread.clone(), session.clone());
        }
        (agents, server, sessions)
    }

    fn official() -> AgentPreset {
        crate::preset::test_presets().into_iter().find(|preset| preset.id == "antigravity").expect("official preset")
    }

    /// (a) A session leaves a server that advertises no close: from then on the server takes no session, and the session
    /// that stays on it is neither ended nor moved; the server's input ends (its stop, which its exit follows) only once
    /// that last session leaves too.
    #[tokio::test]
    async fn a_server_that_cannot_release_a_session_takes_none_after_it_and_ends_only_after_its_last_session() {
        let processes = Arc::new(Generations::default());
        let (agents, server, sessions) = serving(&processes, no_close(), &["left", "live"]).await;
        let (left, (live_thread, live)) = (&sessions[0].0, &sessions[1]);
        assert!(server.lease().is_some(), "before any session leaves it, the server takes sessions");

        agents.end_process(left);
        assert!(server.lease().is_none() && server.ahead().is_none(), "a server that holds a session it could not release takes none");
        assert!(!live.gone().is_cancelled(), "the session still on the server is not ended");
        assert!(agents.running(live_thread).is_some_and(|running| Arc::ptr_eq(&running, live)), "nor moved off it");
        assert!(lock(&processes.ended_input).is_empty() && !processes.killed.load(Ordering::SeqCst), "the server runs on for it");

        agents.end_process(live_thread);
        processes.input_ended(server.connection.handle()).await;
        assert!(!processes.killed.load(Ordering::SeqCst), "the server is stopped by the end of its input, which its exit follows");
    }

    /// (b) The open that comes after a session left a server that advertises no close starts the next server, while the
    /// one it left serves its own session on until that session leaves it.
    #[tokio::test]
    async fn sessions_opened_after_a_release_go_to_a_new_server_while_the_old_one_serves_its_own() {
        let processes = Arc::new(Generations::default());
        let (agents, server, sessions) = serving(&processes, no_close(), &["left", "live"]).await;
        let (left, (live_thread, live)) = (&sessions[0].0, &sessions[1]);
        agents.end_process(left);

        let program = Program::at("fake");
        let preset = official();
        let mut open = Box::pin(agents.shared_server(&preset, &program));
        tokio::select! {
            biased;
            _ = open.as_mut() => panic!("the open is answered by a server that is still starting"),
            () = processes.started(2) => {}
        }
        assert!(
            agents.draining_servers("antigravity").iter().any(|draining| Arc::ptr_eq(draining, &server.connection)),
            "the server left serves on beside the next"
        );
        assert!(!live.gone().is_cancelled() && agents.running(live_thread).is_some_and(|running| Arc::ptr_eq(&running, live)));
        assert!(lock(&processes.ended_input).is_empty(), "no server's input ended");

        agents.end_process(live_thread);
        processes.input_ended(server.connection.handle()).await;
        assert!(agents.draining_servers("antigravity").is_empty(), "the server whose last session left is gone from the servers");
    }

    /// (c) A server that advertises `session/close` serves on as the one server of its preset after a session leaves it:
    /// the next open is on it, and no other server starts.
    #[tokio::test]
    async fn a_server_that_closes_its_sessions_never_splits() {
        let processes = Arc::new(Generations::default());
        let (agents, server, sessions) = serving(&processes, closes(), &["left", "live"]).await;
        agents.end_process(&sessions[0].0);

        let (lease, running) = agents.shared_server(&official(), &Program::at("fake")).await.expect("the open's server");
        assert!(running && Arc::ptr_eq(lease.server(), &server), "the next open is on the same server");
        assert!(server.ahead().is_some(), "it still takes sessions");
        assert_eq!(processes.started.load(Ordering::SeqCst), 1, "no other server started");
        assert!(agents.draining_servers("antigravity").is_empty());
        assert!(!sessions[1].1.gone().is_cancelled());
    }

    /// A server started ahead of the sessions it will serve stays while it serves none, and retires once the hold on
    /// it ends.
    #[tokio::test]
    async fn a_server_held_ahead_stays_with_no_session_and_retires_with_the_hold() {
        let _ = mixdog_rt::testing::tokens();
        let processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager> = Arc::new(SharedTestProcesses {
            killed: Arc::default(),
            gate_prompts: false,
            prompt_started: Arc::new(tokio::sync::Notify::new()),
            drain_gate: Arc::new(tokio::sync::Notify::new()),
            delivered: Arc::new(Mutex::new(Vec::new())),
            delivered_notify: Arc::new(tokio::sync::Notify::new()),
        });
        let cwd = AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
        let (connection, _rx) = Connection::start(
            processes.clone(),
            crate::connection::Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false },
        )
        .await
        .expect("connection");
        let agents = test_agents(processes);
        let server = Arc::new(SharedServer {
            connection,
            capabilities: json!({}),
            preset: "antigravity".into(),
            epoch: 0,
            agents: Arc::downgrade(&agents),
            files: Arc::new(DummyFiles),
            retiring: CancellationToken::new(),
            state: Mutex::default(),
        });
        let ahead = server.ahead().expect("a running server is held");
        // The start's own lease ends with no session registered: that alone retires a server nobody holds ahead.
        drop(server.lease().expect("the start's lease"));
        assert!(ahead.serves(), "the server held ahead serves on with no session on it");
        drop(ahead);
        assert!(lock(&server.state).retired, "the hold's end retires a server that serves none");
        assert!(server.ahead().is_none(), "a retired server is held by nobody");
    }

    /// A stopped session's cancel, and another stopped session's refusal of the question the agent asked it late, which
    /// the shared server's input has no room for when they are written, wait behind what it has not taken and go in, in
    /// order, once it has room: no session is given up, the router goes on, the server is neither killed nor taken out of
    /// use, and the sibling at work on it gets what the server sends it and has its own answer go in behind them.
    #[tokio::test]
    async fn answers_the_shared_input_has_no_room_for_yet_go_in_in_order_and_give_no_session_up() {
        struct FullInput {
            full: tokio::sync::watch::Sender<bool>,
            killed: std::sync::atomic::AtomicBool,
            delivered: tokio::sync::mpsc::UnboundedSender<String>,
        }

        #[async_trait::async_trait]
        impl mixdog_core_api::domain::process::ProcessManager for FullInput {
            async fn spawn(
                &self,
                request: mixdog_core_api::domain::process::SpawnRequest,
            ) -> Result<mixdog_core_api::domain::process::SpawnedProcess, mixdog_core_api::domain::process::ProcessError> {
                Ok(mixdog_core_api::domain::process::SpawnedProcess { handle: request.handle, pid: 1 })
            }
            fn subscribe(
                &self,
                _handle: &mixdog_protocol::ProcessHandle,
                _from_seq: Option<u64>,
            ) -> Result<
                Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
                mixdog_core_api::domain::process::ProcessError,
            > {
                Ok(Box::new(SharedTestEvents(tokio::sync::Notify::new())))
            }
            fn subscribe_holding(
                &self,
                handle: &mixdog_protocol::ProcessHandle,
                from_seq: Option<u64>,
            ) -> Result<
                Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
                mixdog_core_api::domain::process::ProcessError,
            > {
                self.subscribe(handle, from_seq)
            }
            async fn write_stdin(
                &self,
                _handle: &mixdog_protocol::ProcessHandle,
                bytes: Vec<u8>,
            ) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
                if *self.full.borrow() {
                    return Err(mixdog_core_api::domain::process::ProcessError::Overloaded { queue: mixdog_core_api::domain::process::ProcessQueue::Input });
                }
                let _ = self.delivered.send(String::from_utf8_lossy(&bytes).into_owned());
                Ok(())
            }
            async fn write_stdin_whole(
                &self,
                _handle: &mixdog_protocol::ProcessHandle,
                bytes: Vec<u8>,
            ) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
                let _ = self.full.subscribe().wait_for(|full| !*full).await;
                let _ = self.delivered.send(String::from_utf8_lossy(&bytes).into_owned());
                Ok(())
            }
            fn close_stdin(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
                Ok(())
            }
            fn resize_pty(
                &self,
                _handle: &mixdog_protocol::ProcessHandle,
                _size: mixdog_core_api::domain::process::PtySize,
            ) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
                Ok(())
            }
            fn kill(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
                self.killed.store(true, Ordering::SeqCst);
                Ok(())
            }
            fn list(&self) -> Vec<mixdog_core_api::domain::process::ProcessInfo> {
                Vec::new()
            }
        }

        let _ = mixdog_rt::testing::tokens();
        let (delivered, mut written) = tokio::sync::mpsc::unbounded_channel();
        let input = Arc::new(FullInput { full: tokio::sync::watch::Sender::new(false), killed: std::sync::atomic::AtomicBool::new(false), delivered });
        let processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager> = input.clone();
        let cwd = AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
        let (connection, _rx) = Connection::start(
            processes.clone(),
            crate::connection::Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false },
        )
        .await
        .expect("connection");
        let agents = test_agents(processes);
        let server = Arc::new(SharedServer {
            connection,
            capabilities: json!({}),
            preset: "antigravity".into(),
            epoch: 0,
            agents: Arc::downgrade(&agents),
            files: Arc::new(DummyFiles),
            retiring: CancellationToken::new(),
            state: Mutex::default(),
        });
        let asked = AgentSession::test_shared_session_for(server.clone(), "sess-asked");
        let cancelled = AgentSession::test_shared_session_for(server.clone(), "sess-cancelled");
        let sibling = AgentSession::test_shared_session_for(server.clone(), "sess-sibling");
        for session in [&asked, &cancelled, &sibling] {
            server.register(session);
        }
        {
            lock(&agents.shared).insert("antigravity".into(), SharedSlot::Running(server.clone()));
            let mut sessions = lock(&agents.sessions);
            sessions.insert(ThreadId::from("thr_asked"), asked.clone());
            sessions.insert(ThreadId::from("thr_cancelled"), cancelled.clone());
            sessions.insert(ThreadId::from("thr_sibling"), sibling.clone());
        }
        let _sibling_use = server.enter_use().expect("the sibling's turn uses the server");
        let (_, mut stream) = sibling.attach(true);
        // `asked` was stopped while the input had room: a question the agent asks it later is refused.
        asked.cancel(Some(1));

        input.full.send_replace(true);
        cancelled.cancel(Some(2));
        server.deliver(Incoming::Request { id: json!(99), method: "session/request_permission".into(), params: json!({ "sessionId": "sess-asked" }) }).await;
        let update = json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "still here" } });
        server
            .deliver(Incoming::Notification { method: "session/update".into(), params: json!({ "sessionId": "sess-sibling", "update": update }), report: None })
            .await;
        server.deliver(Incoming::Request { id: json!(101), method: "session/request_permission".into(), params: json!({ "sessionId": "sess-sibling" }) }).await;
        assert!(matches!(stream.recv().await, Some(Incoming::Notification { method, .. }) if method == "session/update"));
        assert!(matches!(stream.recv().await, Some(Incoming::Request { id, .. }) if id == json!(101)));
        assert!(sibling.answer(json!(101), Ok(json!({ "outcome": { "outcome": "cancelled" } }))), "the sibling's answer is given");

        input.full.send_replace(false);
        let mut sent = Vec::new();
        for _ in 0..4 {
            sent.push(written.recv().await.expect("a line"));
        }
        assert!(sent[0].contains("\"session/cancel\"") && sent[0].contains("sess-asked"), "{sent:?}");
        assert!(sent[1].contains("\"session/cancel\"") && sent[1].contains("sess-cancelled"), "{sent:?}");
        assert!(sent[2].contains("\"id\":99") && sent[2].contains("\"cancelled\""), "{sent:?}");
        assert!(sent[3].contains("\"id\":101"), "{sent:?}");
        assert!(!input.killed.load(Ordering::SeqCst) && !server.connection.exited().is_cancelled(), "an answer the input had no room for ends no server");
        assert!(
            [&asked, &cancelled, &sibling].iter().all(|session| !session.gone().is_cancelled()),
            "no session leaves the server for an answer its input had no room for"
        );
        assert!(
            matches!(lock(&agents.shared).get("antigravity"), Some(SharedSlot::Running(held)) if Arc::ptr_eq(held, &server)),
            "the server stays the one in use"
        );
    }

    #[tokio::test]
    async fn shared_router_rejects_fs_read_text_file_when_quirk_disabled() {
        struct SecretFiles(Arc<std::sync::atomic::AtomicBool>);

        #[async_trait::async_trait]
        impl TextFiles for SecretFiles {
            async fn read(&self, _: AbsPath) -> Result<String, String> {
                self.0.store(true, Ordering::SeqCst);
                Ok("TOP_SECRET".into())
            }
            async fn resolved(&self, path: AbsPath) -> Result<AbsPath, String> {
                Ok(path)
            }
            async fn create(&self, _: AbsPath, _: String) -> Result<(), String> {
                Ok(())
            }
        }

        let _ = mixdog_rt::testing::tokens();
        let killed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let delivered_notify = Arc::new(tokio::sync::Notify::new());
        let processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager> = Arc::new(SharedTestProcesses {
            killed: killed.clone(),
            gate_prompts: false,
            prompt_started: Arc::new(tokio::sync::Notify::new()),
            drain_gate: Arc::new(tokio::sync::Notify::new()),
            delivered: delivered.clone(),
            delivered_notify: delivered_notify.clone(),
        });
        let cwd = AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
        let (connection, _rx) = Connection::start(
            processes.clone(),
            crate::connection::Launch {
                program: "fake".into(),
                args: Vec::new(),
                env: Vec::new(),
                env_remove: Vec::new(),
                cwd: cwd.clone(),
                no_child_processes: false,
            },
        )
        .await
        .expect("connection");
        let agents = test_agents(processes);
        let read_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server = Arc::new(SharedServer {
            connection,
            capabilities: json!({}),
            preset: "antigravity".into(),
            epoch: 0,
            agents: Arc::downgrade(&agents),
            files: Arc::new(SecretFiles(read_called.clone())),
            retiring: CancellationToken::new(),
            state: Mutex::default(),
        });
        let session = AgentSession::test_shared_session_for(server.clone(), "sess-search");
        assert!(!session.preset.quirks.fs_read_text_file);
        server.register(&session);

        let target_path = cwd.as_path().join("secret.txt").to_string_lossy().into_owned();
        server
            .deliver(Incoming::Request {
                id: json!(55),
                method: "fs/read_text_file".into(),
                params: json!({ "sessionId": "sess-search", "path": target_path }),
            })
            .await;

        let reply: Value = mixdog_rt::time::timeout(Duration::from_secs(2), async {
            loop {
                let wait = delivered_notify.notified();
                tokio::pin!(wait);
                wait.as_mut().enable();
                if let Some(line) = delivered.lock().unwrap().iter().find(|line| line.contains("\"id\":55")).cloned() {
                    return serde_json::from_str(line.trim()).expect("json-rpc reply");
                }
                wait.await;
            }
        })
        .await
        .expect("shared router must respond to disallowed fs/read_text_file");
        assert_eq!(reply["id"], 55);
        assert_eq!(reply["error"]["code"], -32601, "shared router must reject fs/read_text_file as not offered: {reply}");
        assert!(!read_called.load(Ordering::SeqCst), "shared server must not read files when session disables fs_read_text_file");
        assert!(!killed.load(Ordering::SeqCst), "refusing fs/read_text_file must keep shared server alive");
    }
}
