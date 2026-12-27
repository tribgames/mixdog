use mixdog_rt::CancellationToken;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use mixdog_connections::notifier::{AnswerWatch, AttachmentKind, FinalAnswers, Settled, TurnEnd, TurnFacts, WatchWake};
use mixdog_core_api::domain::approval::ApprovalKind;
use mixdog_core_api::host::{HostCapability, HostChannel};
use mixdog_core_api::ids::Method;
use mixdog_core_api::server_request::PendingServerRequest;
use mixdog_core_domains::notify::decision::{Conversation, DESKTOP_HOLD_MS, Event, Origin, Requester, SessionFields};
use mixdog_core_domains::notify::engine::{Audience, HostToast, NotificationEngine, PushApproval, PushRequest, PushSchedule, ThreadEvent};
use mixdog_core_domains::notify::service::{AudienceSource, PushSink};
use mixdog_core_session::session::approval_notification::allow_once_decision;
use mixdog_core_session::session::delegation::AgentNames;
use mixdog_protocol::ThreadSummary;
use mixdog_services::task_reports::chain::sessions_with_pending_work;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// The longest session title a notification carries (UTF-16 units, the last of them an ellipsis when cut).
const TITLE_UNITS: usize = 80;
const SHOW: Method = Method("host/notification/show");
const CLOSE: Method = Method("host/notification/close");
/// The body of an error notification the phones read: this process has no UI language, so it is English.
const TURN_FAILED_PUSH_TEXT: &str = "The turn stopped with an error.";
/// The body of a question's push.
const QUESTION_PUSH_TEXT: &str = "에이전트가 질문했습니다";
const DEFAULT_TITLE: &str = "Mixdog";

/// Browser cards have a separate session-mark feed and must never enter actionable push production.
pub fn notification_card(req: &PendingServerRequest) -> Option<Value> {
    if req.method == ApprovalKind::Browser.method() {
        return None;
    }
    let frame: Value = serde_json::from_slice(&req.frame).ok()?;
    frame.pointer("/params/card").filter(|card| card.is_object()).cloned()
}

/// What a session waits on: a tool approval, or an ask_user question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    Approval,
    Question,
}

/// The fixed texts of a toast, in this PC's UI language at the moment it shows.
pub trait ProducerTexts: Send + Sync {
    /// The body of an error notification.
    fn turn_failed(&self) -> String;
    /// "{name} · …" of a wait notification.
    fn waiting(&self, wait: Wait) -> String;
    /// This PC's word for an attachment-only session title (`[Image]`, ...).
    fn attachment_label(&self, kind: AttachmentKind) -> String;
}

/// The agent that owns an unattended run of a session (`runOwnerOf`): the override of that bot reaches the session's notifications.
#[async_trait]
pub trait RunOwners: Send + Sync {
    async fn owner_of(&self, session_id: &str) -> Option<String>;
}

/// On-demand catalog lookup for a session whose wait or blocked goal arrives before any live row update.
#[async_trait]
pub trait ThreadSummaries: Send + Sync {
    async fn summary(&self, session_id: &str) -> Result<Option<ThreadSummary>, String>;
}

/// What the producer decides with and delivers through.
pub struct ProducerEnv {
    pub engine: Arc<NotificationEngine>,
    pub audience: Arc<dyn AudienceSource>,
    pub host: Arc<dyn HostChannel>,
    pub push: Arc<dyn PushSink>,
    pub answers: Arc<dyn FinalAnswers>,
    pub names: Arc<dyn AgentNames>,
    pub owners: Arc<dyn RunOwners>,
    pub texts: Arc<dyn ProducerTexts>,
    /// Off once the host is closing: nothing more is told.
    pub enabled: Arc<dyn Fn() -> bool + Send + Sync>,
    pub now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// `[mixdog-turn-notification] <detail>` in the daemon log.
    pub log: Arc<dyn Fn(&str) + Send + Sync>,
}

/// One session's state update (the desktop's `DesktopSessionStateUpdate`): the approval it shows now and the goal it is blocked on.
#[derive(Clone, Debug, Default)]
pub struct SessionWait {
    pub session_id: String,
    /// The tool approval or question the session shows (`toolApproval`: `id`, `kind`, `surfaceSessionId`, ...).
    pub approval: Option<Value>,
    /// A blocked goal's identity (`<goal id>:blocked:<blocker>`).
    pub blocked_goal: Option<String>,
    /// The state was re-emitted retained state (`frameSource: 'replay'`), not a change.
    pub replay: bool,
}

/// A question a running command asks the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandPrompt {
    pub id: String,
    /// The conversation that shows it.
    pub thread: String,
}

enum Msg {
    Row(Box<ThreadSummary>),
    SeedRow(Box<ThreadSummary>),
    RowGone(String),
    Pool(Vec<Value>),
    State(Box<SessionWait>),
    Approval {
        session_id: String,
        approval: Option<Value>,
        replay: bool,
    },
    Goal {
        session_id: String,
        key: Option<String>,
    },
    /// The questions running commands ask now.
    Prompts(Vec<CommandPrompt>),
    HostAttached,
    /// The final-answer watcher's own timers and reads.
    Watch(WatchWake),
    /// The name of the bot a wait is told under was read (`None`: this PC's toast is not owed, the approval was told already).
    WaitNamed {
        tell: Box<WaitTell>,
        name: Option<String>,
    },
    /// The hold of the devices that wait for this PC to be idle ended.
    HoldDue {
        event: Box<ThreadEvent>,
        held: HashSet<String>,
        due: Delivery,
    },
    /// On-demand metadata lookup for an uncached session whose child work settled via `agent_pool`.
    PoolEnded {
        session_id: String,
        end: TurnEnd,
        row: Result<Option<Box<Row>>, ()>,
        due: Delivery,
    },
}

#[derive(Default)]
struct InputGate {
    follower: Option<Arc<GoalFollower>>,
    active_seeds: usize,
    seed_touched: HashSet<String>,
}

/// What feeds the producer. Cloned freely; sending after the producer ended is a no-op.
#[derive(Clone)]
pub struct NotifierInput(mpsc::UnboundedSender<Msg>, Arc<Mutex<InputGate>>);

