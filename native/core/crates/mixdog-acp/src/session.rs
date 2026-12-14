//! One Mixdog session's agent: its process, the agent's own session in it, and the place every
//! message the agent sends unasked goes to (the turn that runs, or the session while none does).

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::process::ProcessManager;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::agents::lock;
use crate::connection::Connection;
use crate::connection::Fault;
use crate::connection::Incoming;
use crate::connection::Launch;
use crate::connection::RpcError;
use crate::connection::Temp;
use crate::connection::Written;
use crate::files::TextFiles;
use crate::files::read_text_file_with;
use mixdog_tools::policy::GrantKey;

use crate::mcp::Handover;
use crate::mcp::SERVER_NAME;
use crate::mcp::ToolAsk;
use crate::mcp::ToolServer;
use crate::preset::AgentFile;
use crate::preset::AgentPreset;
use crate::preset::OwnToolsOff;
use crate::preset::Reopen;
use crate::rows::AgentTool;
use crate::shared::Lease;
use crate::shared::SharedServer;

/// The protocol version this client speaks.
pub const PROTOCOL_VERSION: u64 = 1;

/// How long an agent is given to answer `initialize`: one that does not is given up on, and its process ended.
const INITIALIZE_LIMIT: Duration = Duration::from_secs(60);

/// A model the agent offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentModel {
    pub id: String,
    pub name: String,
}

/// How the agent's model is chosen, as the session's setup answer tells it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Models {
    pub available: Vec<AgentModel>,
    pub current: Option<String>,
    /// The id of the config option that selects the model; without one the model is set with `session/set_model`.
    pub config_option: Option<String>,
}

impl Models {
    /// From a `session/new` or `session/resume` answer. The `models` list is the one that names what the agent runs: it
    /// lists a model once per effort, under the agent's own id of that tier, and `session/set_model` sets model and
    /// effort in one step. Only an answer without such a list is read from its `configOptions` entry of category
    /// `model`, which is then set as an option.
    pub fn of(answer: &Value) -> Self {
        let models = answer.get("models");
        let available: Vec<AgentModel> = models
            .and_then(|models| models.get("availableModels"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|model| {
                let id = model.get("modelId").and_then(Value::as_str)?;
                Some(AgentModel { id: id.to_owned(), name: model.get("name").and_then(Value::as_str).unwrap_or(id).to_owned() })
            })
            .collect();
        let options = answer.get("configOptions").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
        let Some(option) = option_of(options, "model").filter(|_| available.is_empty()) else {
            return Self {
                available,
                current: models.and_then(|models| models.get("currentModelId")).and_then(Value::as_str).map(str::to_owned),
                config_option: None,
            };
        };
        Self {
            available: choices(option),
            current: option.get("currentValue").and_then(Value::as_str).map(str::to_owned),
            config_option: option.get("id").and_then(Value::as_str).map(str::to_owned),
        }
    }

    /// What a `config_option_update` (its `configOptions`, all of them) tells of the model the agent is on. A session set
    /// through the model option takes the option's choices and value. One set with `session/set_model` is on the agent's
    /// id of the option's model at the `thought_level` option's value, where it lists that tier (both of Antigravity's
    /// servers list `gemini-4-neon` at `high` as `gemini-4-neon-high`), else on the model as it is named, where it lists
    /// it; on neither, which one it is on is unknown until one is set.
    pub fn refresh(&mut self, options: &[Value]) {
        let Some(option) = option_of(options, "model") else { return };
        let chosen = option.get("currentValue").and_then(Value::as_str);
        if self.config_option.is_some() {
            self.available = choices(option);
            self.current = chosen.map(str::to_owned);
            return;
        }
        let level = option_of(options, "thought_level").and_then(|level| level.get("currentValue")).and_then(Value::as_str);
        let listed = |id: &str| self.available.iter().any(|model| model.id == id);
        let current = chosen.and_then(|chosen| {
            level.map(|level| format!("{chosen}-{level}")).filter(|tiered| listed(tiered)).or_else(|| listed(chosen).then(|| chosen.to_owned()))
        });
        self.current = current;
    }
}

/// The select option of `category` among a session's `configOptions`.
fn option_of<'a>(options: &'a [Value], category: &str) -> Option<&'a Value> {
    options.iter().find(|option| option.get("category").and_then(Value::as_str) == Some(category) && option.get("options").is_some_and(Value::is_array))
}

/// The values a select option offers, a group's (`{ group, name, options }`) in its place among them.
fn choices(option: &Value) -> Vec<AgentModel> {
    let entries = option["options"].as_array().into_iter().flatten();
    entries
        .flat_map(|entry| entry.get("options").and_then(Value::as_array).map_or_else(|| vec![entry], |grouped| grouped.iter().collect()))
        .filter_map(|choice| {
            let id = choice.get("value").and_then(Value::as_str)?;
            Some(AgentModel { id: id.to_owned(), name: choice.get("name").and_then(Value::as_str).unwrap_or(id).to_owned() })
        })
        .collect()
}

/// The agent's program as it was found on this machine, with what it starts with besides the preset's own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Program {
    pub path: String,
    /// Ahead of the preset's `args`.
    pub args: Vec<String>,
    /// Beside the preset's `env`.
    pub env: Vec<(String, String)>,
}

impl Program {
    /// The program at `path`, started with the preset's arguments and environment alone.
    pub fn at(path: impl Into<String>) -> Self {
        Self { path: path.into(), ..Self::default() }
    }
}

/// What a session is opened with.
pub struct Open<'a> {
    pub preset: &'a AgentPreset,
    /// The preset's program as it was found on this machine.
    pub program: &'a Program,
    pub cwd: AbsPath,
    /// The user's own folder the agent definitions are kept in ([`crate::agents::AgentsParts::definitions`]).
    pub definitions: &'a std::path::Path,
    /// The agent's session id a stored Mixdog session holds.
    pub stored: Option<String>,
    /// Mixdog's prompt for the session: the agent's system prompt takes it where the agent advertises a place for it,
    /// else the first prompt's text does.
    pub rules: Option<String>,
    /// [`digest`] of the prompt the stored session already holds; `None` for one that holds none.
    pub held: Option<String>,
    /// The Mixdog session's remembered approvals.
    pub grants: Arc<Mutex<HashSet<GrantKey>>>,
    /// The session's tools, for an agent that is handed them.
    pub handed: Option<Handover>,
    /// A temporary folder of the process's own, cleared away once it exited; `None` leaves it the system's.
    pub temp: Option<AbsPath>,
}

/// Asked for a turn when the agent starts a reply while none runs.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Routing {
    /// The running turn's end of the stream.
    turn: Option<mpsc::UnboundedSender<Incoming>>,
    /// What arrived while no turn ran, in order, for the turn a wake starts.
    waiting: Vec<Incoming>,
    woken: bool,
    /// A cancelled prompt the agent has not answered yet: what it still sends belongs to that turn.
    unanswered: Option<u64>,
    /// A reply the agent began on its own was cancelled: what it still sends is that reply's, until the next prompt.
    quiet: bool,
    /// Tool calls the agent left running when their turn ended, by the agent's id of each.
    background: HashMap<String, Background>,
    /// Every call id this session has put into a row.
    issued: HashSet<String>,
    /// The process ended and all it wrote was routed: the agent sends nothing more.
    ended: bool,
    /// The reports of its context the agent made that no turn has told, in the order it made them: those a cancel or an
    /// unread end let go are the next turn's to tell.
    owed: Vec<(u64, ContextUse)>,
    /// The session ends once the running turn is over: its route left the preset while the turn ran.
    end_after_turn: bool,
    /// `detach` is finishing unread refusals; keeps `end_after_turn` deferred until refusals finish.
    detaching: bool,
    /// Active turns or session RPCs holding this session; keeps idle reaping off until dropped.
    active_uses: usize,
    /// Claimed for idle reaping: no new turn or RPC may adopt this session while it closes.
    closing_for_idle: bool,
    /// The release of the process asked for while the session was busy: it is run each time the session may have become
    /// idle, and ends it once it claims it ([`AgentSession::claim_idle_release`]), unless a new use of the session comes first.
    idle_release: Option<IdleRelease>,
}

/// Ends a session that was let go of while busy, where it can claim it ([`AgentSession::claim_idle_release`]).
pub(crate) type IdleRelease = Arc<dyn Fn() + Send + Sync>;

/// Releases one [`Routing::active_uses`] claim when dropped.
pub(crate) struct RoutingUse(Arc<Mutex<Routing>>);

impl Drop for RoutingUse {
    fn drop(&mut self) {
        {
            let mut routing = lock(&self.0);
            routing.active_uses = routing.active_uses.saturating_sub(1);
        }
        settle_idle_release(&self.0);
    }
}

/// Runs the session's waiting [`Routing::idle_release`] where the session is idle now. The release claims the session
/// under the agents' lock, which whoever made the session idle may hold: it runs in a task of its own, and a use that
/// comes first keeps the session.
fn settle_idle_release(routing: &Mutex<Routing>) {
    let release = {
        let routing = lock(routing);
        if !routing.idle() {
            return;
        }
        routing.idle_release.clone()
    };
    if let Some(release) = release {
        if tokio::runtime::Handle::try_current().is_ok() {
            drop(mixdog_rt::spawn("acp.idle_release", mixdog_rt::TaskClass::Work, async move { release() }));
        } else {
            release();
        }
    }
}

impl Routing {
    fn idle(&self) -> bool {
        !self.closing_for_idle
            && self.active_uses == 0
            && self.turn.is_none()
            && !self.detaching
            && !self.woken
            && self.unanswered.is_none()
            && !self.background.values().any(|call| !call.tool.ended())
            && self.waiting.iter().all(|kept| is_update(kept) == Some("usage_update"))
    }

    fn issue(&mut self, agent_id: &str, turn: &str, epoch: u64) -> String {
        self.issue_avoiding(agent_id, turn, epoch, |_| false)
    }

    fn issue_avoiding(&mut self, agent_id: &str, turn: &str, epoch: u64, taken: impl FnMut(&str) -> bool) -> String {
        let base = format!("{turn}.{agent_id}");
        self.claim_avoiding(|n| mixdog_protocol::tool_call_ids::distinct_id(&base, epoch, n as u32), taken)
    }

    fn claim_avoiding(&mut self, mut candidate: impl FnMut(u64) -> String, mut taken: impl FnMut(&str) -> bool) -> String {
        let id = (1..).map(&mut candidate).find(|id| !self.issued.contains(id) && !taken(id)).expect("an id not yet issued");
        self.issued.insert(id.clone());
        id
    }

    fn turn_ended(&mut self) {
        let Self { issued, background, .. } = self;
        issued.retain(|id| background.values().any(|call| &call.id == id));
    }
}

/// The agent's own report of its context (`usage_update`): the tokens the context holds now, and the window it
/// holds them in. Neither is a sum over turns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextUse {
    pub used: u64,
    pub size: u64,
}

impl ContextUse {
    /// From a `usage_update`; `None` for one that states no window.
    pub fn of(update: &Value) -> Option<Self> {
        let count = |key: &str| update.get(key).and_then(Value::as_u64);
        Some(Self { used: count("used")?, size: count("size").filter(|size| *size > 0)? })
    }
}

/// The place among the session's reports of the report `incoming` is, as [`AgentSession::take`] numbered it; `None` for one
/// that is no report.
fn report_sequence(incoming: &Incoming) -> Option<u64> {
    match incoming {
        Incoming::Notification { report: Some((sequence, _)), .. } => Some(*sequence),
        _ => None,
    }
}

/// A tool call the agent kept running past the turn that showed it.
#[derive(Clone, Debug, PartialEq)]
pub struct Background {
    /// The id the call has in the rows of the turn that made it.
    pub id: String,
    pub tool: AgentTool,
}

/// Where a session runs.
enum Host {
    /// A process of its own, ended by force.
    Own,
    /// A managed server process tree of its own: private unpack folder, graceful EOF, tracked stop.
    OwnServer(Arc<crate::host::OwnServer>),
    /// The preset's one server, beside the preset's other sessions.
    Shared(Arc<SharedServer>),
}

