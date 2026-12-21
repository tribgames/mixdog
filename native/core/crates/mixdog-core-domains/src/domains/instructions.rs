//! The `instructions` domain: editable instruction texts (delegation modes, output styles,
//! shared rules, role prompts, and model rules), harness metadata (`harness.json`), harness
//! preview, and the instruction-files mode of the tool modules.
//!
//! Each shipped text has a same-named user file in the data dir that replaces it; saving text
//! equal to the shipped copy removes the user file so shipped updates keep flowing.

use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::PoisonError;

use async_trait::async_trait;
use mixdog_app_protocol::v2::params::InstructionsDeleteModelRuleParams;
use mixdog_app_protocol::v2::params::InstructionsDeleteProjectInstructionParams;
use mixdog_app_protocol::v2::params::InstructionsDeleteSystemRuleParams;
use mixdog_app_protocol::v2::params::InstructionsGetHarnessMetaParams;
use mixdog_app_protocol::v2::params::InstructionsGetInstructionFileParams;
use mixdog_app_protocol::v2::params::InstructionsHarnessToolLoading;
use mixdog_app_protocol::v2::params::InstructionsListHarnessToolsParams;
use mixdog_app_protocol::v2::params::InstructionsListInstructionFilesParams;
use mixdog_app_protocol::v2::params::InstructionsPreviewHarnessParams;
use mixdog_app_protocol::v2::params::InstructionsPreviewModelRuleMatchesParams;
use mixdog_app_protocol::v2::params::InstructionsResetHarnessCategoryParams;
use mixdog_app_protocol::v2::params::InstructionsResetInstructionFileParams;
use mixdog_app_protocol::v2::params::InstructionsSaveHarnessMetaParams;
use mixdog_app_protocol::v2::params::InstructionsSaveInstructionFileParams;
use mixdog_app_protocol::v2::params::InstructionsSaveModelRuleParams;
use mixdog_app_protocol::v2::params::InstructionsSaveProjectInstructionParams;
use mixdog_app_protocol::v2::params::InstructionsSaveSystemRuleParams;
use mixdog_app_protocol::v2::params::InstructionsSetInstructionFilesParams;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::Reply;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::service::Admit;
use mixdog_core_api::service::DomainService;
use mixdog_core_config::config::harness::COMMON_PROJECT_ID;
use mixdog_core_config::config::harness::COMMON_PROJECT_LABEL;
use mixdog_core_config::config::harness::HarnessMeta;
use mixdog_core_config::config::harness::ModelRuleSpec;
use mixdog_core_config::config::harness::ProjectInstructionSpec;
use mixdog_core_config::config::harness::SystemRuleSpec;
use mixdog_core_config::config::harness::backup_path;
use mixdog_core_config::config::harness::custom_system_rule_id_candidates;
use mixdog_core_config::config::harness::instruction_revision;
use mixdog_core_config::config::harness::is_custom_system_rule_id;
use mixdog_core_config::config::harness::list_custom_system_rule_ids;
use mixdog_core_config::config::harness::list_model_rule_ids;
use mixdog_core_config::config::harness::list_project_instruction_ids;
use mixdog_core_config::config::harness::list_shipped_model_rule_ids;
use mixdog_core_config::config::harness::load_harness_meta;
use mixdog_core_config::config::harness::model_rule_slug;
use mixdog_core_config::config::harness::new_custom_system_rule_id;
use mixdog_core_config::config::harness::normalize_rule_text;
use mixdog_core_config::config::harness::parse_model_rule;
use mixdog_core_config::config::harness::parse_project_instruction;
use mixdog_core_config::config::harness::parse_system_rule;
use mixdog_core_config::config::harness::project_instruction_path;
use mixdog_core_config::config::harness::project_instruction_slug;
use mixdog_core_config::config::harness::serialize_model_rule;
use mixdog_core_config::config::harness::serialize_project_instruction;
use mixdog_core_config::config::harness::serialize_system_rule;
use mixdog_core_config::config::harness::shipped_model_rules_dir;
use mixdog_core_config::config::harness::update_harness_meta;
use mixdog_core_config::config::harness::update_harness_meta_with;
use mixdog_core_config::config::harness::user_model_rules_dir;
use mixdog_core_config::config::harness::user_system_rule_path;
use mixdog_core_config::config::output_style::style_slug;
use mixdog_js::value_to_string;
use mixdog_rt::DurabilityIo;
use mixdog_rt::InteractiveIo;
use mixdog_rt::LaneTokens;
use mixdog_services::memory::project::MarkerRead;
use mixdog_services::memory::project::resolve_project_id_with;
use mixdog_store::registry::ensure_project_id_marker;
use mixdog_tools::policy::surface::ToolLoading;
use mixdog_workspace::catalog::canonical_directory;
use mixdog_workspace::pathguard::canonical;
use regex::Regex;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use mixdog_core_base::support::OpScopes;
use mixdog_core_base::support::coded;
use mixdog_core_base::support::decode;
use mixdog_core_base::support::failed;
use mixdog_core_base::support::holds_no_data;
use mixdog_core_base::support::io_failure;
use mixdog_core_base::support::is_js_space;
use mixdog_core_base::support::js_trim;
use mixdog_core_base::support::on_lane;
use mixdog_core_base::support::path_lock;
use mixdog_core_base::support::remove_file_forced;
use mixdog_core_base::support::write_atomic;
use mixdog_core_base::support::wrong_method;
use mixdog_core_config::tool_modules::ToolModules;
use mixdog_core_config::tool_modules::ToolModulesError;

const DOMAIN: &str = "instructions";
/// The code (and the message prefix) of a write or reset against a moved-on state.
const CONFLICT: &str = "INSTRUCTION_FILE_CONFLICT";
/// The agent editor's text limit.
const FILE_MAX_BYTES: usize = 256 * 1024;
const GROUPS: [&str; 6] = ["delegation", "outputStyle", "shared", "role", "model", "project"];
const HARNESS_CATEGORIES: [&str; 7] = ["system", "model", "tools", "style", "mode", "flow", "roles"];
const MODES: [&str; 4] = ["none", "focused", "balanced", "swarm"];
const STYLES: [(&str, &str); 5] =
    [("detailed", "Detailed"), ("simple", "Simple"), ("minimal", "Minimal"), ("extreme-minimal", "Extreme Minimal"), ("common", "Shared Output Format")];
const ROLES: [(&str, &str, &str); 2] = [("lead", "Lead", "lead/LEAD.md"), ("agent", "Agent", "agent/AGENT.md")];
/// Built-in agents' own files, edited from their workflow dialogs and Mixy's profile: resolvable as `role` items but
/// kept out of the roles list and its category reset.
const BUILTIN_AGENT_FILES: [(&str, &str, &str); 9] = [
    ("lead-identity", "Lead Identity", "lead/identity.md"),
    ("lead-persona", "Lead Persona", "lead/PERSONA.md"),
    ("mixy", "Mixy", "bot-mode/MIXY.md"),
    ("explorer", "Explorer", "agent/EXPLORER.md"),
    ("explorer-persona", "Explorer Persona", "agent/EXPLORER_PERSONA.md"),
    ("maintainer", "Maintainer", "agent/MAINTAINER.md"),
    ("maintainer-persona", "Maintainer Persona", "agent/MAINTAINER_PERSONA.md"),
    ("web-search", "Web Search", "agent/WEB_SEARCH.md"),
    ("web-search-persona", "Web Search Persona", "agent/WEB_SEARCH_PERSONA.md"),
];
/// The shared rule that took over the bot conduct once kept as the `bot` role file (`agent-mode/AGENT_MODE.md`).
const BOT_MODE_RULE: &str = "90-bot-mode";
/// Shared rules renumbered so the rules every session gets come first and the ones a tool or session kind switches
/// follow: a user's edit, switch and order move to the new id.
const SHARED_RULE_RENAMES: [(&str, &str); 20] = [
    ("30-exploration", "15-exploration"),
    ("35-implementation", "20-implementation"),
    ("40-editing", "25-editing"),
    ("45-destructive", "30-destructive"),
    ("50-execution", "35-execution"),
    ("60-verification", "40-verification"),
    ("70-delivery", "45-delivery"),
    ("15-skills", "50-skills"),
    ("25-plan", "52-plan"),
    ("20-research", "54-research"),
    ("06-explore-calls", "56-explore-calls"),
    ("31-explore-scope", "58-explore-scope"),
    ("32-agents", "60-agents"),
    ("39-edit-authoring", "62-edit-authoring"),
    ("38-patch-authoring", "64-patch-authoring"),
    ("46-worktrees", "66-worktrees"),
    ("71-showing-visuals", "68-showing-visuals"),
    ("79-recall", "70-recall"),
    ("80-memory", "72-memory"),
    ("72-bot-mode", BOT_MODE_RULE),
];
/// Rule files whose folder was renamed (`agent-mode/` became `bot-mode/`): a user's edit moves to the new path.
const RULE_FILE_RENAMES: [(&str, &str); 1] = [("agent-mode/MIXY.md", "bot-mode/MIXY.md")];

/// Where the texts live.
#[derive(Clone, Debug)]
pub struct InstructionPaths {
    /// Shipped `<mode>.md` files (`<install>/orchestration`).
    pub shipped_orchestration: PathBuf,
    /// Shipped `<id>.md` output styles (`<install>/output-styles`).
    pub shipped_output_styles: PathBuf,
    /// Shipped rule files (`<install>/rules`).
    pub shipped_rules: PathBuf,
    /// The data dir; user files live under `orchestration/`, `output-styles/`, and `rules/`.
    pub data_dir: PathBuf,
}