/// Scoped initial-seed handle: any live `row` or `row_gone` landing while alive supersedes late
/// seed rows, and the temporary tracking set is cleared as soon as seeding finishes.
pub struct CatalogSeed {
    input: NotifierInput,
}

impl CatalogSeed {
    /// Whether a live update or deletion already arrived for `session_id` since seeding began.
    pub fn is_touched(&self, session_id: &str) -> bool {
        let gate = self.input.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        gate.seed_touched.contains(session_id)
    }

    /// Feeds one persisted initial row unless a live update or deletion has already superseded it.
    pub fn row(&self, row: ThreadSummary) {
        let session = row.id.as_str().to_owned();
        if session.is_empty() {
            return;
        }
        let gate = self.input.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if gate.seed_touched.contains(&session) {
            return;
        }
        let _ = self.input.0.send(Msg::SeedRow(Box::new(row)));
        if let Some(follower) = gate.follower.as_ref() {
            follower.observe(&session);
        }
    }
}

impl Drop for CatalogSeed {
    fn drop(&mut self) {
        let mut gate = self.input.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        gate.active_seeds = gate.active_seeds.saturating_sub(1);
        if gate.active_seeds == 0 {
            gate.seed_touched.clear();
            gate.seed_touched.shrink_to_fit();
        }
    }
}

#[async_trait]
trait GoalSnapshots: Send + Sync {
    async fn snapshot(&self, session: &str) -> Result<Option<Value>, String>;
}

#[async_trait]
impl GoalSnapshots for mixdog_core_goal::goal::GoalRuntime {
    async fn snapshot(&self, session: &str) -> Result<Option<Value>, String> {
        self.snapshot(session).await.map(|goal| goal.map(Value::Object)).map_err(|error| error.to_string())
    }
}

/// Monotonic revision per observed session: deleted sessions leave `sessions` while `next`
/// keeps climbing so an in-flight snapshot from before deletion can never match a later one.
#[derive(Default)]
struct GoalRevisions {
    next: u64,
    sessions: HashMap<String, (u64, bool)>,
}

/// Subscribe first, then seed each catalog session. A changed or deleted session increments its
/// revision under the same lock as publication, so a slow snapshot can never overwrite it.
struct GoalFollower {
    source: Arc<dyn GoalSnapshots>,
    sender: mpsc::UnboundedSender<Msg>,
    revisions: Mutex<GoalRevisions>,
    stopped: CancellationToken,
    log: Arc<dyn Fn(&str) + Send + Sync>,
}

impl GoalFollower {
    fn changed(&self, session: &str, goal: Option<&Value>) {
        let mut revisions = self.revisions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        revisions.next += 1;
        let rev = revisions.next;
        if goal.is_some() || revisions.sessions.contains_key(session) {
            revisions.sessions.insert(session.to_owned(), (rev, true));
        }
        let _ = self.sender.send(Msg::Goal { session_id: session.to_owned(), key: blocked_goal_key(goal) });
    }

    fn removed(&self, session: &str) {
        let mut revisions = self.revisions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        revisions.sessions.remove(session);
    }

    #[cfg(test)]
    fn revisions_held(&self) -> usize {
        self.revisions.lock().unwrap_or_else(std::sync::PoisonError::into_inner).sessions.len()
    }

    fn observe(self: &Arc<Self>, session: &str) {
        let revision = {
            let mut revisions = self.revisions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if revisions.sessions.get(session).is_some_and(|(_, seen)| *seen) {
                return;
            }
            revisions.next += 1;
            let rev = revisions.next;
            revisions.sessions.insert(session.to_owned(), (rev, true));
            rev
        };
        let (this, session) = (self.clone(), session.to_owned());
        drop(tokio::spawn(async move {
            let snapshot = tokio::select! {
                biased;
                _ = this.stopped.cancelled() => return,
                snapshot = this.source.snapshot(&session) => snapshot,
            };
            let mut revisions = this.revisions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if revisions.sessions.get(&session) != Some(&(revision, true)) {
                return;
            }
            match snapshot {
                Ok(goal) => {
                    let _ = this.sender.send(Msg::Goal { session_id: session, key: blocked_goal_key(goal.as_ref()) });
                }
                Err(error) => {
                    // A later roster publication retries a transient read failure.
                    revisions.sessions.insert(session, (revision, false));
                    (this.log)(&format!("[mixdog-turn-notification] goal snapshot failed: {error}"));
                }
            }
        }));
    }
}

impl NotifierInput {
    /// Starts a scoped initial seed whose late rows yield to any live update or deletion.
    pub fn begin_seed(&self) -> CatalogSeed {
        let mut gate = self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        gate.active_seeds += 1;
        CatalogSeed { input: self.clone() }
    }

    #[cfg(test)]
    fn seed_touched_held(&self) -> usize {
        self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner).seed_touched.len()
    }

    /// A roster row as the catalog publishes it (every send of a thread row).
    pub fn row(&self, row: ThreadSummary) {
        let session = row.id.as_str().to_owned();
        let mut gate = self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if gate.active_seeds > 0 && !session.is_empty() {
            gate.seed_touched.insert(session.clone());
        }
        let _ = self.0.send(Msg::Row(Box::new(row)));
        if let Some(follower) = gate.follower.as_ref() {
            follower.observe(&session);
        }
    }

    /// A thread left the catalog.
    pub fn row_gone(&self, session_id: &str) {
        let mut gate = self.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if gate.active_seeds > 0 && !session_id.is_empty() {
            gate.seed_touched.insert(session_id.to_owned());
        }
        if let Some(follower) = gate.follower.as_ref() {
            follower.removed(session_id);
        }
        let _ = self.0.send(Msg::RowGone(session_id.to_owned()));
    }

    /// The whole agent pool.
    pub fn agent_pool(&self, rows: Vec<Value>) {
        let _ = self.0.send(Msg::Pool(rows));
    }

    pub fn session_state(&self, update: SessionWait) {
        let _ = self.0.send(Msg::State(Box::new(update)));
    }

    /// An approval source updates only its part of the session state; the blocked goal is preserved.
    pub fn approval_state(&self, session_id: &str, approval: Option<Value>, replay: bool) {
        let _ = self.0.send(Msg::Approval { session_id: session_id.to_owned(), approval, replay });
    }

    /// A goal source updates only its part of the session state; the shown approval is preserved.
    pub fn goal_state(&self, session_id: &str, key: Option<String>) {
        let _ = self.0.send(Msg::Goal { session_id: session_id.to_owned(), key });
    }

    /// The questions running commands ask now, all of them: a new one is told as an agent's question is, one that is gone no more.
    pub fn command_prompts(&self, prompts: Vec<CommandPrompt>) {
        let _ = self.0.send(Msg::Prompts(prompts));
    }

    /// A desktop host attached: the toasts that waited for one are shown.
    pub fn host_attached(&self) {
        let _ = self.0.send(Msg::HostAttached);
    }
}

