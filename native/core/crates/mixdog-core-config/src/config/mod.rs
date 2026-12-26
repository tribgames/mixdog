//! The `Config` actor over `mixdog-config.json` (DS §3, SPEC R14, R30).
//!
//! One document, always whole: every read, every published view and the model catalog are built
//! from the full config (secrets included), and a write is applied to a copy of that same full
//! document. No API replaces the document with a part of it, which is how the catalog went blind
//! to its credentials (#327). Reads are lock-free (`ArcSwap`); writers are serialized by the
//! `Config` key, persist atomically (write, fsync, rename) and publish only after the file is
//! durable. The service runs its own file work as lane jobs, so no caller can block a runtime
//! thread: opening and reloading read on the io-interactive lane, writes (and installing a
//! reload) run on the io-durability lane. The file functions take the lane's `InLane` proof.
//!
//! Only the subtrees in [`PUBLISHED_SUBTREES`] reach clients through the `config` section; the
//! rest of the document (provider credentials among it) is never serialized to a client.
//!
//! # Who is narrowed as a phone
//!
//! A desktop window's socket carries the origin of the listener it came through (`Local`, or `Ssh`
//! for an SSH forward), never `Relay`: `CallContext::window` names the window, it does not change
//! the rule. So a local window (main role or server role) gets the `Local` rule at every site below
//! (what main gave the renderer), an SSH window the `Ssh` rule, and only a paired phone's `Relay`
//! call is narrowed. `config/value/write` and `config/batchWrite` accept for a window every path
//! the renderer wrote before; there is no per-window write list.
//!
//! | site | `Origin::Relay` narrowing | reason |
//! |---|---|---|
//! | `config/service.rs` `ConfigService::call` | a phone writes only Node's relay paths and may not turn "Allow all actions" on | the phone table is about phones |
//! | `agents/service.rs` `AgentService::call` | the same phone flag for agent settings | same table |
//! | `project/service.rs` `project/setProjectConnectorEnabled` | a phone's connector switch never widens | a remote client's call, not a window's |
//! | `mixdog-exthost` `document.rs` `document/previewPages` | a phone's file is admitted by the workspace | phone files rule |
//! | `mixdog-exthost` `domain_browser.rs` `browser/command` | a phone's action is held to the phone table | phone table |
//! | `mixdog-exthost` `domain_visualize.rs` `visualize/command` | no outside network, no export to file, narrow answer | phone table |
//! | `mixdog-scm` `service.rs` `github/status` | a phone cannot refresh | Node's phone call took no arguments |
//! | `mixdog-tools` `orch/status.rs` `tools/toolsStatus` | snapshot for `Local` only (a window is `Local`, or `Ssh` and refused as before) | a remote origin gets the plain readout |

pub mod agent_routes;
mod agent_store;
mod canonical;
mod desktop_separation;
mod guard;
mod separation;
pub(crate) use separation::source_mode;
mod browser_permissions;
mod channel_follow;
mod desktop;
pub mod harness;
pub mod hidden_agents;
mod network_proxy_store;
mod notifications;
pub mod output_style;
pub mod patch;
pub mod quota;
mod schema;
pub mod seams;
pub mod secret_changes;
mod service;
pub(crate) mod settings;
mod storage;
mod watch;

pub use channel_follow::ChannelConfigFollow;
pub use seams::ConfigFeatureGate;
pub use seams::ConfigLocalProviderSettings;
pub use seams::ConfigVoiceEnabled;
pub use seams::ConfigVoiceSettings;
pub use seams::ConfigWorktreeSettings;
pub use seams::LocalCatalogRefresh;
pub use secret_changes::AnnouncingStore;
pub use secret_changes::SecretChanges;
pub use service::set_worktree_settings;
pub use service::{ConfigService, DESKTOP_CONFIRMATION_CALLER};
pub use storage::migrate_codex_route;
pub use storage::migrate_codex_route_over;
pub use watch::ConfigWatcher;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use arc_swap::ArcSwap;
use mixdog_core_api::CoreError;
use mixdog_core_api::state::SectionChange;
use mixdog_core_api::state::StatePublisher;
use mixdog_protocol::ConfigWriteMode;
use mixdog_protocol::SectionName;
use mixdog_rt::CancellationToken;
use mixdog_rt::DurabilityIo;
use mixdog_rt::InLane;
use mixdog_rt::InteractiveIo;
use mixdog_rt::LaneFull;
use mixdog_rt::LaneToken;
use serde_json::Map;
use serde_json::Value;

pub use agent_routes::AgentRoutes;
pub use agent_routes::DEFAULT_MIXY_NAME;
pub use agent_routes::RouteHome;
pub use agent_routes::agent_disabled;
pub use agent_routes::bot_migration;
pub use agent_routes::is_store_bot;
pub use agent_routes::mixy_display_name;
pub use agent_routes::mixy_identity_dir;
pub use desktop::ActivityRailPins;
pub use desktop::ComputerBackendChoice;
pub use desktop::DesktopSettings;
pub use desktop::SessionRetention;
pub use desktop::bot_idle_precompute;
pub use desktop::browser_cookie_auto_import;
pub use desktop::computer_backend;
pub use desktop::desktop_settings;
pub use desktop::session_auto_delete_checkpoints;
pub use desktop::session_retention;
pub use harness::HarnessMeta;
pub use harness::ModelRuleSpec;
pub use notifications::PairedClient;
pub use notifications::unstored_device;
pub use output_style::OutputStyles;
pub use settings::NoEffects;
pub use settings::Settings;
pub use settings::SettingsEffects;
pub use settings::SettingsEnv;
pub(crate) use settings::save_and_adopt;
pub use settings::{PROFILE_EXPERIENCE_LEVELS, PROFILE_LANGUAGES, normalize_profile};

use mixdog_core_base::state::change_of;

use crate::user_data::UserData;

/// The file section Node's agent config (`readSection('agent')`) lives in.
pub const AGENT_SECTION: &str = "agent";

/// Top-level keys projected into the `config` section (one section key per subtree), each with
/// the Node consumer that reads it today. A subtree with no desktop consumer is not published;
/// its owner reads it through [`Config::get`].
pub const PUBLISHED_SUBTREES: &[&str] = &[
    // `desktopSettingsFromConfig`, activity-rail pins, browser cookie auto-import, session
    // retention (`settings-store.ts`), and `turnNotifications` (`desktop-service.ts`).
    "desktop",
    // `agent.autoClear` / `agent.compaction` in `desktopSettingsFromConfig`, and the
    // orchestration default (`orchestration-mode-watch.ts`).
    "agent",
    // Notification preferences: the storage half of `notification-preferences.ts`, which this
    // store absorbs (DS §3).
    "notifications",
    // The quota auto-resume switch (`getQuotaAutoResume`; written with `config/value/write`, `desktop-services.md` A2/D1).
    "quotaAutoResume",
];

/// What clients read of [`AGENT_SECTION`]: the settings [`PUBLISHED_SUBTREES`] names for it and the worktree settings, whose
/// change reloads their view. The section also holds MCP server credentials, so a key is told to clients only once it is here.
const PUBLISHED_AGENT_KEYS: [&str; 4] = ["autoClear", "compaction", "orchestrationMode", "worktree"];

