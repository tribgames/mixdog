//! The model-facing Media Studio tool (`runtime/media/tool.mjs`): a thin client of the media graph
//! (lanes, jobs, store), so a generation started here shows up in the Studio gallery and a lane
//! added to the catalog is available here without a code change. [`MediaToolService`] is the
//! [`ToolService`] behind `ServiceTool::media`; the graph it talks to is the [`MediaGraph`] seam
//! (Node's injectable `deps`), [`StudioGraph`] over `MediaJobs` and `MediaStore` in production.

use std::io::Read as _;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use mixdog_core_api::CoreError;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_base::support::{FsFailure, FsStep, io_failure};
use mixdog_js::{js_trim, json_number, number_to_string, to_number, value_to_string};
use mixdog_rt::DurabilityIo;
use mixdog_tools::orch::service::{ServiceCall, ToolService};
use mixdog_tools::orch::util::PortError;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::jobs::{MAX_REFERENCE_BYTES, MediaFailure, MediaJobs};
use super::lanes::MEDIA_KINDS;
use super::store::MediaStore;
use crate::lane::{in_lane, io_in_lane, on_lane};

pub const MEDIA_ACTIONS: [&str; 4] = ["list", "generate", "status", "cancel"];
const DEFAULT_LANE: &str = "openai-oauth";

/// What the tool reads of the media graph: Node's `deps` (`lanes`, `jobs`, `store`, `defaults`,
/// `accounts`) as one seam.
#[async_trait]
pub trait MediaGraph: Send + Sync {
    /// `listMediaLanes()`, or under a provider account (withProviderAccount); a provider or
    /// account id that is refused is Node's thrown `TypeError` text.
    async fn lanes(&self, account: Option<(&str, &str)>) -> Result<Vec<Value>, String>;
    /// `mediaLaneAccountProvider(lane)`: the provider whose account a pin on `lane` names; empty
    /// when the lane has none.
    fn account_provider(&self, lane: &str) -> String;
    /// `startMediaJob(input)`: the job snapshot.
    async fn start(&self, input: &Value) -> Result<Value, MediaFailure>;
    /// `getMediaJob(id)`.
    fn get(&self, id: &str) -> Option<Value>;
    /// `cancelMediaJob(id)`: `{ id, canceled }`.
    fn cancel(&self, id: &str) -> Value;
    /// `resolveMediaFile(id, { variant: 'original' }).path`.
    async fn original_path(&self, asset_id: &str) -> Option<PathBuf>;
    /// `getMediaDefault(kind)`: the lane and model last chosen.
    async fn remembered(&self, kind: &str) -> Option<Value>;
    /// `getMediaPin(kind)`.
    async fn pin(&self, kind: &str) -> Option<Value>;
    /// Looks up a saved Studio asset by `jobId` or `assetId` when the in-memory job has expired.
    async fn asset_for(&self, id: &str) -> Option<Value> {
        let _ = id;
        None
    }
}

/// The provider-account scope of a pinned lane (`provider-auth-binding.mjs`
/// `withProviderAccount`), owed by the account layer.
#[async_trait]
pub trait PinnedAccounts: Send + Sync {
    fn provider_of(&self, lane: &str) -> String;
    /// The lane catalog as `account` of `provider` sees it.
    async fn lanes_as(&self, provider: &str, account: &str) -> Result<Vec<Value>, String>;
}

/// [`MediaGraph`] over the Studio's jobs and store.
pub struct StudioGraph {
    pub jobs: Arc<MediaJobs>,
    pub store: Arc<MediaStore>,
    /// `None`: a pinned account is not applied (Node's `mediaLaneAccountProvider?.()` absent).
    pub accounts: Option<Arc<dyn PinnedAccounts>>,
}

#[async_trait]
impl MediaGraph for StudioGraph {
    async fn lanes(&self, account: Option<(&str, &str)>) -> Result<Vec<Value>, String> {
        if let (Some((provider, name)), Some(accounts)) = (account, &self.accounts) {
            return accounts.lanes_as(provider, name).await;
        }
        Ok(self.jobs.lanes().await.as_array().cloned().unwrap_or_default())
    }

    fn account_provider(&self, lane: &str) -> String {
        self.accounts.as_ref().map(|accounts| accounts.provider_of(lane)).unwrap_or_default()
    }

    async fn start(&self, input: &Value) -> Result<Value, MediaFailure> {
        self.jobs.start(input).await
    }

    fn get(&self, id: &str) -> Option<Value> {
        self.jobs.get(id)
    }

    fn cancel(&self, id: &str) -> Value {
        self.jobs.cancel(id)
    }

    async fn original_path(&self, asset_id: &str) -> Option<PathBuf> {
        let id = asset_id.to_owned();
        let entry = self.store.run(move |store| store.resolve_file(&id)).await.ok()?.ok()??;
        entry.get("path").and_then(Value::as_str).filter(|p| !p.is_empty()).map(PathBuf::from)
    }

    async fn remembered(&self, kind: &str) -> Option<Value> {
        let kind = json!(kind);
        let store = self.store.clone();
        store.run(move |store| store.get_default(Some(&kind))).await.ok().filter(|v| !v.is_null())
    }

    async fn pin(&self, kind: &str) -> Option<Value> {
        let store = self.store.clone();
        store.run(|store| store.get_pins()).await.ok()?.get(kind).filter(|v| !v.is_null()).cloned()
    }

    async fn asset_for(&self, id: &str) -> Option<Value> {
        let id = id.to_owned();
        self.store.run(move |store| store.find_asset_by_job_or_id(&id)).await.ok()?.ok()?
    }
}

// ── errors and small helpers ──────────────────────────────────────────────

/// `MediaToolError` and the coded errors of the graph: the message, a code a deeper layer set,
/// and the extra members the reply carries.
#[derive(Debug, Default)]
struct ToolFailure {
    message: String,
    code: Option<String>,
    extra: Map<String, Value>,
}

impl ToolFailure {
    fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), ..Self::default() }
    }

    fn with(mut self, key: &str, value: Value) -> Self {
        self.extra.insert(key.to_owned(), value);
        self
    }

    fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }
}

impl From<MediaFailure> for ToolFailure {
    fn from(failure: MediaFailure) -> Self {
        let mut extra = Map::new();
        if let Some(resets_at) = failure.resets_at.filter(|r| !r.is_empty()) {
            extra.insert("resetsAt".into(), json!(resets_at));
        }
        if let Some(refusal) = failure.refusal {
            extra.insert("imageRefusal".into(), super::jobs::refusal_json(&refusal));
        }
        Self { message: failure.message, code: failure.code, extra }
    }
}

type Done<T> = Result<T, ToolFailure>;

