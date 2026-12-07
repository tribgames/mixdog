//! The receipt gate of a new task: one receipt per client submission id in
//! `<data>/userdata/new-task-receipts/<sha256(id)>.json`, the same bytes the desktop reads, so a request that arrives twice (a retry after
//! a lost reply, a crash between phases, changed content, a refusal) starts one task. The phases are `reserved` (the id is
//! bound to its content and to the session address), `configured` (the draft was applied), `accepted` (the first prompt was).
//!
//! The gate runs each request on its own task: an identical request that arrives
//! while it runs joins it and gets its answer, another content under the id is refused, and at most [`MAX_ACTIVE`] run at once.
//! A receipt has at most one writer (the one request that holds its id).

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use super::directory::SessionDirectory;
use mixdog_app_protocol::boundary::validate::normalize;
use mixdog_app_protocol::v2::thread::ThreadStartParams;
use mixdog_core_api::CoreError;
use mixdog_core_api::Reply;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_base::support::failed;
use mixdog_core_base::support::on_lane;
use mixdog_core_base::support::on_lane_wait;
use mixdog_rt::CancellationToken;
use mixdog_rt::DurabilityIo;
use mixdog_rt::TaskClass;
use mixdog_statefile::new_task_receipt::Phase;
use mixdog_statefile::new_task_receipt::Receipt;
use serde_json::Value;
use sha2::Digest;
use sha2::Sha256;
use tokio::sync::watch;

/// The most requests in flight (`this.active.size >= 128`).
pub const MAX_ACTIVE: usize = 128;

/// What a request started: the session, and the first turn's answer when this attempt submitted it.
#[derive(Clone, Debug, PartialEq)]
pub struct Started {
    pub thread: ThreadId,
    /// The thread's summary when its first prompt was about to be sent (the `thread` of the `thread/start` answer).
    pub summary: Value,
    pub turn: Option<Value>,
}

type Outcome = Result<Started, CoreError>;

struct Active {
    signature: String,
    done: watch::Receiver<Option<Outcome>>,
    /// The cut the attempt began under.
    cut: Cut,
}

/// One stop request's cut of the attempts: `token` ends each attempt begun under it, and `withdrawn` is cancelled once the stop is
/// withdrawn (its drain cancelled, [`NewTaskReceipts::reopen`]). A cut that is never withdrawn ends with the process.
#[derive(Clone)]
struct Cut {
    token: CancellationToken,
    withdrawn: CancellationToken,
}

impl Cut {
    fn new() -> Self {
        Self { token: CancellationToken::new(), withdrawn: CancellationToken::new() }
    }
}

/// The receipts folder and the requests in flight.
pub struct NewTaskReceipts {
    folder: PathBuf,
    io: DurabilityIo,
    active: Mutex<HashMap<String, Active>>,
    /// The cut in effect: cancelled by a stop request and at shutdown, so each attempt ends as Node's does at quit
    /// ([`SessionDirectory::start_new_task`]) and no new one starts; replaced by a fresh one when the stop is withdrawn.
    cut: Mutex<Cut>,
    /// A read hold per running attempt, shared by each receipt write it began; `shutdown` takes the write hold, so it returns
    /// once every attempt has ended and every write that began has ended whole.
    #[allow(clippy::disallowed_types, reason = "a read hold is kept across an attempt's awaits and shutdown waits for the write hold")]
    alive: Arc<tokio::sync::RwLock<()>>,
    /// Told each time a request joins an attempt in flight.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) joined: tokio::sync::Notify,
    /// How many attempts started.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) attempts: watch::Sender<usize>,
    /// When set, each receipt write stops once it has begun (holding its place at shutdown) until the stall releases it.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) stall: Mutex<Option<Arc<WriteStall>>>,
    /// The identity of the folder as it was secured (`securedFolders`); held while it is secured, so a second request joins.
    #[allow(clippy::disallowed_types, reason = "held across the awaited securing of the folder, so a second request waits for the first")]
    secured: tokio::sync::Mutex<Option<String>>,
    /// Every receipt written, as `phase` (`+refused` when marked) and whether it was flushed before being reported.
    #[cfg(test)]
    pub(super) writes: Mutex<Vec<(String, bool)>>,
}

/// One request's view of its receipt (`NewTaskRequest`).
pub struct Request {
    gate: Arc<NewTaskReceipts>,
    /// The attempt's hold on `alive`, which each of its writes keeps until it has ended whole.
    hold: Hold,
    /// Cancelled when a stop request cuts the attempt.
    closing: CancellationToken,
    path: PathBuf,
    signature: String,
    receipt: Mutex<Receipt>,
}

type Hold = Arc<tokio::sync::OwnedRwLockReadGuard<()>>;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn reused() -> CoreError {
    failed("session", "Submission id was reused for different content.")
}

