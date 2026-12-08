//! One agent process and the JSON-RPC it speaks: a message per line on its stdin and stdout.
//! The process runs under the process manager (job object / process group), so its whole tree
//! ends with one kill and with the daemon.

use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use mixdog_core_api::domain::command::spawn_form;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::common::EventSource;
use mixdog_core_api::domain::process::CommandSpec;
use mixdog_core_api::domain::process::EnvSpec;
use mixdog_core_api::domain::process::ExitStatus;
use mixdog_core_api::domain::process::OutputMode;
use mixdog_core_api::domain::process::OutputStream;
use mixdog_core_api::domain::process::ProcessError;
use mixdog_core_api::domain::process::ProcessEvent;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::domain::process::ProcessOwner;
use mixdog_core_api::domain::process::SpawnRequest;
use mixdog_protocol::ProcessHandle;
use mixdog_rt::TaskClass;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::agents::lock;
use crate::files::TextFiles;

/// How much of the agent's stderr is kept for an error message.
const STDERR_TAIL_BYTES: usize = 4096;
/// How much of one line of the agent's stderr is told: the rest of a longer line (a progress bar redrawn with `\r`) is
/// passed over.
const STDERR_LINE_BYTES: usize = 32 * 1024;
/// Upper bound on a single JSON-RPC stdout line frame from an agent process so a runaway line cannot OOM the daemon.
const MAX_STDOUT_LINE_BYTES: usize = 32 * 1024 * 1024;

static NEXT_HANDLE: AtomicU64 = AtomicU64::new(0);

/// A JSON-RPC error the agent answered with.
#[derive(Clone, Debug, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Value,
}

impl RpcError {
    /// Textual detail carried in `data`, where present (`String` verbatim, other non-null JSON serialized).
    pub fn data_text(&self) -> Option<String> {
        match &self.data {
            Value::Null => None,
            Value::String(text) if !text.trim().is_empty() => Some(text.clone()),
            Value::String(_) => None,
            other => Some(other.to_string()),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Fault {
    /// The program is not on this machine.
    NotFound,
    /// The process could not be started.
    Start(String),
    Rpc(RpcError),
    /// The process ended; the text is the end of its stderr.
    Closed(String),
    /// A message could not be written to the process, which had not ended then; the text says why. What it writes still
    /// arrives, and only its exit ends it.
    Input(String),
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("the agent's program was not found"),
            Self::Start(detail) => write!(f, "the agent could not be started: {detail}"),
            Self::Rpc(error) => f.write_str(&error.message),
            Self::Input(why) => write!(f, "the agent's input could not be written: {why}"),
            Self::Closed(tail) if tail.trim().is_empty() => f.write_str("the agent process ended"),
            Self::Closed(tail) => write!(f, "the agent process ended: {}", tail.trim()),
        }
    }
}

/// What the agent sends that is not the answer to an awaited request, in the order it wrote it.
#[derive(Debug, PartialEq)]
pub enum Incoming {
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
        /// The report of its context this notification is, as the session that routed it numbered it
        /// ([`crate::session::AgentSession::take`]): its place among the session's reports, and its reading. `None` from the
        /// connection, and for every notification that is no report.
        report: Option<(u64, crate::session::ContextUse)>,
    },
    /// The answer to a request sent with [`Connection::send`]: it takes its place among the
    /// notifications written before it.
    Response {
        id: u64,
        result: Result<Value, RpcError>,
    },
    /// A call of a Mixdog tool the agent made through the session's MCP server: it takes its place among what
    /// the agent wrote, so the turn that reads the one reads the other.
    Tool(crate::mcp::ToolAsk),
}

pub struct Launch {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub env_remove: Vec<String>,
    pub cwd: AbsPath,
    /// Start the process so it can start no other process (see [`SpawnRequest::no_child_processes`]).
    pub no_child_processes: bool,
}

/// A temporary folder of a process's own, cleared away once the process has exited, however it ended: what it unpacked
/// there goes with it.
pub struct Temp {
    pub folder: AbsPath,
    pub files: Arc<dyn TextFiles>,
}

impl Temp {
    /// The variables a program finds its temporary folder by.
    fn env(&self) -> [(String, String); 3] {
        let folder = self.folder.as_path().to_string_lossy().into_owned();
        ["TEMP", "TMP", "TMPDIR"].map(|name| (name.to_owned(), folder.clone()))
    }
}

/// Removes `folder`, which `kind` names, with all it holds. A folder that cannot be removed now is left to the sweep of the
/// daemon's next start.
pub(crate) async fn remove_folder(files: &dyn TextFiles, folder: AbsPath, kind: &str) {
    if let Err(error) = files.remove_folder(folder.clone()).await {
        tracing::warn!("[acp] {kind} {} was not removed: {error}", folder.as_path().display());
    }
}

/// What [`remove_folder`] names a server's temporary folder.
pub(crate) const TEMP_FOLDER: &str = "the agent's temporary folder";

/// What a program run to its exit left.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ran {
    pub stdout: String,
    /// The end of what it wrote to stderr.
    pub stderr: String,
    /// `None` for a process a signal ended.
    pub code: Option<i32>,
}

impl Ran {
    /// What a failed run says of itself: the end of its stderr, else the last line of its stdout, else its exit code.
    pub fn said(&self) -> String {
        let stderr = self.stderr.trim();
        if !stderr.is_empty() {
            return stderr.to_owned();
        }
        match (self.stdout.lines().map(str::trim).rfind(|line| !line.is_empty()), self.code) {
            (Some(line), _) => line.to_owned(),
            (None, Some(code)) => format!("it exited with code {code}"),
            (None, None) => "it was ended by a signal".to_owned(),
        }
    }
}

fn keep_tail(tail: &mut String, bytes: &[u8]) {
    tail.push_str(&String::from_utf8_lossy(bytes));
    let excess = tail.len().saturating_sub(STDERR_TAIL_BYTES);
    if excess > 0 {
        let cut = (excess..tail.len()).find(|at| tail.is_char_boundary(*at)).unwrap_or(tail.len());
        tail.drain(..cut);
    }
}

fn start_fault(error: ProcessError) -> Fault {
    match error {
        ProcessError::ProgramNotFound { .. } => Fault::NotFound,
        other => Fault::Start(other.to_string()),
    }
}

fn spawn_request(launch: Launch, stdin_piped: bool) -> SpawnRequest {
    let (program, args) = spawn_form(&launch.program, &launch.args);
    SpawnRequest {
        handle: ProcessHandle(format!("acp-{}-{}", std::process::id(), NEXT_HANDLE.fetch_add(1, Ordering::Relaxed))),
        command: CommandSpec::Argv { program, args },
        cwd: launch.cwd,
        // The CLI is the user's own program: it needs the user's environment (PATH, proxy, home, keyring session).
        env: EnvSpec { inherit: true, set: launch.env, remove: launch.env_remove },
        pty: None,
        stdin_piped,
        output: OutputMode::Separate,
        owner: ProcessOwner::Internal,
        time_limit: None,
        no_child_processes: launch.no_child_processes,
    }
}

