//! Harness configuration metadata (`data_dir/harness.json`) and model-rule markdown files
//! (`rules/models/*.md`).
#![allow(clippy::disallowed_methods, reason = "lane job bodies: callers run file helpers on io lanes")]

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::PoisonError;

use mixdog_core_base::support::FsFailure;
use mixdog_core_base::support::holds_no_data;
use mixdog_core_base::support::path_lock;
use mixdog_core_base::support::remove_file_forced;
use mixdog_core_base::support::write_atomic;
use mixdog_js::is_js_space;
use mixdog_js::js_trim;
use mixdog_rt::DurabilityIo;
use mixdog_rt::InLane;
use mixdog_tools::policy::surface::SessionClass;
use mixdog_tools::policy::surface::ToolLoading;
use mixdog_tools::policy::surface::lenient_tool_loading;
use serde::Deserialize;
use serde::Serialize;
use sha2::Digest as _;
use sha2::Sha256;

use crate::workflow::ids::one_line;
use crate::workflow::ids::workflow_id;
use crate::workflow::pack::read_document;

/// Filename of the harness metadata store directly under `data_dir`.
pub const HARNESS_META_FILE: &str = "harness.json";
/// Size limit for a serialized model-rule markdown file, matching the instruction editor.
pub const MODEL_RULE_MAX_BYTES: usize = 256 * 1024;
/// Size limit for a serialized project-instruction markdown file, matching the instruction editor.
pub const PROJECT_INSTRUCTION_MAX_BYTES: usize = 256 * 1024;
/// Reserved id for the shared instruction file (`data_dir/projects/common.md`).
pub const COMMON_PROJECT_ID: &str = "common";
/// Default display label for the shared instruction file (`data_dir/projects/common.md`).
pub const COMMON_PROJECT_LABEL: &str = "Common";
/// Automatic bridge tools that stay enabled so deferred-tool discovery and dispatch cannot break.
pub const AUTOMATIC_BRIDGE_TOOLS: [&str; 2] = ["load_tool", "call_tool"];
const MODEL_RULE_MAX_ID_LEN: usize = 128;

/// Whether `name` is a non-toggleable automatic bridge tool.
pub fn is_automatic_bridge_tool(name: &str) -> bool {
    let trimmed = js_trim(name);
    AUTOMATIC_BRIDGE_TOOLS.iter().any(|tool| tool.eq_ignore_ascii_case(trimmed))
}

/// Canonical identifier for a block in [`HarnessMeta::disabled_blocks`]: `<group>/<id>`.
pub fn block_key(group: &str, id: &str) -> String {
    format!("{group}/{id}")
}

/// Path to `data_dir/harness.json`.
pub fn harness_meta_path(data_dir: &Path) -> PathBuf {
    data_dir.join(HARNESS_META_FILE)
}

/// Path to shipped model rules (`<shipped_rules>/models`).
pub fn shipped_model_rules_dir(shipped_rules: &Path) -> PathBuf {
    shipped_rules.join("models")
}

/// Path to user model rules (`<data_dir>/rules/models`).
pub fn user_model_rules_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("rules").join("models")
}

/// Path to user project instructions (`<data_dir>/projects`).
pub fn project_instructions_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("projects")
}

/// Path to a single project instruction markdown file (`<data_dir>/projects/<slug>.md`).
pub fn project_instruction_path(data_dir: &Path, slug: &str) -> PathBuf {
    project_instructions_dir(data_dir).join(format!("{slug}.md"))
}

/// User-level harness overrides stored at `data_dir/harness.json`.
///
/// Removed from disk whenever all fields are empty so default installs stay clean.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HarnessMeta {
    pub disabled_blocks: Vec<String>,
    pub order: BTreeMap<String, Vec<String>>,
    pub disabled_tools: Vec<String>,
    /// Per session class (keyed by [`SessionClass::harness_key`]), the tools switched off in place of
    /// [`Self::disabled_tools`]: a class without a key uses `disabled_tools`; a present key, even an empty list, replaces it.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub class_disabled_tools: BTreeMap<String, Vec<String>>,
    /// Per session class (keyed by [`SessionClass::harness_key`]), the tools whose loading differs from the class's default
    /// ([`SessionClass::default_loading`]): only overrides are kept; the bridge tools are never listed. New sessions only.
    /// Read leniently: an entry that is not `eager`/`deferred` is dropped alone, the rest of the file still read.
    #[serde(skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "lenient_class_tool_loading")]
    pub class_tool_loading: BTreeMap<String, BTreeMap<String, ToolLoading>>,
}

fn lenient_class_tool_loading<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<String, BTreeMap<String, ToolLoading>>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value.as_object().into_iter().flatten().map(|(class, tools)| (class.clone(), lenient_tool_loading(tools))).collect())
}

fn dedup_trimmed(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for value in values {
        let trimmed = js_trim(&value).to_owned();
        if !trimmed.is_empty() && seen.insert(trimmed.clone()) {
            out.push(trimmed);
        }
    }
    out
}

fn normalized_tool_list(values: Vec<String>) -> Vec<String> {
    dedup_trimmed(values).into_iter().filter(|name| !is_automatic_bridge_tool(name)).collect()
}

fn tool_listed(list: &[String], name: &str) -> bool {
    let trimmed = js_trim(name);
    let target = if matches!(trimmed, "local_fetch" | "image_fetch") { "web_fetch" } else { trimmed };
    !is_automatic_bridge_tool(target) && list.iter().any(|entry| entry.eq_ignore_ascii_case(target))
}

impl HarnessMeta {
    /// Trims, drops empty entries, strips automatic bridge tools, and deduplicates while preserving order; drops
    /// `classDisabledTools` keys that name no session class.
    pub fn normalize(&mut self) {
        self.disabled_blocks = dedup_trimmed(std::mem::take(&mut self.disabled_blocks));
        self.disabled_tools = normalized_tool_list(std::mem::take(&mut self.disabled_tools));
        let mut order = BTreeMap::new();
        for (group, ids) in std::mem::take(&mut self.order) {
            let group = js_trim(&group).to_owned();
            if group.is_empty() {
                continue;
            }
            let ids = dedup_trimmed(ids);
            if !ids.is_empty() {
                order.insert(group, ids);
            }
        }
        self.order = order;
        self.class_disabled_tools = std::mem::take(&mut self.class_disabled_tools)
            .into_iter()
            .filter_map(|(key, tools)| SessionClass::from_harness_key(js_trim(&key)).map(|class| (class.harness_key().to_owned(), normalized_tool_list(tools))))
            .collect();
        self.class_tool_loading = std::mem::take(&mut self.class_tool_loading)
            .into_iter()
            .filter_map(|(key, tools)| {
                let class = SessionClass::from_harness_key(js_trim(&key))?;
                let overrides: BTreeMap<String, ToolLoading> = tools
                    .into_iter()
                    .map(|(tool, loading)| (js_trim(&tool).to_owned(), loading))
                    .filter(|(tool, loading)| !tool.is_empty() && !is_automatic_bridge_tool(tool) && class.default_loading(tool) != *loading)
                    .collect();
                (!overrides.is_empty()).then(|| (class.harness_key().to_owned(), overrides))
            })
            .collect();
    }

    pub fn normalized(&self) -> Self {
        let mut next = self.clone();
        next.normalize();
        next
    }