/// `value` of the top-level `subtree` as clients are told it.
fn client_view(subtree: &str, value: &Value) -> Value {
    let Some(agent) = value.as_object().filter(|_| subtree == AGENT_SECTION) else { return value.clone() };
    Value::Object(agent.iter().filter(|(key, _)| PUBLISHED_AGENT_KEYS.contains(&key.as_str())).map(|(key, value)| (key.clone(), value.clone())).collect())
}

#[derive(Debug)]
pub enum ConfigError {
    /// `-32602 invalidParams{path, expected}`.
    InvalidParams {
        path: String,
        expected: String,
    },
    /// The file exists but is not a JSON object; nothing is replaced, so nothing is lost.
    Parse(String),
    Io(std::io::Error),
    /// The atomic write of the file failed at one `fs` call; the step is what lets a caller word
    /// the error as Node throws it.
    Publish(mixdog_statefile::PublishFailure),
    /// The lane's queue is full: the caller answers `overloaded` at once.
    Overloaded(LaneFull),
    /// The job was dropped before it finished (shutdown).
    Stopped,
    /// A caller's change refused the edit with its own error, which `core_error` returns as is.
    Rejected(mixdog_core_api::CoreError),
    /// The user-data guard refused: a damaged init marker, or a lost config with no backup to start a write from. `code`
    /// is Node's `err.code` (`EUSERDATARECOVERY`).
    UserData {
        code: Option<&'static str>,
        message: String,
    },
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::InvalidParams { path, expected } => {
                write!(f, "invalid value for {path}: expected {expected}")
            }
            ConfigError::Parse(message) => write!(f, "mixdog-config.json is not valid: {message}"),
            ConfigError::Io(error) => write!(f, "mixdog-config.json: {error}"),
            ConfigError::Publish(failure) => write!(f, "mixdog-config.json: {}", failure.error),
            ConfigError::Overloaded(full) => full.fmt(f),
            ConfigError::Stopped => f.write_str("the config job was dropped before it finished"),
            ConfigError::Rejected(error) => write!(f, "{error:?}"),
            ConfigError::UserData { message, .. } => f.write_str(message),
        }
    }
}

impl ConfigError {
    /// The text Node's `error.message` carries for the same failure: a failed file step is `<CODE>: <description>,
    /// <syscall> '<path>'` (`EEXIST: file already exists, mkdir '<data>/backups'`).
    pub fn node_message(&self) -> String {
        use mixdog_core_base::support::FsFailure;
        use mixdog_core_base::support::FsStep;
        use mixdog_statefile::Step;
        let ConfigError::Publish(failure) = self else { return self.to_string() };
        let step = match &failure.step {
            Step::Mkdir(dir) => FsStep::Mkdir(dir.clone()),
            Step::Open(file) => FsStep::Open(file.clone()),
            Step::Read => FsStep::Read,
            Step::Write | Step::Other => FsStep::Write,
            Step::Fsync => FsStep::Fsync,
            Step::Rename(from, to) => FsStep::Rename(from.clone(), to.clone()),
        };
        // `io_failure` takes the error by value; the OS code (or else the kind) is all it reads.
        let error = failure.error.raw_os_error().map_or_else(|| std::io::Error::from(failure.error.kind()), std::io::Error::from_raw_os_error);
        match mixdog_core_base::support::io_failure("config", &FsFailure { error, step }) {
            mixdog_core_api::CoreError::DomainError { message: Some(message), .. } => message.to_string(),
            _ => self.to_string(),
        }
    }
}

impl From<std::io::Error> for ConfigError {
    fn from(error: std::io::Error) -> Self {
        ConfigError::Io(error)
    }
}

/// A stored value the core refuses to act on (`configWarning`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigWarning {
    pub path: String,
    pub message: String,
}

/// One edit of `config/value/write` / `config/batchWrite`.
#[derive(Debug, Clone)]
pub struct ConfigEdit {
    pub path: String,
    pub value: Value,
    pub mode: ConfigWriteMode,
}

/// What a write or reload changed.
#[derive(Debug, Default, PartialEq)]
pub struct Applied {
    /// Published subtrees whose value changed, each published once.
    pub changed: Vec<&'static str>,
    /// Warnings that were not raised by the previous document.
    pub warnings: Vec<ConfigWarning>,
}

type Doc = Map<String, Value>;

/// The lanes a `Config` runs its file work on, handed over by the composition root.
#[derive(Clone, Copy, Debug)]
pub struct ConfigLanes {
    /// Reads of the file (open, reload).
    pub read: InteractiveIo,
    /// Atomic writes, and installing what a reload read.
    pub write: DurabilityIo,
}

/// A cheap handle: clones share one document and one writer.
#[derive(Clone)]
pub struct Config {
    shared: Arc<Shared>,
    lanes: ConfigLanes,
    /// How the writers adopt this handle's document (`withGrandfatheredBuiltins`): the product's is the config loaded from disk.
    origin: crate::tool_modules::Origin,
}

struct Shared {
    path: PathBuf,
    /// The user-data guard over this config's data dir.
    guard: Arc<guard::Guard>,
    doc: ArcSwap<Doc>,
    keys: Vec<schema::Key>,
    publisher: Arc<dyn StatePublisher>,
    /// Serializes writers and reloads (the `Config` key); holds the warnings already raised.
    writer: Mutex<BTreeSet<String>>,
    /// Counts installed documents, so a reload that read the file before a write landed knows
    /// its read is stale.
    generation: AtomicU64,
    /// The generation again, for services that follow the document (`Config::changes`).
    changed: tokio::sync::watch::Sender<u64>,
    /// The file watch's reload passes, counted whatever each found (a changed document, the same bytes, a file that does not
    /// parse yet): Node's notification pass runs after every event of its watch, so a write caught halfway is heard by it
    /// ([`Config::watch_passes`]).
    passes: tokio::sync::watch::Sender<u64>,
    /// What runs inside each adoption ([`Config::on_adoption`]), by registration id.
    adoptions: Mutex<Vec<(u64, Adoption)>>,
    next_adoption: AtomicU64,
    /// Where the app feed's announcements go ([`Config::announce_to`]); none before the composition binds it.
    announcer: std::sync::OnceLock<Announcer>,
    /// What a settings call awaits before it answers ([`Config::shown_by`]); none before the composition binds it.
    shown: std::sync::OnceLock<Shown>,
}

type Adoption = Arc<dyn Fn() + Send + Sync>;

/// Resolves once the threads have shown every settings change announced so far.
pub type Shown = Arc<dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>> + Send + Sync>;

/// Publishes one app-feed notification (`method`, `params`) in order with the sections.
pub type Announcer = Arc<dyn Fn(&'static str, Value) + Send + Sync>;

/// `ui/settings/changed`: Node's `settings-changed` desktop event.
pub const SETTINGS_CHANGED: &str = "ui/settings/changed";

/// The top-level keys Node's agent-settings watch did not see: `desktop` has its own owners and scope
/// (agent-settings-watch.ts:17-18), and the notification preferences were a file of their own
/// (notification-preferences.ts), announced as `notifications`.
const NOT_AGENT_KEYS: &[&str] = &["desktop", "notifications"];

/// A registration of [`Config::on_adoption`]; dropping it ends the hook (Node's unsubscribe when its runtime is disposed).
#[must_use = "the hook ends when the guard is dropped"]
pub struct AdoptionGuard {
    shared: std::sync::Weak<Shared>,
    id: u64,
}

impl Drop for AdoptionGuard {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.upgrade() {
            lock(&shared.adoptions).retain(|(id, _)| *id != self.id);
        }
    }
}

