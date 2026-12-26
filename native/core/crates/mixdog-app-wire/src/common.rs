//! Common wire metadata types and traits shared across the protocol leaves and assembly.

use std::fmt;

use mixdog_protocol::OpId;
use mixdog_protocol::ThreadId;
use serde::Deserialize;
use serde::Serialize;

/// Request class (RL §4.1, SPEC §4.3): static per method, never derived at runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
pub enum RequestClass {
    /// Control: RT-C only, no serialization key.
    C0,
    /// Interactive read.
    C1,
    /// Interactive mutation.
    C2,
    /// Background request (job registry, deduplicated by key).
    C3,
}

pub use mixdog_protocol::Origin;

/// Owner scope of a mutation's op record (P §9.2). For a method whose
/// serialization scope resolves to a thread, the op scope is that thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum OpDomain {
    Core,
    Thread,
    Config,
    Account,
    Agent,
    Instructions,
    Connector,
    Project,
    ProjectFs,
    Transfer,
    Lsp,
    Document,
    Media,
    Channel,
    Import,
    Mcp,
    Skills,
    Plugins,
    LocalProvider,
    Terminal,
    Process,
    Git,
    Github,
    RemoteAccess,
    Notify,
    Room,
    Memory,
    Update,
    Voice,
    Diagnostics,
    Feedback,
    Approval,
    Host,
    Storage,
    Stats,
}

impl OpDomain {
    pub fn wire(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::Thread => "thread",
            Self::Config => "config",
            Self::Account => "account",
            Self::Agent => "agent",
            Self::Instructions => "instructions",
            Self::Connector => "connector",
            Self::Project => "project",
            Self::ProjectFs => "projectFs",
            Self::Transfer => "transfer",
            Self::Lsp => "lsp",
            Self::Document => "document",
            Self::Media => "media",
            Self::Channel => "channel",
            Self::Import => "import",
            Self::Mcp => "mcp",
            Self::Skills => "skills",
            Self::Plugins => "plugins",
            Self::LocalProvider => "localProvider",
            Self::Terminal => "terminal",
            Self::Process => "process",
            Self::Git => "git",
            Self::Github => "github",
            Self::RemoteAccess => "remoteAccess",
            Self::Notify => "notify",
            Self::Room => "room",
            Self::Memory => "memory",
            Self::Update => "update",
            Self::Voice => "voice",
            Self::Diagnostics => "diagnostics",
            Self::Feedback => "feedback",
            Self::Approval => "approval",
            Self::Host => "host",
            Self::Storage => "storage",
            Self::Stats => "stats",
        }
    }
}

/// Mutation column of a method row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(tag = "kind", content = "domain", rename_all = "camelCase")]
pub enum Mutation {
    /// Reads, subscriptions, paging and C0 controls: no `opId`.
    None,
    /// Requires `params.opId`; one execution per `(scope, opId)`.
    Op(OpDomain),
}

/// Static description of a row's serialization scope (P §7.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ScopeRule {
    /// Runs concurrently.
    None,
    /// Exclusive per domain key.
    Global {
        key: &'static str,
    },
    /// Concurrent reads ordered against `global(key)` writes.
    SharedRead {
        key: &'static str,
    },
    /// Exclusive per `params.threadId`.
    Thread {
        field: &'static str,
    },
    /// `thread(field)` when present, else `global(key)` (configure actions, P §12).
    ThreadOrGlobal {
        field: &'static str,
        key: &'static str,
    },
    /// None when `field` is present, else `sharedRead(key)` (read actions, P §12).
    ThreadOrSharedRead {
        field: &'static str,
        key: &'static str,
    },
    /// `thread(field)` when present, else concurrent.
    ThreadOrNone {
        field: &'static str,
    },
    /// Exclusive per `<namespace>:<params[field]>`.
    Keyed {
        namespace: &'static str,
        field: &'static str,
    },
    Process {
        field: &'static str,
    },
    Terminal {
        field: &'static str,
    },
    /// `terminal/ensure`: exclusive per `params[field]` tab when the caller names one; with none
    /// the core mints a new tab id, there is nothing to order against, and the request runs
    /// concurrently.
    TerminalOrNone {
        field: &'static str,
    },
    FsWatch {
        field: &'static str,
    },
    FuzzySession {
        field: &'static str,
    },
    McpOauth {
        field: &'static str,
    },
    /// Exclusive per repository root (`git:<root>`).
    Repo {
        field: &'static str,
    },
    /// `channel/call`: thread when `args.sessionId`, else `channel:<client name>`.
    ChannelCall,
}