    pub fn is_empty(&self) -> bool {
        self.disabled_blocks.is_empty()
            && self.disabled_tools.is_empty()
            && self.order.values().all(Vec::is_empty)
            && self.class_disabled_tools.is_empty()
            && self.class_tool_loading.is_empty()
    }

    pub fn is_block_disabled(&self, group: &str, id: &str) -> bool {
        self.disabled_blocks.iter().any(|entry| entry.strip_prefix(group).and_then(|rest| rest.strip_prefix('/')) == Some(id))
    }

    /// Whether `name` is disabled in [`Self::disabled_tools`].
    /// `local_fetch` and `image_fetch` follow `web_fetch`; automatic bridge tools are never disabled.
    pub fn is_tool_disabled(&self, name: &str) -> bool {
        tool_listed(&self.disabled_tools, name)
    }

    /// The tools switched off for sessions of `class`: its `classDisabledTools` list when it has one, else `disabledTools`.
    pub fn disabled_tools_for(&self, class: SessionClass) -> &[String] {
        self.class_disabled_tools.get(class.harness_key()).unwrap_or(&self.disabled_tools)
    }

    /// [`Self::is_tool_disabled`] over [`Self::disabled_tools_for`] `class`.
    pub fn is_tool_disabled_for(&self, class: SessionClass, name: &str) -> bool {
        tool_listed(self.disabled_tools_for(class), name)
    }

    /// The `classToolLoading` overrides of sessions of `class`.
    pub fn tool_loading_for(&self, class: SessionClass) -> BTreeMap<String, ToolLoading> {
        self.class_tool_loading.get(class.harness_key()).cloned().unwrap_or_default()
    }

    /// Replaces only the fields present in the patch and normalizes. `class_disabled_tools` and `class_tool_loading` replace
    /// their whole maps.
    pub fn apply_patch(
        &mut self,
        disabled_blocks: Option<Vec<String>>,
        order: Option<BTreeMap<String, Vec<String>>>,
        disabled_tools: Option<Vec<String>>,
        class_disabled_tools: Option<BTreeMap<String, Vec<String>>>,
        class_tool_loading: Option<BTreeMap<String, BTreeMap<String, ToolLoading>>>,
    ) {
        if let Some(disabled_blocks) = disabled_blocks {
            self.disabled_blocks = disabled_blocks;
        }
        if let Some(order) = order {
            self.order = order;
        }
        if let Some(disabled_tools) = disabled_tools {
            self.disabled_tools = disabled_tools;
        }
        if let Some(class_disabled_tools) = class_disabled_tools {
            self.class_disabled_tools = class_disabled_tools;
        }
        if let Some(class_tool_loading) = class_tool_loading {
            self.class_tool_loading = class_tool_loading;
        }
        self.normalize();
    }

    /// Drops `group` from `order` and removes `<group>/<id>` entries from `disabled_blocks` unless
    /// `keep_disabled(id)` returns true.
    pub fn clear_group(&mut self, group: &str, keep_disabled: impl Fn(&str) -> bool) {
        self.order.remove(group);
        self.disabled_blocks.retain(|entry| match entry.strip_prefix(group).and_then(|rest| rest.strip_prefix('/')) {
            Some(id) => keep_disabled(id),
            None => true,
        });
    }
}

/// The most an instruction file (a rule, a project's instructions, an agent's text) may hold.
pub const FILE_MAX_BYTES: usize = 256 * 1024;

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

/// Parses `harness.json` bytes, returning defaults on empty or unreadable input.
pub fn parse_harness_meta(bytes: &[u8]) -> HarnessMeta {
    parse_harness_meta_strict(bytes).unwrap_or_default()
}

/// Parses `harness.json` bytes, returning defaults on empty input and an error on malformed JSON.
pub fn parse_harness_meta_strict(bytes: &[u8]) -> Result<HarnessMeta, String> {
    if holds_no_data(bytes) {
        return Ok(HarnessMeta::default());
    }
    let text = std::str::from_utf8(bytes).map_err(|error| format!("harness.json is not valid UTF-8: {error}"))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut meta: HarnessMeta = serde_json::from_str(text).map_err(|error| format!("harness.json is invalid JSON: {error}"))?;
    meta.normalize();
    Ok(meta)
}

/// Reads `data_dir/harness.json`; returns defaults when absent and an error when unreadable or invalid.
pub fn load_harness_meta(data_dir: &Path) -> Result<HarnessMeta, String> {
    let path = harness_meta_path(data_dir);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
            return Ok(HarnessMeta::default());
        }
        Err(error) => return Err(format!("could not read {}: {error}", path.display())),
    };
    parse_harness_meta_strict(&bytes)
}

/// Reads `data_dir/harness.json`, returning defaults when absent, unreadable, or invalid.
pub fn read_harness_meta(data_dir: &Path) -> HarnessMeta {
    load_harness_meta(data_dir).unwrap_or_default()
}

fn write_harness_meta_unlocked(lane: &InLane<DurabilityIo>, path: &Path, meta: &HarnessMeta) -> Result<HarnessMeta, FsFailure> {
    let normalized = meta.normalized();
    if normalized.is_empty() {
        remove_file_forced(path)?;
        return Ok(normalized);
    }
    let mut bytes = serde_json::to_vec_pretty(&normalized).expect("HarnessMeta serializes");
    bytes.push(b'\n');
    write_atomic(lane, path, &bytes, false)?;
    Ok(normalized)
}

/// Persists `meta` atomically to `data_dir/harness.json`, removing the file when all fields are empty.
pub fn save_harness_meta(lane: &InLane<DurabilityIo>, data_dir: &Path, meta: &HarnessMeta) -> Result<HarnessMeta, FsFailure> {
    let path = harness_meta_path(data_dir);
    let lock = path_lock(&path);
    let _held = lock.lock().unwrap_or_else(PoisonError::into_inner);
    write_harness_meta_unlocked(lane, &path, meta)
}

/// Loads, mutates, and persists `data_dir/harness.json` under its path lock.
pub fn update_harness_meta(lane: &InLane<DurabilityIo>, data_dir: &Path, mutate: impl FnOnce(&mut HarnessMeta)) -> Result<(HarnessMeta, bool), String> {
    update_harness_meta_with(
        lane,
        data_dir,
        |meta| {
            mutate(meta);
            Ok(())
        },
        |()| {},
        |error| error,
    )
    .map(|(saved, changed, ())| (saved, changed))
}

/// [`update_harness_meta`] for a change that goes with files, all under the meta's lock: `mutate` makes its file change
/// and its meta change or refuses (then nothing is written), and `undo` takes the file change back when the new meta
/// cannot be written. An unreadable `harness.json` refuses before `mutate` runs.
pub fn update_harness_meta_with<T, E>(
    lane: &InLane<DurabilityIo>,
    data_dir: &Path,
    mutate: impl FnOnce(&mut HarnessMeta) -> Result<T, E>,
    undo: impl FnOnce(&T),
    meta_error: impl Fn(String) -> E,
) -> Result<(HarnessMeta, bool, T), E> {
    let path = harness_meta_path(data_dir);
    let lock = path_lock(&path);
    let _held = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let before = load_harness_meta(data_dir).map_err(&meta_error)?;
    let mut after = before.clone();
    let done = mutate(&mut after)?;
    after.normalize();
    let changed = after != before;
    if !changed && !(after.is_empty() && path.exists()) {
        return Ok((after, false, done));
    }
    match write_harness_meta_unlocked(lane, &path, &after) {
        Ok(saved) => Ok((saved, changed, done)),
        Err(error) => {
            undo(&done);
            Err(meta_error(error.error.to_string()))
        }
    }
}