/// Starts `launch`. Every start of an agent's program, and every start that fails, is one line of the daemon log.
async fn spawn_logged(
    processes: &Arc<dyn ProcessManager>,
    launch: Launch,
    stdin_piped: bool,
) -> Result<(ProcessHandle, Box<dyn EventSource<ProcessEvent>>), ProcessError> {
    let run = std::iter::once(&launch.program).chain(&launch.args).map(String::as_str).collect::<Vec<_>>().join(" ");
    let request = spawn_request(launch, stdin_piped);
    let handle = request.handle.clone();
    match processes.spawn_subscribed(request).await {
        Ok((spawned, events)) => {
            mixdog_rt::node_stderr!("[acp] started {run} (pid {})", spawned.pid);
            Ok((handle, events))
        }
        Err(error) => {
            mixdog_rt::node_stderr!("[acp] {run} did not start: {error:?}");
            Err(error)
        }
    }
}

/// A process with its stdin piped, and its events to the exit. The caller owns ending it.
pub async fn spawn_piped(processes: &Arc<dyn ProcessManager>, launch: Launch) -> Result<(ProcessHandle, Box<dyn EventSource<ProcessEvent>>), Fault> {
    spawn_logged(processes, launch, true).await.map_err(start_fault)
}

/// Runs `launch` to its exit. A future dropped before the exit, and a process whose events end without one,
/// leave no process behind.
pub async fn run_to_exit(processes: &Arc<dyn ProcessManager>, launch: Launch) -> Result<Ran, Fault> {
    let (handle, mut events) = spawn_logged(processes, launch, false).await.map_err(start_fault)?;
    let mut ended = KillUnlessExited { processes: processes.clone(), handle, exited: false };
    let mut stdout = Vec::new();
    let mut ran = Ran::default();
    while let Some(event) = events.next().await {
        match event {
            ProcessEvent::Output { stream: OutputStream::Stdout, bytes, .. } => stdout.extend_from_slice(&bytes),
            ProcessEvent::Output { bytes, .. } => keep_tail(&mut ran.stderr, &bytes),
            ProcessEvent::Exited { exit, .. } => {
                ended.exited = true;
                ran.code = match exit.status {
                    ExitStatus::Code(code) => Some(code),
                    ExitStatus::Signal(_) => None,
                };
                break;
            }
        }
    }
    ran.stdout = String::from_utf8_lossy(&stdout).into_owned();
    if ended.exited { Ok(ran) } else { Err(Fault::Closed(ran.stderr)) }
}

/// A future dropped before its process exited leaves no process behind.
struct KillUnlessExited {
    processes: Arc<dyn ProcessManager>,
    handle: ProcessHandle,
    exited: bool,
}

impl Drop for KillUnlessExited {
    fn drop(&mut self) {
        if !self.exited {
            let _ = self.processes.kill(&self.handle);
        }
    }
}

type Waiting = HashMap<u64, oneshot::Sender<Result<Value, Fault>>>;

/// Maximum abandoned request ids retained explicitly per connection; ids evicted past this cap
/// advance a monotonic watermark so valid late answers still never break off sibling sessions.
const MAX_ABANDONED_IDS: usize = 256;

#[derive(Default)]
struct AbandonedIds {
    ids: BTreeSet<u64>,
    evicted_through: u64,
}

impl AbandonedIds {
    fn insert(&mut self, id: u64) {
        if id == 0 || id <= self.evicted_through {
            return;
        }
        if !self.ids.insert(id) {
            return;
        }
        while self.ids.len() > MAX_ABANDONED_IDS {
            if let Some(oldest) = self.ids.pop_first() {
                self.evicted_through = self.evicted_through.max(oldest);
            }
        }
    }

    fn take(&mut self, id: u64) -> bool {
        if self.ids.remove(&id) {
            return true;
        }
        id > 0 && id <= self.evicted_through
    }

    fn clear(&mut self) {
        self.ids.clear();
        self.evicted_through = 0;
    }
}

#[derive(Default)]
struct Requests {
    waiting: Waiting,
    /// The ids of the requests sent with [`Connection::send`] that the agent has not answered yet.
    sent: HashSet<u64>,
    /// Bounded abandoned request ids plus monotonic eviction watermark whose late responses are silently dropped.
    abandoned: AbandonedIds,
}

/// A request whose answer its caller awaits: a caller that leaves first gives it up.
struct RequestGuard<'a> {
    connection: &'a Connection,
    id: u64,
    /// Where the answer arrives; `None` once the caller took it.
    answer: Option<oneshot::Receiver<Result<Value, Fault>>>,
    /// The answer of a request given up is handed on ([`Connection::request_handing_on`]) rather than dropped.
    hands_on: bool,
}

impl Drop for RequestGuard<'_> {
    fn drop(&mut self) {
        let Some(mut answer) = self.answer.take() else { return };
        // Taken under the lock the reader answers under: the answer is either still to come or already in `answer`.
        let unanswered = {
            let mut requests = lock(&self.connection.requests);
            let unanswered = requests.waiting.remove(&self.id).is_some() && !self.connection.exited.is_cancelled();
            if unanswered {
                if self.hands_on {
                    requests.sent.insert(self.id);
                } else {
                    requests.abandoned.insert(self.id);
                }
            }
            unanswered
        };
        if !self.hands_on {
            return;
        }
        if unanswered {
            self.connection.tell_now("$/cancel_request", json!({ "requestId": self.id }));
        } else if let Ok(Ok(result)) = answer.try_recv() {
            self.connection.hand_on(Incoming::Response { id: self.id, result: Ok(result) });
        }
    }
}

struct SendGuard<'a> {
    connection: &'a Connection,
    id: u64,
    armed: bool,
}

impl Drop for SendGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.connection.forget_sent(self.id);
        }
    }
}

/// Tells each who asks for them the whole line `line` of stderr.
fn tell_line(told: &mut Vec<mpsc::UnboundedSender<String>>, line: &[u8]) {
    let text = String::from_utf8_lossy(line).trim().to_owned();
    if !text.is_empty() {
        told.retain(|tx| tx.send(text.clone()).is_ok());
    }
}

pub struct Connection {
    processes: Arc<dyn ProcessManager>,
    handle: ProcessHandle,
    next_id: AtomicU64,
    /// Live (`waiting`, `sent`) and `abandoned` request maps guarded by one lock so transitions are atomic.
    requests: Mutex<Requests>,
    /// Fired by the reader as soon as the root process exits, failing waiting requests immediately.
    root_exited: CancellationToken,
    /// Fired by the reader once the entire process tree has exited and its temporary folder has been removed.
    exited: CancellationToken,
    /// Earliest graceful-close deadline set by [`Connection::close_gracefully`], observed by the reader when
    /// descendants outlive the root process.
    close_deadline: Mutex<Option<mixdog_rt::time::Instant>>,
    stderr: Mutex<String>,
    /// Who is told each whole line the process writes to stderr.
    stderr_lines: Mutex<Vec<mpsc::UnboundedSender<String>>>,
    /// Why this client ended the process itself.
    broken: Mutex<Option<String>>,
    /// What this client writes to the agent's input, in the order it writes it.
    outbox: Arc<Mutex<Outbox>>,
    /// Where what the agent sends unasked goes, while the reader takes it there: the answer of a request its caller gave
    /// up joins it.
    incoming: mpsc::WeakUnboundedSender<Incoming>,
}

/// What became of a line given to the agent's input ([`Connection::put`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Written {
    /// The input took the whole of it.
    Taken,
    /// The input has not taken all this client wrote before it (a line of its own still going in, or bytes the agent
    /// has not read yet): it waits behind that, and goes in after it.
    Behind,
    /// The input takes nothing any more: it was closed (a server being stopped), or the process is gone.
    Closed,
}