pub struct AgentSession {
    pub preset: AgentPreset,
    /// The session's process: its own, or the server it shares with the preset's other sessions.
    pub connection: Arc<Connection>,
    host: Host,
    /// Fired once nothing more of the session arrives: its process ended, or it left the shared server.
    pub(crate) gone: CancellationToken,
    /// It was taken off its shared server, which may have been stopped for it since: its end is its leaving, not the
    /// server's exit.
    pub(crate) left: std::sync::atomic::AtomicBool,
    pub session_id: String,
    pub cwd: AbsPath,
    /// The stored session could not be reopened and a new one was started.
    pub restarted: bool,
    /// True from `session/new` until a prompt carrying any conversation handoff is actually sent on this handle.
    handoff_pending: AtomicBool,
    /// What the user approved for the rest of the Mixdog session, each under the policy's key of the action
    /// ([`crate::rows::AgentTool::grant_key`]); they outlive this process.
    pub grants: Arc<Mutex<HashSet<GrantKey>>>,
    /// The session's tools, where this process was handed them: its MCP server runs for as long as the process does.
    pub handed: Option<Handover>,
    /// [`digest`] of Mixdog's prompt as the agent's session holds it now; `None` when it holds none.
    pub prompt: Option<String>,
    /// Mixdog's prompt the session was opened with: a reopen of it on a new server is opened with it again.
    pub(crate) rules: Option<String>,
    /// The agent takes images in a prompt.
    pub images: bool,
    /// The agent takes a file's text in a prompt as an embedded resource.
    pub embedded: bool,
    /// The agent closes a session it is asked to (`session/close`): one it closed is gone from its own list.
    pub(crate) closes: bool,
    /// Explicitly advertised `initialize._meta.steering.supported == true` for `_session/steering`;
    /// flipped to `false` if the agent returns `-32601` at runtime.
    steering: AtomicBool,
    /// The attachment blocks steered into the running turn: a rollover sends them to the fresh session with the turn's own.
    steered: Mutex<Vec<Value>>,
    /// The agent's last report of its own context.
    context: Mutex<Option<ContextUse>>,
    /// The slash commands the agent last listed for the session; `None` until it listed any.
    commands: tokio::sync::watch::Sender<Option<Vec<String>>>,
    /// How many reports of its context the agent has made: the place of the newest.
    reports: std::sync::atomic::AtomicU64,
    /// The place of the newest report a turn told.
    reported_reports: std::sync::atomic::AtomicU64,
    /// Mixdog's prompt, where the agent's system prompt took none of it: the next prompt's text carries it.
    unsent: Mutex<Option<String>>,
    /// Set once the agent connected to the session's tool server; `None` for a session that was handed none. The agent
    /// connects while it opens the session, and again after it when its first attempt took too long.
    connected: Option<Arc<AtomicBool>>,
    /// Digest of the most recent `tools/list` served to the agent (or the initial surface digest at session open).
    tools_digest: Option<Arc<Mutex<Option<String>>>>,
    /// Tools excluded by `Rule::Gemini` schema repair on the most recent `tools/list`.
    excluded_tools: Option<Arc<Mutex<Vec<mixdog_core_api::domain::provider::ToolExclusionReport>>>>,
    /// Excluded `(tool_name, reason)` pairs already warned about in this session so unchanged exclusions warn once.
    warned_exclusions: Mutex<HashSet<(String, String)>>,
    /// Initial digest of the tool surface at session open (for invalidating cached `tools/list` or `AgentFile`).
    open_tools_digest: Option<String>,
    told_unconnected: AtomicBool,
    models: Mutex<Models>,
    routing: Arc<Mutex<Routing>>,
    /// Calls of Mixdog tools that went on past the agent's deadline for them, each as its tool, its arguments and its
    /// background task.
    kept: Mutex<Vec<(String, Value, String)>>,
    /// Attached files linked into this session's prompts from outside `cwd`, readable only while this session lives.
    attached: Mutex<HashSet<AbsPath>>,
    /// Told when the agent closed a cancelled prompt.
    closed_prompt: tokio::sync::Notify,
    wake: Wake,
}

fn at<'a>(value: &'a Value, path: &[String]) -> Option<&'a Value> {
    path.iter().try_fold(value, |value, key| value.get(key))
}

/// The answer to a permission request that refuses it: the protocol's `cancelled` outcome.
fn refusal() -> Value {
    json!({ "outcome": { "outcome": "cancelled" } })
}

fn nested(path: &[String], leaf: Value) -> Value {
    path.iter().rev().fold(leaf, |inner, key| Value::Object(std::iter::once((key.clone(), inner)).collect()))
}

/// `from` merged into `into`: a key both hold as an object is merged in turn, and every other key of `from` is set.
fn merge(into: &mut Value, from: Value) {
    match (into, from) {
        (Value::Object(into), Value::Object(from)) => {
            for (key, value) in from {
                merge(into.entry(key).or_insert(Value::Null), value);
            }
        }
        (into, from) => *into = from,
    }
}

/// What tells one text of Mixdog's prompt from another, kept with the agent's session: the session is sent the
/// prompt again only when it changed. FNV-1a over the text, which is the same in every process.
pub fn digest(text: &str) -> String {
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3));
    format!("{hash:016x}")
}

/// Mixdog's prompt for a session of `preset` and, with tools handed over, the word to prefer them where the preset appends
/// it; `None` when there is neither.
fn prompt_appendix(preset: &AgentPreset, rules: Option<&str>, has_handed: bool) -> Option<String> {
    let preference = (has_handed && preset.quirks.append_tool_guidance).then(crate::mcp::preference);
    let appendix: Vec<&str> = rules.into_iter().chain(preference.as_deref()).filter(|text| !text.trim().is_empty()).collect();
    (!appendix.is_empty()).then(|| appendix.join("\n\n"))
}

/// Computes the expected prompt digest for `rules` on `preset` given whether tools are handed over.
pub(crate) fn prompt_digest_for(preset: &AgentPreset, rules: Option<&str>, has_handed: bool) -> Option<String> {
    prompt_appendix(preset, rules, has_handed).as_deref().map(digest)
}

/// `initialize`: advertises `clientCapabilities.fs.readTextFile` per `read_text_file`, never writes or terminal.
pub async fn initialize_with(connection: &Connection, read_text_file: bool) -> Result<Value, Fault> {
    let asked = connection.request(
        "initialize",
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientCapabilities": { "fs": { "readTextFile": read_text_file, "writeTextFile": false }, "terminal": false },
            "clientInfo": { "name": "mixdog", "title": "Mixdog", "version": mixdog_rt::app_version() },
        }),
    );
    mixdog_rt::time::timeout(INITIALIZE_LIMIT, asked)
        .await
        .unwrap_or_else(|_| Err(Fault::Start(format!("it did not answer initialize within {} s", INITIALIZE_LIMIT.as_secs()))))
}

/// `initialize`: used by sign-in and probes, where `fs.readTextFile` stays off.
pub async fn initialize(connection: &Connection) -> Result<Value, Fault> {
    initialize_with(connection, false).await
}

/// The agent's answer to an open's `method`, which reopens the session `reopens` (`None`: it opens a new one): on the
/// shared server, asked as its open `shared`, so that an open that leaves gives the request up and what the agent opens
/// all the same is closed.
async fn ask_open(connection: &Connection, shared: Option<&Lease>, method: &str, params: Value, reopens: Option<&str>) -> Result<Value, Fault> {
    match shared {
        Some(open) => open.request(method, params, reopens).await,
        None => connection.request(method, params).await,
    }
}

/// Asks the agent to close its session `session_id`: resolves when the agent answers or the connection exits, and a
/// refusal changes nothing.
pub(crate) async fn close_session(connection: &Connection, session_id: &str) {
    let _ = connection.request("session/close", json!({ "sessionId": session_id })).await;
}

/// Explicit `_session/steering` support advertised by `initialize._meta.steering.supported === true`.
/// Never inferred from protocolVersion echo or null responses.
pub(crate) fn supports_steering(capabilities: &Value) -> bool {
    capabilities.pointer("/_meta/steering/supported") == Some(&Value::Bool(true))
}

/// Outcome of a capability-gated `_session/steering` RPC after the request was written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SteeringOutcome {
    Injected,
    StartedNewTurn,
    PromptRequired,
    Refused { method_not_found: bool },
}

/// Failure of a `_session/steering` attempt where no explicit agent decision arrived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SteeringFault {
    /// Proven not written to stdin (entry returns to ordinary queue).
    NotSent,
    /// Connection lost or aborted after exposure (outcome unknown: entry stays held).
    Unknown,
}

/// An optional capability the agent advertises: one omitted, `null` or `false` is not.
pub(crate) fn offered(capability: Option<&Value>) -> bool {
    capability.is_some_and(|value| !value.is_null() && value != &Value::Bool(false))
}

pub(crate) fn not_offered(method: &str) -> RpcError {
    RpcError { code: -32601, message: format!("{method} is not offered by this client"), data: Value::Null }
}

/// The answer to a request of the agent's about no session this client holds open: a question is cancelled, a read refused.
pub(crate) fn unheld(method: &str) -> Result<Value, RpcError> {
    match method {
        "session/request_permission" => Ok(refusal()),
        "fs/read_text_file" => Err(RpcError { code: -32602, message: "the read names no session this client holds open".to_owned(), data: Value::Null }),
        _ => Err(not_offered(method)),
    }
}

/// Drops what the agent sent while it reopened a session: a load's replay, which the Mixdog session already holds, or what
/// it sent of a session it could not reopen. A request among it is answered as one of no open session.
async fn drop_replayed(connection: &Connection, replayed: &mut mpsc::UnboundedReceiver<Incoming>) {
    while let Ok(incoming) = replayed.try_recv() {
        if let Incoming::Request { id, method, .. } = incoming {
            connection.respond(id, unheld(&method)).await;
        }
    }
}

/// The agent's ACP mode, started from `program` (the preset's program as it was found on this machine).
pub fn launch(preset: &AgentPreset, program: &Program, cwd: AbsPath) -> Launch {
    Launch {
        program: program.path.clone(),
        args: program.args.iter().chain(&preset.args).cloned().collect(),
        env: preset.env.iter().chain(&program.env).cloned().collect(),
        env_remove: Vec::new(),
        cwd,
        no_child_processes: false,
    }
}

/// As [`launch`], started in `home` with the agent that has none of the CLI's own tools: `home` holds the definition
/// [`own_tools_off_home`] wrote.
fn launch_without_own_tools(preset: &AgentPreset, program: &Program, cwd: AbsPath, home: Option<(AbsPath, &AgentFile)>) -> Launch {
    let mut launch = launch(preset, program, cwd);
    if let Some((home, off)) = home {
        launch.args.extend(off.args.iter().cloned());
        launch.cwd = home;
    }
    launch
}

/// The folder the CLI is started in for a session handed Mixdog's tools: it holds the agent definition without the
/// CLI's own tools and with `tools`, the session's, declared to the model. Sessions handed other tools run side by
/// side, so each definition has a folder of its own. A definition that cannot be written fails the open: the agent is
/// not started with its own tools instead.
async fn own_tools_off_home(
    files: &dyn TextFiles,
    definitions: &std::path::Path,
    preset_id: &str,
    off: &AgentFile,
    tools: &[String],
) -> Result<AbsPath, Fault> {
    let place = |path: std::path::PathBuf| AbsPath::new(path).ok_or_else(|| Fault::Start("the definitions folder has no absolute place".into()));
    let text = off.definition(SERVER_NAME, tools);
    let home = place(definitions.join(preset_id).join(digest(&text)))?;
    let file = place(home.as_path().join(&off.file))?;
    files.create(file, text).await.map_err(|error| Fault::Start(format!("the agent definition without its own tools was not written: {error}")))?;
    Ok(home)
}

fn is_update(incoming: &Incoming) -> Option<&str> {
    match incoming {
        Incoming::Notification { method, params, .. } if method == "session/update" => {
            params.get("update").and_then(|update| update.get("sessionUpdate")).and_then(Value::as_str)
        }
        _ => None,
    }
}

/// Whether `incoming` tells of a call the agent kept running past the turn that showed it.
fn of_background(routing: &Routing, incoming: &Incoming) -> bool {
    match (is_update(incoming), incoming) {
        (Some("tool_call" | "tool_call_update"), Incoming::Notification { params, .. }) => {
            params["update"].get("toolCallId").and_then(Value::as_str).is_some_and(|id| routing.background.contains_key(id))
        }
        _ => false,
    }
}

