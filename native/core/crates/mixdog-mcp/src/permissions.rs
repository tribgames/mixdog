//! Connector policy: which connected MCP servers an agent or a project may use, and how each
//! tool runs — `auto`, `needs_approval` or `disabled`. Every installed connector is on by
//! default for every agent and project; a policy only switches some off:
//!
//! * `agents/<id>/agent.json` (`bots/<id>/` for a store bot; Mixy — runtime id `lead` — in her
//!   identity folder): `connectors: { off: [serverId…], tools?: { [serverId]: { [tool]: permission } } }`
//! * `<data>/project-connectors.json`: `{ projects: { [projectRoot]: { off: [serverId…] } } }`
//!
//! A tool without an override is `auto`, except a catalog connector's high-risk tools, which ask.
//! A legacy agent list (an array: only its enabled entries were mounted) is enforced as written.
//! A policy that exists but cannot be read mounts nothing. A policy reached through a link is
//! read where it is, never repaired there, and through the merges recorded for it
//! (`crate::connector_merges`), since it may still name a server merged into another; while that
//! record exists but does not read, such a policy (an agent's, a project's) mounts nothing. Any
//! other policy was rewritten by the migration and is read as it is, record or no record. The
//! policies are read into a snapshot at start (`reload`) and stat-checked again at each turn start
//! and before each connector call (`refresh`, Node `cachedRead`), so the permission checks
//! themselves are memory reads.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use arc_swap::ArcSwap;
use mixdog_js::js_trim;
use mixdog_protocol::ThreadId;
use mixdog_rt::DurabilityIo;
use mixdog_rt::InLane;
use mixdog_rt::InteractiveIo;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
use mixdog_statefile::WriteLane;
use serde_json::Map;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::connector_merges;
use crate::connector_merges::Merges;
use crate::connectors;
use crate::hook_bus::config::stamp;
use crate::scopes::within_projects;

pub const PROJECT_CONNECTORS_FILE: &str = "project-connectors.json";
/// The self plugin surfaces mixdog's own built-in tools through an MCP prefix; they are not
/// connectors.
pub const SELF_MCP_SERVER: &str = "plugin_mixdog_mixdog";
/// Mixy's runtime agent id.
pub const MIXY_AGENT_ID: &str = "lead";
const MIXY_BOT_ID: &str = "mixy";

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Permission {
    Auto,
    NeedsApproval,
    Disabled,
}

impl Permission {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "auto" => Some(Self::Auto),
            "needs_approval" => Some(Self::NeedsApproval),
            "disabled" => Some(Self::Disabled),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::NeedsApproval => "needs_approval",
            Self::Disabled => "disabled",
        }
    }
}

type ToolOverrides = BTreeMap<String, BTreeMap<String, Permission>>;

#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Policy {
    /// A legacy list's enabled entries: only these mount.
    pub allow: Option<BTreeSet<String>>,
    pub off: BTreeSet<String>,
    pub tools: ToolOverrides,
}

/// What a policy file holds.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub enum Loaded {
    /// No file or no field: every connector is on.
    #[default]
    Absent,
    Policy(Policy),
    /// A policy that cannot be trusted mounts nothing.
    DenyAll,
}

fn clean(value: &Value) -> String {
    value.as_str().map_or_else(String::new, |s| js_trim(s).to_owned())
}

fn unique_ids(list: Option<&Value>) -> BTreeSet<String> {
    list.and_then(Value::as_array).into_iter().flatten().map(clean).filter(|s| !s.is_empty()).collect()
}

fn tool_overrides(value: Option<&Value>) -> ToolOverrides {
    let mut out = ToolOverrides::new();
    for (server, tools) in value.and_then(Value::as_object).into_iter().flatten() {
        let own: BTreeMap<String, Permission> = tools
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(tool, permission)| {
                let tool = js_trim(tool);
                let parsed = (tool.to_owned(), Permission::parse(permission.as_str()?)?);
                (!tool.is_empty()).then_some(parsed)
            })
            .collect();
        if !js_trim(server).is_empty() && !own.is_empty() {
            out.insert(js_trim(server).to_owned(), own);
        }
    }
    out
}

