//! The two one-time migrations of the agent definitions (`runtime/shared/bot-split-migration.mjs` and
//! `agent-kind-migration.mjs`), so a profile that never ran them reaches the layout this core reads.
//!
//! - The bot split copies every bot of `agents/` to `bots/<id>/` with its own model route, and Mixy's identity
//!   from `agents/lead/` to `bots/mixy/`; the originals stay, `bots/migration.json` names what moved. Every later
//!   start re-syncs it: a copy is replaced only while `bots/` is untouched since the copy and `agents/` changed.
//! - The kind stamp writes `kind: agent` into the `AGENT.md` of a user-made agent that is no bot (it never held
//!   a bot's evidence, or a Lead delegated work to it), and brings a delegated agent the split took for a bot back
//!   to `agents/`.
//!
//! Both run under one cross-process lock beside the profile, after a user-data backup of `agents/` and `bots/`.
//! Synchronous file work for a durability lane job: the evidence only the sessions know (a home thread's greeting,
//! Mixy's thread route) and the config routes arrive in [`Facts`], read before the job.
#![allow(clippy::disallowed_methods, reason = "lane job bodies: the service runs these functions on a durability lane")]

use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use mixdog_core_base::rooms::ids::agent_id_of_home_session;
use mixdog_core_config::workflow::ids::truthy;
use mixdog_core_config::workflow::pack::read_document;
use mixdog_rt::DurabilityIo;
use mixdog_rt::InLane;
use mixdog_rt::time::now_ms;
use mixdog_statefile as state;
use serde_json::Map;
use serde_json::Value;
use sha2::Digest as _;
use sha2::Sha256;

use super::files::BOTS_DIR;
use super::files::DELETED_MARKER;
use super::files::MIXY_BOT_ID;
use super::files::STARTERS;
use super::files::explicit_kind;
use super::files::is_dialog_default_body;
use super::files::manifest_of;
const MANIFEST: &str = "migration.json";
const MANIFEST_VERSION: i64 = 1;
/// Mixy's home thread keeps the id it always had (`sess_home_lead`): its messages never move.
const MIXY_HOME_SESSION_ID: &str = "sess_home_lead";
/// The roles that start switched off besides the starters (`DEFAULT_DISABLED_AGENT_ROSTER`): never stamped.
const OFF_ROSTER_EXTRA: [&str; 2] = ["maintainer", "explore"];
const KIND_RECORD: &str = "agent-kind-migration.json";
const KIND_VERSION: i64 = 1;
const ARCHIVED_FILE: &str = "AGENT.md.archived";
const LOCK_WAIT: Duration = Duration::from_secs(10);
/// Keys only the bot store writes into a bot's `agent.json`.
const KIND_STORE_ONLY_KEYS: [&str; 2] = ["route", "homeSessionId"];
const SPLIT_STORE_ONLY_KEYS: [&str; 3] = ["route", "homeSessionId", "created"];
/// Mixy's own files under `agents/lead/`: name, description, face, connectors and the creation flag.
const MIXY_IDENTITY_KEYS: [&str; 5] = ["name", "description", "avatar", "connectors", "created"];

/// What the sessions, the config and the roster know, read before the lane job.
#[derive(Debug, Default, Clone)]
pub struct Facts {
    /// The install root: shipped agents are under `<shipped>/agents`.
    pub shipped: PathBuf,
    /// The internal agents (`isHiddenAgent`).
    pub hidden: HashSet<String>,
    /// The ids whose home thread holds the creation greeting (`homeThreadEvidence(..).greeted`).
    pub greeted: HashSet<String>,
    /// The user wrote in Mixy's home thread (`homeThreadEvidence(dataDir, 'lead').chatted`).
    pub mixy_chatted: bool,
    /// The provider and model Mixy's thread runs on.
    pub mixy_thread_route: Option<Value>,
    /// The Lead's route at this time (Mixy's route when her thread names none).
    pub lead_route: Option<Value>,
    /// An agent's own route in the config, by id (`agentRouteFromConfig`).
    pub routes: HashMap<String, Value>,
}

/// How a run of the bot split ended.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct SplitReport {
    pub skipped: bool,
    pub failed: bool,
    /// Another start held the lock for the whole wait: the profile is read as it is.
    pub busy: bool,
    pub bots: Vec<String>,
    pub mixy: bool,
    pub changed: Vec<String>,
}

/// How a run of the kind stamp ended.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct KindReport {
    pub skipped: bool,
    pub failed: bool,
    pub stamped: Vec<String>,
    pub restored: Vec<String>,
}

fn read_json(file: &Path) -> Option<Map<String, Value>> {
    match serde_json::from_slice::<Value>(&std::fs::read(file).ok()?).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

/// A plain `writeFileSync(file, `${JSON.stringify(value, null, 2)}\n`)`.
fn write_plain_json(lane: &InLane<DurabilityIo>, file: &Path, value: &Map<String, Value>) -> io::Result<()> {
    let mut text = serde_json::to_string_pretty(value).map_err(io::Error::other)?;
    text.push('\n');
    write_text_atomic(lane, file, &text)
}

/// The text goes to a synced sibling that is renamed over `file`: a crash or a full disk leaves the old file or the new one.
fn write_text_atomic(lane: &InLane<DurabilityIo>, file: &Path, text: &str) -> io::Result<()> {
    state::write_file(lane, file, text.as_bytes(), &state::Opts { mode: 0o644, ..Default::default() })
        .map(|_| ())
        .map_err(|error| io::Error::other(error.to_string()))
}

fn complete_route(route: Option<&Value>) -> Option<Value> {
    let route = route?;
    let text = |key: &str| route.get(key).and_then(Value::as_str).is_some_and(|s| !mixdog_js::js_trim(s).is_empty());
    (route.is_object() && text("provider") && text("model")).then(|| route.clone())
}

/// `definitionFile`: `AGENT.md`, or the archived copy of a deleted bot (its chat is kept, so it moves with the others).
fn definition_file(dir: &Path) -> Option<PathBuf> {
    if dir.join("AGENT.md").exists() {
        return Some(dir.join("AGENT.md"));
    }
    (dir.join(DELETED_MARKER).exists() && dir.join(ARCHIVED_FILE).exists()).then(|| dir.join(ARCHIVED_FILE))
}

fn read_text(file: &Path) -> String {
    String::from_utf8_lossy(&std::fs::read(file).unwrap_or_default()).into_owned()
}

fn sub_dirs(root: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    let mut names: Vec<String> =
        entries.flatten().filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir())).map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

/// `evidenceKind`: the explicit kind; else, for an unmarked user-made agent that is no shipped role, `bot` on the
/// dialog's avatar and default body or the creation greeting of its home thread.
fn evidence_kind(facts: &Facts, id: &str, frontmatter_kind: Option<&Value>, manifest: &Map<String, Value>, body: &str) -> Option<String> {
    if let Some(explicit) = explicit_kind(frontmatter_kind) {
        return Some(explicit);
    }
    if id.is_empty() || id == "lead" || facts.shipped.join("agents").join(id).join("AGENT.md").exists() {
        return None;
    }
    if truthy(manifest.get("avatar")) && is_dialog_default_body(body) {
        return Some("bot".into());
    }
    facts.greeted.contains(id).then(|| "bot".into())
}

/// The agent ids under `agents/` the evidence rule may need a home thread of: the caller asks the sessions about
/// them before the lane job.
pub fn evidence_candidates(data: &Path, shipped: &Path) -> Vec<String> {
    let root = data.join("agents");
    sub_dirs(&root)
        .into_iter()
        .filter(|id| id != "lead" && !id.starts_with('.') && !shipped.join("agents").join(id).join("AGENT.md").exists())
        .filter(|id| definition_file(&root.join(id)).is_some())
        .collect()
}

/// `classifyBotIds`: the `agents/` ids the rule classifies as bots (Mixy's `lead` never).
fn classify_bot_ids(data: &Path, facts: &Facts) -> Vec<String> {
    let root = data.join("agents");
    let mut bots = Vec::new();
    for id in sub_dirs(&root) {
        if id == "lead" {
            continue;
        }
        let dir = root.join(&id);
        let Some(file) = definition_file(&dir) else { continue };
        let (frontmatter, body) = read_document(&read_text(&file));
        if evidence_kind(facts, &id, frontmatter.get("kind"), &manifest_of(&dir), &body).as_deref() == Some("bot") {
            bots.push(id);
        }
    }
    bots.sort();
    bots
}