/// Byte length of the wire spelling of a Rust field name (`thread_id` → `threadId`).
#[doc(hidden)]
pub const fn wire_path_len(rust: &str) -> usize {
    let bytes = rust.as_bytes();
    let mut len = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'_' {
            len += 1;
        }
        i += 1;
    }
    len
}

/// The wire spelling of a Rust field name, built at compile time for the static tables.
#[doc(hidden)]
pub const fn wire_path<const N: usize>(rust: &str) -> [u8; N] {
    let bytes = rust.as_bytes();
    let mut out = [0u8; N];
    let mut upper = false;
    let (mut i, mut o) = (0, 0);
    while i < bytes.len() {
        if bytes[i] == b'_' {
            upper = true;
        } else {
            out[o] = if upper { bytes[i].to_ascii_uppercase() } else { bytes[i] };
            upper = false;
            o += 1;
        }
        i += 1;
    }
    out
}

/// A resolved serialization key of one request (P §7.1).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SerializationScope {
    Global(&'static str),
    GlobalSharedRead(&'static str),
    Thread {
        thread_id: ThreadId,
    },
    /// Key `<namespace>:<key>`, one resource of a domain.
    Keyed {
        namespace: &'static str,
        key: String,
    },
    Process {
        process_handle: String,
    },
    Terminal {
        tab_id: String,
    },
    FsWatch {
        watch_id: String,
    },
    FuzzySession {
        session_id: String,
    },
    McpOauth {
        server_name: String,
    },
    /// Key `git:<root>`: the directory as the owner acts on it ([`repository_cwd`]).
    Repo {
        root: String,
    },
    /// Key `channel:<client name>` of the calling connection.
    ChannelClient,
}

/// `requiredRepositoryCwd` of Node's host (apps/desktop main/git-contract.mjs:3-7): the directory a repository call names is
/// a string, trimmed of JavaScript's white space, not empty, and absolute by `path.isAbsolute` of the platform the core runs
/// on; it is acted on trimmed. `None` is Node's refusal (`A project directory is required.`), which the owner answers. A
/// repository-scoped request is keyed by the same value, so two spellings the owner acts on as one directory share one queue,
/// and a request the owner refuses joins none.
pub fn repository_cwd(value: Option<&mixdog_protocol::JsonValue>) -> Option<&str> {
    let Some(mixdog_protocol::JsonValue::String(text)) = value else {
        return None;
    };
    let cwd = mixdog_js::js_trim(text);
    (!cwd.is_empty() && path_is_absolute(cwd)).then_some(cwd)
}

/// `requiredString(value, name, maximum)` of Node's host (apps/desktop main/ipc-validation.ts:656-661): a string, trimmed of
/// JavaScript's white space, not empty and at most `maximum` UTF-16 units; it is acted on trimmed. `None` is a refusal, which
/// the owner answers with Node's text.
pub fn required_text(value: Option<&mixdog_protocol::JsonValue>, maximum: usize) -> Option<&str> {
    let Some(mixdog_protocol::JsonValue::String(text)) = value else {
        return None;
    };
    let text = mixdog_js::js_trim(text);
    (!text.is_empty() && mixdog_js::utf16_len(text) <= maximum).then_some(text)
}

/// The browser session whose page an `input` action of `browser/command` drives (`session_id` of its input, as the domain reads
/// it). `None` for any other action, and for one the domain refuses.
pub fn browser_input_page<'a>(action: &str, input: Option<&'a mixdog_protocol::JsonValue>) -> Option<&'a str> {
    if action == "input" { required_text(input?.get("session_id"), 256) } else { None }
}