/// The default order of the shipped shared rules (`rules/shared/<id>.md`): what decides an outcome, method, reference. A
/// user's `order` is applied over it ([`apply_block_order`]).
pub const SHARED_RULE_ORDER: [&str; 22] = [
    "10-tool-workflow",
    "30-destructive",
    "20-implementation",
    "25-editing",
    "62-edit-authoring",
    "64-patch-authoring",
    "40-verification",
    "45-delivery",
    "05-tool-calls",
    "15-exploration",
    "56-explore-calls",
    "58-explore-scope",
    "35-execution",
    "54-research",
    "52-plan",
    "50-skills",
    "60-agents",
    "66-worktrees",
    "68-showing-visuals",
    "70-recall",
    "72-memory",
    "90-bot-mode",
];

/// Sorts shared rules into [`SHARED_RULE_ORDER`]; ids it does not list, the user's own among them, follow as they stand.
pub fn sort_shared_rules<T>(items: &mut [T], id_of: impl Fn(&T) -> &str) {
    items.sort_by_key(|item| SHARED_RULE_ORDER.iter().position(|id| *id == id_of(item)).unwrap_or(SHARED_RULE_ORDER.len()));
}

/// Places items listed in `order` first in that order (ignoring unknown or duplicate ids),
/// followed by remaining items in their existing order.
pub fn apply_block_order<T>(items: Vec<T>, order: Option<&[String]>, id_of: impl Fn(&T) -> &str) -> Vec<T> {
    let Some(order) = order.filter(|order| !order.is_empty()) else {
        return items;
    };
    let mut remaining: Vec<Option<T>> = items.into_iter().map(Some).collect();
    let mut ordered = Vec::with_capacity(remaining.len());
    for wanted in order {
        if let Some(slot) = remaining.iter_mut().find(|slot| slot.as_ref().is_some_and(|item| id_of(item) == wanted.as_str()))
            && let Some(item) = slot.take()
        {
            ordered.push(item);
        }
    }
    ordered.extend(remaining.into_iter().flatten());
    ordered
}

/// LF line endings with trailing whitespace stripped per line and at the end.
pub fn normalize_rule_text(text: &str) -> String {
    let lf = text.replace("\r\n", "\n");
    let lines: Vec<&str> = lf.split('\n').map(|line| line.trim_end_matches(is_js_space)).collect();
    lines.join("\n").trim_end_matches(is_js_space).to_owned()
}

/// Normalizes and validates a model-rule slug (`<slug>.md`).
pub fn model_rule_slug(raw: &str) -> Option<String> {
    let slug = workflow_id(raw)?;
    if slug.len() > MODEL_RULE_MAX_ID_LEN || slug.contains("..") || slug.ends_with('.') {
        return None;
    }
    Some(slug)
}

/// Parsed `rules/models/<id>.md` rule specification.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModelRuleSpec {
    pub id: String,
    pub label: String,
    pub provider: Vec<String>,
    pub model: Vec<String>,
    pub language: Vec<String>,
    pub role: Vec<String>,
    pub body: String,
}

fn single_line(text: &str) -> String {
    one_line(Some(&serde_json::Value::String(text.to_owned())))
}

fn clean_tag_list(values: impl IntoIterator<Item = String>) -> Vec<String> {
    dedup_trimmed(values.into_iter().map(|value| single_line(&value)))
}

fn parse_csv_field(value: Option<&serde_json::Value>) -> Vec<String> {
    let Some(raw) = value.and_then(serde_json::Value::as_str) else {
        return Vec::new();
    };
    clean_tag_list(raw.split(',').map(|item| {
        let item = js_trim(item);
        let item = item.strip_prefix(['\'', '"']).unwrap_or(item);
        let item = item.strip_suffix(['\'', '"']).unwrap_or(item);
        item.to_owned()
    }))
}

impl ModelRuleSpec {
    pub fn normalized(&self) -> Self {
        let id = single_line(&self.id);
        let label = single_line(&self.label);
        let label = if label.is_empty() { id.clone() } else { label };
        Self {
            id,
            label,
            provider: clean_tag_list(self.provider.clone()),
            model: clean_tag_list(self.model.clone()),
            language: clean_tag_list(self.language.clone()),
            role: clean_tag_list(self.role.clone()),
            body: js_trim(&self.body.replace("\r\n", "\n")).to_owned(),
        }
    }
}

/// Parses a single-line `key: value` frontmatter model-rule markdown document.
pub fn parse_model_rule(markdown: &str, fallback_id: &str) -> ModelRuleSpec {
    let (meta, body) = read_document(markdown);
    let id = meta.get("id").and_then(serde_json::Value::as_str).map(single_line).filter(|value| !value.is_empty()).unwrap_or_else(|| fallback_id.to_owned());
    let label = meta.get("label").and_then(serde_json::Value::as_str).map(single_line).filter(|value| !value.is_empty()).unwrap_or_else(|| id.clone());
    ModelRuleSpec {
        id,
        label,
        provider: parse_csv_field(meta.get("provider")),
        model: parse_csv_field(meta.get("model")),
        language: parse_csv_field(meta.get("language")),
        role: parse_csv_field(meta.get("role")),
        body: js_trim(&body.replace("\r\n", "\n")).to_owned(),
    }
}

/// Serializes `spec` into single-line frontmatter markdown matching shipped `rules/models/*.md`.
pub fn serialize_model_rule(spec: &ModelRuleSpec) -> String {
    let spec = spec.normalized();
    let mut lines = vec!["---".to_owned(), format!("id: {}", spec.id), format!("label: {}", spec.label)];
    for (key, list) in [("provider", &spec.provider), ("model", &spec.model), ("language", &spec.language), ("role", &spec.role)] {
        if !list.is_empty() {
            lines.push(format!("{key}: {}", list.join(", ")));
        }
    }
    lines.push("---".to_owned());
    format!("{}\n\n{}\n", lines.join("\n"), spec.body)
}

/// Resolved model-rule entry combining shipped and user directories.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelRuleEntry {
    pub id: String,
    pub spec: ModelRuleSpec,
    pub default_spec: Option<ModelRuleSpec>,
    pub shipped: bool,
    pub user_override: bool,
    pub modified: bool,
    pub shipped_path: PathBuf,
    pub user_path: PathBuf,
}

fn scan_markdown_stems(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut stems = Vec::new();
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_file() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".md") else {
            continue;
        };
        if model_rule_slug(stem).as_deref() == Some(stem) {
            stems.push(stem.to_owned());
        }
    }
    stems.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    stems
}