pub(crate) enum Routed {
    Done,
    Wake,
    /// A permission request of a turn that was cancelled.
    Refuse(Value),
    /// A call of a Mixdog tool no turn will run.
    RefuseTool(ToolAsk),
}

/// What a call of a Mixdog tool is answered with when its turn was stopped or none will take it.
const NO_TURN: &str = "The turn this call was made in was stopped; the call was not run.";

/// What a call of a Mixdog tool is answered with when its session left the shared server, or the server exited.
const LEFT: &str = "The agent's session was closed; the call was not run.";

/// A session's own tool server and the calls the agent makes through it.
type Tools = (ToolServer, mpsc::UnboundedReceiver<ToolAsk>);

/// The session's own tool server, where it is handed its tools: named in the session it opens or reopens, and nowhere
/// else. One that does not start leaves the session with none.
async fn start_tools(handed: Option<&Handover>) -> Option<Tools> {
    let handed = handed?;
    match ToolServer::start(handed.thread.clone(), handed.tools.clone()).await {
        Ok(started) => Some(started),
        Err(error) => {
            tracing::warn!("[acp] the session's tool server did not start: {error}");
            None
        }
    }
}

/// The `mcpServers` of a session of an agent that answered `initialize` with `capabilities`, and the tool server they
/// name: an agent that takes no HTTP server is given the bridge program, and one that can be given neither no tools.
fn handed_entry(capabilities: &Value, handed: Option<&Handover>, started: Option<Tools>) -> (Vec<Value>, Option<Tools>) {
    if let (Some(handed), Some((started, calls))) = (handed, started) {
        let http = capabilities.pointer("/agentCapabilities/mcpCapabilities/http") == Some(&Value::Bool(true));
        if let Some(entry) = started.entry(http, handed.bridge.as_ref()) {
            return (vec![entry], Some((started, calls)));
        }
    }
    (Vec::new(), None)
}

/// The process a session is opened in, and what of it the session holds.
struct On<'a> {
    connection: Arc<Connection>,
    /// The process's answer to `initialize`.
    capabilities: &'a Value,
    host: Host,
    gone: CancellationToken,
    /// The session's tool server, named in `servers`.
    server: Option<&'a ToolServer>,
    servers: Vec<Value>,
    /// What the process sends the session's own way: a load's replay is dropped from it.
    replayed: Option<&'a mut mpsc::UnboundedReceiver<Incoming>>,
    /// The open on the shared server this is, which asks the agent for the session: `None` in a process of the session's own.
    shared: Option<&'a Lease>,
}

/// What a session's reopen in another process takes over from it: the calls of Mixdog tools that went on past the
/// agent's deadline, and the attached files its prompts linked from outside its folder.
pub(crate) struct Carried {
    kept: Vec<(String, Value, String)>,
    attached: HashSet<AbsPath>,
}

/// RAII ownership handle for a registered [`AgentSession`]. Dropping an undisarmed handle calls
/// [`AgentSession::end`] so transferring or awaiting a session across channels/selects never leaks
/// a live session or its router task.
pub(crate) struct OwnedSession {
    session: Option<Arc<AgentSession>>,
    use_guard: Option<crate::shared::SessionUse>,
}

impl OwnedSession {
    pub(crate) fn new(session: Arc<AgentSession>) -> Self {
        Self { session: Some(session), use_guard: None }
    }

    pub(crate) fn with_use(session: Arc<AgentSession>, use_guard: Option<crate::shared::SessionUse>) -> Self {
        Self { session: Some(session), use_guard }
    }

    pub(crate) fn session(&self) -> &Arc<AgentSession> {
        self.session.as_ref().expect("OwnedSession held until consumed")
    }

    pub(crate) fn into_parts(mut self) -> (Arc<AgentSession>, Option<crate::shared::SessionUse>) {
        (self.session.take().expect("OwnedSession held until consumed"), self.use_guard.take())
    }
}

impl Drop for OwnedSession {
    fn drop(&mut self) {
        self.use_guard.take();
        if let Some(session) = self.session.take() {
            session.end();
        }
    }
}

impl AgentSession {
    /// Starts the agent in `open.cwd`, a process of the session's own, and opens its session: the stored one where there
    /// is one, else a new one.
    pub async fn open(
        processes: Arc<dyn ProcessManager>,
        files: Arc<dyn TextFiles>,
        open: Open<'_>,
        wake: Wake,
        on_exit: Box<dyn FnOnce() + Send>,
    ) -> Result<Arc<Self>, Fault> {
        let started = start_tools(open.handed.as_ref()).await;
        // The CLI's own tools are off only where the agent is handed the session's: it starts so when the server is
        // there, and starts again with its own tools when it turns out it cannot be given the server's entry.
        let bare = match (&started, &open.preset.own_tools_off, &open.handed) {
            (Some(_), Some(OwnToolsOff::AgentFile(off)), Some(handed)) => {
                let tools = handed.listed().await.map_err(|error| Fault::Start(format!("the session's tools were not listed: {error}")))?;
                Some((own_tools_off_home(files.as_ref(), open.definitions, open.preset.id.as_str(), off, &tools).await?, off))
            }
            _ => None,
        };
        let was_bare = bare.is_some();
        let launched = launch_without_own_tools(open.preset, open.program, open.cwd.clone(), bare);
        let temp = open.temp.clone().map(|folder| Temp { folder, files: files.clone() });
        let (mut connection, mut incoming) = Connection::start_in(processes.clone(), launched, temp).await?;
        let mut capabilities = initialize_with(&connection, open.preset.quirks.fs_read_text_file).await?;
        let (servers, server) = handed_entry(&capabilities, open.handed.as_ref(), started);
        if was_bare && server.is_none() {
            (connection, incoming) = Connection::start(processes, launch(open.preset, open.program, open.cwd.clone())).await?;
            capabilities = initialize_with(&connection, open.preset.quirks.fs_read_text_file).await?;
        }
        let on = On {
            connection: connection.clone(),
            capabilities: &capabilities,
            host: Host::Own,
            gone: connection.exited().child_token(),
            server: server.as_ref().map(|(server, _)| server),
            servers,
            replayed: Some(&mut incoming),
            shared: None,
        };
        let (session, _) = Self::open_session(open, on, wake).await?;
        drop(mixdog_rt::spawn("acp.route", mixdog_rt::TaskClass::Work, route(session.clone(), incoming, server, files, on_exit)));
        Ok(session)
    }

    /// Opens a session on its own dedicated managed server tree ([`crate::host::OpeningHost`]): private unpack folder,
    /// graceful EOF, tracked exit. Disarms `server` into an RAII [`OwnedSession`] before any further `.await` so
    /// cancellation or failure always closes the tree cleanly.
    pub(crate) async fn open_own_server(
        server: crate::host::OpeningHost,
        mut incoming: mpsc::UnboundedReceiver<Incoming>,
        files: Arc<dyn TextFiles>,
        open: Open<'_>,
        wake: Wake,
        on_exit: Box<dyn FnOnce() + Send>,
    ) -> Result<OwnedSession, Fault> {
        let started = start_tools(open.handed.as_ref()).await;
        let (servers, tools) = handed_entry(server.capabilities(), open.handed.as_ref(), started);
        let own = server.server().clone();
        let on = On {
            connection: own.connection.clone(),
            capabilities: server.capabilities(),
            host: Host::OwnServer(own.clone()),
            gone: own.closing().child_token(),
            server: tools.as_ref().map(|(server, _)| server),
            servers,
            replayed: Some(&mut incoming),
            shared: None,
        };
        let (session, answer) = Self::open_session(open, on, wake).await?;
        let (own, capabilities) = server.disarm();
        own.set_session_id(session.session_id.clone());
        let use_guard = session.try_enter_use().ok().flatten();
        let owned = OwnedSession::with_use(session.clone(), use_guard);
        drop(mixdog_rt::spawn("acp.route.own", mixdog_rt::TaskClass::Work, route_own(session.clone(), incoming, tools, files, on_exit)));
        own.first_answered(&session.preset, &capabilities, &answer).await;
        Ok(owned)
    }

    /// Opens the session on the preset's shared server the lease holds, beside the sessions it already serves: the stored
    /// one where there is one, else a new one. The session's tool server is its own, and so are its folder and settings.
    /// Returns an RAII [`OwnedSession`] so dropping the returned value before registration/adoption ends the session
    /// and shuts down its router automatically.
    pub(crate) async fn open_on_shared_owned(lease: Lease, open: Open<'_>, wake: Wake, on_exit: Box<dyn FnOnce() + Send>) -> Result<OwnedSession, Fault> {
        let shared = lease.server().clone();
        let started = start_tools(open.handed.as_ref()).await;
        let (servers, tools) = handed_entry(&shared.capabilities, open.handed.as_ref(), started);
        let on = On {
            connection: shared.connection.clone(),
            capabilities: &shared.capabilities,
            host: Host::Shared(shared.clone()),
            gone: CancellationToken::new(),
            server: tools.as_ref().map(|(server, _)| server),
            servers,
            replayed: None,
            shared: Some(&lease),
        };
        // From the agent's answer on, nothing awaits before the session is registered: a session it opened is the open's.
        let (session, answer) = Self::open_session(open, on, wake).await?;
        let first = shared.register(&session);
        let use_guard = session.try_enter_use().ok().flatten();
        let owned = OwnedSession::with_use(session.clone(), use_guard);
        drop(lease);
        drop(mixdog_rt::spawn("acp.route.shared", mixdog_rt::TaskClass::Work, route_on_shared(session.clone(), tools, on_exit)));
        if first {
            shared.first_answered(&session.preset, &answer).await;
        }
        Ok(owned)
    }