/// `clean(value)`: `String(value ?? '').trim()`.
fn clean(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(other) => js_trim(&value_to_string(other)).to_owned(),
    }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

fn text(value: &Value, key: &str) -> String {
    value.get(key).filter(|v| !v.is_null()).map(value_to_string).unwrap_or_default()
}

/// `path.toNamespacedPath`, which every `fs` call of Node applies on Windows: the resolved path
/// behind `\\?\`, so the name reaches the file system as written. Win32 would trim a trailing `.`
/// (`dotted.` is created as `dotted`). The errors still name the path as given.
pub(super) fn namespaced(path: &Path) -> PathBuf {
    let Some(Component::Prefix(prefix)) = path.components().next() else { return path.to_owned() };
    let resolved = mixdog_workspace::pathguard::lexical(path);
    match prefix.kind() {
        Prefix::Disk(_) => PathBuf::from(format!(r"\\?\{}", resolved.display())),
        Prefix::UNC(..) => PathBuf::from(format!(r"\\?\UNC\{}", resolved.to_string_lossy().trim_start_matches('\\'))),
        _ => path.to_owned(),
    }
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn read_file(lane: &mixdog_rt::InLane<DurabilityIo>, path: &Path) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    mixdog_fsio::File::open(lane, namespaced(path))?.take(MAX_REFERENCE_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

enum CopyError {
    Fs(FsFailure),
    TargetExists(PathBuf),
}

struct CopiedAsset {
    output: PathBuf,
    mime: Option<&'static str>,
}

fn detect_media_format(lane: &mixdog_rt::InLane<DurabilityIo>, path: &Path) -> (Option<&'static str>, Option<&'static str>) {
    let mut header = [0u8; 12];
    if let Ok(mut file) = mixdog_fsio::File::open(lane, namespaced(path))
        && let Ok(n) = file.read(&mut header)
    {
        if n >= 8 && header[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
            return (Some(".png"), Some("image/png"));
        }
        if n >= 3 && header[..3] == [0xFF, 0xD8, 0xFF] {
            return (Some(".jpg"), Some("image/jpeg"));
        }
        if n >= 12 && &header[..4] == b"RIFF" && &header[8..12] == b"WEBP" {
            return (Some(".webp"), Some("image/webp"));
        }
        if n >= 8 && &header[4..8] == b"ftyp" {
            return (Some(".mp4"), Some("video/mp4"));
        }
    }
    match extname(&path.to_string_lossy()).to_ascii_lowercase().as_str() {
        ".png" => (Some(".png"), Some("image/png")),
        ".jpg" | ".jpeg" => (Some(".jpg"), Some("image/jpeg")),
        ".webp" => (Some(".webp"), Some("image/webp")),
        ".mp4" => (Some(".mp4"), Some("video/mp4")),
        _ => (None, None),
    }
}

fn ext_matches_real(target_ext: &str, real_ext: &str) -> bool {
    let lower = target_ext.to_ascii_lowercase();
    match real_ext {
        ".jpg" => lower == ".jpg" || lower == ".jpeg",
        other => lower == other,
    }
}

fn resolve_output_path(target: PathBuf, source: &Path, real_ext: Option<&str>) -> PathBuf {
    let rewritten = {
        let target_str = target.to_string_lossy();
        let target_ext = extname(&target_str);
        let source_str = source.to_string_lossy();
        let fallback_ext = extname(&source_str);
        let ext = real_ext.unwrap_or(fallback_ext);
        if ext.is_empty() {
            None
        } else if target_ext.is_empty() {
            Some(PathBuf::from(format!("{target_str}{ext}")))
        } else if real_ext.is_some_and(|real| !ext_matches_real(target_ext, real)) {
            let stem = &target_str[..target_str.len() - target_ext.len()];
            Some(PathBuf::from(format!("{stem}{ext}")))
        } else {
            None
        }
    };
    rewritten.unwrap_or(target)
}

fn same_file_bytes(lane: &mixdog_rt::InLane<DurabilityIo>, a: &Path, b: &Path) -> std::io::Result<bool> {
    let mut fa = mixdog_fsio::File::open(lane, namespaced(a))?;
    let mut fb = mixdog_fsio::File::open(lane, namespaced(b))?;
    if fa.metadata(lane)?.len() != fb.metadata(lane)?.len() {
        return Ok(false);
    }
    let mut ba = [0u8; 64 * 1024];
    let mut bb = [0u8; 64 * 1024];
    loop {
        let na = fa.read(&mut ba)?;
        if na == 0 {
            return Ok(true);
        }
        match fb.read_exact(&mut bb[..na]) {
            Ok(()) if ba[..na] == bb[..na] => {}
            Ok(()) => return Ok(false),
            Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
            Err(err) => return Err(err),
        }
    }
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn path_exists(path: &Path) -> bool {
    std::fs::symlink_metadata(namespaced(path)).is_ok()
}

/// `mkdir(dirname(to), { recursive: true })` then copy `from` to `to`, refusing to overwrite an
/// existing file with different content unless `overwrite` is true.
fn copy_file(lane: &mixdog_rt::InLane<DurabilityIo>, from: &Path, to: &Path, overwrite: bool) -> Result<(), CopyError> {
    if let Some(parent) = to.parent() {
        mixdog_fsio::create_dir_all(lane, namespaced(parent)).map_err(|error| CopyError::Fs(FsFailure { error, step: FsStep::Mkdir(parent.to_owned()) }))?;
    }
    if overwrite {
        mixdog_fsio::copy(lane, namespaced(from), namespaced(to))
            .map(drop)
            .map_err(|error| CopyError::Fs(FsFailure { error, step: FsStep::CopyFile(from.to_owned(), to.to_owned()) }))?;
        return Ok(());
    }
    match mixdog_fsio::OpenOptions::new().write(true).create_new(true).open(lane, namespaced(to)) {
        Ok(mut dst) => {
            let mut src =
                mixdog_fsio::File::open(lane, namespaced(from)).map_err(|error| CopyError::Fs(FsFailure { error, step: FsStep::Open(from.to_owned()) }))?;
            if let Err(error) = std::io::copy(&mut src, &mut dst) {
                let _ = mixdog_fsio::remove_file(lane, namespaced(to));
                return Err(CopyError::Fs(FsFailure { error, step: FsStep::CopyFile(from.to_owned(), to.to_owned()) }));
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            if same_file_bytes(lane, from, to).unwrap_or(false) {
                Ok(())
            } else {
                Err(CopyError::TargetExists(to.to_owned()))
            }
        }
        Err(error) => Err(CopyError::Fs(FsFailure { error, step: FsStep::CopyFile(from.to_owned(), to.to_owned()) })),
    }
}

/// `path.extname`.
fn extname(path: &str) -> &str {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    match name.rfind('.') {
        Some(at) if at > 0 => &name[at..],
        _ => "",
    }
}

fn full_path(path: &str, cwd: &Path) -> PathBuf {
    if Path::new(path).is_absolute() { PathBuf::from(path) } else { mixdog_workspace::pathguard::lexical(&cwd.join(path)) }
}

fn includes_kind(lane: &Value, kind: &str) -> bool {
    lane.get("kinds").and_then(Value::as_array).is_some_and(|kinds| kinds.iter().any(|k| k.as_str() == Some(kind)))
}

fn compact_lane(lane: &Value) -> Value {
    let mut out = Map::new();
    for key in ["id", "label", "authType", "kinds"] {
        if let Some(value) = lane.get(key) {
            out.insert(key.into(), value.clone());
        }
    }
    for kind in MEDIA_KINDS {
        if truthy(lane.get(kind))
            && let Some(model) = lane[kind].get("defaultModel")
        {
            out.insert(kind.into(), model.clone());
        }
    }
    Value::Object(out)
}

fn models_of<'a>(lane: &'a Value, kind: &str) -> &'a [Value] {
    lane.get(kind).and_then(|spec| spec.get("models")).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn model_controls(lane: &Value, kind: &str, model_id: &str) -> Option<Value> {
    let entry = models_of(lane, kind).iter().find(|model| model.get("id").and_then(Value::as_str) == Some(model_id))?;
    let mut out = Map::new();
    for key in ["id", "label", "controls"] {
        if let Some(value) = entry.get(key) {
            out.insert(key.into(), value.clone());
        }
    }
    if truthy(entry.get("description")) {
        out.insert("description".into(), entry["description"].clone());
    }
    Some(Value::Object(out))
}

// ── list ──────────────────────────────────────────────────────────────────

fn default_model_entry(lanes: &[Value], rows: &[&Value], kind: &str, pin: Option<&Value>, remembered: Option<&Value>) -> Option<Value> {
    if let Some(pin) = pin.filter(|p| truthy(p.get("lane"))) {
        let lane_id = text(pin, "lane");
        let pinned_model = text(pin, "model");
        let mut entry = Map::new();
        entry.insert("lane".into(), json!(lane_id));
        entry.insert("laneSource".into(), json!("pinned"));
        if let Some(lane) = rows.iter().copied().find(|l| l.get("id").and_then(Value::as_str) == Some(lane_id.as_str())) {
            let model_id = if pinned_model.is_empty() { text(&lane[kind], "defaultModel") } else { pinned_model };
            entry.insert("model".into(), json!(model_id));
            if let Some(Value::Object(mut details)) = model_controls(lane, kind, &model_id) {
                details.shift_remove("id");
                details.shift_remove("label");
                entry.extend(details);
            }
        } else {
            entry.insert("model".into(), json!(pinned_model));
        }
        return Some(Value::Object(entry));
    }
    let (lane, lane_source) = pick_lane(lanes, kind, "", remembered).ok()?;
    let lane_id = text(lane, "id");
    let remembered_model = remembered
        .filter(|r| lane_source == "remembered" && truthy(r.get("model")))
        .map(|r| text(r, "model"))
        .filter(|m| models_of(lane, kind).iter().any(|e| e.get("id").and_then(Value::as_str) == Some(m.as_str())))
        .unwrap_or_default();
    let model_id = if remembered_model.is_empty() { text(&lane[kind], "defaultModel") } else { remembered_model };
    let mut entry = Map::new();
    entry.insert("lane".into(), json!(lane_id));
    entry.insert("model".into(), json!(model_id));
    entry.insert("laneSource".into(), json!(lane_source));
    if let Some(Value::Object(mut details)) = model_controls(lane, kind, &model_id) {
        details.shift_remove("id");
        details.shift_remove("label");
        entry.extend(details);
    }
    Some(Value::Object(entry))
}

/// `listMediaCatalog`: nothing gives the lanes; a kind the lanes with model ids and the active
/// default's controls (`pinned`, `remembered`, or `first`); a kind and a model that one model's controls.
fn list_media_catalog(lanes: &[Value], kind: &str, model: &str, pin: Option<&Value>, remembered: Option<&Value>) -> Done<Value> {
    let signed_in: Vec<&Value> = lanes.iter().filter(|lane| truthy(lane.get("authenticated"))).collect();
    let signed_out: Vec<Value> = lanes.iter().filter(|lane| !truthy(lane.get("authenticated"))).map(|lane| lane["id"].clone()).collect();
    let mut diagnostics = Map::new();
    let errors: Vec<Value> = lanes
        .iter()
        .filter(|lane| truthy(lane.get("catalogError")))
        .map(|lane| {
            let mut row = Map::new();
            row.insert("lane".into(), lane["id"].clone());
            row.insert("error".into(), lane["catalogError"].clone());
            if let Some(code) = lane.get("catalogErrorCode") {
                row.insert("code".into(), code.clone());
            }
            Value::Object(row)
        })
        .collect();
    if !errors.is_empty() {
        diagnostics.insert("catalogErrors".into(), Value::Array(errors));
    }
    let warnings: Vec<Value> =
        lanes.iter().filter(|lane| truthy(lane.get("catalogWarning"))).map(|lane| json!({ "lane": lane["id"], "warning": lane["catalogWarning"] })).collect();
    if !warnings.is_empty() {
        diagnostics.insert("catalogWarnings".into(), Value::Array(warnings));
    }
    let mut out = Map::new();
    if kind.is_empty() {
        out.insert("lanes".into(), Value::Array(signed_in.iter().map(|lane| compact_lane(lane)).collect()));
        if !signed_out.is_empty() {
            out.insert("signedOut".into(), Value::Array(signed_out));
        }
        out.extend(diagnostics);
        return Ok(Value::Object(out));
    }
    if !MEDIA_KINDS.contains(&kind) {
        return Err(ToolFailure::new(format!("kind must be one of {}", MEDIA_KINDS.join(", "))));
    }
    let rows: Vec<&Value> = signed_in.into_iter().filter(|lane| includes_kind(lane, kind)).collect();
    if model.is_empty() {
        out.insert("kind".into(), json!(kind));
        let lanes_out: Vec<Value> = rows
            .iter()
            .map(|lane| {
                json!({
                    "id": lane["id"], "label": lane["label"], "defaultModel": lane[kind]["defaultModel"],
                    "models": models_of(lane, kind).iter().map(|entry| entry["id"].clone()).collect::<Vec<_>>(),
                })
            })
            .collect();
        out.insert("lanes".into(), Value::Array(lanes_out));
        if let Some(active) = default_model_entry(lanes, &rows, kind, pin, remembered) {
            out.insert("default".into(), active);
        }
        if !signed_out.is_empty() {
            out.insert("signedOut".into(), Value::Array(signed_out));
        }
        out.extend(diagnostics);
        return Ok(Value::Object(out));
    }
    let mut matches = Vec::new();
    for lane in &rows {
        if let Some(Value::Object(controls)) = model_controls(lane, kind, model) {
            let mut row = Map::new();
            row.insert("lane".into(), lane["id"].clone());
            row.extend(controls);
            matches.push(Value::Object(row));
        }
    }
    if matches.is_empty() {
        let available: Vec<Value> =
            rows.iter().flat_map(|lane| models_of(lane, kind).iter().map(move |entry| json!(format!("{}/{}", text(lane, "id"), text(entry, "id"))))).collect();
        return Err(ToolFailure::new(format!("model \"{model}\" is not available for {kind} on a signed-in lane")).with("available", Value::Array(available)));
    }
    Ok(json!({ "kind": kind, "models": matches }))
}

/// `pickLane`: the requested lane, else the one the user last chose for this kind, else the
/// signed-in ChatGPT-subscription lane, else the first signed-in lane.
fn pick_lane<'a>(lanes: &'a [Value], kind: &str, requested: &str, remembered: Option<&Value>) -> Done<(&'a Value, &'static str)> {
    let available: Vec<&Value> = lanes.iter().filter(|lane| truthy(lane.get("authenticated")) && includes_kind(lane, kind)).collect();
    let catalog = || Value::Array(available.iter().map(|lane| compact_lane(lane)).collect());
    if !requested.is_empty() {
        let lane = available.iter().copied().find(|entry| entry.get("id").and_then(Value::as_str) == Some(requested));
        if let Some(broken) = lanes.iter().find(|entry| entry.get("id").and_then(Value::as_str) == Some(requested) && truthy(entry.get("catalogError"))) {
            return Err(ToolFailure::new(text(broken, "catalogError")).with("lanes", catalog()));
        }
        if lane.is_none()
            && let Some(unavailable) = lanes.iter().find(|entry| {
                entry.get("id").and_then(Value::as_str) == Some(requested)
                    && truthy(entry.get("unavailableReason"))
                    && entry.get("supportedKinds").and_then(Value::as_array).is_some_and(|kinds| kinds.iter().any(|k| k.as_str() == Some(kind)))
            })
        {
            return Err(ToolFailure::new(text(unavailable, "unavailableReason")).with("lanes", catalog()));
        }
        return match lane {
            Some(lane) => Ok((lane, "requested")),
            None => Err(ToolFailure::new(format!("lane \"{requested}\" is not signed in or does not generate {kind}")).with("lanes", catalog())),
        };
    }
    if available.is_empty() {
        let failures: Vec<String> = lanes.iter().filter(|lane| truthy(lane.get("catalogError"))).map(|lane| text(lane, "catalogError")).collect();
        if !failures.is_empty() {
            return Err(ToolFailure::new(failures.join("\n")).with("lanes", json!([])));
        }
        return Err(ToolFailure::new(format!("No signed-in lane generates {kind} (Settings → Providers). Use user-supplied files or continue without media."))
            .with("lanes", json!([])));
    }
    let remembered_lane = remembered.filter(|r| truthy(r.get("lane"))).and_then(|r| available.iter().copied().find(|entry| entry.get("id") == r.get("lane")));
    if let Some(lane) = remembered_lane {
        return Ok((lane, "remembered"));
    }
    let lane = available.iter().copied().find(|entry| entry.get("id").and_then(Value::as_str) == Some(DEFAULT_LANE)).or(available.first().copied());
    Ok((lane.expect("a lane is available"), "first"))
}

// ── generate ──────────────────────────────────────────────────────────────

fn allowed<'a>(controls: &'a Value, key: &str) -> Option<&'a Vec<Value>> {
    controls.get(key).and_then(Value::as_array).filter(|list| !list.is_empty())
}