/// A stored `connectors` field → a policy; `Ok(None)` when absent. A legacy list parses with
/// `allow` set. Any other shape is an error.
pub fn parse_connector_policy(value: Option<&Value>) -> Result<Option<Policy>, String> {
    let Some(value) = value.filter(|v| !v.is_null()) else { return Ok(None) };
    if let Some(list) = value.as_array() {
        let mut allow = BTreeSet::new();
        let mut tools = ToolOverrides::new();
        for item in list {
            let id = item.get("id").map(clean).unwrap_or_default();
            if id.is_empty() {
                continue;
            }
            if item.get("enabled") == Some(&Value::Bool(true)) {
                allow.insert(id.clone());
            }
            let wrapped = Value::Object(Map::from_iter([(id.clone(), item.get("tools").cloned().unwrap_or(Value::Null))]));
            if let Some(own) = tool_overrides(Some(&wrapped)).remove(&id) {
                tools.entry(id).or_default().extend(own);
            }
        }
        return Ok(Some(Policy { allow: Some(allow), off: BTreeSet::new(), tools }));
    }
    let Some(map) = value.as_object().filter(|m| m.keys().all(|k| k == "off" || k == "tools")) else {
        return Err("connectors must be { off: [connector id…], tools? }".to_owned());
    };
    if map.get("off").is_some_and(|v| !v.is_null() && !v.is_array()) {
        return Err("connectors.off must be a list".to_owned());
    }
    if map.get("tools").is_some_and(|v| !v.is_null() && !v.is_object()) {
        return Err("connectors.tools must be an object".to_owned());
    }
    Ok(Some(Policy { allow: None, off: unique_ids(map.get("off")), tools: tool_overrides(map.get("tools")) }))
}

impl Policy {
    /// Whether connector `server` is on under this policy.
    pub fn enabled(&self, server: &str) -> bool {
        if self.allow.as_ref().is_some_and(|allow| !allow.contains(server)) {
            return false;
        }
        !self.off.contains(server)
    }

    /// The entries for `tool` under connector `group` or any of its accounts, topmost first:
    /// the connector's own, then the lowest-numbered account.
    pub fn entries(&self, group: &str, tool: &str) -> Vec<Permission> {
        let account_number =
            |id: &str| -> u64 { id.rsplit_once('-').filter(|(_, n)| n.bytes().all(|b| b.is_ascii_digit())).and_then(|(_, n)| n.parse().ok()).unwrap_or(0) };
        let mut found: Vec<(u64, Permission)> =
            self.tools.iter().filter(|(id, _)| connectors::group_id(id) == group).filter_map(|(id, own)| Some((account_number(id), *own.get(tool)?))).collect();
        found.sort_by_key(|(n, _)| *n);
        found.into_iter().map(|(_, p)| p).collect()
    }
}

/// `{ server, tool }` of an MCP tool name (Node `parseMcpToolName` for a name: a leading
/// `functions.` is dropped, then `/^mcp__(.+?)__(.+)$/`).
pub fn parse_mcp_tool_name(name: &str) -> Option<(String, String)> {
    crate::connector_accounts::split_mcp_tool_name(name.strip_prefix("functions.").unwrap_or(name))
}

/// The permission of `tool` on `server` under one agent's policy.
pub fn permission(loaded: &Loaded, server: &str, tool: &str, connector_of_server: Option<&str>) -> Permission {
    if server == SELF_MCP_SERVER {
        return Permission::Auto;
    }
    let policy = match loaded {
        Loaded::DenyAll => return Permission::Disabled,
        Loaded::Policy(policy) => Some(policy),
        Loaded::Absent => None,
    };
    if policy.is_some_and(|p| !p.enabled(server)) {
        return Permission::Disabled;
    }
    // An explicit entry of the tool's connector decides; otherwise a catalog connector's
    // high-risk tools ask and any other tool is auto.
    if let Some(own) = policy.and_then(|p| p.entries(&connectors::group_id(server), tool).first().copied()) {
        return own;
    }
    if connectors::tool_default_asks(connector_of_server, tool) { Permission::NeedsApproval } else { Permission::Auto }
}

/// One project's switched-off connectors in `project-connectors.json`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ProjectOff {
    pub root: String,
    pub off: BTreeSet<String>,
}

/// What `project-connectors.json` holds.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Projects {
    Absent,
    Roots(Vec<ProjectOff>),
    DenyAll,
}

/// A policy as read from its file: the file's stamp before the read (`Err` when it could not be
/// taken) and what the file held.
#[derive(Clone)]
struct Stamped<T> {
    path: PathBuf,
    stamp: Result<Option<String>, ()>,
    value: T,
}