/// The running producer; dropping it stops it.
pub struct SessionNotifier {
    task: JoinHandle<()>,
    ctx: Arc<Ctx>,
    input: NotifierInput,
    goal_subscription: Option<mixdog_core_goal::goal::Subscription>,
    goal_log: Arc<dyn Fn(&str) + Send + Sync>,
}

impl SessionNotifier {
    /// Starts producing. Must be called inside a tokio runtime.
    pub fn start(env: ProducerEnv) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let goal_log = env.log.clone();
        let ctx = Arc::new(Ctx::new(env, tx.clone()));
        let notifier = Notifier::new(ctx.clone());
        Self { task: tokio::spawn(notifier.run(rx)), ctx, input: NotifierInput(tx, Arc::default()), goal_subscription: None, goal_log }
    }

    /// Connects on-demand catalog summary lookup for waits and goals arriving before a live row update. Set once.
    pub fn set_summaries(&self, summaries: Arc<dyn ThreadSummaries>) {
        let _ = self.ctx.summaries.set(summaries);
    }

    /// Keep the goal listener for this producer's lifetime. Rebinding drops the former listener.
    pub fn follow_goals(&mut self, goals: Arc<mixdog_core_goal::goal::GoalRuntime>) {
        let follower = Arc::new(GoalFollower {
            source: goals.clone(),
            sender: self.input.0.clone(),
            revisions: Mutex::default(),
            stopped: CancellationToken::new(),
            log: self.goal_log.clone(),
        });
        let listener = follower.clone();
        self.goal_subscription = Some(goals.subscribe(move |event| {
            let goal = event.goal.clone().map(Value::Object);
            listener.changed(&event.session_id, goal.as_ref());
        }));
        let mut gate = self.input.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(previous) = gate.follower.replace(follower) {
            previous.stopped.cancel();
        }
    }

    pub fn input(&self) -> NotifierInput {
        self.input.clone()
    }
}

impl Drop for SessionNotifier {
    fn drop(&mut self) {
        if let Some(follower) = self.input.1.lock().unwrap_or_else(std::sync::PoisonError::into_inner).follower.take() {
            follower.stopped.cancel();
        }
        self.task.abort();
    }
}

/// What the producer keeps of a roster row.
#[derive(Clone)]
struct Row {
    id: String,
    /// A room's own name, else the session's title (a bot's home chat is renamed to its bot when told).
    title: String,
    /// `title || preview`: the title a phone's wait push carries.
    push_title: String,
    archived: bool,
    agent_session: bool,
    working: bool,
    lead_busy: bool,
    agent_home: Option<String>,
    fields: SessionFields,
    message_count: i64,
    read_message_count: i64,
}

fn clip_title(text: &str) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if mixdog_js::utf16_len(&one_line) <= TITLE_UNITS {
        return one_line;
    }
    format!("{}…", mixdog_js::slice_utf16(&one_line, TITLE_UNITS - 1))
}

impl Row {
    fn of(summary: &ThreadSummary) -> Self {
        let room = |key: &str| summary.agent_room.as_ref().and_then(|room| room.get(key)).and_then(Value::as_str).map(str::to_owned);
        let origin = match summary.source_type.as_deref() {
            Some("schedule") => Some(Origin::Schedule),
            Some("webhook") => Some(Origin::Webhook),
            _ => None,
        };
        let title = [room("name").unwrap_or_default(), summary.title.clone(), summary.preview.clone()]
            .into_iter()
            .find(|text| !text.is_empty())
            .map(|text| clip_title(&text))
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| DEFAULT_TITLE.to_owned());
        Self {
            id: summary.id.as_str().to_owned(),
            title,
            push_title: [summary.title.clone(), summary.preview.clone()].into_iter().find(|text| !text.is_empty()).unwrap_or_default(),
            archived: summary.archived == Some(true),
            agent_session: summary.agent_session == Some(true),
            working: [summary.working, summary.lead_working, summary.agent_working].contains(&Some(true)),
            lead_busy: summary.lead_working.or(summary.working).unwrap_or(false),
            agent_home: summary.agent_home.clone().filter(|home| !home.is_empty()),
            fields: SessionFields {
                agent_home: summary.agent_home.clone(),
                agent_room_id: room("id"),
                task_agent: summary.task_agent.as_deref().is_some_and(|agent| !agent.is_empty()),
                agent_mode: summary.session_mode.as_deref() == Some("agent"),
                origin,
                run_owner: None,
            },
            message_count: summary.message_count,
            read_message_count: summary.read_message_count.unwrap_or(0),
        }
    }

    fn facts(&self) -> TurnFacts {
        TurnFacts { working: self.working, lead_busy: self.lead_busy, silent: self.archived || self.agent_session }
    }

    /// The host's shared read cursor: a turn is unread while its messages run past it.
    fn unread(&self) -> bool {
        self.read_message_count < self.message_count
    }
}

/// What a toast of a finished turn needs of its session.
struct Completion {
    session_id: String,
    title: String,
    agent_home: Option<String>,
    fields: SessionFields,
}

impl Completion {
    fn of(row: &Row) -> Self {
        Self { session_id: row.id.clone(), title: row.title.clone(), agent_home: row.agent_home.clone(), fields: row.fields.clone() }
    }
}

/// One occurrence of an event. Reusing a goal key or approval ID never revives an old delivery.
#[derive(Clone)]
struct Delivery {
    target: String,
    /// The approval or question told, which its toast is closed by ([`Ctx::close_toast`]).
    wait: Option<String>,
    live: Arc<Mutex<bool>>,
    cancel: CancellationToken,
}