fn includes_value(list: &[Value], value: &str) -> bool {
    list.iter().any(|entry| entry.as_str() == Some(value))
}

fn validate_choice(controls: &Value, key: &str, value: &str, label: &str) -> Done<()> {
    let list = allowed(controls, key);
    if value.is_empty() {
        return Ok(());
    }
    if list.is_some_and(|list| includes_value(list, value)) {
        return Ok(());
    }
    let hint = list.map(|list| format!("; use one of {}", list.iter().map(value_to_string).collect::<Vec<_>>().join(", "))).unwrap_or_default();
    Err(ToolFailure::new(format!("{label} \"{value}\" is not supported by this model{hint}")))
}

/// The tool's placement vocabulary (`aspect`, `resolution`, `duration`, `quality`,
/// `background`) as the lane's own options, validated against the model's controls.
struct Placement<'a> {
    aspect: &'a str,
    resolution: &'a str,
    duration: Option<&'a Value>,
    quality: &'a str,
    background: &'a str,
}

fn build_options(lane_id: &str, kind: &str, controls: &Value, p: &Placement<'_>) -> Done<Value> {
    let mut options = Map::new();
    if !p.background.is_empty() {
        validate_choice(controls, "background", p.background, "background")?;
        if p.background != "auto" {
            options.insert("background".into(), json!(p.background));
        }
    }
    if lane_id == DEFAULT_LANE {
        if [p.aspect, p.resolution, p.quality].iter().any(|value| !value.is_empty() && *value != "auto") {
            return Err(ToolFailure::new("ChatGPT selects image output settings; explicit size and quality are not supported on this connection."));
        }
        return Ok(Value::Object(options));
    }
    if !p.aspect.is_empty() {
        validate_choice(controls, "aspectRatio", p.aspect, "aspect")?;
        options.insert("aspectRatio".into(), json!(p.aspect));
    }
    if !p.resolution.is_empty() {
        validate_choice(controls, "resolution", p.resolution, "resolution")?;
        options.insert("resolution".into(), json!(p.resolution));
    }
    if !p.quality.is_empty() {
        validate_choice(controls, "quality", p.quality, "quality")?;
        options.insert("quality".into(), json!(p.quality));
    }
    if kind == "video"
        && let Some(duration) = p.duration.filter(|d| !d.is_null())
    {
        let seconds = to_number(duration);
        let shown = number_to_string(seconds);
        if let Some(durations) = allowed(controls, "durations")
            && !durations.iter().any(|entry| to_number(entry) == seconds && entry.is_number())
        {
            let list = durations.iter().map(value_to_string).collect::<Vec<_>>().join(", ");
            return Err(ToolFailure::new(format!("duration {shown}s is not supported; use one of {list}")));
        }
        let range = controls.get("durationRange").and_then(Value::as_array).filter(|r| r.len() == 2);
        if let Some(range) = range {
            let (low, high) = (to_number(&range[0]), to_number(&range[1]));
            if seconds < low || seconds > high {
                return Err(ToolFailure::new(format!("duration {shown}s is outside {}-{}s", number_to_string(low), number_to_string(high))));
            }
        }
        options.insert("duration".into(), json_number(seconds));
    }
    Ok(Value::Object(options))
}