/// What follows a changed text: the prompt-rules and context-status caches are dropped and
/// the agent profile change is published (`announce()` of the Node API).
#[async_trait]
pub trait InstructionsChanged: Send + Sync {
    async fn changed(&self);
}

/// Parameters for [`HarnessPreview::preview`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HarnessPreviewRequest {
    pub role: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub project_id: Option<String>,
}

/// Composes a preview of the effective harness prompt (`instructions/previewHarness`), lists
/// the live tool catalog (`instructions/listHarnessTools`) and the configured routes a model rule
/// reaches (`instructions/previewModelRuleMatches`).
#[async_trait]
pub trait HarnessPreview: Send + Sync {
    async fn preview(&self, request: HarnessPreviewRequest) -> Result<Value, String>;
    async fn list_tools(&self) -> Result<Value, String> {
        Ok(Value::Array(Vec::new()))
    }
    /// `{ routes: [{ role, agentId?, name?, fallback, provider, model, languageUnknown }], count, staleProviders, staleModels }`.
    async fn model_rule_matches(&self, _query: InstructionsPreviewModelRuleMatchesParams) -> Result<Value, String> {
        Ok(json!({ "routes": [], "count": 0, "staleProviders": [], "staleModels": [] }))
    }
}

/// The instruction-files mode of the tool modules (setInstructionFiles).
#[async_trait]
pub trait InstructionFilesMode: Send + Sync {
    async fn set(&self, mode: &str) -> Result<Value, ToolModulesError>;
    /// The current tool-module settings, which a duplicate request answers.
    async fn current(&self) -> Value;
}

#[async_trait]
impl InstructionFilesMode for ToolModules {
    async fn set(&self, mode: &str) -> Result<Value, ToolModulesError> {
        self.set_instruction_files(mode).await
    }

    async fn current(&self) -> Value {
        self.settings().await
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    Delegation,
    OutputStyle,
    Shared,
    Role,
    Model,
    Project,
}

#[derive(Clone)]
struct Item {
    group: Group,
    id: String,
    label: String,
    shipped: PathBuf,
    user: PathBuf,
}

fn mode_label(mode: &str) -> &'static str {
    match mode {
        "none" => "Solo",
        "focused" => "Focused",
        "balanced" => "Balanced",
        _ => "Swarm",
    }
}

fn frontmatter() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^---[ \t]*\r?\n(?s:.*?)\r?\n---[ \t]*(?:\r?\n|$)").expect("static pattern"))
}

fn meta_block() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^---\r?\n((?s:.*?))\r?\n---").expect("static pattern"))
}

fn body_of_style(text: &str) -> String {
    js_trim(&frontmatter().replace(text, "")).to_owned()
}

/// What a shared rule's frontmatter requires: `tools`, any one of which the session may call, and `for`, the sessions
/// it is written for (`bots`: bot mode).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SharedRuleCondition {
    pub tools: Vec<String>,
    pub roles: Vec<String>,
}

pub fn shared_rule_condition(markdown: &str) -> SharedRuleCondition {
    let mut condition = SharedRuleCondition::default();
    let Some(block) = meta_block().captures(markdown) else {
        return condition;
    };
    let list = |value: &str| value.split(',').map(js_trim).filter(|name| !name.is_empty()).map(str::to_owned).collect();
    for line in block[1].lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        match js_trim(key) {
            "tools" => condition.tools = list(js_trim(value)),
            "for" => condition.roles = list(js_trim(value)),
            _ => {}
        }
    }
    condition
}

/// Carries a user's shared-rule state to the current ids, once: edited texts of renumbered rules, of the retired
/// `bot` role file and of rule files in a renamed folder move to their new files, and switched-off or reordered rules
/// keep their state under the new ids.
pub async fn migrate_shared_rules(data_dir: PathBuf, tokens: &LaneTokens) -> Result<(), CoreError> {
    on_lane(tokens.durability_io, &mixdog_rt::CancellationToken::new(), move |lane| {
        let move_error = move_shared_rule_files(lane, &data_dir).err();
        let meta_error = update_harness_meta(lane, &data_dir, rename_shared_ids).err().map(bad_argument);
        match move_error.or(meta_error) {
            Some(error) => Err(error),
            None => Ok(()),
        }
    })
    .await?
}

fn move_shared_rule_files(lane: &mixdog_rt::InLane<DurabilityIo>, data_dir: &Path) -> Result<(), CoreError> {
    let shared = data_dir.join("rules").join("shared");
    let mut first_error = None;
    for (old, new) in SHARED_RULE_RENAMES {
        if let Err(error) = move_user_file(lane, &shared.join(format!("{old}.md")), &shared.join(format!("{new}.md")))
            && first_error.is_none()
        {
            first_error = Some(error);
        }
    }
    if let Err(error) = move_user_file(lane, &data_dir.join("rules").join("agent-mode").join("AGENT_MODE.md"), &shared.join(format!("{BOT_MODE_RULE}.md")))
        && first_error.is_none()
    {
        first_error = Some(error);
    }
    let rules = data_dir.join("rules");
    for (old, new) in RULE_FILE_RENAMES {
        if let Err(error) = move_user_file(lane, &rules.join(old), &rules.join(new))
            && first_error.is_none()
        {
            first_error = Some(error);
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn rename_shared_ids(meta: &mut HarnessMeta) {
    let renamed = |id: &str| SHARED_RULE_RENAMES.iter().find(|(old, _)| *old == id).map(|(_, new)| *new);
    for block in &mut meta.disabled_blocks {
        if block == "role/bot" {
            *block = format!("shared/{BOT_MODE_RULE}");
        } else if let Some(new) = block.strip_prefix("shared/").and_then(renamed) {
            *block = format!("shared/{new}");
        }
    }
    for id in meta.order.get_mut("shared").into_iter().flatten() {
        if let Some(new) = renamed(id) {
            *id = new.to_owned();
        }
    }
}

/// Moves a user's file and its backup from `from` to `to`, once: a file already at `to` wins and the stale one goes, so
/// a later reset cannot bring it back.
#[allow(clippy::disallowed_methods, reason = "body of a durability-io lane job")]
fn move_user_file(lane: &mixdog_rt::InLane<DurabilityIo>, from: &Path, to: &Path) -> Result<(), CoreError> {
    let (from_backup, to_backup) = (backup_path(from), backup_path(to));
    if !from.is_file() && !from_backup.is_file() {
        return Ok(());
    }
    locked(to, || {
        if to.exists() {
            return remove_with_backup(from);
        }
        // Drop any orphaned backup beside an absent target so it cannot attach to the moved file or block rename on Windows.
        remove_file_forced(&to_backup).map_err(|e| io_failure(DOMAIN, &e))?;
        let move_if_there = |source: &Path, target: &Path| if source.is_file() { mixdog_statefile::rename_with_retry(lane, source, target) } else { Ok(()) };
        to.parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| move_if_there(&from_backup, &to_backup))
            .and_then(|()| move_if_there(from, to))
            .map_err(|error| failed(DOMAIN, format!("moving {}: {error}", from.display())))
    })
}

/// A shared rule's text without its frontmatter.
pub fn shared_rule_body(markdown: &str) -> String {
    body_of_style(markdown)
}

/// The id `outputStyleMetaFromMarkdown(text, "<file_id>.md")` assigns, `None` where it
/// yields no style (the shared partial or an unusable id).
fn style_id_of(markdown: &str, file_id: &str) -> Option<String> {
    let mut meta: Map<String, Value> = Map::new();
    if let Some(block) = meta_block().captures(markdown) {
        for line in block[1].split(['\n']) {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
                continue;
            }
            let value = js_trim(value);
            let value = value.strip_prefix(['\'', '"']).unwrap_or(value);
            let value = value.strip_suffix(['\'', '"']).unwrap_or(value);
            meta.insert(key.to_owned(), Value::String(js_trim(value).to_owned()));
        }
    }
    let file_id = style_slug(file_id);
    let partial = meta.get("partial").and_then(Value::as_str).is_some_and(|raw| matches!(js_trim(raw).to_lowercase().as_str(), "true" | "1" | "yes" | "on"));
    if file_id == "common" || partial {
        return None;
    }
    let named = meta.get("name").and_then(Value::as_str).map(style_slug).unwrap_or_default();
    let id = if named.is_empty() { file_id } else { named };
    (!id.is_empty()).then_some(id)
}

/// `decodeInstructionFile`: the text, or why the bytes cannot serve.
pub fn decode_file(bytes: &[u8]) -> Result<String, &'static str> {
    if bytes.len() > FILE_MAX_BYTES {
        return Err("too-large");
    }
    if holds_no_data(bytes) {
        return Err("empty");
    }
    if bytes.contains(&0) {
        return Err("not-text");
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "not-text")?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(text).to_owned())
}

/// What `readInstructionFile` finds.
enum Found {
    Absent,
    Problem(&'static str),
    Text(String),
}

#[allow(clippy::disallowed_methods, reason = "body of the lane jobs that read an item's state")]
fn read_instruction_file(path: &Path) -> Found {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
            return Found::Absent;
        }
        Err(_) => return Found::Problem("unreadable"),
    };
    if !meta.is_file() {
        return Found::Problem("unreadable");
    }
    let Ok(bytes) = std::fs::read(path) else {
        return Found::Problem("unreadable");
    };
    match decode_file(&bytes) {
        Ok(text) => Found::Text(text.replace("\r\n", "\n").trim_end_matches(is_js_space).to_owned()),
        Err(problem) => Found::Problem(problem),
    }
}