/// A test's hold on the receipt writes: `entered` is told when a write has begun, which then waits for a permit of `release`.
#[cfg(any(test, feature = "test-support"))]
pub(super) struct WriteStall {
    pub(super) entered: tokio::sync::Notify,
    pub(super) release: tokio::sync::Semaphore,
}

#[cfg(any(test, feature = "test-support"))]
impl Default for WriteStall {
    fn default() -> Self {
        Self { entered: tokio::sync::Notify::new(), release: tokio::sync::Semaphore::new(0) }
    }
}

/// An attempt's place in `active`, given up however the attempt ends (an answer, a panic, the cut at shutdown): a later request
/// for the id then starts a new attempt instead of joining one that will never answer.
struct Leave {
    gate: Arc<NewTaskReceipts>,
    key: String,
}

impl Drop for Leave {
    fn drop(&mut self) {
        lock(&self.gate.active).remove(&self.key);
    }
}

/// `freshSessionId`: `sess_desktop_` and 32 random bytes in hex (`randomBytes(32).toString('hex')`).
pub(super) fn fresh_session_id() -> String {
    let bytes: [u8; 32] = rand::random();
    format!("sess_desktop_{}", bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>())
}

/// Where an attempt of `createNewTask` stands, which decides what Node's quit leaves when it cuts the attempt there. The steps are
/// Node's await boundaries, not the core's calls: the core adopts the draft's route inside its creation call ([`SessionDirectory::begin_thread`]),
/// where Node has already returned from `client.create`.
#[derive(Clone, Copy)]
pub(super) enum Step {
    /// `client.create` (session-host-lifecycle.ts:824): the session is being created or opened at the reserved address.
    Creating,
    /// The draft's route (`configureDraft` → `setRoute`, :779), inside the `try` (:835) after `client.create` returned: the core's
    /// adoption of the draft route and the rest of its creation call after it.
    Configuring,
    /// `request.commit('configured')`: the host's own file write.
    Committing,
    /// The draft's worktree (`selectBranch` / `requestWorktree`), inside the `try`.
    Entering,
    /// The first prompt and `accepted`, after `unsent = false`.
    Sending,
}

/// The input with every object's keys inserted in UTF-16 order, arrays and the objects in them included: the replacer of
/// `signature` rebuilds each object with `Object.fromEntries(sorted keys)`.
fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            Value::Object(keys.into_iter().map(|key| (key.clone(), sorted(&map[key]))).collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

/// `folderIdentity`: the folder as the operating system knows it, so a replaced folder is secured again.
fn identity_of(meta: &std::fs::Metadata) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        format!("{}:{}:{:?}", meta.dev(), meta.ino(), meta.created().ok())
    }
    #[cfg(not(unix))]
    {
        format!("{:?}", meta.created().ok())
    }
}

#[cfg(not(feature = "crash-gates"))]
pub(super) fn crash_gate(_point: &str) {}

#[cfg(not(feature = "crash-gates"))]
pub(super) async fn quit_gate(_point: &str, _closing: &CancellationToken) {}

/// `/workflow ".*" not found/` on the failure's text (session-host-lifecycle.ts:770).
pub(super) fn workflow_not_found(error: &CoreError) -> bool {
    let CoreError::DomainError { message: Some(message), .. } = error else {
        return false;
    };
    message.find("workflow \"").is_some_and(|at| message[at + "workflow \"".len()..].contains("\" not found"))
}

/// The attempt stopped before its next call once the stop request cut it ([`SessionDirectory::new_task_phases`]).
const CUT: &str = "new task cut by the stop request";

fn cut() -> CoreError {
    CoreError::Cancelled { by: CUT.into() }
}

/// `None` for an attempt the stop request cut.
fn uncut(outcome: Outcome) -> Option<Outcome> {
    match &outcome {
        Err(CoreError::Cancelled { by }) if &**by == CUT => None,
        _ => Some(outcome),
    }
}

fn refused_by_shutdown(step: Step, enters: bool) -> bool {
    match step {
        Step::Creating | Step::Sending => false,
        Step::Committing => enters,
        Step::Configuring | Step::Entering => true,
    }
}

fn stored_by_node(step: Step, enters: bool) -> bool {
    match step {
        Step::Sending => true,
        Step::Entering => enters,
        Step::Creating | Step::Configuring | Step::Committing => false,
    }
}

/// The attempt's [`Step`], shared with the call it is in: read when the attempt is cut while that call runs on.
pub(super) struct StepCell(std::sync::Mutex<Step>);

impl StepCell {
    fn new(step: Step) -> Self {
        Self(std::sync::Mutex::new(step))
    }

    pub(super) fn set(&self, step: Step) {
        *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = step;
    }

