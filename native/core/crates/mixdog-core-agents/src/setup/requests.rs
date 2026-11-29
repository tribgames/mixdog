//! The desktop-host setup requests (`setup-tool/ui-requests.mjs`): one addressed request, one
//! desktop claimant, one receipt. A request nobody claims in time changes nothing and answers
//! [`DesktopAnswer::Unclaimed`] (`SETUP_DESKTOP_UNCLAIMED`), so a caller with a runtime-only route may still take
//! it. The three `config/*SetupRequest` methods are the claimant's side.
//!
//! A change goes to the windows that show the calling conversation. A read-only `status` reads the Desktop host's own
//! state, so any window of the Desktop answers it whatever conversation it shows: a conversation driven from a paired
//! phone is shown in no Desktop window.
//!
//! The broker keeps the windows it told of each request, and a request none of them can still claim answers at once: every
//! window told of a change declined it (`setup/declined`: it does not show the conversation) or closed, or every window told
//! of a status read closed. A status read whose claiming window closes is offered again to the windows left, and a window
//! whose socket goes live on the app feed is told the status reads still open to a claim.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::DomainService;
use mixdog_core_api::Reply;
use mixdog_core_api::call::Caller;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::service::Admit;
use mixdog_protocol::Origin;
use mixdog_protocol::ThreadId;
use mixdog_tools::orch::util::PortError;
use serde_json::Value;
use serde_json::json;
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::DesktopAnswer;
use super::SetupDesktop;

/// The two ways `ui-requests.mjs` leaves a request unclaimed, with its message.
const NO_SURFACE: &str = "setup: this change is made by a Desktop app window showing this conversation, and none shows it; open this conversation in the Desktop app and ask again. Nothing was changed";
const NOT_CLAIMED: &str =
    "setup: no Desktop window showing this conversation claimed the request (open the conversation in the Desktop app); nothing was changed";
/// The same two for a request any Desktop window answers.
const NO_DESKTOP: &str = "setup: no Mixdog Desktop app window is open for this core; this is read by the Desktop app, so open it and ask again";
const NOT_ANSWERED: &str = "setup: no Desktop app window answered the request; ask again";

/// Where a desktop request is shown. A change is shown by its conversation: `notify` is
/// `notifySessionUi(sessionId, 'Desktop settings request', { kind: 'setup-ui', id })`, whether the session took the notice,
/// which it shows to every window holding the thread, a late one included, until it is settled or `window` (its claim
/// window) ends.
#[async_trait]
pub trait SetupUiSurface: Send + Sync {
    /// The Desktop windows that hold `thread` (a window's socket subscribed to its feed, live or still attaching): the ones
    /// a change of that conversation is shown to. None is the default.
    fn holders(&self, _thread: &ThreadId) -> Vec<ConnectionId> {
        Vec::new()
    }
    async fn notify(&self, thread: &ThreadId, request_id: &str, window: Duration) -> bool;
    /// The request can no longer be claimed (a window claimed it, or it ended unclaimed): the
    /// session stops showing it.
    async fn settled(&self, thread: &ThreadId, request_id: &str);
    /// `notify` for a request any window of the Desktop may claim, whatever conversation it shows: tells every Desktop
    /// window (never a paired phone) and answers the windows told. No window is the default.
    fn notify_desktop(&self, _request_id: &str) -> Vec<ConnectionId> {
        Vec::new()
    }
    /// Tells the Desktop window `window` of a request any window may claim; whether it was told.
    fn notify_window(&self, _window: ConnectionId, _request_id: &str) -> bool {
        false
    }
    /// `open`: asks the app attached to the session to go to a surface, as Node's
    /// `notifySessionUi(sessionId, 'Open /<command>', { kind: 'ui-open', command })` does; whether one
    /// took it. No attached UI is the default.
    async fn open(&self, _thread: &ThreadId, _command: &str) -> bool {
        false
    }
}

pub const CLAIM_TIMEOUT: Duration = Duration::from_secs(15);
pub const EXECUTION_TIMEOUT: Duration = Duration::from_secs(900);

type Outcome = Result<DesktopAnswer, PortError>;

struct Entry {
    args: Value,
    /// The conversation whose windows may claim it; `None`: any Desktop window may.
    thread: Option<ThreadId>,
    owner: Option<String>,
    /// The Desktop window connection that claimed it, when the claim came from one.
    window: Option<ConnectionId>,
    /// The Desktop windows told of it that may still claim it.
    told: Vec<ConnectionId>,
    claim_by: Instant,
    deadline: Instant,
    done: Option<oneshot::Sender<Outcome>>,
    /// Woken when the deadline moves (a claim, or a status read offered again); a stored permit keeps a wake that comes early.
    moved: Arc<tokio::sync::Notify>,
}