/// Runs `job` on `lane`; a full queue answers [`ConfigError::Overloaded`] at once.
async fn on_lane<L: LaneToken, R: Send + 'static>(lane: L, job: impl FnOnce(&InLane<L>) -> R + Send + 'static) -> Result<R, ConfigError> {
    lane.submit(&CancellationToken::new(), job).map_err(ConfigError::Overloaded)?.await.map_err(|_| ConfigError::Stopped)
}

/// Replaces a malformed top-level `desktop` section while keeping checkpoint cleanup fail-closed until set explicitly.
fn repaired_desktop() -> Value {
    let mut desktop = Map::new();
    desktop.insert("sessionAutoDeleteCheckpoints".into(), Value::Bool(false));
    Value::Object(desktop)
}

/// The top-level section `name` as an object, in its place; one that is missing is added last, one that holds anything else is
/// replaced by an empty one (a malformed `desktop` keeps checkpoint cleanup off until an explicit valid write).
fn ensure_section(doc: &mut Doc, name: &str) {
    match doc.get(name) {
        Some(Value::Object(_)) => {}
        Some(_) if name == "desktop" => {
            doc.insert(name.to_owned(), repaired_desktop());
        }
        _ => {
            doc.insert(name.to_owned(), Value::Object(Map::new()));
        }
    }
}

fn parts_of(path: &str) -> Vec<&str> {
    path.split('.').collect()
}

/// `DesktopSettingsStore.update('autoCompact')`: before `auto` is stored, the retired compaction
/// keys go and their canonical successors take their values (`summaryModel` from `semanticModel`,
/// `memoryTimeoutMs` from `recallMemoryTimeoutMs`), so a legacy value cannot override `auto`.
fn retire_legacy_compaction(doc: &mut Doc) {
    const RETIRED: [&str; 17] = [
        "enabled",
        "type",
        "compactType",
        "compact_type",
        "semantic",
        "semanticModel",
        "prune",
        "tailTurns",
        "recallMemoryTimeoutMs",
        "recallIngestLimit",
        "recallChunkLimit",
        "recallLimit",
        "recallCycle1BatchSize",
        "recallRowsPerSession",
        "recallWindowSize",
        "recallConcurrency",
        "recallCycle1DeadlineMs",
    ];
    let set = crate::workflow::ids::truthy;
    let Some(compaction) = doc.get_mut("agent").and_then(Value::as_object_mut).and_then(|agent| agent.get_mut("compaction")).and_then(Value::as_object_mut)
    else {
        return;
    };
    for (canonical, retired) in [("summaryModel", "semanticModel"), ("memoryTimeoutMs", "recallMemoryTimeoutMs")] {
        if !set(compaction.get(canonical)) && set(compaction.get(retired)) {
            let carried = compaction[retired].clone();
            compaction.insert(canonical.to_owned(), carried);
        }
    }
    for key in RETIRED {
        compaction.shift_remove(key);
    }
}

fn warnings_of(doc: &Doc) -> Vec<ConfigWarning> {
    let mut warnings = Vec::new();
    if session_retention(doc).is_some() {
        return warnings;
    }
    for key in ["sessionAutoArchiveDays", "sessionAutoDeleteDays"] {
        let choices = if key == "sessionAutoArchiveDays" { schema::SESSION_AUTO_ARCHIVE_DAY_CHOICES } else { schema::SESSION_AUTO_DELETE_DAY_CHOICES };
        let stored = get_in(doc, &["desktop", key]);
        if stored.is_some_and(|v| !v.as_i64().is_some_and(|n| choices.contains(&n))) {
            warnings.push(ConfigWarning {
                path: format!("desktop.{key}"),
                message: format!("desktop.{key} is not one of {choices:?}; session retention is paused"),
            });
        }
    }
    warnings
}

/// The edit of [`Config::stamp_notifications`]: `notifications.migratedAt` into a document without the subtree.
fn stamp_notifications_in(doc: &mut Doc, now_ms: i64) {
    if get_in(doc, &["notifications"]).is_none() {
        set_in(doc, &["notifications", "migratedAt"], Value::from(now_ms));
    }
}

fn get_in<'a>(doc: &'a Doc, parts: &[&str]) -> Option<&'a Value> {
    let (first, rest) = parts.split_first()?;
    let mut node = doc.get(*first)?;
    for part in rest {
        node = node.as_object()?.get(*part)?;
    }
    Some(node)
}

fn set_in(doc: &mut Doc, parts: &[&str], value: Value) {
    let (last, parents) = parts.split_last().expect("a path has a segment");
    let mut node = doc;
    for (depth, part) in parents.iter().enumerate() {
        let child = node.entry((*part).to_owned()).or_insert_with(|| Value::Object(Map::new()));
        if !child.is_object() {
            *child = if depth == 0 && *part == "desktop" { repaired_desktop() } else { Value::Object(Map::new()) };
        }
        node = child.as_object_mut().expect("just made an object");
    }
    node.insert((*last).to_owned(), value);
}

/// Removes the value and the objects it leaves empty below the top level (a top-level subtree
/// stays, as a default-valued write leaves `desktop: {}`).
fn remove_in(doc: &mut Doc, parts: &[&str]) {
    fn go(node: &mut Doc, parts: &[&str], top: bool) {
        let (first, rest) = parts.split_first().expect("a path has a segment");
        if rest.is_empty() {
            // Shifting keeps the user's key order.
            node.shift_remove(*first);
            return;
        }
        // A stored non-object where a subtree belongs is replaced, as a write to it would.
        let Some(slot) = node.get_mut(*first) else {
            return;
        };
        if !slot.is_object() {
            *slot = if top && *first == "desktop" { repaired_desktop() } else { Value::Object(Map::new()) };
        }
        let child = slot.as_object_mut().expect("just made an object");
        go(child, rest, false);
        if child.is_empty() && !top {
            node.shift_remove(*first);
        }
    }
    go(doc, parts, true);
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[allow(clippy::disallowed_methods, reason = "an io-interactive job body: the proof says it runs there")]
fn read_file(_lane: &InLane<InteractiveIo>, path: &Path) -> Result<Doc, ConfigError> {
    #[cfg(feature = "count-work")]
    crate::work::file_read();
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Doc::new()),
        Err(error) => return Err(error.into()),
    };
    match mixdog_statefile::parse_json_text(&bytes) {
        Ok(Value::Object(doc)) => Ok(canonical::canonicalize(doc)),
        Ok(_) => Err(ConfigError::Parse("the top level is not an object".into())),
        Err(error) => Err(ConfigError::Parse(error.to_string())),
    }
}