/// `mixyToMigrate`: whether `agents/lead` holds a Mixy the user made or used, never v1.3.0's untouched `{"created": true}`.
fn mixy_to_migrate(data: &Path, facts: &Facts) -> bool {
    let dir = data.join("agents").join("lead");
    let manifest = manifest_of(&dir);
    if manifest.get("created") != Some(&Value::Bool(true)) {
        return false;
    }
    let named = manifest.get("name").is_some_and(|name| !mixdog_js::js_trim(&mixdog_js::value_to_string(name)).is_empty());
    let present = |key: &str| manifest.get(key).is_some_and(|value| !value.is_null());
    let identity = named || present("avatar") || present("connectors") || dir.join("PERSONA.md").exists() || dir.join("AGENT.md").exists();
    identity || facts.mixy_chatted
}

// --- Content fingerprints (the re-sync rule) ---

fn folder_files(dir: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => walk(&path, out),
                Ok(kind) if kind.is_file() && !path.to_string_lossy().ends_with(".lock") => out.push(path),
                _ => {}
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, &mut files);
    files.sort_by_key(|path| path.to_string_lossy().into_owned());
    files
}

/// A JSON value with every object's keys sorted, nested ones included.
fn canonical(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        Value::Object(map) => {
            let sorted: BTreeSet<&String> = map.keys().collect();
            Value::Object(sorted.into_iter().map(|key| (key.clone(), canonical(&map[key]))).collect())
        }
        other => other.clone(),
    }
}

/// A folder's files as one hash; `agent.json` without the keys only the store writes (a bot's route, Mixy's thread id
/// and created flag), so changing a bot's model never counts as editing its definition.
fn folder_hash(dir: &Path) -> String {
    let mut hash = Sha256::new();
    for file in folder_files(dir) {
        let mut bytes = std::fs::read(&file).unwrap_or_default();
        if file.file_name().is_some_and(|name| name == "agent.json")
            && file.parent() == Some(dir)
            && let Some(mut manifest) = read_json(&file)
        {
            for key in SPLIT_STORE_ONLY_KEYS {
                manifest.shift_remove(key);
            }
            bytes = serde_json::to_vec(&canonical(&Value::Object(manifest))).unwrap_or_default();
        }
        let relative = file.strip_prefix(dir).unwrap_or(&file);
        hash.update(relative.to_string_lossy().as_bytes());
        hash.update([0]);
        hash.update(&bytes);
        hash.update([0]);
    }
    let hex: String = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    hex[..24].to_owned()
}

fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

fn remove_best_effort(path: &Path) {
    let _ = std::fs::remove_dir_all(path);
}

/// A staging or set-aside folder an earlier run left (`.<id>.<pid>-<time>.<kind>`): the id, the pid-time tag, the kind.
fn leftover(name: &str) -> Option<(&str, &str, &str)> {
    let rest = name.strip_prefix('.')?;
    let (stem, kind) = rest.strip_suffix(".staging").map(|s| (s, "staging")).or_else(|| rest.strip_suffix(".old").map(|s| (s, "old")))?;
    let (id, tag) = stem.rsplit_once('.')?;
    let (pid, time) = tag.split_once('-')?;
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    (!id.is_empty() && digits(pid) && digits(time)).then_some((id, tag, kind))
}

/// A staging folder goes; a set-aside `.old` the manifest names as retired is a committed swap's rest and goes; any
/// other `.old` is the bot as it was before a run that never committed: it is put back.
fn sweep_leftovers(bots_root: &Path, retired: &HashSet<String>) -> io::Result<()> {
    let Ok(entries) = std::fs::read_dir(bots_root) else { return Ok(()) };
    let names: Vec<String> = entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
    for name in names {
        let Some((id, tag, kind)) = leftover(&name) else { continue };
        let path = bots_root.join(&name);
        if kind == "staging" || retired.contains(&name) {
            remove_best_effort(&path);
            continue;
        }
        let target = bots_root.join(id);
        if target.exists() {
            let pid = tag.split_once('-').map_or("0", |(pid, _)| pid);
            let aside = bots_root.join(format!(".{id}.{pid}-0.staging"));
            std::fs::rename(&target, &aside)?;
            remove_best_effort(&aside);
        }
        std::fs::rename(&path, &target)?;
    }
    Ok(())
}