#[allow(clippy::disallowed_methods, reason = "body of the lane jobs that list shipped shared rules")]
fn shipped_shared_ids(shipped_rules: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(shipped_rules.join("shared")) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if let Some(stem) = name.strip_suffix(".md")
            && !stem.is_empty()
            && !stem.contains('/')
            && !stem.contains('\\')
        {
            ids.push(stem.to_owned());
        }
    }
    ids.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    ids
}

fn heading_label(path: &Path, fallback: &str) -> String {
    if let Found::Text(text) = read_instruction_file(path) {
        for line in text.lines() {
            if let Some(title) = line.strip_prefix("# ") {
                let title = js_trim(title);
                if !title.is_empty() {
                    return title.to_owned();
                }
            }
        }
    }
    fallback.to_owned()
}

fn remove_with_backup(path: &Path) -> Result<(), CoreError> {
    remove_file_forced(&backup_path(path)).map_err(|e| io_failure(DOMAIN, &e))?;
    remove_file_forced(path).map_err(|e| io_failure(DOMAIN, &e))
}

/// Read raw: typed `Option<_>` fields fold JSON `null` into absent, while `assert_current` keeps `null` distinct.
fn raw_expected_revision(container: Option<&Value>) -> Option<Value> {
    container.and_then(|value| value.get("expectedRevision")).cloned()
}

impl Item {
    /// A user-created system rule: no shipped text behind it, its label in its own frontmatter.
    fn is_custom_system(&self) -> bool {
        self.group == Group::Shared && is_custom_system_rule_id(&self.id)
    }

    fn custom_system_state(&self) -> Value {
        let user = read_instruction_file(&self.user);
        let user_text = match &user {
            Found::Text(text) if !text.is_empty() => Some(text.as_str()),
            _ => None,
        };
        let spec = parse_system_rule(user_text.unwrap_or_default(), &self.id);
        let usable = !spec.body.is_empty();
        let problem: Option<&str> = match (&user, usable) {
            (Found::Absent, _) | (_, true) => None,
            (Found::Problem(problem), false) => Some(problem),
            (Found::Text(_), false) => Some("empty"),
        };
        let digest_body = if usable { user_text.unwrap_or_default() } else { "" };
        let revision = instruction_revision(usable, problem, digest_body);
        let mut state = Map::new();
        state.insert("group".into(), json!("shared"));
        state.insert("id".into(), json!(self.id));
        state.insert("label".into(), json!(spec.label));
        state.insert("body".into(), json!(spec.body));
        state.insert("defaultBody".into(), json!(""));
        state.insert("userOverride".into(), json!(!matches!(user, Found::Absent)));
        state.insert("modified".into(), json!(usable));
        state.insert("custom".into(), json!(true));
        if let Some(problem) = problem {
            state.insert("problem".into(), json!(problem));
        }
        if !matches!(user, Found::Absent) {
            state.insert("path".into(), json!(self.user.to_string_lossy()));
        }
        state.insert("revision".into(), json!(revision));
        Value::Object(state)
    }

    fn body(&self, text: &str) -> String {
        match self.group {
            Group::Delegation | Group::Role => text.to_owned(),
            Group::Shared | Group::OutputStyle => body_of_style(text),
            Group::Model => parse_model_rule(text, &self.id).body,
            Group::Project => parse_project_instruction(text, &self.id).body,
        }
    }

    fn accepts(&self, text: &str) -> bool {
        match self.group {
            Group::Delegation | Group::Shared | Group::Role | Group::Model | Group::Project => true,
            Group::OutputStyle if self.id == "common" => true,
            Group::OutputStyle => style_id_of(text, &self.id).as_deref() == Some(self.id.as_str()),
        }
    }

    /// The bytes written for `body`: preserves shipped frontmatter for output styles and existing
    /// frontmatter for model rules and project instructions.
    fn file(&self, body: &str, shipped_text: &str, user_text: Option<&str>) -> String {
        match self.group {
            Group::Shared if self.is_custom_system() => {
                let mut spec = parse_system_rule(user_text.unwrap_or_default(), &self.id);
                spec.body = body.to_owned();
                serialize_system_rule(&spec)
            }
            Group::Delegation | Group::Shared | Group::Role => format!("{body}\n"),
            Group::OutputStyle => {
                let head = frontmatter().find(shipped_text).map_or("", |m| m.as_str()).trim_end_matches(is_js_space);
                if head.is_empty() { format!("{body}\n") } else { format!("{head}\n\n{body}\n") }
            }
            Group::Model => {
                let base = user_text.filter(|text| !text.is_empty()).unwrap_or(shipped_text);
                let mut spec = parse_model_rule(base, &self.id);
                spec.id = self.id.clone();
                spec.body = body.to_owned();
                serialize_model_rule(&spec)
            }
            Group::Project => {
                let mut spec = parse_project_instruction(user_text.unwrap_or_default(), &self.id);
                spec.id = self.id.clone();
                spec.body = body.to_owned();
                serialize_project_instruction(&spec)
            }
        }
    }

    /// `stateOf`.
    fn state(&self) -> Value {
        if self.is_custom_system() {
            return self.custom_system_state();
        }
        if self.group == Group::Project {
            let user = read_instruction_file(&self.user);
            let user_text = match &user {
                Found::Text(text) if !text.is_empty() => Some(text.as_str()),
                _ => None,
            };
            let mut spec = parse_project_instruction(user_text.unwrap_or_default(), &self.id);
            spec.id = self.id.clone();
            let usable = !spec.body.is_empty();
            let problem: Option<&str> = match (&user, usable) {
                (Found::Absent, _) | (_, true) => None,
                (Found::Problem(problem), false) => Some(problem),
                (Found::Text(_), false) => Some("empty"),
            };
            let digest_body = if usable { user_text.unwrap_or_default() } else { "" };
            let revision = instruction_revision(usable, problem, digest_body);
            let mut state = Map::new();
            state.insert("group".into(), json!("project"));
            state.insert("id".into(), json!(self.id));
            state.insert("label".into(), json!(spec.label));
            state.insert("body".into(), json!(spec.body));
            state.insert("defaultBody".into(), json!(""));
            state.insert("userOverride".into(), json!(!matches!(user, Found::Absent)));
            state.insert("modified".into(), json!(usable));
            state.insert("shipped".into(), json!(false));
            state.insert("custom".into(), json!(self.id != COMMON_PROJECT_ID));
            if let Some(path) = spec.path {
                state.insert("path".into(), json!(path));
            }
            if let Some(problem) = problem {
                state.insert("problem".into(), json!(problem));
            }
            state.insert("revision".into(), json!(revision));
            return Value::Object(state);
        }
        let shipped_found = read_instruction_file(&self.shipped);
        let shipped_exists = matches!(shipped_found, Found::Text(_));
        let shipped_text = match shipped_found {
            Found::Text(text) => text,
            _ => String::new(),
        };
        let default_body = self.body(&shipped_text);
        let user = read_instruction_file(&self.user);
        let user_text = match &user {
            Found::Text(text) if !text.is_empty() => Some(text.as_str()),
            _ => None,
        };
        let accepted = user_text.is_some_and(|text| self.accepts(text));
        let user_body = match user_text {
            Some(text) if accepted && self.group == Group::Shared => text.to_owned(),
            Some(text) if accepted => self.body(text),
            _ => String::new(),
        };
        let usable = !user_body.is_empty();
        let problem: Option<&str> = match (&user, usable) {
            (Found::Absent, _) | (_, true) => None,
            (Found::Problem(problem), false) => Some(problem),
            (Found::Text(_), false) => Some(if accepted { "empty" } else { "invalid" }),
        };
        let body = if usable { user_body.clone() } else { default_body.clone() };
        let active_model_spec = if self.group == Group::Model {
            let active_text = if usable { user_text.unwrap_or_default() } else { shipped_text.as_str() };
            Some(parse_model_rule(active_text, &self.id))
        } else {
            None
        };
        let label = active_model_spec.as_ref().map_or_else(|| self.label.clone(), |spec| spec.label.clone());
        let modified = if self.group == Group::Model {
            if shipped_exists { usable && normalize_rule_text(user_text.unwrap_or_default()) != normalize_rule_text(&shipped_text) } else { usable }
        } else {
            usable && normalize_rule_text(&user_body) != normalize_rule_text(&default_body)
        };
        let digest_body = if self.group == Group::Model { if usable { user_text.unwrap_or_default() } else { shipped_text.as_str() } } else { body.as_str() };
        let revision = instruction_revision(usable, problem, digest_body);
        let mut state = Map::new();
        state.insert("group".into(), json!(self.group_name()));
        state.insert("id".into(), json!(self.id));
        state.insert("label".into(), json!(label));
        state.insert("body".into(), json!(body));
        state.insert("defaultBody".into(), json!(default_body));
        state.insert("userOverride".into(), json!(!matches!(user, Found::Absent)));
        state.insert("modified".into(), json!(modified));
        if let Some(spec) = active_model_spec {
            state.insert("shipped".into(), json!(shipped_exists));
            state.insert("provider".into(), json!(spec.provider));
            state.insert("model".into(), json!(spec.model));
            state.insert("language".into(), json!(spec.language));
            state.insert("role".into(), json!(spec.role));
        }
        if self.group == Group::Shared {
            let condition = shared_rule_condition(&shipped_text);
            if !condition.tools.is_empty() {
                state.insert("tools".into(), json!(condition.tools));
            }
            if !condition.roles.is_empty() {
                state.insert("for".into(), json!(condition.roles));
            }
        }
        if let Some(problem) = problem {
            state.insert("problem".into(), json!(problem));
        }
        if !matches!(user, Found::Absent) {
            state.insert("path".into(), json!(self.user.to_string_lossy()));
        }
        state.insert("revision".into(), json!(revision));
        Value::Object(state)
    }