    /// Opens the agent's session in the process `on` names, with Mixdog's prompt and the preset's settings.
    async fn open_session(open: Open<'_>, on: On<'_>, wake: Wake) -> Result<(Arc<Self>, Value), Fault> {
        let On { connection, capabilities, host, gone, server, servers, replayed, shared } = on;
        let cwd = open.cwd.as_path().to_string_lossy().into_owned();
        let quirks = &open.preset.quirks;
        let handed = open.handed.filter(|_| server.is_some());
        let closes = offered(capabilities.pointer("/agentCapabilities/sessionCapabilities/close"));
        // Compute the tool-definition digest before any remote open RPC so once `remote_open` returns
        // there are zero `.await` points before `SharedServer::register` and `OwnedSession` construction.
        let digesting = tokio::time::Instant::now();
        let open_tools_digest = match &handed {
            Some(handed) => handed.current_digest().await,
            None => None,
        };
        let digested = digesting.elapsed();
        // Mixdog's prompt goes with every open of the agent's session, a reopen included, as do the agent's settings.
        let appendix = prompt_appendix(open.preset, open.rules.as_deref(), handed.is_some());
        let prompt = appendix.as_deref().map(digest);
        let appended =
            quirks.system_prompt_append.as_ref().filter(|path| offered(capabilities.pointer("/agentCapabilities/_meta").and_then(|meta| at(meta, path))));
        let settings = match &open.preset.own_tools_off {
            Some(OwnToolsOff::SessionMeta(off)) => Some(nested(&off.path, off.settings(handed.is_some(), quirks.mcp_max_output_bytes))),
            _ => None,
        };
        let with_prompt = |mut params: Value| {
            let mut meta = Value::Null;
            if let (Some(path), Some(appendix)) = (appended, &appendix) {
                merge(&mut meta, nested(path, json!(appendix)));
            }
            if let Some(settings) = &settings {
                merge(&mut meta, settings.clone());
            }
            if !meta.is_null() {
                params["_meta"] = meta;
            }
            params
        };
        let shared_host = match &host {
            Host::Shared(shared) => Some(shared.clone()),
            Host::Own | Host::OwnServer(_) => None,
        };
        let remote_open = async {
            let mut restarted = false;
            let mut opened = None;
            let rules_changed = prompt != open.held && !(appended.is_some() && quirks.reopen_takes_prompt);
            if let Some(stored) = open.stored.as_ref().filter(|_| !rules_changed) {
                if shared_host.as_ref().is_some_and(|shared| shared.is_unclosed(stored)) {
                    tracing::warn!(
                        "[acp] {} could not reopen its session {stored}: its earlier prompt or cancel is still open on the shared server",
                        open.preset.id
                    );
                    restarted = true;
                } else {
                    let method = match quirks.reopen {
                        Reopen::Resume => "session/resume",
                        Reopen::Load => "session/load",
                    };
                    let params = with_prompt(json!({ "sessionId": stored, "cwd": cwd, "mcpServers": servers }));
                    match ask_open(&connection, shared, method, params, Some(stored.as_str())).await {
                        Ok(answer) => {
                            // A load replays the conversation, which the Mixdog session already holds.
                            if quirks.reopen == Reopen::Load
                                && let Some(replayed) = replayed
                            {
                                drop_replayed(&connection, replayed).await;
                            }
                            opened = Some((stored.clone(), answer));
                        }
                        // A sign-in that no longer holds is the agent's state: no session is opened in place of the stored one.
                        Err(Fault::Rpc(error)) if error.code != crate::agents::AUTH_REQUIRED => {
                            tracing::warn!("[acp] {} could not reopen its session: {}", open.preset.id, error.message);
                            restarted = true;
                            if let Some(replayed) = replayed {
                                drop_replayed(&connection, replayed).await;
                            }
                        }
                        Err(fault) => return Err(fault),
                    }
                }
            }
            let opened_fresh = opened.is_none();
            let (session_id, answer) = match opened {
                Some(opened) => opened,
                None => {
                    let answer = ask_open(&connection, shared, "session/new", with_prompt(json!({ "cwd": cwd, "mcpServers": servers })), None).await?;
                    let id = answer
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .ok_or_else(|| Fault::Start("the agent opened a session without an id".into()))?
                        .to_owned();
                    (id, answer)
                }
            };
            Ok((session_id, answer, restarted, opened_fresh))
        };
        let opening = tokio::time::Instant::now();
        let (session_id, answer, restarted, opened_fresh) = remote_open.await?;
        mixdog_rt::turn_trace!(
            "[acp] agent session {session_id} opened: the tools' digest took {}ms, the agent's answer {}ms",
            digested.as_millis(),
            opening.elapsed().as_millis()
        );
        // A session that does not hold the prompt yet, in an agent whose system prompt takes none: its next prompt carries it.
        let holds = !opened_fresh && open.stored.as_deref() == Some(session_id.as_str()) && prompt == open.held;
        let unsent = appendix.filter(|_| appended.is_none() && !holds);
        let connected = server.map(ToolServer::initialized);
        let tools_digest = server.map(ToolServer::served_digest);
        let excluded_tools = server.map(ToolServer::excluded);
        let session = Arc::new(Self {
            preset: open.preset.clone(),
            connection,
            host,
            gone,
            left: std::sync::atomic::AtomicBool::new(false),
            session_id,
            cwd: open.cwd,
            restarted,
            handoff_pending: AtomicBool::new(opened_fresh),
            grants: open.grants,
            handed,
            prompt,
            rules: open.rules,
            images: capabilities.pointer("/agentCapabilities/promptCapabilities/image") == Some(&Value::Bool(true)),
            embedded: capabilities.pointer("/agentCapabilities/promptCapabilities/embeddedContext") == Some(&Value::Bool(true)),
            closes,
            steering: AtomicBool::new(supports_steering(capabilities)),
            steered: Mutex::default(),
            context: Mutex::default(),
            commands: tokio::sync::watch::channel(None).0,
            reports: std::sync::atomic::AtomicU64::new(0),
            reported_reports: std::sync::atomic::AtomicU64::new(0),
            unsent: Mutex::new(unsent),
            connected,
            tools_digest,
            excluded_tools,
            warned_exclusions: Mutex::default(),
            open_tools_digest,
            told_unconnected: AtomicBool::new(false),
            models: Mutex::new(Models::of(&answer)),
            routing: Arc::default(),
            kept: Mutex::default(),
            attached: Mutex::default(),
            closed_prompt: tokio::sync::Notify::new(),
            wake,
        });
        Ok((session, answer))
    }

    /// Fires once nothing more of the session arrives: its process ended, or it left the shared server.
    pub fn gone(&self) -> &CancellationToken {
        &self.gone
    }

    /// True when this session was created via `session/new` and has not yet sent a prompt carrying conversation handoff.
    pub fn handoff_pending(&self) -> bool {
        self.handoff_pending.load(Ordering::SeqCst)
    }

    /// Records that a prompt (carrying any required conversation handoff) has been sent on this session.
    pub fn mark_handoff_sent(&self) {
        self.handoff_pending.store(false, Ordering::SeqCst);
    }

    /// Exit token of this session's dedicated `Host::Own` process (`None` for shared or own-server hosts).
    pub(crate) fn own_connection_exited(&self) -> Option<CancellationToken> {
        matches!(self.host, Host::Own).then(|| self.connection.exited().clone())
    }

    /// Ends the session's own process, closes its dedicated managed server tree via stdin EOF, or takes the session
    /// alone off the shared server it runs on, which goes on serving the others: nothing more of it arrives, and its
    /// tool server closes.
    pub fn end(&self) {
        match &self.host {
            Host::Own => {
                self.gone.cancel();
                self.connection.kill();
            }
            Host::OwnServer(server) => {
                self.gone.cancel();
                server.close();
            }
            Host::Shared(shared) => shared.detach(self),
        }
    }

    /// Answers the agent's request `id` behind what was written to it before, without waiting, as
    /// [`Connection::answer_now`] writes. `false` where its input takes nothing any more (closed as its server is stopped):
    /// that end is the session's.
    pub(crate) fn answer(&self, id: Value, result: Result<Value, RpcError>) -> bool {
        self.connection.exited().is_cancelled() || self.connection.answer_now(id, result) != Written::Closed
    }

    /// Answers the agent's permission request `id` with `answer`, as [`Self::answer`] does; an answer still waiting behind
    /// what was written before it when `stop` fires goes in cancelled instead: no approval reaches the agent after a stop.
    pub(crate) fn answer_permission(&self, id: Value, answer: Value, stop: &CancellationToken) -> bool {
        self.connection.exited().is_cancelled() || self.connection.answer_now_unless(id, Ok(answer), stop, Ok(refusal())) != Written::Closed
    }

    /// Answers the agent's request `id` cancelled ([`Self::answer`]).
    pub(crate) fn refuse(&self, id: Value) {
        self.answer(id, Ok(refusal()));
    }

    /// Tells the agent `method` behind what was written to it before, without waiting, as [`Connection::tell_now`] writes.
    pub(crate) fn tell(&self, method: &str, params: Value) {
        self.connection.tell_now(method, params);
    }

    /// Holds the shared server the session runs on open, as an open of a session on it does, while the lease is kept: a
    /// session ended to be opened again on it does not leave it serving none in between. `None` on a process of its own,
    /// a server that cannot close sessions individually (`!closes`), or a server that takes no more sessions.
    pub(crate) fn hold_server(&self) -> Option<crate::shared::Lease> {
        if !self.closes {
            return None;
        }
        match &self.host {
            Host::Own | Host::OwnServer(_) => None,
            Host::Shared(shared) => shared.lease(),
        }
    }

    pub(crate) fn on_server(&self, server: &Arc<SharedServer>) -> bool {
        matches!(&self.host, Host::Shared(held) if Arc::ptr_eq(held, server))
    }

    /// The shared server the session runs on; `None` on a process of its own.
    pub(crate) fn shared_server(&self) -> Option<Arc<SharedServer>> {
        match &self.host {
            Host::Own | Host::OwnServer(_) => None,
            Host::Shared(server) => Some(server.clone()),
        }
    }

    pub(crate) fn own_connection(&self) -> Option<Arc<Connection>> {
        match &self.host {
            Host::Own => Some(self.connection.clone()),
            Host::OwnServer(_) | Host::Shared(_) => None,
        }
    }

    /// Whether the agent lists the slash command `name` for the session, once it listed its commands: waits for that
    /// list, which the agent sends with the session's open.
    pub(crate) async fn lists_command(&self, name: &str) -> bool {
        let mut commands = self.commands.subscribe();
        let listed = commands.wait_for(Option::is_some).await;
        listed.is_ok_and(|listed| listed.as_ref().is_some_and(|names| names.iter().any(|listed| listed == name)))
    }

    /// Whether this session has no turn running, no active use guard, no unanswered cancelled prompt, nothing that
    /// wakes a turn, no background tool call still running, and nothing kept for a turn to show but the agent's reports
    /// of its context: what the agent said with no prompt open (the end of a background call, a reply it began) is the
    /// conversation's until a turn shows it.
    #[cfg(test)]
    pub(crate) fn is_idle(&self) -> bool {
        lock(&self.routing).idle()
    }

    /// Atomically verifies [`Self::is_idle`] and closes this session to new [`Self::try_enter_use`] claims so an idle
    /// reap cannot race a turn adopting the same session.
    pub(crate) fn try_claim_idle(&self) -> bool {
        let mut routing = lock(&self.routing);
        let idle = routing.idle();
        if idle {
            routing.closing_for_idle = true;
        }
        idle
    }

    /// The session, found busy, is to be let go of by `release` once it is idle: at the end of what keeps it busy (its
    /// turn, a call left running, a cancelled prompt the agent has not closed, what it said for a turn to show), unless a
    /// turn or RPC uses it first.
    pub(crate) fn release_when_idle(&self, release: IdleRelease) {
        lock(&self.routing).idle_release = Some(release);
        self.settled();
    }

    /// Claims the session for its waiting [`Self::release_when_idle`] where it is idle and no use called that release off:
    /// from here no turn or RPC adopts it.
    pub(crate) fn claim_idle_release(&self) -> bool {
        let mut routing = lock(&self.routing);
        if routing.idle_release.is_none() || !routing.idle() {
            return false;
        }
        routing.idle_release = None;
        routing.closing_for_idle = true;
        true
    }

    /// Fires once the session's own process tree has exited; `None` on a shared server, which goes on serving others.
    pub(crate) fn tree_exited(&self) -> Option<CancellationToken> {
        match &self.host {
            Host::Own | Host::OwnServer(_) => Some(self.connection.exited().clone()),
            Host::Shared(_) => None,
        }
    }

    /// What keeps the session busy may have ended.
    fn settled(&self) {
        settle_idle_release(&self.routing);
    }

    /// Marks this session (and its shared server, when on one) as actively in use by a turn or RPC; `Err(())` once the
    /// session is closing/ended or its host is retiring/exited.
    pub(crate) fn try_enter_use(&self) -> Result<Option<crate::shared::SessionUse>, ()> {
        let shared = match &self.host {
            Host::Own => None,
            Host::OwnServer(server) => {
                if server.is_closing() {
                    return Err(());
                }
                None
            }
            Host::Shared(shared) => Some(shared.enter_use().ok_or(())?),
        };
        let mut routing = lock(&self.routing);
        if routing.closing_for_idle || routing.ended || self.gone.is_cancelled() {
            return Err(());
        }
        routing.idle_release = None;
        routing.active_uses += 1;
        Ok(Some(crate::shared::SessionUse::with_session(shared, RoutingUse(self.routing.clone()))))
    }

    pub(crate) fn settle_shared(&self) {
        if let Host::Shared(shared) = &self.host {
            shared.settle();
        }
    }

    /// What a turn of the session fails with once it is gone: the end of its process, or its leaving the shared server.
    pub fn closed(&self) -> Fault {
        if !self.left.load(Ordering::SeqCst) && self.connection.exited().is_cancelled() {
            return self.connection.closed();
        }
        Fault::Rpc(RpcError { code: 0, message: "The agent's session was closed.".to_owned(), data: Value::Null })
    }

    /// Sends the turn's prompt `blocks`: the agent's answer to it arrives as [`Incoming::Response`] under the returned id,
    /// on a shared server to this session alone.
    pub async fn prompt(&self, blocks: Vec<Value>) -> Result<u64, Fault> {
        let id = self.connection.reserve();
        if let Host::Shared(shared) = &self.host {
            shared.owns_prompt(id, &self.session_id);
        }
        // Only disown on a clean write error; if this future is dropped in flight after stdin may have
        // already admitted the prompt bytes, keep ownership so `detach` sends `session/cancel`.
        let sent = self.connection.send_as(id, "session/prompt", json!({ "sessionId": self.session_id, "prompt": blocks })).await;
        if sent.is_err()
            && let Host::Shared(shared) = &self.host
        {
            shared.disown_prompt(id);
        }
        sent.map(|()| id)
    }