/// Told the outcome of a line once it went in, or could not.
type Waiter = oneshot::Sender<Result<(), ProcessError>>;

/// Ownership handle for an armed steer/prompt write on [`Connection`].
/// Owned by the stdin writer (`put_inner` / `write_behind`): proven pre-exposure failures settle
/// `NotSent`, post-exposure write errors or aborts settle `PossiblySent` (held), and a completed
/// stdin write marks `exposed` and returns the still-armed permit to the caller so `Flushed` is
/// settled only once the agent acknowledges or emits an update for the prompt.
pub(crate) struct PromptWritePermit {
    pub(crate) armed: mixdog_core_session::session::run::ArmedSteerPermit,
    pub(crate) written_tx: Option<oneshot::Sender<mixdog_core_session::session::run::ArmedSteerPermit>>,
}

impl PromptWritePermit {
    fn hand_back_written(mut self) {
        self.armed.mark_exposed();
        if let Some(tx) = self.written_tx.take() {
            // If the caller already left before receiving the permit, dropping `armed` (now exposed)
            // settles `PossiblySent` automatically via `ArmedSteerPermit::drop`.
            let _ = tx.send(self.armed);
        } else {
            self.armed.finish_detached(mixdog_core_session::session::run::DeliveryOutcome::PossiblySent);
        }
    }

    fn settle_not_sent(mut self) {
        let _ = self.written_tx.take();
        self.armed.finish_detached(mixdog_core_session::session::run::DeliveryOutcome::NotSent);
    }

    fn settle_possibly_sent(mut self) {
        let _ = self.written_tx.take();
        self.armed.mark_exposed();
        self.armed.finish_detached(mixdog_core_session::session::run::DeliveryOutcome::PossiblySent);
    }
}

/// A write to the agent's input under way, which the input had not ended when it was given.
type Writing = std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), ProcessError>> + Send>>;

/// A line of this client's waiting its turn behind what the agent's input has not taken yet.
struct Line {
    bytes: Vec<u8>,
    /// Who waits for it: a line whose waiter left before its turn is never written.
    waiter: Option<Waiter>,
    /// The line written in its place where the token fired before its turn.
    instead: Option<(CancellationToken, Vec<u8>)>,
    /// Optional terminal-steer writer ownership carried until the line is written or aborted.
    permit: Option<PromptWritePermit>,
}

/// What this client writes to the agent's input, in the order it writes it.
#[derive(Default)]
struct Outbox {
    /// The lines in `behind` are being written, one after another, by a task of their own: a line written meanwhile
    /// joins them.
    writing: bool,
    behind: std::collections::VecDeque<Line>,
}

/// `message` as a line of the agent's input.
fn line_of(message: &Value) -> Vec<u8> {
    let mut line = message.to_string().into_bytes();
    line.push(b'\n');
    line
}

async fn finish_write<F>(processes: &Arc<dyn ProcessManager>, handle: &ProcessHandle, writing: F, waiter: Option<Waiter>, permit: Option<PromptWritePermit>)
where
    F: std::future::Future<Output = Result<(), ProcessError>>,
{
    match permit {
        Some(permit) => {
            let aborted = permit.armed.aborted();
            let outcome = tokio::select! {
                biased;
                written = writing => Some(written),
                () = aborted => None,
            };
            match outcome {
                Some(Ok(())) => {
                    permit.hand_back_written();
                    if let Some(waiter) = waiter {
                        let _ = waiter.send(Ok(()));
                    }
                }
                Some(Err(err)) => {
                    permit.settle_possibly_sent();
                    if let Some(waiter) = waiter {
                        let _ = waiter.send(Err(err));
                    }
                }
                None => {
                    let _ = processes.kill(handle);
                    permit.settle_possibly_sent();
                    if let Some(waiter) = waiter {
                        let _ = waiter.send(Err(ProcessError::StdinClosed));
                    }
                }
            }
        }
        None => {
            let written = writing.await;
            if let Some(waiter) = waiter {
                let _ = waiter.send(written);
            }
        }
    }
}

/// Writes the lines of `outbox` that wait their turn, each once the one before it went in whole, until none waits;
/// `first`, with its waiter, goes before them.
async fn write_behind(
    processes: Arc<dyn ProcessManager>,
    handle: ProcessHandle,
    outbox: Arc<Mutex<Outbox>>,
    first: Option<(Writing, Option<Waiter>, Option<PromptWritePermit>)>,
) {
    if let Some((writing, waiter, permit)) = first {
        finish_write(&processes, &handle, writing, waiter, permit).await;
    }
    loop {
        let Line { bytes, waiter, instead, permit } = {
            let mut outbox = lock(&outbox);
            match outbox.behind.pop_front() {
                Some(line) => line,
                None => {
                    outbox.writing = false;
                    return;
                }
            }
        };
        if waiter.as_ref().is_some_and(oneshot::Sender::is_closed) || permit.as_ref().is_some_and(|p| p.armed.is_aborted()) {
            if let Some(permit) = permit {
                permit.settle_not_sent();
            }
            continue;
        }
        let bytes = match instead {
            Some((stop, instead)) if stop.is_cancelled() => instead,
            _ => bytes,
        };
        if let Some(permit) = permit.as_ref() {
            permit.armed.mark_exposed();
        }
        finish_write(&processes, &handle, processes.write_stdin_whole(&handle, bytes), waiter, permit).await;
    }
}

/// The answer to the agent's request `id`.
fn answer_to(id: Value, result: Result<Value, RpcError>) -> Value {
    match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(error) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": error.code, "message": error.message } }),
    }
}

fn rpc_error(error: &Value) -> RpcError {
    RpcError {
        code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
        message: error.get("message").and_then(Value::as_str).unwrap_or("the agent reported an error").to_owned(),
        data: error.get("data").cloned().unwrap_or(Value::Null),
    }
}

impl Connection {
    /// Starts the agent; what it sends unasked arrives on the returned channel, which ends with the process.
    pub async fn start(processes: Arc<dyn ProcessManager>, launch: Launch) -> Result<(Arc<Self>, mpsc::UnboundedReceiver<Incoming>), Fault> {
        Self::start_in(processes, launch, None).await
    }

    /// [`Connection::start`], the process given `temp` as its temporary folder: the folder is cleared away once the
    /// process has exited, before [`Connection::exited`] fires.
    pub async fn start_in(
        processes: Arc<dyn ProcessManager>,
        mut launch: Launch,
        temp: Option<Temp>,
    ) -> Result<(Arc<Self>, mpsc::UnboundedReceiver<Incoming>), Fault> {
        struct PendingTemp(Option<Temp>);
        impl Drop for PendingTemp {
            fn drop(&mut self) {
                let Some(temp) = self.0.take() else { return };
                if tokio::runtime::Handle::try_current().is_ok() {
                    drop(mixdog_rt::spawn("acp.temp.drop", TaskClass::Work, async move {
                        remove_folder(temp.files.as_ref(), temp.folder, TEMP_FOLDER).await;
                    }));
                }
            }
        }
        launch.env.extend(temp.iter().flat_map(Temp::env));
        let mut pending_temp = PendingTemp(temp);
        let (handle, events) = match spawn_logged(&processes, launch, true).await {
            Ok(started) => started,
            Err(error) => {
                if let Some(temp) = pending_temp.0.take() {
                    remove_folder(temp.files.as_ref(), temp.folder, TEMP_FOLDER).await;
                }
                return Err(start_fault(error));
            }
        };
        let temp = pending_temp.0.take();
        let (tx, rx) = mpsc::unbounded_channel();
        let connection = Arc::new(Self {
            processes: processes.clone(),
            handle: handle.clone(),
            next_id: AtomicU64::new(1),
            requests: Mutex::default(),
            root_exited: CancellationToken::new(),
            exited: CancellationToken::new(),
            close_deadline: Mutex::default(),
            stderr: Mutex::default(),
            stderr_lines: Mutex::default(),
            broken: Mutex::default(),
            outbox: Arc::default(),
            incoming: tx.downgrade(),
        });
        drop(mixdog_rt::spawn("acp.read", TaskClass::Work, read(Arc::downgrade(&connection), processes, handle, events, tx, temp)));
        Ok((connection, rx))
    }