    fn group_name(&self) -> &'static str {
        match self.group {
            Group::Delegation => "delegation",
            Group::OutputStyle => "outputStyle",
            Group::Shared => "shared",
            Group::Role => "role",
            Group::Model => "model",
            Group::Project => "project",
        }
    }
}

fn validate_model_slug(raw: &str) -> Result<String, CoreError> {
    let trimmed = js_trim(raw);
    model_rule_slug(trimmed).filter(|slug| slug == trimmed).ok_or_else(|| {
        bad_argument(
            "model rule id must be a lowercase hyphenated slug starting with a letter or digit (letters, digits, '-', '.'; no '..' or trailing '.')".into(),
        )
    })
}

fn validate_project_slug(raw: &str) -> Result<String, CoreError> {
    let trimmed = js_trim(raw);
    project_instruction_slug(trimmed).filter(|slug| slug == trimmed).ok_or_else(|| {
        bad_argument(
            "project instruction id must be a lowercase hyphenated slug starting with a letter or digit (letters, digits, '-', '.'; no '..' or trailing '.')"
                .into(),
        )
    })
}

/// A project folder as `Catalog::add` takes it (an existing directory, canonical), never a drive root or the home
/// folder, whose markers every folder below would inherit; with the id its own `.mixdog/project.id` holds, `None`
/// when it has none yet. An ancestor's marker is never taken.
#[allow(clippy::disallowed_methods, reason = "body of a lane job")]
fn project_folder(project_path: &str) -> Result<(PathBuf, Option<String>), CoreError> {
    if !Path::new(project_path).is_absolute() {
        return Err(bad_argument(format!("project path \"{project_path}\" must be absolute")));
    }
    let folder =
        canonical_directory(Path::new(project_path), project_path).map_err(|error| bad_argument(format!("project path \"{project_path}\": {error}")))?;
    let home = std::env::home_dir().and_then(|home| canonical(&home).ok());
    if too_broad(&folder, home.as_deref()) {
        return Err(bad_argument(format!("\"{}\" is a drive root or the home folder, not a project", folder.display())));
    }
    let own = folder.join(".mixdog").join("project.id");
    let bytes = match std::fs::read(&own) {
        Ok(bytes) if !holds_no_data(&bytes) => bytes,
        Ok(_) => return Ok((folder, None)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok((folder, None)),
        Err(error) => return Err(bad_argument(format!("\"{}\" cannot be read: {error}", own.display()))),
    };
    // Parsed as a turn's prompt parses it; the walk ends at the folder itself.
    let held = resolve_project_id_with(&folder, |path| if path == own { MarkerRead::Present(bytes.clone()) } else { MarkerRead::Unreadable })
        .ok_or_else(|| bad_argument(format!("\"{}\" is marked as belonging to no project", folder.display())))?;
    Ok((folder, Some(held)))
}

fn too_broad(folder: &Path, home: Option<&Path>) -> bool {
    folder.parent().is_none() || home == Some(folder)
}

fn project_id_slug(held: &str, folder: &Path) -> Result<String, CoreError> {
    project_instruction_slug(held)
        .filter(|slug| slug != COMMON_PROJECT_ID)
        .ok_or_else(|| bad_argument(format!("the project id \"{held}\" of \"{}\" cannot name an instruction", folder.display())))
}

fn project_item(paths: &InstructionPaths, id: &str) -> Item {
    Item {
        group: Group::Project,
        id: id.to_owned(),
        label: if id == COMMON_PROJECT_ID { COMMON_PROJECT_LABEL.to_owned() } else { id.to_owned() },
        shipped: PathBuf::new(),
        user: project_instruction_path(&paths.data_dir, id),
    }
}

fn model_item(paths: &InstructionPaths, id: &str) -> Item {
    Item {
        group: Group::Model,
        id: id.to_owned(),
        label: id.to_owned(),
        shipped: shipped_model_rules_dir(&paths.shipped_rules).join(format!("{id}.md")),
        user: user_model_rules_dir(&paths.data_dir).join(format!("{id}.md")),
    }
}

fn shared_item(paths: &InstructionPaths, id: String) -> Item {
    let shipped = paths.shipped_rules.join("shared").join(format!("{id}.md"));
    Item { group: Group::Shared, label: heading_label(&shipped, &id), user: paths.data_dir.join("rules").join("shared").join(format!("{id}.md")), id, shipped }
}

fn role_item(paths: &InstructionPaths, id: &str, label: &str, rel: &str) -> Item {
    Item {
        group: Group::Role,
        id: id.to_owned(),
        label: label.to_owned(),
        shipped: paths.shipped_rules.join(rel),
        user: paths.data_dir.join("rules").join(rel),
    }
}

#[allow(clippy::disallowed_methods, reason = "body of the lane jobs that resolve an item on disk")]
fn resolve_item(paths: &InstructionPaths, group: &str, id: &str) -> Result<Item, CoreError> {
    match group {
        "delegation" => {
            if !MODES.contains(&id) {
                return Err(bad_argument(format!("orchestration mode must be one of {}", MODES.join(", "))));
            }
            Ok(Item {
                group: Group::Delegation,
                id: id.to_owned(),
                label: mode_label(id).to_owned(),
                shipped: paths.shipped_orchestration.join(format!("{id}.md")),
                user: paths.data_dir.join("orchestration").join(format!("{id}.md")),
            })
        }
        "outputStyle" => {
            let Some((_, label)) = STYLES.iter().find(|(style, _)| *style == id) else {
                let ids: Vec<&str> = STYLES.iter().map(|(style, _)| *style).collect();
                return Err(bad_argument(format!("output style must be one of {}", ids.join(", "))));
            };
            Ok(Item {
                group: Group::OutputStyle,
                id: id.to_owned(),
                label: (*label).to_owned(),
                shipped: paths.shipped_output_styles.join(format!("{id}.md")),
                user: paths.data_dir.join("output-styles").join(format!("{id}.md")),
            })
        }
        "shared" => {
            let custom = is_custom_system_rule_id(id) && user_system_rule_path(&paths.data_dir, id).exists();
            if !custom && !shipped_shared_ids(&paths.shipped_rules).iter().any(|candidate| candidate == id) {
                return Err(bad_argument(format!("shared rule \"{id}\" not found")));
            }
            Ok(shared_item(paths, id.to_owned()))
        }
        "role" => {
            let Some((id, label, rel)) = ROLES.iter().chain(BUILTIN_AGENT_FILES.iter()).find(|(role, _, _)| *role == id) else {
                let ids: Vec<&str> = ROLES.iter().chain(BUILTIN_AGENT_FILES.iter()).map(|(role, _, _)| *role).collect();
                return Err(bad_argument(format!("role instruction must be one of {}", ids.join(", "))));
            };
            Ok(role_item(paths, id, label, rel))
        }
        "model" => {
            let slug = validate_model_slug(id)?;
            let item = model_item(paths, &slug);
            if !item.shipped.is_file() && !item.user.exists() {
                return Err(bad_argument(format!("model rule \"{slug}\" not found")));
            }
            Ok(item)
        }
        "project" => {
            let slug = validate_project_slug(id)?;
            let item = project_item(paths, &slug);
            if slug != COMMON_PROJECT_ID && !item.user.exists() {
                return Err(bad_argument(format!("project instruction \"{slug}\" not found")));
            }
            Ok(item)
        }
        _ => Err(bad_argument(format!("instruction group must be one of {}", GROUPS.join(", ")))),
    }
}

fn collect_group_items(paths: &InstructionPaths, group: &str) -> Result<Vec<Item>, CoreError> {
    match group {
        "delegation" => MODES.iter().map(|mode| resolve_item(paths, "delegation", mode)).collect(),
        "outputStyle" => STYLES.iter().map(|(style, _)| resolve_item(paths, "outputStyle", style)).collect(),
        "shared" => Ok(shipped_shared_ids(&paths.shipped_rules)
            .into_iter()
            .chain(list_custom_system_rule_ids(&paths.data_dir))
            .map(|id| shared_item(paths, id))
            .collect()),
        "role" => Ok(ROLES.iter().map(|(id, label, rel)| role_item(paths, id, label, rel)).collect()),
        "model" => Ok(list_model_rule_ids(&paths.shipped_rules, &paths.data_dir).into_iter().map(|id| model_item(paths, &id)).collect()),
        "project" => Ok(list_project_instruction_ids(&paths.data_dir).into_iter().map(|id| project_item(paths, &id)).collect()),
        _ => Err(bad_argument(format!("instruction group must be one of {}", GROUPS.join(", ")))),
    }
}

/// `String(payload.field ?? '')`.
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        other => value_to_string(other),
    }
}

/// Runs `job` while holding the lock of `path`.
fn locked<T>(path: &Path, job: impl FnOnce() -> T) -> T {
    let lock = path_lock(path);
    let _held = lock.lock().unwrap_or_else(PoisonError::into_inner);
    job()
}

fn bad_argument(message: String) -> CoreError {
    failed(DOMAIN, message)
}