fn read_utf8_text(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() > MODEL_RULE_MAX_BYTES || holds_no_data(&bytes) || bytes.contains(&0) {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    Some(text.strip_prefix('\u{feff}').unwrap_or(text).replace("\r\n", "\n"))
}

/// Sorted ids of shipped `rules/models/*.md` files.
pub fn list_shipped_model_rule_ids(shipped_rules: &Path) -> Vec<String> {
    scan_markdown_stems(&shipped_model_rules_dir(shipped_rules))
}

/// Sorted union of shipped and user `rules/models/*.md` ids.
pub fn list_model_rule_ids(shipped_rules: &Path, data_dir: &Path) -> Vec<String> {
    let mut ids: BTreeSet<String> = list_shipped_model_rule_ids(shipped_rules).into_iter().collect();
    ids.extend(scan_markdown_stems(&user_model_rules_dir(data_dir)));
    let mut out: Vec<String> = ids.into_iter().collect();
    out.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    out
}

/// Reads a single shipped/user model rule by id.
pub fn read_model_rule(shipped_rules: &Path, data_dir: &Path, id: &str) -> Option<ModelRuleEntry> {
    let slug = model_rule_slug(id)?;
    let shipped_path = shipped_model_rules_dir(shipped_rules).join(format!("{slug}.md"));
    let user_path = user_model_rules_dir(data_dir).join(format!("{slug}.md"));
    let shipped_raw = read_utf8_text(&shipped_path);
    let user_exists = user_path.exists();
    let user_raw = read_utf8_text(&user_path);
    let shipped = shipped_raw.is_some();
    if !shipped && user_raw.is_none() {
        return None;
    }
    let default_spec = shipped_raw.as_deref().map(|raw| parse_model_rule(raw, &slug));
    let (spec, modified) = match (user_raw.as_deref(), shipped_raw.as_deref()) {
        (Some(user), Some(shipped_text)) => (parse_model_rule(user, &slug), normalize_rule_text(user) != normalize_rule_text(shipped_text)),
        (Some(user), None) => (parse_model_rule(user, &slug), true),
        (None, Some(_)) => (default_spec.clone().expect("shipped spec"), false),
        (None, None) => return None,
    };
    Some(ModelRuleEntry { id: slug, spec, default_spec, shipped, user_override: user_exists, modified, shipped_path, user_path })
}

/// Lists all shipped and user model rules in sorted id order.
pub fn list_model_rules(shipped_rules: &Path, data_dir: &Path) -> Vec<ModelRuleEntry> {
    list_model_rule_ids(shipped_rules, data_dir).into_iter().filter_map(|id| read_model_rule(shipped_rules, data_dir, &id)).collect()
}

/// The `.bak` copy kept beside an instruction or model-rule file.
pub fn backup_path(path: &Path) -> PathBuf {
    let mut backup = path.as_os_str().to_owned();
    backup.push(".bak");
    PathBuf::from(backup)
}

fn remove_file_and_backup(path: &Path) -> Result<(), FsFailure> {
    remove_file_forced(&backup_path(path))?;
    remove_file_forced(path)
}

/// Validates and writes a custom or override model rule; removes the user file when equal to shipped.
pub fn save_model_rule(lane: &InLane<DurabilityIo>, shipped_rules: &Path, data_dir: &Path, spec: &ModelRuleSpec) -> Result<ModelRuleEntry, String> {
    let normalized = spec.normalized();
    let slug = model_rule_slug(&normalized.id).filter(|slug| slug == &normalized.id).ok_or_else(|| {
        "model rule id must be a lowercase hyphenated slug starting with a letter or digit (letters, digits, '-', '.'; no '..' or trailing '.')".to_owned()
    })?;
    if normalized.body.is_empty() {
        return Err("model rule text must not be empty".to_owned());
    }
    if normalized.body.contains('\0') {
        return Err("model rule text must be plain text".to_owned());
    }
    let rendered = serialize_model_rule(&normalized);
    if rendered.len() > MODEL_RULE_MAX_BYTES {
        return Err("model rule text is larger than 256 KB".to_owned());
    }
    let shipped_path = shipped_model_rules_dir(shipped_rules).join(format!("{slug}.md"));
    let user_path = user_model_rules_dir(data_dir).join(format!("{slug}.md"));
    let lock = path_lock(&user_path);
    let _held = lock.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(shipped_raw) = read_utf8_text(&shipped_path)
        && normalize_rule_text(&rendered) == normalize_rule_text(&shipped_raw)
    {
        remove_file_and_backup(&user_path).map_err(|error| error.error.to_string())?;
    } else {
        write_atomic(lane, &user_path, rendered.as_bytes(), true).map_err(|error| error.error.to_string())?;
    }
    read_model_rule(shipped_rules, data_dir, &slug).ok_or_else(|| format!("model rule \"{slug}\" could not be read after saving"))
}

/// Deletes a custom model rule and its `.bak` file; refuses built-in shipped rules.
pub fn delete_model_rule(shipped_rules: &Path, data_dir: &Path, id: &str) -> Result<(), String> {
    let slug = model_rule_slug(id).filter(|slug| slug == id).ok_or_else(|| format!("invalid model rule id \"{id}\""))?;
    let shipped_path = shipped_model_rules_dir(shipped_rules).join(format!("{slug}.md"));
    if shipped_path.exists() {
        return Err(format!("built-in model rule \"{slug}\" cannot be deleted; reset it instead"));
    }
    let user_path = user_model_rules_dir(data_dir).join(format!("{slug}.md"));
    let lock = path_lock(&user_path);
    let _held = lock.lock().unwrap_or_else(PoisonError::into_inner);
    if !user_path.exists() {
        return Err(format!("model rule \"{slug}\" not found"));
    }
    remove_file_and_backup(&user_path).map_err(|error| error.error.to_string())
}

/// Id prefix of a user-created system rule (`<data_dir>/rules/shared/user-*.md`); no shipped rule uses it.
pub const CUSTOM_SYSTEM_RULE_PREFIX: &str = "user-";
const CUSTOM_SYSTEM_RULE_SLUG_MAX: usize = 48;

/// Path to a user system-rule file (`<data_dir>/rules/shared/<id>.md`): an override of a shipped rule or a custom rule.
pub fn user_system_rule_path(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("rules").join("shared").join(format!("{id}.md"))
}

/// Whether `id` names a user-created system rule: the reserved prefix and a valid rule slug.
pub fn is_custom_system_rule_id(id: &str) -> bool {
    id.len() > CUSTOM_SYSTEM_RULE_PREFIX.len() && id.starts_with(CUSTOM_SYSTEM_RULE_PREFIX) && model_rule_slug(id).as_deref() == Some(id)
}

/// Sorted ids of the custom system rules under `<data_dir>/rules/shared`.
pub fn list_custom_system_rule_ids(data_dir: &Path) -> Vec<String> {
    scan_markdown_stems(&data_dir.join("rules").join("shared")).into_iter().filter(|id| is_custom_system_rule_id(id)).collect()
}

/// The ids a custom system rule created by `op` may take, in order: `user-<slug of label>` (a label with no ASCII letter or
/// digit gets `user-rule-<8 hex of op>`), then that id with the op's 8 hex added; a creation takes the first that is free.
pub fn custom_system_rule_id_candidates(label: &str, op: &str) -> [String; 2] {
    let mut slug = String::new();
    for c in label.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.truncate(CUSTOM_SYSTEM_RULE_SLUG_MAX);
    let slug = slug.trim_end_matches('-');
    let digest = Sha256::digest(op.as_bytes());
    let tag: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
    // A title with nothing to spell an id from gets one of its own creation, so such rules do not share `user-rule`.
    let base = if slug.is_empty() { format!("{CUSTOM_SYSTEM_RULE_PREFIX}rule-{tag}") } else { format!("{CUSTOM_SYSTEM_RULE_PREFIX}{slug}") };
    let own = format!("{base}-{tag}");
    [base, own]
}

/// The first free id of [`custom_system_rule_id_candidates`], else that op's id numbered `-2`, `-3`, ….
pub fn new_custom_system_rule_id(label: &str, op: &str, taken: impl Fn(&str) -> bool) -> String {
    let [base, own] = custom_system_rule_id_candidates(label, op);
    if !taken(&base) {
        return base;
    }
    if !taken(&own) {
        return own;
    }
    (2u32..).map(|n| format!("{own}-{n}")).find(|id| !taken(id)).expect("an unbounded range yields a free id")
}

/// Parsed `<data_dir>/rules/shared/user-*.md` custom system rule.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SystemRuleSpec {
    pub label: String,
    pub body: String,
}