/// `writeJsonAtomicSync(configPath(), data, { lock: false, fsyncDir: true, mode: 0o600, secret: true })`. The caller holds
/// `<config>.lock`, the lock Node's own config writers take (`mixdog-statefile`): the guard's `locked`.
fn write_file(lane: &InLane<DurabilityIo>, path: &Path, doc: &Doc) -> Result<(), ConfigError> {
    let opts = mixdog_statefile::Opts { fsync_dir: true, secret: true, ..mixdog_statefile::Opts::default() };
    // The one place a config document is serialized (updates, separation, restores): whatever the caller produced, the file
    // carries both quota keys in agreement, so a 1.4.5 build reads what this one reads.
    let mut doc = doc.clone();
    quota::make_keys_agree(&mut doc);
    let bytes = mixdog_statefile::json_bytes(&Value::Object(doc), &opts);
    mixdog_statefile::write_file_stepped(lane, path, &bytes, &opts).map(|_| ()).map_err(ConfigError::Publish)
}

#[cfg(test)]
mod concurrency_feature_tests;
#[cfg(test)]
mod guard_feature_tests;
#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup")]
mod tests;

impl std::error::Error for ConfigError {}

/// How [`Config::open`] takes the bytes of a config file that exists, judged without reading or writing anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileJudgement {
    /// The text `null`, read as no file.
    Null,
    Object,
    /// JSON that is no object: the core runs on an empty configuration.
    NotObject,
    /// Not JSON, and where the parse stopped: the loader keeps the file aside as `<file>.corrupt-<ms>` and restores the
    /// newest backup or starts empty.
    Malformed(Option<mixdog_statefile::JsonDamage>),
}

pub fn judge_file(bytes: &[u8]) -> FileJudgement {
    match guard::classify(Some(bytes.to_vec())) {
        guard::Seen::Missing | guard::Seen::Null => FileJudgement::Null,
        guard::Seen::Object(_) => FileJudgement::Object,
        guard::Seen::NotObject => FileJudgement::NotObject,
        guard::Seen::Malformed(_) => FileJudgement::Malformed(mixdog_statefile::json_text_damage(bytes)),
    }
}

impl Config {
    /// Opens the file (absent = empty document; the document is the canonical one, so a retired
    /// key of an old install is never seen). An unreadable or non-object file is an error:
    /// a later write must never overwrite a document that could not be read. Publishes the
    /// current subtrees; the returned warnings are those of the opened document.
    pub async fn open(path: impl Into<PathBuf>, publisher: Arc<dyn StatePublisher>, lanes: ConfigLanes) -> Result<(Self, Vec<ConfigWarning>), ConfigError> {
        Self::open_guarded(path, publisher, lanes, UserData::process()).await
    }

    /// [`Config::open`] over a user-data guard of its own (its environment, clock, ids and log).
    ///
    /// The file is read as Node's first `readAll` reads it: a readable one settles the data dir's first snapshot; a missing
    /// one in an initialized dir, or a malformed one (kept aside as `<file>.corrupt-<ms>`), is restored from the newest
    /// complete backup of the dir and saved again (`user_data`).
    pub async fn open_guarded(
        path: impl Into<PathBuf>,
        publisher: Arc<dyn StatePublisher>,
        lanes: ConfigLanes,
        user_data: Arc<UserData>,
    ) -> Result<(Self, Vec<ConfigWarning>), ConfigError> {
        let path = path.into();
        let guard = Arc::new(guard::Guard::new(path.clone(), user_data));
        let doc = guard.read(lanes, false).await?;
        Ok(Self::assemble(path, guard, doc, publisher, lanes))
    }

    /// Node's first read (`readAll`) of a config that does not parse, before anything opens it: the file is kept aside as
    /// `<file>.corrupt-<ms>` and the newest complete backup of its dir is restored, or there is no config; an intact, missing or
    /// non-object file is left as it is. For a reader that parses the file strictly before the core opens it (the boot's
    /// migration), so a damaged config never stops a start.
    pub async fn recover_malformed(path: impl Into<PathBuf>, lanes: ConfigLanes) -> Result<(), ConfigError> {
        Arc::new(guard::Guard::new(path.into(), UserData::process())).recover_malformed(lanes).await
    }

    /// A handle over the file's document without the opening read, for replaying Node's `updateConfig` alone (which
    /// does not run `readConfig` first).
    #[cfg(test)]
    fn open_unread(path: PathBuf, publisher: Arc<dyn StatePublisher>, lanes: ConfigLanes, user_data: Arc<UserData>) -> Self {
        let guard = Arc::new(guard::Guard::new(path.clone(), user_data));
        // A write starts from the file (the baseline settles a lost or damaged one); this document only answers reads.
        let doc = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        Self::assemble(path, guard, doc, publisher, lanes).0
    }

    fn assemble(path: PathBuf, guard: Arc<guard::Guard>, mut doc: Doc, publisher: Arc<dyn StatePublisher>, lanes: ConfigLanes) -> (Self, Vec<ConfigWarning>) {
        quota::make_keys_agree(&mut doc);
        let warnings = warnings_of(&doc);
        let raised = warnings.iter().map(|w| w.path.clone()).collect();
        let shared = Shared {
            path,
            guard,
            doc: ArcSwap::from_pointee(doc),
            keys: schema::registry(),
            publisher,
            writer: Mutex::new(raised),
            generation: AtomicU64::new(0),
            changed: tokio::sync::watch::channel(0).0,
            passes: tokio::sync::watch::channel(0).0,
            adoptions: Mutex::default(),
            next_adoption: AtomicU64::new(0),
            announcer: std::sync::OnceLock::new(),
            shown: std::sync::OnceLock::new(),
        };
        let current = shared.doc.load();
        for name in PUBLISHED_SUBTREES {
            if let Some(value) = current.get(*name) {
                shared.publish(name, Some(value));
            }
        }
        drop(current);
        let config = Self { shared: Arc::new(shared), lanes, origin: crate::tool_modules::Origin::Loaded };
        (config, warnings)
    }

    /// A handle over the same document whose writers adopt it as `origin`. A replay harness that hands Node's recorded literal
    /// config in states [`Origin::Given`](crate::tool_modules::Origin::Given) here.
    pub fn with_origin(mut self, origin: crate::tool_modules::Origin) -> Self {
        self.origin = origin;
        self
    }

    pub fn origin(&self) -> crate::tool_modules::Origin {
        self.origin
    }