pub struct InstructionsService {
    paths: InstructionPaths,
    mode: Arc<dyn InstructionFilesMode>,
    changed: Arc<dyn InstructionsChanged>,
    preview: Arc<dyn HarnessPreview>,
    ops: OpScopes,
    interactive: InteractiveIo,
    durability: DurabilityIo,
}

impl InstructionsService {
    pub fn new(
        paths: InstructionPaths,
        mode: Arc<dyn InstructionFilesMode>,
        changed: Arc<dyn InstructionsChanged>,
        preview: Arc<dyn HarnessPreview>,
        ops: OpScopes,
        tokens: &LaneTokens,
    ) -> Arc<Self> {
        Arc::new(Self { paths, mode, changed, preview, ops, interactive: tokens.interactive_io, durability: tokens.durability_io })
    }

    /// A write or reset made against a state that has moved on is refused. Only an absent
    /// revision is exempt: `null` is `String(null)`, which matches no revision.
    fn assert_current(expected: Option<&Value>, before: &Value, id: &str) -> Result<(), CoreError> {
        let Some(expected) = expected else {
            return Ok(());
        };
        if value_to_string(expected) == before["revision"].as_str().unwrap_or_default() {
            return Ok(());
        }
        Err(coded(DOMAIN, CONFLICT, format!("{CONFLICT}: \"{id}\" changed since it was loaded")))
    }

    /// Empty-string `expectedRevision` requires the item not to exist yet (create-only).
    fn assert_current_for_upsert(expected: Option<&Value>, exists: bool, before: &Value, id: &str) -> Result<(), CoreError> {
        if matches!(expected, Some(Value::String(s)) if s.is_empty()) {
            if !exists {
                return Ok(());
            }
            return Err(coded(DOMAIN, CONFLICT, format!("{CONFLICT}: \"{id}\" already exists")));
        }
        Self::assert_current(expected, before, id)
    }

    async fn resolve(&self, req: &CoreRequest, group: &str, id: &str) -> Result<Item, CoreError> {
        let paths = self.paths.clone();
        let group = group.to_owned();
        let id = id.to_owned();
        on_lane(self.interactive, &req.ctx.cancel, move |_| resolve_item(&paths, &group, &id)).await?
    }

    async fn state(&self, req: &CoreRequest, item: Item) -> Result<Value, CoreError> {
        on_lane(self.interactive, &req.ctx.cancel, move |_| item.state()).await
    }

    async fn list(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: InstructionsListInstructionFilesParams = decode(req)?;
        if let Some(group) = params.group.as_deref()
            && !GROUPS.contains(&group)
        {
            return Err(bad_argument(format!("instruction group must be one of {}", GROUPS.join(", "))));
        }
        let paths = self.paths.clone();
        let group = params.group;
        on_lane(self.interactive, &req.ctx.cancel, move |_| {
            let mut items = Vec::new();
            match group.as_deref() {
                Some(only) => items.extend(collect_group_items(&paths, only)?),
                None => {
                    for name in GROUPS {
                        items.extend(collect_group_items(&paths, name)?);
                    }
                }
            }
            Ok(Value::Array(items.iter().map(Item::state).collect()))
        })
        .await?
    }

    async fn get(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: InstructionsGetInstructionFileParams = decode(req)?;
        let item = self.resolve(req, &params.group, &params.id).await?;
        self.state(req, item).await
    }

    async fn save(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: InstructionsSaveInstructionFileParams = decode(req)?;
        let input = &params.input;
        let group = js_string(&input["group"]);
        let id = js_string(&input["id"]);
        let item = self.resolve(req, &group, &id).await?;
        let body = js_trim(&js_string(&input["body"]).replace("\r\n", "\n")).to_owned();
        if body.is_empty() {
            return Err(bad_argument("instruction text must not be empty".into()));
        }
        if body.contains('\0') {
            return Err(bad_argument("instruction text must be plain text".into()));
        }
        let expected = input.get("expectedRevision").cloned();
        let target = item.clone();
        self.write_then_state(req, item, move |lane| Self::write_override(&target, &body, expected.as_ref(), lane)).await
    }

    /// Saves `body` as the user's copy, or drops the copy when it equals the shipped text so it follows the shipped version.
    /// The bytes that reach the disk must pass the reader's check, or the saved file would be ignored.
    fn write_override(item: &Item, body: &str, expected: Option<&Value>, lane: &mixdog_rt::InLane<mixdog_rt::DurabilityIo>) -> Result<(), CoreError> {
        locked(&item.user, || {
            let before = item.state();
            Self::assert_current(expected, &before, &item.id)?;
            let shipped_found = read_instruction_file(&item.shipped);
            let shipped_exists = matches!(shipped_found, Found::Text(_));
            let shipped_text = match shipped_found {
                Found::Text(text) => text,
                _ => String::new(),
            };
            let existing_user = match read_instruction_file(&item.user) {
                Found::Text(text) => Some(text),
                _ => None,
            };
            let rendered = item.file(body, &shipped_text, existing_user.as_deref());
            let equals_shipped = if item.group == Group::Project {
                false
            } else if item.group == Group::Model {
                shipped_exists && normalize_rule_text(&rendered) == normalize_rule_text(&shipped_text)
            } else {
                let default_body = before["defaultBody"].as_str().unwrap_or_default();
                normalize_rule_text(body) == normalize_rule_text(default_body)
            };
            if equals_shipped {
                return remove_with_backup(&item.user);
            }
            let bytes = rendered.into_bytes();
            if bytes.len() > FILE_MAX_BYTES {
                return Err(bad_argument("instruction text is larger than 256 KB".into()));
            }
            if let Err(problem) = decode_file(&bytes) {
                return Err(bad_argument(format!("instruction text cannot be saved ({problem})")));
            }
            write_atomic(lane, &item.user, &bytes, true).map_err(|e| io_failure(DOMAIN, &e))
        })
    }

    fn write_model_rule(
        item: &Item,
        spec: &ModelRuleSpec,
        expected: Option<&Value>,
        lane: &mixdog_rt::InLane<mixdog_rt::DurabilityIo>,
    ) -> Result<(), CoreError> {
        locked(&item.user, || {
            let before = item.state();
            let shipped_found = read_instruction_file(&item.shipped);
            let exists = before["userOverride"] == true || !matches!(shipped_found, Found::Absent);
            Self::assert_current_for_upsert(expected, exists, &before, &item.id)?;
            let shipped_exists = matches!(shipped_found, Found::Text(_));
            let shipped_text = match shipped_found {
                Found::Text(text) => text,
                _ => String::new(),
            };
            let rendered = serialize_model_rule(spec);
            if shipped_exists && normalize_rule_text(&rendered) == normalize_rule_text(&shipped_text) {
                return remove_with_backup(&item.user);
            }
            let bytes = rendered.into_bytes();
            if bytes.len() > FILE_MAX_BYTES {
                return Err(bad_argument("model rule text is larger than 256 KB".into()));
            }
            if let Err(problem) = decode_file(&bytes) {
                return Err(bad_argument(format!("model rule text cannot be saved ({problem})")));
            }
            write_atomic(lane, &item.user, &bytes, true).map_err(|e| io_failure(DOMAIN, &e))
        })
    }

    /// Runs `write` on the durability lane, waits for the change to be announced and answers the item's state; a
    /// duplicate whose result was too large to store reads the files again, on the lane like the first execution.
    async fn write_then_state(
        &self,
        req: &CoreRequest,
        item: Item,
        write: impl FnOnce(&mixdog_rt::InLane<mixdog_rt::DurabilityIo>) -> Result<(), CoreError> + Send + 'static,
    ) -> Result<Value, CoreError> {
        let changed = self.changed.clone();
        let durability = self.durability;
        let interactive = self.interactive;
        let cancel = req.ctx.cancel.clone();
        let replay_cancel = req.ctx.cancel.clone();
        let again = item.clone();
        self.ops_run(
            req,
            move || async move {
                on_lane(durability, &cancel, write).await??;
                changed.changed().await;
                on_lane(interactive, &cancel, move |_| item.state()).await
            },
            move || async move { on_lane(interactive, &replay_cancel, move |_| again.state()).await },
        )
        .await
    }

    async fn reset(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: InstructionsResetInstructionFileParams = decode(req)?;
        let item = self.resolve(req, &params.group, &params.id).await?;
        let expected = raw_expected_revision(Some(&req.params));
        let target = item.clone();
        self.write_then_state(req, item, move |_| Self::remove_override(&target, expected.as_ref())).await
    }

    #[allow(clippy::disallowed_methods, reason = "body of a durability-io lane job")]
    fn remove_override(item: &Item, expected: Option<&Value>) -> Result<(), CoreError> {
        locked(&item.user, || {
            if item.group == Group::Model && !item.shipped.exists() {
                return Err(bad_argument(format!("custom model rule \"{}\" has no built-in default; delete it instead", item.id)));
            }
            if item.is_custom_system() {
                return Err(bad_argument(format!("custom system rule \"{}\" has no built-in default; delete it instead", item.id)));
            }
            if item.group == Group::Project && item.id != COMMON_PROJECT_ID {
                return Err(bad_argument(format!("project instruction \"{}\" has no built-in default; delete it instead", item.id)));
            }
            if !item.user.exists() {
                return Err(bad_argument(format!("\"{}\" has no user override to reset", item.id)));
            }
            Self::assert_current(expected, &item.state(), &item.id)?;
            remove_with_backup(&item.user)
        })
    }