    /// Whether this session's agent explicitly advertised `initialize._meta.steering.supported == true`
    /// and has not returned method-not-found (`-32601`).
    pub fn steering_supported(&self) -> bool {
        self.steering.load(Ordering::SeqCst)
    }

    pub(crate) fn steered_attachments(&self, mut blocks: Vec<Value>) {
        lock(&self.steered).append(&mut blocks);
    }

    pub(crate) fn take_steered_attachments(&self) -> Vec<Value> {
        std::mem::take(&mut *lock(&self.steered))
    }

    /// Disables `_session/steering` for the rest of this session (e.g. after `-32601`).
    pub fn disable_steering(&self) {
        self.steering.store(false, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn set_steering_supported(&self, supported: bool) {
        self.steering.store(supported, Ordering::SeqCst);
    }

    /// Sends a capability-gated `_session/steering` request with a stable per-entry `id`.
    /// Explicit agent answers return `Ok((outcome, armed))` so the caller settles `Flushed` or `NotSent`;
    /// pre-exposure write errors settle `NotSent` and return `Err(SteeringFault::NotSent)`; post-exposure
    /// transport loss or aborts settle `PossiblySent` (held) and return `Err(SteeringFault::Unknown)`.
    pub(crate) async fn send_steering(
        &self,
        stable_id: &str,
        blocks: Vec<Value>,
        armed: mixdog_core_session::session::run::ArmedSteerPermit,
    ) -> Result<(SteeringOutcome, mixdog_core_session::session::run::ArmedSteerPermit), SteeringFault> {
        let id = self.connection.reserve();
        let params = json!({
            "sessionId": self.session_id,
            "id": stable_id,
            "prompt": blocks,
            "idleBehavior": "promptRequired",
        });
        let (result, armed) = match self.connection.request_with_permit(id, "_session/steering", params, armed).await {
            Ok(pair) => pair,
            Err(_) => {
                // `request_with_permit` already settled `NotSent` (pre-exposure) or `PossiblySent` (post-exposure).
                return Err(SteeringFault::NotSent);
            }
        };
        match result {
            Ok(value) => match value.get("outcome").and_then(Value::as_str) {
                Some("injected") => Ok((SteeringOutcome::Injected, armed)),
                Some("startedNewTurn") => Ok((SteeringOutcome::StartedNewTurn, armed)),
                Some("promptRequired") => Ok((SteeringOutcome::PromptRequired, armed)),
                Some("refused" | "rejected") => Ok((SteeringOutcome::Refused { method_not_found: false }, armed)),
                // Any other reply (including `result: null` or unrecognized shapes) after the request was
                // written leaves delivery uncertain: hold instead of falling back to automatic resend.
                _ => {
                    let _ = armed.finish(mixdog_core_session::session::run::DeliveryOutcome::PossiblySent).await;
                    Err(SteeringFault::Unknown)
                }
            },
            Err(Fault::Rpc(err)) if matches!(err.code, -32602..=-32600) => {
                let method_not_found = err.code == -32601;
                if method_not_found {
                    self.disable_steering();
                }
                Ok((SteeringOutcome::Refused { method_not_found }, armed))
            }
            Err(_) => {
                let _ = armed.finish(mixdog_core_session::session::run::DeliveryOutcome::PossiblySent).await;
                Err(SteeringFault::Unknown)
            }
        }
    }

    /// [`Self::prompt`] with ownership handoff of an armed terminal-steer permit into the stdin writer.
    /// Returns `(prompt_id, armed)` with `armed` marked exposed and still unsettled until the agent
    /// acknowledges or emits an update for the prompt.
    pub(crate) async fn prompt_with_permit(
        &self,
        blocks: Vec<Value>,
        armed: mixdog_core_session::session::run::ArmedSteerPermit,
    ) -> Result<(u64, mixdog_core_session::session::run::ArmedSteerPermit), Fault> {
        let id = self.connection.reserve();
        if let Host::Shared(shared) = &self.host {
            shared.owns_prompt(id, &self.session_id);
        }
        let sent = self.connection.send_as_with_permit(id, "session/prompt", json!({ "sessionId": self.session_id, "prompt": blocks }), armed).await;
        if sent.is_err()
            && let Host::Shared(shared) = &self.host
        {
            shared.disown_prompt(id);
        }
        sent.map(|armed| (id, armed))
    }

    /// Nothing more of the session arrives: a running turn sees its stream close, and so does every turn that attaches later.
    fn routing_ended(&self) {
        let mut routing = lock(&self.routing);
        routing.turn = None;
        routing.ended = true;
        lock(&self.attached).clear();
    }

    #[cfg(test)]
    pub(crate) fn end_routing_for_test(&self) {
        self.gone.cancel();
        self.routing_ended();
    }

    /// Allows this session's agent to read the attached file at `path` through `fs/read_text_file`.
    pub(crate) fn allow_attached(&self, path: &str) {
        if let Some(path) = AbsPath::new(path) {
            lock(&self.attached).insert(path);
        }
    }

    /// The attached files this session's agent is allowed to read through `fs/read_text_file`.
    pub(crate) fn attached_files(&self) -> Vec<AbsPath> {
        lock(&self.attached).iter().cloned().collect()
    }

    /// What a reopen of this session takes over from it; taken before its end, which clears the attached files.
    pub(crate) fn carried(&self) -> Carried {
        Carried { kept: lock(&self.kept).clone(), attached: lock(&self.attached).clone() }
    }

    /// Takes over what the session this one reopens carried.
    pub(crate) fn adopt(&self, carried: Carried) {
        lock(&self.kept).extend(carried.kept);
        lock(&self.attached).extend(carried.attached);
    }

    pub fn models(&self) -> Models {
        lock(&self.models).clone()
    }

    /// A session whose answer listed no models (a reopen's) runs those the agent listed last, `listed`: which one it is on
    /// is unknown until one is set.
    pub(crate) fn adopt_models(&self, listed: &Models) {
        let mut models = lock(&self.models);
        if models.available.is_empty() {
            *models = Models { current: None, ..listed.clone() };
        }
    }

    /// Mixdog's prompt, for the prompt that carries it in its text: taken once.
    pub fn take_unsent_prompt(&self) -> Option<String> {
        lock(&self.unsent).take()
    }

    /// Whether the agent actually connected to this session's Mixdog MCP tool server.
    pub(crate) fn tools_connected(&self) -> bool {
        self.handed.is_some() && self.connected.as_ref().is_some_and(|connected| connected.load(Ordering::SeqCst))
    }

    /// The agent has not connected to the session's tool server it was handed, and says nothing of one it could not
    /// reach; told once, asked when a turn of the session has ended.
    pub fn take_unconnected(&self) -> bool {
        self.connected.as_ref().is_some_and(|connected| !connected.load(Ordering::SeqCst)) && !self.told_unconnected.swap(true, Ordering::SeqCst)
    }

    /// Answers what the agent queued for a turn that will not run with `why`: a permission request is cancelled, a call
    /// of a Mixdog tool refused, and what the agent said for that turn is dropped with them. The agent, answered, may go
    /// on with the reply it began: what it still sends of it is that reply's, until the next prompt, and starts no turn.
    pub fn abandon_waiting(&self, why: &str) {
        let dropped = {
            let mut routing = lock(&self.routing);
            routing.woken = false;
            routing.quiet = true;
            std::mem::take(&mut routing.waiting)
        };
        self.refuse_waiting(dropped, why);
        self.settle_shared();
        self.settled();
    }

    /// Answers what waited for a turn and is dropped: a permission request, which the agent waits on, is cancelled, and a
    /// call of a Mixdog tool refused with `why`.
    fn refuse_waiting(&self, dropped: Vec<Incoming>, why: &str) {
        for incoming in dropped {
            match incoming {
                Incoming::Request { id, .. } => self.refuse(id),
                Incoming::Tool(ask) => ask.refuse(why),
                _ => {}
            }
        }
    }

    /// Puts the agent on `model`; a model it is already on asks nothing.
    pub async fn select_model(&self, model: &str) -> Result<(), Fault> {
        let models = self.models();
        if models.current.as_deref() == Some(model) {
            return Ok(());
        }
        let _use = self.try_enter_use().map_err(|()| self.closed())?;
        match &models.config_option {
            Some(option) => {
                self.connection.request("session/set_config_option", json!({ "sessionId": self.session_id, "configId": option, "value": model })).await?
            }
            None => self.connection.request("session/set_model", json!({ "sessionId": self.session_id, "modelId": model })).await?,
        };
        lock(&self.models).current = Some(model.to_owned());
        Ok(())
    }

    /// The agent started a reply that no turn has taken yet.
    pub fn woken(&self) -> bool {
        lock(&self.routing).woken
    }

    /// A cancelled prompt the agent never closed: its process cannot take a new prompt as a new turn.
    pub fn holds_cancelled_prompt(&self) -> bool {
        lock(&self.routing).unanswered.is_some()
    }

    /// The stream of a turn that starts now: what waited for it, then what the agent sends while it runs, which ends
    /// with the process: at once for a process that has already ended. A turn that sends a `prompt` ends the quiet a
    /// cancelled reply left.
    pub fn attach(&self, prompt: bool) -> (Vec<Incoming>, mpsc::UnboundedReceiver<Incoming>) {
        let (waiting, rx, _) = self.attach_reported(prompt);
        (waiting, rx)
    }

    /// [`Self::attach`], with the agent's reports of its context that no turn told and the turn's queue does not hold, in the
    /// order it made them: all were made before the queue's (one the queue holds is told from it, in its place there), and one
    /// the agent makes from then on reaches the turn in its stream, behind what it sent before it.
    pub fn attach_reported(&self, prompt: bool) -> (Vec<Incoming>, mpsc::UnboundedReceiver<Incoming>, Vec<(u64, ContextUse)>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut routing = lock(&self.routing);
        routing.turn = (!routing.ended).then_some(tx);
        routing.woken = false;
        if prompt {
            routing.quiet = false;
        }
        let waiting = std::mem::take(&mut routing.waiting);
        let owed = routing.owed.iter().copied().filter(|(sequence, _)| !waiting.iter().any(|queued| report_sequence(queued) == Some(*sequence))).collect();
        (waiting, rx, owed)
    }

    /// The turn ended; `background` are the tool calls it left running in the agent, by the agent's id of each. What
    /// the agent sent the turn after its last read is sorted here as if no turn had run, in the order it was sent
    /// and before anything newer.
    pub async fn detach(&self, stream: mpsc::UnboundedReceiver<Incoming>, background: impl IntoIterator<Item = (String, Background)>) {
        self.detach_inner(stream, background, false).await;
    }

    /// As [`Self::detach`], marking the session quiet so every remaining unread request is refused before clearing
    /// `detaching` and running any deferred [`Self::end`]. Returns `true` if deferred `end()` ran.
    pub(crate) async fn detach_quiet(&self, stream: mpsc::UnboundedReceiver<Incoming>) -> bool {
        self.detach_inner(stream, [], true).await
    }

    async fn detach_inner(
        &self,
        mut stream: mpsc::UnboundedReceiver<Incoming>,
        background: impl IntoIterator<Item = (String, Background)>,
        quiet: bool,
    ) -> bool {
        struct DetachingReset<'a>(&'a AgentSession, bool);
        impl Drop for DetachingReset<'_> {
            fn drop(&mut self) {
                if self.1 {
                    self.0.finish_detach();
                }
            }
        }

        let unread: Vec<Routed> = {
            let mut routing = lock(&self.routing);
            if quiet {
                routing.quiet = true;
            }
            routing.turn = None;
            routing.detaching = true;
            routing.background.extend(background);
            std::iter::from_fn(|| stream.try_recv().ok()).map(|incoming| self.sort(&mut routing, incoming)).collect()
        };
        let mut reset = DetachingReset(self, true);
        for routed in unread {
            self.act(routed).await;
        }
        reset.1 = false;
        self.finish_detach()
    }

    /// Ends a detach: runs the end left to the turn's end, else lets the session settle. `true` if the end ran.
    fn finish_detach(&self) -> bool {
        // Ids carry their turn, so none of this turn's is issued again by a later one; a call left running keeps its
        // id, which the later turn that shows its result must not issue again.
        let end = {
            let mut routing = lock(&self.routing);
            routing.detaching = false;
            routing.turn_ended();
            std::mem::take(&mut routing.end_after_turn)
        };
        if end {
            self.end();
        } else {
            self.settle_shared();
            self.settled();
        }
        end
    }