    /// Ticks after every installed document (write or external reload), for services that
    /// derive a view from the config and push it when it changes.
    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.shared.changed.subscribe()
    }

    /// Ticks after every reload pass of the file watch ([`ConfigWatcher`]), including one that installed nothing because the
    /// file did not parse (a write still in progress): the signal that the watch has taken in what the file holds now.
    pub fn watch_passes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.shared.passes.subscribe()
    }

    /// `hook` runs inside every adoption of a document (a write or an external reload), once for each adopted document, in the
    /// serialized order the documents are installed, after the document is the current one and before the write that caused it
    /// is acknowledged: Node's `adoptFullConfig` runs its dependents synchronously the same way. The hook must not write the
    /// config. It lasts until the guard is dropped.
    pub fn on_adoption(&self, hook: impl Fn() + Send + Sync + 'static) -> AdoptionGuard {
        let id = self.shared.next_adoption.fetch_add(1, Ordering::Relaxed);
        lock(&self.shared.adoptions).push((id, Arc::new(hook)));
        AdoptionGuard { shared: Arc::downgrade(&self.shared), id }
    }

    /// A change that is not in the document (a stored secret changed: [`SecretChanges`]) ticks
    /// [`Config::changes`] like an installed document does, so the services that follow the
    /// config have one signal to follow.
    pub(crate) fn announce_change(&self) {
        // Node's agent-settings watch fingerprinted the secret change tokens too (agent-settings-watch.ts:19).
        self.shared.settings_changed("agent");
        let generation = self.shared.generation.fetch_add(1, Ordering::Release) + 1;
        self.shared.changed.send_replace(generation);
    }

    /// What the user keeps outside the document changed (a bot's identity, a routine, a skill's file): every client is told as of
    /// a setting saved, and reads again what it shows.
    pub fn announce_kept_elsewhere(&self) {
        self.shared.settings_changed("agent");
    }

    /// Binds the app feed: from now on the settings-changed scopes Node's desktop service announced are published as
    /// `ui/settings/changed` (see [`Shared::install_announced`]), and [`Config::announce`] reaches every client. A second
    /// binding is ignored.
    pub fn announce_to(&self, announcer: Announcer) {
        let _ = self.shared.announcer.set(announcer);
    }

    /// Binds what a settings call awaits before it answers: Node announced a settings change to its sessions synchronously inside
    /// the write, so the session's update reached the client before the call's answer. A second binding is ignored.
    pub fn shown_by(&self, shown: Shown) {
        let _ = self.shared.shown.set(shown);
    }

    /// Resolves once the threads have shown every settings change announced so far; at once before [`Config::shown_by`]. The error
    /// names a thread that did not show it in time.
    pub async fn shown(&self) -> Result<(), String> {
        match self.shared.shown.get() {
            Some(shown) => shown().await,
            None => Ok(()),
        }
    }

    /// One app-feed announcement (`ui/settings/changed`, `ui/providerModels/changed`); nothing before [`Config::announce_to`].
    pub fn announce(&self, method: &'static str, params: Value) {
        self.shared.announce(method, params);
    }

    /// Counts the documents installed so far; the `revision` of a write reply.
    pub fn revision(&self) -> u64 {
        self.shared.generation.load(Ordering::Acquire)
    }

    /// The config file this handle reads and writes.
    pub fn path(&self) -> &Path {
        &self.shared.path
    }

    /// The whole document, secrets included.
    pub fn full(&self) -> Arc<Doc> {
        self.shared.doc.load_full()
    }

    /// The agent config: the `agent` section of the file, which holds the flat config the
    /// settings code of Node reads and writes (`providers`, `modules`, `recap`, `profile`,
    /// `compaction`, `autoClear`, `worktree`, …). Empty when the file has none.
    pub fn agent(&self) -> Doc {
        self.shared.doc.load().get(AGENT_SECTION).and_then(Value::as_object).cloned().unwrap_or_default()
    }

    /// The agent section as `loadConfig` reads it before it merges anything onto it:
    /// `canonicalizeAgentStorage` against the openai-oauth catalog saved beside the file
    /// (retired local providers and fields dropped, incomplete or superseded routes migrated,
    /// `providers` and `webSearchRoute` always present, …). The catalog is read as a lane job.
    pub async fn loaded_agent(&self) -> Result<Doc, ConfigError> {
        #[cfg(feature = "count-work")]
        crate::work::agent_rebuilt();
        let agent = self.agent();
        let dir = self.shared.path.parent().map(Path::to_path_buf).unwrap_or_default();
        let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        on_lane(self.lanes.read, move |_lane| {
            let catalog = storage::saved_catalog(&dir).unwrap_or_default();
            storage::canonical_agent_storage(&agent, &catalog, now_ms)
        })
        .await
    }

    /// `readSection('agent').instructionFiles`: the stored setting as written (`None` when the
    /// file has none); the caller normalises it, as Node does.
    pub fn stored_instruction_files(&self) -> Option<Value> {
        self.shared.doc.load().get(AGENT_SECTION)?.get("instructionFiles").cloned()
    }

    /// Edits the agent config under the same transaction as every other writer; every other
    /// section and key of the file stays. A section that did not exist is not created for an
    /// edit that leaves it empty.
    pub async fn update_agent(&self, change: impl FnOnce(&mut Doc) -> Result<(), ConfigError> + Send + 'static) -> Result<Applied, ConfigError> {
        self.update(move |doc| {
            let existing = doc.get(AGENT_SECTION).and_then(Value::as_object).cloned();
            let mut agent = existing.clone().unwrap_or_default();
            change(&mut agent)?;
            if existing.is_some() || !agent.is_empty() {
                doc.insert(AGENT_SECTION.into(), Value::Object(agent));
            }
            Ok(())
        })
        .await
    }

    /// `saveConfigAndAdopt`'s write: the stored form of `after` against that of `before`
    /// (what this writer started from), applied to the agent section in one transaction, so a
    /// field another writer changed meanwhile survives. `lead_fill` is a conditional Lead fill:
    /// its `default`/`presets` changes are skipped while a Lead route is already stored.
    /// Nothing is written when nothing differs.
    pub async fn save_agent_config(&self, before: &Doc, after: &Doc, lead_fill: bool) -> Result<Applied, ConfigError> {
        let mut changes = patch::create_config_patch(before, after);
        if lead_fill {
            changes = patch::guard_lead_fill(changes);
        }
        self.save_agent_patch(patch::with_seeds(after, changes)).await
    }

    /// Applies `changes` to the agent section (`saveConfigPatchAsync`); an empty patch writes
    /// nothing.
    pub async fn save_agent_patch(&self, changes: Vec<patch::ConfigChange>) -> Result<Applied, ConfigError> {
        if changes.is_empty() {
            return Ok(Applied::default());
        }
        self.update_agent(move |agent| {
            *agent = patch::apply_config_patch(agent, &changes);
            Ok(())
        })
        .await
    }

    /// `reloadFullConfig`: re-reads the file (a change another process made reaches the document
    /// and is published) and answers the agent config. Writes here are durable before they
    /// answer, so there is no pending edit to lay back on the reloaded document.
    pub async fn reload_full_config(&self) -> Result<Doc, ConfigError> {
        self.reload_read(false).await?;
        Ok(self.agent())
    }

    /// `confirmLeadFill(filled)`, the config half: re-reads the file and answers the Lead route
    /// it now holds when that differs from `filled` by provider and model (another process wrote
    /// one after the fill's re-read, so the fill's patch skipped it); `None` when the file's
    /// Lead route is `filled` itself or there is none. The caller replaces its Main route only
    /// while that still is `filled` (`adoptFillWinner`).
    pub async fn confirm_lead_fill(&self, filled: &Value) -> Result<Option<Value>, ConfigError> {
        let agent = self.reload_full_config().await?;
        let text = |route: &Value, key: &str| {
            mixdog_js::js_trim(&route.get(key).map(mixdog_js::value_to_string).filter(|_| !route[key].is_null()).unwrap_or_default()).to_owned()
        };
        let Some(winner) = patch::lead_route(&agent) else { return Ok(None) };
        if text(&winner, "model").is_empty() || (text(&winner, "provider") == text(filled, "provider") && text(&winner, "model") == text(filled, "model")) {
            return Ok(None);
        }
        Ok(Some(winner))
    }

    pub fn get(&self, path: &str) -> Option<Value> {
        get_in(&self.shared.doc.load(), &parts_of(path)).cloned()
    }

    pub fn desktop_settings(&self) -> DesktopSettings {
        desktop_settings(&self.shared.doc.load())
    }

    pub fn bot_handoff_limit(&self) -> i64 {
        desktop::bot_handoff_limit(&self.shared.doc.load())
    }

    pub fn bot_idle_precompute(&self) -> bool {
        bot_idle_precompute(&self.shared.doc.load())
    }

    pub fn session_retention(&self) -> Option<SessionRetention> {
        session_retention(&self.shared.doc.load())
    }

    pub fn session_auto_delete_checkpoints(&self) -> bool {
        session_auto_delete_checkpoints(&self.shared.doc.load())
    }

    pub fn activity_rail_pins(&self) -> Option<ActivityRailPins> {
        desktop::activity_rail_pins(self.shared.doc.load().get("desktop")?.get("activityRailPins"))
    }

    /// A present canonical key wins even when it normalizes to Preview.
    pub fn markdown_default_view(&self) -> Option<String> {
        self.get(mixdog_protocol::config::keys::DESKTOP_MARKDOWN_DEFAULT_VIEW).map(|value| schema::markdown_view(&value).to_owned())
    }

    /// Runs after profile files have been moved, both at boot and on late adoption.
    pub async fn adopt_legacy_markdown_view(&self, user_data: PathBuf) -> Result<(), ConfigError> {
        if self.markdown_default_view().is_none()
            && let Some(view) = on_lane(self.lanes.read, move |_| mixdog_workspace::editorcfg::legacy_markdown_view(&user_data)).await?
        {
            // Recheck under the writer lock in case Settings wrote a choice during the file read.
            let applied =
                self.write(mixdog_protocol::config::keys::DESKTOP_MARKDOWN_DEFAULT_VIEW, Value::from(view), ConfigWriteMode::InitializeIfMissing).await?;
            if applied.changed.contains(&"desktop") {
                // Refresh open editors and Settings after the canonical section is published.
                self.shared.settings_changed("desktop");
            }
        }
        Ok(())
    }

    /// Boot: Node's notification store, on its first load with no document, writes one stamped `migratedAt: now`
    /// (`notification-preferences.ts:228`). Without it nothing reads the stamp as anything but 0, and every
    /// paired phone app would start from bot chats only. Run once after `open`, like `separate_defaults`: the
    /// golden-tested `open` itself writes nothing. An existing subtree is left as it is, and the file is not rewritten.
    pub async fn stamp_notifications(&self, now_ms: i64) -> Result<Applied, ConfigError> {
        if get_in(&self.full(), &["notifications"]).is_some() {
            return Ok(Applied::default());
        }
        self.update(move |doc| {
            stamp_notifications_in(doc, now_ms);
            Ok(())
        })
        .await
    }

    /// `config/value/write`.
    pub async fn write(&self, path: &str, value: Value, mode: ConfigWriteMode) -> Result<Applied, ConfigError> {
        self.batch_write(&[ConfigEdit { path: path.to_owned(), value, mode }]).await
    }

    /// `config/batchWrite`: all edits validate and apply, or none does.
    pub async fn batch_write(&self, edits: &[ConfigEdit]) -> Result<Applied, ConfigError> {
        let shared = self.shared.clone();
        let edits = edits.to_vec();
        self.update(move |doc| {
            for edit in &edits {
                shared.apply_edit(doc, edit)?;
            }
            Ok(())
        })
        .await
    }

    /// `batch_write`, answering also the named top-level subtrees of the document it saved (those present), read
    /// inside the same locked update.
    ///
    /// Once saved, `ui/settings/changed` announces `announce` (the writer's own `notifySettingsChanged`), then `notifications`
    /// when an edit is in that subtree (Node's notification store announced every persisted change, notification-preferences.ts
    /// :236-242, written or not), each even when the document did not change; then the `agent` change of the install.
    pub async fn batch_write_saved(
        &self,
        edits: &[ConfigEdit],
        subtrees: &'static [&'static str],
        announce: Option<&'static str>,
    ) -> Result<(Applied, serde_json::Map<String, Value>), ConfigError> {
        let shared = self.shared.clone();
        let edits = edits.to_vec();
        let mut announced: Vec<&'static str> = announce.into_iter().collect();
        if edits.iter().any(|edit| parts_of(&edit.path).first() == Some(&"notifications")) {
            announced.push("notifications");
        }
        on_lane(self.lanes.write, move |lane| {
            let applying = shared.clone();
            shared.update_viewed(
                lane,
                &announced,
                false,
                move |doc| {
                    for edit in &edits {
                        applying.apply_edit(doc, edit)?;
                    }
                    Ok(())
                },
                |doc| subtrees.iter().filter_map(|name| doc.get(*name).map(|v| ((*name).to_owned(), v.clone()))).collect(),
            )
        })
        .await?
    }

    /// A typed in-process writer (catalog, accounts, …) edits the full document under the same
    /// transaction as the wire writes; `change` sees and keeps every key.
    pub async fn update(&self, change: impl FnOnce(&mut Doc) -> Result<(), ConfigError> + Send + 'static) -> Result<Applied, ConfigError> {
        let shared = self.shared.clone();
        on_lane(self.lanes.write, move |lane| shared.update_on(lane, change)).await?
    }

    /// Only the developer-option service may carry a confirmation to the writer, and only
    /// for this single setting. Generic transactions cannot carry that authority.
    async fn enable_confirmed_allow_all_actions(&self) -> Result<Applied, ConfigError> {
        let shared = self.shared.clone();
        let origin = self.origin;
        on_lane(self.lanes.write, move |lane| {
            shared
                .update_viewed(
                    lane,
                    &[],
                    true,
                    move |doc| {
                        if allow_all_actions_enabled(doc) {
                            return Ok(());
                        }
                        // `saveConfigAndAdopt`'s `seedChanges`: the first write seeds the adopted `builtins` where the stored section lacks it.
                        let agent = doc.get(AGENT_SECTION).and_then(Value::as_object).cloned().unwrap_or_default();
                        let seed = (!agent.contains_key("builtins")).then(|| crate::tool_modules::adopt(&agent, origin).swap_remove("builtins")).flatten();
                        set_in(doc, ALLOW_ALL_ACTIONS, Value::Bool(true));
                        if let Some(seed) = seed {
                            set_in(doc, &[AGENT_SECTION, "builtins"], seed);
                        }
                        Ok(())
                    },
                    |_| (),
                )
                .map(|(applied, ())| applied)
        })
        .await?
    }

    /// Republishes an external edit of the file (called by the file watcher). Our own writes
    /// reload to an identical document and publish nothing. An invalid file keeps the current
    /// document and is reported.
    pub async fn reload(&self) -> Result<Applied, ConfigError> {
        self.reload_read(true).await
    }

    /// [`Config::reload`]; `in_pass` is a read of the change notification pass (the watch), where a file that does not
    /// parse is a write in progress. An explicit reload (`reload_full_config`) is a plain read, which keeps a damaged file
    /// aside and restores the last backup. A lost file in an initialized dir is restored in both.
    async fn reload_read(&self, in_pass: bool) -> Result<Applied, ConfigError> {
        loop {
            let seen = self.shared.generation.load(Ordering::Acquire);
            let next = self.shared.guard.read(self.lanes, in_pass).await?;
            let shared = self.shared.clone();
            let installed = on_lane(self.lanes.write, move |_| shared.install_read(seen, next)).await?;
            // A write landed between the read and the install: read again.
            if let Some(applied) = installed {
                return Ok(applied);
            }
        }
    }
}
const ALLOW_ALL_ACTIONS: &[&str] = &["agent", "developer", "allowAllActions"];