    async fn set_files(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: InstructionsSetInstructionFilesParams = decode(req)?;
        let modules = self.mode.clone();
        let again = self.mode.clone();
        let mode = params.mode;
        self.ops_run(
            req,
            move || async move {
                modules.set(&mode).await.map_err(|error| match error {
                    ToolModulesError::InvalidArgument(message) => bad_argument(message),
                    other => failed(DOMAIN, other.to_string()),
                })
            },
            move || async move { Ok(again.current().await) },
        )
        .await
    }

    async fn get_harness_meta(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let _: InstructionsGetHarnessMetaParams = decode(req)?;
        let data_dir = self.paths.data_dir.clone();
        let meta = on_lane(self.interactive, &req.ctx.cancel, move |_| load_harness_meta(&data_dir).map_err(bad_argument)).await??;
        Ok(serde_json::to_value(meta).expect("HarnessMeta serializes"))
    }

    async fn save_harness_meta(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: InstructionsSaveHarnessMetaParams = decode(req)?;
        let mut patch = params.input;
        // A key the harness catalog knows takes the catalog's own tool id (matched exactly from then on); any other key (a
        // server's tool while it is offline or project-scoped) is kept as given, as `classDisabledTools` keeps its names.
        let class_tool_loading = match patch.class_tool_loading.take() {
            Some(classes) => {
                let catalog = self.preview.list_tools().await.map_err(bad_argument)?;
                let ids: Vec<&str> = catalog.as_array().into_iter().flatten().filter_map(|row| row.get("id").and_then(Value::as_str)).collect();
                let canonical =
                    |tool: &str| ids.iter().find(|id| id.eq_ignore_ascii_case(js_trim(tool))).map_or_else(|| tool.to_owned(), |id| (*id).to_owned());
                Some(
                    classes
                        .into_iter()
                        .map(|(class, tools)| {
                            let tools = tools
                                .into_iter()
                                .map(|(tool, loading)| {
                                    let loading = match loading {
                                        InstructionsHarnessToolLoading::Eager => ToolLoading::Eager,
                                        InstructionsHarnessToolLoading::Deferred => ToolLoading::Deferred,
                                    };
                                    (canonical(&tool), loading)
                                })
                                .collect();
                            (class, tools)
                        })
                        .collect(),
                )
            }
            None => None,
        };
        let data_dir = self.paths.data_dir.clone();
        let replay_dir = data_dir.clone();
        let changed = self.changed.clone();
        let durability = self.durability;
        let interactive = self.interactive;
        let cancel = req.ctx.cancel.clone();
        let replay_cancel = req.ctx.cancel.clone();
        self.ops_run(
            req,
            move || async move {
                let (saved, _) = on_lane(durability, &cancel, move |lane| {
                    update_harness_meta(lane, &data_dir, |meta| {
                        meta.apply_patch(patch.disabled_blocks, patch.order, patch.disabled_tools, patch.class_disabled_tools, class_tool_loading)
                    })
                    .map_err(bad_argument)
                })
                .await??;
                changed.changed().await;
                Ok(serde_json::to_value(saved).expect("HarnessMeta serializes"))
            },
            move || async move {
                let meta = on_lane(interactive, &replay_cancel, move |_| load_harness_meta(&replay_dir).map_err(bad_argument)).await??;
                Ok(serde_json::to_value(meta).expect("HarnessMeta serializes"))
            },
        )
        .await
    }

    async fn reset_harness_category(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: InstructionsResetHarnessCategoryParams = decode(req)?;
        let category = params.category;
        if !HARNESS_CATEGORIES.contains(&category.as_str()) {
            return Err(bad_argument(format!("harness category must be one of {}", HARNESS_CATEGORIES.join(", "))));
        }
        let paths = self.paths.clone();
        let replay_dir = self.paths.data_dir.clone();
        let replay_category = category.clone();
        let changed = self.changed.clone();
        let durability = self.durability;
        let interactive = self.interactive;
        let cancel = req.ctx.cancel.clone();
        let replay_cancel = req.ctx.cancel.clone();
        self.ops_run(
            req,
            move || async move {
                let outcome = on_lane(durability, &cancel, move |lane| reset_category_files(lane, &paths, &category)).await?;
                if outcome.did_change {
                    changed.changed().await;
                }
                outcome.result
            },
            move || async move {
                let meta = on_lane(interactive, &replay_cancel, move |_| load_harness_meta(&replay_dir).map_err(bad_argument)).await??;
                Ok(json!({ "category": replay_category, "removed": [], "meta": meta }))
            },
        )
        .await
    }

    async fn save_model_rule(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: InstructionsSaveModelRuleParams = decode(req)?;
        let input = params.input;
        let id = validate_model_slug(&input.id)?;
        let body = js_trim(&input.body.replace("\r\n", "\n")).to_owned();
        if body.is_empty() {
            return Err(bad_argument("model rule text must not be empty".into()));
        }
        if body.contains('\0') {
            return Err(bad_argument("model rule text must be plain text".into()));
        }
        let spec = ModelRuleSpec {
            id: id.clone(),
            label: input.label.unwrap_or_default(),
            provider: input.provider.unwrap_or_default(),
            model: input.model.unwrap_or_default(),
            language: input.language.unwrap_or_default(),
            role: input.role.unwrap_or_default(),
            body,
        }
        .normalized();
        let expected = raw_expected_revision(req.params.get("input"));
        let item = model_item(&self.paths, &id);
        let target = item.clone();
        self.write_then_state(req, item, move |lane| Self::write_model_rule(&target, &spec, expected.as_ref(), lane)).await
    }

    async fn delete_model_rule(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: InstructionsDeleteModelRuleParams = decode(req)?;
        let id = validate_model_slug(&params.id)?;
        let expected = raw_expected_revision(Some(&req.params));
        let item = model_item(&self.paths, &id);
        let replay_id = id.clone();
        let changed = self.changed.clone();
        let durability = self.durability;
        let cancel = req.ctx.cancel.clone();
        self.ops_run(
            req,
            move || async move {
                on_lane(durability, &cancel, move |_| Self::remove_model_rule(&item, expected.as_ref())).await??;
                changed.changed().await;
                Ok(json!({ "id": id, "deleted": true }))
            },
            move || async move { Ok(json!({ "id": replay_id, "deleted": true })) },
        )
        .await
    }

    #[allow(clippy::disallowed_methods, reason = "body of a durability-io lane job")]
    fn remove_model_rule(item: &Item, expected: Option<&Value>) -> Result<(), CoreError> {
        locked(&item.user, || {
            if item.shipped.exists() {
                return Err(bad_argument(format!("built-in model rule \"{}\" cannot be deleted; reset it instead", item.id)));
            }
            if !item.user.exists() {
                return Err(bad_argument(format!("model rule \"{}\" not found", item.id)));
            }
            Self::assert_current(expected, &item.state(), &item.id)?;
            remove_with_backup(&item.user)
        })
    }

    async fn save_system_rule(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: InstructionsSaveSystemRuleParams = decode(req)?;
        let input = params.input;
        let spec = SystemRuleSpec { label: input.label, body: input.body }.normalized();
        if spec.label.is_empty() {
            return Err(bad_argument("system rule title must not be empty".into()));
        }
        if spec.body.is_empty() {
            return Err(bad_argument("system rule text must not be empty".into()));
        }
        if spec.label.contains('\0') || spec.body.contains('\0') {
            return Err(bad_argument("system rule text must be plain text".into()));
        }
        let bytes = serialize_system_rule(&spec).into_bytes();
        if bytes.len() > FILE_MAX_BYTES {
            return Err(bad_argument("system rule text is larger than 256 KB".into()));
        }
        if let Err(problem) = decode_file(&bytes) {
            return Err(bad_argument(format!("system rule text cannot be saved ({problem})")));
        }
        if let Some(id) = input.id {
            let id = custom_system_rule_id(&id)?;
            let expected = raw_expected_revision(req.params.get("input"));
            let item = shared_item(&self.paths, id);
            let target = item.clone();
            return self.write_then_state(req, item, move |lane| Self::write_system_rule(&target, &bytes, expected.as_ref(), lane)).await;
        }
        let paths = self.paths.clone();
        let replay_paths = self.paths.clone();
        let op = format!("{:?}", req.op);
        let replay_op = op.clone();
        let replay_label = spec.label.clone();
        let replay_bytes = bytes.clone();
        let changed = self.changed.clone();
        let durability = self.durability;
        let interactive = self.interactive;
        let cancel = req.ctx.cancel.clone();
        let replay_cancel = req.ctx.cancel.clone();
        self.ops_run(
            req,
            move || async move {
                let item = on_lane(durability, &cancel, move |lane| create_system_rule(lane, &paths, &spec.label, &op, &bytes)).await??;
                changed.changed().await;
                on_lane(interactive, &cancel, move |_| item.state()).await
            },
            // A result too large to keep: the rule this op created is the one of its ids holding its text.
            move || async move {
                on_lane(interactive, &replay_cancel, move |_| created_system_rule_state(&replay_paths, &replay_label, &replay_op, &replay_bytes)).await?
            },
        )
        .await
    }

    #[allow(clippy::disallowed_methods, reason = "body of a durability-io lane job")]
    fn write_system_rule(item: &Item, bytes: &[u8], expected: Option<&Value>, lane: &mixdog_rt::InLane<mixdog_rt::DurabilityIo>) -> Result<(), CoreError> {
        locked(&item.user, || {
            if !item.user.exists() {
                return Err(bad_argument(format!("custom system rule \"{}\" not found", item.id)));
            }
            Self::assert_current(expected, &item.state(), &item.id)?;
            write_atomic(lane, &item.user, bytes, true).map_err(|e| io_failure(DOMAIN, &e))
        })
    }