/// `path.isAbsolute` of Node on the platform the core runs on: on Windows a leading `/` or `\`, or a drive letter, `:` and a
/// separator; elsewhere a leading `/`.
pub fn path_is_absolute(path: &str) -> bool {
    if cfg!(windows) {
        let separator = |byte: u8| byte == b'/' || byte == b'\\';
        match path.as_bytes() {
            [first, ..] if separator(*first) => true,
            [letter, b':', third, ..] => letter.is_ascii_alphabetic() && separator(*third),
            _ => false,
        }
    } else {
        path.starts_with('/')
    }
}

/// Owner scope of an op record: `thread:<id>` or a domain name (P §9.2).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum OpScope {
    Thread(ThreadId),
    Domain(OpDomain),
}

impl fmt::Display for OpScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Thread(id) => write!(f, "thread:{id}"),
            Self::Domain(domain) => f.write_str(domain.wire()),
        }
    }
}

/// How a row's op scope is derived (P §9.2), exported so clients build
/// their per-method bookkeeping from the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum OpScopeRule {
    /// Not a mutation.
    None,
    /// Always the domain scope.
    Domain { domain: OpDomain },
    /// `thread:<params[field]>`.
    Thread { field: &'static str },
    /// `thread:<params[field]>` when present, else the domain scope.
    ThreadOrDomain { field: &'static str, domain: OpDomain },
}

impl OpScopeRule {
    /// Derives the rule from the scope and mutation columns.
    pub const fn derive(scope: ScopeRule, mutation: Mutation) -> Self {
        match mutation {
            Mutation::None => Self::None,
            Mutation::Op(domain) => match scope {
                ScopeRule::Thread { field } => Self::Thread { field },
                ScopeRule::ThreadOrGlobal { field, .. } | ScopeRule::ThreadOrSharedRead { field, .. } | ScopeRule::ThreadOrNone { field } => {
                    Self::ThreadOrDomain { field, domain }
                }
                ScopeRule::ChannelCall => Self::ThreadOrDomain { field: "args.sessionId", domain },
                _ => Self::Domain { domain },
            },
        }
    }
}

/// Params of every mutation carry the op id.
pub trait HasOpId {
    fn op_id(&self) -> &OpId;
}

/// One row of the client request table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MethodSpec {
    pub method: &'static str,
    pub params: &'static str,
    pub result: &'static str,
    pub scope: ScopeRule,
    pub class: RequestClass,
    pub mutation: Mutation,
    pub op_scope: OpScopeRule,
    pub origins: &'static [Origin],
}

impl MethodSpec {
    pub fn allows(&self, origin: Origin) -> bool {
        self.origins.contains(&origin)
    }
}

/// Feed a server notification travels on (P §6, DS §2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum Delivery {
    /// A thread feed (`feed.id = threadId`).
    Thread,
    /// The app feed.
    App,
    /// A scoped feed of the named kind.
    Scoped(crate::v2::feed::ScopedFeedKind),
    /// Every scoped feed (`feed/snapshot`).
    AnyScoped,
    /// Connection-scoped: no `feed` stamp.
    Connection,
}

/// One row of a notification table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationSpec {
    pub method: &'static str,
    pub params: &'static str,
    /// Where it is delivered; `None` for client notifications.
    pub delivery: Option<Delivery>,
}

/// One row of the server request table (core → client).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerRequestSpec {
    pub method: &'static str,
    pub params: &'static str,
    pub result: &'static str,
    /// Delivered to connections that declared this initialize capability
    /// (`host`, `modelProxy`) or to every eligible connection (`None`).
    pub requires: Option<&'static str>,
}
