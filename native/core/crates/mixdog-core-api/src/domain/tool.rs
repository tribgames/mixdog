//! Tool contract (T §1.1–§1.9). The pipeline validates arguments against
//! `ToolSpec::input_schema`, applies the one `ToolPolicy`, hooks and approval,
//! then calls [`Tool::call`]. Success and failure are typed; nothing is
//! classified from result text.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use mixdog_protocol::BlobDigest;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ProcessHandle;
use mixdog_protocol::ThreadId;
use mixdog_protocol::TurnId;
use mixdog_rt::DurabilityIo;
use mixdog_rt::InteractiveIo;
use mixdog_rt::MaintenanceIo;
use tokio_util::sync::CancellationToken;

use super::approval::ActionKind;
use super::approval::ApprovalGate;
use super::common::AbsPath;
use super::computer::CoordinateSpace;
use super::fs::FileService;
use super::process::ProcessManager;
use crate::turn_review::TurnReviewApi;
use mixdog_protocol::ToolCallId;

type ToolNotifyCallback = dyn Fn(&str, &JsonValue) -> bool + Send + Sync;

/// Tool annotations as published in `tool-schemas.json`.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ToolAnnotations {
    pub title: Option<String>,
    pub read_only_hint: Option<bool>,
    pub destructive_hint: Option<bool>,
    pub idempotent_hint: Option<bool>,
    pub open_world_hint: Option<bool>,
    pub compressible: Option<bool>,
    pub compressible_lossless: Option<bool>,
    /// Removed from sub-agent surfaces. `None` is a definition that does not say; `Some(false)` one
    /// that says it outright (both read as not hidden, see [`ToolAnnotations::is_agent_hidden`]).
    pub agent_hidden: Option<bool>,
}

impl ToolAnnotations {
    /// Whether the tool is removed from sub-agent surfaces.
    pub fn is_agent_hidden(&self) -> bool {
        self.agent_hidden == Some(true)
    }

    /// The `annotations` object of a definition, in the order the product's definitions write
    /// it; a key the definition does not have is left out.
    pub fn to_json(&self) -> JsonValue {
        let mut hints = serde_json::Map::new();
        let fields = [
            ("title", self.title.clone().map(JsonValue::String)),
            ("readOnlyHint", self.read_only_hint.map(JsonValue::Bool)),
            ("destructiveHint", self.destructive_hint.map(JsonValue::Bool)),
            ("idempotentHint", self.idempotent_hint.map(JsonValue::Bool)),
            ("openWorldHint", self.open_world_hint.map(JsonValue::Bool)),
            ("agentHidden", self.agent_hidden.map(JsonValue::Bool)),
            ("compressible", self.compressible.map(JsonValue::Bool)),
            ("compressibleLossless", self.compressible_lossless.map(JsonValue::Bool)),
        ];
        for (key, value) in fields {
            if let Some(value) = value {
                hints.insert(key.to_owned(), value);
            }
        }
        JsonValue::Object(hints)
    }
}

/// Mutual-exclusion group for scheduling within a turn.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ToolGroup(pub String);

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ToolSpec {
    pub name: String,
    /// The definition's own `title`, where it has one (it is not always the annotations' title:
    /// the desktop bridge tools carry only this one).
    pub title: Option<String>,
    /// Declared aliases; an unknown name is `UnknownTool`, never fuzzy-matched.
    pub aliases: Vec<String>,
    pub description: String,
    /// The definition's `trigger`, where it has one: when the model should reach for the tool.
    pub trigger: Option<String>,
    /// `public: false` is a tool the runtime dispatches for other tools (the `web_fetch` transports)
    /// but never lists: it is in no model-visible tool list or schema, whatever the session.
    pub public: bool,
    pub input_schema: JsonValue,
    pub annotations: ToolAnnotations,
    pub parallel_safe: bool,
    pub exclusive_with: Vec<ToolGroup>,
}