impl<T> Stamped<T> {
    /// The file at `path` read now, stamped before the read: a save meanwhile moves the stamp.
    fn of(lane: &InLane<MaintenanceIo>, path: PathBuf, read: impl FnOnce(&InLane<MaintenanceIo>, &Path) -> T) -> Self {
        let stamp = stamp(&path);
        let value = read(lane, &path);
        Self { path, stamp, value }
    }
}

/// Node `cachedRead(path, read)`: `None` while `path` is the file `previous` was read from and
/// still has the stamp it had then, else the file read again. A stamp that could not be taken is
/// never reused.
fn reread<T>(
    lane: &InLane<MaintenanceIo>,
    path: PathBuf,
    previous: Option<&Stamped<T>>,
    read: impl FnOnce(&InLane<MaintenanceIo>, &Path) -> T,
) -> Option<Stamped<T>> {
    let current = previous.is_some_and(|previous| previous.path == path && previous.stamp.is_ok() && previous.stamp == stamp(&path));
    (!current).then(|| Stamped::of(lane, path, read))
}

/// A policy file as read, and whether it was reached through a link below the data dir ([`read_in_place`]).
#[derive(Clone, Default)]
struct PolicyRead<T> {
    policy: T,
    linked: bool,
}

#[derive(Clone, Default)]
struct Snapshot {
    agents: HashMap<String, Stamped<PolicyRead<Loaded>>>,
    /// `None` until the project policy is first read: no policy.
    projects: Option<Stamped<PolicyRead<Projects>>>,
    /// The recorded connector merges a policy reached through a link is read through; `None` until one is read: none.
    merges: Option<Stamped<Merges>>,
}

impl Snapshot {
    /// `policy` as its file is read: one reached through a link through the recorded merges, `None` while the record
    /// does not read; any other as it is.
    fn merged(&self, policy: Policy, linked: bool) -> Option<Policy> {
        match &self.merges {
            Some(read) if linked => read.value.policy(policy),
            _ => Some(policy),
        }
    }
}

/// The merge record read when a policy reached through a link needs it (`linked`): `None` while `previous` still holds
/// it unchanged, as [`reread`], except that a record that did not read is read again. The warning is given once each
/// time it stops reading, not at every read.
fn reread_merges(lane: &InLane<MaintenanceIo>, data_dir: &Path, previous: Option<&Stamped<Merges>>, linked: bool) -> Option<Stamped<Merges>> {
    if !linked {
        return None;
    }
    let settled = previous.filter(|read| read.value != Merges::Unreadable);
    let next = reread(lane, data_dir.join(connector_merges::PENDING_FILE), settled, connector_merges::read_merges)?;
    if next.value == Merges::Unreadable && previous.is_none_or(|read| read.value != Merges::Unreadable) {
        tracing::warn!(path = %next.path.display(), "the connector merge record does not read; connector policies reached through a link fail closed until it does");
    }
    Some(next)
}

fn lone_policy(manifest: &Value) -> Result<Loaded, String> {
    Ok(match parse_connector_policy(manifest.get("connectors"))? {
        Some(policy) => Loaded::Policy(policy),
        None => Loaded::Absent,
    })
}

#[allow(clippy::disallowed_methods, reason = "runs as a lane job (InLane proof)")]
fn is_present<L: WriteLane>(_lane: &InLane<L>, path: &Path) -> bool {
    path.exists()
}

/// Node `readJson` over a policy file: no file (or a path through a file) is `absent`; a file
/// that cannot be read is `deny`; a damaged one (empty, NUL-filled, torn, or a shape `parse`
/// refuses) falls back to its last good copy `<file>.bak` and, without one, is `deny` — it never
/// fails open. One read `in_place` is only read ([`read_in_place`]).
fn read_policy_file<L: WriteLane, T>(lane: &InLane<L>, path: &Path, in_place: bool, parse: impl Fn(&Value) -> Result<T, String>, absent: T, deny: T) -> T {
    // With a good copy the damaged file is kept aside (`<file>.corrupt-<ms>`) and the copy
    // restored in its place, so the user's deny list survives. Without one the file stays
    // where it is (`keep_without_backup`): moving it would read as "no policy" (all on).
    let valid = |value: &Value| parse(value).map(drop).map_err(mixdog_statefile::Invalid::Damaged);
    let opts = mixdog_statefile::Opts { keep_without_backup: true, ..mixdog_statefile::Opts::default() };
    let read = if in_place { read_in_place(lane, path, &valid) } else { mixdog_statefile::read_json(lane, path, Some(&valid), &opts) };
    match read {
        Ok(Some(value)) => parse(&value).unwrap_or(deny),
        // Nothing there is `absent`; a damaged file left in place with no good copy denies.
        Ok(None) if is_present(lane, path) => {
            tracing::warn!(path = %path.display(), "connector policy is unreadable; denying all connectors");
            deny
        }
        Ok(None) => absent,
        Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => absent,
        Err(error) if error.raw_os_error().is_some_and(|c| c == 20 || c == 267) => absent,
        Err(_) => deny,
    }
}