    async fn delete_system_rule(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: InstructionsDeleteSystemRuleParams = decode(req)?;
        let id = custom_system_rule_id(&params.id)?;
        let expected = raw_expected_revision(Some(&req.params));
        let item = shared_item(&self.paths, id.clone());
        let data_dir = self.paths.data_dir.clone();
        let replay_id = id.clone();
        let changed = self.changed.clone();
        let durability = self.durability;
        let cancel = req.ctx.cancel.clone();
        self.ops_run(
            req,
            move || async move {
                on_lane(durability, &cancel, move |lane| remove_system_rule(lane, &item, &data_dir, expected.as_ref())).await??;
                changed.changed().await;
                Ok(json!({ "id": id, "deleted": true }))
            },
            move || async move { Ok(json!({ "id": replay_id, "deleted": true })) },
        )
        .await
    }

    async fn save_project_instruction(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: InstructionsSaveProjectInstructionParams = decode(req)?;
        let input = params.input;
        let requested = validate_project_slug(&input.id)?;
        let body = js_trim(&input.body.replace("\r\n", "\n")).to_owned();
        if body.is_empty() {
            return Err(bad_argument("project instruction text must not be empty".into()));
        }
        if body.contains('\0') {
            return Err(bad_argument("project instruction text must be plain text".into()));
        }
        let (id, new_marker) = match input.project_path.as_deref().map(js_trim).filter(|path| !path.is_empty()) {
            Some(_) if requested == COMMON_PROJECT_ID => {
                return Err(bad_argument("the all-projects instruction \"common\" takes no project path".into()));
            }
            Some(path) => {
                let path = path.to_owned();
                let (folder, held) = on_lane(self.interactive, &req.ctx.cancel, move |_| project_folder(&path)).await??;
                match held {
                    Some(held) => (project_id_slug(&held, &folder)?, None),
                    None => (requested, Some(folder)),
                }
            }
            None => (requested, None),
        };
        let spec = ProjectInstructionSpec { id: id.clone(), label: input.label.unwrap_or_default(), path: input.project_path, body }.normalized();
        let expected = raw_expected_revision(req.params.get("input"));
        let item = project_item(&self.paths, &id);
        let target = item.clone();
        self.write_then_state(req, item, move |lane| Self::write_project_instruction(&target, &spec, expected.as_ref(), new_marker.as_deref(), lane)).await
    }

    /// `new_marker`: the project folder that gets `item.id` as its `.mixdog/project.id`, once the save is accepted.
    fn write_project_instruction(
        item: &Item,
        spec: &ProjectInstructionSpec,
        expected: Option<&Value>,
        new_marker: Option<&Path>,
        lane: &mixdog_rt::InLane<mixdog_rt::DurabilityIo>,
    ) -> Result<(), CoreError> {
        locked(&item.user, || {
            let before = item.state();
            let exists = before["userOverride"].as_bool().unwrap_or(false);
            Self::assert_current_for_upsert(expected, exists, &before, &item.id)?;
            let bytes = serialize_project_instruction(spec).into_bytes();
            if bytes.len() > FILE_MAX_BYTES {
                return Err(bad_argument("project instruction text is larger than 256 KB".into()));
            }
            if let Err(problem) = decode_file(&bytes) {
                return Err(bad_argument(format!("project instruction text cannot be saved ({problem})")));
            }
            if let Some(folder) = new_marker {
                ensure_project_id_marker(lane, &folder.to_string_lossy(), &item.id);
                // A marker written meanwhile by another writer wins, as in `ensure_project_id_marker`.
                let held = project_folder(&folder.to_string_lossy())?.1;
                if held.as_deref().map(|held| project_id_slug(held, folder)).transpose()?.as_deref() != Some(item.id.as_str()) {
                    return Err(bad_argument(format!("\"{}\" could not be given the project id \"{}\"", folder.display(), item.id)));
                }
            }
            write_atomic(lane, &item.user, &bytes, true).map_err(|e| io_failure(DOMAIN, &e))
        })
    }

    async fn delete_project_instruction(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: InstructionsDeleteProjectInstructionParams = decode(req)?;
        let id = validate_project_slug(&params.id)?;
        let expected = raw_expected_revision(Some(&req.params));
        let item = project_item(&self.paths, &id);
        let replay_id = id.clone();
        let changed = self.changed.clone();
        let durability = self.durability;
        let cancel = req.ctx.cancel.clone();
        self.ops_run(
            req,
            move || async move {
                let removed = on_lane(durability, &cancel, move |_| Self::remove_project_instruction(&item, expected.as_ref())).await??;
                if removed {
                    changed.changed().await;
                }
                Ok(json!({ "id": id, "deleted": removed, "cleared": id == COMMON_PROJECT_ID }))
            },
            move || async move { Ok(json!({ "id": replay_id, "deleted": true, "cleared": replay_id == COMMON_PROJECT_ID })) },
        )
        .await
    }

    #[allow(clippy::disallowed_methods, reason = "body of a durability-io lane job")]
    fn remove_project_instruction(item: &Item, expected: Option<&Value>) -> Result<bool, CoreError> {
        locked(&item.user, || {
            let existed = item.user.exists();
            if item.id != COMMON_PROJECT_ID && !existed {
                return Err(bad_argument(format!("project instruction \"{}\" not found", item.id)));
            }
            Self::assert_current(expected, &item.state(), &item.id)?;
            let bak = backup_path(&item.user);
            let had_bak = bak.exists();
            remove_file_forced(&bak).map_err(|e| io_failure(DOMAIN, &e))?;
            if existed {
                remove_file_forced(&item.user).map_err(|e| io_failure(DOMAIN, &e))?;
            }
            Ok(existed || had_bak)
        })
    }

    async fn list_harness_tools(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let _: InstructionsListHarnessToolsParams = decode(req)?;
        self.preview.list_tools().await.map_err(bad_argument)
    }

    async fn preview_model_rule_matches(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: InstructionsPreviewModelRuleMatchesParams = decode(req)?;
        self.preview.model_rule_matches(params).await.map_err(bad_argument)
    }

    async fn preview_harness(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: InstructionsPreviewHarnessParams = decode(req)?;
        let options = params.options.unwrap_or_default();
        self.preview
            .preview(HarnessPreviewRequest { role: options.role, model: options.model, provider: options.provider, project_id: options.project_id })
            .await
            .map_err(bad_argument)
    }

    async fn ops_run<E, EF, R, RF>(&self, req: &CoreRequest, execute: E, reproduce: R) -> Result<Value, CoreError>
    where
        E: FnOnce() -> EF,
        EF: std::future::Future<Output = Result<Value, CoreError>>,
        R: FnOnce() -> RF,
        RF: std::future::Future<Output = Result<Value, CoreError>>,
    {
        match self.ops.run(req, None, execute, reproduce).await? {
            Reply::Value(value) => Ok(value),
            Reply::Subscribe(_) => Err(CoreError::Internal { incident_id: "instructions-subscribe".into() }),
        }
    }
}

/// The state of the custom system rule `op` created: the first of the ids that op could take (see
/// `custom_system_rule_id_candidates`) whose file still holds `bytes`.
#[allow(clippy::disallowed_methods, reason = "body of an interactive lane job")]
fn created_system_rule_state(paths: &InstructionPaths, label: &str, op: &str, bytes: &[u8]) -> Result<Value, CoreError> {
    let [base, own] = custom_system_rule_id_candidates(label, op);
    [own, base]
        .into_iter()
        .map(|id| shared_item(paths, id))
        .find(|item| item.is_custom_system() && std::fs::read(&item.user).is_ok_and(|held| held == bytes))
        .map(|item| item.state())
        .ok_or_else(|| bad_argument("the created system rule is no longer there".into()))
}

/// `raw` as a custom system rule's id; a shipped rule's id is refused, as shipped rules are edited and reset, never replaced or deleted.
fn custom_system_rule_id(raw: &str) -> Result<String, CoreError> {
    let id = js_trim(raw);
    if !is_custom_system_rule_id(id) {
        return Err(bad_argument(format!("\"{id}\" is not a custom system rule; built-in system rules can be edited or reset, not replaced or deleted")));
    }
    Ok(id.to_owned())
}

/// Writes `bytes` as a new custom system rule under the first free id its title gives and places it last in the
/// system-rule order (written out whole, as ids it does not list sort among themselves), as one change under the
/// meta's lock: an unreadable `harness.json` writes no file, and one that cannot be written takes the file back.
#[allow(clippy::disallowed_methods, reason = "body of a durability-io lane job")]
fn create_system_rule(
    lane: &mixdog_rt::InLane<mixdog_rt::DurabilityIo>,
    paths: &InstructionPaths,
    label: &str,
    op: &str,
    bytes: &[u8],
) -> Result<Item, CoreError> {
    let shipped = shipped_shared_ids(&paths.shipped_rules);
    let (_, _, item) = update_harness_meta_with(
        lane,
        &paths.data_dir,
        |meta| {
            let id = new_custom_system_rule_id(label, op, |id| {
                let path = user_system_rule_path(&paths.data_dir, id);
                shipped.iter().any(|shipped| shipped == id) || path.exists() || backup_path(&path).exists()
            });
            let item = shared_item(paths, id);
            locked(&item.user, || write_atomic(lane, &item.user, bytes, true)).map_err(|e| io_failure(DOMAIN, &e))?;
            let mut order = meta.order.get("shared").cloned().unwrap_or_default();
            for id in shipped.iter().cloned().chain(list_custom_system_rule_ids(&paths.data_dir)) {
                if id != item.id && !order.contains(&id) {
                    order.push(id);
                }
            }
            order.push(item.id.clone());
            meta.order.insert("shared".into(), order);
            Ok(item)
        },
        |item: &Item| {
            let _ = locked(&item.user, || remove_with_backup(&item.user));
        },
        bad_argument,
    )?;
    Ok(item)
}