pub struct SetupRequests {
    surface: Arc<dyn SetupUiSurface>,
    claim_timeout: Duration,
    execution_timeout: Duration,
    pending: Mutex<HashMap<String, Entry>>,
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// Removes the entry when the request future is dropped (the call was cancelled).
struct Pending<'a> {
    requests: &'a SetupRequests,
    id: String,
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.requests.pending.lock().expect("setup requests").remove(&self.id);
    }
}

/// Who calls a claimant method: the thread the call names, and the calling connection when it is a Desktop window's own
/// socket (never a paired phone).
#[derive(Clone, Copy, Debug, Default)]
pub struct Claimant<'a> {
    pub thread: Option<&'a ThreadId>,
    pub window: Option<ConnectionId>,
}

/// Whether `by` holds the claim of `entry`: its owner, and for a request any window may claim, the window that claimed it.
fn claimed_by(entry: &Entry, by: Claimant<'_>, owner: &str) -> bool {
    entry.owner.as_deref() == Some(owner) && (entry.thread.is_some() || (entry.window.is_some() && entry.window == by.window))
}

/// Ends `id` with `outcome` in the table the caller holds, so a claim that comes after it finds nothing.
fn end(pending: &mut HashMap<String, Entry>, id: &str, outcome: Outcome) -> bool {
    match pending.remove(id).and_then(|entry| entry.done) {
        Some(done) => {
            let _ = done.send(outcome);
            true
        }
        None => false,
    }
}

fn unclaimed(message: &str) -> Outcome {
    Ok(DesktopAnswer::Unclaimed(message.into()))
}

impl SetupRequests {
    pub fn new(surface: Arc<dyn SetupUiSurface>) -> Self {
        Self::with_timeouts(surface, CLAIM_TIMEOUT, EXECUTION_TIMEOUT)
    }

    pub fn with_timeouts(surface: Arc<dyn SetupUiSurface>, claim: Duration, execution: Duration) -> Self {
        Self { surface, claim_timeout: claim, execution_timeout: execution, pending: Mutex::new(HashMap::new()) }
    }

    fn finish(&self, id: &str, outcome: Outcome) -> bool {
        end(&mut self.pending.lock().expect("setup requests"), id, outcome)
    }

    /// A Desktop window's socket went live on the app feed: it is told each status read still open to a claim.
    pub fn window_opened(&self, window: ConnectionId) {
        let now = Instant::now();
        let mut pending = self.pending.lock().expect("setup requests");
        for (id, entry) in pending.iter_mut() {
            let open = entry.thread.is_none() && entry.owner.is_none() && entry.claim_by > now;
            if open && !entry.told.contains(&window) && self.surface.notify_window(window, id) {
                entry.told.push(window);
            }
        }
    }

    /// `connection` closed, after it left the connection table. A status read its window claimed is offered again to the
    /// windows left; a request that no window told of it can still claim answers now.
    pub fn connection_closed(&self, connection: ConnectionId) {
        let now = Instant::now();
        let mut pending = self.pending.lock().expect("setup requests");
        let mut ended = Vec::new();
        for (id, entry) in pending.iter_mut() {
            entry.told.retain(|told| *told != connection);
            if entry.thread.is_none() && entry.owner.is_some() && entry.window == Some(connection) {
                entry.owner = None;
                entry.window = None;
                entry.claim_by = now + self.claim_timeout;
                entry.deadline = entry.claim_by;
                entry.told = self.surface.notify_desktop(id);
                entry.moved.notify_one();
            }
            if entry.owner.is_none() && entry.told.is_empty() {
                ended.push((id.clone(), if entry.thread.is_none() { NO_DESKTOP } else { NO_SURFACE }));
            }
        }
        for (id, message) in ended {
            end(&mut pending, &id, unclaimed(message));
        }
    }

    /// `setup/declined` from `window`: it does not show the conversation of the change it was told, and will not claim it. A
    /// change that every window told of it declined or left answers now that none shows the conversation.
    pub fn decline(&self, window: ConnectionId, id: &str) {
        let mut pending = self.pending.lock().expect("setup requests");
        let Some(entry) = pending.get_mut(id).filter(|entry| entry.thread.is_some() && entry.owner.is_none()) else {
            return;
        };
        entry.told.retain(|told| *told != window);
        if entry.told.is_empty() {
            end(&mut pending, id, unclaimed(NO_SURFACE));
        }
    }