/// A policy file of another tool's tree (a link on the way from the data dir, or the file itself), read where it is: a
/// damaged one is judged by its last good copy, which is not restored, so nothing there is renamed, written or locked.
fn read_in_place<L: WriteLane>(lane: &InLane<L>, path: &Path, valid: mixdog_statefile::Validate<'_>) -> std::io::Result<Option<Value>> {
    use mixdog_statefile::Peek;
    match mixdog_statefile::peek(lane, path, Some(valid))? {
        Peek::Value(value) => Ok(Some(value)),
        Peek::Damaged(_) => {
            let mut backup = path.as_os_str().to_owned();
            backup.push(".bak");
            match mixdog_statefile::peek(lane, Path::new(&backup), Some(valid)) {
                Ok(Peek::Value(value)) => Ok(Some(value)),
                _ => Ok(None),
            }
        }
        Peek::Absent | Peek::Unsupported => Ok(None),
    }
}

/// Whether `path` is reached through a link below `data_dir`: it is read [`read_in_place`].
fn in_place<L: WriteLane>(lane: &InLane<L>, data_dir: &Path, path: &Path) -> bool {
    mixdog_statefile::link_below(lane, data_dir, path).is_some()
}

fn read_agent_policy(lane: &InLane<MaintenanceIo>, data_dir: &Path, path: &Path) -> PolicyRead<Loaded> {
    let linked = in_place(lane, data_dir, path);
    PolicyRead { policy: read_policy_file(lane, path, linked, lone_policy, Loaded::Absent, Loaded::DenyAll), linked }
}

fn read_project_policy(lane: &InLane<MaintenanceIo>, data_dir: &Path, path: &Path) -> PolicyRead<Projects> {
    let linked = in_place(lane, data_dir, path);
    PolicyRead { policy: read_policy_file(lane, path, linked, projects_of, Projects::Absent, Projects::DenyAll), linked }
}

/// The `connectors` field of an `agent.json`, as the file holds it.
#[derive(Clone, PartialEq, Debug)]
pub enum RawPolicy {
    /// No file or no field: every connector is on.
    Absent,
    /// The field, which parses as a policy.
    Field(Value),
    /// A policy that cannot be trusted.
    DenyAll,
}

/// `readConnectorsFile(path)` with the stored field kept as written (the agent editor edits
/// it in JavaScript's key order): the same recovery as [`read_agent_policy`].
pub fn read_raw_policy<L: WriteLane>(lane: &InLane<L>, path: &Path) -> RawPolicy {
    let parse = |manifest: &Value| {
        let field = manifest.get("connectors").filter(|field| !field.is_null());
        parse_connector_policy(field)?;
        Ok(field.map_or(RawPolicy::Absent, |field| RawPolicy::Field(field.clone())))
    };
    read_policy_file(lane, path, false, parse, RawPolicy::Absent, RawPolicy::DenyAll)
}

fn projects_of(raw: &Value) -> Result<Projects, String> {
    let object = raw.as_object().ok_or("projects must be an object")?;
    let projects = match object.get("projects") {
        None | Some(Value::Null) => return Ok(Projects::Roots(Vec::new())),
        Some(Value::Object(map)) => map,
        Some(_) => return Err("projects must be an object".to_owned()),
    };
    let mut out = Vec::new();
    for (root, entry) in projects {
        let Some(entry) = entry.as_object() else { return Err(format!("project \"{root}\" must be {{ off: [connector id…] }}")) };
        if entry.get("off").is_some_and(|v| !v.is_null() && !v.is_array()) {
            return Err(format!("project \"{root}\" must be {{ off: [connector id…] }}"));
        }
        let off = unique_ids(entry.get("off"));
        if !js_trim(root).is_empty() && !off.is_empty() {
            out.push(ProjectOff { root: js_trim(root).to_owned(), off });
        }
    }
    Ok(Projects::Roots(out))
}

/// `readProjectConnectorsFile`: the project policy file.
pub fn read_projects<L: WriteLane>(lane: &InLane<L>, path: &Path) -> Projects {
    read_policy_file(lane, path, false, projects_of, Projects::Absent, Projects::DenyAll)
}

