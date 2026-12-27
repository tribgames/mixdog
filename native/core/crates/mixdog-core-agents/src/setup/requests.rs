//! The desktop-host setup requests (`setup-tool/ui-requests.mjs`): one addressed request, one
//! desktop claimant, one receipt. A request nobody claims in time changes nothing and answers
//! [`DesktopAnswer::Unclaimed`] (`SETUP_DESKTOP_UNCLAIMED`), so a caller with a runtime-only route may still take
//! it. The three `config/*SetupRequest` methods are the claimant's side.
//!
//! A change goes to the windows that show the calling conversation. A read-only `status` reads the Desktop host's own
//! state, so any window of the Desktop answers it whatever conversation it shows: a conversation driven from a paired
//! phone is shown in no Desktop window.
//!
//! A page to open (`open`) goes to one app that shows the conversation: the phone in the person's hands, else a Desktop
//! window, else the terminal app. The first told that claims it answers for the person looking at it, also when it cannot
//! open the page; the next kind is asked only when every app of this one said that it does not show the conversation.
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
use mixdog_protocol::ThreadId;
use mixdog_tools::orch::util::PortError;
use serde_json::Value;
use serde_json::json;
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::DesktopAnswer;
use super::SetupDesktop;
use super::settings::truthy;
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
    /// The paired phones in whose hands `thread` is: each shows the conversation in the foreground.
    fn phones(&self, thread: &ThreadId) -> Vec<ConnectionId>;
    /// The terminal app that shows `thread`.
    fn terminal(&self, thread: &ThreadId) -> Option<ConnectionId>;
    /// Asks the app `to` to open the page `target` for `thread`; whether it was told (an app that declared no `openPages` is
    /// not).
    fn tell_open(&self, to: ConnectionId, request_id: &str, thread: &ThreadId, target: &str) -> bool;
}

pub const CLAIM_TIMEOUT: Duration = Duration::from_secs(15);
pub const EXECUTION_TIMEOUT: Duration = Duration::from_secs(900);

type Outcome = Result<DesktopAnswer, PortError>;

/// Who may claim a request.
enum Audience {
    /// A change: the windows of its conversation.
    Conversation(ThreadId),
    /// A status read: any Desktop window.
    AnyWindow,
    /// A page to open: the apps told of it, which show its conversation.
    Shown,
}

struct Entry {
    args: Value,
    audience: Audience,
    owner: Option<String>,
    /// The connection that claimed it, when the claim came from one.
    connection: Option<ConnectionId>,
    /// The connections told of it that may still claim it.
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

/// Who calls a claimant method: the thread the call names, and the calling connection. A status read and a page to open are
/// claimed only from a connection told of them, and no paired phone is told a status read.
#[derive(Clone, Copy, Debug, Default)]
pub struct Claimant<'a> {
    pub thread: Option<&'a ThreadId>,
    pub connection: Option<ConnectionId>,
}