/// `jobView`.
fn job_view(job: &Value, now: i64) -> Map<String, Value> {
    let stamp = |key: &str| {
        let value = to_number(job.get(key).unwrap_or(&Value::Null));
        if value == 0.0 || value.is_nan() { now as f64 } else { value }
    };
    let mut view = Map::new();
    for (name, key) in [
        ("job", "id"),
        ("status", "status"),
        ("kind", "kind"),
        ("lane", "lane"),
        ("model", "model"),
        ("options", "options"),
        ("progress", "progress"),
        ("assetId", "assetId"),
        ("error", "error"),
    ] {
        if let Some(value) = job.get(key) {
            view.insert(name.into(), value.clone());
        }
    }
    if let Some(code) = job.get("errorCode").and_then(Value::as_str).filter(|c| !c.is_empty()) {
        view.insert("code".into(), json!(code));
    }
    if let Some(resets_at) = job.get("resetsAt").and_then(Value::as_str).filter(|r| !r.is_empty()) {
        view.insert("resetsAt".into(), json!(resets_at));
    }
    if let Some(refusal) = job.get("imageRefusal").filter(|v| !v.is_null()) {
        view.insert("imageRefusal".into(), refusal.clone());
    }
    if let Some(revised) = job.get("revisedPrompt").and_then(Value::as_str).map(js_trim).filter(|r| !r.is_empty()) {
        view.insert("revisedPrompt".into(), json!(revised));
    }
    view.insert("elapsedMs".into(), json_number((stamp("endedAt") - stamp("startedAt")).max(0.0)));
    view
}

