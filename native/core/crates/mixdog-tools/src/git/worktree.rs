//! The `worktree` tool's operations (`git-worktree-tool.mjs`). Agents never create unmanaged
//! worktrees: every operation drives a Mixdog-managed one.
//!
//! Lead mutations — enter, return, merge, remove (by session, branch or path), add (a branch worktree
//! the session does not move into) and the Lead's snapshot — run through [`SessionWorktrees`] so the
//! session runtime enforces its workspace guards and project resolution. Read-only `list`, `prune`,
//! and a delegated worker's snapshot use `mixdog-scm`'s [`Worktrees`]. A caller the session runtime
//! does not claim as the Lead is no Lead.

use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_protocol::JsonValue;
use mixdog_rt::MaintenanceIo;
use mixdog_scm::error::ScmFailure;
use mixdog_scm::exec::ExecOutput;
use mixdog_scm::git::Git;
use mixdog_scm::git::RunOptions;
use mixdog_scm::worktree::maintenance::CleanupOptions;
use mixdog_scm::worktree::maintenance::SessionSource;
use mixdog_scm::worktree::manager::Worktrees;
use mixdog_scm::worktree::texts::failure_json;
use serde_json::Map;
use serde_json::json;
use tokio_util::sync::CancellationToken;

type Object = Map<String, JsonValue>;

/// One transition of the session's own workspace; the Node host request, typed.
#[derive(Clone, Debug)]
pub enum SessionOp {
    /// Create or re-enter the managed worktree (`branch` names it; otherwise `name`).
    Enter { session_id: Option<String>, name: Option<String>, branch: Option<String>, create: bool, carry: Option<String>, confirm_large: bool, tx_id: String },
    /// Back to the project folder; the worktree stays retained.
    Return { session_id: Option<String>, tx_id: String },
    /// Merge into the worktree's merge target, then the cleanup auto-cleanup allows.
    Merge { session_id: Option<String>, tx_id: String },
    /// Remove the session's worktree (or, with `branch`, the one it owns on that branch).
    Remove { session_id: Option<String>, branch: Option<String>, force: bool, tx_id: String },
    /// Remove the managed worktree at `path` through the owning session's lane.
    RemovePath { path: String, force: bool },
    /// A managed branch worktree resolved against the session's Project; the session stays where it is.
    Add { branch: String, create: bool, start_point: Option<String>, confirm_large: bool, tx_id: String, repo_common_dir: Option<String> },
    /// The Lead's read-only snapshot resolved against the session's Project.
    Snapshot { commit: String, confirm_large: bool, tx_id: String, repo_common_dir: Option<String> },
}

/// The session runtime's workspace transitions (WP-SESSION). A result is the operation's own
/// object (`workspace`, `revision`, …); a refusal is a coded [`ScmFailure`].
#[async_trait]
pub trait SessionWorktrees: Send + Sync {
    /// Whether `session_id` is a Lead session this runtime hosts.
    async fn is_lead(&self, session_id: &str) -> bool;
    async fn run(&self, op: SessionOp, caller_session_id: &str, cancel: &CancellationToken) -> Result<JsonValue, ScmFailure>;
}

/// What the `worktree` tool needs to manage worktrees.
pub struct WorktreeServices {
    pub worktrees: Arc<Worktrees>,
    /// Who keeps a worktree, read again for every list and prune (Node's `maintenanceScope`):
    /// the stored sessions, and (`live`) the ids of every session open in this process.
    pub stored: Arc<dyn SessionSource>,
    pub live: Arc<dyn Fn() -> HashSet<String> + Send + Sync>,
    pub sessions: Arc<dyn SessionWorktrees>,
}

/// A failed operation: a plain message from the tool or a failure from `mixdog-scm`.
enum Failure {
    Plain(String),
    Scm(ScmFailure),
}

impl From<ScmFailure> for Failure {
    fn from(failure: ScmFailure) -> Self {
        Self::Scm(failure)
    }
}

fn plain(message: impl Into<String>) -> Failure {
    Failure::Plain(message.into())
}

fn fail(message: &str) -> String {
    format!("error: {message}")
}

/// One call: who asks, from where, and the git it probes the repository with.
pub(super) struct Env<'a> {
    pub git: Git,
    pub lane: MaintenanceIo,
    pub cancel: &'a CancellationToken,
    pub session_id: String,
    pub tool_call_id: String,
    pub cwd: PathBuf,
    pub services: Option<&'a Arc<WorktreeServices>>,
}