    pub fn handle(&self) -> &ProcessHandle {
        &self.handle
    }

    /// Fires once the process has exited.
    pub fn exited(&self) -> &CancellationToken {
        &self.exited
    }

    /// Each whole line the process writes to stderr, trimmed, from the earliest one of the kept end of its stderr on; the
    /// channel ends with the process.
    pub fn stderr_lines(&self) -> mpsc::UnboundedReceiver<String> {
        let (tx, rx) = mpsc::unbounded_channel();
        let tail = lock(&self.stderr);
        let whole = tail.rfind('\n').map_or("", |end| &tail[..end]);
        for line in whole.lines().map(str::trim).filter(|line| !line.is_empty()) {
            let _ = tx.send(line.to_owned());
        }
        let mut told = lock(&self.stderr_lines);
        if !self.root_exited.is_cancelled() {
            told.push(tx);
        }
        drop(told);
        rx
    }

    /// The process wrote `bytes` to stderr, after the unfinished line `line`.
    fn stderr_written(&self, line: &mut Vec<u8>, bytes: &[u8]) {
        let mut tail = lock(&self.stderr);
        keep_tail(&mut tail, bytes);
        let mut told = lock(&self.stderr_lines);
        for byte in bytes {
            if *byte == b'\n' {
                tell_line(&mut told, &std::mem::take(line));
            } else if line.len() < STDERR_LINE_BYTES {
                line.push(*byte);
            }
        }
    }

    /// A whole line the process wrote to stdout: a message, or a line that is none, which is passed over.
    fn stdout_line(&self, text: &[u8], out: &mpsc::UnboundedSender<Incoming>) {
        if text.iter().all(u8::is_ascii_whitespace) {
            return;
        }
        match serde_json::from_slice::<Value>(text) {
            Ok(message) => self.dispatch(message, out),
            Err(error) => tracing::warn!("[acp] a line of the agent's output is not JSON: {error}"),
        }
    }

    /// The fault of a process that ended, with the end of what it wrote to stderr.
    pub fn closed(&self) -> Fault {
        Fault::Closed(lock(&self.broken).clone().unwrap_or_else(|| lock(&self.stderr).clone()))
    }

    /// A write to an agent that stopped reading its stdin ends with the process. One its input refuses fails alone: the
    /// process is ended by its exit only. The line goes in after every line written before it ([`Self::put`]); a caller
    /// that leaves while it waits its turn behind them has it never written.
    async fn write(&self, message: Value) -> Result<(), Fault> {
        self.write_inner(message, None).await
    }

    async fn write_inner(&self, message: Value, permit: Option<PromptWritePermit>) -> Result<(), Fault> {
        if self.root_exited.is_cancelled() {
            if let Some(permit) = permit {
                permit.settle_not_sent();
            }
            return Err(self.closed());
        }
        if permit.as_ref().is_some_and(|p| p.armed.is_aborted()) {
            if let Some(permit) = permit {
                permit.settle_not_sent();
            }
            return Err(Fault::Input("prompt write aborted before exposure".to_owned()));
        }
        let (waiter, written) = oneshot::channel();
        match self.put_inner(line_of(&message), Some(waiter), None, permit) {
            Ok(Written::Behind) => tokio::select! {
                biased;
                () = self.root_exited.cancelled() => Err(self.closed()),
                written = written => written.unwrap_or(Err(ProcessError::StdinClosed)).map_err(|error| self.input_fault(error)),
            },
            Ok(_) => Ok(()),
            Err(error) => Err(self.input_fault(error)),
        }
    }

    /// What a write the agent's input refused with `error` fails with: the end of the process, where it has ended.
    fn input_fault(&self, error: ProcessError) -> Fault {
        if self.root_exited.is_cancelled() { self.closed() } else { Fault::Input(error.to_string()) }
    }

    /// Gives the agent's input the line `bytes`, after every line this client gave it before. Where nothing of those waits
    /// and the input takes the whole of it at once, it is in. Otherwise it waits its turn behind what the input has not
    /// taken yet, all of it this client's own (a line still going in, or bytes the agent has not read yet), which tells
    /// nothing of whether the agent reads; a task of its own writes it once the line before it went in whole, and tells
    /// `waiter`. `instead`, a token and a line, has that line go in its place where the token fired before its turn.
    /// `Err` where the input takes nothing any more. `write_stdin` is the manager's non-blocking write, so one poll ends
    /// an attempt that does not stay under way.
    fn put(&self, bytes: Vec<u8>, waiter: Option<Waiter>, instead: Option<(CancellationToken, Vec<u8>)>) -> Result<Written, ProcessError> {
        self.put_inner(bytes, waiter, instead, None)
    }