    fn get(&self) -> Step {
        *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Whether `thread/start` params are a new task (`submitNewTask`): a task with its first prompt.
pub fn starts_new_task(params: &Value) -> bool {
    params.get("kind").and_then(Value::as_str) == Some("task") && params.get("initialInput").is_some_and(|input| !input.is_null())
}

/// The id of a new-task request and the content it is signed over (`submitNewTask`): `id` is the client's submission id, else a
/// random one; the input is `{ prompt, options: { ...options, id, submittedAt: undefined }, draft }` with a worktree choice signed as
/// `{}` (acknowledging a large repository resends the same submission). `params` is the request as it arrived, `started` the
/// same request after [`normalised`]: the host signed the prompt and the draft that `requiredPromptContent` and
/// `requiredNewTaskDraft` returned (trimmed, cut, cleaned), and the options as the client sent them.
pub fn signed_request(params: &Value, started: &ThreadStartParams) -> (String, Value) {
    let input = params.get("initialInput");
    let mut options = input.and_then(|input| input.get("options")).and_then(Value::as_object).cloned().unwrap_or_default();
    let supplied = options.shift_remove("clientSubmissionId");
    let id = supplied
        .as_ref()
        .and_then(Value::as_str)
        .map(|id| mixdog_js::js_trim(id).to_owned())
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    options.insert("id".into(), Value::String(id.clone()));
    options.shift_remove("submittedAt");
    let mut draft = started.draft.as_ref().and_then(|draft| serde_json::to_value(draft).ok()).unwrap_or_else(|| Value::Object(Default::default()));
    if let Some(draft) = draft.as_object_mut()
        && draft.get("worktree").is_some_and(truthy)
    {
        draft.insert("worktree".into(), Value::Object(Default::default()));
    }
    let prompt = started.initial_input.as_ref().and_then(|input| serde_json::to_value(&input.prompt).ok()).unwrap_or(Value::Null);
    (id, serde_json::json!({ "prompt": prompt, "options": options, "draft": draft }))
}

/// `params` as the host's validators handed them on (`requiredPromptContent`, `requiredNewTaskDraft`): the first prompt and the
/// draft normalised ([`normalize`]), which everything of the new task reads, its signature included.
pub fn normalised(mut params: ThreadStartParams) -> ThreadStartParams {
    if let Some(input) = &mut params.initial_input {
        normalize::turn_input(input);
    }
    if let Some(draft) = &mut params.draft {
        normalize::new_task_draft(draft);
    }
    params
}

/// JavaScript truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0 && !number.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

#[cfg(test)]
mod normalised_request_tests {
    use serde_json::json;

    use super::*;

    fn start(draft: Value, prompt: Value) -> (Value, ThreadStartParams) {
        let raw = json!({
            "opId": "0190f3c2-7a31-7c00-8000-000000000901",
            "kind": "task",
            "draft": draft,
            "initialInput": { "prompt": prompt, "options": { "clientSubmissionId": " sub-1 " } },
        });
        let params: ThreadStartParams = serde_json::from_value(raw.clone()).expect("thread/start params");
        (raw, params)
    }

    #[test]
    fn the_draft_workflow_and_worktree_branch_are_trimmed() {
        let (_, params) =
            start(json!({ "workflowId": "  review\u{a0}", "worktree": { "branch": " \tfeature/x \n", "create": true, "confirmLarge": false } }), json!("hi"));
        let draft = normalised(params).draft.expect("the draft");
        assert_eq!(draft.workflow_id.as_deref(), Some("review"));
        assert_eq!(draft.worktree, Some(json!({ "branch": "feature/x", "create": true })));
    }

    #[test]
    fn the_signature_is_over_the_normalised_prompt_and_draft() {
        let prompt = json!([{ "type": "file", "mimeType": "Application/PDF", "data": "AAAA", "filename": "n".repeat(170) }]);
        let (raw, params) = start(json!({ "workflowId": " w ", "projectPath": " /p " }), prompt);
        let (id, signed) = signed_request(&raw, &normalised(params));
        assert_eq!(id, "sub-1");
        assert_eq!(signed["draft"], json!({ "projectPath": "/p", "workflowId": "w" }));
        assert_eq!(signed["prompt"], json!([{ "type": "file", "mimeType": "application/pdf", "data": "AAAA", "filename": "n".repeat(160) }]));
        assert_eq!(signed["options"], json!({ "id": "sub-1" }));
    }

    #[test]
    fn a_worktree_choice_is_signed_as_an_empty_object() {
        let (raw, params) = start(json!({ "worktree": { "branch": " b " } }), json!("hi"));
        let (_, signed) = signed_request(&raw, &normalised(params));
        assert_eq!(signed["draft"], json!({ "worktree": {} }));
    }
}

/// A test-only end of the process at a named point of a request (`MIXDOG_NEW_TASK_CRASH_AT`): what a power cut between two
/// phases leaves (a new task's phases, a restart notice's store, `agent_registry/restart.rs`). Compiled only into a build that
/// asks for `crash-gates`.
#[cfg(feature = "crash-gates")]
#[allow(clippy::disallowed_methods, reason = "a test build's crash point reads its variable and ends the process")]
pub(super) fn crash_gate(point: &str) {
    if std::env::var("MIXDOG_NEW_TASK_CRASH_AT").is_ok_and(|at| at == point) {
        mixdog_rt::kill_self();
    }
}
#[cfg(feature = "crash-gates")]
#[allow(clippy::disallowed_methods, reason = "a test build's hold point reads its variable")]
pub(super) async fn quit_gate(point: &str, closing: &CancellationToken) {
    use std::io::Write;
    if std::env::var("MIXDOG_NEW_TASK_QUIT_AT").is_ok_and(|at| at == point) {
        let _ = writeln!(std::io::stderr(), "new-task held at {point}");
        closing.cancelled().await;
    }
}
impl NewTaskReceipts {
    pub fn new(user_data: &Path, io: DurabilityIo) -> Arc<Self> {
        Arc::new(Self {
            folder: user_data.join("new-task-receipts"),
            io,
            active: Mutex::default(),
            cut: Mutex::new(Cut::new()),
            alive: Arc::default(),
            #[cfg(any(test, feature = "test-support"))]
            joined: tokio::sync::Notify::new(),
            #[cfg(any(test, feature = "test-support"))]
            attempts: watch::Sender::new(0),
            #[cfg(any(test, feature = "test-support"))]
            stall: Mutex::default(),
            #[allow(clippy::disallowed_types, reason = "see the field")]
            secured: tokio::sync::Mutex::new(None),
            #[cfg(test)]
            writes: Mutex::default(),
        })
    }

    /// At shutdown, what Node's quit leaves: every attempt in flight ends as Node's does when its daemon client is disposed
    /// ([`SessionDirectory::start_new_task`]: cut where it stands, or refused while it applies its draft to a created session),
    /// before the directory closes (a write that began ends whole first, within `bound`); none runs on with a closed directory.
    /// The next start resumes each receipt as it resumes it after a crash or a refusal (an atomic rename leaves the receipt
    /// before or after a write that outlives `bound`). The callers in flight and later requests get no answer: this cut is never withdrawn
    /// ([`Self::run`]). `Err` when a write outlived `bound`.
    pub async fn shutdown(&self, bound: std::time::Duration) -> Result<(), String> {
        self.cut();
        match mixdog_rt::time::timeout(bound, self.alive.write()).await {
            Ok(_) => Ok(()),
            Err(_) => Err(format!("a new-task receipt write did not end within {bound:?} of shutdown; its receipt holds the phase before or after it")),
        }
    }

    /// The stop request (Node's host dispose): every attempt in flight ends now, as [`Self::shutdown`] ends it, and no new one starts;
    /// the writes they begin are waited for by [`Self::shutdown`].
    pub fn cut(&self) {
        lock(&self.cut).token.cancel();
    }

    /// The drain of the stop request that cut the attempts was cancelled: attempts start again, and each request the cut left unanswered is
    /// made again, as its resubmission would be (its receipt resumes where the cut left it). Nothing to do when no cut is in effect.
    pub fn reopen(&self) {
        let mut cut = lock(&self.cut);
        if cut.token.is_cancelled() {
            std::mem::replace(&mut *cut, Cut::new()).withdrawn.cancel();
        }
    }

    /// The token of the cut in effect.
    pub(super) fn closing(&self) -> CancellationToken {
        lock(&self.cut).token.clone()
    }

    /// How many requests are in flight.
    #[cfg(any(test, feature = "test-support"))]
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "used by this crate's unit tests; compiled for test-support so the hooks around it behave as in a test build")
    )]
    pub(super) fn in_flight(&self) -> usize {
        lock(&self.active).len()
    }

    /// `secureReceiptFolder`: made owner-only once, before any receipt in it is read, and again when it is gone or replaced.
    async fn secure(&self, cancel: &CancellationToken) -> Result<(), CoreError> {
        let mut state = self.secured.lock().await;
        let (folder, known) = (self.folder.clone(), state.clone());
        let identity = on_lane_wait(self.io, cancel, move |lane| -> io::Result<String> {
            match mixdog_statefile::metadata(lane, &folder) {
                Ok(meta) if known.as_deref() == Some(identity_of(&meta).as_str()) => return Ok(identity_of(&meta)),
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            mixdog_statefile::create_private_dir_all(lane, &folder)?;
            mixdog_statefile::secure_private_dir(lane, &folder)?;
            Ok(identity_of(&mixdog_statefile::metadata(lane, &folder)?))
        })
        .await?
        .map_err(|error| failed("session", error.to_string()))?;
        *state = Some(identity);
        Ok(())
    }

    /// `readReceipt`: what is no receipt binds nothing; only an I/O error fails.
    async fn read(&self, path: &Path, closing: &CancellationToken) -> Result<Option<Receipt>, CoreError> {
        use mixdog_core_base::support::FsFailure;
        use mixdog_core_base::support::FsStep;
        let path = path.to_owned();
        let bytes = on_lane_wait(self.io, closing, move |lane| {
            mixdog_statefile::read_content(&path).map_err(|error| {
                // Node's `open` takes a folder and its read fails (`EISDIR: illegal operation on a directory, read`, libuv on
                // every system); Windows refuses the open itself. Any other failure is the open's, as Node words it.
                if mixdog_statefile::metadata(lane, &path).is_ok_and(|meta| meta.is_dir()) {
                    FsFailure { error: io::ErrorKind::IsADirectory.into(), step: FsStep::Read }
                } else {
                    FsFailure { error, step: FsStep::Open(path.clone()) }
                }
            })
        })
        .await?
        .map_err(|failure| mixdog_core_base::support::io_failure("session", &failure))?;
        Ok(bytes.and_then(|bytes| Receipt::parse(&bytes)))
    }

    /// `writeReceipt`: an atomic rename; `durable` also flushes the file and its folder entry before it is reported.
    async fn write(&self, hold: &Hold, path: &Path, receipt: &Receipt, durable: bool) -> Result<(), CoreError> {
        // A write is owed whatever ends its attempt: the refusal a shutdown cuts an attempt with is written under it.
        self.secure(&CancellationToken::new()).await?;
        #[cfg(test)]
        lock(&self.writes).push((format!("{}{}", receipt.phase().name(), if receipt.refused() { "+refused" } else { "" }), durable));
        let (path, bytes) = (path.to_owned(), receipt.to_bytes());
        let opts = mixdog_statefile::Opts { fsync: durable, fsync_dir: durable, ..mixdog_statefile::Opts::default() };
        let alive = hold.clone();
        let (io, written) = (self.io, tokio::sync::oneshot::channel());
        #[cfg(any(test, feature = "test-support"))]
        let stall = lock(&self.stall).clone();
        // A write that began ends whole even when its attempt is cut at shutdown, which waits for it.
        drop(mixdog_rt::spawn("new-task-receipt-write", TaskClass::Work, async move {
            #[cfg(any(test, feature = "test-support"))]
            if let Some(stall) = stall {
                stall.entered.notify_one();
                stall.release.acquire().await.expect("open").forget();
            }
            let result = on_lane(io, &CancellationToken::new(), move |lane| mixdog_statefile::write_file(lane, &path, &bytes, &opts)).await;
            let _ = written.0.send(result);
            drop(alive);
        }));
        written
            .1
            .await
            .map_err(|_| failed("session", "The receipt write ended without an answer."))??
            .map(drop)
            .map_err(|error| failed("session", error.to_string()))
    }

    /// `run`: `execute` runs once for the id, whoever asks; the same content joins it, other content is refused. A request that a cut
    /// ends is not answered while the stop may still end the process (Node's quit answers nobody); once the stop is withdrawn
    /// ([`Self::reopen`]) it is made again.
    pub async fn run<F, Fut>(self: &Arc<Self>, id: &str, input: &Value, execute: F) -> Outcome
    where
        F: FnOnce(Arc<Request>) -> Fut + Clone + Send + 'static,
        Fut: Future<Output = Outcome> + Send + 'static,
    {
        let key = sha256_hex(id.as_bytes());
        let signature = sha256_hex(mixdog_js::json_stringify(&sorted(input)).as_bytes());
        loop {
            // `None`: a cut is in effect, and no attempt starts.
            let (cut, done) = {
                let mut active = lock(&self.active);
                if let Some(existing) = active.get(&key) {
                    if existing.signature != signature {
                        return Err(reused());
                    }
                    #[cfg(any(test, feature = "test-support"))]
                    self.joined.notify_one();
                    (existing.cut.clone(), Some(existing.done.clone()))
                } else {
                    if active.len() >= MAX_ACTIVE {
                        return Err(failed("session", "Too many new task requests are in progress."));
                    }
                    let cut = lock(&self.cut).clone();
                    match self.alive.clone().try_read_owned() {
                        Ok(alive) if !cut.token.is_cancelled() => {
                            let done = self.begin(&mut active, key.clone(), signature.clone(), alive, cut.clone(), execute.clone());
                            (cut, Some(done))
                        }
                        _ => (cut, None),
                    }
                }
            };
            if let Some(mut done) = done {
                match done.wait_for(Option::is_some).await.map(|settled| settled.clone().expect("waited for an answer")) {
                    Ok(outcome) => return outcome,
                    Err(_) if !cut.token.is_cancelled() => return Err(failed("session", "The new task request ended without an answer.")),
                    Err(_) => {}
                }
            }
            cut.withdrawn.cancelled().await;
        }
    }

    /// Starts the attempt for `key` on its own task, holding its place in `active` and its read hold on `alive`.
    fn begin<F, Fut>(
        self: &Arc<Self>,
        active: &mut HashMap<String, Active>,
        key: String,
        signature: String,
        alive: tokio::sync::OwnedRwLockReadGuard<()>,
        cut: Cut,
        execute: F,
    ) -> watch::Receiver<Option<Outcome>>
    where
        F: FnOnce(Arc<Request>) -> Fut + Send + 'static,
        Fut: Future<Output = Outcome> + Send + 'static,
    {
        #[cfg(any(test, feature = "test-support"))]
        self.attempts.send_modify(|n| *n += 1);
        let (settled, done) = watch::channel(None);
        active.insert(key.clone(), Active { signature: signature.clone(), done: done.clone(), cut: cut.clone() });
        let gate = self.clone();
        drop(mixdog_rt::spawn("new-task-request", TaskClass::Work, async move {
            let leave = Leave { gate: gate.clone(), key: key.clone() };
            let outcome = gate.attempt(&key, signature, Arc::new(alive), cut.token.clone(), execute).await;
            drop(leave);
            // A cut attempt answers nobody, as Node's quit answers nobody: its requests are made again if the stop is withdrawn.
            if !cut.token.is_cancelled() {
                let _ = settled.send(Some(outcome));
            }
        }));
        done
    }

    async fn attempt<F, Fut>(self: &Arc<Self>, key: &str, signature: String, hold: Hold, closing: CancellationToken, execute: F) -> Outcome
    where
        F: FnOnce(Arc<Request>) -> Fut + Send + 'static,
        Fut: Future<Output = Outcome> + Send + 'static,
    {
        self.secure(&closing).await?;
        let path = self.folder.join(format!("{key}.json"));
        let stored = self.read(&path, &closing).await?;
        // Only a recorded refusal frees the id for other content; any other receipt, a `reserved` one left by an interrupted
        // attempt included, keeps it.
        let refused = stored.as_ref().is_some_and(Receipt::refused);
        if stored.as_ref().is_some_and(|stored| stored.signature() != signature) && !refused {
            return Err(reused());
        }
        // The next attempt runs unmarked again. The same content resumes the refusal's address; other content starts on a
        // fresh one, so nothing the refused address may hold carries over.
        let receipt = match stored {
            Some(stored) if !refused => stored,
            other => {
                let session = match &other {
                    None => format!("sess_desktop_{key}"),
                    Some(stored) if stored.signature() == signature => stored.session_id().to_owned(),
                    Some(_) => fresh_session_id(),
                };
                let receipt = Receipt::reserved(&signature, &session, false);
                self.write(&hold, &path, &receipt, refused).await?;
                crash_gate(Phase::Reserved.name());
                receipt
            }
        };
        execute(Arc::new(Request { gate: self.clone(), hold, closing, path, signature, receipt: Mutex::new(receipt) })).await
    }
}
impl Request {
    /// Cancelled when a stop request cuts the attempt.
    pub(super) fn closing(&self) -> CancellationToken {
        self.closing.clone()
    }