impl Delivery {
    fn new(target: String) -> Self {
        Self { target, wait: None, live: Arc::new(Mutex::new(true)), cancel: CancellationToken::new() }
    }
    fn invalidate(&self) {
        *self.live.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = false;
        self.cancel.cancel();
    }
    fn current(&self) -> bool {
        *self.live.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    async fn run(&self, future: impl std::future::Future<Output = ()>) {
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => {},
            _ = future => {},
        }
    }
    /// Serialize synchronous host sends / pending-toast insertion with invalidation.
    fn while_current<T>(&self, send: impl FnOnce() -> T) -> Option<T> {
        let live = self.live.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if *live { Some(send()) } else { None }
    }
}

/// One wait to tell: the approval of `origin`'s state. This PC's toast names the chat `target` it is answered in, and is
/// told once per approval (`announce`); a paired phone is told once per session that shows the approval, under that session.
struct WaitTell {
    origin: String,
    delivery: Delivery,
    target: String,
    key: String,
    wait: Wait,
    announce: bool,
    allow_once: bool,
    /// The origin session's own title and conversation: the phone's push is about it.
    origin_title: String,
    origin_fields: SessionFields,
    agent_home: Option<String>,
    fields: SessionFields,
}

/// Everything a delivery needs; shared by the task that decides and the tasks that tell.
struct Ctx {
    env: ProducerEnv,
    wake: mpsc::UnboundedSender<Msg>,
    pending_toasts: Mutex<HashMap<String, Delivery>>,
    summaries: std::sync::OnceLock<Arc<dyn ThreadSummaries>>,
}

/// `turn-notification-<step> {details}`: the line of one step of a notification.
fn step_line(step: &str, details: &Value) -> String {
    format!("turn-notification-{step} {details}")
}

fn placeholder_kind(title: &str) -> Option<AttachmentKind> {
    match title.trim().to_lowercase().as_str() {
        "[image]" => Some(AttachmentKind::Image),
        "[video]" => Some(AttachmentKind::Video),
        "[file]" => Some(AttachmentKind::File),
        _ => None,
    }
}

fn english_label(kind: AttachmentKind) -> &'static str {
    match kind {
        AttachmentKind::Image => "Image",
        AttachmentKind::Video => "Video",
        AttachmentKind::File => "File",
    }
}

impl Ctx {
    fn new(env: ProducerEnv, wake: mpsc::UnboundedSender<Msg>) -> Self {
        Self { env, wake, pending_toasts: Mutex::default(), summaries: std::sync::OnceLock::new() }
    }

    async fn lookup_row_result(&self, session_id: &str) -> Result<Option<Row>, ()> {
        let Some(summaries) = self.summaries.get() else { return Ok(None) };
        match summaries.summary(session_id).await {
            Ok(Some(summary)) => Ok(Some(Row::of(&summary))),
            Ok(None) => Ok(None),
            Err(error) => {
                self.log(&format!("row {session_id} lookup failed: {error}"));
                Err(())
            }
        }
    }

    async fn lookup_row(&self, session_id: &str) -> Option<Row> {
        self.lookup_row_result(session_id).await.ok().flatten()
    }

    fn enabled(&self) -> bool {
        (self.env.enabled)()
    }

    fn log(&self, detail: &str) {
        (self.env.log)(&format!("[mixdog-turn-notification] {detail}"));
    }

    /// One step of a notification, as the desktop's diagnostics log wrote it (`turn-notification-<step>`).
    fn step(&self, step: &str, details: Value) {
        self.log(&step_line(step, &details));
    }

    /// A session title as people read it on this PC: the attachment placeholder in this PC's language.
    fn toast_title(&self, title: &str) -> String {
        placeholder_kind(title).map_or_else(|| title.to_owned(), |kind| self.env.texts.attachment_label(kind))
    }

    /// The same for a phone: this process has no UI language, so it is English.
    fn push_title(title: &str) -> String {
        placeholder_kind(title).map_or_else(|| title.to_owned(), |kind| english_label(kind).to_owned())
    }

    /// A bot's display name for its home chat; `None` when the chat is not a bot's or the bot has no name.
    async fn bot_name(&self, agent_home: Option<&str>) -> Option<String> {
        let name = self.env.names.name(agent_home?).await;
        (!name.is_empty()).then_some(name)
    }

    async fn conversation(&self, session_id: &str, fields: &SessionFields) -> Conversation {
        let run_owner = self.env.owners.owner_of(session_id).await.filter(|owner| !owner.is_empty());
        Conversation::of(session_id, &SessionFields { run_owner, ..fields.clone() })
    }

    fn show(&self, toast: &HostToast, delivery: &Delivery) {
        let sent = serde_json::to_value(toast).map_err(|error| error.to_string()).and_then(|mut params| {
            if let Some(wait) = &delivery.wait {
                params["waitId"] = json!(wait);
            }
            self.env.host.notify(HostCapability::Notifications, SHOW, params).map_err(|error| format!("{error:?}"))
        });
        if let Err(error) = sent {
            self.log(&format!("failed {error}"));
        }
    }

    /// Nothing waits for `wait` any more: the toast this PC's host shows of it goes. Its delivery is no longer current, so none
    /// follows. With no host there is no toast.
    fn close_toast(&self, wait: &str) {
        let _ = self.env.host.notify(HostCapability::Notifications, CLOSE, json!({ "waitId": wait }));
    }

    fn clear_pending_toast(&self, thread_id: &str) {
        let mut pending = self.pending_toasts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.env.engine.thread_read(thread_id);
        pending.remove(thread_id);
    }

    fn clear_pending_toast_if(&self, delivery: &Delivery) {
        let mut pending = self.pending_toasts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending.get(&delivery.target).is_some_and(|queued| Arc::ptr_eq(&queued.live, &delivery.live)) {
            self.env.engine.thread_read(&delivery.target);
            pending.remove(&delivery.target);
        }
    }

    async fn send_push(&self, request: &PushRequest) {
        if let Err(detail) = self.env.push.push(request).await {
            (self.env.log)(&format!("[mixdog-remote-push] {detail}"));
        }
    }