fn asset_view(asset: &Value, requested_job: &str) -> Map<String, Value> {
    let mut view = Map::new();
    let job_id = asset.get("jobId").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(requested_job);
    if !job_id.is_empty() {
        view.insert("job".into(), json!(job_id));
    }
    view.insert("status".into(), json!("done"));
    for key in ["kind", "lane", "model", "options"] {
        if let Some(value) = asset.get(key) {
            view.insert(key.into(), value.clone());
        }
    }
    view.insert("progress".into(), json!(100));
    if let Some(id) = asset.get("id") {
        view.insert("assetId".into(), id.clone());
    }
    if let Some(revised) = asset.get("revisedPrompt").and_then(Value::as_str).map(js_trim).filter(|r| !r.is_empty())
        && asset.get("prompt").and_then(Value::as_str).map(js_trim) != Some(revised)
    {
        view.insert("revisedPrompt".into(), json!(revised));
    }
    view
}

/// The name and bytes of each reference image (`readReferences`).
async fn read_references(paths: Option<&Value>, cwd: &Path, controls: &Value, io: DurabilityIo) -> Done<Vec<Value>> {
    let entries = match paths {
        None => return Ok(Vec::new()),
        Some(Value::Array(entries)) if entries.iter().all(Value::is_string) => entries,
        Some(_) => return Err(ToolFailure::new("references must be an array of file paths")),
    };
    let list: Vec<&str> = entries.iter().filter_map(Value::as_str).map(js_trim).filter(|p| !p.is_empty()).collect();
    if list.is_empty() {
        return Ok(Vec::new());
    }
    let cap = {
        let n = to_number(controls.get("maxReferences").unwrap_or(&Value::Null));
        if n.is_nan() { 0 } else { n as i64 }
    };
    if cap == 0 {
        return Err(ToolFailure::new("this model takes no reference images"));
    }
    if list.len() as i64 > cap {
        return Err(ToolFailure::new(format!("this model takes at most {cap} reference image(s); {} given", list.len())));
    }
    let mut references = Vec::new();
    for entry in list {
        let file = full_path(entry, cwd);
        let read = file.clone();
        // Node's `fs` on Windows reports the namespaced path, i.e. `path.resolve`d: `\` separators.
        let reported = mixdog_workspace::pathguard::lexical(&file);
        let bytes =
            io_in_lane(io, move |lane| read_file(lane, &read)).await.map_err(|e| io_tool_failure(&FsFailure { error: e, step: FsStep::Open(reported) }))?;
        if bytes.len() > MAX_REFERENCE_BYTES {
            return Err(ToolFailure::new(format!("reference \"{entry}\" exceeds {} MB", MAX_REFERENCE_BYTES / 1024 / 1024)));
        }
        // Admission inspects bytes, not extensions; the name identifies any refusal.
        let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        references.push(json!({ "base64": base64::engine::general_purpose::STANDARD.encode(&bytes), "name": name }));
    }
    Ok(references)
}

/// Node's text for a failed file operation (`ENOENT: no such file or directory, open '<path>'`),
/// from the shared translation.
fn io_tool_failure(failure: &FsFailure) -> ToolFailure {
    match io_failure("media", failure) {
        CoreError::DomainError { message: Some(message), code, .. } => {
            ToolFailure { message: message.to_string(), code: code.map(|c| c.to_string()), extra: Map::new() }
        }
        other => ToolFailure::new(other.to_string()),
    }
}
async fn copy_asset(graph: &dyn MediaGraph, asset_id: &str, target: PathBuf, overwrite: bool, io: DurabilityIo) -> Done<CopiedAsset> {
    let Some(source) = graph.original_path(asset_id).await else {
        return Err(ToolFailure::new("the generated asset is not readable from the media store"));
    };
    in_lane(io, move |lane| {
        let (real_ext, mime) = detect_media_format(lane, &source);
        let output = resolve_output_path(target, &source, real_ext);
        copy_file(lane, &source, &output, overwrite)?;
        Ok(CopiedAsset { output, mime })
    })
    .await
    .map_err(|e| ToolFailure::new(e.to_string()))?
    .map_err(|error| match error {
        CopyError::Fs(failure) => io_tool_failure(&failure),
        CopyError::TargetExists(path) => {
            ToolFailure::new(format!("target \"{}\" already exists; choose a different path or pass overwrite:true", path.display()))
                .with_code("MEDIA_TARGET_EXISTS")
        }
    })
}

// ── the service ───────────────────────────────────────────────────────────

pub struct MediaToolService {
    graph: Arc<dyn MediaGraph>,
    io: DurabilityIo,
    /// `getSession(sessionId)?.sourceType`: attributes generation spend in the usage ledger.
    source_type: Arc<dyn Fn(&str) -> String + Send + Sync>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    poll: Duration,
}