    /// `isSetupRequestActive(id, owner)` for the calling thread.
    pub fn is_active(&self, by: Claimant<'_>, id: &str, owner: &str) -> bool {
        let pending = self.pending.lock().expect("setup requests");
        pending.get(id).is_some_and(|entry| claimed_by(entry, by, owner) && entry.thread.as_ref().is_none_or(|own| Some(own) == by.thread))
    }

    /// `claimSetupRequest(id, owner)`: `{ id, args, scope }` for the first claimant on the
    /// request's own thread, or, for a request any window may claim, from a Desktop window's
    /// socket told of it and not closed since; the claim moves the deadline to the execution window.
    pub fn claim(&self, by: Claimant<'_>, id: &str, owner: &str) -> Option<Value> {
        let mut pending = self.pending.lock().expect("setup requests");
        let entry = pending.get_mut(id)?;
        let eligible = match &entry.thread {
            Some(own) => Some(own) == by.thread,
            None => by.window.is_some_and(|window| entry.told.contains(&window)),
        };
        if entry.owner.is_some() || entry.claim_by <= Instant::now() || mixdog_js::js_trim(owner).is_empty() || !eligible {
            return None;
        }
        entry.owner = Some(owner.to_owned());
        entry.window = by.window;
        entry.deadline = Instant::now() + self.execution_timeout;
        entry.moved.notify_one();
        Some(json!({ "id": id, "args": entry.args, "scope": "desktop-host" }))
    }

    /// `completeSetupRequest(id, owner, receipt)`: `false` for an unknown request or another
    /// claimant; a receipt that is not an object is an error.
    pub fn complete(&self, by: Claimant<'_>, id: &str, owner: &str, receipt: &Value) -> Result<bool, PortError> {
        // Checked and ended under one hold of the table: a status read offered again when its claimant closed is not
        // finished by that claimant's receipt in flight.
        let mut pending = self.pending.lock().expect("setup requests");
        if !pending.get(id).is_some_and(|entry| claimed_by(entry, by, owner)) {
            return Ok(false);
        }
        // `typeof receipt === 'object'` holds for an array too, which has neither key.
        let (error, result) = match receipt {
            Value::Object(map) => (map.get("error"), map.get("result")),
            Value::Array(_) => (None, None),
            _ => return Err(PortError::Failed { capability: "setup".into(), message: "setup receipt is required".into() }),
        };
        let outcome = match error.filter(|e| truthy(e)) {
            Some(error) => Err(PortError::Failed { capability: "setup".into(), message: mixdog_js::value_to_string(error) }),
            None => Ok(DesktopAnswer::Done(result.cloned().unwrap_or(Value::Null))),
        };
        Ok(end(&mut pending, id, outcome))
    }

    /// `dispose()`: every open request fails.
    pub fn dispose(&self) {
        let ids: Vec<String> = self.pending.lock().expect("setup requests").keys().cloned().collect();
        for id in ids {
            let closed = "setup: session closed before Desktop confirmed the operation";
            self.finish(&id, Err(PortError::Failed { capability: "setup".into(), message: closed.into() }));
        }
    }
}