fn require_allow_all_actions_confirmation(was_enabled: bool, next: &Doc, confirmed: bool) -> Result<(), ConfigError> {
    if !was_enabled && !confirmed && allow_all_actions_enabled(next) {
        return Err(ConfigError::Rejected(CoreError::DomainError {
            domain: "config".into(),
            code: Some("RISK_CONFIRMATION_REQUIRED".into()),
            message: Some("Confirm the risk in the desktop app before turning on Allow all actions.".into()),
            detail: None,
        }));
    }
    Ok(())
}

fn allow_all_actions_enabled(doc: &Doc) -> bool {
    get_in(doc, ALLOW_ALL_ACTIONS) == Some(&Value::Bool(true))
}

impl Shared {
    fn update_on(&self, lane: &InLane<DurabilityIo>, change: impl FnOnce(&mut Doc) -> Result<(), ConfigError>) -> Result<Applied, ConfigError> {
        self.update_viewed(lane, &[], false, change, |_| ()).map(|(applied, ())| applied)
    }

    /// `update_on`, plus `view` of the document the update left, taken under the same writer lock: Node's
    /// `updateConfigAsync` returned the saved config from the locked update itself.
    fn update_viewed<T>(
        &self,
        lane: &InLane<DurabilityIo>,
        announced: &[&'static str],
        confirmed: bool,
        change: impl FnOnce(&mut Doc) -> Result<(), ConfigError>,
        view: impl FnOnce(&Doc) -> T,
    ) -> Result<(Applied, T), ConfigError> {
        let mut raised = lock(&self.writer);
        let current = self.doc.load_full();
        // `updateConfig`: under the file's lock, from what `readAllForRmW` settles on (the file itself while it is intact, so
        // an edit the watch has not delivered yet is kept), the edit is applied and the canonical result written between its
        // snapshots.
        let written = self.guard.locked(lane, |baseline| {
            let mut next = baseline.doc;
            let was_enabled = allow_all_actions_enabled(&next);
            let fresh = next.is_empty();
            change(&mut next)?;
            // A file created by this code is born separated: the first write into an empty config stamps the current version.
            if fresh && !next.contains_key(separation::DEFAULTS_VERSION_KEY) {
                next.insert(separation::DEFAULTS_VERSION_KEY.into(), Value::from(separation::DEFAULTS_VERSION_INT));
            }
            // `writeAll`: a save writes the canonical document, whatever the edit put back.
            let next = canonical::canonicalize(next);
            require_allow_all_actions_confirmation(was_enabled, &next, confirmed)?;
            // Node writes (and snapshots) even when the edit changed nothing.
            self.guard.write(lane, &next, "post-config-write")?;
            Ok(Some(next))
        })?;
        match written {
            // The view is of the document that was written, taken while the writer lock is still held.
            Some(next) if next != *current => {
                let seen = view(&next);
                Ok((self.install_announced(&mut raised, &current, next, announced), seen))
            }
            Some(next) => {
                // Written, unchanged: Node's announcements followed the write, not the change.
                for scope in announced {
                    self.settings_changed(scope);
                }
                Ok((Applied::default(), view(&next)))
            }
            None => Ok((Applied::default(), view(&current))),
        }
    }

    /// `None` when a document was installed since `seen`, so `next` may be stale.
    fn install_read(&self, seen: u64, mut next: Doc) -> Option<Applied> {
        // What the file holds is compared as it will be held: the quota keys agreeing.
        quota::make_keys_agree(&mut next);
        let mut raised = lock(&self.writer);
        if self.generation.load(Ordering::Acquire) != seen {
            return None;
        }
        let current = self.doc.load_full();
        if next == *current {
            return Some(Applied::default());
        }
        Some(self.install(&mut raised, &current, next))
    }

    fn install(&self, raised: &mut BTreeSet<String>, current: &Doc, next: Doc) -> Applied {
        self.install_announced(raised, current, next, &[])
    }

    /// `install`, then Node's settings-changed announcements of the change, after its sections: `announced` (the
    /// writer's own, [`Config::batch_write_saved`]), then `agent` when anything outside [`NOT_AGENT_KEYS`] changed (the
    /// agent-settings watch's pass, which ran after the write, agent-settings-watch.ts:21-25), then `notifications` when that
    /// subtree changed and the writer did not announce it (a pairing removed, the defaults written).
    fn install_announced(&self, raised: &mut BTreeSet<String>, current: &Doc, next: Doc, announced: &[&'static str]) -> Applied {
        let agent = current.keys().chain(next.keys()).any(|key| !NOT_AGENT_KEYS.contains(&key.as_str()) && current.get(key) != next.get(key));
        let notifications = current.get("notifications") != next.get("notifications") && !announced.contains(&"notifications");
        let applied = self.install_document(raised, current, next);
        for scope in announced {
            self.settings_changed(scope);
        }
        if agent {
            self.settings_changed("agent");
        }
        if notifications {
            self.settings_changed("notifications");
        }
        applied
    }

    fn announce(&self, method: &'static str, params: Value) {
        if let Some(announcer) = self.announcer.get() {
            announcer(method, params);
        }
    }

    fn settings_changed(&self, scope: &str) {
        self.announce(SETTINGS_CHANGED, serde_json::json!({ "scope": scope }));
    }

    fn install_document(&self, raised: &mut BTreeSet<String>, current: &Doc, mut next: Doc) -> Applied {
        quota::make_keys_agree(&mut next);
        let warnings = warnings_of(&next);
        let now: BTreeSet<String> = warnings.iter().map(|w| w.path.clone()).collect();
        let fresh = warnings.into_iter().filter(|w| !raised.contains(&w.path)).collect();
        *raised = now;
        let changed: Vec<&'static str> = PUBLISHED_SUBTREES.iter().copied().filter(|name| current.get(*name) != next.get(*name)).collect();
        // A change of what clients are not told is no change of theirs.
        let told = |doc: &Doc, name: &str| doc.get(name).map(|value| client_view(name, value));
        for name in changed.iter().filter(|name| told(current, name) != told(&next, name)) {
            self.publish(name, next.get(*name));
        }
        self.doc.store(Arc::new(next));
        // Called outside the registry's lock, so a hook's guard can drop meanwhile; the writer lock the caller holds keeps
        // every document's hooks before the next install.
        let hooks: Vec<Adoption> = lock(&self.adoptions).iter().map(|(_, hook)| hook.clone()).collect();
        for hook in hooks {
            hook();
        }
        let generation = self.generation.fetch_add(1, Ordering::Release) + 1;
        self.changed.send_replace(generation);
        Applied { changed, warnings: fresh }
    }

    fn publish(&self, subtree: &str, value: Option<&Value>) {
        let change = value.map_or(SectionChange::Removed, |value| change_of(&client_view(subtree, value)));
        self.publisher.publish(SectionName::Config, Some(subtree.to_owned()), change);
    }

    fn apply_edit(&self, doc: &mut Doc, edit: &ConfigEdit) -> Result<(), ConfigError> {
        let path = edit.path.as_str();
        let invalid = |expected: String| ConfigError::InvalidParams { path: path.to_owned(), expected };
        let key = schema::lookup(&self.keys, path).ok_or_else(|| invalid("a known config key".into()))?;
        // Node's store, on its first load with no file, writes the document with `migratedAt: now`
        // (`notification-preferences.ts:228`): devices paired before it keep the plain default, later ones
        // start from bot chats. The first write into an unwritten subtree is that load.
        if parts_of(path).first() == Some(&"notifications")
            && path != "notifications"
            && path != "notifications.migratedAt"
            && get_in(doc, &["notifications"]).is_none()
        {
            set_in(doc, &["notifications", "migratedAt"], Value::from(epoch_ms()));
        }
        // The settings-store writers copy the sections they touch before they store or drop a value (`{ ...record(current.desktop) }`,
        // `next.agent = agent`): a value that equals its default, or a section that held something else, still leaves an object.
        if schema::SETTING_UPDATE_PATHS.contains(&path) || schema::DESKTOP_WRITER_PATHS.contains(&path) {
            if path.starts_with("desktop.") {
                ensure_section(doc, "desktop");
            }
            if schema::SETTING_UPDATE_PATHS.contains(&path) {
                ensure_section(doc, "agent");
            }
        }
        let wants = |kind: schema::Kind| std::mem::discriminant(&kind) == std::mem::discriminant(&key.kind);
        let parts = parts_of(path);
        if matches!(edit.mode, ConfigWriteMode::MergePatch | ConfigWriteMode::MergePatchBots) {
            if !wants(schema::Kind::NotificationDevice) {
                return Err(invalid("a notifications.devices.<id> path".into()));
            }
            let merged = notifications::merge_device(get_in(doc, &parts), &edit.value, edit.mode == ConfigWriteMode::MergePatchBots).map_err(invalid)?;
            set_in(doc, &parts, merged);
            return Ok(());
        }
        if edit.mode == ConfigWriteMode::SetConversation {
            if !wants(schema::Kind::NotificationOverrides) {
                return Err(invalid("the notifications.overrides path".into()));
            }
            let now = epoch_ms();
            let next = notifications::set_conversation(get_in(doc, &parts), &edit.value, now).map_err(invalid)?;
            set_in(doc, &parts, next);
            return Ok(());
        }
        let remove = edit.value.is_null() && matches!(key.kind, schema::Kind::Any);
        if !remove && !schema::accepts(key.kind, &edit.value) {
            return Err(invalid(match key.kind {
                schema::Kind::CookieAutoImport => schema::cookie_auto_import_error(&edit.value).into(),
                kind => schema::expected(kind),
            }));
        }
        if matches!(key.kind, schema::Kind::Pins) {
            return write_pins(doc, &edit.value, edit.mode, path);
        }
        if matches!(key.kind, schema::Kind::MarkdownView) {
            if edit.mode != ConfigWriteMode::InitializeIfMissing || get_in(doc, &parts).is_none() {
                set_in(doc, &parts, Value::from(schema::markdown_view(&edit.value)));
            }
            return Ok(());
        }
        if matches!(key.kind, schema::Kind::CookieAutoImport) {
            let stored = schema::cookie_auto_import(&edit.value).expect("accepted by the schema");
            set_in(doc, &parts, stored);
            return Ok(());
        }
        if let Some(stored) = schema::stored_notifications(key.kind, &edit.value) {
            set_in(doc, &parts, stored);
            return Ok(());
        }
        if matches!(key.kind, schema::Kind::BrowserPermissions) {
            let stored = browser_permissions::storable(&edit.value, get_in(doc, &parts))
                .map_err(|max| invalid(format!("Site permissions hold at most {max} exceptions. Remove some sites first.")))?;
            match stored {
                Some(stored) => set_in(doc, &parts, stored),
                None => remove_in(doc, &parts),
            }
            return Ok(());
        }
        if edit.mode == ConfigWriteMode::InitializeIfMissing && get_in(doc, &parts).is_some() {
            return Ok(());
        }
        if matches!(key.kind, schema::Kind::Highest) && get_in(doc, &parts).and_then(schema::version) >= schema::version(&edit.value) {
            return Ok(());
        }
        // A control that is already on predates its install marker: keep that fact before the
        // control can be turned off, so off never turns back into Install.
        if let ["desktop", control @ ("computerControl" | "browserControl")] = parts[..] {
            let marker = control.replace("Control", "Installed");
            let installed = get_in(doc, &["desktop", &marker]) == Some(&Value::Bool(true)) || get_in(doc, &["desktop", control]) == Some(&Value::Bool(true));
            if installed {
                set_in(doc, &["desktop", &marker], Value::Bool(true));
            }
        }
        if path == "agent.compaction.auto" {
            retire_legacy_compaction(doc);
        }
        if remove || key.default.as_ref() == Some(&edit.value) {
            remove_in(doc, &parts);
        } else {
            set_in(doc, &parts, edit.value.clone());
        }
        if path == "quotaAutoResume" {
            quota::mirror_key_into_legacy(doc);
        }
        Ok(())
    }
}
/// `Date.now()`: milliseconds from the epoch, negative for a clock set before it.
fn epoch_ms() -> i64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(since) => since.as_millis() as i64,
        Err(before) => -(before.duration().as_millis() as i64),
    }
}
/// `desktop.activityRailPins`: the revision is assigned inside the write transaction; the default list is never stored, the
/// revision alone keeps ordering.
fn write_pins(doc: &mut Doc, value: &Value, mode: ConfigWriteMode, path: &str) -> Result<(), ConfigError> {
    let pins = schema::normalize_pins(value).expect("accepted by the key schema");
    let previous = desktop::activity_rail_pins(get_in(doc, &["desktop", "activityRailPins"]));
    if mode == ConfigWriteMode::InitializeIfMissing && previous.is_some() {
        return Ok(());
    }
    let revision = previous.map_or(0, |p| p.revision) + 1;
    if revision > (1 << 53) - 1 {
        return Err(ConfigError::InvalidParams { path: path.to_owned(), expected: "Activity rail pin revision is exhausted.".into() });
    }
    let is_default = pins == schema::DEFAULT_ACTIVITY_RAIL_PINS;
    let stored = if is_default { serde_json::json!({ "revision": revision }) } else { serde_json::json!({ "pins": pins, "revision": revision }) };
    set_in(doc, &["desktop", "activityRailPins"], stored);
    Ok(())
}