/// The tool wrapper may drop the waiting future as soon as cancellation fires.
struct WaitingJob<'a> {
    graph: &'a dyn MediaGraph,
    id: &'a str,
    cancel: &'a CancellationToken,
}

impl Drop for WaitingJob<'_> {
    fn drop(&mut self) {
        if self.cancel.is_cancelled() {
            self.graph.cancel(self.id);
        }
    }
}

impl MediaToolService {
    pub fn new(graph: Arc<dyn MediaGraph>, io: DurabilityIo, source_type: Arc<dyn Fn(&str) -> String + Send + Sync>) -> Self {
        let now: Arc<dyn Fn() -> i64 + Send + Sync> =
            Arc::new(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64));
        Self { graph, io, source_type, now, poll: Duration::from_millis(750) }
    }

    /// A clock and a polling interval of the caller's (the tests').
    pub fn with_timing(mut self, now: Arc<dyn Fn() -> i64 + Send + Sync>, poll: Duration) -> Self {
        self.now = now;
        self.poll = poll;
        self
    }

    /// `executeMediaTool(args, { cwd, signal, sessionId, sourceType })`: the reply envelope
    /// (`{ content: [{ type: 'text', text }], isError? }`) as a value.
    pub async fn execute(&self, args: &Value, cwd: &Path, session_id: &str, cancel: &CancellationToken) -> Value {
        let empty = json!({});
        let args = if args.is_object() { args } else { &empty };
        let action = clean(args.get("action")).to_lowercase();
        let outcome = self.run(&action, args, cwd, session_id, cancel).await;
        match outcome {
            Ok(value) => reply(&value, false),
            Err(failure) => {
                let mut body = Map::new();
                body.insert("ok".into(), json!(false));
                body.insert("action".into(), json!(action));
                body.insert("error".into(), json!(failure.message));
                if let Some(code) = failure.code.filter(|c| !c.is_empty()) {
                    body.insert("code".into(), json!(code));
                }
                body.extend(failure.extra);
                reply(&Value::Object(body), true)
            }
        }
    }

    async fn run(&self, action: &str, args: &Value, cwd: &Path, session_id: &str, cancel: &CancellationToken) -> Done<Value> {
        if !MEDIA_ACTIONS.contains(&action) {
            return Err(ToolFailure::new(format!("Unsupported media action \"{action}\"; use {}", MEDIA_ACTIONS.join(", "))));
        }
        match action {
            "list" => {
                let lanes = self.graph.lanes(None).await.map_err(ToolFailure::new)?;
                let kind = clean(args.get("kind"));
                let pin = if kind.is_empty() { None } else { self.graph.pin(&kind).await };
                let remembered = if kind.is_empty() || pin.is_some() { None } else { self.graph.remembered(&kind).await };
                let listed = list_media_catalog(&lanes, &kind, &clean(args.get("model")), pin.as_ref(), remembered.as_ref())?;
                let mut out = Map::new();
                out.insert("ok".into(), json!(true));
                out.extend(listed.as_object().cloned().unwrap_or_default());
                Ok(Value::Object(out))
            }
            "generate" => self.generate(args, cwd, session_id, cancel).await,
            "status" => self.status(args, cwd).await,
            _ => self.cancel(args),
        }
    }

    fn now(&self) -> i64 {
        (self.now)()
    }

    async fn wait_for_job(&self, started: Value, kind: &str, cancel: &CancellationToken) -> Done<WaitOutcome> {
        let timeout_ms: i64 = if kind == "video" { 900_000 } else { 180_000 };
        let deadline = self.now() + timeout_ms;
        let mut job = started;
        let job_id = text(&job, "id");
        let waiting = WaitingJob { graph: self.graph.as_ref(), id: &job_id, cancel };
        while job.get("status").and_then(Value::as_str) == Some("running") {
            if cancel.is_cancelled() {
                return Err(ToolFailure::new("generation canceled"));
            }
            if self.now() > deadline {
                drop(waiting);
                return Ok(WaitOutcome::TimedOut { job, timeout_s: timeout_ms / 1000 });
            }
            mixdog_rt::time::sleep(self.poll).await;
            job = self.graph.get(&job_id).unwrap_or(job);
        }
        drop(waiting);
        Ok(WaitOutcome::Finished(job))
    }

    async fn generate(&self, args: &Value, cwd: &Path, session_id: &str, cancel: &CancellationToken) -> Done<Value> {
        let kind = clean(args.get("kind"));
        if !MEDIA_KINDS.contains(&kind.as_str()) {
            return Err(ToolFailure::new(format!("generate requires kind: {}", MEDIA_KINDS.join(" | "))));
        }
        let prompt = clean(args.get("prompt"));
        if prompt.is_empty() {
            return Err(ToolFailure::new("generate requires prompt: the subject, the treatment, the mood, the framing, and what must not appear"));
        }
        let requested_path = clean(args.get("path"));
        if requested_path.is_empty() {
            return Err(ToolFailure::new("generate requires path: where to write the file"));
        }
        let target = full_path(&requested_path, cwd);
        let overwrite = args.get("overwrite") == Some(&Value::Bool(true));
        if !overwrite && !extname(&target.to_string_lossy()).is_empty() {
            let check = target.clone();
            let exists = on_lane(self.io, move || path_exists(&check)).await.map_err(|e| ToolFailure::new(e.to_string()))?;
            if exists {
                return Err(ToolFailure::new(format!("target \"{}\" already exists; choose a different path or pass overwrite:true", target.display()))
                    .with_code("MEDIA_TARGET_EXISTS"));
            }
        }
        let requested_lane = clean(args.get("lane"));
        let requested_model = clean(args.get("model"));
        let (lanes, lane_idx, lane_source, model_id, active_account) = if !requested_lane.is_empty() {
            let lanes = self.graph.lanes(None).await.map_err(ToolFailure::new)?;
            let (lane, source) = pick_lane(&lanes, &kind, &requested_lane, None)?;
            let idx = lanes.iter().position(|l| std::ptr::eq(l, lane)).unwrap();
            let model_id = if !requested_model.is_empty() { requested_model } else { text(&lane[kind.as_str()], "defaultModel") };
            (lanes, idx, source, model_id, None)
        } else if !requested_model.is_empty() {
            // Model-only call: prefer the pinned lane when it lists the model, else the unique signed-in lane listing it.
            let pin = self.graph.pin(&kind).await;
            let pin_lane = pin.as_ref().map(|p| text(p, "lane")).unwrap_or_default();
            let pin_account = pin.as_ref().map(|p| text(p, "account")).filter(|a| !a.is_empty());
            let account_provider = if pin_account.is_some() { self.graph.account_provider(&pin_lane) } else { String::new() };
            let scoped_pin = pin_account.as_deref().filter(|_| !account_provider.is_empty());
            let mut chosen = None;
            let mut cached_unscoped: Option<Vec<Value>> = None;
            if !pin_lane.is_empty() {
                let pin_lanes = match scoped_pin {
                    Some(account) => self.graph.lanes(Some((&account_provider, account))).await.map_err(ToolFailure::new)?,
                    None => {
                        let l = self.graph.lanes(None).await.map_err(ToolFailure::new)?;
                        cached_unscoped = Some(l.clone());
                        l
                    }
                };
                if let Some(idx) = pin_lanes.iter().position(|l| {
                    truthy(l.get("authenticated"))
                        && includes_kind(l, &kind)
                        && l.get("id").and_then(Value::as_str) == Some(pin_lane.as_str())
                        && model_controls(l, &kind, &requested_model).is_some()
                }) {
                    chosen = Some((pin_lanes, idx, "pinned", requested_model.clone(), scoped_pin.map(str::to_owned)));
                }
            }
            if let Some(found) = chosen {
                found
            } else {
                let lanes = match cached_unscoped {
                    Some(l) => l,
                    None => self.graph.lanes(None).await.map_err(ToolFailure::new)?,
                };
                let available_lanes: Vec<usize> =
                    lanes.iter().enumerate().filter(|(_, l)| truthy(l.get("authenticated")) && includes_kind(l, &kind)).map(|(i, _)| i).collect();
                if available_lanes.is_empty() {
                    let _ = pick_lane(&lanes, &kind, "", None)?;
                    unreachable!()
                }
                let matches: Vec<usize> = available_lanes.iter().copied().filter(|&i| model_controls(&lanes[i], &kind, &requested_model).is_some()).collect();
                match matches.as_slice() {
                    [idx] => (lanes, *idx, "requested", requested_model, None),
                    [] => {
                        let available: Vec<Value> = available_lanes
                            .iter()
                            .flat_map(|&i| {
                                let l = &lanes[i];
                                models_of(l, &kind).iter().map(move |e| json!(format!("{}/{}", text(l, "id"), text(e, "id"))))
                            })
                            .collect();
                        return Err(ToolFailure::new(format!("model \"{requested_model}\" is not available for {kind} on a signed-in lane"))
                            .with("available", Value::Array(available)));
                    }
                    many => {
                        let pairs: Vec<Value> = many.iter().map(|&i| json!(format!("{}/{requested_model}", text(&lanes[i], "id")))).collect();
                        return Err(ToolFailure::new(format!(
                            "model \"{requested_model}\" is available on multiple lanes for {kind}; pass lane to choose one"
                        ))
                        .with("available", Value::Array(pairs)));
                    }
                }
            }
        } else {
            // Bare generate: a pinned default never falls back to another lane.
            let pin = self.graph.pin(&kind).await;
            let remembered = if pin.is_some() { None } else { self.graph.remembered(&kind).await };
            let pin_account = pin.as_ref().map(|p| text(p, "account")).filter(|a| !a.is_empty());
            let pin_lane = pin.as_ref().map(|p| text(p, "lane")).unwrap_or_default();
            let account_provider = if pin_account.is_some() { self.graph.account_provider(&pin_lane) } else { String::new() };
            let scoped_pin = pin_account.as_deref().filter(|_| !account_provider.is_empty());
            let lanes = match scoped_pin {
                Some(account) => self.graph.lanes(Some((&account_provider, account))).await,
                None => self.graph.lanes(None).await,
            }
            .map_err(ToolFailure::new)?;
            let requested = if pin.is_some() { pin_lane.clone() } else { String::new() };
            let (lane, source) = pick_lane(&lanes, &kind, &requested, remembered.as_ref())?;
            let idx = lanes.iter().position(|l| std::ptr::eq(l, lane)).unwrap();
            let lane_source = if pin.is_some() { "pinned" } else { source };
            let spec = &lane[kind.as_str()];
            let remembered_model = remembered
                .as_ref()
                .filter(|r| lane_source == "remembered" && truthy(r.get("model")))
                .map(|r| text(r, "model"))
                .filter(|model| models_of(lane, &kind).iter().any(|entry| entry.get("id").and_then(Value::as_str) == Some(model.as_str())))
                .unwrap_or_default();
            let model_id = [pin.as_ref().map(|p| text(p, "model")).unwrap_or_default(), remembered_model, text(spec, "defaultModel")]
                .into_iter()
                .find(|candidate| !candidate.is_empty())
                .unwrap_or_default();
            (lanes, idx, lane_source, model_id, scoped_pin.map(str::to_owned))
        };
        let lane = &lanes[lane_idx];
        let lane_id = text(lane, "id");
        let Some(model) = model_controls(lane, &kind, &model_id) else {
            let available: Vec<Value> = models_of(lane, &kind).iter().map(|entry| entry["id"].clone()).collect();
            return Err(ToolFailure::new(format!("model \"{model_id}\" is not available on {lane_id} for {kind}")).with("available", Value::Array(available)));
        };
        let controls = model.get("controls").cloned().unwrap_or(Value::Null);
        let (aspect, resolution, quality, background) =
            (clean(args.get("aspect")), clean(args.get("resolution")), clean(args.get("quality")), clean(args.get("background")));
        let options = build_options(
            &lane_id,
            &kind,
            &controls,
            &Placement { aspect: &aspect, resolution: &resolution, duration: args.get("duration"), quality: &quality, background: &background },
        )?;
        let references = read_references(args.get("references"), cwd, &controls, self.io).await?;
        let mut input = Map::new();
        for (key, value) in [
            ("lane", json!(lane_id)),
            ("kind", json!(kind)),
            ("model", json!(model_id)),
            ("prompt", json!(prompt)),
            ("options", options.clone()),
            ("references", json!(references)),
            ("sessionId", json!(session_id)),
            ("sourceType", json!((self.source_type)(session_id))),
        ] {
            input.insert(key.into(), value);
        }
        if let Some(account) = active_account {
            input.insert("account".into(), json!(account));
        }
        let started = self.graph.start(&Value::Object(input)).await?;
        let mut base = Map::new();
        for (key, value) in [
            ("lane", json!(lane_id)),
            ("model", json!(model_id)),
            ("laneSource", json!(lane_source)),
            ("options", options),
            ("referenceCount", json!(references.len())),
        ] {
            base.insert(key.into(), value);
        }
        if args.get("wait") == Some(&Value::Bool(false)) {
            let mut out = Map::new();
            out.insert("ok".into(), json!(true));
            out.extend(job_view(&started, self.now()));
            out.extend(base);
            out.insert(
                "nextAction".into(),
                json!(format!("Poll media status job:{} path:{requested_path}; the file is written when status is done.", text(&started, "id"))),
            );
            return Ok(Value::Object(out));
        }
        let job_id = text(&started, "id");
        let job = match self.wait_for_job(started, &kind, cancel).await? {
            WaitOutcome::TimedOut { job, timeout_s } => {
                let mut out = Map::new();
                out.insert("ok".into(), json!(true));
                out.extend(job_view(&job, self.now()));
                out.extend(base);
                out.insert(
                    "nextAction".into(),
                    json!(format!(
                        "Still running after {timeout_s}s; poll media status job:{job_id} path:{requested_path}; the file is written when status is done."
                    )),
                );
                return Ok(Value::Object(out));
            }
            WaitOutcome::Finished(job) => job,
        };
        let asset_id = text(&job, "assetId");
        if job.get("status").and_then(Value::as_str) != Some("done") || !truthy(job.get("assetId")) {
            let why = if truthy(job.get("error")) { text(&job, "error") } else { text(&job, "status") };
            let mut failure = ToolFailure::new(format!("generation failed on {lane_id}/{model_id}: {why}")).with("job", json!(job_id));
            if let Some(code) = job.get("errorCode").and_then(Value::as_str).filter(|c| !c.is_empty()) {
                failure.code = Some(code.to_owned());
            }
            if let Some(resets_at) = job.get("resetsAt").and_then(Value::as_str).filter(|r| !r.is_empty()) {
                failure = failure.with("resetsAt", json!(resets_at));
            }
            if let Some(refusal) = job.get("imageRefusal").filter(|v| !v.is_null()) {
                failure = failure.with("imageRefusal", refusal.clone());
            }
            return Err(failure);
        }
        let copied = copy_asset(self.graph.as_ref(), &asset_id, target, overwrite, self.io)
            .await
            .map_err(|err| err.with("job", json!(job_id)).with("assetId", json!(asset_id)))?;
        let elapsed = job_view(&job, self.now()).shift_remove("elapsedMs").unwrap_or(json!(0));
        let mut out = Map::new();
        out.insert("ok".into(), json!(true));
        out.insert("output".into(), json!(copied.output.to_string_lossy()));
        if let Some(mime) = copied.mime {
            out.insert("mime".into(), json!(mime));
        }
        out.extend(base);
        if let Some(revised) = job.get("revisedPrompt").and_then(Value::as_str).map(js_trim).filter(|r| !r.is_empty() && *r != prompt.as_str()) {
            out.insert("revisedPrompt".into(), json!(revised));
        }
        out.insert("assetId".into(), json!(asset_id));
        out.insert("elapsedMs".into(), elapsed);
        Ok(Value::Object(out))
    }

    async fn status(&self, args: &Value, cwd: &Path) -> Done<Value> {
        let id = clean(args.get("job"));
        let asset_arg = clean(args.get("assetId"));
        if id.is_empty() && asset_arg.is_empty() {
            return Err(ToolFailure::new("status requires job or assetId"));
        }
        let mut view = Map::new();
        let (is_done, asset_id) = if !id.is_empty() {
            if let Some(job) = self.graph.get(&id) {
                view.insert("ok".into(), json!(job.get("status").and_then(Value::as_str) != Some("failed")));
                view.extend(job_view(&job, self.now()));
                (job.get("status").and_then(Value::as_str) == Some("done") && truthy(job.get("assetId")), text(&job, "assetId"))
            } else if let Some(asset) = self.graph.asset_for(&id).await {
                view.insert("ok".into(), json!(true));
                view.extend(asset_view(&asset, &id));
                (true, text(&asset, "id"))
            } else {
                return Err(ToolFailure::new(format!("job \"{id}\" is not known (finished jobs expire after 10 minutes unless saved as an asset)")));
            }
        } else if let Some(asset) = self.graph.asset_for(&asset_arg).await {
            view.insert("ok".into(), json!(true));
            view.extend(asset_view(&asset, ""));
            (true, text(&asset, "id"))
        } else {
            return Err(ToolFailure::new(format!("asset \"{asset_arg}\" is not known")));
        };
        let path = clean(args.get("path"));
        let overwrite = args.get("overwrite") == Some(&Value::Bool(true));
        if is_done && !asset_id.is_empty() && !path.is_empty() {
            let copied = copy_asset(self.graph.as_ref(), &asset_id, full_path(&path, cwd), overwrite, self.io).await?;
            view.insert("output".into(), json!(copied.output.to_string_lossy()));
            if let Some(mime) = copied.mime {
                view.insert("mime".into(), json!(mime));
            }
        }
        Ok(Value::Object(view))
    }

    fn cancel(&self, args: &Value) -> Done<Value> {
        let id = clean(args.get("job"));
        if id.is_empty() {
            return Err(ToolFailure::new("cancel requires job"));
        }
        // The cancel answers `{ id, canceled }` even for an unknown id, so the job itself is
        // looked up for both the existence check and the view.
        if self.graph.get(&id).is_none() {
            return Err(ToolFailure::new(format!("job \"{id}\" is not known")));
        }
        let canceled = self.graph.cancel(&id)["canceled"] == json!(true);
        let job = self.graph.get(&id).unwrap_or(Value::Null);
        let mut out = Map::new();
        out.insert("ok".into(), json!(true));
        out.extend(job_view(&job, self.now()));
        out.insert("canceled".into(), json!(canceled));
        Ok(Value::Object(out))
    }
}