impl SystemRuleSpec {
    /// The label on one line and the body trimmed, with LF line endings, as the file keeps them.
    pub fn normalized(&self) -> Self {
        Self { label: single_line(&self.label), body: js_trim(&self.body.replace("\r\n", "\n")).to_owned() }
    }
}

/// Parses a custom system rule: its `label:` frontmatter (the id when absent) and its literal body.
pub fn parse_system_rule(markdown: &str, fallback_id: &str) -> SystemRuleSpec {
    let text = markdown.replace("\r\n", "\n");
    let lines: Vec<&str> = text.split('\n').collect();
    let fence = |line: &str| line.trim_end_matches([' ', '\t']) == "---";
    let closing = if lines.first().is_some_and(|line| fence(line)) { lines.iter().skip(1).position(|line| fence(line)).map(|at| at + 1) } else { None };
    let Some(closing) = closing else {
        return SystemRuleSpec { label: fallback_id.to_owned(), body: js_trim(&text).to_owned() };
    };
    let label = lines[1..closing]
        .iter()
        .filter_map(|line| line.split_once(':').filter(|(key, _)| js_trim(key) == "label").map(|(_, value)| js_trim(value)))
        .map(|value| match serde_json::from_str::<String>(value) {
            Ok(quoted) if value.starts_with('"') => quoted,
            _ => {
                let value = value.strip_prefix(['\'', '"']).unwrap_or(value);
                js_trim(value.strip_suffix(['\'', '"']).unwrap_or(value)).to_owned()
            }
        })
        .map(|label| single_line(&label))
        .find(|label| !label.is_empty())
        .unwrap_or_else(|| fallback_id.to_owned());
    SystemRuleSpec { label, body: js_trim(&lines[closing + 1..].join("\n")).to_owned() }
}

/// Serializes a custom system rule: the title as a JSON string in its `label:` frontmatter (quotes and colons kept
/// exactly), then the body.
pub fn serialize_system_rule(spec: &SystemRuleSpec) -> String {
    let spec = spec.normalized();
    format!("---\nlabel: {}\n---\n\n{}\n", serde_json::Value::String(spec.label), spec.body)
}

/// 24-hex SHA-256 revision shared with the `instructions` domain's optimistic-concurrency check.
pub fn instruction_revision(usable: bool, problem: Option<&str>, digest_body: &str) -> String {
    let digest = Sha256::digest(format!("{}\0{}\0{digest_body}", if usable { "user" } else { "default" }, problem.unwrap_or("")).as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    hex[..24].to_owned()
}

/// Normalizes and validates a project-instruction slug (`data_dir/projects/<slug>.md`).
pub fn project_instruction_slug(raw: &str) -> Option<String> {
    model_rule_slug(raw)
}

/// Parsed `data_dir/projects/<id>.md` instruction specification.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProjectInstructionSpec {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub body: String,
}

fn default_project_label(id: &str) -> String {
    if id == COMMON_PROJECT_ID { COMMON_PROJECT_LABEL.to_owned() } else { id.to_owned() }
}

impl ProjectInstructionSpec {
    pub fn normalized(&self) -> Self {
        let id = single_line(&self.id);
        let label = single_line(&self.label);
        let label = if label.is_empty() { default_project_label(&id) } else { label };
        let path = self.path.as_deref().map(single_line).filter(|value| !value.is_empty());
        Self { id, label, path, body: js_trim(&self.body.replace("\r\n", "\n")).to_owned() }
    }
}

/// Parses an optional single-line `key: value` frontmatter project-instruction markdown document.
pub fn parse_project_instruction(markdown: &str, fallback_id: &str) -> ProjectInstructionSpec {
    let (meta, body) = read_document(markdown);
    let id = meta.get("id").and_then(serde_json::Value::as_str).map(single_line).filter(|value| !value.is_empty()).unwrap_or_else(|| fallback_id.to_owned());
    let label =
        meta.get("label").and_then(serde_json::Value::as_str).map(single_line).filter(|value| !value.is_empty()).unwrap_or_else(|| default_project_label(&id));
    let path = meta.get("path").and_then(serde_json::Value::as_str).map(single_line).filter(|value| !value.is_empty());
    ProjectInstructionSpec { id, label, path, body: js_trim(&body.replace("\r\n", "\n")).to_owned() }
}

/// Serializes `spec` for `data_dir/projects/<id>.md`.
pub fn serialize_project_instruction(spec: &ProjectInstructionSpec) -> String {
    let spec = spec.normalized();
    let starts_with_fence = spec.body.split('\n').next().is_some_and(|line| line.trim_end_matches([' ', '\t', '\r']) == "---");
    if spec.id == COMMON_PROJECT_ID && spec.path.is_none() && spec.label == COMMON_PROJECT_LABEL && !starts_with_fence {
        return format!("{}\n", spec.body);
    }
    let mut lines = vec!["---".to_owned(), format!("id: {}", spec.id), format!("label: {}", spec.label)];
    if let Some(path) = &spec.path {
        lines.push(format!("path: {path}"));
    }
    lines.push("---".to_owned());
    format!("{}\n\n{}\n", lines.join("\n"), spec.body)
}

/// Resolved project-instruction entry under `data_dir/projects/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectInstructionEntry {
    pub id: String,
    pub spec: ProjectInstructionSpec,
    pub exists: bool,
    pub custom: bool,
    pub revision: String,
    pub file_path: PathBuf,
}

fn read_project_instruction_entry(data_dir: &Path, slug: &str) -> Option<ProjectInstructionEntry> {
    let file_path = project_instruction_path(data_dir, slug);
    let custom = slug != COMMON_PROJECT_ID;
    let raw = read_utf8_text(&file_path).map(|text| text.trim_end_matches(is_js_space).to_owned());
    let Some(raw) = raw.filter(|text| !text.is_empty()) else {
        if custom {
            return None;
        }
        return Some(ProjectInstructionEntry {
            id: slug.to_owned(),
            spec: ProjectInstructionSpec { id: slug.to_owned(), label: default_project_label(slug), path: None, body: String::new() },
            exists: false,
            custom: false,
            revision: instruction_revision(false, None, ""),
            file_path,
        });
    };
    let mut spec = parse_project_instruction(&raw, slug);
    spec.id = slug.to_owned();
    let usable = !spec.body.is_empty();
    let digest_body = if usable { raw.as_str() } else { "" };
    let revision = instruction_revision(usable, (!usable).then_some("empty"), digest_body);
    Some(ProjectInstructionEntry { id: slug.to_owned(), spec, exists: true, custom, revision, file_path })
}