/// The finished split's record as on disk now.
fn read_manifest_now(bots_root: &Path) -> Option<Map<String, Value>> {
    read_json(&bots_root.join(MANIFEST)).filter(|manifest| manifest.get("version").and_then(Value::as_i64) == Some(MANIFEST_VERSION))
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map(|list| list.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

/// A bot's `agent.json` in `staging`, with `route` (when complete) over what the copy carries.
fn write_staged_manifest(lane: &InLane<DurabilityIo>, staging: &Path, route: Option<&Value>) -> io::Result<()> {
    let mut manifest = read_json(&staging.join("agent.json")).unwrap_or_default();
    if let Some(route) = complete_route(route) {
        manifest.insert("route".into(), route);
    }
    write_plain_json(lane, &staging.join("agent.json"), &manifest)
}

/// What one run of the split changed, undone in reverse on a failure before the commit.
struct Change {
    target: PathBuf,
    old: Option<PathBuf>,
}

// --- The kind stamp ---

/// `delegatedAgentIds`: the agent ids a Lead delegated work to (`agent-workers.json`), lower-cased.
fn delegated_agent_ids(data: &Path) -> HashSet<String> {
    let workers = read_json(&data.join("agent-workers.json")).and_then(|doc| doc.get("workers").cloned());
    let rows: Vec<Value> = match workers {
        Some(Value::Array(rows)) => rows,
        Some(Value::Object(map)) => map.into_iter().map(|(_, row)| row).collect(),
        _ => Vec::new(),
    };
    let text = |row: &Value, key: &str| match row.get(key) {
        Some(Value::String(text)) => mixdog_js::js_trim(text).to_owned(),
        _ => String::new(),
    };
    let mut ids = HashSet::new();
    for row in &rows {
        let agent = text(row, "agent").to_lowercase();
        let mut owner = text(row, "ownerSessionId");
        if owner.is_empty() {
            owner = text(row, "parentSessionId");
        }
        if agent.is_empty() || agent == "lead" || owner.is_empty() {
            continue;
        }
        if agent_id_of_home_session(&owner).is_some() || owner.starts_with("sess_rmem_") {
            continue;
        }
        ids.insert(agent);
    }
    ids
}

/// `^(---[ \t]*\r?\n)([\s\S]*?)(\r?\n---[ \t]*(?:\r?\n|$))`: the end of the opening line, and the start and end of the
/// closing one.
fn front_matter_block(text: &str) -> Option<(usize, usize, usize)> {
    let rest = text.strip_prefix("---")?;
    let rest_trimmed = rest.trim_start_matches([' ', '\t']);
    let after_dashes = text.len() - rest_trimmed.len();
    let head_end = after_dashes
        + if rest_trimmed.starts_with("\r\n") {
            2
        } else if rest_trimmed.starts_with('\n') {
            1
        } else {
            return None;
        };
    for at in head_end..=text.len() {
        if !text.is_char_boundary(at) {
            continue;
        }
        let tail = &text[at..];
        let Some(after_newline) = tail.strip_prefix("\r\n").map(|rest| (rest, 2)).or_else(|| tail.strip_prefix('\n').map(|rest| (rest, 1))) else { continue };
        let Some(after_rule) = after_newline.0.strip_prefix("---") else { continue };
        let spaces = after_rule.trim_start_matches([' ', '\t']);
        let used = at + after_newline.1 + 3 + (after_rule.len() - spaces.len());
        if spaces.is_empty() {
            return Some((head_end, at, used));
        }
        if spaces.starts_with("\r\n") {
            return Some((head_end, at, used + 2));
        }
        if spaces.starts_with('\n') {
            return Some((head_end, at, used + 1));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_NOW: &str = "2026-01-02T03:04:05.006Z";

    #[test]
    fn a_leftover_folder_is_read_by_its_name() {
        assert_eq!(leftover(".bob.12-345.staging"), Some(("bob", "12-345", "staging")));
        assert_eq!(leftover(".a.b.9-1.old"), Some(("a.b", "9-1", "old")));
        assert_eq!(leftover(".bob.old"), None);
        assert_eq!(leftover("bob"), None);
    }

    #[allow(clippy::disallowed_methods, reason = "test setup writes a profile")]
    fn agent(data: &Path, id: &str, text: &str, manifest: &str) {
        let dir = data.join("agents").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("AGENT.md"), text).unwrap();
        std::fs::write(dir.join("agent.json"), manifest).unwrap();
    }

    const BOT_BODY: &str = "Hi\n- Help the user in a natural, friendly conversation, in the language they write in.\n- Ask a short question when a request is unclear, and say plainly when something is outside what you do.\n- Keep replies as short or as detailed as the moment needs.\n";

    #[allow(clippy::disallowed_methods, reason = "test setup writes a profile")]
    fn write(file: &Path, text: &str) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn buddy_facts(data: &Path) -> Facts {
        let mut facts = Facts { shipped: data.join("shipped"), ..Default::default() };
        facts.routes.insert("buddy".into(), serde_json::json!({ "provider": "p", "model": "m" }));
        facts
    }

    /// What the profile looked like at each backup: whether `bots/buddy` and the manifest existed.
    type Seen = std::sync::Arc<std::sync::Mutex<Vec<(bool, bool)>>>;

    fn no_leftovers(bots: &Path) {
        let stray: Vec<String> = sub_dirs(bots).into_iter().filter(|name| name.starts_with('.')).collect();
        assert!(stray.is_empty(), "{stray:?}");
    }

    #[test]
    fn a_crash_leftover_is_swept_by_what_it_is() {
        let data = tempfile::tempdir().unwrap();
        let bots = data.path().join("bots");
        // A staging folder goes; an `.old` the manifest names is a committed swap's rest and goes.
        write(&bots.join(".a.1-2.staging/f.txt"), "partial");
        write(&bots.join(".b.3-4.old/f.txt"), "committed rest");
        // Any other `.old` is the bot as it was: it is put back where nothing is, and over a new copy no commit named.
        write(&bots.join(".c.5-6.old/f.txt"), "c as it was");
        write(&bots.join(".d.7-8.old/f.txt"), "d as it was");
        write(&bots.join("d/f.txt"), "d half written");
        let retired: HashSet<String> = [".b.3-4.old".to_owned()].into();
        sweep_leftovers(&bots, &retired).unwrap();
        assert!(!bots.join(".a.1-2.staging").exists());
        assert!(!bots.join(".b.3-4.old").exists());
        assert_eq!(read_text(&bots.join("c/f.txt")), "c as it was");
        assert_eq!(read_text(&bots.join("d/f.txt")), "d as it was");
        no_leftovers(&bots);
    }

    fn lane() -> mixdog_rt::DurabilityIo {
        mixdog_rt::testing::tokens().durability_io
    }
    #[test]
    fn the_marker_goes_into_the_front_matter_and_keeps_every_other_line() {
        assert_eq!(with_agent_kind_marker("---\nname: a\n---\nBody\n"), "---\nname: a\nkind: agent\n---\nBody\n");
        assert_eq!(with_agent_kind_marker("---\nkind: bot\nname: a\n---\nBody"), "---\nkind: agent\nname: a\n---\nBody");
        assert_eq!(with_agent_kind_marker("---\r\nname: a\r\n---\r\nBody\r\n"), "---\r\nname: a\r\nkind: agent\r\n---\r\nBody\r\n");
        assert_eq!(with_agent_kind_marker("Body only\n"), "---\nkind: agent\n---\n\nBody only\n");
    }
    async fn run_on<R: Send + 'static>(job: impl FnOnce(&InLane<DurabilityIo>) -> R + Send + 'static) -> R {
        mixdog_core_base::support::on_lane(lane(), &mixdog_rt::CancellationToken::new(), job).await.unwrap()
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_split_copies_a_bot_once_and_leaves_the_original_and_a_workflow_agent() {
        let data = tempfile::tempdir().unwrap();
        let path = data.path().to_path_buf();
        let bot_body = "Hi\n- Help the user in a natural, friendly conversation, in the language they write in.\n- Ask a short question when a request is unclear, and say plainly when something is outside what you do.\n- Keep replies as short or as detailed as the moment needs.\n";
        agent(&path, "buddy", &format!("---\nname: buddy\n---\n{bot_body}"), "{\"avatar\":{\"x\":1}}");
        agent(&path, "worker-x", "---\nname: wx\n---\nDo work.\n", "{}");
        let mut facts = Facts { shipped: path.join("shipped"), ..Default::default() };
        facts.routes.insert("buddy".into(), serde_json::json!({ "provider": "p", "model": "m" }));
        let backups = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = backups.clone();
        let (dir, with) = (path.clone(), facts.clone());
        let report = run_on(move |lane| {
            migrate_bots_to_own_store(lane, &dir, &with, TEST_NOW, &|_| {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            })
        })
        .await;
        assert_eq!(report.bots, ["buddy"]);
        assert_eq!(report.changed, ["buddy"]);
        assert_eq!(backups.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(path.join("agents/buddy/AGENT.md").exists(), "the original stays");
        assert!(!path.join("bots/worker-x").exists());
        let copied = read_json(&path.join("bots/buddy/agent.json")).unwrap();
        assert_eq!(copied["route"]["model"], "m");
        let manifest = read_json(&path.join("bots/migration.json")).unwrap();
        assert_eq!(manifest["version"], 1);
        assert_eq!(manifest["bots"], serde_json::json!(["buddy"]));
        assert_eq!(manifest["completedAt"], TEST_NOW);
        // A second start changes nothing and makes no backup.
        let (dir, with) = (path.clone(), facts);
        let again = run_on(move |lane| migrate_bots_to_own_store(lane, &dir, &with, TEST_NOW, &|_| unreachable!("nothing is copied"))).await;
        assert!(again.skipped);
        assert_eq!(again.bots, ["buddy"]);
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_kind_stamp_marks_a_workflow_agent_and_runs_once() {
        let data = tempfile::tempdir().unwrap();
        let path = data.path().to_path_buf();
        agent(&path, "measurer", "---\nname: m\n---\nMeasure.\n", "{}");
        agent(&path, "greeted-bot", "---\nname: g\n---\nHello.\n", "{}");
        agent(&path, "marked", "---\nkind: bot\n---\nHello.\n", "{}");
        agent(&path, "maintainer", "---\nname: maint\n---\nKeep up.\n", "{}");
        let mut facts = Facts { shipped: path.join("shipped"), ..Default::default() };
        facts.greeted.insert("greeted-bot".into());
        let (dir, with) = (path.clone(), facts.clone());
        let report = run_on(move |lane| {
            let stage = stamp_agent_kinds(lane, &dir, &with, &|_| {});
            assert!(stage.restore.is_empty());
            finish_kind_stamp(lane, &dir, &stage, TEST_NOW)
        })
        .await;
        assert_eq!(report.stamped, ["measurer"]);
        assert!(read_text(&path.join("agents/measurer/AGENT.md")).contains("kind: agent"));
        assert!(!read_text(&path.join("agents/greeted-bot/AGENT.md")).contains("kind:"));
        assert!(read_text(&path.join("agents/marked/AGENT.md")).contains("kind: bot"));
        assert!(!read_text(&path.join("agents/maintainer/AGENT.md")).contains("kind:"), "a role of the off roster is never stamped");
        let (dir, with) = (path.clone(), facts);
        let again = run_on(move |lane| stamp_agent_kinds(lane, &dir, &with, &|_| unreachable!("it ran already"))).await;
        assert!(again.skipped);
    }
    async fn split(data: &Path, facts: &Facts, seen: &Seen) -> SplitReport {
        let (dir, with, seen) = (data.to_path_buf(), facts.clone(), seen.clone());
        run_on(move |lane| {
            migrate_bots_to_own_store(lane, &dir, &with, TEST_NOW, &|_| {
                seen.lock().unwrap().push((dir.join("bots/buddy").exists(), dir.join("bots/migration.json").exists()));
            })
        })
        .await
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_run_killed_before_its_commit_leaves_the_bot_as_it_was() {
        let data = tempfile::tempdir().unwrap();
        let path = data.path().to_path_buf();
        agent(&path, "buddy", &format!("---\nname: buddy\n---\n{BOT_BODY}"), "{\"avatar\":{\"x\":1}}");
        // The killed run had set the bot aside and left its staging folder; no manifest was written.
        write(&path.join("bots/.buddy.9-1.old/AGENT.md"), "the bot as it was");
        write(&path.join("bots/.buddy.9-1.staging/AGENT.md"), "half a copy");
        let seen = Seen::default();
        let report = split(&path, &buddy_facts(&path), &seen).await;
        assert_eq!(report.bots, ["buddy"]);
        assert_eq!(read_text(&path.join("bots/buddy/AGENT.md")), "the bot as it was", "the set-aside copy is back, not a second copy");
        assert!(seen.lock().unwrap().is_empty(), "nothing was copied, so nothing is backed up");
        assert!(path.join("bots/migration.json").exists());
        no_leftovers(&path.join("bots"));
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_backup_is_made_once_before_bots_and_the_manifest_are_touched() {
        let data = tempfile::tempdir().unwrap();
        let path = data.path().to_path_buf();
        agent(&path, "buddy", &format!("---\nname: buddy\n---\n{BOT_BODY}"), "{\"avatar\":{\"x\":1}}");
        let seen = Seen::default();
        split(&path, &buddy_facts(&path), &seen).await;
        assert_eq!(*seen.lock().unwrap(), [(false, false)], "once, with neither the copy nor the manifest on disk");
        // The bot is edited in agents/ later: the re-sync backs up the profile with the old copy and the manifest in it.
        std::thread::sleep(Duration::from_millis(60));
        write(&path.join("agents/buddy/AGENT.md"), &format!("---\nname: buddy2\n---\n{BOT_BODY}"));
        let again = split(&path, &buddy_facts(&path), &seen).await;
        assert_eq!(again.changed, ["buddy"]);
        assert_eq!(seen.lock().unwrap().len(), 2);
        assert_eq!(seen.lock().unwrap()[1], (true, true));
        assert!(read_text(&path.join("bots/buddy/AGENT.md")).contains("buddy2"));
        assert_eq!(read_json(&path.join("bots/buddy/agent.json")).unwrap()["route"]["model"], "m", "the bot's own route survives the re-sync");
        no_leftovers(&path.join("bots"));
        // Edited in both places: the bots/ copy is kept and nothing is backed up.
        std::thread::sleep(Duration::from_millis(60));
        write(&path.join("agents/buddy/AGENT.md"), &format!("---\nname: buddy3\n---\n{BOT_BODY}"));
        write(&path.join("bots/buddy/AGENT.md"), &format!("---\nname: mine\n---\n{BOT_BODY}"));
        let kept = split(&path, &buddy_facts(&path), &seen).await;
        assert!(kept.skipped);
        assert_eq!(seen.lock().unwrap().len(), 2);
        assert!(read_text(&path.join("bots/buddy/AGENT.md")).contains("name: mine"));
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_runtimes_starting_together_copy_once_and_agree() {
        let data = tempfile::tempdir().unwrap();
        let path = data.path().to_path_buf();
        agent(&path, "buddy", &format!("---\nname: buddy\n---\n{BOT_BODY}"), "{\"avatar\":{\"x\":1}}");
        let (seen, facts) = (Seen::default(), buddy_facts(&path));
        let (first, second) = tokio::join!(split(&path, &facts, &seen), split(&path, &facts, &seen));
        assert_eq!(first.bots, ["buddy"]);
        assert_eq!(second.bots, ["buddy"]);
        assert!(!first.failed && !second.failed && !first.busy && !second.busy);
        assert_eq!([first.skipped, second.skipped].iter().filter(|skipped| **skipped).count(), 1, "the one that waited reads the finished split");
        assert_eq!(seen.lock().unwrap().len(), 1, "one backup for the two");
        assert_eq!(read_json(&path.join("bots/migration.json")).unwrap()["bots"], serde_json::json!(["buddy"]));
        no_leftovers(&path.join("bots"));
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_runtimes_stamping_together_stamp_once() {
        let data = tempfile::tempdir().unwrap();
        let path = data.path().to_path_buf();
        agent(&path, "measurer", "---\nname: m\n---\nMeasure.\n", "{}");
        let backups = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let stamp = |path: PathBuf, backups: std::sync::Arc<std::sync::atomic::AtomicUsize>| {
            run_on(move |lane| {
                let facts = Facts { shipped: path.join("shipped"), ..Default::default() };
                let stage = stamp_agent_kinds(lane, &path, &facts, &|_| {
                    backups.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                });
                if stage.skipped {
                    return KindReport { skipped: true, ..Default::default() };
                }
                finish_kind_stamp(lane, &path, &stage, TEST_NOW)
            })
        };
        let (first, second) = tokio::join!(stamp(path.clone(), backups.clone()), stamp(path.clone(), backups.clone()));
        assert!(!first.failed && !second.failed);
        let mut stamped: Vec<String> = first.stamped.into_iter().chain(second.stamped).collect();
        stamped.sort();
        assert_eq!(stamped, ["measurer"]);
        assert_eq!(read_text(&path.join("agents/measurer/AGENT.md")).matches("kind: agent").count(), 1);
        assert_eq!(backups.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(read_json(&path.join(KIND_RECORD)).unwrap()["version"], 1);
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, reason = "the test links the definition to a second name")]
    async fn a_stamp_replaces_the_definition_instead_of_rewriting_it_in_place() {
        let data = tempfile::tempdir().unwrap();
        let path = data.path().to_path_buf();
        agent(&path, "measurer", "---\nname: m\n---\nMeasure.\n", "{}");
        let (file, held) = (path.join("agents/measurer/AGENT.md"), path.join("held.md"));
        std::fs::hard_link(&file, &held).unwrap();
        let dir = path.clone();
        run_on(move |lane| stamp_file(lane, &dir.join("agents/measurer/AGENT.md")).unwrap()).await;
        assert!(read_text(&file).contains("kind: agent"));
        assert_eq!(read_text(&held), "---\nname: m\n---\nMeasure.\n", "an in-place write would have changed every name of the file");
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_restore_the_last_run_stopped_in_the_middle_of_is_finished() {
        let data = tempfile::tempdir().unwrap();
        let path = data.path().to_path_buf();
        // The split took `delegate` for a bot; a Lead delegated work to it. The earlier run had copied it back and
        // stamped agents/delegate, then stopped before bots/delegate was deleted.
        agent(&path, "delegate", "---\nname: d\nkind: agent\n---\nWork.\n", "{}");
        write(&path.join("bots/delegate/AGENT.md"), "---\nname: d\n---\nWork.\n");
        write(&path.join("bots/delegate/agent.json"), "{\"route\":{\"provider\":\"p\",\"model\":\"m\"},\"homeSessionId\":\"s\"}");
        write(&path.join("bots/migration.json"), "{\"version\":1,\"bots\":[\"delegate\",\"other\"],\"copies\":{\"delegate\":{},\"other\":{}}}");
        write(&path.join("agent-workers.json"), "{\"workers\":[{\"agent\":\"delegate\",\"ownerSessionId\":\"sess_abc\"}]}");
        let backups = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (dir, counted) = (path.clone(), backups.clone());
        let (stage, report) = run_on(move |lane| {
            let facts = Facts { shipped: dir.join("shipped"), ..Default::default() };
            let stage = stamp_agent_kinds(lane, &dir, &facts, &|_| {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            });
            let report = finish_kind_stamp(lane, &dir, &stage, TEST_NOW);
            (stage, report)
        })
        .await;
        assert_eq!(stage.restore, [("delegate".to_owned(), Some(serde_json::json!({ "provider": "p", "model": "m" })))]);
        assert_eq!(report.restored, ["delegate"]);
        assert_eq!(backups.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(!path.join("bots/delegate").exists(), "deleting the bot copy is what ends the restore");
        let manifest = read_json(&path.join("bots/migration.json")).unwrap();
        assert_eq!(manifest["bots"], serde_json::json!(["other"]));
        assert!(manifest["copies"].get("delegate").is_none());
        assert_eq!(read_text(&path.join("agents/delegate/AGENT.md")).matches("kind: agent").count(), 1);
        let kept = read_json(&path.join("agents/delegate/agent.json")).unwrap();
        assert!(kept.get("route").is_none() && kept.get("homeSessionId").is_none(), "the store-only keys do not go back to agents/");
        assert_eq!(read_json(&path.join(KIND_RECORD)).unwrap()["restored"], serde_json::json!(["delegate"]));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn migrating_mixy_agent_body_appends_to_shipped_removes_legacy_and_is_idempotent() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let shipped = root.path().join("shipped");
        write(&shipped.join("rules/bot-mode/MIXY.md"), "- Shipped rule.\n");
        write(&data.join("bots/migration.json"), "{\"version\":1,\"bots\":[]}\n");
        write(&data.join("bots/mixy/AGENT.md"), "  - Check calendar first.\r\n  ");
        let (d, s) = (data.clone(), shipped.clone());
        let first = run_on(move |lane| migrate_mixy_agent_body(lane, &d, &s)).await;
        assert_eq!(first, MixyBodyReport { migrated: true, failed: false });
        assert_eq!(read_text(&data.join("rules/bot-mode/MIXY.md")), "- Shipped rule.\n\n- Check calendar first.\n");
        assert!(!data.join("bots/mixy/AGENT.md").exists());
        let (d, s) = (data.clone(), shipped.clone());
        let second = run_on(move |lane| migrate_mixy_agent_body(lane, &d, &s)).await;
        assert_eq!(second, MixyBodyReport { migrated: false, failed: false });
        assert_eq!(read_text(&data.join("rules/bot-mode/MIXY.md")), "- Shipped rule.\n\n- Check calendar first.\n");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn migrating_mixy_agent_body_appends_to_existing_user_override() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let shipped = root.path().join("shipped");
        write(&shipped.join("rules/bot-mode/MIXY.md"), "- Shipped rule.\n");
        write(&data.join("rules/bot-mode/MIXY.md"), "- Custom rule.\n");
        write(&data.join("bots/migration.json"), "{\"version\":1,\"bots\":[]}\n");
        write(&data.join("bots/mixy/AGENT.md"), "- Extra profile note.\n");
        let (d, s) = (data.clone(), shipped.clone());
        let report = run_on(move |lane| migrate_mixy_agent_body(lane, &d, &s)).await;
        assert_eq!(report, MixyBodyReport { migrated: true, failed: false });
        assert_eq!(read_text(&data.join("rules/bot-mode/MIXY.md")), "- Custom rule.\n\n- Extra profile note.\n");
        assert!(!data.join("bots/mixy/AGENT.md").exists());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn migrating_mixy_agent_body_skips_missing_and_blank_files() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let shipped = root.path().join("shipped");
        write(&shipped.join("rules/bot-mode/MIXY.md"), "- Shipped rule.\n");
        write(&data.join("bots/migration.json"), "{\"version\":1,\"bots\":[]}\n");
        let (d, s) = (data.clone(), shipped.clone());
        assert_eq!(run_on(move |lane| migrate_mixy_agent_body(lane, &d, &s)).await, MixyBodyReport::default());
        write(&data.join("bots/mixy/AGENT.md"), "   \r\n\t\u{00a0} ");
        let (d, s) = (data.clone(), shipped.clone());
        assert_eq!(run_on(move |lane| migrate_mixy_agent_body(lane, &d, &s)).await, MixyBodyReport::default());
        assert!(!data.join("rules/bot-mode/MIXY.md").exists());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn migrating_mixy_agent_body_leaves_legacy_file_on_write_or_size_failure() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let shipped = root.path().join("shipped");
        write(&shipped.join("rules/bot-mode/MIXY.md"), "- Shipped.\n");
        write(&data.join("bots/migration.json"), "{\"version\":1,\"bots\":[]}\n");
        write(&data.join("bots/mixy/AGENT.md"), "- Keep me.\n");
        // A directory at the target path forces the atomic write to fail across platforms.
        std::fs::create_dir_all(data.join("rules/bot-mode/MIXY.md")).unwrap();
        let (d, s) = (data.clone(), shipped.clone());
        let failed = run_on(move |lane| migrate_mixy_agent_body(lane, &d, &s)).await;
        assert_eq!(failed, MixyBodyReport { migrated: false, failed: true });
        assert_eq!(read_text(&data.join("bots/mixy/AGENT.md")), "- Keep me.\n");
        std::fs::remove_dir(data.join("rules/bot-mode/MIXY.md")).unwrap();
        // Combined text exceeding 256 KB would be rejected by the rule reader; leave the legacy file untouched.
        write(&data.join("bots/mixy/AGENT.md"), &"a".repeat(super::super::lead::LEAD_FILE_MAX_BYTES - 5));
        let (d, s) = (data.clone(), shipped.clone());
        let oversized = run_on(move |lane| migrate_mixy_agent_body(lane, &d, &s)).await;
        assert_eq!(oversized, MixyBodyReport { migrated: false, failed: true });
        assert!(!data.join("rules/bot-mode/MIXY.md").exists());
        assert!(data.join("bots/mixy/AGENT.md").exists());
    }
}

/// `BOT_MIGRATION_LOCK`: beside, never inside, `bots/` and `agents/`.
pub const LOCK_FILE: &str = ".bot-split.lock";
/// The first half of the kind stamp: what is written and what still has to be brought back.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct KindStage {
    /// The record says it ran already.
    pub skipped: bool,
    pub failed: bool,
    pub stamped: Vec<String>,
    /// The ids whose `bots/<id>` is copied back to `agents/<id>`, with the route the bot had: the caller
    /// stores it in the config (where a workflow agent's lives), then calls [`finish_kind_stamp`].
    pub restore: Vec<(String, Option<Value>)>,
}
fn write_json(lane: &InLane<DurabilityIo>, file: &Path, value: &Value) -> io::Result<()> {
    state::write_json(lane, file, value, &state::Opts { mode: 0o644, ..Default::default() }).map(|_| ()).map_err(|error| io::Error::other(error.to_string()))
}
fn newest_change(dir: &Path) -> f64 {
    folder_files(dir)
        .iter()
        .filter_map(|file| std::fs::metadata(file).ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|age| age.as_secs_f64() * 1000.0)
        .fold(0.0, f64::max)
}
/// `migrateBotsToOwnStore`: the split, and on every later start the re-sync (`backup` first whenever something is to
/// be copied). Runs under the cross-process migration lock: a second process waits, then reads the profile as it is.
pub fn migrate_bots_to_own_store(
    lane: &InLane<DurabilityIo>,
    data: &Path,
    facts: &Facts,
    now_iso: &str,
    backup: &dyn Fn(&InLane<DurabilityIo>),
) -> SplitReport {
    let opts = state::LockOpts { timeout: Some(LOCK_WAIT), ..Default::default() };
    match state::with_lock(lane, &data.join(LOCK_FILE), &opts, || migrate_locked(lane, data, facts, now_iso, backup)) {
        Ok(report) => report,
        Err(error) => {
            let done = read_manifest_now(&data.join(BOTS_DIR));
            tracing::warn!("[bot-split] another start is migrating; this one reads the profile as it is: {error}");
            SplitReport {
                failed: true,
                busy: true,
                bots: strings(done.as_ref().and_then(|m| m.get("bots"))),
                mixy: done.as_ref().is_some_and(|m| m.get("mixy") == Some(&Value::Bool(true))),
                ..Default::default()
            }
        }
    }
}
fn undo_run(bots_root: &Path, run_tag: &str, changes: Vec<Change>) {
    for Change { target, old } in changes.into_iter().rev() {
        let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let aside = bots_root.join(format!(".{name}.{run_tag}.staging"));
        if std::fs::rename(&target, &aside).is_ok() {
            if let Some(old) = old {
                let _ = std::fs::rename(old, &target);
            }
            remove_best_effort(&aside);
        }
    }
    if let Ok(entries) = std::fs::read_dir(bots_root) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().ends_with(&format!(".{run_tag}.staging")) {
                remove_best_effort(&entry.path());
            }
        }
    }
}
fn copy_lead_files(lead_dir: &Path, staging: &Path, first_copy: bool) -> io::Result<()> {
    for file in folder_files(lead_dir) {
        let name = file.strip_prefix(lead_dir).unwrap_or(&file).to_path_buf();
        if name == Path::new("agent.json") || (staging.join(&name).exists() && first_copy) {
            continue;
        }
        if let Some(parent) = staging.join(&name).parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&file, staging.join(&name))?;
    }
    Ok(())
}
fn mixy_manifest(lead_dir: &Path, current: &Map<String, Value>, first_copy: bool, facts: &Facts) -> Map<String, Value> {
    let lead = read_json(&lead_dir.join("agent.json")).unwrap_or_default();
    let mut manifest = Map::new();
    for key in MIXY_IDENTITY_KEYS {
        if let Some(value) = lead.get(key) {
            manifest.insert(key.to_owned(), value.clone());
        }
    }
    if first_copy {
        manifest.extend(current.clone());
    }
    if let Some(created) = current.get("created").filter(|value| value.is_boolean()) {
        manifest.insert("created".into(), created.clone());
    }
    if let Some(route) =
        complete_route(current.get("route")).or_else(|| complete_route(facts.mixy_thread_route.as_ref())).or_else(|| complete_route(facts.lead_route.as_ref()))
    {
        manifest.insert("route".into(), route);
    }
    manifest.insert("homeSessionId".into(), Value::String(MIXY_HOME_SESSION_ID.into()));
    manifest
}
/// One migration run under the lock: its staging names, the backup taken once before the first copy, and the swaps made
/// so far (undone when the run fails before its commit).
struct SplitRun<'a> {
    lane: &'a InLane<DurabilityIo>,
    bots_root: PathBuf,
    run_tag: String,
    backup: &'a dyn Fn(&InLane<DurabilityIo>),
    backed_up: bool,
    changes: Vec<Change>,
}

impl SplitRun<'_> {
    fn before_copy(&mut self) {
        if !self.backed_up {
            self.backed_up = true;
            (self.backup)(self.lane);
        }
    }

    /// A copy of `source` (or an empty folder) to swap in.
    fn stage(&self, id: &str, source: Option<&Path>) -> io::Result<PathBuf> {
        let staging = self.bots_root.join(format!(".{id}.{}.staging", self.run_tag));
        remove_best_effort(&staging);
        match source {
            Some(source) => copy_dir(source, &staging)?,
            None => std::fs::create_dir_all(&staging)?,
        }
        Ok(staging)
    }

    /// Atomic renames, the replaced folder set aside as `.old` until the commit.
    fn swap_in(&mut self, id: &str, staging: PathBuf, replace: bool) -> io::Result<()> {
        let target = self.bots_root.join(id);
        let mut old = None;
        if replace && target.exists() {
            let aside = self.bots_root.join(format!(".{id}.{}.old", self.run_tag));
            std::fs::rename(&target, &aside)?;
            old = Some(aside);
        }
        if let Err(error) = std::fs::rename(&staging, &target) {
            remove_best_effort(&staging);
            // Should this fail too, the next start's sweep puts the `.old` back.
            if let Some(old) = &old {
                std::fs::rename(old, &target)?;
            }
            return Err(error);
        }
        self.changes.push(Change { target, old });
        Ok(())
    }

    fn record(&self, copies: &mut Map<String, Value>, id: &str, source: &Path) {
        copies.insert(id.to_owned(), serde_json::json!({ "source": folder_hash(source), "copy": folder_hash(&self.bots_root.join(id)), "at": now_ms() }));
    }

    /// The run up to its commit point; returns the manifest it committed.
    fn migrate(&mut self, data: &Path, facts: &Facts, now_iso: &str, done: &Option<Map<String, Value>>) -> io::Result<Map<String, Value>> {
        let bots_root = self.bots_root.clone();
        std::fs::create_dir_all(&bots_root)?;
        let retired_names: HashSet<String> = strings(done.as_ref().and_then(|m| m.get("retired"))).into_iter().collect();
        sweep_leftovers(&bots_root, &retired_names)?;
        // Committed set-asides the sweep could not remove stay named for a later start.
        let mut retired: Vec<String> = retired_names.iter().filter(|name| bots_root.join(name).exists()).cloned().collect();
        let mut copies = done.as_ref().and_then(|m| m.get("copies")).and_then(Value::as_object).cloned().unwrap_or_default();
        let mut bots: BTreeSet<String> = strings(done.as_ref().and_then(|m| m.get("bots"))).into_iter().collect();

        self.copy_new_bots(data, facts, &mut bots, &mut copies)?;
        if done.is_some() {
            self.resync_edited_bots(data, &bots, &mut copies)?;
        }
        let mixy = self.sync_mixy(data, facts, done.as_ref().is_some_and(|m| m.get("mixy") == Some(&Value::Bool(true))), &mut copies)?;

        retired.extend(
            self.changes.iter().filter_map(|change| change.old.as_ref()).filter_map(|old| old.file_name()).map(|name| name.to_string_lossy().into_owned()),
        );
        retired.sort();
        let mut next = Map::new();
        next.insert("version".into(), Value::from(MANIFEST_VERSION));
        next.insert(
            "completedAt".into(),
            done.as_ref().and_then(|m| m.get("completedAt").cloned()).filter(|v| truthy(Some(v))).unwrap_or_else(|| Value::String(now_iso.to_owned())),
        );
        next.insert("bots".into(), Value::from(bots.iter().cloned().collect::<Vec<_>>()));
        next.insert("mixy".into(), Value::Bool(mixy));
        next.insert("mixyHomeSessionId".into(), if mixy { Value::String(MIXY_HOME_SESSION_ID.into()) } else { Value::Null });
        next.insert("copies".into(), Value::Object(copies));
        if !retired.is_empty() {
            next.insert("retired".into(), Value::from(retired));
        }
        // The commit point: once this lands, nothing of this run is undone.
        if done.is_none() || !self.changes.is_empty() || done.as_ref() != Some(&next) {
            write_json(self.lane, &bots_root.join(MANIFEST), &Value::Object(next.clone()))?;
        }
        Ok(next)
    }

    /// Bots in agents/ not yet in the store.
    fn copy_new_bots(&mut self, data: &Path, facts: &Facts, bots: &mut BTreeSet<String>, copies: &mut Map<String, Value>) -> io::Result<()> {
        for id in classify_bot_ids(data, facts) {
            if bots.contains(&id) {
                continue;
            }
            let source = data.join("agents").join(&id);
            if !self.bots_root.join(&id).exists() {
                self.before_copy();
                let staging = self.stage(&id, Some(&source))?;
                write_staged_manifest(self.lane, &staging, complete_route(facts.routes.get(&id)).as_ref())?;
                self.swap_in(&id, staging, false)?;
            }
            bots.insert(id.clone());
            self.record(copies, &id, &source);
        }
        Ok(())
    }

    /// Migrated bots edited in agents/ after their copy (a 1.3.0 round trip).
    fn resync_edited_bots(&mut self, data: &Path, bots: &BTreeSet<String>, copies: &mut Map<String, Value>) -> io::Result<()> {
        for id in bots {
            let source = data.join("agents").join(id);
            let target = self.bots_root.join(id);
            let Some(entry) = copies.get(id).cloned() else { continue };
            if !target.exists() || !source.exists() {
                continue;
            }
            let at = entry.get("at").and_then(Value::as_f64).unwrap_or(0.0);
            let source_changed = Some(folder_hash(&source)) != entry.get("source").and_then(Value::as_str).map(str::to_owned) && newest_change(&source) > at;
            if !source_changed {
                continue;
            }
            if Some(folder_hash(&target)) != entry.get("copy").and_then(Value::as_str).map(str::to_owned) {
                tracing::warn!("[bot-split] {id}: edited in both agents/ and bots/; the bots/ copy is kept");
                continue;
            }
            self.before_copy();
            let route = read_json(&target.join("agent.json")).and_then(|manifest| manifest.get("route").cloned());
            let staging = self.stage(id, Some(&source))?;
            write_staged_manifest(self.lane, &staging, route.as_ref())?;
            self.swap_in(id, staging, true)?;
            self.record(copies, id, &source);
        }
        Ok(())
    }

    /// Mixy, made or used in agents/lead; bots/mixy keeps what it has. Returns whether the store holds Mixy, starting from
    /// `mixy`, what the last commit said.
    fn sync_mixy(&mut self, data: &Path, facts: &Facts, mixy: bool, copies: &mut Map<String, Value>) -> io::Result<bool> {
        let lead_dir = data.join("agents").join("lead");
        let mixy_dir = self.bots_root.join(MIXY_BOT_ID);
        let mixy_entry = copies.get(MIXY_BOT_ID).cloned();
        let lead_edited = mixy_entry.as_ref().is_some_and(|entry| {
            mixy_dir.exists()
                && Some(folder_hash(&lead_dir)) != entry.get("source").and_then(Value::as_str).map(str::to_owned)
                && newest_change(&lead_dir) > entry.get("at").and_then(Value::as_f64).unwrap_or(0.0)
        });
        if !mixy_to_migrate(data, facts) || (mixy_entry.is_some() && !lead_edited) {
            return Ok(mixy);
        }
        let current = if mixy_dir.exists() { read_json(&mixy_dir.join("agent.json")).unwrap_or_default() } else { Map::new() };
        let untouched = mixy_entry.as_ref().is_some_and(|entry| Some(folder_hash(&mixy_dir)) == entry.get("copy").and_then(Value::as_str).map(str::to_owned));
        if mixy_entry.is_some() && !untouched {
            tracing::warn!("[bot-split] Mixy: edited in both agents/lead and bots/mixy; bots/mixy is kept");
            return Ok(mixy);
        }
        self.before_copy();
        // A first copy fills what bots/mixy lacks (the host may have written its flag or route there); a
        // re-sync takes agents/lead's identity.
        let first_copy = mixy_entry.is_none();
        let staging = self.stage(MIXY_BOT_ID, (mixy_dir.exists() && first_copy).then_some(mixy_dir.as_path()))?;
        copy_lead_files(&lead_dir, &staging, first_copy)?;
        write_plain_json(self.lane, &staging.join("agent.json"), &mixy_manifest(&lead_dir, &current, first_copy, facts))?;
        self.swap_in(MIXY_BOT_ID, staging, true)?;
        self.record(copies, MIXY_BOT_ID, &lead_dir);
        Ok(true)
    }
}

fn migrate_locked(lane: &InLane<DurabilityIo>, data: &Path, facts: &Facts, now_iso: &str, backup: &dyn Fn(&InLane<DurabilityIo>)) -> SplitReport {
    let bots_root = data.join(BOTS_DIR);
    let done = read_manifest_now(&bots_root);
    let mut run = SplitRun { lane, bots_root, run_tag: format!("{}-{}", std::process::id(), now_ms()), backup, backed_up: false, changes: Vec::new() };
    let next = match run.migrate(data, facts, now_iso, &done) {
        Ok(next) => next,
        Err(error) => {
            undo_run(&run.bots_root, &run.run_tag, std::mem::take(&mut run.changes));
            tracing::warn!("[bot-split] migration failed; the profile is unchanged: {error}");
            return SplitReport {
                failed: true,
                bots: strings(done.as_ref().and_then(|m| m.get("bots"))),
                mixy: done.as_ref().is_some_and(|m| m.get("mixy") == Some(&Value::Bool(true))),
                ..Default::default()
            };
        }
    };
    let changes = run.changes;
    // Committed. Removing the set-aside copies is best-effort: the manifest names them as retired.
    for change in &changes {
        if let Some(old) = &change.old {
            remove_best_effort(old);
        }
    }
    let bots = strings(next.get("bots"));
    let mixy = next.get("mixy") == Some(&Value::Bool(true));
    if done.is_some() && changes.is_empty() {
        return SplitReport { skipped: true, bots, mixy, ..Default::default() };
    }
    SplitReport {
        bots,
        mixy,
        changed: changes.iter().filter_map(|change| change.target.file_name()).map(|n| n.to_string_lossy().into_owned()).collect(),
        ..Default::default()
    }
}
/// `withAgentKindMarker`: the `AGENT.md` text with `kind: agent` in its front matter, every other line kept.
pub fn with_agent_kind_marker(text: &str) -> String {
    let marker = "kind: agent";
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let Some((head_end, close_start, close_end)) = front_matter_block(text) else {
        return format!("---{eol}{marker}{eol}---{eol}{eol}{text}");
    };
    let mut lines: Vec<&str> = text[head_end..close_start].split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line)).collect();
    match lines.iter().position(|line| line.starts_with("kind:")) {
        Some(at) => lines[at] = marker,
        None => lines.push(marker),
    }
    format!("{}{}{}{}", &text[..head_end], lines.join(eol), &text[close_start..close_end], &text[close_end..])
}
fn stamp_file(lane: &InLane<DurabilityIo>, file: &Path) -> io::Result<()> {
    write_text_atomic(lane, file, &with_agent_kind_marker(&read_text(file)))
}
fn plan_kind_stamps(data: &Path, facts: &Facts) -> (Vec<String>, Vec<String>) {
    let agents_root = data.join("agents");
    let bots_root = data.join(BOTS_DIR);
    let split = read_manifest_now(&bots_root);
    let delegated = delegated_agent_ids(data);
    let (mut stamp, mut restore): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    for id in sub_dirs(&agents_root) {
        if id.starts_with('.') || id == "lead" || facts.hidden.contains(&id) || STARTERS.contains(&id.as_str()) || OFF_ROSTER_EXTRA.contains(&id.as_str()) {
            continue;
        }
        if facts.shipped.join("agents").join(&id).join("AGENT.md").exists() {
            continue;
        }
        let dir = agents_root.join(&id);
        let Some(file) = definition_file(&dir) else { continue };
        let (frontmatter, body) = read_document(&read_text(&file));
        // A split bot is judged on its bots/ copy, before the explicit-kind skip: an interrupted restore may
        // already have stamped agents/<id> while bots/<id> is still there, and the next run must finish it.
        if split.is_some() && bots_root.join(&id).exists() {
            let bot_kind = definition_file(&bots_root.join(&id)).map(|bot_file| read_document(&read_text(&bot_file)).0.get("kind").cloned());
            if delegated.contains(&id) && !bot_kind.as_ref().is_some_and(|kind| truthy(kind.as_ref())) {
                restore.push(id);
            }
            continue;
        }
        if truthy(frontmatter.get("kind")) {
            continue;
        }
        if split.as_ref().is_some_and(|split| strings(split.get("bots")).contains(&id)) {
            continue;
        }
        let bot = evidence_kind(facts, &id, frontmatter.get("kind"), &manifest_of(&dir), &body).as_deref() == Some("bot");
        if !bot || delegated.contains(&id) {
            stamp.push(id);
        }
    }
    (stamp, restore)
}
/// The bot's files (edited since the split) are the definition to keep; its route is returned for the config.
fn restore_bot(lane: &InLane<DurabilityIo>, bots_root: &Path, agents_root: &Path, id: &str) -> io::Result<Option<Value>> {
    let (source, target) = (bots_root.join(id), agents_root.join(id));
    copy_dir(&source, &target)?;
    let route = read_json(&source.join("agent.json")).and_then(|manifest| manifest.get("route").cloned());
    if let Some(mut manifest) = read_json(&target.join("agent.json")) {
        for key in KIND_STORE_ONLY_KEYS {
            manifest.shift_remove(key);
        }
        write_plain_json(lane, &target.join("agent.json"), &manifest)?;
    }
    Ok(complete_route(route.as_ref()))
}
/// The first half of `migrateAgentKinds`, under the lock: the stamps are written, and each bot to bring back has its
/// files copied to `agents/<id>`. The caller stores each returned route in the config and calls [`finish_kind_stamp`];
/// a failure writes no record, so the next start retries (every step is idempotent).
pub fn stamp_agent_kinds(lane: &InLane<DurabilityIo>, data: &Path, facts: &Facts, backup: &dyn Fn(&InLane<DurabilityIo>)) -> KindStage {
    let opts = state::LockOpts { timeout: Some(LOCK_WAIT), ..Default::default() };
    let staged = state::with_lock(lane, &data.join(LOCK_FILE), &opts, || -> io::Result<KindStage> {
        if read_json(&data.join(KIND_RECORD)).is_some_and(|record| record.get("version").and_then(Value::as_i64) == Some(KIND_VERSION)) {
            return Ok(KindStage { skipped: true, ..Default::default() });
        }
        let agents_root = data.join("agents");
        let bots_root = data.join(BOTS_DIR);
        let (mut stamp, restore) = plan_kind_stamps(data, facts);
        if !stamp.is_empty() || !restore.is_empty() {
            backup(lane);
        }
        for id in &stamp {
            if let Some(file) = definition_file(&agents_root.join(id)) {
                stamp_file(lane, &file)?;
            }
        }
        let mut restoring = Vec::new();
        for id in restore {
            let route = restore_bot(lane, &bots_root, &agents_root, &id)?;
            restoring.push((id, route));
        }
        stamp.sort();
        Ok(KindStage { stamped: stamp, restore: restoring, ..Default::default() })
    });
    match staged {
        Ok(Ok(stage)) => stage,
        Ok(Err(error)) => {
            tracing::warn!("[agent-kind] migration failed; it is retried next start: {error}");
            KindStage { failed: true, ..Default::default() }
        }
        Err(error) => {
            tracing::warn!("[agent-kind] migration failed; it is retried next start: {error}");
            KindStage { failed: true, ..Default::default() }
        }
    }
}
/// The second half of `migrateAgentKinds`, under the lock: for each restored bot the split manifest forgets it, its
/// `agents/<id>` is stamped and only then is `bots/<id>` deleted, which is what ends the restore; then the record is
/// written.
pub fn finish_kind_stamp(lane: &InLane<DurabilityIo>, data: &Path, stage: &KindStage, now_iso: &str) -> KindReport {
    let opts = state::LockOpts { timeout: Some(LOCK_WAIT), ..Default::default() };
    let done = state::with_lock(lane, &data.join(LOCK_FILE), &opts, || -> io::Result<KindReport> {
        let (agents_root, bots_root) = (data.join("agents"), data.join(BOTS_DIR));
        let mut split = read_manifest_now(&bots_root);
        let mut restored = Vec::new();
        for (id, _) in &stage.restore {
            if let Some(split) = split.as_mut() {
                let mut copies = split.get("copies").and_then(Value::as_object).cloned().unwrap_or_default();
                copies.shift_remove(id);
                let bots: Vec<String> = strings(split.get("bots")).into_iter().filter(|bot| bot != id).collect();
                split.insert("bots".into(), Value::from(bots));
                split.insert("copies".into(), Value::Object(copies));
                write_json(lane, &bots_root.join(MANIFEST), &Value::Object(split.clone()))?;
            }
            if let Some(file) = definition_file(&agents_root.join(id)) {
                stamp_file(lane, &file)?;
            }
            remove_best_effort(&bots_root.join(id));
            restored.push(id.clone());
        }
        restored.sort();
        let record = serde_json::json!({ "version": KIND_VERSION, "completedAt": now_iso, "stamped": stage.stamped, "restored": restored });
        write_json(lane, &data.join(KIND_RECORD), &record)?;
        Ok(KindReport { stamped: stage.stamped.clone(), restored, ..Default::default() })
    });
    match done {
        Ok(Ok(report)) => report,
        Ok(Err(error)) => {
            tracing::warn!("[agent-kind] migration failed; it is retried next start: {error}");
            KindReport { failed: true, ..Default::default() }
        }
        Err(error) => {
            tracing::warn!("[agent-kind] migration failed; it is retried next start: {error}");
            KindReport { failed: true, ..Default::default() }
        }
    }
}

/// How a run of the Mixy `AGENT.md` -> `rules/bot-mode/MIXY.md` migration ended.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct MixyBodyReport {
    pub migrated: bool,
    pub failed: bool,
}

/// One-time migration from Mixy's identity-folder `AGENT.md` into `<data>/rules/bot-mode/MIXY.md`:
/// writes `(current effective MIXY.md) + blank line + legacy text`, then removes the old `AGENT.md`.
/// Any failure leaves the old file in place for the next start.
pub fn migrate_mixy_agent_body(lane: &InLane<DurabilityIo>, data: &Path, shipped: &Path) -> MixyBodyReport {
    let opts = state::LockOpts { timeout: Some(LOCK_WAIT), ..Default::default() };
    let outcome = state::with_lock(lane, &data.join(LOCK_FILE), &opts, || -> io::Result<bool> {
        let identity_dir =
            if read_manifest_now(&data.join(BOTS_DIR)).is_some() { data.join(BOTS_DIR).join(MIXY_BOT_ID) } else { data.join("agents").join("lead") };
        let legacy_path = identity_dir.join(super::lead::AGENT_FILE);
        let bytes = match std::fs::read(&legacy_path) {
            Ok(bytes) => bytes,
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return Ok(false),
            Err(error) => return Err(error),
        };
        let raw = match super::lead::decode_rule_bytes(&bytes) {
            Ok(text) => text,
            Err("empty") => return Ok(false),
            Err(problem) => return Err(io::Error::new(io::ErrorKind::InvalidData, format!("legacy AGENT.md cannot be migrated ({problem})"))),
        };
        let normalized = raw.replace("\r\n", "\n");
        let legacy = mixdog_js::js_trim(&normalized);
        if legacy.is_empty() {
            return Ok(false);
        }
        let (_, user_rule) = super::lead::mixy_rule_paths(shipped, data);
        super::lead::lock_rule(&user_rule, || {
            adopt_agent_mode_rule(lane, data, &user_rule)?;
            // An override that exists but cannot be read is the user's text too: leave both files for a person to fix.
            let previous = match std::fs::read(&user_rule) {
                Ok(bytes) => Some(bytes),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            };
            if let Some(Err(problem)) = previous.as_deref().map(super::lead::decode_rule_bytes)
                && problem != "empty"
            {
                return Err(io::Error::new(io::ErrorKind::InvalidData, format!("MIXY.md override cannot take the legacy text ({problem})")));
            }
            let current = super::lead::effective_mixy_rule(shipped, data);
            let combined = if current.is_empty() { format!("{legacy}\n") } else { format!("{current}\n\n{legacy}\n") };
            if combined.len() > super::lead::LEAD_FILE_MAX_BYTES {
                return Err(io::Error::other("combined MIXY.md override is larger than 256 KB"));
            }
            state::write_file(lane, &user_rule, combined.as_bytes(), &super::edit::definition_write())
                .map(|_| ())
                .map_err(|error| io::Error::other(error.to_string()))?;
            match std::fs::remove_file(&legacy_path) {
                Ok(()) => Ok(true),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
                Err(error) => {
                    // Roll back so the next start does not append the legacy text a second time.
                    if let Some(prev) = previous {
                        let _ = state::write_file(lane, &user_rule, &prev, &state::Opts { mode: 0o644, ..Default::default() });
                    } else {
                        let _ = std::fs::remove_file(&user_rule);
                    }
                    Err(error)
                }
            }
        })
    });
    match outcome {
        Ok(Ok(migrated)) => MixyBodyReport { migrated, failed: false },
        Ok(Err(error)) => {
            tracing::warn!("[mixy-body] migration failed; it is retried next start: {error}");
            MixyBodyReport { migrated: false, failed: true }
        }
        Err(error) => {
            tracing::warn!("[mixy-body] migration failed; it is retried next start: {error}");
            MixyBodyReport { migrated: false, failed: true }
        }
    }
}

/// Mixy's rule edited before its folder became `bot-mode` (`agent-mode/MIXY.md`), taken over with its backup while the
/// new path has none: the legacy text then joins the user's edit whether this or the shared-rule migration, which
/// moves the same file under the same lock, runs first.
fn adopt_agent_mode_rule(lane: &InLane<DurabilityIo>, data: &Path, user_rule: &Path) -> io::Result<()> {
    let backup = |path: &Path| {
        let mut backup = path.as_os_str().to_owned();
        backup.push(".bak");
        PathBuf::from(backup)
    };
    let old = data.join("rules").join("agent-mode").join("MIXY.md");
    let (old_backup, new_backup) = (backup(&old), backup(user_rule));
    if user_rule.exists() || !(old.is_file() || old_backup.is_file()) {
        return Ok(());
    }
    if let Err(error) = std::fs::remove_file(&new_backup)
        && error.kind() != io::ErrorKind::NotFound
    {
        return Err(error);
    }
    if let Some(parent) = user_rule.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if old_backup.is_file() {
        state::rename_with_retry(lane, &old_backup, &new_backup)?;
    }
    if old.is_file() {
        state::rename_with_retry(lane, &old, user_rule)?;
    }
    Ok(())
}