enum WaitOutcome {
    Finished(Value),
    TimedOut { job: Value, timeout_s: i64 },
}

/// `mediaToolResult(value, isError)`.
fn reply(value: &Value, is_error: bool) -> Value {
    let mut envelope = Map::new();
    envelope.insert("content".into(), json!([{ "type": "text", "text": serde_json::to_string(value).unwrap_or_default() }]));
    if is_error {
        envelope.insert("isError".into(), json!(true));
    }
    Value::Object(envelope)
}

/// The text of a reply envelope, or the same text as a failure when it is flagged `isError`.
fn envelope_to_parts(envelope: &Value) -> Result<Vec<ToolPart>, PortError> {
    let text = envelope["content"][0]["text"].as_str().unwrap_or_default().to_owned();
    if envelope["isError"] == Value::Bool(true) {
        return Err(PortError::Failed { capability: "media".into(), message: text });
    }
    Ok(vec![ToolPart::Text(text)])
}

#[async_trait]
impl ToolService for MediaToolService {
    async fn call(&self, call: ServiceCall<'_>) -> Result<Vec<ToolPart>, PortError> {
        let envelope = self.execute(call.args, call.cwd.as_path(), call.thread.as_str(), call.cancel).await;
        envelope_to_parts(&envelope)
    }
}