/// Lists `"common"` followed by sorted user `data_dir/projects/*.md` ids.
pub fn list_project_instruction_ids(data_dir: &Path) -> Vec<String> {
    let mut ids = vec![COMMON_PROJECT_ID.to_owned()];
    for stem in scan_markdown_stems(&project_instructions_dir(data_dir)) {
        if stem != COMMON_PROJECT_ID {
            ids.push(stem);
        }
    }
    ids
}

/// Reads a single project instruction by id (`"common"` returns an empty entry when absent).
pub fn read_project_instruction(data_dir: &Path, id: &str) -> Option<ProjectInstructionEntry> {
    let slug = project_instruction_slug(id)?;
    read_project_instruction_entry(data_dir, &slug)
}

/// Lists `"common"` and all valid project instruction files under `data_dir/projects/`.
pub fn list_project_instructions(data_dir: &Path) -> Vec<ProjectInstructionEntry> {
    list_project_instruction_ids(data_dir).into_iter().filter_map(|id| read_project_instruction_entry(data_dir, &id)).collect()
}

/// Validates and atomically writes `data_dir/projects/<id>.md` under its path lock.
pub fn save_project_instruction(
    lane: &InLane<DurabilityIo>,
    data_dir: &Path,
    spec: &ProjectInstructionSpec,
    expected_revision: Option<&str>,
) -> Result<ProjectInstructionEntry, String> {
    let normalized = spec.normalized();
    let slug = project_instruction_slug(&normalized.id).filter(|slug| slug == &normalized.id).ok_or_else(|| {
        "project instruction id must be a lowercase hyphenated slug starting with a letter or digit (letters, digits, '-', '.'; no '..' or trailing '.')"
            .to_owned()
    })?;
    if normalized.body.is_empty() {
        return Err("project instruction text must not be empty".to_owned());
    }
    if normalized.body.contains('\0') {
        return Err("project instruction text must be plain text".to_owned());
    }
    let rendered = serialize_project_instruction(&normalized);
    if rendered.len() > PROJECT_INSTRUCTION_MAX_BYTES {
        return Err("project instruction text is larger than 256 KB".to_owned());
    }
    let file_path = project_instruction_path(data_dir, &slug);
    let lock = path_lock(&file_path);
    let _held = lock.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(expected) = expected_revision {
        let current = read_project_instruction_entry(data_dir, &slug).map(|entry| entry.revision).unwrap_or_else(|| instruction_revision(false, None, ""));
        if expected != current {
            return Err(format!("INSTRUCTION_FILE_CONFLICT: \"{slug}\" changed since it was loaded"));
        }
    }
    write_atomic(lane, &file_path, rendered.as_bytes(), true).map_err(|error| error.error.to_string())?;
    read_project_instruction_entry(data_dir, &slug).ok_or_else(|| format!("project instruction \"{slug}\" could not be read after saving"))
}

/// Deletes a custom project instruction (or clears `"common"` if present) along with its `.bak` file.
/// Returns `Ok(true)` when the markdown file existed and was removed.
pub fn delete_project_instruction(data_dir: &Path, id: &str, expected_revision: Option<&str>) -> Result<bool, String> {
    let slug = project_instruction_slug(id).filter(|slug| slug == id).ok_or_else(|| format!("invalid project instruction id \"{id}\""))?;
    let file_path = project_instruction_path(data_dir, &slug);
    let lock = path_lock(&file_path);
    let _held = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let existed = file_path.exists();
    if slug != COMMON_PROJECT_ID && !existed {
        return Err(format!("project instruction \"{slug}\" not found"));
    }
    if let Some(expected) = expected_revision {
        let current = read_project_instruction_entry(data_dir, &slug).map(|entry| entry.revision).unwrap_or_else(|| instruction_revision(false, None, ""));
        if expected != current {
            return Err(format!("INSTRUCTION_FILE_CONFLICT: \"{slug}\" changed since it was loaded"));
        }
    }
    remove_file_forced(&backup_path(&file_path)).map_err(|error| error.error.to_string())?;
    if existed {
        remove_file_forced(&file_path).map_err(|error| error.error.to_string())?;
    }
    Ok(existed)
}

#[cfg(test)]
mod tests {
    use mixdog_rt::LaneToken;

    use super::*;