    pub fn session_id(&self) -> ThreadId {
        ThreadId::from(lock(&self.receipt).session_id().to_owned())
    }

    pub fn phase(&self) -> Phase {
        lock(&self.receipt).phase()
    }

    /// `commit`: only `accepted` is flushed before it is reported.
    pub async fn commit(&self, phase: Phase) -> Result<(), CoreError> {
        let next = lock(&self.receipt).with_phase(phase);
        self.gate.write(&self.hold, &self.path, &next, phase == Phase::Accepted).await?;
        *lock(&self.receipt) = next;
        crash_gate(phase.name());
        Ok(())
    }

    /// `reset`: back to `reserved` on a fresh address, marked refused, flushed: the attempt failed before anything that could
    /// have been accepted was sent, so the old reservation must not be resumed and the id may be resent with other content.
    pub async fn reset(&self) -> Result<(), CoreError> {
        let next = Receipt::reserved(&self.signature, &fresh_session_id(), true);
        self.gate.write(&self.hold, &self.path, &next, true).await?;
        *lock(&self.receipt) = next;
        Ok(())
    }
}
impl SessionDirectory {
    /// `submitNewTask` at `thread/start`: the request runs once for its submission id (see [`NewTaskReceipts::run`]).
    pub(super) async fn start_new_task(&self, req: CoreRequest, params: ThreadStartParams) -> Result<Reply, CoreError> {
        let params = normalised(params);
        let (submission, input) = signed_request(&req.params, &params);
        let ctx = req.ctx.clone();
        // The attempt runs without its caller (Node's promise does): a connection that ends while it runs, which loses the reply,
        // must not cancel it, or a retry that joins it would get the cancellation instead of the task.
        let mut req = req;
        req.ctx.cancel = CancellationToken::new();
        let (directory, receipts) = (Arc::new(self.share()), self.deps().new_tasks.clone());
        let started =
            receipts.run(&submission.clone(), &input, move |request| async move { directory.new_task(&request, &req, params, &submission).await }).await?;
        // Every caller of the request, the first or one that joined, takes its own subscription on the thread.
        let handle = self.open_handle(&started.thread, &ctx).await?;
        let mut result = serde_json::json!({ "thread": started.summary });
        if let Some(turn) = started.turn {
            result["turn"] = turn;
        }
        Ok(Reply::Subscribe(self.subscribed(&handle, result)))
    }