impl Env<'_> {
    async fn is_lead(&self) -> bool {
        match self.services {
            Some(s) => s.sessions.is_lead(&self.session_id).await,
            None => false,
        }
    }

    /// The services of the Lead session; a caller none claims is no Lead.
    async fn lead(&self, action: &str) -> Result<&Arc<WorktreeServices>, Failure> {
        let refused = || plain(format!("worktree {action} belongs to the Lead session; delegated workers cannot create, change or remove worktrees"));
        let services = self.services.ok_or_else(refused)?;
        if services.sessions.is_lead(&self.session_id).await { Ok(services) } else { Err(refused()) }
    }

    /// Blocking filesystem work as a maintenance-lane job; `None` when the call was cancelled or the lane refused it.
    async fn blocking<R: Send + 'static>(&self, job: impl FnOnce() -> R + Send + 'static) -> Option<R> {
        mixdog_scm::repo::on_lane(self.lane, self.cancel, job).await.ok()
    }
}

const ACTIONS: [&str; 8] = ["enter", "return", "merge", "remove", "add", "snapshot", "list", "prune"];
const CARRY_CHOICES: [&str; 2] = ["leave", "carry"];
/// Every argument, with the actions it applies to.
const FIELDS: [(&str, &[&str]); 13] = [
    ("session_id", &["enter", "return", "merge", "remove"]),
    ("name", &["enter"]),
    ("branch", &["enter", "remove", "add"]),
    ("create", &["enter", "add"]),
    ("start_point", &["add"]),
    ("carry", &["enter"]),
    ("commit", &["snapshot"]),
    ("path", &["remove"]),
    ("paths", &["remove"]),
    ("force", &["remove"]),
    ("dry_run", &["prune"]),
    ("confirm_large", &["enter", "add", "snapshot"]),
    ("repository", &["add", "snapshot", "list", "prune"]),
];
const SCOPED_CONFIG: [&str; 4] = ["-c", "core.longpaths=true", "-c", "core.quotepath=false"];

/// Whether a `worktree` call changes anything: every action but `list` and a dry-run `prune`.
pub fn worktree_call_mutates(args: &JsonValue) -> bool {
    match args.get("action").and_then(JsonValue::as_str) {
        Some("list") => false,
        Some("prune") => args.get("dry_run") != Some(&JsonValue::Bool(true)),
        _ => true,
    }
}

fn ok_json(data: Object) -> String {
    let mut out = Object::new();
    out.insert("ok".into(), JsonValue::Bool(true));
    out.extend(data);
    JsonValue::Object(out).to_string()
}

fn object(value: JsonValue) -> Object {
    match value {
        JsonValue::Object(map) => map,
        _ => Object::new(),
    }
}

use mixdog_js::truthy_opt as truthy;

fn str_field<'a>(object: &'a Object, key: &str) -> Option<&'a str> {
    object.get(key).and_then(JsonValue::as_str)
}