/// Deletes a custom system rule (at `expected` revision when given) with its place in the order and its switch, as one
/// change under the meta's lock: an unreadable `harness.json` deletes nothing. The file and its backup are first renamed
/// aside, which takes no space, so a `harness.json` that cannot be written gets them back by renaming again; they are
/// removed once the meta is written.
#[allow(clippy::disallowed_methods, reason = "body of a durability-io lane job")]
fn remove_system_rule(lane: &mixdog_rt::InLane<mixdog_rt::DurabilityIo>, item: &Item, data_dir: &Path, expected: Option<&Value>) -> Result<(), CoreError> {
    let key = format!("shared/{}", item.id);
    let moves = [item.user.clone(), backup_path(&item.user)].map(|path| {
        let mut aside = path.as_os_str().to_owned();
        aside.push(".deleting");
        (path, PathBuf::from(aside))
    });
    let (_, _, moved) = update_harness_meta_with(
        lane,
        data_dir,
        |meta| {
            let moved = locked(&item.user, || {
                if !item.user.exists() {
                    return Err(bad_argument(format!("custom system rule \"{}\" not found", item.id)));
                }
                InstructionsService::assert_current(expected, &item.state(), &item.id)?;
                let mut moved = Vec::new();
                for (path, aside) in &moves {
                    if !path.exists() {
                        continue;
                    }
                    if let Err(error) = std::fs::rename(path, aside) {
                        put_back(&moved);
                        return Err(failed(DOMAIN, error.to_string()));
                    }
                    moved.push((path.clone(), aside.clone()));
                }
                Ok(moved)
            })?;
            if let Some(order) = meta.order.get_mut("shared") {
                order.retain(|id| *id != item.id);
            }
            meta.disabled_blocks.retain(|block| *block != key);
            Ok(moved)
        },
        |moved: &Vec<(PathBuf, PathBuf)>| locked(&item.user, || put_back(moved)),
        bad_argument,
    )?;
    for (_, aside) in &moved {
        let _ = remove_file_forced(aside);
    }
    Ok(())
}

/// Renames files set aside by [`remove_system_rule`] back, last first.
#[allow(clippy::disallowed_methods, reason = "body of a durability-io lane job")]
fn put_back(moved: &[(PathBuf, PathBuf)]) {
    for (path, aside) in moved.iter().rev() {
        let _ = std::fs::rename(aside, path);
    }
}

struct ResetOutcome {
    result: Result<Value, CoreError>,
    did_change: bool,
}

#[allow(clippy::disallowed_methods, reason = "body of a durability-io lane job")]
fn reset_category_files(lane: &mixdog_rt::InLane<mixdog_rt::DurabilityIo>, paths: &InstructionPaths, category: &str) -> ResetOutcome {
    let mut shipped_model_ids = HashSet::new();
    let mut shipped_system_ids = Vec::new();
    let targets: Vec<(String, PathBuf)> = match category {
        "system" => {
            shipped_system_ids = shipped_shared_ids(&paths.shipped_rules);
            shipped_system_ids.iter().map(|id| (format!("shared/{id}"), user_system_rule_path(&paths.data_dir, id))).collect()
        }
        "model" => {
            let ids = list_shipped_model_rule_ids(&paths.shipped_rules);
            shipped_model_ids = ids.iter().cloned().collect();
            ids.into_iter().map(|id| (format!("model/{id}"), user_model_rules_dir(&paths.data_dir).join(format!("{id}.md")))).collect()
        }
        "tools" => Vec::new(),
        "style" => STYLES.iter().map(|(id, _)| (format!("outputStyle/{id}"), paths.data_dir.join("output-styles").join(format!("{id}.md")))).collect(),
        "mode" => MODES.iter().map(|id| (format!("delegation/{id}"), paths.data_dir.join("orchestration").join(format!("{id}.md")))).collect(),
        "flow" => Vec::new(),
        "roles" => ROLES.iter().map(|(id, _, rel)| (format!("role/{id}"), paths.data_dir.join("rules").join(rel))).collect(),
        _ => {
            return ResetOutcome { result: Err(bad_argument(format!("harness category must be one of {}", HARNESS_CATEGORIES.join(", ")))), did_change: false };
        }
    };
    // Validate metadata before removing any override so malformed `harness.json` leaves files intact,
    // and commit metadata only after all removals succeed so a failed removal never re-enables a disabled override.
    if let Err(error) = load_harness_meta(&paths.data_dir) {
        return ResetOutcome { result: Err(bad_argument(error)), did_change: false };
    }
    let mut removed = Vec::new();
    let mut any_file_removed = false;
    for (key, user_path) in targets {
        let step = locked(&user_path, || -> Result<(), CoreError> {
            let bak = backup_path(&user_path);
            let had_bak = bak.exists();
            remove_file_forced(&bak).map_err(|e| io_failure(DOMAIN, &e))?;
            if had_bak {
                any_file_removed = true;
            }
            if user_path.exists() {
                remove_file_forced(&user_path).map_err(|e| io_failure(DOMAIN, &e))?;
                removed.push(key.clone());
                any_file_removed = true;
            }
            Ok(())
        });
        if let Err(error) = step {
            return ResetOutcome { result: Err(error), did_change: any_file_removed };
        }
    }
    let (meta, meta_changed) = match update_harness_meta(lane, &paths.data_dir, |meta| match category {
        // Custom rules are the user's own: they keep their switch and, after the shipped rules, their order.
        "system" => {
            let custom_order: Vec<String> = meta.order.get("shared").into_iter().flatten().filter(|id| is_custom_system_rule_id(id)).cloned().collect();
            meta.clear_group("shared", is_custom_system_rule_id);
            if !custom_order.is_empty() {
                meta.order.insert("shared".into(), shipped_system_ids.iter().cloned().chain(custom_order).collect());
            }
        }
        "model" => meta.clear_group("model", |id| !shipped_model_ids.contains(id)),
        "tools" => {
            meta.disabled_tools.clear();
            meta.class_disabled_tools.clear();
            meta.class_tool_loading.clear();
            meta.clear_group("tools", |_| false);
        }
        "style" => meta.clear_group("outputStyle", |_| false),
        "mode" => meta.clear_group("delegation", |_| false),
        "roles" => meta.clear_group("role", |id| BUILTIN_AGENT_FILES.iter().any(|(builtin, _, _)| *builtin == id)),
        _ => {}
    }) {
        Ok(updated) => updated,
        Err(error) => return ResetOutcome { result: Err(bad_argument(error)), did_change: any_file_removed },
    };
    ResetOutcome { result: Ok(json!({ "category": category, "removed": removed, "meta": meta })), did_change: any_file_removed || meta_changed }
}

#[async_trait]
impl DomainService for InstructionsService {
    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        let value = match req.method.as_str() {
            "instructions/listInstructionFiles" => self.list(&req).await?,
            "instructions/getInstructionFile" => self.get(&req).await?,
            "instructions/saveInstructionFile" => self.save(&req).await?,
            "instructions/resetInstructionFile" => self.reset(&req).await?,
            "instructions/setInstructionFiles" => self.set_files(&req).await?,
            "instructions/getHarnessMeta" => self.get_harness_meta(&req).await?,
            "instructions/saveHarnessMeta" => self.save_harness_meta(&req).await?,
            "instructions/resetHarnessCategory" => self.reset_harness_category(&req).await?,
            "instructions/saveModelRule" => self.save_model_rule(&req).await?,
            "instructions/deleteModelRule" => self.delete_model_rule(&req).await?,
            "instructions/saveProjectInstruction" => self.save_project_instruction(&req).await?,
            "instructions/deleteProjectInstruction" => self.delete_project_instruction(&req).await?,
            "instructions/saveSystemRule" => self.save_system_rule(&req).await?,
            "instructions/deleteSystemRule" => self.delete_system_rule(&req).await?,
            "instructions/listHarnessTools" => self.list_harness_tools(&req).await?,
            "instructions/previewHarness" => self.preview_harness(&req).await?,
            "instructions/previewModelRuleMatches" => self.preview_model_rule_matches(&req).await?,
            other => return Err(wrong_method(DOMAIN, other)),
        };
        Ok(Reply::Value(value))
    }

    fn methods(&self) -> &'static [&'static str] {
        &[
            "instructions/listInstructionFiles",
            "instructions/getInstructionFile",
            "instructions/saveInstructionFile",
            "instructions/resetInstructionFile",
            "instructions/setInstructionFiles",
            "instructions/getHarnessMeta",
            "instructions/saveHarnessMeta",
            "instructions/resetHarnessCategory",
            "instructions/saveModelRule",
            "instructions/deleteModelRule",
            "instructions/saveProjectInstruction",
            "instructions/deleteProjectInstruction",
            "instructions/saveSystemRule",
            "instructions/deleteSystemRule",
            "instructions/listHarnessTools",
            "instructions/previewHarness",
            "instructions/previewModelRuleMatches",
        ]
    }

    fn notify(&self, _method: Method, _params: Value, _from: ConnectionId) -> Admit {
        Admit::Accepted
    }
}

pub mod setup_actions;

#[cfg(test)]
mod tests;