#[async_trait]
impl SetupDesktop for SetupRequests {
    async fn request(&self, thread: &ThreadId, args: &Value) -> Result<DesktopAnswer, PortError> {
        let any_window = args.get("action").and_then(Value::as_str) == Some("status");
        let id = uuid::Uuid::new_v4().to_string();
        let (done, outcome) = oneshot::channel();
        let moved = Arc::new(tokio::sync::Notify::new());
        let now = Instant::now();
        let none_told = {
            // Told while the table is held: a close or a decline is matched against the windows told.
            let mut pending = self.pending.lock().expect("setup requests");
            // A holder that unsubscribes between this snapshot and the session's notice is never shown the change and never
            // declines it: the change waits out its claim window, as in v1.5.0.
            let told = if any_window { self.surface.notify_desktop(&id) } else { self.surface.holders(thread) };
            let none_told = told.is_empty();
            if !none_told {
                pending.insert(
                    id.clone(),
                    Entry {
                        args: args.clone(),
                        thread: (!any_window).then(|| thread.clone()),
                        owner: None,
                        window: None,
                        told,
                        claim_by: now + self.claim_timeout,
                        deadline: now + self.claim_timeout,
                        done: Some(done),
                        moved: moved.clone(),
                    },
                );
            }
            none_told
        };
        if none_told {
            return Ok(DesktopAnswer::Unclaimed(if any_window { NO_DESKTOP } else { NO_SURFACE }.into()));
        }
        let _guard = Pending { requests: self, id: id.clone() };
        let not_claimed = if any_window {
            NOT_ANSWERED
        } else {
            if !self.surface.notify(thread, &id, self.claim_timeout).await {
                return Ok(DesktopAnswer::Unclaimed(NO_SURFACE.into()));
            }
            NOT_CLAIMED
        };
        tokio::pin!(outcome);
        // Whether the session was told the request can no longer be claimed; the windows told of one any of them may
        // claim keep nothing to settle.
        let mut settled = any_window;
        let answer = loop {
            let (deadline, is_claimed) = {
                let pending = self.pending.lock().expect("setup requests");
                // Finished while this task was not polling: its outcome is already sent.
                pending.get(&id).map_or((Instant::now(), false), |entry| (entry.deadline, entry.owner.is_some()))
            };
            tokio::select! {
                biased;
                result = &mut outcome => {
                    break result.unwrap_or_else(|_| Ok(DesktopAnswer::Unclaimed(not_claimed.into())));
                }
                // A claim, or a status read offered again, moved the deadline: the session stops showing a claimed change,
                // and the wait goes on to the new deadline.
                () = moved.notified() => {
                    if !settled {
                        self.surface.settled(thread, &id).await;
                        settled = true;
                    }
                    continue;
                }
                () = mixdog_rt::time::sleep_until(deadline) => {
                    let (now_claimed, now_deadline) = {
                        let pending = self.pending.lock().expect("setup requests");
                        pending.get(&id).map_or((is_claimed, deadline), |e| (e.owner.is_some(), e.deadline))
                    };
                    if now_deadline > Instant::now() {
                        continue;
                    }
                    if now_claimed {
                        break Err(PortError::Failed {
                            capability: "setup".into(),
                            message: "setup: Desktop did not return a receipt. The operation may still be running; inspect its state before retrying.".into(),
                        });
                    }
                    break Ok(DesktopAnswer::Unclaimed(not_claimed.into()));
                }
            }
        };
        if !settled {
            self.surface.settled(thread, &id).await;
        }
        answer
    }
}

/// The claimant's side as the three `config/*SetupRequest` methods and a window's `setup/declined`, over the broker the setup
/// tool's desktop requests go through. A change belongs to the thread the call names, a status read to the Desktop window
/// connection that claims it.
pub struct SetupRequestsService {
    requests: Arc<SetupRequests>,
}

const SETUP_DECLINED: &str = "setup/declined";
const SETUP_REQUEST_METHODS: &[&str] = &["config/isSetupRequestActive", "config/claimSetupRequest", "config/completeSetupRequest", SETUP_DECLINED];

impl SetupRequestsService {
    pub fn new(requests: Arc<SetupRequests>) -> Self {
        Self { requests }
    }
}

fn text(params: &Value, key: &'static str) -> Result<String, CoreError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| CoreError::InvalidParams { path: format!("params.{key}").into(), expected: "string".into() })
}

#[async_trait]
impl DomainService for SetupRequestsService {
    fn methods(&self) -> &'static [&'static str] {
        SETUP_REQUEST_METHODS
    }

    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        let params = &req.params;
        let id = text(params, "id")?;
        let owner = text(params, "owner")?;
        // A call without a thread has no session: only a request any window may claim is its.
        let thread = params.get("threadId").and_then(Value::as_str).map(ThreadId::from);
        let window = match req.ctx.caller {
            Caller::Connection(connection) if req.ctx.window.is_some() && req.ctx.origin != Origin::Relay => Some(connection),
            _ => None,
        };
        let by = Claimant { thread: thread.as_ref(), window };
        let value = match req.method.as_str() {
            "config/isSetupRequestActive" => json!(self.requests.is_active(by, &id, &owner)),
            "config/claimSetupRequest" => self.requests.claim(by, &id, &owner).unwrap_or(Value::Null),
            "config/completeSetupRequest" => {
                let receipt = params.get("receipt").cloned().unwrap_or(Value::Null);
                match self.requests.complete(by, &id, &owner, &receipt) {
                    Ok(done) => json!(done),
                    Err(PortError::Failed { message, .. }) => {
                        return Err(mixdog_core_base::support::failed("config", message));
                    }
                    Err(other) => unreachable!("complete fails only on the receipt: {other:?}"),
                }
            }
            other => return Err(mixdog_core_base::support::wrong_method("setup requests", other)),
        };
        Ok(Reply::Value(value))
    }

    fn notify(&self, method: Method, params: Value, from: ConnectionId) -> Admit {
        if method.as_str() == SETUP_DECLINED
            && let Some(id) = params.get("id").and_then(Value::as_str)
        {
            self.requests.decline(from, id);
        }
        Admit::Accepted
    }
}

#[cfg(test)]
mod tests;