    fn put_inner(
        &self,
        bytes: Vec<u8>,
        waiter: Option<Waiter>,
        instead: Option<(CancellationToken, Vec<u8>)>,
        mut permit: Option<PromptWritePermit>,
    ) -> Result<Written, ProcessError> {
        let mut outbox = lock(&self.outbox);
        if outbox.writing {
            outbox.behind.push_back(Line { bytes, waiter, instead, permit });
            return Ok(Written::Behind);
        }
        let (bytes, instead) = match instead {
            Some((stop, instead)) if stop.is_cancelled() => (instead, None),
            instead => (bytes, instead),
        };
        let (processes, handle, attempt) = (self.processes.clone(), self.handle.clone(), bytes.clone());
        let mut now: Writing = Box::pin(async move { processes.write_stdin(&handle, attempt).await });
        let first = match now.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())) {
            std::task::Poll::Ready(Ok(())) => {
                if let Some(permit) = permit.take() {
                    permit.hand_back_written();
                }
                return Ok(Written::Taken);
            }
            std::task::Poll::Ready(Err(ProcessError::Overloaded { .. })) => {
                outbox.behind.push_back(Line { bytes, waiter, instead, permit });
                None
            }
            std::task::Poll::Ready(Err(error)) => {
                if let Some(permit) = permit.take() {
                    permit.settle_not_sent();
                }
                return Err(error);
            }
            std::task::Poll::Pending => {
                if let Some(p) = permit.as_ref() {
                    p.armed.mark_exposed();
                }
                Some((now, waiter, permit))
            }
        };
        outbox.writing = true;
        drop(outbox);
        drop(mixdog_rt::spawn("acp.write", TaskClass::Work, write_behind(self.processes.clone(), self.handle.clone(), self.outbox.clone(), first)));
        Ok(Written::Behind)
    }

    /// Writes `message` as [`Self::put`] puts it, without waiting for it, `instead` going in its place where its token
    /// fires before its turn.
    fn write_now(&self, message: &Value, instead: Option<(CancellationToken, Vec<u8>)>) -> Written {
        self.put(line_of(message), None, instead).unwrap_or(Written::Closed)
    }

    /// The notification `method`, written as [`Self::write_now`] writes.
    pub(crate) fn tell_now(&self, method: &str, params: Value) -> Written {
        self.write_now(&json!({ "jsonrpc": "2.0", "method": method, "params": params }), None)
    }

    /// The answer to the agent's request `id`, written as [`Self::write_now`] writes.
    pub(crate) fn answer_now(&self, id: Value, result: Result<Value, RpcError>) -> Written {
        self.write_now(&answer_to(id, result), None)
    }

    /// [`Self::answer_now`], answered `instead` where `stop` fires before the answer's turn.
    pub(crate) fn answer_now_unless(&self, id: Value, result: Result<Value, RpcError>, stop: &CancellationToken, instead: Result<Value, RpcError>) -> Written {
        let instead = line_of(&answer_to(id.clone(), instead));
        self.write_now(&answer_to(id, result), Some((stop.clone(), instead)))
    }

    /// `message` joins what the agent sends unasked, while that is read.
    fn hand_on(&self, message: Incoming) {
        if let Some(incoming) = self.incoming.upgrade() {
            let _ = incoming.send(message);
        }
    }

    /// The agent broke the protocol in a way that leaves a request without its answer, or the one session of a process of
    /// its own was given up: the process is ended, which fails everything that waits on it.
    pub(crate) fn break_off(&self, why: &str) {
        tracing::warn!("[acp] the agent's process is ended: {why}");
        lock(&self.broken).get_or_insert_with(|| why.to_owned());
        self.kill();
    }

    /// A request whose answer this call waits for.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, Fault> {
        self.request_as(self.reserve(), method, params).await
    }

    /// [`Connection::request`] under the id [`Connection::reserve`] gave, which its caller can name to the agent while it
    /// waits.
    pub(crate) async fn request_as(&self, id: u64, method: &str, params: Value) -> Result<Value, Fault> {
        self.ask(id, method, params, false).await
    }

    /// [`Connection::request_as`] for a caller that may leave before the answer: the agent is then told the request was given
    /// up (`$/cancel_request`, written as [`Self::tell_now`] writes), and the answer, whenever it comes, arrives as
    /// [`Incoming::Response`] under `id`, as the answer to a [`Connection::send`] does. Nothing waits for it meanwhile.
    pub(crate) async fn request_handing_on(&self, id: u64, method: &str, params: Value) -> Result<Value, Fault> {
        self.ask(id, method, params, true).await
    }

    async fn ask(&self, id: u64, method: &str, params: Value, hands_on: bool) -> Result<Value, Fault> {
        let (tx, rx) = oneshot::channel();
        {
            let mut requests = lock(&self.requests);
            // The reader fails what waits only after it fired the token: a request entered after that is failed here.
            if self.root_exited.is_cancelled() {
                return Err(self.closed());
            }
            requests.waiting.insert(id, tx);
        }
        let mut guard = RequestGuard { connection: self, id, answer: Some(rx), hands_on };
        if let Err(fault) = self.write(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })).await {
            // Never written whole: there is no answer to come.
            guard.answer = None;
            lock(&self.requests).waiting.remove(&id);
            return Err(fault);
        }
        let answer = guard.answer.as_mut().expect("held until the answer is taken");
        let result = answer.await.unwrap_or_else(|_| Err(self.closed()));
        guard.answer = None;
        result
    }

    /// A request whose answer arrives as [`Incoming::Response`], after every notification the agent wrote before it.
    pub async fn send(&self, method: &str, params: Value) -> Result<u64, Fault> {
        let id = self.reserve();
        self.send_as(id, method, params).await.map(|()| id)
    }

    /// The id of a request sent next with [`Connection::send_as`] or [`Connection::request_as`]: the reader can be told
    /// whose answer it is before the agent can answer it.
    pub fn reserve(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// [`Connection::send`] under the id [`Connection::reserve`] gave.
    pub async fn send_as(&self, id: u64, method: &str, params: Value) -> Result<(), Fault> {
        lock(&self.requests).sent.insert(id);
        let mut guard = SendGuard { connection: self, id, armed: true };
        self.write(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })).await?;
        guard.armed = false;
        Ok(())
    }

    /// [`Connection::send_as`] transferring steer-write ownership to the stdin writer and returning
    /// the exposed [`ArmedSteerPermit`] once the line is written to stdin (still unsettled until
    /// agent acknowledgement or update).
    pub(crate) async fn send_as_with_permit(
        &self,
        id: u64,
        method: &str,
        params: Value,
        armed: mixdog_core_session::session::run::ArmedSteerPermit,
    ) -> Result<mixdog_core_session::session::run::ArmedSteerPermit, Fault> {
        lock(&self.requests).sent.insert(id);
        let mut guard = SendGuard { connection: self, id, armed: true };
        let (written_tx, written_rx) = oneshot::channel();
        let permit = PromptWritePermit { armed, written_tx: Some(written_tx) };
        self.write_inner(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }), Some(permit)).await?;
        guard.armed = false;
        written_rx.await.map_err(|_| self.closed())
    }

    /// Sends a JSON-RPC request under `id` with an armed steer permit and awaits the agent's
    /// response. Pre-exposure write failures settle `NotSent` and return `Err((fault, None))`.
    /// Once written, the exposed permit is returned alongside the RPC result (including explicit
    /// `Fault::Rpc` refusals) or dropped as `PossiblySent` on transport loss / abort.
    pub(crate) async fn request_with_permit(
        &self,
        id: u64,
        method: &str,
        params: Value,
        armed: mixdog_core_session::session::run::ArmedSteerPermit,
    ) -> Result<(Result<Value, Fault>, mixdog_core_session::session::run::ArmedSteerPermit), Fault> {
        let (tx, rx) = oneshot::channel();
        {
            let mut requests = lock(&self.requests);
            if self.root_exited.is_cancelled() {
                armed.finish_detached(mixdog_core_session::session::run::DeliveryOutcome::NotSent);
                return Err(self.closed());
            }
            requests.waiting.insert(id, tx);
        }
        let mut guard = RequestGuard { connection: self, id, answer: Some(rx), hands_on: false };
        let (written_tx, written_rx) = oneshot::channel();
        let permit = PromptWritePermit { armed, written_tx: Some(written_tx) };
        if let Err(fault) = self.write_inner(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }), Some(permit)).await {
            guard.answer = None;
            lock(&self.requests).waiting.remove(&id);
            return Err(fault);
        }
        let Ok(armed) = written_rx.await else {
            guard.answer = None;
            lock(&self.requests).waiting.remove(&id);
            return Err(self.closed());
        };
        let answer = guard.answer.as_mut().expect("held until the answer is taken");
        let aborted = armed.aborted();
        let result = tokio::select! {
            biased;
            res = answer => res.unwrap_or_else(|_| Err(self.closed())),
            () = aborted => Err(Fault::Input("steer request aborted after exposure".to_owned())),
        };
        guard.answer = None;
        Ok((result, armed))
    }

    /// Removes an abandoned prompt id from `sent` and records it as abandoned atomically under one lock so
    /// unanswered cancelled prompts never accumulate and late answers never break off sibling sessions.
    pub(crate) fn forget_sent(&self, id: u64) {
        let mut requests = lock(&self.requests);
        if requests.sent.remove(&id) && !self.root_exited.is_cancelled() {
            requests.abandoned.insert(id);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn sent_len(&self) -> usize {
        lock(&self.requests).sent.len()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn waiting_len(&self) -> usize {
        lock(&self.requests).waiting.len()
    }

    /// Whether the answer to request `id` is still awaited.
    #[cfg(any(test, feature = "test-support"))]
    pub fn waits_for(&self, id: u64) -> bool {
        lock(&self.requests).waiting.contains_key(&id)
    }

    pub async fn notify(&self, method: &str, params: Value) -> Result<(), Fault> {
        self.write(json!({ "jsonrpc": "2.0", "method": method, "params": params })).await
    }

    /// The answer to a request of the agent's.
    pub async fn respond(&self, id: Value, result: Result<Value, RpcError>) {
        // An agent that is gone has nobody to answer.
        let _ = self.write(answer_to(id, result)).await;
    }

    /// Ends the process tree; the exit follows on the channel.
    pub fn kill(&self) {
        let _ = self.processes.kill(&self.handle);
    }

    /// Ends the process tree as the end of its input ends it, so it clears away what it made: its stdin is closed, and
    /// any process (root or descendant) still running after `grace` is ended by force. Resolves once the entire tree
    /// has exited and its temporary folder has been removed.
    pub async fn close_gracefully(&self, grace: std::time::Duration) {
        if !self.exited.is_cancelled() {
            let deadline = mixdog_rt::time::Instant::now() + grace;
            {
                let mut stored = lock(&self.close_deadline);
                *stored = Some(stored.map_or(deadline, |prev| prev.min(deadline)));
            }
            if !self.root_exited.is_cancelled() {
                let _ = self.processes.close_stdin(&self.handle);
                let remaining = deadline.saturating_duration_since(mixdog_rt::time::Instant::now());
                if mixdog_rt::time::timeout(remaining, self.root_exited.cancelled()).await.is_err() {
                    tracing::warn!("[acp] the agent's process did not end within {} s of the end of its input: it is ended", grace.as_secs());
                    let _ = self.processes.kill_tree(&self.handle).await;
                }
            }
        }
        self.exited.cancelled().await;
    }

    fn dispatch(&self, message: Value, out: &mpsc::UnboundedSender<Incoming>) {
        let method = message.get("method").and_then(Value::as_str).map(str::to_owned);
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let incoming = match (method, message.get("id")) {
            (Some(method), Some(id)) if !id.is_null() => Incoming::Request { id: id.clone(), method, params },
            (Some(method), _) => Incoming::Notification { method, params, report: None },
            // The agent's answer to a line it could not read as a request (JSON-RPC's parse error, invalid request): it
            // answers no request of this client's, and the process goes on.
            (None, Some(id)) if id.is_null() => {
                if let Some(error) = message.get("error").filter(|error| !error.is_null()) {
                    tracing::warn!("[acp] the agent reported an error of no request: {}", rpc_error(error).message);
                }
                return;
            }
            (None, Some(id)) => {
                let result = match message.get("error") {
                    Some(error) if !error.is_null() => Err(rpc_error(error)),
                    _ => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                };
                // An answer to no request of this client: the request it was meant for would wait for ever.
                let Some(id) = id.as_u64() else { return self.break_off("it answered a request this client never made") };
                let mut requests = lock(&self.requests);
                if let Some(waiter) = requests.waiting.remove(&id) {
                    // Told under the lock a caller that leaves gives the request up under: it finds the answer there.
                    let _ = waiter.send(result.map_err(Fault::Rpc));
                    return;
                }
                let sent = requests.sent.remove(&id);
                let abandoned = !sent && requests.abandoned.take(id);
                drop(requests);
                match (sent, abandoned) {
                    (true, _) => Incoming::Response { id, result },
                    (false, true) => return,
                    (false, false) => return self.break_off("it answered a request this client never made"),
                }
            }
            (None, None) => return,
        };
        let _ = out.send(incoming);
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if !self.root_exited.is_cancelled() {
            self.kill();
        }
    }
}

/// Reads the process to its exit, waits for or ends any surviving descendants, then clears away its temporary folder.
/// It holds the connection only while it handles an event: a connection nobody holds any more is dropped, which ends
/// the process, and the exit ends this.
async fn read(
    connection: std::sync::Weak<Connection>,
    processes: Arc<dyn ProcessManager>,
    handle: ProcessHandle,
    events: Box<dyn EventSource<ProcessEvent>>,
    out: mpsc::UnboundedSender<Incoming>,
    temp: Option<Temp>,
) {
    read_with_limit(connection, processes, handle, events, out, temp, MAX_STDOUT_LINE_BYTES).await;
}

async fn read_with_limit(
    connection: std::sync::Weak<Connection>,
    processes: Arc<dyn ProcessManager>,
    handle: ProcessHandle,
    mut events: Box<dyn EventSource<ProcessEvent>>,
    out: mpsc::UnboundedSender<Incoming>,
    temp: Option<Temp>,
    max_stdout_line_bytes: usize,
) {
    let mut line: Vec<u8> = Vec::new();
    let mut oversized = false;
    let mut err_line: Vec<u8> = Vec::new();
    let mut exited = false;
    'reading: while let Some(event) = events.next().await {
        let Some(connection) = connection.upgrade() else { continue };
        match event {
            ProcessEvent::Output { stream: OutputStream::Stdout, bytes, .. } => {
                for byte in bytes {
                    if byte == b'\n' {
                        connection.stdout_line(&std::mem::take(&mut line), &out);
                    } else if line.len() >= max_stdout_line_bytes {
                        oversized = true;
                        line.clear();
                        line.shrink_to_fit();
                        connection.break_off(&format!("it wrote a stdout frame exceeding {max_stdout_line_bytes} bytes"));
                        break 'reading;
                    } else {
                        line.push(byte);
                    }
                }
            }
            ProcessEvent::Output { bytes, .. } => connection.stderr_written(&mut err_line, &bytes),
            ProcessEvent::Exited { .. } => {
                exited = true;
                break;
            }
        }
    }
    let connection = connection.upgrade();
    // What the process wrote last with no end of line after it is a whole line too, read before its exit fails what waits.
    if let Some(connection) = &connection {
        if !oversized {
            connection.stdout_line(&line, &out);
        }
        tell_line(&mut lock(&connection.stderr_lines), &err_line);
        connection.root_exited.cancel();
        lock(&connection.stderr_lines).clear();
        let waiting: Vec<_> = {
            let mut requests = lock(&connection.requests);
            requests.sent.clear();
            requests.abandoned.clear();
            requests.waiting.drain().collect()
        };
        for (_, waiter) in waiting {
            let _ = waiter.send(Err(connection.closed()));
        }
    }
    // A source that ended without the exit tells nothing of the process: end the whole tree.
    if !exited {
        let _ = processes.kill_tree(&handle).await;
    } else if processes.tree_alive(&handle) {
        let deadline = connection.as_ref().and_then(|c| *lock(&c.close_deadline));
        let gone = match deadline {
            Some(deadline) => {
                let remaining = deadline.saturating_duration_since(mixdog_rt::time::Instant::now());
                if remaining.is_zero() {
                    false
                } else {
                    let abort = CancellationToken::new();
                    match mixdog_rt::time::timeout(remaining, processes.wait_tree_gone(&handle, &abort)).await {
                        Ok(gone) => gone,
                        Err(_) => {
                            abort.cancel();
                            false
                        }
                    }
                }
            }
            None => false,
        };
        if !gone {
            if deadline.is_some() {
                tracing::warn!("[acp] descendants of the agent's process did not end within the close grace: ending the process tree");
            }
            let _ = processes.kill_tree(&handle).await;
        }
    }
    if let Some(temp) = temp {
        remove_folder(temp.files.as_ref(), temp.folder, TEMP_FOLDER).await;
    }
    if let Some(connection) = connection {
        connection.exited.cancel();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use async_trait::async_trait;
    use mixdog_core_api::domain::process::ProcessInfo;
    use mixdog_core_api::domain::process::PtySize;
    use mixdog_core_api::domain::process::SpawnedProcess;

    use super::*;

    struct ScriptedEvents(mpsc::UnboundedReceiver<ProcessEvent>);

    #[async_trait]
    impl EventSource<ProcessEvent> for ScriptedEvents {
        async fn next(&mut self) -> Option<ProcessEvent> {
            self.0.recv().await
        }
    }

    struct ScriptedProcesses {
        events: Mutex<Option<mpsc::UnboundedReceiver<ProcessEvent>>>,
        killed: Arc<std::sync::atomic::AtomicBool>,
    }

    #[async_trait]
    impl ProcessManager for ScriptedProcesses {
        async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
            Ok(SpawnedProcess { handle: request.handle, pid: 1 })
        }

        fn subscribe(&self, _handle: &ProcessHandle, _from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
            let rx = lock(&self.events).take().expect("single subscriber");
            Ok(Box::new(ScriptedEvents(rx)))
        }

        fn subscribe_holding(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
            self.subscribe(handle, from_seq)
        }

        async fn write_stdin(&self, _handle: &ProcessHandle, _bytes: Vec<u8>) -> Result<(), ProcessError> {
            Ok(())
        }

        fn close_stdin(&self, _handle: &ProcessHandle) -> Result<(), ProcessError> {
            Ok(())
        }

        fn resize_pty(&self, _handle: &ProcessHandle, _size: PtySize) -> Result<(), ProcessError> {
            Ok(())
        }

        fn kill(&self, _handle: &ProcessHandle) -> Result<(), ProcessError> {
            self.killed.store(true, Ordering::SeqCst);
            Ok(())
        }

        fn list(&self) -> Vec<ProcessInfo> {
            Vec::new()
        }
    }

    /// A process that takes none of its input and writes nothing until it is ended.
    struct Stalled;

    struct Silent;

    #[async_trait]
    impl EventSource<ProcessEvent> for Silent {
        async fn next(&mut self) -> Option<ProcessEvent> {
            std::future::pending().await
        }
    }

    #[async_trait]
    impl ProcessManager for Stalled {
        async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
            Ok(SpawnedProcess { handle: request.handle, pid: 1 })
        }

        fn subscribe(&self, _handle: &ProcessHandle, _from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
            Ok(Box::new(Silent))
        }

        fn subscribe_holding(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
            self.subscribe(handle, from_seq)
        }

        async fn write_stdin(&self, _handle: &ProcessHandle, _bytes: Vec<u8>) -> Result<(), ProcessError> {
            std::future::pending().await
        }

        fn close_stdin(&self, _handle: &ProcessHandle) -> Result<(), ProcessError> {
            Ok(())
        }

        fn resize_pty(&self, _handle: &ProcessHandle, _size: PtySize) -> Result<(), ProcessError> {
            Ok(())
        }

        fn kill(&self, _handle: &ProcessHandle) -> Result<(), ProcessError> {
            Ok(())
        }

        fn list(&self) -> Vec<ProcessInfo> {
            Vec::new()
        }
    }

    #[tokio::test]
    async fn dropped_request_and_forgotten_sent_ids_are_cleaned_up_without_breaking_on_late_answers() {
        let _ = mixdog_rt::testing::tokens();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let killed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let processes: Arc<dyn ProcessManager> = Arc::new(ScriptedProcesses { events: Mutex::new(Some(event_rx)), killed: killed.clone() });
        let cwd = AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
        let (connection, mut incoming) = Connection::start(
            processes,
            Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false },
        )
        .await
        .expect("connection");

        // Dropping a pending Connection::request immediately removes its entry from `waiting`.
        let req_fut = connection.request("session/new", json!({}));
        let _ = mixdog_rt::time::timeout(std::time::Duration::from_millis(10), req_fut).await;
        assert_eq!(connection.waiting_len(), 0, "dropped request must be removed from waiting");

        // Late answer for the dropped request id (1) must be ignored instead of killing the connection.
        let (out_tx, mut out_rx) = mpsc::unbounded_channel();
        connection.dispatch(json!({ "jsonrpc": "2.0", "id": 1, "result": {} }), &out_tx);
        assert!(!killed.load(Ordering::SeqCst), "late answer to dropped request must not kill connection");
        assert!(out_rx.try_recv().is_err());

        // Forgetting an abandoned prompt id removes it from `sent`, and a late answer for it is ignored.
        let prompt_id = connection.send("session/prompt", json!({})).await.expect("send");
        assert_eq!(connection.sent_len(), 1);
        connection.forget_sent(prompt_id);
        assert_eq!(connection.sent_len(), 0, "forgotten prompt id must be removed from sent");
        connection.dispatch(json!({ "jsonrpc": "2.0", "id": prompt_id, "result": { "stopReason": "cancelled" } }), &out_tx);
        assert!(!killed.load(Ordering::SeqCst), "late answer to forgotten prompt must not kill connection");
        assert!(out_rx.try_recv().is_err());

        // An answer to a truly unknown id still breaks off the connection.
        connection.dispatch(json!({ "jsonrpc": "2.0", "id": 99_999, "result": {} }), &out_tx);
        assert!(killed.load(Ordering::SeqCst), "bogus response id must still break off the connection");

        drop(event_tx);
        let _ = incoming.recv().await;
    }

    /// Abandoning >256 requests advances the monotonic eviction watermark so valid late answers for
    /// earlier evicted abandoned ids never break off sibling sessions, while live requests still resolve and
    /// unissued ids still break off the connection.
    #[tokio::test]
    async fn late_answers_after_more_than_256_abandoned_requests_never_break_connection() {
        let _ = mixdog_rt::testing::tokens();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let killed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let processes: Arc<dyn ProcessManager> = Arc::new(ScriptedProcesses { events: Mutex::new(Some(event_rx)), killed: killed.clone() });
        let cwd = AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
        let (connection, mut incoming) = Connection::start(
            processes,
            Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false },
        )
        .await
        .expect("connection");

        // Keep one live request open BEFORE abandoning >256 subsequent requests.
        let live_id = connection.send("session/prompt", json!({})).await.expect("live send");
        assert_eq!(live_id, 1);

        let total_abandoned = MAX_ABANDONED_IDS + 44;
        let mut abandoned_ids = Vec::with_capacity(total_abandoned);
        for _ in 0..total_abandoned {
            let id = connection.send("session/prompt", json!({})).await.expect("send");
            connection.forget_sent(id);
            abandoned_ids.push(id);
        }
        assert_eq!(connection.sent_len(), 1, "only live_id remains in sent");

        // Late answers for the earliest (evicted past MAX_ABANDONED_IDS) and latest abandoned ids must all be ignored.
        let (out_tx, mut out_rx) = mpsc::unbounded_channel();
        for &id in &[abandoned_ids[0], abandoned_ids[1], abandoned_ids[20], abandoned_ids[total_abandoned - 1]] {
            connection.dispatch(json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "cancelled" } }), &out_tx);
            assert!(!killed.load(Ordering::SeqCst), "valid late answer for abandoned id {id} must not kill connection");
            assert!(out_rx.try_recv().is_err());
        }

        // The live request opened before the evicted watermark still delivers its response normally.
        connection.dispatch(json!({ "jsonrpc": "2.0", "id": live_id, "result": { "stopReason": "end_turn" } }), &out_tx);
        assert!(!killed.load(Ordering::SeqCst));
        assert!(matches!(out_rx.try_recv(), Ok(Incoming::Response { id, result: Ok(_) }) if id == live_id));

        // Unissued ids (0 or past issued range) still break off the connection.
        connection.dispatch(json!({ "jsonrpc": "2.0", "id": 0, "result": {} }), &out_tx);
        assert!(killed.load(Ordering::SeqCst), "id 0 must still break off the connection");

        drop(event_tx);
        let _ = incoming.recv().await;
    }

    /// Removing an id from `sent` and inserting it into `abandoned` happen under one lock,
    /// so a concurrent response dispatch can never fall between them and call `break_off`.
    #[tokio::test]
    async fn concurrent_forget_sent_and_dispatch_has_no_race_window() {
        let _ = mixdog_rt::testing::tokens();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let killed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let processes: Arc<dyn ProcessManager> = Arc::new(ScriptedProcesses { events: Mutex::new(Some(event_rx)), killed: killed.clone() });
        let cwd = AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
        let (connection, mut incoming) = Connection::start(
            processes,
            Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false },
        )
        .await
        .expect("connection");

        let rounds = 400u64;
        let mut ids = Vec::with_capacity(rounds as usize);
        for _ in 0..rounds {
            ids.push(connection.send("session/prompt", json!({})).await.expect("send"));
        }

        let (out_tx, _out_rx) = mpsc::unbounded_channel();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let conn_forget = connection.clone();
        let ids_forget = ids.clone();
        let b1 = barrier.clone();
        let t1 = std::thread::spawn(move || {
            b1.wait();
            for id in ids_forget {
                conn_forget.forget_sent(id);
            }
        });
        let conn_dispatch = connection.clone();
        let b2 = barrier.clone();
        let t2 = std::thread::spawn(move || {
            b2.wait();
            for id in ids {
                conn_dispatch.dispatch(json!({ "jsonrpc": "2.0", "id": id, "result": {} }), &out_tx);
            }
        });
        t1.join().expect("forget thread");
        t2.join().expect("dispatch thread");
        assert!(!killed.load(Ordering::SeqCst), "concurrent forget_sent and dispatch must never fall into a race window");

        drop(event_tx);
        let _ = incoming.recv().await;
    }

    #[tokio::test]
    async fn a_request_whose_call_is_dropped_leaves_no_answer_awaited() {
        let _ = mixdog_rt::testing::tokens();
        let cwd = AbsPath::new(std::env::temp_dir()).expect("an absolute folder");
        let launch = Launch { program: "agent".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false };
        let (connection, _incoming) = Connection::start(Arc::new(Stalled), launch).await.expect("the process starts");
        let limit = Duration::from_millis(20);
        assert!(mixdog_rt::time::timeout(limit, connection.request("initialize", json!({}))).await.is_err());
        let id = connection.reserve();
        assert!(mixdog_rt::time::timeout(limit, connection.send_as(id, "session/prompt", json!({}))).await.is_err());
        assert_eq!(connection.waiting_len(), 0, "the request's answer is awaited no more");
        assert_eq!(connection.sent_len(), 0, "the prompt's answer is awaited no more");
    }

    /// A request ends with the answer that names it or with the end of the process: a refusal ends that request alone,
    /// and an answer the process wrote just before it ended is its request's answer, not the end.
    #[tokio::test]
    async fn a_request_ends_with_its_own_answer_or_with_the_end_of_the_process() {
        let _ = mixdog_rt::testing::tokens();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let killed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let processes = Arc::new(ScriptedProcesses { events: Mutex::new(Some(event_rx)), killed: killed.clone() });
        let cwd = AbsPath::new(std::env::temp_dir()).expect("an absolute folder");
        let launch = Launch { program: "agent".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false };
        let (connection, _incoming) = Connection::start(processes, launch).await.expect("starts");
        let mut requests: Vec<_> = (0..3).map(|_| Box::pin(connection.request("session/new", json!({})))).collect();
        // Each is written, under ids 1, 2 and 3, before the process says anything.
        std::future::poll_fn(|cx| {
            for request in &mut requests {
                assert!(request.as_mut().poll(cx).is_pending());
            }
            std::task::Poll::Ready(())
        })
        .await;
        let line = |message: Value| ProcessEvent::Output { seq: 0, stream: OutputStream::Stdout, bytes: format!("{message}\n").into_bytes() };
        let (refused, answered, lost) = {
            let mut requests = requests.into_iter();
            (requests.next().expect("1"), requests.next().expect("2"), requests.next().expect("3"))
        };

        event_tx.send(line(json!({ "jsonrpc": "2.0", "id": 1, "error": { "code": -32603, "message": "no room for a session" } }))).expect("the refusal");
        match refused.await {
            Err(Fault::Rpc(error)) => assert_eq!((error.code, error.message.as_str()), (-32603, "no room for a session")),
            other => panic!("not the refusal: {other:?}"),
        }
        assert!(!connection.exited().is_cancelled() && !killed.load(Ordering::SeqCst), "a refusal ends its request alone");

        event_tx.send(line(json!({ "jsonrpc": "2.0", "id": 2, "result": { "sessionId": "sess-last" } }))).expect("the last answer");
        let exit = mixdog_core_api::domain::process::ProcessExit { status: ExitStatus::Code(0), killed: None };
        event_tx.send(ProcessEvent::Exited { seq: 0, exit }).expect("the exit");
        assert_eq!(answered.await.expect("the answer written before the end")["sessionId"], "sess-last");
        assert!(matches!(lost.await, Err(Fault::Closed(_))), "a request the process never answered ends with the process");
    }

    #[tokio::test]
    async fn oversized_stdout_frame_breaks_off_cleanly_without_unbounded_buffering() {
        let _ = mixdog_rt::testing::tokens();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let killed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let processes = Arc::new(ScriptedProcesses { events: Mutex::new(Some(event_rx)), killed: killed.clone() });
        let cwd = AbsPath::new(std::env::temp_dir()).expect("an absolute folder");
        let launch = Launch { program: "agent".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false };
        let (connection, _incoming) = Connection::start(processes, launch).await.expect("starts");

        // Feed an unterminated line larger than MAX_STDOUT_LINE_BYTES with NO newline and NO EOF:
        // the reader must fail fast and break off the connection immediately rather than waiting forever.
        let chunk = vec![b'x'; 1024 * 1024];
        for seq in 1..=33 {
            let _ = event_tx.send(ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: chunk.clone() });
        }

        mixdog_rt::time::timeout(Duration::from_secs(5), connection.exited().cancelled())
            .await
            .expect("connection must fail fast on unterminated oversized stdout frame");
        assert!(killed.load(Ordering::SeqCst), "oversized stdout frame must break off the connection");
        assert!(connection.closed().to_string().contains("frame"), "{}", connection.closed());
        drop(event_tx);
    }
}