/// Whether `by` holds the claim of `entry`: its owner, and unless it is a conversation's change, the connection that claimed it.
fn claimed_by(entry: &Entry, by: Claimant<'_>, owner: &str) -> bool {
    let same = || entry.connection.is_some() && entry.connection == by.connection;
    entry.owner.as_deref() == Some(owner) && (matches!(entry.audience, Audience::Conversation(_)) || same())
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
            let open = matches!(entry.audience, Audience::AnyWindow) && entry.owner.is_none() && entry.claim_by > now;
            if open && !entry.told.contains(&window) && self.surface.notify_window(window, id) {
                entry.told.push(window);
            }
        }
    }

    /// `connection` closed, after it left the connection table. A status read its window claimed is offered again to the
    /// windows left; a page it was opening is not known to be open; a request that no window told of it can still claim answers now.
    pub fn connection_closed(&self, connection: ConnectionId) {
        let now = Instant::now();
        let mut pending = self.pending.lock().expect("setup requests");
        let mut ended: Vec<(String, Outcome)> = Vec::new();
        for (id, entry) in pending.iter_mut() {
            entry.told.retain(|told| *told != connection);
            let claimant = entry.owner.is_some() && entry.connection == Some(connection);
            match entry.audience {
                Audience::AnyWindow if claimant => {
                    entry.owner = None;
                    entry.connection = None;
                    entry.claim_by = now + self.claim_timeout;
                    entry.deadline = entry.claim_by;
                    entry.told = self.surface.notify_desktop(id);
                    entry.moved.notify_one();
                }
                Audience::Shown if claimant => ended.push((id.clone(), Ok(DesktopAnswer::Done(json!({ "opened": false }))))),
                _ => {}
            }
            if entry.owner.is_none() && entry.told.is_empty() {
                ended.push((id.clone(), unclaimed(if matches!(entry.audience, Audience::AnyWindow) { NO_DESKTOP } else { NO_SURFACE })));
            }
        }
        for (id, outcome) in ended {
            end(&mut pending, &id, outcome);
        }
    }

    /// `setup/declined` from `window`: it does not show the conversation of the change or the page it was told, and will not
    /// claim it. One that every window told of it declined or left answers now that none shows the conversation.
    pub fn decline(&self, window: ConnectionId, id: &str) {
        let mut pending = self.pending.lock().expect("setup requests");
        let Some(entry) = pending.get_mut(id).filter(|entry| !matches!(entry.audience, Audience::AnyWindow) && entry.owner.is_none()) else {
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
        pending.get(id).is_some_and(|entry| {
            let own = match &entry.audience {
                Audience::Conversation(own) => Some(own) == by.thread,
                Audience::AnyWindow | Audience::Shown => true,
            };
            own && claimed_by(entry, by, owner)
        })
    }

    /// `claimSetupRequest(id, owner)`: `{ id, args, scope }` for the first claimant on the
    /// request's own thread, or, for a status read or a page to open, from a connection told of it
    /// and not closed since; the claim moves the deadline to the execution window.
    pub fn claim(&self, by: Claimant<'_>, id: &str, owner: &str) -> Option<Value> {
        let mut pending = self.pending.lock().expect("setup requests");
        let entry = pending.get_mut(id)?;
        let eligible = match &entry.audience {
            Audience::Conversation(own) => Some(own) == by.thread,
            Audience::AnyWindow | Audience::Shown => by.connection.is_some_and(|connection| entry.told.contains(&connection)),
        };
        if entry.owner.is_some() || entry.claim_by <= Instant::now() || mixdog_js::js_trim(owner).is_empty() || !eligible {
            return None;
        }
        entry.owner = Some(owner.to_owned());
        entry.connection = by.connection;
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
        let outcome = match error.filter(|e| truthy(Some(e))) {
            Some(error) => Err(PortError::Failed { capability: "setup".into(), message: mixdog_js::value_to_string(error) }),
            None => Ok(DesktopAnswer::Done(result.cloned().unwrap_or(Value::Null))),
        };
        Ok(end(&mut pending, id, outcome))
    }

    /// Asks `apps` to open the page `target` for `thread`: whether the first that claims it opened it. `None` when none of
    /// them shows the conversation; an app that could not be asked or did not answer may be the one the person looks at.
    async fn ask_open(&self, thread: &ThreadId, target: &str, apps: Vec<ConnectionId>) -> Option<bool> {
        if apps.is_empty() {
            return None;
        }
        let asked = apps.len();
        let id = uuid::Uuid::new_v4().to_string();
        let (done, outcome) = oneshot::channel();
        let moved = Arc::new(tokio::sync::Notify::new());
        let all_told;
        {
            let mut pending = self.pending.lock().expect("setup requests");
            let told: Vec<ConnectionId> = apps.into_iter().filter(|to| self.surface.tell_open(*to, &id, thread, target)).collect();
            if told.is_empty() {
                return Some(false);
            }
            all_told = told.len() == asked;
            let args = json!({ "action": "open", "target": target });
            pending.insert(id.clone(), self.entry(args, Audience::Shown, told, done, &moved));
        }
        let _guard = Pending { requests: self, id: id.clone() };
        match self.outcome(&id, outcome, &moved, NOT_ANSWERED, None).await {
            Ok(DesktopAnswer::Done(done)) => Some(done["opened"] == true),
            Ok(DesktopAnswer::Unclaimed(message)) if all_told && message == NO_SURFACE => None,
            _ => Some(false),
        }
    }

    fn entry(&self, args: Value, audience: Audience, told: Vec<ConnectionId>, done: oneshot::Sender<Outcome>, moved: &Arc<tokio::sync::Notify>) -> Entry {
        let claim_by = Instant::now() + self.claim_timeout;
        Entry { args, audience, owner: None, connection: None, told, claim_by, deadline: claim_by, done: Some(done), moved: moved.clone() }
    }

    /// Waits for the request `id` to be answered or to run out of its time. `shown`: the conversation that shows it until it
    /// can no longer be claimed.
    async fn outcome(
        &self,
        id: &str,
        outcome: oneshot::Receiver<Outcome>,
        moved: &tokio::sync::Notify,
        not_claimed: &str,
        mut shown: Option<&ThreadId>,
    ) -> Outcome {
        tokio::pin!(outcome);
        let answer = loop {
            let (deadline, is_claimed) = {
                let pending = self.pending.lock().expect("setup requests");
                // Finished while this task was not polling: its outcome is already sent.
                pending.get(id).map_or((Instant::now(), false), |entry| (entry.deadline, entry.owner.is_some()))
            };
            tokio::select! {
                biased;
                result = &mut outcome => {
                    break result.unwrap_or_else(|_| Ok(DesktopAnswer::Unclaimed(not_claimed.into())));
                }
                // A claim, or a status read offered again, moved the deadline: the session stops showing a claimed change,
                // and the wait goes on to the new deadline.
                () = moved.notified() => {
                    if let Some(thread) = shown.take() {
                        self.surface.settled(thread, id).await;
                    }
                    continue;
                }
                () = mixdog_rt::time::sleep_until(deadline) => {
                    let (now_claimed, now_deadline) = {
                        let pending = self.pending.lock().expect("setup requests");
                        pending.get(id).map_or((is_claimed, deadline), |e| (e.owner.is_some(), e.deadline))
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
        if let Some(thread) = shown {
            self.surface.settled(thread, id).await;
        }
        answer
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
        let none_told = {
            // Told while the table is held: a close or a decline is matched against the windows told.
            let mut pending = self.pending.lock().expect("setup requests");
            // A holder that unsubscribes between this snapshot and the session's notice is never shown the change and never
            // declines it: the change waits out its claim window, as in v1.5.0.
            let (told, audience) = if any_window {
                (self.surface.notify_desktop(&id), Audience::AnyWindow)
            } else {
                (self.surface.holders(thread), Audience::Conversation(thread.clone()))
            };
            let none_told = told.is_empty();
            if !none_told {
                pending.insert(id.clone(), self.entry(args.clone(), audience, told, done, &moved));
            }
            none_told
        };
        if none_told {
            return Ok(DesktopAnswer::Unclaimed(if any_window { NO_DESKTOP } else { NO_SURFACE }.into()));
        }
        let _guard = Pending { requests: self, id: id.clone() };
        if any_window {
            // The windows told of a status read keep nothing to settle.
            return self.outcome(&id, outcome, &moved, NOT_ANSWERED, None).await;
        }
        if !self.surface.notify(thread, &id, self.claim_timeout).await {
            return Ok(DesktopAnswer::Unclaimed(NO_SURFACE.into()));
        }
        self.outcome(&id, outcome, &moved, NOT_CLAIMED, Some(thread)).await
    }

    /// The app in the person's hands comes first: a phone reports what it shows in the foreground, while a window may show the
    /// conversation on a desk nobody sits at.
    async fn open(&self, thread: &ThreadId, target: &str) -> bool {
        if let Some(opened) = self.ask_open(thread, target, self.surface.phones(thread)).await {
            return opened;
        }
        if let Some(opened) = self.ask_open(thread, target, self.surface.holders(thread)).await {
            return opened;
        }
        self.ask_open(thread, target, self.surface.terminal(thread).into_iter().collect()).await.unwrap_or(false)
    }
}

/// The claimant's side as the three `config/*SetupRequest` methods and a window's `setup/declined`, over the broker the setup
/// tool's desktop requests go through. A change belongs to the thread the call names, a status read and a page to open to the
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
        // A call without a thread has no session: no conversation's change is its.
        let thread = params.get("threadId").and_then(Value::as_str).map(ThreadId::from);
        let connection = match req.ctx.caller {
            Caller::Connection(connection) => Some(connection),
            _ => None,
        };
        let by = Claimant { thread: thread.as_ref(), connection };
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