    /// `createNewTask`: the phases of one attempt. `unsent` holds until the first prompt may have been sent: an attempt that fails
    /// before it is refused (its receipt marked, its reservation destroyed), one that fails after it keeps its receipt.
    async fn new_task(&self, request: &Request, req: &CoreRequest, params: ThreadStartParams, submission: &str) -> Outcome {
        let id = request.session_id();
        if request.phase() == Phase::Accepted {
            let handle = self.open_handle(&id, &req.ctx).await?;
            return Ok(Started { thread: id, summary: serde_json::to_value(handle.cell.view.load_full().summary.clone()).unwrap_or(Value::Null), turn: None });
        }
        // A replay (receipt past `reserved`) may follow an ambiguous send: only a first attempt that fails before the prompt is
        // refused.
        let first = request.phase() == Phase::Reserved;
        let enters = params.draft.as_ref().is_some_and(|draft| draft.worktree.is_some());
        let closing = request.closing();
        let step = StepCell::new(Step::Creating);
        let started = {
            let phases = self.new_task_phases(request, req, params, submission, &id, &step);
            tokio::pin!(phases);
            tokio::select! {
                biased;
                () = closing.cancelled() => match step.get() {
                    Step::Configuring | Step::Entering => uncut(phases.await),
                    _ => None,
                },
                started = &mut phases => uncut(started),
            }
        };
        let step = step.get();
        let Some(started) = started else {
            if first && refused_by_shutdown(step, enters) {
                let _ = request.reset().await;
            }
            self.discard_unstored(&id, step, enters).await;
            return Err(failed("session", "The new task request ended with the shutdown."));
        };
        if let Err(error) = &started {
            if first && !matches!(step, Step::Sending) {
                let _ = request.reset().await;
            }
            self.discard_unstored(&id, step, enters).await;
            return Err(error.clone());
        }
        started
    }