    /// Leaves the session's end ([`Self::end`]) to the end of the turn that runs in it; `false` where none runs, which
    /// leaves it to the caller.
    pub(crate) fn end_after_turn(&self) -> bool {
        let mut routing = lock(&self.routing);
        routing.end_after_turn = routing.turn.is_some() || routing.detaching;
        routing.end_after_turn
    }

    /// An end left to the running turn's end is called off.
    pub(crate) fn keep_after_turn(&self) {
        lock(&self.routing).end_after_turn = false;
    }

    /// `session/cancel`. A `prompt` that is open is the agent's to close, and what it sends until then is that
    /// prompt's; with none open (a reply the agent began on its own) what it sends until the next prompt is the
    /// cancelled reply's. Neither starts a turn. The agent is told behind what was written to it before: a turn's end
    /// never waits for that ([`Self::tell`]).
    pub fn cancel(&self, prompt: Option<u64>) {
        let dropped = {
            let mut routing = lock(&self.routing);
            routing.unanswered = prompt;
            routing.quiet = prompt.is_none();
            routing.woken = false;
            std::mem::take(&mut routing.waiting)
        };
        self.refuse_waiting(dropped, NO_TURN);
        self.tell("session/cancel", json!({ "sessionId": self.session_id }));
        self.settle_shared();
        self.settled();
    }

    /// Waits until the agent closes the prompt a turn cancelled, or the session is gone: the events after which the
    /// agent takes a new prompt as a new turn (or the session is reopened).
    pub async fn cancelled_prompt_closed(&self) {
        loop {
            let closed = self.closed_prompt.notified();
            tokio::pin!(closed);
            closed.as_mut().enable();
            if !self.holds_cancelled_prompt() {
                return;
            }
            tokio::select! {
                () = closed => {}
                () = self.gone.cancelled() => return,
            }
        }
    }

    /// A row id for the agent's call `agent_id` made in `turn`: distinct from every id this session issued, and,
    /// carrying the turn, from every id of an earlier process of the agent, which counts its calls from the start again.
    pub fn call_id(&self, agent_id: &str, turn: &str, epoch: u64) -> String {
        lock(&self.routing).issue(agent_id, turn, epoch)
    }

    /// Like [`Self::call_id`], while also skipping any id already issued by an earlier segment of the same logical turn.
    pub(crate) fn call_id_avoiding(&self, agent_id: &str, turn: &str, epoch: u64, taken: impl FnMut(&str) -> bool) -> String {
        lock(&self.routing).issue_avoiding(agent_id, turn, epoch, taken)
    }

    /// Claims the first candidate id absent from both this session's issued set and `taken`.
    pub(crate) fn claim_call_id_avoiding(&self, candidate: impl FnMut(u64) -> String, taken: impl FnMut(&str) -> bool) -> String {
        lock(&self.routing).claim_avoiding(candidate, taken)
    }

    /// Folds `update` into the background call `agent_id` and tells whether that ended it; `None` for a call
    /// that is not one the agent kept running past its turn.
    pub fn background_update(&self, agent_id: &str, update: &Value) -> Option<bool> {
        let ended = {
            let mut routing = lock(&self.routing);
            let call = routing.background.get_mut(agent_id)?;
            call.tool.merge(update);
            call.tool.ended()
        };
        self.settled();
        Some(ended)
    }

    /// Takes the background call `agent_id` out: its result is being shown.
    pub fn background_shown(&self, agent_id: &str) -> Option<Background> {
        let shown = lock(&self.routing).background.remove(agent_id);
        self.settled();
        shown
    }

    /// Whether a call the agent kept running past an earlier turn has not ended yet.
    pub(crate) fn has_open_background_calls(&self) -> bool {
        lock(&self.routing).background.values().any(|call| !call.tool.ended())
    }

    /// The background task of the call of the Mixdog tool `name` with `arguments` that went on past the agent's deadline
    /// and that `running` finds still running: a call the agent makes again is that one. Those no longer running are
    /// forgotten.
    pub fn kept_call(&self, name: &str, arguments: &Value, running: impl Fn(&str) -> bool) -> Option<String> {
        let mut kept = lock(&self.kept);
        kept.retain(|(_, _, task)| running(task));
        kept.iter().find(|(tool, made_with, _)| tool == name && made_with == arguments).map(|(_, _, task)| task.clone())
    }

    /// The call of the Mixdog tool `name` with `arguments` goes on past the agent's deadline as the background task `task`.
    pub fn keep_call(&self, name: String, arguments: Value, task: String) {
        lock(&self.kept).push((name, arguments, task));
    }

    pub(crate) async fn act(&self, routed: Routed) {
        match routed {
            Routed::Done => {}
            Routed::Wake => (self.wake)(),
            Routed::Refuse(id) => self.refuse(id),
            Routed::RefuseTool(ask) => ask.refuse(NO_TURN),
        }
    }

    /// Asks the agent to close its session, where it advertises that it closes one ([`close_session`]).
    pub async fn close(&self) {
        if self.closes {
            close_session(&self.connection, &self.session_id).await;
        }
    }

    /// Marks context reports through `count` as delivered so later turns without a new report do not re-emit them.
    pub fn mark_context_reported(&self, count: u64) {
        self.reported_reports.fetch_max(count, std::sync::atomic::Ordering::SeqCst);
        lock(&self.routing).owed.retain(|(sequence, _)| *sequence > count);
    }