impl ToolSpec {
    /// The tool as a definition object a session's catalogs hold: `name`, `title`, `trigger`,
    /// `public` (only `false`), `description`, `inputSchema` and `annotations`, each only where the
    /// definition has it (a definition without hints has no `annotations`).
    pub fn definition(&self) -> JsonValue {
        let mut definition = serde_json::Map::new();
        definition.insert("name".to_owned(), JsonValue::String(self.name.clone()));
        if let Some(title) = &self.title {
            definition.insert("title".to_owned(), JsonValue::String(title.clone()));
        }
        if let Some(trigger) = &self.trigger {
            definition.insert("trigger".to_owned(), JsonValue::String(trigger.clone()));
        }
        if !self.public {
            definition.insert("public".to_owned(), JsonValue::Bool(false));
        }
        definition.insert("description".to_owned(), JsonValue::String(self.description.clone()));
        definition.insert("inputSchema".to_owned(), self.input_schema.clone());
        let hints = self.annotations.to_json();
        if hints.as_object().is_some_and(|hints| !hints.is_empty()) {
            definition.insert("annotations".to_owned(), hints);
        }
        JsonValue::Object(definition)
    }
}

/// Who published a stored tool definition.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Provenance {
    /// A connected MCP server (a plugin's included) published it: `server` is the server's configured name at publication, `tool`
    /// the server's own name for it where it is a tool of the server (a resources or prompts request has none).
    Mcp { server: String, tool: Option<String> },
    /// A definition of the core's own.
    Builtin,
    /// Stored before provenance was recorded, or by a writer that recorded none: the publisher is unknown, and nothing (a name,
    /// today's tool of that name) tells it. Never withdrawn.
    LegacyUnknown,
}

/// The stored catalog entry of a tool: the definition payload exactly as stored, and who published it, travelling together.
/// It is the unit a session's `tools` and deferred catalogs hold, a replacement replaces the whole entry, and an execution
/// [`ToolSpec`] is only a view derived from it, never the source a stored definition is rewritten from. The provenance is part
/// of the payload's durable form (`mcpServerName`, `mcpToolName`, right after `name`); the provider projection of a definition
/// reads provider fields only, so ownership never reaches a request.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct StoredTool {
    stored: JsonValue,
    provenance: Provenance,
}

impl StoredTool {
    /// The entry of a core-owned definition.
    pub fn builtin(definition: JsonValue) -> Self {
        Self { stored: definition, provenance: Provenance::Builtin }
    }

    /// The entry of a tool `server` published: `server` (its configured name) is required, `tool` is the server's own name for it.
    pub fn mcp(definition: JsonValue, server: &str, tool: Option<&str>) -> Self {
        let mut stored = serde_json::Map::new();
        if let JsonValue::Object(fields) = definition {
            for (key, value) in fields {
                if key == "mcpToolName" || key == "mcpServerName" {
                    continue;
                }
                let is_name = key == "name";
                stored.insert(key, value);
                if is_name {
                    if let Some(tool) = tool {
                        stored.insert("mcpToolName".to_owned(), JsonValue::String(tool.to_owned()));
                    }
                    stored.insert("mcpServerName".to_owned(), JsonValue::String(server.to_owned()));
                }
            }
        }
        Self { stored: JsonValue::Object(stored), provenance: Provenance::Mcp { server: server.to_owned(), tool: tool.map(str::to_owned) } }
    }

    /// The one decoder of a stored entry: a non-empty `mcpServerName` is a known MCP publisher, anything else is legacy-unknown.
    /// The stored value is kept as it is.
    pub fn decode(stored: &JsonValue) -> Self {
        let text = |key: &str| stored.get(key).and_then(JsonValue::as_str).map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned);
        let provenance = match text("mcpServerName") {
            Some(server) => Provenance::Mcp { server, tool: text("mcpToolName") },
            None => Provenance::LegacyUnknown,
        };
        Self { stored: stored.clone(), provenance }
    }

    /// The one encoder: the stored value, whole.
    pub fn encode(&self) -> JsonValue {
        self.stored.clone()
    }

    /// The stored value as it stands.
    pub fn stored(&self) -> &JsonValue {
        &self.stored
    }

    pub fn provenance(&self) -> &Provenance {
        &self.provenance
    }

    /// The publishing server's configured name, where it is known.
    pub fn publisher(&self) -> Option<&str> {
        match &self.provenance {
            Provenance::Mcp { server, .. } => Some(server),
            Provenance::Builtin | Provenance::LegacyUnknown => None,
        }
    }
}

/// A definition's `freeformDescription` and `freeform` (`{ type: "grammar", syntax, definition }`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Freeform {
    pub description: String,
    pub grammar: JsonValue,
}