/// A string argument, trimmed; none when absent or empty.
fn text_arg(input: &Object, key: &str) -> Option<String> {
    str_field(input, key).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn flag(input: &Object, key: &str) -> bool {
    input.get(key) == Some(&JsonValue::Bool(true))
}

fn request(entries: Vec<(&str, JsonValue)>) -> Object {
    let mut out = Object::new();
    for (key, value) in entries {
        out.insert(key.to_owned(), value);
    }
    out
}

/// A failed operation for the model: coded worktree refusals as JSON with their details and
/// next step (`mixdog-scm`'s texts), everything else as `error: …`.
fn failure_text(error: &Failure) -> String {
    match error {
        Failure::Plain(message) => fail(message),
        Failure::Scm(scm) => failure_json(scm, false).map_or_else(|| fail(&scm.to_string()), |value| value.to_string()),
    }
}

/// `path.resolve(base, rel)`: lexical, no filesystem access.
fn resolve(base: &Path, rel: &str) -> PathBuf {
    let joined = if Path::new(rel).is_absolute() { PathBuf::from(rel) } else { base.join(rel) };
    let mut out = PathBuf::new();
    for part in joined.components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

/// Whether two canonical paths name one folder.
fn same_path(left: &str, right: &str) -> bool {
    mixdog_scm::locks::path_key(Path::new(left)) == mixdog_scm::locks::path_key(Path::new(right))
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or("").trim().to_owned()
}

struct GitWorktree {
    path: String,
    head: Option<String>,
    branch: Option<String>,
    detached: bool,
    prunable: Option<String>,
}

fn compact_workspace(workspace: &Object) -> JsonValue {
    let mut out = Object::new();
    let mut put = |key: &str, null_default: bool| match workspace.get(key) {
        Some(value) if !value.is_null() => {
            out.insert(key.into(), value.clone());
        }
        _ if null_default => {
            out.insert(key.into(), JsonValue::Null);
        }
        _ => {}
    };
    put("cwd", false);
    put("branch", true);
    put("mergeTarget", true);
    put("revision", false);
    put("worktreeId", true);
    JsonValue::Object(out)
}

/// A workspace operation's result: its own fields, the workspace compacted.
fn transition_result(fields: Object, result: JsonValue) -> String {
    let mut rest = object(result);
    let workspace = rest.shift_remove("workspace");
    rest.shift_remove("revision");
    rest.shift_remove("pending");
    let mut out = fields;
    out.extend(rest);
    if let Some(JsonValue::Object(workspace)) = workspace.filter(|w| truthy(Some(w))) {
        out.insert("workspace".into(), compact_workspace(&workspace));
    }
    ok_json(out)
}

fn tx_id_of(env: &Env<'_>, action: &str) -> String {
    let id = env.tool_call_id.trim();
    if id.is_empty() { String::new() } else { format!("{id}:{action}") }
}

/// Validation of the call's arguments; the problem text, or none.
fn input_error(input: &Object) -> Option<String> {
    let Some(action) = str_field(input, "action").filter(|a| ACTIONS.contains(a)) else {
        return Some(format!("worktree requires action: {}", ACTIONS.join(", ")));
    };
    if let Some(field) = input.keys().find(|key| *key != "action" && !FIELDS.iter().any(|(name, _)| name == key)) {
        return Some(format!("worktree does not take {field}"));
    }
    if let Some((field, allowed)) = FIELDS.iter().find(|(field, allowed)| input.contains_key(*field) && !allowed.contains(&action)) {
        return Some(format!("{field} applies to action {}, not {action}", allowed.join(", ")));
    }
    let blank = |field: &str| input.get(field).is_some_and(|value| value.as_str().is_none_or(|s| s.trim().is_empty()));
    for (field, what) in [
        ("session_id", "a session id"),
        ("branch", "a branch name"),
        ("start_point", "a commit"),
        ("commit", "a commit"),
        ("path", "a path"),
        ("repository", "a folder"),
    ] {
        if blank(field) {
            return Some(format!("{field} must be {what}"));
        }
    }
    if let Some(carry) = input.get("carry")
        && !carry.as_str().is_some_and(|c| CARRY_CHOICES.contains(&c))
    {
        return Some("carry must be leave or carry".to_owned());
    }
    let has = |field: &str| input.contains_key(field);
    let paths = input.get("paths").map(|paths| paths.as_array().map_or(&[][..], Vec::as_slice));
    if paths.is_some_and(|paths| paths.is_empty() || paths.iter().any(|path| path.as_str().is_none_or(|path| path.trim().is_empty()))) {
        return Some("paths must be a list of paths".to_owned());
    }
    match action {
        "remove" if has("paths") && flag(input, "force") => {
            Some("force applies to one worktree at a time: name it with path, on the user's request".to_owned())
        }
        "remove" if has("paths") && (has("path") || has("branch") || has("session_id")) => {
            Some("paths names the worktrees; it excludes path, branch and session_id".to_owned())
        }
        "enter" if has("create") && !has("branch") => Some("create needs branch".to_owned()),
        "enter" if has("branch") && (has("name") || has("carry")) => {
            Some("branch excludes name and carry (the branch names the worktree; changes stay in the project folder)".to_owned())
        }
        "add" if !has("branch") => Some("add needs branch".to_owned()),
        "add" if has("start_point") && !flag(input, "create") => Some("start_point needs create:true (an existing branch is checked out as it is)".to_owned()),
        "remove" if has("path") && (has("branch") || has("session_id")) => Some("path names the worktree; it excludes branch and session_id".to_owned()),
        "remove" if has("branch") && has("session_id") => Some("branch names one of this session's own worktrees; it excludes session_id".to_owned()),
        _ => None,
    }
}

impl WorktreeServices {
    /// The workspace API's `listWorktrees({ includeSnapshots: true })` (`worktree-tool.mjs`):
    /// every managed worktree, snapshots included, with who keeps it now.
    async fn rows(&self, cancel: &CancellationToken) -> Result<Vec<JsonValue>, ScmFailure> {
        let now = mixdog_rt::time::now_ms();
        self.worktrees.list_with_retention(&self.stored, &(self.live)(), false, now, cancel).await
    }
}

/// `canonicalPath`: the real path of the nearest existing ancestor plus the rest. Blocking:
/// only [`canonical_paths`] calls it, inside a maintenance-lane job.
#[allow(clippy::disallowed_methods, reason = "runs only as a maintenance-lane job body (Env::blocking)")]
fn canonical_path(value: &str) -> String {
    let full = resolve(&std::env::current_dir().unwrap_or_default(), if value.is_empty() { "." } else { value });
    let mut head = full.clone();
    while !head.exists() {
        match head.parent() {
            Some(parent) if parent != head => head = parent.to_path_buf(),
            _ => return full.to_string_lossy().into_owned(),
        }
    }
    let Ok(real) = head.canonicalize() else { return full.to_string_lossy().into_owned() };
    let real = strip_verbatim(&real);
    let rest = full.strip_prefix(&head).unwrap_or(Path::new(""));
    if rest.as_os_str().is_empty() { real } else { real.join(rest) }.to_string_lossy().into_owned()
}

/// The canonical form of each path, off the async workers.
async fn canonical_paths(env: &Env<'_>, values: Vec<String>) -> Vec<String> {
    let fallback = values.clone();
    env.blocking(move || values.iter().map(|v| canonical_path(v)).collect()).await.unwrap_or(fallback)
}

async fn git_probe(env: &Env<'_>, cwd: &Path, args: &[&str]) -> Result<ExecOutput, ScmFailure> {
    let argv: Vec<&str> = SCOPED_CONFIG.iter().chain(args).copied().collect();
    env.git.outcome(env.cancel, cwd, &argv, &RunOptions::read()).await
}

/// stdout of a probe that exited 0.
async fn probe_text(env: &Env<'_>, cwd: &Path, args: &[&str]) -> Option<String> {
    git_probe(env, cwd, args).await.ok().filter(ExecOutput::success).map(|output| output.stdout_text())
}

/// Repository facts in `cwd` from git itself (`None` outside a repository).
async fn repository_at(env: &Env<'_>, cwd: &Path) -> Option<String> {
    let out = probe_text(env, cwd, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).await?;
    canonical_paths(env, vec![first_line(&out)]).await.pop()
}

async fn local_branch_exists(env: &Env<'_>, cwd: &Path, branch: &str) -> bool {
    let reference = format!("refs/heads/{branch}");
    probe_text(env, cwd, &["rev-parse", "--verify", "--quiet", &reference]).await.is_some()
}

/// Full commit id of commit-ish `value` resolved in `cwd`.
async fn commit_in(env: &Env<'_>, cwd: &Path, value: &str) -> Option<String> {
    if value.is_empty() || value.starts_with('-') {
        return None;
    }
    let spec = format!("{value}^{{commit}}");
    probe_text(env, cwd, &["rev-parse", "--verify", "--quiet", &spec]).await.map(|out| first_line(&out))
}

async fn list_git_worktrees(env: &Env<'_>, cwd: &Path) -> Result<Vec<GitWorktree>, Failure> {
    let args = ["worktree", "list", "--porcelain", "-z"];
    let run = git_probe(env, cwd, &args).await?;
    if !run.success() {
        let detail = {
            let text = if run.stderr.is_empty() { run.stdout_text() } else { run.stderr_text() };
            let text = text.trim().to_owned();
            if text.is_empty() { "no diagnostic".to_owned() } else { text }
        };
        let code = run.code.map_or("null".to_owned(), |c| c.to_string());
        return Err(plain(format!("git {} failed (exit {code}): {detail}", args.join(" "))));
    }
    let mut out: Vec<GitWorktree> = Vec::new();
    let mut current: Option<GitWorktree> = None;
    for field in run.stdout_text().split('\0') {
        if field.is_empty() {
            out.extend(current.take());
            continue;
        }
        let (key, value) = field.split_once(' ').unwrap_or((field, ""));
        if key == "worktree" {
            out.extend(current.take());
            current = Some(GitWorktree { path: value.to_owned(), head: None, branch: None, detached: false, prunable: None });
            continue;
        }
        let Some(c) = current.as_mut() else { continue };
        match key {
            "HEAD" => c.head = Some(value.to_owned()),
            "branch" => c.branch = Some(value.strip_prefix("refs/heads/").unwrap_or(value).to_owned()),
            "detached" => c.detached = true,
            "prunable" => c.prunable = Some(value.to_owned()),
            _ => {}
        }
    }
    out.extend(current);
    let canonical = canonical_paths(env, out.iter().map(|w| w.path.clone()).collect()).await;
    for (worktree, path) in out.iter_mut().zip(canonical) {
        worktree.path = path;
    }
    Ok(out)
}

/// Managed rows of the repository at `cwd` (every repository outside one) plus the
/// repository's other git worktrees: the main checkout and unmanaged ones, flagged.
async fn list_rows(env: &Env<'_>, cwd: &Path) -> Result<Vec<JsonValue>, Failure> {
    let lead = env.is_lead().await;
    let repo = repository_at(env, cwd).await;
    let managed: Vec<JsonValue> = match env.services {
        Some(s) => {
            let scope = repo.as_deref().map(|repo| mixdog_scm::locks::path_key(Path::new(repo)));
            let of_repo = |row: &JsonValue| {
                scope.as_ref().is_none_or(|scope| row["repoCommonDir"].as_str().is_some_and(|dir| mixdog_scm::locks::path_key(Path::new(dir)) == *scope))
            };
            s.rows(env.cancel).await?.into_iter().filter(of_repo).collect()
        }
        None => Vec::new(),
    };
    let ours: Vec<Object> = managed.into_iter().map(object).collect();
    let mut rows: Vec<JsonValue> = ours.iter().map(|row| managed_row(row, lead)).collect();
    if repo.is_none() {
        return Ok(rows);
    }
    // git lists the main working tree first.
    let mut all = list_git_worktrees(env, cwd).await?.into_iter();
    let mut listed: Vec<JsonValue> = Vec::new();
    if let Some(main) = all.next() {
        listed.push(json!({"path": main.path, "branch": main.branch, "main": true}));
    }
    listed.append(&mut rows);
    for worktree in all {
        if ours.iter().any(|row| str_field(row, "path").is_some_and(|p| same_path(p, &worktree.path))) {
            continue;
        }
        listed.push(unmanaged_row(&worktree));
    }
    Ok(listed)
}

fn managed_row(row: &Object, lead: bool) -> JsonValue {
    let mut out = Object::new();
    for key in ["id", "path"] {
        if let Some(v) = row.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    out.insert("branch".into(), row.get("branch").cloned().unwrap_or(JsonValue::Null));
    let get = |key: &str| row.get(key).cloned().unwrap_or(JsonValue::Null);
    if str_field(row, "kind") == Some("snapshot") {
        out.insert("snapshot".into(), json!(true));
        if let Some(v) = row.get("baseCommit") {
            out.insert("commit".into(), v.clone());
        }
        out.insert("holderSessionId".into(), get("holderSessionId"));
    } else {
        out.insert("ownerSessionId".into(), get("ownerSessionId"));
        out.insert("mergeTarget".into(), get("mergeTarget"));
    }
    if let Some(v) = row.get("state") {
        out.insert("state".into(), v.clone());
    }
    if let Some(v) = row.get("ownerLive").filter(|v| v.is_boolean()) {
        out.insert("ownerLive".into(), v.clone());
    }
    if lead && let Some(v) = row.get("removable").filter(|v| v.is_boolean()) {
        out.insert("removable".into(), v.clone());
    }
    JsonValue::Object(out)
}

fn unmanaged_row(worktree: &GitWorktree) -> JsonValue {
    let mut out = Object::new();
    out.insert("path".into(), json!(worktree.path));
    out.insert("branch".into(), json!(worktree.branch));
    if worktree.detached {
        out.insert("head".into(), json!(worktree.head));
    }
    out.insert("unmanaged".into(), json!(true));
    if worktree.prunable.as_deref().is_some_and(|p| !p.is_empty()) {
        out.insert("prunable".into(), json!(true));
    }
    JsonValue::Object(out)
}

/// The folder an operation acts in: `repository` (resolved against the session's folder), else the session's folder.
fn work_dir(env: &Env<'_>, input: &Object) -> PathBuf {
    text_arg(input, "repository").map_or_else(|| env.cwd.clone(), |dir| resolve(&env.cwd, &dir))
}

/// The repository holding `dir`, or the refusal naming the folder.
async fn repository(env: &Env<'_>, action: &str, dir: &Path) -> Result<String, Failure> {
    repository_at(env, dir).await.ok_or_else(|| plain(format!("worktree {action}: {} is not a git repository", dir.display())))
}

/// A managed branch worktree the session does not move into: an existing local branch checked out as
/// it is, or (`create`) a new branch from `start_point` (default `HEAD`).
async fn add(env: &Env<'_>, lead: &Arc<WorktreeServices>, input: &Object) -> Result<String, Failure> {
    let branch = text_arg(input, "branch").unwrap_or_default();
    let create = flag(input, "create");
    let dir = work_dir(env, input);
    let repo = repository(env, "add", &dir).await?;
    let exists = local_branch_exists(env, &dir, &branch).await;
    let start_point = if create {
        if exists {
            return Err(plain(format!("worktree add: a branch named '{branch}' already exists (omit create to check it out)")));
        }
        let from = text_arg(input, "start_point").unwrap_or_else(|| "HEAD".to_owned());
        Some(commit_in(env, &dir, &from).await.ok_or_else(|| plain(format!("worktree add: {from} is not a commit")))?)
    } else {
        if !exists {
            return Err(plain(format!("worktree add: there is no local branch '{branch}' (create:true makes it)")));
        }
        None
    };
    let op = SessionOp::Add {
        branch: branch.clone(),
        create,
        start_point,
        confirm_large: flag(input, "confirm_large"),
        tx_id: tx_id_of(env, "add"),
        repo_common_dir: Some(repo),
    };
    let added = lead.sessions.run(op, &env.session_id, env.cancel).await?;
    let mut out = request(vec![("action", json!("add"))]);
    out.extend(object(added));
    out.insert(
        "note".into(),
        json!(format!(
            "Managed worktree at the path above, retained by this session. The session did not move; action:\"enter\" with branch:\"{branch}\" moves it there."
        )),
    );
    Ok(ok_json(out))
}

/// A turn-scoped read-only snapshot of `commit` (default `HEAD`): the Lead's resolves the session's
/// Project through the session runtime; a delegated worker's is held by its own session.
async fn snapshot(env: &Env<'_>, input: &Object) -> Result<String, Failure> {
    let is_lead = env.is_lead().await;
    let dir = work_dir(env, input);
    let repo = repository(env, "snapshot", &dir).await?;
    let Some(services) = env.services else {
        return Err(plain("worktree snapshot: managed worktrees are unavailable in this runtime"));
    };
    let wanted = text_arg(input, "commit").unwrap_or_else(|| "HEAD".to_owned());
    let Some(commit) = commit_in(env, &dir, &wanted).await else {
        return Err(plain(format!("worktree snapshot: {wanted} is not a commit")));
    };
    let (tx_id, confirm_large) = (tx_id_of(env, "snapshot"), flag(input, "confirm_large"));
    let entry = if is_lead {
        let op = SessionOp::Snapshot { commit, confirm_large, tx_id, repo_common_dir: Some(repo) };
        services.sessions.run(op, &env.session_id, env.cancel).await?
    } else {
        services.worktrees.create_worker_snapshot(&env.session_id, &dir, &commit, &tx_id, confirm_large, env.cancel).await?
    };
    let entry = object(entry);
    let mut out = request(vec![("action", json!("snapshot")), ("snapshot", json!(true))]);
    for (key, from) in [("path", "path"), ("commit", "baseCommit"), ("worktreeId", "id")] {
        if let Some(v) = entry.get(from) {
            out.insert(key.into(), v.clone());
        }
    }
    out.insert(
        "note".into(),
        json!(
            "Managed read-only snapshot at the path above; it is removed when this turn ends, and changes made in it are discarded. The session did not move."
        ),
    );
    Ok(ok_json(out))
}

/// The cleanup of one repository, never of every repository the store knows: outside one it is refused.
async fn prune(env: &Env<'_>, lead: &Arc<WorktreeServices>, input: &Object) -> Result<String, Failure> {
    let dir = work_dir(env, input);
    let repo = repository(env, "prune", &dir).await?;
    let options =
        CleanupOptions { live: (lead.live)(), current_live: lead.live.clone(), repo_common_dir: Some(repo), explicit: true, ..CleanupOptions::default() };
    if flag(input, "dry_run") {
        let going = lead.worktrees.plan_worktree_cleanup(&lead.stored, &options, env.cancel).await?;
        let rows = list_rows(env, &dir).await?;
        let removable: Vec<JsonValue> = rows.into_iter().filter(|row| row["id"].as_str().is_some_and(|id| going.contains(id))).collect();
        return Ok(ok_json(request(vec![("action", json!("prune")), ("dryRun", json!(true)), ("wouldRemove", JsonValue::Array(removable))])));
    }
    let report = object(lead.worktrees.run_worktree_cleanup(&lead.stored, &options, env.cancel).await?);
    let mut out = request(vec![("action", json!("prune"))]);
    for key in ["removed", "kept", "errors", "reproducible"] {
        let told = report.get(key).filter(|value| matches!(key, "removed" | "kept") || value.as_array().is_some_and(|items| !items.is_empty()));
        out.extend(told.map(|value| (key.to_owned(), value.clone())));
    }
    Ok(ok_json(out))
}

/// Several worktrees removed one after another, each judged on its own: one that is refused keeps none of the others. Every path is
/// answered as the removal of that one alone would be.
async fn remove_each(env: &Env<'_>, lead: &Arc<WorktreeServices>, paths: &[JsonValue]) -> String {
    let mut shown: Vec<String> = Vec::new();
    for path in paths.iter().filter_map(JsonValue::as_str) {
        let path = resolve(&env.cwd, path.trim()).to_string_lossy().into_owned();
        if !shown.iter().any(|other| same_path(other, &path)) {
            shown.push(path);
        }
    }
    let mut results = Vec::new();
    for path in shown {
        let told = match lead.sessions.run(SessionOp::RemovePath { path: path.clone(), force: false }, &env.session_id, env.cancel).await {
            Ok(result) => transition_result(Object::new(), result),
            Err(failure) => failure_json(&failure, false).unwrap_or_else(|| json!({ "ok": false, "error": failure.to_string() })).to_string(),
        };
        let mut row = request(vec![("path", json!(path))]);
        row.extend(object(serde_json::from_str(&told).unwrap_or_default()));
        results.push(JsonValue::Object(row));
    }
    json!({ "ok": results.iter().all(|row| row["ok"] == true), "action": "remove", "results": results }).to_string()
}

/// The session transitions: enter, return, merge, and remove by session, branch or path.
async fn transition(env: &Env<'_>, lead: &Arc<WorktreeServices>, action: &str, input: &Object) -> Result<String, Failure> {
    if let Some(paths) = input.get("paths").and_then(JsonValue::as_array) {
        return Ok(remove_each(env, lead, paths).await);
    }
    let session_id = text_arg(input, "session_id");
    let branch = text_arg(input, "branch");
    let tx_id = tx_id_of(env, action);
    let mut fields = request(vec![("action", json!(action))]);
    let op = match action {
        "enter" => SessionOp::Enter {
            session_id: session_id.clone(),
            name: str_field(input, "name").map(str::to_owned),
            branch,
            create: flag(input, "create"),
            carry: str_field(input, "carry").map(str::to_owned),
            confirm_large: flag(input, "confirm_large"),
            tx_id,
        },
        "return" => SessionOp::Return { session_id: session_id.clone(), tx_id },
        "merge" => SessionOp::Merge { session_id: session_id.clone(), tx_id },
        _ => match text_arg(input, "path") {
            Some(path) => {
                let shown = resolve(&env.cwd, &path).to_string_lossy().into_owned();
                fields.insert("path".into(), json!(shown));
                SessionOp::RemovePath { path: shown, force: flag(input, "force") }
            }
            None => SessionOp::Remove { session_id: session_id.clone(), branch, force: flag(input, "force"), tx_id },
        },
    };
    let result = lead.sessions.run(op, &env.session_id, env.cancel).await?;
    if let Some(id) = &session_id {
        fields.insert("sessionId".into(), json!(id));
    }
    Ok(transition_result(fields, result))
}

/// One `worktree` call: the operation of the caller's (or `session_id`'s) session it names.
pub(super) async fn execute(args: JsonValue, env: &Env<'_>) -> String {
    let JsonValue::Object(input) = args else {
        return fail("worktree requires an arguments object");
    };
    if let Some(problem) = input_error(&input) {
        return fail(&problem);
    }
    let action = str_field(&input, "action").unwrap_or_default().to_owned();
    let outcome: Result<String, Failure> = async {
        match action.as_str() {
            "list" => {
                let rows = list_rows(env, &work_dir(env, &input)).await?;
                Ok(ok_json(request(vec![("action", json!(action)), ("worktrees", JsonValue::Array(rows))])))
            }
            "snapshot" => snapshot(env, &input).await,
            "add" => match env.lead(&action).await {
                Ok(lead) => add(env, lead, &input).await,
                Err(_) => Err(plain("worktree add belongs to the Lead session; a delegated worker may only make a read-only snapshot (action:\"snapshot\")")),
            },
            "prune" => prune(env, env.lead(&action).await?, &input).await,
            _ => transition(env, env.lead(&action).await?, &action, &input).await,
        }
    }
    .await;
    outcome.unwrap_or_else(|error| failure_text(&error))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(value: JsonValue) -> Object {
        object(value)
    }

    #[test]
    fn input_validation_texts() {
        let problem = |value: JsonValue| input_error(&input(value));
        assert_eq!(problem(json!({})).unwrap(), "worktree requires action: enter, return, merge, remove, add, snapshot, list, prune");
        assert_eq!(problem(json!({"action": "list", "command": "git x"})).unwrap(), "worktree does not take command");
        assert_eq!(problem(json!({"action": "list", "worktree_action": "list"})).unwrap(), "worktree does not take worktree_action");
        assert_eq!(problem(json!({"action": "merge", "force": true})).unwrap(), "force applies to action remove, not merge");
        assert_eq!(problem(json!({"action": "list", "commit": "HEAD"})).unwrap(), "commit applies to action snapshot, not list");
        assert_eq!(problem(json!({"action": "enter", "create": true})).unwrap(), "create needs branch");
        assert_eq!(problem(json!({"action": "add"})).unwrap(), "add needs branch");
        assert_eq!(
            problem(json!({"action": "add", "branch": "b", "start_point": "HEAD"})).unwrap(),
            "start_point needs create:true (an existing branch is checked out as it is)"
        );
        assert_eq!(problem(json!({"action": "remove", "path": "../w", "branch": "b"})).unwrap(), "path names the worktree; it excludes branch and session_id");
        for paths in [json!([]), json!("../w"), json!(["../w", " "])] {
            assert_eq!(problem(json!({"action": "remove", "paths": paths})).unwrap(), "paths must be a list of paths");
        }
        assert_eq!(
            problem(json!({"action": "remove", "paths": ["../w"], "force": true})).unwrap(),
            "force applies to one worktree at a time: name it with path, on the user's request"
        );
        assert_eq!(
            problem(json!({"action": "remove", "paths": ["../w"], "path": "../v"})).unwrap(),
            "paths names the worktrees; it excludes path, branch and session_id"
        );
        assert!(problem(json!({"action": "remove", "paths": ["../w", "../v"]})).is_none());
        assert_eq!(problem(json!({"action": "snapshot", "commit": " "})).unwrap(), "commit must be a commit");
        assert!(problem(json!({"action": "enter", "branch": "b", "create": true})).is_none());
        assert!(problem(json!({"action": "add", "branch": "b", "create": true, "start_point": "HEAD", "confirm_large": true})).is_none());
        assert!(problem(json!({"action": "prune", "dry_run": true})).is_none());
    }

    #[test]
    fn only_list_and_a_dry_run_prune_read() {
        for (args, mutates) in [
            (json!({"action": "list"}), false),
            (json!({"action": "prune", "dry_run": true}), false),
            (json!({"action": "prune"}), true),
            (json!({"action": "snapshot"}), true),
            (json!({"action": "enter", "branch": "b"}), true),
            (json!({}), true),
        ] {
            assert_eq!(worktree_call_mutates(&args), mutates, "{args}");
        }
    }
}