    async fn discard_unstored(&self, id: &ThreadId, step: Step, enters: bool) {
        if !stored_by_node(step, enters) && !self.holds_user_conversation(id).await.unwrap_or(true) {
            self.discard(id).await;
        }
    }

    /// Whether the thread's stored history holds a user prompt sent under `submission` (`transcript.clientSubmissionId`), whatever
    /// became of its turn.
    async fn holds_submission(&self, id: &ThreadId, submission: &str) -> Result<bool, CoreError> {
        self.deps().store.unheld(id).await;
        let (store, thread) = (self.deps().store.clone(), id.clone());
        let (_, rows) = on_lane_wait(self.deps().lanes.io, &CancellationToken::new(), move |lane| store.history_rows(lane, &thread)).await??;
        Ok(rows.iter().any(|row| {
            row.role.as_ref().is_some_and(|role| role.as_str() == "user")
                && matches!(&row.body, mixdog_store::schema::blob::Slot::Inline(body)
                    if body.pointer("/meta/transcript/clientSubmissionId").and_then(Value::as_str) == Some(submission))
        }))
    }
    async fn new_task_phases(
        &self,
        request: &Request,
        req: &CoreRequest,
        mut params: ThreadStartParams,
        submission: &str,
        id: &ThreadId,
        step: &StepCell,
    ) -> Outcome {
        let closing = &request.closing();
        let go_on = || if closing.is_cancelled() { Err(cut()) } else { Ok(()) };
        // `client.create`: the reservation is made again at its address when the session is not there; a session that is there
        // is opened (Node's daemon opens the session at the address it is given, `getOrCreateSessionEntry`). The core's creation
        // applies the draft's workflow, mode and route with it (`begin_thread`: before the record, the route seated after it); the
        // attempt is in the draft step from the first of them on (`begin_thread` moves `step`).
        let handle = if self.try_stored_header(id).await?.is_some() {
            let handle = self.open_handle(id, &req.ctx).await?;
            self.seat_session(id).await?;
            handle
        } else {
            self.begin_thread(req, &params, Some(id.clone()), Some((step, request.phase() == Phase::Reserved))).await?
        };
        go_on()?;
        step.set(Step::Committing);
        if request.phase() == Phase::Reserved {
            request.commit(Phase::Configured).await?;
        }
        go_on()?;
        step.set(Step::Entering);
        if params.draft.as_ref().is_some_and(|draft| draft.worktree.is_some()) {
            quit_gate("requestWorktree", closing).await;
        }
        self.enter_draft_worktree(&handle, req, &params).await?;
        go_on()?;
        step.set(Step::Sending);
        let summary = serde_json::to_value(handle.cell.view.load_full().summary.clone()).unwrap_or(Value::Null);
        let mut input = params.initial_input.take().expect("a new task carries its first prompt");
        input.options.get_or_insert_with(Default::default).client_submission_id = Some(submission.to_owned());
        // A prompt already in the thread was accepted by an earlier attempt that ended before it was recorded: what Node's
        // resend gets from the daemon's memory of the submission, the stored thread gives here. The submission is looked for in the
        // stored rows themselves: a turn the crash interrupted is no longer part of the model context, but its prompt is still there.
        let turn = if self.holds_user_conversation(id).await? || self.holds_submission(id, submission).await? {
            None
        } else {
            self.first_turn(&handle, req, input).await?
        };
        crash_gate("submitted");
        request.commit(Phase::Accepted).await?;
        // Recency is advisory, also after the prompt is accepted: a failed write changes nothing of the task, its receipt or its
        // subscription (`touchProject` of `submitNewTask` swallows it).
        let project = params
            .project_path
            .as_deref()
            .or_else(|| params.draft.as_ref().and_then(|draft| draft.project_path.as_deref()).map(mixdog_js::js_trim))
            .filter(|path| !path.trim().is_empty());
        if let Some(path) = project
            && let Err(error) = self.deps().new_place.touch_project(path).await
        {
            tracing::warn!("project recency update failed (non-fatal): {error}");
        }
        Ok(Started { thread: id.clone(), summary, turn })
    }
}