impl Freeform {
    /// The freeform half of a definition object: its `freeform` where that is an object, with
    /// `freeformDescription` (empty when it has none, so the tool's own description is used).
    pub fn from_definition(definition: &JsonValue) -> Option<Self> {
        let grammar = definition.get("freeform").filter(|grammar| grammar.is_object())?;
        let description = definition.get("freeformDescription").and_then(JsonValue::as_str).unwrap_or_default();
        Some(Self { description: description.to_owned(), grammar: grammar.clone() })
    }

    /// `isResponsesFreeformTool`: a `{ type: "grammar", syntax, definition }` format.
    pub fn is_grammar(&self) -> bool {
        self.grammar.get("type").and_then(JsonValue::as_str) == Some("grammar")
            && self.grammar.get("syntax").is_some_and(JsonValue::is_string)
            && self.grammar.get("definition").is_some_and(JsonValue::is_string)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SurfaceKind {
    Lead,
    Agent,
    Bot,
    Readonly,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ToolProgress {
    Stage(String),
    Output(Vec<u8>),
    ProcessStarted(ProcessHandle),
}

pub trait ProgressSink: Send + Sync {
    /// Never blocks; a full sink drops progress (results carry the truth).
    fn progress(&self, progress: ToolProgress);

    /// One execution of the call `call` began (`execution` is unique over the process): what it reports through
    /// [`Self::execution_progress`] is its own until [`Self::execution_ended`].
    fn execution_started(&self, _execution: u64, _call: &str) {}

    /// What execution `execution` reported. A sink that keeps reports by execution takes none of an execution that is not
    /// under way; by default the report is one of no execution.
    fn execution_progress(&self, _execution: u64, progress: ToolProgress) {
        self.progress(progress);
    }

    /// Execution `execution` is over: its tool returned, or its call no longer waits on it.
    fn execution_ended(&self, _execution: u64) {}
}

/// Lane tokens for tool I/O; the tool runtime owns all three lanes' tool work.
#[derive(Clone, Copy, Debug)]
pub struct ToolIo {
    pub interactive: InteractiveIo,
    pub durability: DurabilityIo,
    pub maintenance: MaintenanceIo,
}

pub struct ToolContext {
    pub call_id: ToolCallId,
    pub thread_id: ThreadId,
    pub turn_id: TurnId,
    /// Canonical tool name after alias resolution.
    pub tool: String,
    pub cwd: AbsPath,
    pub surface: SurfaceKind,
    /// Child of the run's token.
    pub cancel: CancellationToken,
    /// Per-tool deadline (T §1.7); exceeding it returns partial output with
    /// `DeadlineExceeded{partial}`.
    pub deadline: Option<Instant>,
    pub progress: Arc<dyn ProgressSink>,
    pub io: ToolIo,
    pub approvals: Arc<dyn ApprovalGate>,
    pub files: Arc<dyn FileService>,
    pub processes: Arc<dyn ProcessManager>,
    /// This call's options from the caller.
    pub options: CallOptions,
    /// The turn review the edit tools record their committed writes into (`None` where there is none).
    pub review: Option<Arc<dyn TurnReviewApi>>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ImageData {
    Bytes(Vec<u8>),
    /// A stored blob.
    Blob(BlobDigest),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ToolPart {
    Text(String),
    /// `width`/`height`: the frame's pixel size where the producing tool reports it (the computer tool's capture), else `None`.
    Image {
        mime: String,
        data: ImageData,
        width: Option<u32>,
        height: Option<u32>,
    },
    Json(JsonValue),
    /// A document the model reads whole (Node's `{ type: 'document', source: { type: 'base64', media_type, data } }`
    /// block: `read`'s answer for a short PDF when the model takes PDFs natively).
    Document {
        mime: String,
        data: Vec<u8>,
    },
    /// A file the tool hands over whole, as an attached file is (Node's `{ type: 'file', data, mimeType, filename }` block: a
    /// downloaded text or Office file of the `browser` tool). It renders as the same inline file content part an attachment is, so
    /// the media lowering turns it into the file's text or its Office extraction, by the one classifier (`inline_file_kind`).
    File {
        mime: String,
        data: Vec<u8>,
        filename: Option<String>,
    },
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AttachmentRef(pub String);

/// A user message the tool appends after its result (`Skill`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FollowUpMessage {
    pub text: String,
    pub meta: Option<String>,
}

/// Content-addressed cut point; renders to the existing marker templates
/// (`[<unit> a-b of N; offset:N for more]` for a window, `[output capped at
/// <limit>; …; full output: <path>]` for a cap).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TruncationNote {
    pub shown: u64,
    pub total: u64,
    pub next_offset: Option<u64>,
    pub kind: TruncationKind,
    /// The unit the window counts (`lines`, `rows`, …), as the marker prints it.
    pub unit: String,
    /// The cap that cut the output; `None` for a window no cap shortened.
    pub limit: Option<CapLimit>,
    /// Where the complete output was saved (`full output: <path>`).
    pub full_path: Option<AbsPath>,
}

/// Which marker a cut renders to; the two are never mixed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TruncationKind {
    /// The caller asked for this slice: units `from`-`to` (1-based, inclusive).
    Window { from: u64, to: u64 },
    /// The tool cut the output.
    Cap,
}

/// A cap as the marker prints it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CapLimit {
    /// Printed as `N bytes` below 1 KiB, else `N KB`.
    Bytes(u64),
    /// A ready label (`500 rows`, `200 matches`).
    Label(String),
}

/// `notifyFn(text, meta)` of a call: where the completion of work the call left running goes (a
/// worker turn's own queue). `false` means the receiver declined, and the completion falls back
/// to the owner's default delivery.
#[derive(Clone)]
pub struct ToolNotify(pub Arc<ToolNotifyCallback>);

impl ToolNotify {
    pub fn deliver(&self, text: &str, meta: &JsonValue) -> bool {
        (self.0)(text, meta)
    }
}

impl PartialEq for ToolNotify {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for ToolNotify {}

impl std::fmt::Debug for ToolNotify {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ToolNotify")
    }
}

/// Why a call asks to go on in the background.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BackgroundAsk {
    /// Its arguments said not to wait.
    AtOnce,
    /// Its own wait is over and the work still runs.
    WaitOver,
}

/// A running call's way to the background, for a tool whose work may outlast the wait for it: the tool names the work it has
/// under way, asks for the hand-off and runs on, and its result then arrives as a task notification.
#[derive(Clone, Default)]
pub struct CallBackground(Arc<BackgroundCell>);

#[derive(Default)]
struct BackgroundCell {
    under_way: std::sync::Mutex<String>,
    ask: tokio::sync::watch::Sender<Option<BackgroundAsk>>,
    task: std::sync::OnceLock<String>,
    /// Whether whoever waits for the call hands it on (`true`) or the loop that runs its tool does: decided once, so never both.
    by_caller: std::sync::OnceLock<bool>,
    told: std::sync::atomic::AtomicBool,
    stop: CancellationToken,
}

impl CallBackground {
    /// What the call answers with of its work, should it go on in the background now.
    pub fn describe(&self, under_way: String) {
        *self.0.under_way.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = under_way;
    }