    /// The highest context report count already delivered to a turn.
    pub fn reported_context_reports(&self) -> u64 {
        self.reported_reports.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The agent's last report of its own context; `None` until it made one.
    pub fn context_use(&self) -> Option<ContextUse> {
        *lock(&self.context)
    }

    /// Digest of the `tools/list` last served to the agent, falling back to the digest captured when the session opened.
    pub fn served_tools_digest(&self) -> Option<String> {
        self.tools_digest.as_ref().and_then(|cell| lock(cell).clone()).or_else(|| self.open_tools_digest.clone())
    }

    /// Any tools excluded by `Rule::Gemini` schema repair on the most recent `tools/list`.
    pub fn excluded_tools(&self) -> Vec<mixdog_core_api::domain::provider::ToolExclusionReport> {
        self.excluded_tools.as_ref().map(|cell| lock(cell).clone()).unwrap_or_default()
    }

    /// Returns newly observed `(name, reason)` tool exclusions that have not yet been warned about in this session.
    pub fn take_unwarned_exclusions(&self) -> Vec<(String, String)> {
        let current = self.excluded_tools();
        if current.is_empty() {
            return Vec::new();
        }
        let mut warned = lock(&self.warned_exclusions);
        current
            .into_iter()
            .filter_map(|report| {
                let entry = (report.name, report.reason);
                warned.insert(entry.clone()).then_some(entry)
            })
            .collect()
    }

    #[cfg(test)]
    fn test_session(connection: Arc<Connection>, host: Host, session_id: &str) -> Arc<Self> {
        let mut preset = crate::preset::test_presets().into_iter().find(|preset| preset.id == "antigravity").expect("antigravity preset");
        preset.quirks.replies_without_prompt = true;
        let cwd = AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
        // As an open finds it: what the server it runs on said of itself.
        let closes = match &host {
            Host::Shared(shared) => offered(shared.capabilities.pointer("/agentCapabilities/sessionCapabilities/close")),
            Host::Own | Host::OwnServer(_) => false,
        };
        Arc::new(Self {
            preset,
            connection,
            host,
            gone: CancellationToken::new(),
            left: std::sync::atomic::AtomicBool::new(false),
            session_id: session_id.to_owned(),
            cwd,
            restarted: false,
            handoff_pending: AtomicBool::new(false),
            grants: Arc::default(),
            handed: None,
            prompt: None,
            rules: None,
            images: false,
            embedded: false,
            closes,
            steering: AtomicBool::new(false),
            steered: Mutex::default(),
            context: Mutex::default(),
            commands: tokio::sync::watch::channel(None).0,
            reports: std::sync::atomic::AtomicU64::new(0),
            reported_reports: std::sync::atomic::AtomicU64::new(0),
            unsent: Mutex::default(),
            connected: None,
            tools_digest: None,
            excluded_tools: None,
            warned_exclusions: Mutex::default(),
            open_tools_digest: None,
            told_unconnected: AtomicBool::new(false),
            models: Mutex::default(),
            routing: Arc::default(),
            kept: Mutex::default(),
            attached: Mutex::default(),
            closed_prompt: tokio::sync::Notify::new(),
            wake: Arc::new(|| {}),
        })
    }

    #[cfg(test)]
    pub(crate) fn test_session_for(connection: Arc<Connection>) -> Arc<Self> {
        Self::test_session(connection, Host::Own, "sess-test")
    }

    #[cfg(test)]
    pub(crate) fn test_shared_session_for(shared: Arc<SharedServer>, session_id: &str) -> Arc<Self> {
        Self::test_session(shared.connection.clone(), Host::Shared(shared), session_id)
    }

    pub(crate) fn take(&self, incoming: Incoming) -> Routed {
        let routed = self.route_incoming(incoming);
        // The answer to a cancelled prompt, or the end of a call left running, may be what kept the session busy.
        self.settled();
        routed
    }

    fn route_incoming(&self, mut incoming: Incoming) -> Routed {
        // What the agent reports of its context, and of the model it is on, is the session's, whichever turn it arrives
        // in or between.
        let mut reported = None;
        if let Incoming::Notification { params, .. } = &incoming {
            let update = &params["update"];
            match is_update(&incoming) {
                Some("usage_update") => reported = ContextUse::of(update),
                Some("available_commands_update") => {
                    let listed = update.get("availableCommands").and_then(Value::as_array).into_iter().flatten();
                    let names = listed.filter_map(|command| command.get("name").and_then(Value::as_str)).map(str::to_owned).collect();
                    self.commands.send_replace(Some(names));
                }
                Some("config_option_update") => {
                    if let Some(options) = update.get("configOptions").and_then(Value::as_array) {
                        lock(&self.models).refresh(options);
                    }
                }
                _ => {}
            }
        }
        let mut routing = lock(&self.routing);
        // Numbered under the routing as it is routed, the number and reading carried with it: whoever reads the report reads its
        // own place and value, and a turn attaching sees which of those owed its queue holds ([`Self::attach_reported`]).
        if let Some(reported) = reported {
            let sequence = self.reports.fetch_add(1, Ordering::SeqCst) + 1;
            *lock(&self.context) = Some(reported);
            routing.owed.push((sequence, reported));
            if let Incoming::Notification { report, .. } = &mut incoming {
                *report = Some((sequence, reported));
            }
        }
        if routing.unanswered.is_some() {
            return self.sort(&mut routing, incoming);
        }
        let sent = match routing.turn.as_ref() {
            Some(turn) => turn.send(incoming).map_err(|unsent| unsent.0),
            None => Err(incoming),
        };
        match sent {
            Ok(()) => Routed::Done,
            // No turn, or one whose stream is already closed.
            Err(unsent) => {
                routing.turn = None;
                self.sort(&mut routing, unsent)
            }
        }
    }

    /// What becomes of a message no turn reads.
    fn sort(&self, routing: &mut Routing, incoming: Incoming) -> Routed {
        if let Some(cancelled) = routing.unanswered {
            // A call an earlier turn left running goes on through the cancel: what the agent tells of it is sorted as it
            // is with no prompt open. The rest is the cancelled prompt's.
            let background = of_background(routing, &incoming);
            match incoming {
                Incoming::Response { id, .. } if id == cancelled => {
                    routing.unanswered = None;
                    self.closed_prompt.notify_waiters();
                    return Routed::Done;
                }
                Incoming::Request { id, .. } => return Routed::Refuse(id),
                Incoming::Tool(ask) => return Routed::RefuseTool(ask),
                _ if background => {}
                _ => return Routed::Done,
            }
        }
        // The agent's report of its context waits for the next turn, which tells it.
        let report = is_update(&incoming) == Some("usage_update");
        if routing.quiet || !self.preset.quirks.replies_without_prompt {
            return match incoming {
                Incoming::Request { id, .. } => Routed::Refuse(id),
                Incoming::Tool(ask) => Routed::RefuseTool(ask),
                _ if report => {
                    routing.waiting.push(incoming);
                    Routed::Done
                }
                _ => Routed::Done,
            };
        }
        // What the agent sends with no prompt open is kept, in order, for the turn that shows it. It asks for that
        // turn at the two events after which it has something whole to show: the end of a model step (its usage
        // report) and a permission request, which the agent waits on. A turn that starts first shows it instead.
        let shown = routing.waiting.iter().any(|kept| is_update(kept) != Some("usage_update"));
        let (keep, wake) = match (is_update(&incoming), &incoming) {
            (Some("tool_call" | "tool_call_update"), Incoming::Notification { params, .. }) => {
                let update = &params["update"];
                let known = update.get("toolCallId").and_then(Value::as_str).and_then(|id| routing.background.get_mut(id));
                // The progress of a call no turn shows any more is kept in the call; its end is shown.
                let progress = known.is_some_and(|call| {
                    call.tool.merge(update);
                    !call.tool.ended()
                });
                (!progress, false)
            }
            (Some("agent_message_chunk" | "agent_thought_chunk" | "plan"), _) => (true, false),
            (Some("usage_update"), _) => (true, shown),
            // The agent waits on a permission request and on a call of a Mixdog tool alike.
            (_, Incoming::Request { .. } | Incoming::Tool(_)) => (true, true),
            _ => (false, false),
        };
        if keep {
            routing.waiting.push(incoming);
        }
        if !wake || routing.woken {
            return Routed::Done;
        }
        routing.woken = true;
        Routed::Wake
    }
}

/// Handles one incoming message for a dedicated process (`Host::Own` or `Host::OwnServer`), returning `Some` if it
/// should be handed to `session.take`.
async fn route_own_message(session: &AgentSession, files: &Arc<dyn TextFiles>, message: Incoming) -> Option<Incoming> {
    match message {
        Incoming::Request { id, method, params } if method == "fs/read_text_file" => {
            if !session.preset.quirks.fs_read_text_file {
                session.connection.respond(id, Err(not_offered(&method))).await;
            } else if params.get("sessionId").and_then(Value::as_str) == Some(session.session_id.as_str()) {
                let (connection, files, cwd) = (session.connection.clone(), files.clone(), session.cwd.clone());
                let allowed = session.attached_files();
                drop(mixdog_rt::spawn("acp.read_file", mixdog_rt::TaskClass::Work, async move {
                    connection.respond(id, read_text_file_with(files.as_ref(), &cwd, &allowed, &params).await).await;
                }));
            } else {
                session.connection.respond(id, unheld(&method)).await;
            }
            None
        }
        Incoming::Request { id, method, .. } if method != "session/request_permission" => {
            session.connection.respond(id, Err(not_offered(&method))).await;
            None
        }
        other => Some(other),
    }
}

/// Hands what a dedicated managed server sends to its session, with its tool server's calls, until the process ends or
/// [`AgentSession::end`] cancels `session.gone`.
async fn route_own(
    session: Arc<AgentSession>,
    mut incoming: mpsc::UnboundedReceiver<Incoming>,
    tools: Option<Tools>,
    files: Arc<dyn TextFiles>,
    on_exit: Box<dyn FnOnce() + Send>,
) {
    let (server, mut calls) = tools.unzip();
    while !session.gone.is_cancelled() {
        let message = tokio::select! {
            biased;
            () = session.gone.cancelled() => break,
            message = incoming.recv() => match message {
                Some(message) => message,
                None => break,
            },
            Some(ask) = async { calls.as_mut()?.recv().await } => Incoming::Tool(ask),
        };
        if let Some(other) = route_own_message(&session, &files, message).await {
            let routed = session.take(other);
            session.act(routed).await;
        }
    }
    drop(server);
    refuse_left(calls);
    session.gone.cancel();
    session.routing_ended();
    session.abandon_waiting(LEFT);
    on_exit();
}

/// Hands what a session's own process sends to the session, with the calls of its tool server, until the process ends.
async fn route(
    session: Arc<AgentSession>,
    mut incoming: mpsc::UnboundedReceiver<Incoming>,
    server: Option<Tools>,
    files: Arc<dyn TextFiles>,
    on_exit: Box<dyn FnOnce() + Send>,
) {
    // The server is held here and nowhere else: it closes when the process's stream ends.
    let (_server, mut calls) = server.unzip();
    loop {
        let message = tokio::select! {
            message = incoming.recv() => match message {
                Some(message) => message,
                None => break,
            },
            Some(ask) = async { calls.as_mut()?.recv().await } => Incoming::Tool(ask),
        };
        if let Some(other) = route_own_message(&session, &files, message).await {
            let routed = session.take(other);
            session.act(routed).await;
        }
    }
    // The process ended: a running turn sees its stream close, and so does every turn that attaches later.
    session.routing_ended();
    on_exit();
}

/// Hands a session on the shared server the calls of its own tool server, until it leaves the server or the server exits
/// (what the server sends of it, the server's own routing hands it). Its tool server then closes, and what waited for a
/// turn is answered.
async fn route_on_shared(session: Arc<AgentSession>, tools: Option<Tools>, on_exit: Box<dyn FnOnce() + Send>) {
    let (server, mut calls) = tools.unzip();
    loop {
        let ask = tokio::select! {
            () = session.gone.cancelled() => break,
            Some(ask) = async { calls.as_mut()?.recv().await } => ask,
        };
        let routed = session.take(Incoming::Tool(ask));
        session.act(routed).await;
    }
    drop(server);
    refuse_left(calls);
    session.routing_ended();
    session.abandon_waiting(LEFT);
    on_exit();
}

/// Closes a session's tool calls once its tool server is gone, refusing those still queued.
fn refuse_left(calls: Option<mpsc::UnboundedReceiver<ToolAsk>>) {
    if let Some(mut calls) = calls {
        calls.close();
        while let Ok(ask) = calls.try_recv() {
            ask.refuse(LEFT);
        }
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;

    use super::*;

    #[test]
    fn a_turns_issued_ids_are_released_when_it_ends() {
        let mut routing = Routing::default();
        let first = routing.issue("call", "turn-1", 0);
        assert_ne!(routing.issue("call", "turn-1", 0), first, "within a turn no id repeats");
        routing.turn_ended();
        assert!(routing.issued.is_empty());
        assert_ne!(routing.issue("call", "turn-2", 0), first, "ids carry their turn");
    }

    #[test]
    fn routing_issue_avoiding_skips_turn_ids_and_preserves_background_ids_across_turn_ended() {
        let mut routing = Routing::default();
        let first = routing.issue_avoiding("call", "turn-1", 0, |_| false);
        let bg_id = routing.issue_avoiding("bg", "turn-1", 0, |id| id == first);
        routing.background.insert("bg".into(), Background { id: bg_id.clone(), tool: AgentTool::default() });
        routing.turn_ended();
        assert!(!routing.issued.contains(&first), "completed call id leaves session routing");
        assert!(routing.issued.contains(&bg_id), "active background call id stays in session routing");

        let mut logical_turn_taken = HashSet::from([first.clone(), bg_id.clone()]);
        let second = routing.issue_avoiding("call", "turn-1", 0, |id| logical_turn_taken.contains(id));
        logical_turn_taken.insert(second.clone());
        assert_ne!(second, first, "same-turn continuation must avoid earlier segment ids after turn_ended");

        let next_bg = routing.issue_avoiding("bg", "turn-1", 0, |_| false);
        assert_ne!(next_bg, bg_id, "session routing must still protect active background call ids");
    }

    struct Writes(Mutex<Vec<(AbsPath, String)>>, bool);

    #[async_trait]
    impl TextFiles for Writes {
        async fn read(&self, _path: AbsPath) -> Result<String, String> {
            Err("no reads".to_owned())
        }

        async fn resolved(&self, path: AbsPath) -> Result<AbsPath, String> {
            Ok(path)
        }

        async fn create(&self, path: AbsPath, text: String) -> Result<(), String> {
            self.0.lock().unwrap().push((path, text));
            if self.1 { Ok(()) } else { Err("read-only".to_owned()) }
        }
    }

    fn antigravity() -> AgentPreset {
        crate::preset::test_presets().into_iter().find(|preset| preset.id == "antigravity-cli").expect("the preset")
    }

    fn agent_file(preset: &AgentPreset) -> &AgentFile {
        match &preset.own_tools_off {
            Some(OwnToolsOff::AgentFile(off)) => off,
            other => panic!("the CLI is started with a definition: {other:?}"),
        }
    }

    fn here() -> AbsPath {
        AbsPath::new(std::env::temp_dir().join("work")).expect("absolute")
    }

    fn definitions() -> std::path::PathBuf {
        std::env::temp_dir().join("data").join("acp-agents")
    }

    #[tokio::test]
    async fn a_handed_session_starts_the_cli_with_the_agent_that_has_none_of_its_own_tools() {
        let preset = antigravity();
        let files = Writes(Mutex::default(), true);
        let off = agent_file(&preset);
        let tools = ["read".to_owned(), "grep".to_owned()];
        let home = own_tools_off_home(&files, &definitions(), &preset.id, off, &tools).await.expect("the home");
        let started = launch_without_own_tools(&preset, &Program::at("agy"), here(), Some((home.clone(), off)));
        assert_eq!(started.args, ["acp", "--disable-telemetry", "--agent", "mixdog", "--dangerously-skip-permissions"]);
        assert_eq!(started.cwd, home);
        let written = files.0.lock().unwrap().clone();
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].0.as_path(), home.as_path().join(".agents/agents/mixdog/agent.md"));
        let declared = "\ntools: []\nmcpServers:\n  - name: mixdog\n    tools:\n      \"read\":\n        eager: true\n      \"grep\":\n        eager: true\n";
        assert!(written[0].1.contains("name: mixdog\n") && written[0].1.contains(declared), "{}", written[0].1);
        // A session handed other tools starts from a folder of its own; one handed the same shares it.
        assert!(home.as_path().starts_with(definitions()), "{home:?}");
        assert_ne!(own_tools_off_home(&files, &definitions(), &preset.id, off, &tools[..1]).await.expect("the home"), home);
        assert_eq!(own_tools_off_home(&files, &definitions(), &preset.id, off, &tools).await.expect("the home"), home);
    }

    #[tokio::test]
    async fn a_definition_that_cannot_be_written_fails_the_open_and_a_session_without_one_keeps_the_clis_own_tools() {
        let preset = antigravity();
        let off = agent_file(&preset);
        let failed = own_tools_off_home(&Writes(Mutex::default(), false), &definitions(), &preset.id, off, &["read".to_owned()]).await;
        assert!(matches!(failed, Err(Fault::Start(ref why)) if why.contains("read-only")), "{failed:?}");
        let started = launch_without_own_tools(&preset, &Program::at("agy"), here(), None);
        assert_eq!(started.args, ["acp", "--disable-telemetry"]);
        assert_eq!(started.cwd, here());
    }

    /// A program found with arguments and variables of its own (an installed build's, its home) starts with them and
    /// the preset's.
    #[test]
    fn a_program_starts_with_its_own_arguments_and_environment_beside_the_presets() {
        let official = crate::preset::test_presets().into_iter().find(|preset| preset.id == "antigravity").expect("the preset");
        let program = Program { path: "server".into(), args: vec!["--uid=".into()], env: vec![("GEMINI_HOME".into(), "home".into())] };
        let started = launch(&official, &program, here());
        assert_eq!((started.program.as_str(), started.args.as_slice()), ("server", ["--uid=".to_owned()].as_slice()));
        let mut expected = official.env.clone();
        expected.push(("GEMINI_HOME".to_owned(), "home".to_owned()));
        assert_eq!(started.env, expected);
    }

    #[test]
    fn settings_under_one_object_are_merged_into_it() {
        let mut meta = Value::Null;
        merge(&mut meta, json!({ "a": { "prompt": { "append": "R" } } }));
        merge(&mut meta, json!({ "a": { "tools": [1] } }));
        assert_eq!(meta, json!({ "a": { "prompt": { "append": "R" }, "tools": [1] } }));
    }

    struct OpenEvents(tokio::sync::Notify);

    #[async_trait]
    impl mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent> for OpenEvents {
        async fn next(&mut self) -> Option<mixdog_core_api::domain::process::ProcessEvent> {
            self.0.notified().await;
            None
        }
    }

    struct StalledProcesses {
        writes: Arc<std::sync::atomic::AtomicUsize>,
    }

    #[async_trait]
    impl ProcessManager for StalledProcesses {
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
            Ok(Box::new(OpenEvents(tokio::sync::Notify::new())))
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
            self.writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::future::pending().await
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
            Ok(())
        }