/// The folder of agent `id`'s definition. Mixy (`lead`) lives in her identity folder.
#[allow(clippy::disallowed_methods, reason = "runs as a maintenance-lane job (InLane proof)")]
fn agent_dir(data_dir: &Path, id: &str, store: &BotStore) -> PathBuf {
    if id == MIXY_AGENT_ID {
        return if store.active { data_dir.join("bots").join(MIXY_BOT_ID) } else { data_dir.join("agents").join("lead") };
    }
    let is_store_bot = store.active && id != MIXY_BOT_ID && !id.starts_with('.') && (data_dir.join("bots").join(id).exists() || store.bots.contains(id));
    if is_store_bot { data_dir.join("bots").join(id) } else { data_dir.join("agents").join(id) }
}

/// The `agent.json` that holds agent `id`'s connector policy.
fn agent_policy_path(data_dir: &Path, id: &str, store: &BotStore) -> PathBuf {
    agent_dir(data_dir, id, store).join("agent.json")
}

struct BotStore {
    active: bool,
    bots: BTreeSet<String>,
}

#[allow(clippy::disallowed_methods, reason = "runs as a maintenance-lane job (InLane proof)")]
fn bot_store(data_dir: &Path) -> BotStore {
    let manifest = std::fs::read_to_string(data_dir.join("bots").join("migration.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(|m| m.get("version") == Some(&Value::from(1)));
    BotStore { active: manifest.is_some(), bots: unique_ids(manifest.as_ref().and_then(|m| m.get("bots"))) }
}

fn valid_agent_id(id: &str) -> bool {
    let mut chars = id.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric()) && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Every policy file read now; the merge record only when a policy reached through a link needs it, `previous`'s read of
/// it kept while it is unchanged.
#[allow(clippy::disallowed_methods, reason = "runs as a maintenance-lane job (InLane proof)")]
fn load_snapshot(lane: &InLane<MaintenanceIo>, data_dir: &Path, previous: &Snapshot) -> Snapshot {
    let store = bot_store(data_dir);
    let mut ids: BTreeSet<String> = BTreeSet::from([MIXY_AGENT_ID.to_owned()]);
    for folder in ["agents", "bots"] {
        for entry in std::fs::read_dir(data_dir.join(folder)).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if valid_agent_id(&name) && name != MIXY_BOT_ID && name != "lead" {
                ids.insert(name);
            }
        }
    }
    let agents: HashMap<String, Stamped<PolicyRead<Loaded>>> = ids
        .into_iter()
        .map(|id| {
            let read = Stamped::of(lane, agent_policy_path(data_dir, &id, &store), |lane, path| read_agent_policy(lane, data_dir, path));
            (id, read)
        })
        .collect();
    let projects = Stamped::of(lane, data_dir.join(PROJECT_CONNECTORS_FILE), |lane, path| read_project_policy(lane, data_dir, path));
    let linked = projects.value.linked || agents.values().any(|read| read.value.linked);
    let merges = reread_merges(lane, data_dir, previous.merges.as_ref(), linked).or_else(|| previous.merges.clone().filter(|_| linked));
    Snapshot { agents, projects: Some(projects), merges }
}

/// Where connector policies are read from and saved to.
#[derive(Clone, Copy)]
pub struct PolicyIo {
    pub maintenance: MaintenanceIo,
    pub interactive: InteractiveIo,
    pub durability: DurabilityIo,
}

pub struct ConnectorPolicy {
    data_dir: PathBuf,
    io: PolicyIo,
    snapshot: ArcSwap<Snapshot>,
    /// Reads, as each call is judged, the catalog connector a configured server connects (`serverConnector`).
    servers: ArcSwap<Option<ServerConnector>>,
    /// Resolves a qualified tool name the model uses to its server and the server's own tool
    /// name (names cut with a hash suffix cannot be parsed back).
    resolver: ArcSwap<Option<Resolver>>,
    /// The project folders a thread runs in.
    thread_paths: ArcSwap<Option<ThreadPaths>>,
}

/// The catalog connector the configured server named connects, as the servers are now.
pub type ServerConnector = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Resolves a qualified tool name to its server and the server's own tool name.
pub type Resolver = Arc<dyn Fn(&str) -> Option<(String, String)> + Send + Sync>;

/// The project folders (the session's working directory and its workspace roots) of a thread.
pub type ThreadPaths = Arc<dyn Fn(&ThreadId) -> Vec<PathBuf> + Send + Sync>;

/// `sessionProjectPaths(session)`: where a session runs, its registered Project (a worktree
/// Lead's too) and its cwd (a delegated worker inside the project).
pub fn session_project_paths(session: &Map<String, Value>) -> Vec<PathBuf> {
    let project_path = |key: &str| session.get(key).and_then(|place| place.get("projectPath"));
    [project_path("desktopSession"), project_path("workspace"), session.get("cwd")]
        .into_iter()
        .flatten()
        .map(clean)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .collect()
}

impl ConnectorPolicy {
    pub fn new(data_dir: PathBuf, io: PolicyIo) -> Arc<Self> {
        Arc::new(Self {
            data_dir,
            io,
            snapshot: ArcSwap::from_pointee(Snapshot::default()),
            servers: ArcSwap::from_pointee(None),
            resolver: ArcSwap::from_pointee(None),
            thread_paths: ArcSwap::from_pointee(None),
        })
    }

    pub fn set_thread_paths(&self, paths: ThreadPaths) {
        self.thread_paths.store(Arc::new(Some(paths)));
    }

    /// The project folders `thread` runs in; none while no source is wired.
    pub fn paths_of(&self, thread: &ThreadId) -> Vec<PathBuf> {
        match &**self.thread_paths.load() {
            Some(paths) => paths(thread),
            None => Vec::new(),
        }
    }

    /// Re-reads every policy file: at start, and once a permission is saved here.
    pub async fn reload(&self) {
        let (data_dir, previous) = (self.data_dir.clone(), self.snapshot.load_full());
        let Ok(job) = self.io.maintenance.submit(&CancellationToken::new(), move |lane| load_snapshot(lane, &data_dir, &previous)) else {
            return;
        };
        if let Ok(snapshot) = job.await {
            self.snapshot.store(Arc::new(snapshot));
        }
    }

    /// Node `cachedRead` before the policies are judged: agent `agent`'s policy and the project
    /// policy are read again when their file changed since they were read, so a save from any
    /// process applies to the next call. With `tool`, the tool about to be called, they are read
    /// only for a connector tool, as Node reads them for an MCP name alone
    /// (`agentMcpToolPermission`, `projectMcpToolDisabled`).
    pub async fn refresh(&self, agent: &str, tool: Option<&str>) {
        if tool.is_some_and(|name| self.split(name).is_none_or(|(server, _)| server == SELF_MCP_SERVER)) {
            return;
        }
        let (data_dir, agent, current) = (self.data_dir.clone(), agent.to_owned(), self.snapshot.load_full());
        let Ok(job) = self.io.maintenance.submit(&CancellationToken::new(), move |lane| {
            let own = if valid_agent_id(&agent) {
                let path = agent_policy_path(&data_dir, &agent, &bot_store(&data_dir));
                reread(lane, path, current.agents.get(&agent), |lane, path| read_agent_policy(lane, &data_dir, path)).map(|read| (agent.clone(), read))
            } else {
                None
            };
            let projects =
                reread(lane, data_dir.join(PROJECT_CONNECTORS_FILE), current.projects.as_ref(), |lane, path| read_project_policy(lane, &data_dir, path));
            let own_linked = own.as_ref().map(|(_, read)| read.value.linked).or_else(|| current.agents.get(&agent).map(|read| read.value.linked));
            let projects_linked = projects.as_ref().or(current.projects.as_ref()).is_some_and(|read| read.value.linked);
            let merges = reread_merges(lane, &data_dir, current.merges.as_ref(), own_linked.unwrap_or(false) || projects_linked);
            (own, projects, merges)
        }) else {
            return;
        };
        let Ok((own, projects, merges)) = job.await else { return };
        if own.is_none() && projects.is_none() && merges.is_none() {
            return;
        }
        self.snapshot.rcu(|snapshot| {
            let mut next = Snapshot::clone(snapshot);
            if let Some((agent, read)) = &own {
                next.agents.insert(agent.clone(), read.clone());
            }
            if let Some(read) = &projects {
                next.projects = Some(read.clone());
            }
            if let Some(read) = &merges {
                next.merges = Some(read.clone());
            }
            next
        });
    }

    /// Where the catalog connector of a configured server is read from, live, so a server connected or changed after the policy
    /// was built is judged as it now is.
    pub fn set_server_connectors(&self, servers: ServerConnector) {
        self.servers.store(Arc::new(Some(servers)));
    }

    /// `serverConnector(name)`: the catalog connector configured server `server` connects.
    pub fn connector_of(&self, server: &str) -> Option<String> {
        (**self.servers.load()).as_ref().and_then(|servers| servers(server))
    }

    pub fn set_resolver(&self, resolver: Resolver) {
        self.resolver.store(Arc::new(Some(resolver)));
    }

    fn split(&self, name: &str) -> Option<(String, String)> {
        if let Some(resolve) = &**self.resolver.load()
            && let Some(found) = resolve(name)
        {
            return Some(found);
        }
        parse_mcp_tool_name(name)
    }

    /// The identity a remembered approval of the tool `name` is keyed by: the connector's id and
    /// the server's own tool name, so every account of a connector and a reconnect (which may cut
    /// the qualified name differently) read the same; a name that is no MCP tool is its own.
    pub fn identity(&self, name: &str) -> String {
        match self.split(name) {
            Some((server, tool)) => format!("mcp__{}__{tool}", connectors::group_id(&server)),
            None => name.to_owned(),
        }
    }

    /// The permission `agent` has for the MCP tool `name`; a name that is no MCP tool is `auto`.
    pub fn permission(&self, agent: &str, name: &str) -> Permission {
        let Some((server, tool)) = self.split(name) else { return Permission::Auto };
        let snapshot = self.snapshot.load();
        let read = if valid_agent_id(agent) { snapshot.agents.get(agent).map(|read| read.value.clone()).unwrap_or_default() } else { PolicyRead::default() };
        let loaded = match read.policy {
            Loaded::Policy(policy) => snapshot.merged(policy, read.linked).map_or(Loaded::DenyAll, Loaded::Policy),
            other => other,
        };
        permission(&loaded, &server, &tool, self.connector_of(&server).as_deref())
    }

    /// The model-visible refusal when `agent` may not use the tool, or `None`.
    pub fn agent_refusal(&self, agent: &str, name: &str) -> Option<String> {
        (self.permission(agent, name) == Permission::Disabled).then(|| format!("Error: tool \"{name}\" is not available to this agent."))
    }

    /// Whether the project the session runs in (any of `paths`) switched the tool's connector
    /// off, or its policy file cannot be read.
    pub fn project_disabled(&self, paths: &[PathBuf], name: &str) -> bool {
        let Some((server, _)) = self.split(name) else { return false };
        if server == SELF_MCP_SERVER || paths.is_empty() {
            return false;
        }
        let snapshot = self.snapshot.load();
        let Some(read) = snapshot.projects.as_ref().map(|read| &read.value) else { return false };
        match &read.policy {
            Projects::Absent => false,
            Projects::DenyAll => true,
            Projects::Roots(list) => list.iter().any(|p| {
                let policy = Policy { off: p.off.clone(), ..Policy::default() };
                let off = snapshot.merged(policy, read.linked).is_none_or(|policy| policy.off.contains(&server));
                off && paths.iter().any(|path| within_projects(path, std::slice::from_ref(&p.root)))
            }),
        }
    }

    /// The model-visible refusal when the project switched the tool's connector off.
    pub fn project_refusal(&self, paths: &[PathBuf], name: &str) -> Option<String> {
        self.project_disabled(paths, name).then(|| format!("Error: tool \"{name}\" is switched off in this project."))
    }

    /// Saves `permission` for the connector tool `name` under `agent`'s own policy, keeping every
    /// other key of its `agent.json`. False when it is no connector tool or the policy is a
    /// legacy list or could not be written.
    pub async fn write_permission(&self, agent: &str, name: &str, permission: Permission) -> bool {
        let Some((server, tool)) = self.split(name).filter(|(s, _)| s != SELF_MCP_SERVER) else { return false };
        if !valid_agent_id(agent) {
            return false;
        }
        let (data_dir, group, agent_id) = (self.data_dir.clone(), connectors::group_id(&server), agent.to_owned());
        let Ok(job) =
            self.io.durability.submit(&CancellationToken::new(), move |lane| write_agent_permission(lane, &data_dir, &agent_id, &group, &tool, permission))
        else {
            return false;
        };
        let saved = job.await.is_ok_and(|saved| saved);
        if saved {
            self.reload().await;
        }
        saved
    }
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job (InLane proof)")]
fn write_agent_permission(lane: &InLane<DurabilityIo>, data_dir: &Path, agent: &str, group: &str, tool: &str, permission: Permission) -> bool {
    let store = bot_store(data_dir);
    let path = agent_policy_path(data_dir, agent, &store);
    let mut manifest: Map<String, Value> = match std::fs::read_to_string(&path) {
        Ok(text) => match mixdog_statefile::parse_json_text(text.as_bytes()) {
            Ok(Value::Object(map)) => map,
            _ => return false,
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Map::new(),
        Err(_) => return false,
    };
    let connectors = manifest.entry("connectors").or_insert_with(|| Value::Object(Map::new()));
    let Some(connectors) = connectors.as_object_mut() else { return false };
    let tools = connectors.entry("tools").or_insert_with(|| Value::Object(Map::new()));
    let Some(tools) = tools.as_object_mut() else { return false };
    let own = tools.entry(group).or_insert_with(|| Value::Object(Map::new()));
    let Some(own) = own.as_object_mut() else { return false };
    own.insert(tool.to_owned(), Value::String(permission.name().to_owned()));
    // `writeJsonAtomicSync(file, manifest, { backup: true })`.
    let opts = mixdog_statefile::Opts { backup: true, ..mixdog_statefile::Opts::default() };
    mixdog_statefile::write_json(lane, &path, &Value::Object(manifest), &opts).is_ok()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn loaded(connectors: Value) -> Loaded {
        match parse_connector_policy(Some(&connectors)).unwrap() {
            Some(policy) => Loaded::Policy(policy),
            None => Loaded::Absent,
        }
    }

    #[test]
    fn defaults_overrides_and_switches() {
        assert_eq!(permission(&Loaded::Absent, "slack", "post", None), Permission::Auto);
        assert_eq!(permission(&Loaded::Absent, "gmail", "send_email", Some("gmail")), Permission::NeedsApproval);
        let policy = loaded(json!({"off": ["slack"], "tools": {"gmail": {"send_email": "auto", "read": "disabled"}}}));
        assert_eq!(permission(&policy, "slack", "post", None), Permission::Disabled);
        assert_eq!(permission(&policy, "gmail", "send_email", Some("gmail")), Permission::Auto);
        assert_eq!(permission(&policy, "gmail-2", "read", Some("gmail")), Permission::Disabled, "accounts share the connector's entry");
        assert_eq!(permission(&Loaded::DenyAll, "x", "y", None), Permission::Disabled);
        assert_eq!(permission(&Loaded::DenyAll, SELF_MCP_SERVER, "y", None), Permission::Auto);
    }

    #[test]
    fn a_legacy_list_mounts_only_its_enabled_entries() {
        let policy = loaded(json!([{"id": "a", "enabled": true, "tools": {"t": "needs_approval"}}, {"id": "b", "enabled": false}]));
        assert_eq!(permission(&policy, "a", "t", None), Permission::NeedsApproval);
        assert_eq!(permission(&policy, "b", "t", None), Permission::Disabled);
        assert_eq!(permission(&policy, "c", "t", None), Permission::Disabled);
    }

    /// `sessionProjectPaths`: the desktop session's project, the workspace's project and the cwd, in that order,
    /// trimmed; a value that is no string or is blank is left out, and duplicates are kept as Node keeps them.
    #[test]
    fn a_sessions_project_paths_are_its_desktop_project_its_workspace_project_and_its_cwd() {
        let paths = |session: Value| session_project_paths(session.as_object().unwrap());
        assert_eq!(
            paths(json!({"desktopSession": {"projectPath": " /p "}, "workspace": {"projectPath": "/w"}, "cwd": "/w/sub"})),
            vec![PathBuf::from("/p"), PathBuf::from("/w"), PathBuf::from("/w/sub")],
        );
        assert_eq!(paths(json!({"workspace": {"projectPath": "/w"}, "cwd": "/w"})), vec![PathBuf::from("/w"), PathBuf::from("/w")]);
        assert_eq!(paths(json!({"cwd": "/c"})), vec![PathBuf::from("/c")]);
        assert!(paths(json!({"desktopSession": "/p", "workspace": {"projectPath": 5}, "cwd": "  "})).is_empty());
        assert!(paths(json!({"desktopSession": {"projectPath": null}, "workspace": []})).is_empty());
        assert!(paths(json!({})).is_empty());
    }

    #[test]
    fn malformed_shapes_are_errors() {
        assert!(parse_connector_policy(Some(&json!({"nope": 1}))).is_err());
        assert!(parse_connector_policy(Some(&json!({"off": "x"}))).is_err());
        assert_eq!(parse_mcp_tool_name("mcp__a__b__c"), Some(("a".to_owned(), "b__c".to_owned())));
        assert_eq!(parse_mcp_tool_name("read"), None);
    }
}