#[cfg(test)]
mod reopen_tests {
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

    use super::*;

    /// The bound of each wait, in real time.
    const BOUND: std::time::Duration = std::time::Duration::from_secs(60);

    fn started(thread: &str) -> Outcome {
        Ok(Started { thread: ThreadId::from(thread.to_owned()), summary: Value::Null, turn: None })
    }

    /// The drain of the stop request that cut an attempt is cancelled: the request it cut is made again once the cut is withdrawn and
    /// answered, and a request made after it starts.
    #[tokio::test]
    async fn a_withdrawn_cut_answers_the_request_it_cut_and_new_requests_start() {
        let data = tempfile::tempdir().expect("a folder");
        let receipts = NewTaskReceipts::new(&data.path().join("userdata"), mixdog_rt::testing::tokens().durability_io);
        let (entered, runs, reopened) = (Arc::new(tokio::sync::Notify::new()), Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        let cut_request = tokio::spawn({
            let (receipts, entered, runs, reopened) = (receipts.clone(), entered.clone(), runs.clone(), reopened.clone());
            async move {
                receipts
                    .run("sub-cut", &serde_json::json!({ "n": 1 }), move |request| async move {
                        if runs.fetch_add(1, Ordering::SeqCst) == 0 {
                            entered.notify_one();
                            request.closing().cancelled().await;
                            return Err(cut());
                        }
                        if !reopened.load(Ordering::SeqCst) {
                            return Err(failed("session", "made again before the cut was withdrawn"));
                        }
                        started("t-cut")
                    })
                    .await
            }
        });
        mixdog_rt::time::timeout(BOUND, entered.notified()).await.expect("the attempt runs");
        receipts.cut();
        reopened.store(true, Ordering::SeqCst);
        receipts.reopen();
        let answer = mixdog_rt::time::timeout(BOUND, cut_request).await.expect("the cut request is answered").expect("joined");
        assert_eq!(answer.expect("started").thread, ThreadId::from("t-cut".to_owned()));
        assert_eq!(runs.load(Ordering::SeqCst), 2, "made once more");
        let later = mixdog_rt::time::timeout(BOUND, receipts.run("sub-later", &serde_json::json!({ "n": 2 }), |_| async { started("t-later") }))
            .await
            .expect("a later request is answered");
        assert_eq!(later.expect("started").thread, ThreadId::from("t-later".to_owned()));
    }
}