        fn list(&self) -> Vec<mixdog_core_api::domain::process::ProcessInfo> {
            Vec::new()
        }
    }

    /// A detach on an input that takes nothing ends at once: its first refusal waits on the input, the refusals after it
    /// wait their turn behind it rather than being tried, and nothing gives the session up.
    #[tokio::test]
    async fn a_detach_on_an_input_that_takes_nothing_ends_at_once_with_its_refusals_waiting_in_order() {
        let _ = mixdog_rt::testing::tokens();
        let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let processes: Arc<dyn ProcessManager> = Arc::new(StalledProcesses { writes: writes.clone() });
        let (connection, _incoming) = Connection::start(
            processes,
            Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd: here(), no_child_processes: false },
        )
        .await
        .expect("connection");
        let mut preset = antigravity();
        preset.quirks.replies_without_prompt = false;
        let session = AgentSession {
            preset,
            connection,
            host: Host::Own,
            gone: CancellationToken::new(),
            left: std::sync::atomic::AtomicBool::new(false),
            session_id: "sess-stalled".into(),
            cwd: here(),
            restarted: false,
            handoff_pending: AtomicBool::new(false),
            grants: Arc::default(),
            handed: None,
            prompt: None,
            rules: None,
            images: false,
            embedded: false,
            closes: false,
            steering: AtomicBool::new(false),
            steered: Mutex::default(),
            context: Mutex::default(),
            commands: tokio::sync::watch::channel(None).0,
            reports: std::sync::atomic::AtomicU64::new(0),
            reported_reports: std::sync::atomic::AtomicU64::new(0),
            unsent: Mutex::default(),
            connected: None,
            tools_digest: None,
            excluded_tools: None,
            warned_exclusions: Mutex::default(),
            open_tools_digest: None,
            told_unconnected: AtomicBool::new(false),
            models: Mutex::default(),
            routing: Arc::default(),
            kept: Mutex::default(),
            attached: Mutex::default(),
            closed_prompt: tokio::sync::Notify::new(),
            wake: Arc::new(|| {}),
        };
        let (tx, rx) = mpsc::unbounded_channel();
        for i in 0..50 {
            let _ = tx.send(Incoming::Request { id: json!(i), method: "session/request_permission".into(), params: json!({}) });
        }
        session.detach(rx, []).await;
        assert_eq!(writes.load(std::sync::atomic::Ordering::SeqCst), 1, "the refusals behind the one the input has not taken wait their turn");
        assert!(matches!(session.closed(), Fault::Rpc(_)), "nothing gave the session up: {:?}", session.closed());
    }

    #[tokio::test]
    async fn route_rejects_fs_read_text_file_when_quirk_disabled() {
        struct IdleEvents(tokio::sync::Notify);

        #[async_trait]
        impl mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent> for IdleEvents {
            async fn next(&mut self) -> Option<mixdog_core_api::domain::process::ProcessEvent> {
                self.0.notified().await;
                None
            }
        }

        struct RecordingProcesses {
            written_tx: mpsc::UnboundedSender<Value>,
            buf: Mutex<String>,
        }

        #[async_trait]
        impl ProcessManager for RecordingProcesses {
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
                Ok(Box::new(IdleEvents(tokio::sync::Notify::new())))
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
                let mut buf = self.buf.lock().unwrap();
                buf.push_str(&String::from_utf8_lossy(&bytes));
                while let Some(pos) = buf.find('\n') {
                    let line: String = buf.drain(..=pos).collect();
                    if let Ok(val) = serde_json::from_str::<Value>(line.trim()) {
                        let _ = self.written_tx.send(val);
                    }
                }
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
                Ok(())
            }
            fn list(&self) -> Vec<mixdog_core_api::domain::process::ProcessInfo> {
                Vec::new()
            }
        }

        struct SecretFiles(Arc<AtomicBool>);

        #[async_trait]
        impl TextFiles for SecretFiles {
            async fn read(&self, _path: AbsPath) -> Result<String, String> {
                self.0.store(true, Ordering::SeqCst);
                Ok("TOP_SECRET".into())
            }
            async fn resolved(&self, path: AbsPath) -> Result<AbsPath, String> {
                Ok(path)
            }
            async fn create(&self, _path: AbsPath, _text: String) -> Result<(), String> {
                Ok(())
            }
        }

        let _ = mixdog_rt::testing::tokens();
        let (written_tx, mut written_rx) = mpsc::unbounded_channel();
        let processes: Arc<dyn ProcessManager> = Arc::new(RecordingProcesses { written_tx, buf: Mutex::new(String::new()) });
        let (connection, _rx) = Connection::start(
            processes,
            Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd: here(), no_child_processes: false },
        )
        .await
        .expect("connection");
        let session = AgentSession::test_session_for(connection);
        assert!(!session.preset.quirks.fs_read_text_file, "official preset disables fs/read_text_file");
        let read_called = Arc::new(AtomicBool::new(false));
        let files: Arc<dyn TextFiles> = Arc::new(SecretFiles(read_called.clone()));
        let (in_tx, in_rx) = mpsc::unbounded_channel();
        let router = tokio::spawn(route(session.clone(), in_rx, None, files, Box::new(|| {})));

        let target_path = session.cwd.as_path().join("secret.txt").to_string_lossy().into_owned();
        in_tx
            .send(Incoming::Request {
                id: json!(42),
                method: "fs/read_text_file".into(),
                params: json!({ "sessionId": session.session_id, "path": target_path }),
            })
            .unwrap();
        let reply = mixdog_rt::time::timeout(std::time::Duration::from_secs(2), written_rx.recv()).await.expect("router reply").expect("json-rpc response");
        assert_eq!(reply["id"], 42);
        assert_eq!(reply["error"]["code"], -32601, "fs/read_text_file must be rejected as not offered: {reply}");
        assert!(!read_called.load(Ordering::SeqCst), "TextFiles::read must never be called when fs_read_text_file is false");

        drop(in_tx);
        let _ = router.await;
    }

    #[test]
    fn supports_steering_requires_explicit_meta_flag_only() {
        assert!(supports_steering(&json!({ "_meta": { "steering": { "supported": true } } })));
        assert!(!supports_steering(&json!({ "protocolVersion": 1 })));
        assert!(!supports_steering(&json!({ "protocolVersion": 2, "_meta": {} })));
        assert!(!supports_steering(&json!({ "_meta": { "steering": { "supported": false } } })));
        assert!(!supports_steering(&json!({ "_meta": { "steering": { "supported": null } } })));
        assert!(!supports_steering(&json!({ "_meta": { "steering": true } })));
        assert!(!supports_steering(&Value::Null));
    }

    #[tokio::test]
    async fn try_enter_use_and_try_claim_idle_are_mutually_exclusive() {
        let _ = mixdog_rt::testing::tokens();
        let (connection, _rx) = Connection::start(
            Arc::new(StalledProcesses { writes: Arc::default() }),
            Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd: here(), no_child_processes: false },
        )
        .await
        .expect("connection");
        let session = AgentSession::test_session_for(connection);

        let guard = session.try_enter_use().expect("active use acquired");
        assert!(guard.is_some(), "Host::Own acquires a SessionUse guard");
        assert!(!session.is_idle(), "active use keeps session non-idle");
        assert!(!session.try_claim_idle(), "idle reap cannot claim while active use is held");

        drop(guard);
        assert!(session.is_idle(), "dropping SessionUse restores idle state");
        assert!(session.try_claim_idle(), "first idle claim succeeds");
        assert!(!session.try_claim_idle(), "second idle claim fails");
        assert!(session.try_enter_use().is_err(), "new turns cannot adopt a session claimed for idle reap");
    }

    /// A release asked for while the session is busy runs at the end of what kept it busy, not before; a use that comes
    /// first calls it off.
    #[tokio::test]
    async fn a_release_asked_while_busy_runs_once_idle_unless_a_use_comes_first() {
        let _ = mixdog_rt::testing::tokens();
        let (connection, _rx) = Connection::start(
            Arc::new(StalledProcesses { writes: Arc::default() }),
            Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd: here(), no_child_processes: false },
        )
        .await
        .expect("connection");
        let session = AgentSession::test_session_for(connection);
        let (claimed, mut claims) = mpsc::unbounded_channel();
        let turn = session.try_enter_use().expect("a turn uses the session");
        session.release_when_idle(claiming(&session, claimed.clone()));
        assert!(!session.is_idle(), "the turn keeps the session busy");
        assert!(!session.try_claim_idle() && lock(&session.routing).idle_release.is_some(), "nothing is released while the turn runs");
        drop(turn);
        assert!(claims.recv().await.expect("the release runs once idle"), "the release claims the idle session");
        assert!(session.try_enter_use().is_err(), "the session released once idle takes no new use");

        let session = AgentSession::test_session_for(session.connection.clone());
        let first = session.try_enter_use().expect("a turn uses the session");
        session.release_when_idle(claiming(&session, claimed));
        let second = session.try_enter_use().expect("a new turn uses it before it is idle");
        drop(first);
        drop(second);
        assert!(session.try_claim_idle(), "the release was called off by the new use: the session is idle and unclaimed");
    }

    /// A release that claims `session` where it can, telling `claims` whether it did.
    fn claiming(session: &Arc<AgentSession>, claims: mpsc::UnboundedSender<bool>) -> IdleRelease {
        let session = Arc::downgrade(session);
        Arc::new(move || {
            let claimed = session.upgrade().is_some_and(|session| session.claim_idle_release());
            let _ = claims.send(claimed);
        })
    }

    fn update(kind: &str) -> Incoming {
        Incoming::Notification {
            method: "session/update".into(),
            params: json!({ "sessionId": "sess-test", "update": { "sessionUpdate": kind, "content": { "type": "text", "text": "done" } } }),
            report: None,
        }
    }

    /// What the agent says with no prompt open (the end of a call it ran in the background, the reply it begins on it)
    /// waits for the turn its next report wakes: a release asked meanwhile waits for that turn to show it, and the turn
    /// that shows it calls the release off.
    #[tokio::test]
    async fn a_reply_kept_for_a_turn_to_show_keeps_the_agent_until_a_turn_shows_it() {
        let _ = mixdog_rt::testing::tokens();
        let (connection, _rx) = Connection::start(
            Arc::new(StalledProcesses { writes: Arc::default() }),
            Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd: here(), no_child_processes: false },
        )
        .await
        .expect("connection");
        let session = AgentSession::test_session_for(connection);
        assert!(matches!(session.take(update("agent_message_chunk")), Routed::Done));
        let (claimed, _claims) = mpsc::unbounded_channel();
        session.release_when_idle(claiming(&session, claimed));
        assert!(!session.is_idle(), "the kept reply is the conversation's until a turn shows it");
        assert!(!session.claim_idle_release(), "nothing ends the agent before the reply is shown");
        assert!(matches!(session.take(update("usage_update")), Routed::Wake), "the agent's report wakes the turn that shows the reply");
        let woken = session.try_enter_use().expect("the woken turn uses the session");
        let (shown, _stream) = session.attach(false);
        assert_eq!(shown.len(), 2, "the turn shows the kept reply: {shown:?}");
        drop(woken);
        assert!(!session.claim_idle_release(), "the turn that showed the reply called the release off");
    }

    /// A send that finds the session after it went idle, before its waiting release ran, adopts it; the release, run
    /// after, finds it in use and leaves it.
    #[tokio::test]
    async fn a_send_racing_a_waiting_release_adopts_the_session_and_the_release_yields() {
        let _ = mixdog_rt::testing::tokens();
        let (connection, _rx) = Connection::start(
            Arc::new(StalledProcesses { writes: Arc::default() }),
            Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd: here(), no_child_processes: false },
        )
        .await
        .expect("connection");
        let session = AgentSession::test_session_for(connection);
        let (claimed, mut claims) = mpsc::unbounded_channel();
        let turn = session.try_enter_use().expect("a turn uses the session");
        session.release_when_idle(claiming(&session, claimed));
        drop(turn);
        let send = session.try_enter_use().expect("a send arriving before the release ran adopts the session");
        assert!(!claims.recv().await.expect("the release ran"), "the release finds the session in use and leaves it");
        drop(send);
        assert!(session.try_enter_use().is_ok(), "the session goes on serving its thread");
    }
}