    /// The pushes of `event` that are due now; the devices that hold while this PC is in use are returned. With `only`, just
    /// those devices are looked at, and this PC's activity is not asked again: they hear it now.
    async fn pushes(&self, event: &ThreadEvent, audience: &mut Audience, only: Option<&HashSet<String>>, due: &Delivery) -> HashSet<String> {
        if only.is_some() {
            audience.desktop_active = false;
        }
        let mut held = HashSet::new();
        if !due.current() {
            return held;
        }
        for request in self.env.engine.pushes_of(event, audience) {
            if only.is_some_and(|only| !only.contains(&request.device_id)) {
                continue;
            }
            match request.schedule {
                PushSchedule::Now => {
                    tokio::select! {
                        biased;
                        _ = due.cancel.cancelled() => return held,
                        _ = self.send_push(&request) => {}
                    }
                }
                PushSchedule::HoldUntil(_) => {
                    held.insert(request.device_id);
                }
            }
        }
        held
    }

    /// Tells `toast` (when there is one) to this PC's host and `push` to the paired phones, then holds the phones that wait for
    /// this PC to be idle.
    async fn tell(&self, toast: Option<&ThreadEvent>, push: ThreadEvent, due: Delivery) {
        if !self.enabled() {
            return;
        }
        let mut audience = self.env.audience.audience(&push.thread_id).await;
        if !due.current() || !self.enabled() {
            return;
        }
        if let Some(toast) = toast {
            // LiveAudience exposes zero or one synthetic host, backed by HostChannel's current
            // Notifications claimant (audience.rs); these are not independently addressable hosts.
            due.while_current(|| {
                let mut pending = self.pending_toasts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let (shown, queued) = self.env.engine.toasts_with_queue(toast, &audience);
                if queued {
                    pending.insert(toast.thread_id.clone(), due.clone());
                } else if !shown.is_empty() {
                    pending.remove(&toast.thread_id);
                } else if let Some(reason) = self.env.engine.toast_refusal(toast, &audience) {
                    self.step("suppressed", json!({ "sessionId": toast.thread_id, "reason": reason.diagnostic() }));
                }
                drop(pending);
                for (_, shown) in shown {
                    self.show(&shown, &due);
                }
            });
        }
        let held = self.pushes(&push, &mut audience, None, &due).await;
        if held.is_empty() {
            return;
        }
        tokio::select! {
            biased;
            _ = due.cancel.cancelled() => return,
            _ = mixdog_rt::time::sleep(Duration::from_millis(DESKTOP_HOLD_MS)) => {}
        }
        if due.current() {
            let _ = self.wake.send(Msg::HoldDue { event: Box::new(push), held, due });
        }
    }

    /// The second look at the devices that were held: they hear it now unless the turn was read or the wait was answered
    /// meanwhile (the notifier checked), and unless they show the thread themselves.
    async fn tell_held(&self, event: ThreadEvent, held: HashSet<String>, due: Delivery) {
        if !self.enabled() {
            return;
        }
        let mut audience = self.env.audience.audience(&event.thread_id).await;
        self.pushes(&event, &mut audience, Some(&held), &due).await;
    }

    /// A turn's answer: the toast in this PC's words and the push in English. `requester` asked for the turn's work.
    async fn result(&self, completion: Completion, event: Event, requester: Requester, text: String, due: Delivery) {
        if !self.enabled() {
            return;
        }
        let title = self.bot_name(completion.agent_home.as_deref()).await.unwrap_or_else(|| completion.title.clone());
        let conversation = Conversation { requester, ..self.conversation(&completion.session_id, &completion.fields).await };
        let failed = event == Event::Error;
        let toast = ThreadEvent {
            thread_id: completion.session_id.clone(),
            event,
            approval: None,
            conversation,
            title: self.toast_title(&title),
            body_markdown: if failed { self.env.texts.turn_failed() } else { text.clone() },
            now_ms: (self.env.now_ms)(),
        };
        let push =
            ThreadEvent { title: Self::push_title(&title), body_markdown: if failed { TURN_FAILED_PUSH_TEXT.to_owned() } else { text }, ..toast.clone() };
        self.tell(Some(&toast), push, due).await;
    }

    async fn wait(&self, tell: WaitTell, name: Option<String>) {
        if !self.enabled() {
            return;
        }
        let (event, approval) = match tell.wait {
            Wait::Approval => (Event::Approval, Some(PushApproval { id: tell.key.clone(), allow_once: tell.allow_once })),
            Wait::Question => (Event::Question, None),
        };
        let toast = match name {
            Some(name) => Some(ThreadEvent {
                thread_id: tell.target.clone(),
                event,
                approval: None,
                conversation: self.conversation(&tell.target, &tell.fields).await,
                title: format!("{name} · {}", self.env.texts.waiting(tell.wait)),
                body_markdown: String::new(),
                now_ms: (self.env.now_ms)(),
            }),
            None => None,
        };
        let push = ThreadEvent {
            thread_id: tell.origin.clone(),
            event,
            approval,
            conversation: self.conversation(&tell.origin, &tell.origin_fields).await,
            title: Self::push_title(if tell.origin_title.is_empty() { DEFAULT_TITLE } else { &tell.origin_title }),
            body_markdown: if tell.wait == Wait::Question { QUESTION_PUSH_TEXT.to_owned() } else { String::new() },
            now_ms: (self.env.now_ms)(),
        };
        self.tell(toast.as_ref(), push, tell.delivery).await;
    }

    /// A blocked goal waits for the user: a phone is told, this PC's window shows it itself.
    async fn goal(&self, session_id: String, row: Option<(String, SessionFields)>, due: Delivery) {
        if !self.enabled() {
            return;
        }
        let (title, fields) = match row {
            Some(row) => row,
            None => self.lookup_row(&session_id).await.map(|row| (row.push_title, row.fields)).unwrap_or_default(),
        };
        if !due.current() || !self.enabled() {
            return;
        }
        let conversation = self.conversation(&session_id, &fields).await;
        let push = ThreadEvent {
            thread_id: session_id.clone(),
            event: Event::Question,
            approval: None,
            conversation,
            title: Self::push_title(if title.is_empty() { DEFAULT_TITLE } else { &title }),
            body_markdown: QUESTION_PUSH_TEXT.to_owned(),
            now_ms: (self.env.now_ms)(),
        };
        self.tell(None, push, due).await;
    }
}