    pub fn under_way(&self) -> String {
        self.0.under_way.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub fn go_on(&self, ask: BackgroundAsk) {
        self.0.ask.send_replace(Some(ask));
    }

    /// Resolves once the tool asked for the hand-off.
    pub async fn asked(&self) -> BackgroundAsk {
        let mut ask = self.0.ask.subscribe();
        let asked = ask.wait_for(Option::is_some).await.ok().and_then(|asked| *asked);
        match asked {
            Some(asked) => asked,
            None => std::future::pending().await,
        }
    }

    /// The hand-off asked for last, if any.
    pub fn ask(&self) -> Option<BackgroundAsk> {
        *self.0.ask.borrow()
    }

    /// The loop starts the call's tool and hands the call on from here; `false` when its caller already has.
    pub fn at_tool(&self) -> bool {
        !*self.0.by_caller.get_or_init(|| false)
    }

    /// The caller hands the call on itself, its tool not started yet; `false` when the loop does, once asked ([`Self::go_on`]).
    pub fn take(&self) -> bool {
        *self.0.by_caller.get_or_init(|| true)
    }

    /// The call's own stop. The turn's reaches it only while the turn holds the call; then its task's does.
    pub fn stop(&self) -> &CancellationToken {
        &self.0.stop
    }

    /// Another result of the session tells how the call ends (`told`), so its task's end is not announced beside it; or, taken
    /// back, does not after all.
    pub fn set_told(&self, told: bool) {
        self.0.told.store(told, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn is_told(&self) -> bool {
        self.0.told.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The call goes on as background task `task_id`.
    pub fn handed_on(&self, task_id: &str) {
        let _ = self.0.task.set(task_id.to_owned());
    }

    /// The background task the call goes on as; `None` while it is in the foreground.
    pub fn task_id(&self) -> Option<&str> {
        self.0.task.get().map(String::as_str)
    }
}

impl PartialEq for CallBackground {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for CallBackground {}

impl std::fmt::Debug for CallBackground {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CallBackground")
    }
}

/// The immutable connector account selected before approval.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ConnectorAccountBinding {
    pub name: String,
    pub id: String,
}

/// What the caller passes with one call besides the model's arguments.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct CallOptions {
    /// Trusted approval binding, never part of model arguments or a hook rewrite.
    pub connector_account: Option<ConnectorAccountBinding>,
    /// Set only in a worker's turn (`AgentTurn.hooks.notify`): background work this call starts
    /// reports its completion here first.
    pub notify: Option<ToolNotify>,
    /// `edit` in a same-anchor batch retry: consume the first of the
    /// `expected` remaining occurrences of `old_string` (Node
    /// `options.editOccurrence`); set only when two or more remain.
    pub edit_occurrence: Option<EditOccurrence>,
    /// Which of `read`, `grep` and `list` the calling session offers (Node `isOnDeferredToolSurface`). `shell` refuses a
    /// command those tools cover only when the tool that replaces it is among them; `None` is a caller with no session
    /// information (a command is then only noted).
    pub offered_tools: Option<Arc<Vec<String>>>,
    /// The calling session's provider takes a PDF as a native document block (Node `pdfReadModes`' `pdfNativeDocument`):
    /// `read` then answers a short PDF with the document itself, when the model also sees images
    /// (`pdf_page_images`). A caller with no session leaves it `false` and gets the pages as text.
    pub pdf_native_document: bool,
    /// The calling session's model sees images (Node `pdfReadModes`' `pdfPageMode` is `'image'`, else `'ocr'`): only
    /// such a model is answered with a PDF's document block.
    pub pdf_page_images: bool,
    /// The calling session's model sees no images (Node `pdfReadModes`' `pdfPageMode` is `'ocr'`): `read` gives it a PDF's
    /// scanned pages as OCR text. A caller with no session leaves it `false` and gets the page images.
    pub pdf_page_ocr: bool,
    /// The name the model called the tool by, when it is not the canonical one (a declared alias, or the same name in
    /// another case): the adapters of other CLIs' tools word their refusals with the name the model wrote.
    pub called_as: Option<String>,
    /// The caller's model does not read the session's rows (an agent that runs the turn outside Mixdog's loop): a tool
    /// that answers "already in your context" by what those rows hold answers in full.
    pub outside_context: bool,
    /// When the caller must have its answer, for a caller that gives a call up after a deadline: a tool that holds its
    /// answer for work to end (`shell`'s foreground wait, `task` wait) ends the hold by then as it ends it at its own limit.
    pub answer_by: Option<Instant>,
    /// Pointer coordinate convention declared for the active model/route on `computer` calls.
    pub computer_coordinate_space: CoordinateSpace,
    /// Parent background/agent task id when this tool call runs inside a delegated worker turn.
    pub parent_task_id: Option<String>,
    /// `edit` inside a tool batch: skip the per-call post-edit syntax check so the batch judges
    /// each edited file once on its final state against its pre-batch content.
    pub defer_edit_syntax_check: bool,
    /// The call is the user's own explicit skill selection, not the model's: `Skill` then loads a skill reserved for the user.
    pub user_invoked: bool,
    /// The call mirrors an outside agent's own plan, not a step list a model wrote for `todo`: the tool's limit on a model's
    /// list does not apply.
    pub mirrored_plan: bool,
    /// The model response the call came in, numbered by the agent's loop in increasing order across the process: `read`
    /// notes it with the rows its answer delivers, and `edit` takes line numbers without `view` only from a read that an
    /// earlier response delivered. `None`, a caller that does not number responses, gets no such edit.
    pub response: Option<u64>,
    /// Passive tool waits (a `shell` foreground hold) ignore queued user input because the active
    /// caller cannot receive mid-turn user steering (for example, an ACP agent without `_meta.steering.supported`).
    pub ignore_user_input_wake: bool,
    /// The call's way to the background; `None` where a call can only answer in the foreground.
    pub background: Option<CallBackground>,
}

/// Post-edit syntax check payload handed from a deferred `edit` call to its enclosing batch.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct EditSyntaxCheck {
    pub path: AbsPath,
    pub shown: String,
    pub after: Arc<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct EditOccurrence {
    pub expected: u32,
    /// Occurrences of `old_string` inside replacements written by earlier members of the same
    /// batch group, skipped when matching and indexing the target occurrence.
    pub skip: u32,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ToolOutput {
    pub parts: Vec<ToolPart>,
    pub attachments: Vec<AttachmentRef>,
    pub follow_up_messages: Vec<FollowUpMessage>,
    pub truncation: Option<TruncationNote>,
    /// A mutation may or may not have happened.
    pub outcome_unknown: bool,
    /// Tool meta carried with the result to the client's tool item, never
    /// model text (`visualize` owner meta, `browser` file-type results);
    /// passed through as the tool returned it.
    pub meta: Option<JsonValue>,
    /// The tool says this text result is a success, whatever the text reads as (Node `explicitSuccess`, e.g. an MCP
    /// result with `isError: false` whose text starts `Error:`): the batch does not classify it by its wording.
    pub explicit_success: bool,
    /// For a committed `edit` replacement, the decoded file text before the edit; consumed within
    /// the same batch to explain later same-response `old_string not found` failures, never stored
    /// or sent to the client.
    pub edit_before: Option<Arc<String>>,
    /// For a committed `edit` whose syntax check was deferred to the enclosing batch, the final
    /// post-edit state to check once after all edits in the batch finish; never stored or sent.
    pub edit_syntax: Option<EditSyntaxCheck>,
    /// The small files a `read` took whole, each with the sha256 (hex) of the bytes its answer was made of; never
    /// stored or sent.
    pub read_files: Vec<(PathBuf, String)>,
}

/// Closed error-code set (T §1.9). Each renders to today's model text.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ToolErrorCode {
    InvalidArgs {
        field: String,
        reason: String,
    },
    NotFound {
        target: String,
    },
    NotText {
        reason: String,
    },
    TooLarge {
        limit: u64,
        actual: u64,
    },
    PermissionDenied,
    ApprovalRequired {
        approval_id: u64,
    },
    DeniedByPolicy {
        rule: String,
    },
    DeniedByHook,
    Stale {
        expected: String,
        actual: String,
    },
    Conflict {
        matches: u32,
    },
    Cancelled,
    DeadlineExceeded {
        partial: bool,
    },
    Unavailable {
        capability: String,
        reason: String,
    },
    UnknownTool,
    OutcomeUnknown,
    Io {
        os_code: Option<i32>,
    },
    Internal {
        incident_id: String,
    },
    /// `mcp_error` (T §4.5): the MCP server itself reported the failure, either as a JSON-RPC
    /// error (`rpc_code` is its code) or as a result with `isError: true` (`rpc_code` is
    /// `None`). `data` is what the server sent with it (the error's `data`, or the result's
    /// structured content), already scrubbed of secrets.
    McpError {
        server: String,
        rpc_code: Option<i64>,
        data: Option<Box<JsonValue>>,
    },
    /// The operation ran and failed (a command, request or action the tool performed). `reason`
    /// is the failure text exactly as today's model text shows it; the model text renders it
    /// verbatim. Not for a capability that is missing (`Unavailable`).
    Failed {
        reason: String,
    },
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ToolError {
    pub code: ToolErrorCode,
    pub message_for_model: String,
    /// Set when a write may have happened before the failure.
    pub outcome_unknown: bool,
    /// Partial output kept with `DeadlineExceeded{partial: true}`.
    /// Boxed to keep `ToolOutcome` small.
    pub partial: Option<Box<ToolOutput>>,
}

impl ToolError {
    pub fn new(code: ToolErrorCode, message_for_model: impl Into<String>) -> Self {
        Self { code, message_for_model: message_for_model.into(), outcome_unknown: false, partial: None }
    }
}

pub type ToolOutcome = Result<ToolOutput, ToolError>;

/// What the call of a projecting tool stands for ([`Tool::projection`]).
pub trait CallProjection: Send + Sync {
    /// The call `arguments` stand for on `thread`: the target tool and its arguments, or the model
    /// text of why they stand for none (the call is then answered with that text and nothing runs).
    fn project(&self, thread: &ThreadId, arguments: &JsonValue) -> Result<(String, JsonValue), String>;
}

#[async_trait]
pub trait Tool: Send + Sync {
    fn spec(&self) -> &ToolSpec;

    /// The definition a delegated agent's session is sent where it differs from the Lead's
    /// (`bindAgentOwner`: `git` without the Lead's worktree operations, `task` with the agent's
    /// wait default); `None` where the agent's text is the Lead's.
    fn agent_spec(&self) -> Option<&ToolSpec> {
        None
    }

    /// The custom-tool form of the definition, where it has one: a route that takes raw text for
    /// a tool sends it under this grammar instead of JSON arguments.
    fn freeform(&self) -> Option<&Freeform> {
        None
    }

    /// The definition object ([`ToolSpec::definition`]) with `freeformDescription` and `freeform`
    /// where the tool has them.
    fn definition(&self) -> JsonValue {
        let mut definition = self.spec().definition();
        if let (Some(freeform), Some(keys)) = (self.freeform(), definition.as_object_mut()) {
            keys.insert("freeformDescription".to_owned(), JsonValue::String(freeform.description.clone()));
            keys.insert("freeform".to_owned(), freeform.grammar.clone());
        }
        definition
    }

    /// The stored catalog entry this tool publishes: its definition payload with the publisher's identity. A core-owned tool is a
    /// built-in; a connected server's tool overrides this with its server.
    fn stored(&self) -> StoredTool {
        StoredTool::builtin(self.spec().definition())
    }

    /// Whether a call of this tool can run now. Read live, never cached: a tool whose backend depends on a switch or on a helper
    /// that may come and go (`computer`) answers for the moment it is asked.
    fn runnable(&self) -> bool {
        true
    }

    /// Typed outbound classification for the policy (replaces the name list):
    /// the action kind this call performs outside the machine, if any.
    fn outbound_kind(&self, _args: &JsonValue) -> Option<ActionKind> {
        None
    }

    /// Every action kind this call performs outside the machine where a bot acts or a run owns the session (a schedule, a
    /// webhook, a room), each once and a deletion first: the only sessions the policy judges it in; an interactive coding
    /// session's call stays unclassified. `attended`: in a bot's own chat with a person, where only what the call states counts;
    /// elsewhere also what it may hide.
    fn bot_outbound_kinds(&self, _args: &JsonValue, _attended: bool) -> Vec<ActionKind> {
        Vec::new()
    }

    /// What the card asks about a call [`Self::bot_outbound_kinds`] classified, where that says more than the kind it is judged by.
    fn outbound_question(&self, _args: &JsonValue, _attended: bool) -> Option<ActionKind> {
        None
    }

    /// The text a call [`Self::bot_outbound_kinds`] classified sends from files its arguments only name, read in a session at
    /// `cwd` when the card asks; at most the first `limit` bytes of each. `None` where there is none or it cannot be read.
    async fn outbound_text(&self, _args: &JsonValue, _cwd: &std::path::Path, _limit: usize) -> Option<String> {
        None
    }

    /// `args` as this tool reads them, where it takes looser ones than its schema declares (a null for "not sent", a number cut to
    /// its maximum): what a check against the schema judges. [`Self::call`] is still given the arguments as sent.
    fn settled_args(&self, args: &JsonValue) -> JsonValue {
        args.clone()
    }

    /// Set by a tool that is only the name of another tool's call (the bridge's `call_tool`): the
    /// loop replaces such a call by its target before anything judges it, so every layer sees the
    /// target itself (Node `resolveExecutionToolCalls`).
    fn projection(&self) -> Option<&dyn CallProjection> {
        None
    }

    /// Arguments are already schema-validated. Cooperative cancellation:
    /// observe `ctx.cancel`; a mutation either completes atomically or rolls
    /// back, and a call cancelled after commit returns its completed result.
    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome;
}