    fn on_durability<R: Send + 'static>(job: impl FnOnce(&InLane<DurabilityIo>) -> R + Send + 'static) -> R {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async { mixdog_rt::testing::tokens().durability_io.submit(&mixdog_rt::CancellationToken::new(), job).unwrap().await.unwrap() })
    }

    #[test]
    fn harness_meta_round_trips_and_removes_file_when_empty() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().to_path_buf();
        assert_eq!(load_harness_meta(&data).unwrap(), HarnessMeta::default());

        let meta = HarnessMeta {
            disabled_blocks: vec![" shared/05-tool-calls ".into(), String::new(), "shared/05-tool-calls".into()],
            order: BTreeMap::from([
                ("shared".into(), vec!["10-tool-workflow".into(), "05-tool-calls".into(), "10-tool-workflow".into()]),
                ("empty".into(), vec!["  ".into()]),
            ]),
            disabled_tools: vec!["web_search".into(), "web_search".into()],
            class_disabled_tools: BTreeMap::new(),
            class_tool_loading: BTreeMap::new(),
        };
        let saved = on_durability({
            let data = data.clone();
            move |lane| save_harness_meta(lane, &data, &meta).unwrap()
        });
        assert!(harness_meta_path(&data).is_file());
        assert_eq!(saved.disabled_blocks, ["shared/05-tool-calls"]);
        assert_eq!(saved.order.len(), 1);
        assert_eq!(saved.order["shared"], ["10-tool-workflow", "05-tool-calls"]);
        assert_eq!(saved.disabled_tools, ["web_search"]);
        assert!(saved.is_block_disabled("shared", "05-tool-calls"));
        assert!(!saved.is_block_disabled("role", "05-tool-calls"));
        assert_eq!(load_harness_meta(&data).unwrap(), saved);

        let cleared = on_durability({
            let data = data.clone();
            move |lane| {
                let (next, changed) = update_harness_meta(lane, &data, |m| {
                    m.clear_group("shared", |_| false);
                    m.disabled_tools.clear();
                })
                .unwrap();
                assert!(changed);
                next
            }
        });
        assert!(cleared.is_empty());
        assert!(!harness_meta_path(&data).exists(), "empty harness.json must be removed");
    }

    /// `classDisabledTools`: unknown keys dropped, lists normalized like `disabledTools`, a present key (even empty)
    /// replaces `disabledTools` for its class, an absent one falls back to it, and an empty map is not written.
    #[test]
    fn class_disabled_tools_normalize_round_trip_and_fall_back() {
        let mut meta = HarnessMeta::default();
        meta.apply_patch(
            None,
            None,
            Some(vec!["grep".into()]),
            Some(BTreeMap::from([
                (" agent ".into(), vec![" shell ".into(), "load_tool".into(), "shell".into()]),
                ("bot".into(), Vec::new()),
                ("readonlyAgent".into(), vec!["web_fetch".into()]),
                ("worker".into(), vec!["read".into()]),
            ])),
            None,
        );
        assert_eq!(
            meta.class_disabled_tools,
            BTreeMap::from([("agent".into(), vec!["shell".to_owned()]), ("bot".into(), Vec::new()), ("readonlyAgent".into(), vec!["web_fetch".to_owned()])])
        );
        assert_eq!(meta.disabled_tools_for(SessionClass::Lead), ["grep"], "absent key falls back to disabledTools");
        assert_eq!(meta.disabled_tools_for(SessionClass::Agent), ["shell"]);
        assert!(meta.disabled_tools_for(SessionClass::Bot).is_empty(), "a present empty list replaces disabledTools");
        assert!(meta.is_tool_disabled_for(SessionClass::ReadOnlyAgent, "image_fetch"));
        assert!(!meta.is_tool_disabled_for(SessionClass::Agent, "grep"));

        let json = serde_json::to_value(&meta).unwrap();
        assert_eq!(json["classDisabledTools"], serde_json::json!({ "agent": ["shell"], "bot": [], "readonlyAgent": ["web_fetch"] }));
        assert_eq!(parse_harness_meta(&serde_json::to_vec(&json).unwrap()), meta);
        assert!(serde_json::to_value(HarnessMeta::default()).unwrap().get("classDisabledTools").is_none(), "empty map omitted");

        let only_class = HarnessMeta { class_disabled_tools: BTreeMap::from([("bot".into(), Vec::new())]), ..HarnessMeta::default() };
        assert!(!only_class.is_empty(), "a present class key keeps harness.json");
        let unknown = parse_harness_meta(br#"{"classDisabledTools":{"worker":["read"]}}"#);
        assert!(unknown.is_empty());
    }

    /// `classToolLoading`: only overrides are kept (an entry equal to the class default, a bridge tool, an empty name or an
    /// unknown class is dropped), the map round-trips through `harness.json`, an empty map is not written, and a value
    /// other than `eager`/`deferred` is refused.
    #[test]
    fn class_tool_loading_keeps_only_overrides_and_round_trips() {
        let mut meta = HarnessMeta::default();
        let loading = |entries: &[(&str, ToolLoading)]| -> BTreeMap<String, ToolLoading> { entries.iter().map(|(t, l)| ((*t).to_owned(), *l)).collect() };
        meta.apply_patch(
            None,
            None,
            None,
            None,
            Some(BTreeMap::from([
                (
                    " lead ".into(),
                    loading(&[
                        (" memory ", ToolLoading::Eager),
                        ("read", ToolLoading::Eager),
                        ("call_tool", ToolLoading::Deferred),
                        ("", ToolLoading::Eager),
                        ("mcp__srv__x", ToolLoading::Eager),
                    ]),
                ),
                ("bot".into(), loading(&[("react", ToolLoading::Deferred)])),
                ("agent".into(), loading(&[("web_fetch", ToolLoading::Deferred)])),
                ("worker".into(), loading(&[("read", ToolLoading::Deferred)])),
            ])),
        );
        assert_eq!(
            meta.class_tool_loading,
            BTreeMap::from([
                ("agent".into(), loading(&[("web_fetch", ToolLoading::Deferred)])),
                ("lead".into(), loading(&[("mcp__srv__x", ToolLoading::Eager), ("memory", ToolLoading::Eager)])),
            ])
        );
        assert_eq!(meta.tool_loading_for(SessionClass::Lead).get("memory"), Some(&ToolLoading::Eager));
        assert!(meta.tool_loading_for(SessionClass::Bot).is_empty());
        let json = serde_json::to_value(&meta).unwrap();
        assert_eq!(
            json["classToolLoading"],
            serde_json::json!({ "agent": { "web_fetch": "deferred" }, "lead": { "mcp__srv__x": "eager", "memory": "eager" } })
        );
        assert_eq!(parse_harness_meta(&serde_json::to_vec(&json).unwrap()), meta);
        assert!(!meta.is_empty());
        assert!(serde_json::to_value(HarnessMeta::default()).unwrap().get("classToolLoading").is_none(), "empty map omitted");
        // One invalid loading value drops that entry alone: the rest of harness.json (its disabled tools above all) still reads.
        let mixed = parse_harness_meta_strict(
            br#"{"disabledTools":["grep"],"classToolLoading":{"lead":{"read":"lazy","memory":"eager"},"bot":["x"],"agent":{"shell":7}}}"#,
        )
        .expect("an invalid loading entry leaves the file readable");
        assert_eq!(mixed.disabled_tools, ["grep"]);
        assert_eq!(mixed.class_tool_loading, BTreeMap::from([("lead".into(), loading(&[("memory", ToolLoading::Eager)]))]));
        assert!(parse_harness_meta(br#"{"classToolLoading":{"lead":{"read":"eager"}}}"#).is_empty(), "a default-equal entry is no override");
    }

    #[test]
    fn model_rule_slug_rejects_traversal_and_invalid_names() {
        assert_eq!(model_rule_slug("sample-model-rule").as_deref(), Some("sample-model-rule"));
        assert_eq!(model_rule_slug("gpt-4.1").as_deref(), Some("gpt-4.1"));
        for bad in ["", " ", "../evil", "a/b", "a\\b", ".hidden", "trailing.", "a..b"] {
            assert_eq!(model_rule_slug(bad), None, "{bad}");
        }
    }

    #[test]
    fn model_rule_round_trip_override_removal_and_delete() {
        let dir = tempfile::tempdir().unwrap();
        let shipped = dir.path().join("shipped-rules");
        let data = dir.path().join("data");
        std::fs::create_dir_all(shipped.join("models")).unwrap();
        let shipped_md =
            "---\nid: sample-shipped\nlabel: Sample Shipped\nmodel: sample-model\nlanguage: ko, zh-Hans\nrole: lead, bot\n---\n\nKeep replies in {language}.\n";
        std::fs::write(shipped.join("models/sample-shipped.md"), shipped_md).unwrap();

        let parsed = parse_model_rule(shipped_md, "sample-shipped");
        assert_eq!(parsed.id, "sample-shipped");
        assert!(parsed.language.contains(&"zh-Hans".to_owned()));
        assert_eq!(normalize_rule_text(&serialize_model_rule(&parsed)), normalize_rule_text(shipped_md));

        let mut edited = parsed.clone();
        edited.body = "Custom reminder in {language}.".into();
        let updated = on_durability({
            let (shipped, data) = (shipped.clone(), data.clone());
            move |lane| save_model_rule(lane, &shipped, &data, &edited).unwrap()
        });
        assert!(updated.shipped && updated.user_override && updated.modified);
        assert!(updated.user_path.is_file());

        let reverted = on_durability({
            let (shipped, data) = (shipped.clone(), data.clone());
            move |lane| save_model_rule(lane, &shipped, &data, &parsed).unwrap()
        });
        assert!(reverted.shipped && !reverted.user_override && !reverted.modified);
        assert!(!reverted.user_path.exists(), "equal-to-shipped save must remove user copy");
        assert!(delete_model_rule(&shipped, &data, "sample-shipped").is_err());

        let custom =
            ModelRuleSpec { id: "my-rule".into(), label: "My Rule".into(), model: vec!["gpt-5".into()], body: "Stay concise.".into(), ..Default::default() };
        let created = on_durability({
            let (shipped, data) = (shipped.clone(), data.clone());
            move |lane| save_model_rule(lane, &shipped, &data, &custom).unwrap()
        });
        assert!(!created.shipped && created.user_override);
        assert_eq!(list_model_rule_ids(&shipped, &data), vec!["my-rule", "sample-shipped"]);

        std::fs::write(data.join("rules/models/my-rule.md.bak"), "old").unwrap();
        delete_model_rule(&shipped, &data, "my-rule").unwrap();
        assert!(!data.join("rules/models/my-rule.md").exists());
        assert!(!data.join("rules/models/my-rule.md.bak").exists());
    }

    #[test]
    fn automatic_bridge_tools_are_stripped_and_fetch_aliases_follow_web_fetch() {
        assert_eq!(AUTOMATIC_BRIDGE_TOOLS, ["load_tool", "call_tool"]);
        assert!(is_automatic_bridge_tool("load_tool"));
        assert!(is_automatic_bridge_tool(" CALL_TOOL "));
        assert!(!is_automatic_bridge_tool("grep"));

        let mut meta = HarnessMeta::default();
        meta.apply_patch(None, None, Some(vec!["load_tool".into(), "CALL_TOOL".into(), " web_fetch ".into(), "local_fetch".into(), "grep".into()]), None, None);
        assert!(!meta.disabled_tools.iter().any(|name| is_automatic_bridge_tool(name)));
        assert!(!meta.is_tool_disabled("load_tool"));
        assert!(!meta.is_tool_disabled("call_tool"));
        assert!(meta.is_tool_disabled("web_fetch"));
        assert!(meta.is_tool_disabled(" local_fetch "));
        assert!(meta.is_tool_disabled("image_fetch"));
        assert!(meta.is_tool_disabled("GREP"));

        // `local_fetch`/`image_fetch` follow `web_fetch`, not standalone entries.
        let alias_only = HarnessMeta { disabled_tools: vec!["local_fetch".into()], ..Default::default() };
        assert!(!alias_only.is_tool_disabled("local_fetch"));
        assert!(!alias_only.is_tool_disabled("image_fetch"));

        // A raw `harness.json` containing only automatic tools is stripped to empty on load.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(harness_meta_path(dir.path()), r#"{"disabledTools":["load_tool","call_tool"]}"#).unwrap();
        assert_eq!(load_harness_meta(dir.path()).unwrap(), HarnessMeta::default());
    }

    #[test]
    fn project_instruction_round_trip_conflict_and_delete() {
        for bad in ["", " ", "../escape", "a/b", "a\\b", ".hidden", "a..b", "end."] {
            assert_eq!(project_instruction_slug(bad), None, "{bad}");
        }
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().to_path_buf();

        // `common` is always listed as an empty entry before creation.
        assert_eq!(list_project_instruction_ids(&data), vec!["common"]);
        let initial_common = read_project_instruction(&data, "common").expect("common entry");
        assert!(!initial_common.exists && !initial_common.custom && initial_common.spec.body.is_empty());

        let common_spec = ProjectInstructionSpec { id: "common".into(), body: "Use concise replies.".into(), ..Default::default() };
        let saved_common = on_durability({
            let data = data.clone();
            let spec = common_spec.clone();
            let rev = initial_common.revision.clone();
            move |lane| save_project_instruction(lane, &data, &spec, Some(&rev)).unwrap()
        });
        assert!(saved_common.exists && saved_common.spec.body == "Use concise replies.");
        assert_eq!(std::fs::read_to_string(project_instruction_path(&data, "common")).unwrap(), "Use concise replies.\n");

        // Stale expected revision is refused.
        let conflict = on_durability({
            let data = data.clone();
            let spec = common_spec;
            let stale = initial_common.revision.clone();
            move |lane| save_project_instruction(lane, &data, &spec, Some(&stale)).unwrap_err()
        });
        assert!(conflict.contains("INSTRUCTION_FILE_CONFLICT"), "{conflict}");

        let proj_spec =
            ProjectInstructionSpec { id: "alpha".into(), label: "Alpha App".into(), path: Some("C:\\repo\\alpha".into()), body: "Run cargo check.".into() };
        let saved_proj = on_durability({
            let data = data.clone();
            move |lane| save_project_instruction(lane, &data, &proj_spec, None).unwrap()
        });
        assert!(saved_proj.custom && saved_proj.spec.label == "Alpha App" && saved_proj.spec.path.as_deref() == Some("C:\\repo\\alpha"));
        assert_eq!(list_project_instruction_ids(&data), vec!["common", "alpha"]);

        // Empty-body (frontmatter-only) file hashes the same empty digest body as the domain service.
        std::fs::write(project_instruction_path(&data, "alpha"), "---\nid: alpha\nlabel: Alpha\n---\n").unwrap();
        let empty_entry = read_project_instruction(&data, "alpha").unwrap();
        assert_eq!(empty_entry.revision, instruction_revision(false, Some("empty"), ""));

        std::fs::write(data.join("projects/alpha.md.bak"), "bak").unwrap();
        assert!(delete_project_instruction(&data, "alpha", Some(&empty_entry.revision)).unwrap());
        assert!(!project_instruction_path(&data, "alpha").exists());
        assert!(!data.join("projects/alpha.md.bak").exists());
        assert!(delete_project_instruction(&data, "alpha", None).is_err());

        // Deleting `common` removes its file while keeping it listed.
        assert!(delete_project_instruction(&data, "common", None).unwrap());
        assert!(!delete_project_instruction(&data, "common", None).unwrap());
        assert_eq!(list_project_instruction_ids(&data), vec!["common"]);
    }

    #[test]
    fn serialize_project_instruction_guards_opening_fence_with_trailing_spaces_tabs_and_crlf() {
        for body in ["---   \ntitle: fake\n---\n\nReal body.", "---\t\n# Heading\n---", "---\t \r\nkey: val\n---"] {
            let spec = ProjectInstructionSpec { id: "common".into(), body: body.into(), ..Default::default() };
            let serialized = serialize_project_instruction(&spec);
            assert!(serialized.starts_with("---\nid: common\nlabel: Common\n---\n\n"), "{serialized:?}");
            let parsed = parse_project_instruction(&serialized, "common");
            assert_eq!(parsed.id, "common");
            assert_eq!(parsed.label, "Common");
            assert_eq!(parsed.body, spec.normalized().body);
        }
    }

    /// A custom system rule's title survives the file exactly (quotes, colons, backslashes); a hand-written plain
    /// `label:` still reads, and a body that opens with its own fence stays text.
    #[test]
    fn system_rule_titles_round_trip_through_the_file() {
        for label in ["\"English\" only", "'single'", "a: b", "back\\slash", "\"", "한국어 규칙"] {
            let spec = SystemRuleSpec { label: label.to_owned(), body: "---\nnot meta\n---\nText.".to_owned() };
            assert_eq!(parse_system_rule(&serialize_system_rule(&spec), "user-x"), spec, "{label}");
        }
        assert_eq!(parse_system_rule("---\r\nlabel: Plain title\r\n---\r\n\r\nBody.\r\n", "user-x").label, "Plain title");
        assert_eq!(parse_system_rule("Body only.", "user-x"), SystemRuleSpec { label: "user-x".into(), body: "Body only.".into() });
    }
}