struct Notifier {
    ctx: Arc<Ctx>,
    /// The turns that ended and whose answers are read.
    watch: AnswerWatch<Completion>,
    rows: HashMap<String, Row>,
    pending_work: HashSet<String>,
    /// The approval each session's state shows now.
    waits: HashMap<String, String>,
    /// The approvals already told (or refused), for as long as some session shows them.
    told: HashSet<String>,
    /// The questions running commands ask now, by id, with what tells each.
    prompts: HashMap<String, Delivery>,
    /// The blocked goal each session's state shows now.
    goals: HashMap<String, String>,
    results_live: HashMap<String, Delivery>,
    waits_live: HashMap<String, Delivery>,
    goals_live: HashMap<String, Delivery>,
    pool_ends_live: HashMap<String, Delivery>,
    /// Uncached child-work settlements whose on-demand summary lookup failed transiently, recovered on the next known row.
    deferred_pool_ends: HashMap<String, TurnEnd>,
}

impl Drop for Notifier {
    fn drop(&mut self) {
        for delivery in self
            .results_live
            .values()
            .chain(self.waits_live.values())
            .chain(self.prompts.values())
            .chain(self.goals_live.values())
            .chain(self.pool_ends_live.values())
        {
            delivery.invalidate();
        }
    }
}

impl Notifier {
    fn new(ctx: Arc<Ctx>) -> Self {
        let watch = {
            let to_loop = ctx.wake.clone();
            let log = ctx.env.log.clone();
            AnswerWatch::new(
                ctx.env.answers.clone(),
                Arc::new(move |watched| {
                    let _ = to_loop.send(Msg::Watch(watched));
                }),
                ctx.env.enabled.clone(),
                Arc::new(move |step, _, details| log(&format!("[mixdog-turn-notification] {}", step_line(step, &details)))),
            )
        };
        Self {
            ctx,
            watch,
            rows: HashMap::new(),
            pending_work: HashSet::new(),
            waits: HashMap::new(),
            told: HashSet::new(),
            prompts: HashMap::new(),
            goals: HashMap::new(),
            results_live: HashMap::new(),
            waits_live: HashMap::new(),
            goals_live: HashMap::new(),
            pool_ends_live: HashMap::new(),
            deferred_pool_ends: HashMap::new(),
        }
    }

    async fn run(mut self, mut inbox: mpsc::UnboundedReceiver<Msg>) {
        while let Some(msg) = inbox.recv().await {
            self.on_msg(msg);
        }
    }

    fn now(&self) -> i64 {
        (self.ctx.env.now_ms)()
    }

    fn on_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Row(summary) => self.on_row(&summary),
            Msg::SeedRow(summary) => self.on_seed_row(&summary),
            Msg::RowGone(id) => self.on_row_gone(&id),
            Msg::Pool(rows) => self.on_pool(&rows),
            Msg::State(update) => self.on_state(&update),
            Msg::Approval { session_id, approval, replay } => self.on_approval(&SessionWait { session_id, approval, replay, blocked_goal: None }),
            Msg::Goal { session_id, key } => {
                if !session_id.is_empty() {
                    self.on_goal(&session_id, key.as_deref());
                }
            }
            Msg::Prompts(prompts) => self.on_prompts(&prompts),
            Msg::HostAttached => self.on_host_attached(),
            Msg::Watch(wake) => {
                if let Some(settled) = self.watch.on_wake(wake) {
                    self.settled(settled);
                }
            }
            Msg::WaitNamed { tell, name } => {
                // Answered while the bot's name was read: nothing to tell.
                if self.ctx.enabled() && tell.delivery.current() && (self.waits.get(&tell.origin) == Some(&tell.key) || self.prompts.contains_key(&tell.key)) {
                    let ctx = self.ctx.clone();
                    drop(tokio::spawn(async move {
                        let delivery = tell.delivery.clone();
                        delivery.run(ctx.wait(*tell, name)).await;
                    }));
                }
            }
            Msg::HoldDue { event, held, due } => {
                if self.ctx.enabled()
                    && due.current()
                    && (!matches!(event.event, Event::Finished | Event::Error) || self.rows.get(&event.thread_id).is_some_and(Row::unread))
                {
                    let ctx = self.ctx.clone();
                    drop(tokio::spawn(async move {
                        let delivery = due.clone();
                        delivery.run(ctx.tell_held(*event, held, due)).await;
                    }));
                }
            }
            Msg::PoolEnded { session_id, end, row, due } => self.on_pool_ended(session_id, end, row, due),
        }
    }

    fn on_host_attached(&self) {
        let ready: Vec<_> = {
            let mut pending = self.ctx.pending_toasts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut deliveries = std::mem::take(&mut *pending);
            self.ctx.env.engine.host_attached().into_iter().filter_map(|toast| deliveries.remove(&toast.thread_id).map(|delivery| (toast, delivery))).collect()
        };
        // Do not hold the queue lock while taking a delivery lock: tell takes them in the reverse order.
        for (toast, delivery) in ready {
            delivery.while_current(|| self.ctx.show(&toast, &delivery));
        }
    }

    fn on_row(&mut self, summary: &ThreadSummary) {
        let row = Row::of(summary);
        if row.id.is_empty() {
            return;
        }
        // A read thread owes no toast that waited for a host.
        if !row.unread() || row.working || row.archived {
            if let Some(delivery) = self.results_live.remove(&row.id) {
                delivery.invalidate();
            }
            self.ctx.clear_pending_toast(&row.id);
        }
        if (row.working || row.archived)
            && let Some(delivery) = self.pool_ends_live.remove(&row.id)
        {
            delivery.invalidate();
        }
        let now = self.now();
        let facts = row.facts();
        let deferred = self.deferred_pool_ends.remove(&row.id);
        let ended = self
            .watch
            .observe(&row.id, &facts, now, &self.pending_work)
            .or_else(|| (!facts.working && !self.pending_work.contains(&row.id) && !facts.silent).then_some(deferred).flatten())
            .map(|end| (end, Completion::of(&row)));
        self.rows.insert(row.id.clone(), row);
        self.after_observe(ended.into_iter().collect());
    }

    fn on_seed_row(&mut self, summary: &ThreadSummary) {
        let mut row = Row::of(summary);
        if row.id.is_empty() || self.rows.contains_key(&row.id) {
            return;
        }
        // Seed rows carry idle metadata only; live `Msg::Row` owns busy and read transitions.
        row.working = false;
        row.lead_busy = false;
        let ended = self
            .deferred_pool_ends
            .remove(&row.id)
            .filter(|_| self.watch.is_idle(&row.id) && !self.pending_work.contains(&row.id) && !row.facts().silent)
            .map(|end| (end, Completion::of(&row)));
        self.rows.insert(row.id.clone(), row);
        if let Some(ended) = ended {
            self.after_observe(vec![ended]);
        }
    }

    fn on_row_gone(&mut self, id: &str) {
        let mut canceled_other_targets = Vec::new();
        for deliveries in [&mut self.results_live, &mut self.waits_live, &mut self.goals_live, &mut self.pool_ends_live] {
            deliveries.retain(|origin, delivery| {
                if origin == id || delivery.target == id {
                    delivery.invalidate();
                    if delivery.target != id {
                        canceled_other_targets.push(delivery.clone());
                    }
                    false
                } else {
                    true
                }
            });
        }
        self.rows.remove(id);
        self.deferred_pool_ends.remove(id);
        self.watch.forget(id);
        self.on_approval(&SessionWait { session_id: id.to_owned(), ..Default::default() });
        self.goals.remove(id);
        self.ctx.clear_pending_toast(id);
        for delivery in canceled_other_targets {
            self.ctx.clear_pending_toast_if(&delivery);
        }
    }

    fn on_pool(&mut self, pool: &[Value]) {
        // Background work settling with no new Lead turn means the answer the Lead already gave was the final one.
        let previous_pending = std::mem::replace(&mut self.pending_work, sessions_with_pending_work(pool));
        for id in &self.pending_work {
            self.deferred_pool_ends.remove(id);
            if let Some(delivery) = self.pool_ends_live.remove(id) {
                delivery.invalidate();
            }
        }
        let now = self.now();
        let mut ended = Vec::new();
        let mut uncached_ended = Vec::new();
        {
            let Self { watch, rows, pending_work, .. } = self;
            for row in rows.values() {
                if let Some(end) = watch.observe(&row.id, &row.facts(), now, pending_work) {
                    ended.push((end, Completion::of(row)));
                }
            }
            let idle = TurnFacts { working: false, lead_busy: false, silent: false };
            for id in pending_work.union(&previous_pending) {
                if rows.contains_key(id) {
                    continue;
                }
                if let Some(end) = watch.observe(id, &idle, now, pending_work) {
                    uncached_ended.push((id.clone(), end));
                }
            }
        }
        self.after_observe(ended);
        for (session_id, end) in uncached_ended {
            let due = Delivery::new(session_id.clone());
            if let Some(previous) = self.pool_ends_live.insert(session_id.clone(), due.clone()) {
                previous.invalidate();
            }
            let ctx = self.ctx.clone();
            drop(tokio::spawn(async move {
                let delivery = due.clone();
                delivery
                    .run(async {
                        let row = ctx.lookup_row_result(&session_id).await.map(|row| row.map(Box::new));
                        let _ = ctx.wake.send(Msg::PoolEnded { session_id, end, row, due });
                    })
                    .await;
            }));
        }
    }

    fn on_pool_ended(&mut self, session_id: String, end: TurnEnd, looked_up: Result<Option<Box<Row>>, ()>, due: Delivery) {
        if self.pool_ends_live.get(&session_id).is_some_and(|live| Arc::ptr_eq(&live.live, &due.live)) {
            self.pool_ends_live.remove(&session_id);
        }
        if !self.ctx.enabled() || !due.current() || !self.watch.is_idle(&session_id) {
            return;
        }
        let completion = if let Some(live) = self.rows.get(&session_id) {
            self.deferred_pool_ends.remove(&session_id);
            (!live.archived && !live.agent_session).then(|| Completion::of(live))
        } else {
            match looked_up {
                Ok(Some(mut fetched)) => {
                    self.deferred_pool_ends.remove(&session_id);
                    if !fetched.archived && !fetched.agent_session {
                        fetched.working = false;
                        fetched.lead_busy = false;
                        let completion = Completion::of(&fetched);
                        self.rows.insert(session_id, *fetched);
                        Some(completion)
                    } else {
                        None
                    }
                }
                Ok(None) => {
                    self.deferred_pool_ends.remove(&session_id);
                    None
                }
                Err(()) => {
                    self.deferred_pool_ends.insert(session_id, end);
                    None
                }
            }
        };
        if let Some(completion) = completion {
            self.after_observe(vec![(end, completion)]);
        }
    }

    fn after_observe(&mut self, ended: Vec<(TurnEnd, Completion)>) {
        let rows = &self.rows;
        self.watch.drop_stale(|id| rows.get(id).is_some_and(|row| !row.archived));
        for (end, completion) in ended {
            let id = completion.session_id.clone();
            self.watch.begin(&id, end, completion);
        }
    }

    /// A turn whose answer is ready: a failed one is an error notification, an answer is told by its text.
    fn settled(&mut self, settled: Settled<Completion>) {
        let Settled { session_id, detail: completion, failed, text, requester } = settled;
        let event = if failed { Event::Error } else { Event::Finished };
        let due = Delivery::new(session_id.clone());
        if let Some(previous) = self.results_live.insert(session_id, due.clone()) {
            previous.invalidate();
        }
        let ctx = self.ctx.clone();
        drop(tokio::spawn(async move {
            let delivery = due.clone();
            delivery.run(ctx.result(completion, event, requester, text, due)).await;
        }));
    }

    // -- waits: a session that STARTS waiting on a tool approval or a question needs the user

    fn on_state(&mut self, update: &SessionWait) {
        self.on_approval(update);
        if !update.replay && !update.session_id.is_empty() {
            self.on_goal(&update.session_id, update.blocked_goal.as_deref());
        }
    }

    // Approval and goal changes share this actor but never clear each other's state.
    fn on_approval(&mut self, update: &SessionWait) {
        let session_id = update.session_id.as_str();
        if session_id.is_empty() {
            return;
        }
        let key = update.approval.as_ref().map(approval_key).unwrap_or_default();
        let previous = (if key.is_empty() { self.waits.remove(session_id) } else { self.waits.insert(session_id.to_owned(), key.clone()) }).unwrap_or_default();
        if previous != key
            && let Some(delivery) = self.waits_live.remove(session_id)
        {
            delivery.invalidate();
            self.ctx.clear_pending_toast_if(&delivery);
        }
        // An approval no session shows any more is done with; its id is forgotten.
        if !previous.is_empty() && previous != key && !self.waits.values().any(|shown| *shown == previous) && self.told.remove(&previous) {
            self.ctx.close_toast(&previous);
        }
        if update.replay {
            return;
        }
        let Some(approval) = update.approval.as_ref().filter(|_| !key.is_empty()) else { return };
        // A session tells its own wait once; this PC's toast is once per approval, whichever session shows it first.
        if key == previous {
            return;
        }
        // The person's own answer to a card opened this one: they were told of the first.
        if approval.get("takeover").and_then(|takeover| takeover.get("suppressNotify")) == Some(&Value::Bool(true)) {
            return;
        }
        let delivery = self.tell_wait(session_id, approval, key);
        self.waits_live.insert(session_id.to_owned(), delivery);
    }

    fn on_prompts(&mut self, prompts: &[CommandPrompt]) {
        let ctx = self.ctx.clone();
        let told = &mut self.told;
        self.prompts.retain(|id, delivery| {
            let open = prompts.iter().any(|prompt| prompt.id == *id);
            if !open {
                delivery.invalidate();
                ctx.clear_pending_toast_if(delivery);
                told.remove(id);
                ctx.close_toast(id);
            }
            open
        });
        for prompt in prompts {
            if !self.prompts.contains_key(&prompt.id) {
                let delivery = self.tell_wait(&prompt.thread, &json!({ "id": prompt.id, "kind": "question" }), prompt.id.clone());
                self.prompts.insert(prompt.id.clone(), delivery);
            }
        }
    }

    fn tell_wait(&mut self, session_id: &str, approval: &Value, key: String) -> Delivery {
        let announce = self.told.insert(key.clone());
        let wait = if approval.get("kind").and_then(Value::as_str) == Some("question") { Wait::Question } else { Wait::Approval };
        // A sub-agent's request is answered in the top-level chat it shows in.
        let target = approval.get("surfaceSessionId").and_then(Value::as_str).filter(|id| !id.is_empty()).unwrap_or(session_id).to_owned();
        let row = self.rows.get(&target).cloned();
        let origin_row = self.rows.get(session_id).cloned();
        let delivery = Delivery { wait: Some(key.clone()), ..Delivery::new(target.clone()) };
        let mut tell = WaitTell {
            origin: session_id.to_owned(),
            delivery: delivery.clone(),
            target: target.clone(),
            key,
            wait,
            announce,
            allow_once: wait == Wait::Approval && allow_once_decision(approval).is_some(),
            origin_title: String::new(),
            origin_fields: SessionFields::default(),
            agent_home: None,
            fields: SessionFields::default(),
        };
        let ctx = self.ctx.clone();
        drop(tokio::spawn(async move {
            let delivery = tell.delivery.clone();
            delivery
                .run(async {
                    let row = match row {
                        Some(row) => Some(row),
                        None if tell.announce || tell.origin == tell.target => ctx.lookup_row(&tell.target).await,
                        None => None,
                    };
                    let origin_row = match origin_row {
                        Some(row) => Some(row),
                        None if tell.origin == tell.target => row.clone(),
                        None => ctx.lookup_row(&tell.origin).await,
                    };
                    if let Some(origin) = &origin_row {
                        tell.origin_title = origin.push_title.clone();
                        tell.origin_fields = origin.fields.clone();
                    }
                    if let Some(target) = &row {
                        tell.agent_home = target.agent_home.clone();
                        tell.fields = target.fields.clone();
                    }
                    let fallback = row.as_ref().map_or_else(|| DEFAULT_TITLE.to_owned(), |row| row.title.clone());
                    let name =
                        if tell.announce { Some(ctx.bot_name(tell.agent_home.as_deref()).await.unwrap_or_else(|| ctx.toast_title(&fallback))) } else { None };
                    let _ = ctx.wake.send(Msg::WaitNamed { tell: Box::new(tell), name });
                })
                .await;
        }));
        delivery
    }

    /// One push per distinct blocked goal: the key is remembered until the goal clears.
    fn on_goal(&mut self, session_id: &str, key: Option<&str>) {
        let Some(key) = key.filter(|key| !key.is_empty()) else {
            self.goals.remove(session_id);
            if let Some(delivery) = self.goals_live.remove(session_id) {
                delivery.invalidate();
            }
            return;
        };
        if self.goals.get(session_id).map(String::as_str) == Some(key) {
            return;
        }
        self.goals.insert(session_id.to_owned(), key.to_owned());
        let due = Delivery::new(session_id.to_owned());
        if let Some(previous) = self.goals_live.insert(session_id.to_owned(), due.clone()) {
            previous.invalidate();
        }
        let row = self.rows.get(session_id).map(|row| (row.push_title.clone(), row.fields.clone()));
        let (ctx, session_id) = (self.ctx.clone(), session_id.to_owned());
        drop(tokio::spawn(async move {
            let delivery = due.clone();
            delivery.run(ctx.goal(session_id, row, due)).await;
        }));
    }
}

/// The identity of the wait a session's goal puts on the user (push-notifier.ts `pendingInputKey`): `<goal id>:blocked:<blocker>`
/// for a blocked goal (`goal.id` absent: `goal`), `None` for no goal or one that is not blocked. The wiring sets
/// [`SessionWait::blocked_goal`] from the state snapshot's `goal` with it.
pub fn blocked_goal_key(goal: Option<&Value>) -> Option<String> {
    let goal = goal.filter(|goal| !goal.is_null())?;
    if goal.get("status").and_then(Value::as_str) != Some("blocked") {
        return None;
    }
    let text = |value: Option<&Value>, absent: &str| match value {
        None | Some(Value::Null) => absent.to_owned(),
        Some(other) => mixdog_js::value_to_string(other),
    };
    Some(format!("{}:blocked:{}", text(goal.get("id"), "goal"), text(goal.get("blocker"), "")))
}

/// `String(approval.id ?? 'pending')`.
fn approval_key(approval: &Value) -> String {
    match approval.get("id") {
        None | Some(Value::Null) => "pending".to_owned(),
        Some(Value::String(id)) => id.clone(),
        Some(other) => mixdog_js::value_to_string(other),
    }
}

#[cfg(test)]
#[path = "notify_producer_tests.rs"]
mod tests;
