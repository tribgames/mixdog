//! The model-facing Media Studio tool (`runtime/media/tool.mjs`): a thin client of the media graph
//! (lanes, jobs, store), so a generation started here shows up in the Studio gallery and a lane
//! added to the catalog is available here without a code change. [`MediaToolService`] is the
//! [`ToolService`] behind `ServiceTool::media`; the graph it talks to is the [`MediaGraph`] seam
//! (Node's injectable `deps`), [`StudioGraph`] over `MediaJobs` and `MediaStore` in production.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::future::Future;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf, Prefix};
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use mixdog_core_api::CoreError;
use mixdog_core_api::domain::tool::{BackgroundAsk, CallBackground, CallOptions, ToolOutput, ToolPart};
use mixdog_core_base::support::{FsFailure, FsStep, io_failure};
use mixdog_js::{js_trim, json_number, number_to_string, to_number, value_to_string};
use mixdog_rt::DurabilityIo;
use mixdog_rt::time::Instant;
use mixdog_tools::orch::service::{ServiceCall, ToolService};
use mixdog_tools::orch::util::PortError;
use serde_json::{Map, Value, json};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::dreamina::{self, DREAMINA_LANE, Dreamina};
use super::image_api::truthy;
use super::jobs::{CHOICES, DEFAULT_VIDEO_REFERENCES, MAX_GENERATED_MEDIA_BYTES, MAX_REFERENCE_BYTES, MediaFailure, MediaJobs};
use super::lanes::MEDIA_KINDS;
use super::store::{MAX_PAGE_LIMIT, MediaStore, page_window};
use crate::lane::{in_lane, io_in_lane, on_lane};

pub const MEDIA_ACTIONS: [&str; 14] = [
    "list",
    "generate",
    "price",
    "status",
    "cancel",
    "jobs",
    "assets",
    "delete_assets",
    "boards",
    "create_board",
    "rename_board",
    "delete_board",
    "set_board",
    "dreamina",
];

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
    async fn cancel(&self, id: &str) -> Value;
    /// [`cancel`](Self::cancel) done before it returns, for a call dropped as it is canceled: nothing waits for it.
    fn cancel_now(&self, id: &str) -> Value;
    /// `resolveMediaFile(id, { variant: 'original' }).path`.
    async fn original_path(&self, asset_id: &str) -> Option<PathBuf>;
    /// `getMediaDefault(kind)`: the lane and model last generated with for `kind`.
    async fn remembered(&self, kind: &str) -> Option<Value>;
    /// `getMediaPin(kind)`: the user's pinned default generator in Settings, or `None` on Auto.
    async fn pin(&self, kind: &str) -> Option<Value>;
    /// Looks up a saved Studio asset by `jobId` or `assetId` when the in-memory job has expired.
    async fn asset_for(&self, id: &str) -> Option<Value> {
        let _ = id;
        None
    }
    /// Every asset the job `job` saved, in the order it made them; none for a job that saved nothing.
    async fn job_assets(&self, job: &str) -> Vec<Value>;
    /// `getMediaPrice(input)`: `{ credits }`, null when the lane names no price before it runs.
    async fn price(&self, input: &Value) -> Result<Value, MediaFailure>;
    /// The job table, the latest started first.
    fn jobs(&self) -> Vec<Value>;
    /// One call of the Studio gallery: a page of it, a deletion, or its boards.
    async fn gallery(&self, call: GalleryCall) -> Result<Value, String>;
    /// `getDreaminaConnector()`; `None` where this host has no Dreamina connector.
    async fn dreamina(&self) -> Option<Value>;
}

/// A call of the Studio gallery, as the store answers `listMediaAssets`, `deleteMediaAssets` and the board methods.
#[derive(Debug, Clone, PartialEq)]
pub enum GalleryCall {
    Assets {
        kind: Option<String>,
        board: String,
        limit: Option<f64>,
        offset: Option<f64>,
    },
    Delete(Vec<String>),
    Boards {
        limit: Option<f64>,
        offset: Option<f64>,
    },
    CreateBoard(String),
    RenameBoard {
        id: String,
        name: String,
    },
    DeleteBoard(String),
    /// `None` takes the assets off any board.
    SetBoard {
        ids: Vec<String>,
        board: Option<String>,
    },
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
    /// The connector whose status `dreamina` reads; `None` where the host has none.
    pub dreamina: Option<Arc<Dreamina>>,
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
        self.jobs.start_for_tool(input).await
    }

    fn get(&self, id: &str) -> Option<Value> {
        self.jobs.get(id)
    }

    async fn cancel(&self, id: &str) -> Value {
        self.jobs.cancel(id).await
    }

    fn cancel_now(&self, id: &str) -> Value {
        self.jobs.cancel_now(id)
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

    async fn job_assets(&self, job: &str) -> Vec<Value> {
        let job = job.to_owned();
        self.store.run(move |store| store.assets_of_job(&job)).await.ok().and_then(Result::ok).unwrap_or_default()
    }

    async fn price(&self, input: &Value) -> Result<Value, MediaFailure> {
        self.jobs.price(input).await
    }

    fn jobs(&self) -> Vec<Value> {
        self.jobs.list()
    }

    async fn gallery(&self, call: GalleryCall) -> Result<Value, String> {
        let answer = self
            .store
            .run(move |store| match call {
                GalleryCall::Assets { kind, board, limit, offset } => store.list_assets(limit, offset, kind.as_deref(), &board),
                GalleryCall::Delete(ids) => store.delete_assets(&json!({ "ids": ids })),
                GalleryCall::Boards { limit, offset } => store.list_boards_page(limit, offset),
                GalleryCall::CreateBoard(name) => store.create_board(Some(&json!(name))),
                GalleryCall::RenameBoard { id, name } => store.rename_board(Some(&json!(id)), Some(&json!(name))),
                GalleryCall::DeleteBoard(id) => store.delete_board(Some(&json!(id))),
                GalleryCall::SetBoard { ids, board } => store.set_asset_board(&json!(ids), &json!(board)),
            })
            .await;
        answer.and_then(|answer| answer).map_err(|error| error.to_string())
    }

    async fn dreamina(&self) -> Option<Value> {
        Some(self.dreamina.as_ref()?.status().await)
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
fn read_file(lane: &mixdog_rt::InLane<DurabilityIo>, path: &Path, most: usize) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    mixdog_fsio::File::open(lane, namespaced(path))?.take(most as u64 + 1).read_to_end(&mut bytes)?;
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
            // One container holds mp4, mov and m4a alike: the store names its file by the type it saved.
            return type_of_extension(extname(&path.to_string_lossy()))
                .filter(|(ext, _)| matches!(*ext, ".mp4" | ".mov" | ".m4a" | ".m4v"))
                .map_or((Some(".mp4"), Some("video/mp4")), |(ext, mime)| (Some(ext), Some(mime)));
        }
    }
    type_of_extension(extname(&path.to_string_lossy())).map_or((None, None), |(ext, mime)| (Some(ext), Some(mime)))
}

/// The extension and type a media file's extension names, as the store names its files by their type.
fn type_of_extension(ext: &str) -> Option<(&'static str, &'static str)> {
    Some(match ext.to_ascii_lowercase().as_str() {
        ".png" => (".png", "image/png"),
        ".jpg" | ".jpeg" => (".jpg", "image/jpeg"),
        ".webp" => (".webp", "image/webp"),
        ".gif" => (".gif", "image/gif"),
        ".mp4" => (".mp4", "video/mp4"),
        ".m4v" => (".m4v", "video/x-m4v"),
        ".mov" => (".mov", "video/quicktime"),
        ".webm" => (".webm", "video/webm"),
        ".mp3" => (".mp3", "audio/mpeg"),
        ".wav" => (".wav", "audio/wav"),
        ".m4a" => (".m4a", "audio/mp4"),
        ".aac" => (".aac", "audio/aac"),
        ".ogg" => (".ogg", "audio/ogg"),
        ".flac" => (".flac", "audio/flac"),
        _ => return None,
    })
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
    for key in ["id", "label", "controls", "edits"] {
        if let Some(value) = entry.get(key) {
            out.insert(key.into(), value.clone());
        }
    }
    if truthy(entry.get("description")) {
        out.insert("description".into(), entry["description"].clone());
    }
    Some(Value::Object(out))
}

fn number_arg(args: &Value, key: &str) -> Option<f64> {
    args.get(key).filter(|value| !value.is_null()).map(to_number)
}

#[derive(Clone, Copy)]
struct VoicePage {
    include: bool,
    start: usize,
    count: usize,
}

fn catalog_model_controls(lane: &Value, kind: &str, model_id: &str, voices: VoicePage) -> Option<Value> {
    let mut out = model_controls(lane, kind, model_id)?;
    if let Some(controls) = out.get_mut("controls").and_then(Value::as_object_mut)
        && let Some(Value::Array(list)) = controls.shift_remove("voices")
        && !list.is_empty()
    {
        controls.insert("voiceCount".into(), json!(list.len()));
        if voices.include {
            let page: Vec<Value> = list.into_iter().skip(voices.start).take(voices.count).collect();
            controls.insert("voices".into(), Value::Array(page));
        }
    }
    Some(out)
}

// ── list ──────────────────────────────────────────────────────────────────

enum ConfiguredOrigin {
    Pin,
    Remembered,
}

fn resolve_configured_lane(lanes: &[Value], kind: &str, lane_id: &str, model_hint: &str, origin: ConfiguredOrigin) -> Done<(usize, String)> {
    let found = lanes.iter().enumerate().find(|(_, l)| l.get("id").and_then(Value::as_str) == Some(lane_id));
    if let Some((idx, lane)) = found
        && truthy(lane.get("authenticated"))
        && includes_kind(lane, kind)
    {
        let model_id = match origin {
            ConfiguredOrigin::Pin => {
                [model_hint.to_owned(), text(&lane[kind], "defaultModel")].into_iter().find(|candidate| !candidate.is_empty()).unwrap_or_default()
            }
            ConfiguredOrigin::Remembered => {
                if !model_hint.is_empty() && models_of(lane, kind).iter().any(|e| e.get("id").and_then(Value::as_str) == Some(model_hint)) {
                    model_hint.to_owned()
                } else {
                    text(&lane[kind], "defaultModel")
                }
            }
        };
        return Ok((idx, model_id));
    }
    let label = found.map(|(_, l)| text(l, "label")).unwrap_or_default();
    let target = if model_hint.is_empty() { lane_id.to_owned() } else { format!("{lane_id}/{model_hint}") };
    let generator = if label.is_empty() { target } else { format!("{label} ({target})") };
    let (reason, code) = match found {
        Some((_, lane)) if truthy(lane.get("catalogError")) => (
            format!("its model list could not be loaded ({}).", text(lane, "catalogError")),
            lane.get("catalogErrorCode").and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_owned),
        ),
        Some((_, lane)) if truthy(lane.get("catalogPending")) => ("its model list is still loading.".to_owned(), None),
        Some((_, lane)) if truthy(lane.get("unavailableReason")) => (format!("not signed in ({}).", text(lane, "unavailableReason")), None),
        Some((_, lane)) if !truthy(lane.get("authenticated")) => ("not signed in.".to_owned(), None),
        Some(_) => (format!("it does not generate {kind}."), None),
        None => ("not signed in.".to_owned(), None),
    };
    let message = match origin {
        ConfiguredOrigin::Pin => format!("The Settings default for {kind} ({generator}) cannot run now: {reason}"),
        ConfiguredOrigin::Remembered => format!("The last-used {kind} generator ({generator}) cannot run now: {reason}"),
    };
    let mut failure = ToolFailure::new(message);
    failure.code = code;
    Err(failure)
}

fn sole_lane_for_kind(lanes: &[Value], kind: &str) -> Option<(usize, String)> {
    let mut matches = lanes.iter().enumerate().filter(|(_, l)| truthy(l.get("authenticated")) && includes_kind(l, kind));
    let (idx, lane) = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some((idx, text(&lane[kind], "defaultModel")))
}

fn edit_capable_lanes(lanes: &[Value], edit: &str) -> Vec<(usize, String)> {
    lanes
        .iter()
        .enumerate()
        .filter_map(|(idx, lane)| {
            if !truthy(lane.get("authenticated")) || !includes_kind(lane, "image") {
                return None;
            }
            let default_model = text(&lane["image"], "defaultModel");
            if !default_model.is_empty() && makes_edit(lane, &default_model, edit) {
                return Some((idx, default_model));
            }
            let model = models_of(lane, "image").iter().map(|entry| text(entry, "id")).find(|model| !model.is_empty() && makes_edit(lane, model, edit))?;
            Some((idx, model))
        })
        .collect()
}

fn default_model_entry(lanes: &[Value], rows: &[&Value], kind: &str, pin: Option<&Value>, remembered: Option<&Value>, voices: VoicePage) -> Option<Value> {
    if let Some(pin) = pin.filter(|p| truthy(p.get("lane"))) {
        let lane_id = text(pin, "lane");
        let pinned_model = text(pin, "model");
        let mut entry = Map::new();
        entry.insert("lane".into(), json!(lane_id));
        entry.insert("laneSource".into(), json!("pinned"));
        if let Some(lane) = rows.iter().copied().find(|l| l.get("id").and_then(Value::as_str) == Some(lane_id.as_str())) {
            let model_id = if pinned_model.is_empty() { text(&lane[kind], "defaultModel") } else { pinned_model };
            entry.insert("model".into(), json!(model_id));
            extend_with_details(&mut entry, lane, kind, &model_id, voices);
        } else {
            entry.insert("model".into(), json!(pinned_model));
        }
        return Some(Value::Object(entry));
    }
    let (idx, model_id, lane_source) = if let Some(rem) = remembered.filter(|r| truthy(r.get("lane"))) {
        let (idx, model_id) = resolve_configured_lane(lanes, kind, &text(rem, "lane"), &text(rem, "model"), ConfiguredOrigin::Remembered).ok()?;
        (idx, model_id, "remembered")
    } else {
        let (idx, model_id) = sole_lane_for_kind(lanes, kind)?;
        (idx, model_id, "only")
    };
    let lane = &lanes[idx];
    let lane_id = text(lane, "id");
    let mut entry = Map::new();
    entry.insert("lane".into(), json!(lane_id));
    entry.insert("model".into(), json!(model_id));
    entry.insert("laneSource".into(), json!(lane_source));
    extend_with_details(&mut entry, lane, kind, &model_id, voices);
    Some(Value::Object(entry))
}

/// A default entry's model details: its controls and description, without the model's own id and label.
fn extend_with_details(entry: &mut Map<String, Value>, lane: &Value, kind: &str, model_id: &str, voices: VoicePage) {
    if let Some(Value::Object(mut details)) = catalog_model_controls(lane, kind, model_id, voices) {
        details.shift_remove("id");
        details.shift_remove("label");
        entry.extend(details);
    }
}

fn diagnostics_for(lanes: &[&Value]) -> Map<String, Value> {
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
    diagnostics
}

fn find_signed_in_lane<'a>(lanes: &'a [Value], requested: &str) -> Done<&'a Value> {
    let signed_in: Vec<&Value> = lanes.iter().filter(|lane| truthy(lane.get("authenticated"))).collect();
    let catalog = || Value::Array(signed_in.iter().map(|lane| compact_lane(lane)).collect());
    if let Some(broken) = lanes.iter().find(|entry| entry.get("id").and_then(Value::as_str) == Some(requested) && truthy(entry.get("catalogError"))) {
        return Err(ToolFailure::new(text(broken, "catalogError")).with("lanes", catalog()));
    }
    let found = signed_in.iter().copied().find(|entry| entry.get("id").and_then(Value::as_str) == Some(requested));
    if found.is_none()
        && let Some(unavailable) =
            lanes.iter().find(|entry| entry.get("id").and_then(Value::as_str) == Some(requested) && truthy(entry.get("unavailableReason")))
    {
        return Err(ToolFailure::new(text(unavailable, "unavailableReason")).with("lanes", catalog()));
    }
    found.ok_or_else(|| ToolFailure::new(format!("lane \"{requested}\" is not signed in")).with("lanes", catalog()))
}

/// `listMediaCatalog`: nothing gives the lanes; a kind the lanes with model ids and the active
/// default's controls (`pinned`, `remembered`, or `only`, omitted when unset with multiple lanes);
/// a lane narrows to that lane; a model returns that model's controls (with or without kind/lane).
/// Model voices are omitted by default (only `voiceCount` is shown) and returned paged when
/// `voices.include` is true.
fn list_media_catalog(lanes: &[Value], kind: &str, lane: &str, model: &str, pin: Option<&Value>, remembered: Option<&Value>, voices: VoicePage) -> Done<Value> {
    if !kind.is_empty() && !MEDIA_KINDS.contains(&kind) {
        return Err(ToolFailure::new(format!("kind must be one of {}", MEDIA_KINDS.join(", "))));
    }
    if voices.include && model.is_empty() && (kind.is_empty() || !lane.is_empty()) {
        return Err(ToolFailure::new("voices requires model (or kind without lane)"));
    }
    let signed_in: Vec<&Value> = lanes.iter().filter(|entry| truthy(entry.get("authenticated"))).collect();
    let signed_out: Vec<Value> = lanes.iter().filter(|entry| !truthy(entry.get("authenticated"))).map(|entry| entry["id"].clone()).collect();
    let all_refs: Vec<&Value> = lanes.iter().collect();
    let mut out = Map::new();
    if kind.is_empty() {
        if lane.is_empty() && model.is_empty() {
            out.insert("lanes".into(), Value::Array(signed_in.iter().map(|entry| compact_lane(entry)).collect()));
            if !signed_out.is_empty() {
                out.insert("signedOut".into(), Value::Array(signed_out));
            }
            out.extend(diagnostics_for(&all_refs));
            return Ok(Value::Object(out));
        }
        let scope: Vec<&Value> = if !lane.is_empty() { vec![find_signed_in_lane(lanes, lane)?] } else { signed_in };
        if model.is_empty() {
            out.insert("lanes".into(), Value::Array(scope.iter().map(|entry| compact_lane(entry)).collect()));
            out.extend(diagnostics_for(&scope));
            return Ok(Value::Object(out));
        }
        let mut matches = Vec::new();
        let mut matched_kinds = Vec::new();
        for entry in &scope {
            for candidate_kind in MEDIA_KINDS {
                if includes_kind(entry, candidate_kind)
                    && let Some(Value::Object(controls)) = catalog_model_controls(entry, candidate_kind, model, voices)
                {
                    let mut row = Map::new();
                    row.insert("lane".into(), entry["id"].clone());
                    row.insert("kind".into(), json!(candidate_kind));
                    row.extend(controls);
                    matches.push(Value::Object(row));
                    if !matched_kinds.contains(&candidate_kind) {
                        matched_kinds.push(candidate_kind);
                    }
                }
            }
        }
        if matches.is_empty() {
            let available: Vec<Value> = scope
                .iter()
                .flat_map(|entry| {
                    MEDIA_KINDS.into_iter().filter(move |&candidate_kind| includes_kind(entry, candidate_kind)).flat_map(move |candidate_kind| {
                        models_of(entry, candidate_kind).iter().map(move |m| {
                            if !lane.is_empty() {
                                json!(format!("{candidate_kind}/{}", text(m, "id")))
                            } else {
                                json!(format!("{}/{}", text(entry, "id"), text(m, "id")))
                            }
                        })
                    })
                })
                .collect();
            let message = if !lane.is_empty() {
                format!("model \"{model}\" is not available on {lane}")
            } else {
                format!("model \"{model}\" is not available on a signed-in lane")
            };
            return Err(ToolFailure::new(message).with("available", Value::Array(available)));
        }
        if matched_kinds.len() == 1 {
            out.insert("kind".into(), json!(matched_kinds[0]));
        }
        out.insert("models".into(), Value::Array(matches));
        return Ok(Value::Object(out));
    }
    let rows: Vec<&Value> =
        if !lane.is_empty() { vec![pick_lane(lanes, kind, lane)?] } else { signed_in.into_iter().filter(|entry| includes_kind(entry, kind)).collect() };
    if model.is_empty() {
        out.insert("kind".into(), json!(kind));
        let lanes_out: Vec<Value> = rows
            .iter()
            .map(|entry| {
                let mut row = json!({
                    "id": entry["id"], "label": entry["label"], "defaultModel": entry[kind]["defaultModel"],
                    "models": models_of(entry, kind).iter().map(|m| m["id"].clone()).collect::<Vec<_>>(),
                });
                // Every Dreamina model of a kind lists the same reworks: what the installed CLI runs.
                let reworks = if text(entry, "id") == DREAMINA_LANE {
                    dreamina::edit_offers(kind, models_of(entry, kind).first().map_or(&Value::Null, |model| &model["controls"]))
                } else {
                    Vec::new()
                };
                if !reworks.is_empty() {
                    row["reworks"] = Value::Array(reworks);
                }
                row
            })
            .collect();
        out.insert("lanes".into(), Value::Array(lanes_out));
        if lane.is_empty() {
            if let Some(active) = default_model_entry(lanes, &rows, kind, pin, remembered, voices) {
                out.insert("default".into(), active);
            }
            if !signed_out.is_empty() {
                out.insert("signedOut".into(), Value::Array(signed_out));
            }
            out.extend(diagnostics_for(&all_refs));
        } else {
            out.extend(diagnostics_for(&rows));
        }
        return Ok(Value::Object(out));
    }
    let mut matches = Vec::new();
    for entry in &rows {
        if let Some(Value::Object(controls)) = catalog_model_controls(entry, kind, model, voices) {
            let mut row = Map::new();
            row.insert("lane".into(), entry["id"].clone());
            row.extend(controls);
            matches.push(Value::Object(row));
        }
    }
    if matches.is_empty() {
        let (message, available) = if !lane.is_empty() {
            (format!("model \"{model}\" is not available on {lane} for {kind}"), models_of(rows[0], kind).iter().map(|entry| entry["id"].clone()).collect())
        } else {
            (
                format!("model \"{model}\" is not available for {kind} on a signed-in lane"),
                rows.iter().flat_map(|entry| models_of(entry, kind).iter().map(move |m| json!(format!("{}/{}", text(entry, "id"), text(m, "id"))))).collect(),
            )
        };
        return Err(ToolFailure::new(message).with("available", Value::Array(available)));
    }
    Ok(json!({ "kind": kind, "models": matches }))
}

fn no_signed_in_lane_error(lanes: &[Value], kind: &str) -> ToolFailure {
    let failures: Vec<String> = lanes.iter().filter(|lane| truthy(lane.get("catalogError"))).map(|lane| text(lane, "catalogError")).collect();
    if !failures.is_empty() {
        return ToolFailure::new(failures.join("\n")).with("lanes", json!([]));
    }
    ToolFailure::new(format!("No signed-in lane generates {kind} (Settings → Providers). Use user-supplied files or continue without media."))
        .with("lanes", json!([]))
}

/// Short list of every signed-in lane supporting `kind` in catalog order (lane + its own defaultModel).
fn available_lanes_for_choice(lanes: &[Value], kind: &str) -> Vec<Value> {
    lanes
        .iter()
        .filter(|lane| truthy(lane.get("authenticated")) && includes_kind(lane, kind))
        .map(|lane| {
            json!({
                "id": lane["id"],
                "label": lane["label"],
                "defaultModel": lane[kind]["defaultModel"],
            })
        })
        .collect()
}

fn edit_lanes_for_choice(lanes: &[Value], capable: &[(usize, String)]) -> Vec<Value> {
    capable
        .iter()
        .map(|(idx, model)| {
            let lane = &lanes[*idx];
            json!({
                "id": lane["id"],
                "label": lane["label"],
                "defaultModel": model,
            })
        })
        .collect()
}

/// Resolves an explicitly requested lane for `kind`.
fn pick_lane<'a>(lanes: &'a [Value], kind: &str, requested: &str) -> Done<&'a Value> {
    let available: Vec<&Value> = lanes.iter().filter(|lane| truthy(lane.get("authenticated")) && includes_kind(lane, kind)).collect();
    let catalog = || Value::Array(available.iter().map(|lane| compact_lane(lane)).collect());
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
    lane.ok_or_else(|| ToolFailure::new(format!("lane \"{requested}\" is not signed in or does not generate {kind}")).with("lanes", catalog()))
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

/// The options beside the choices: speech's voice or a video's voices, how many results, a GIF's frames, the seconds,
/// and a rework's own: the frame rate, an upscale's mode, detail and model, and a translation's languages and subtitles.
const SETTINGS: [&str; 11] = ["voice", "voices", "count", "frames", "duration", "fps", "mode", "detail", "upscaleModel", "targetLanguages", "subtitles"];

fn whole_within(value: f64, low: f64, high: f64) -> bool {
    value.fract() == 0.0 && value >= low && value <= high
}

/// A count a control names, when the model names one.
fn control_count(controls: &Value, key: &str) -> Option<usize> {
    controls.get(key).filter(|value| !value.is_null()).map(|value| to_number(value).max(0.0) as usize)
}

/// The `[low, high]` range a control names.
fn control_range(value: Option<&Value>) -> Option<(f64, f64)> {
    value.and_then(Value::as_array).filter(|range| range.len() == 2).map(|range| (to_number(&range[0]), to_number(&range[1])))
}

/// `range` narrowed to `limit` where the two overlap, else `limit` (Studio's `tighterRange`).
fn tighter(range: Option<(f64, f64)>, limit: Option<(f64, f64)>) -> Option<(f64, f64)> {
    match (range, limit) {
        (range, None) => range,
        (None, limit) => limit,
        (Some((low, high)), Some((floor, ceiling))) => {
            let (low, high) = (low.max(floor), high.min(ceiling));
            Some(if low <= high { (low, high) } else { (floor, ceiling) })
        }
    }
}

/// Whether `way` reworks one video (an edit or an extension) rather than reading pictures.
fn reworks_video(controls: &Value, way: &str) -> bool {
    allowed(controls, "videoOperations").is_some_and(|operations| includes_value(operations, way))
}

/// What a run takes in its way (Studio's `studioWayRoom`): pictures, videos and audio clips, and how many in all.
#[derive(Clone, Copy)]
struct Room {
    pictures: usize,
    videos: usize,
    audios: usize,
    total: Option<usize>,
}

const NO_ROOM: Room = Room { pictures: 0, videos: 0, audios: 0, total: None };

/// How many pictures, videos and audio clips a call gives.
#[derive(Clone, Copy, Default)]
struct Counts {
    pictures: usize,
    videos: usize,
    audios: usize,
}

impl Room {
    /// How many of the inputs `counts` names the room takes.
    fn takes(self, counts: Counts) -> usize {
        let taken = counts.pictures.min(self.pictures) + counts.videos.min(self.videos) + counts.audios.min(self.audios);
        self.total.map_or(taken, |total| taken.min(total))
    }
}

fn room(kind: &str, controls: &Value, way: &str) -> Room {
    // A model that names no picture limit takes the generator's own: seven for a video, five otherwise.
    let pictures = control_count(controls, "maxReferences").unwrap_or(if kind == "video" { DEFAULT_VIDEO_REFERENCES } else { 5 });
    let videos = control_count(controls, "maxVideoReferences").unwrap_or(0);
    let takes = Room { pictures, videos, audios: control_count(controls, "maxAudioReferences").unwrap_or(0), total: None };
    match way {
        _ if kind != "video" => takes,
        "first_last_frame" => Room { pictures: control_count(controls, "maxFrames").unwrap_or(1), ..NO_ROOM },
        "" => NO_ROOM,
        way if reworks_video(controls, way) => Room { videos: 1, ..NO_ROOM },
        _ => Room { total: control_count(controls, "maxTotalReferences"), ..takes },
    }
}

/// Whether a video run falls under the model's tighter `referenceLimits` (Studio's `usesReferenceLimits`): it lends a
/// voice, follows references, or pins more than one frame.
fn uses_reference_limits(kind: &str, controls: &Value, way: &str, voiced: bool, pictures: usize) -> bool {
    if kind != "video" || controls.get("referenceLimits").is_none() || reworks_video(controls, way) {
        return false;
    }
    if voiced && controls.get("maxVoices").is_some() {
        return true;
    }
    match way {
        "references" => pictures > 0,
        "first_last_frame" => control_count(controls, "maxFrames").unwrap_or(1) > 1 && pictures > 1,
        _ => false,
    }
}

/// The seconds a run takes in its way (Studio's `studioDurationRangeFor`): an extension's own range, none for another
/// rework, else the model's range tightened for a first and a last frame or for the reference limits.
fn duration_range(controls: &Value, way: &str, limited: bool, pictures: usize) -> Option<(f64, f64)> {
    if reworks_video(controls, way) {
        return if way == "extend" { control_range(controls.get("extendRange")) } else { None };
    }
    let mut range = control_range(controls.get("durationRange"));
    if way == "first_last_frame" && pictures >= 2 {
        range = tighter(range, control_range(controls.get("firstLastFrameDurationRange")));
    }
    if limited {
        range = tighter(range, control_range(controls.get("referenceLimits").and_then(|limits| limits.get("durationRange"))));
    }
    range
}

/// Checks `options.count` against a model's `maxCount` (or 1 when omitted) and records it when the model takes one.
fn check_count(model: &str, most: Option<usize>, settings: &Value, options: &mut Map<String, Value>) -> Done<()> {
    if let Some(count) = settings.get("count").filter(|count| !count.is_null()) {
        let ceiling = most.unwrap_or(1).max(1);
        let count = to_number(count);
        if !whole_within(count, 1.0, ceiling as f64) {
            return Err(ToolFailure::new(if ceiling == 1 {
                format!("model \"{model}\" makes one result per run; omit count or pass 1")
            } else {
                format!("count must be a whole number from 1 to {ceiling}")
            }));
        }
        if most.is_some() {
            options.insert("count".into(), json_number(count));
        }
    } else if most.is_some() {
        // Studio asks for one result unless told otherwise; a lane's own default may make several, each one paid.
        options.insert("count".into(), json!(1));
    }
    Ok(())
}

/// The call's `options` as the lane's own (Studio's `requestOptions`) for a run of the pictures and clips `counts`
/// names, each checked against the model's controls, and the room the run's way leaves for them.
fn build_options(kind: &str, model: &str, controls: &Value, settings: &Value, counts: Counts) -> Done<(Value, Room)> {
    let mut options = Map::new();
    for (key, control) in CHOICES {
        let value = clean(settings.get(key));
        validate_choice(controls, control, &value, key)?;
        // An `auto` background and an `off` search are the lane's own default.
        if !value.is_empty() && !matches!((key, value.as_str()), ("background", "auto") | ("search", "off")) {
            options.insert(key.into(), json!(value));
        }
    }
    let named = |key: &str| options.get(key).and_then(Value::as_str).map(str::to_owned);
    let picked = (named("referenceMode"), named("videoOperation"));
    let way = match picked {
        (Some(_), Some(_)) => return Err(ToolFailure::new("a video run has one way: pass referenceMode or videoOperation, not both")),
        (Some(way), None) | (None, Some(way)) => way,
        // Studio's way when none is picked, as it switches to the way new inputs need: the one taking the most of the
        // pictures and clips given, the first among equals.
        (None, None) if kind == "video" => {
            let ways = ["referenceModes", "videoOperations"].into_iter().filter_map(|key| allowed(controls, key)).flatten().filter_map(Value::as_str);
            match ways.min_by_key(|way| Reverse(room(kind, controls, way).takes(counts))) {
                Some(way) => {
                    options.insert((if reworks_video(controls, way) { "videoOperation" } else { "referenceMode" }).into(), json!(way));
                    way.to_owned()
                }
                None => String::new(),
            }
        }
        (None, None) => String::new(),
    };
    let voiced = voices_option(kind, controls, settings, &mut options)?;
    let limited = uses_reference_limits(kind, controls, &way, voiced, counts.pictures);
    if limited
        && let Some(resolution) = options.get("resolution").and_then(Value::as_str)
        && let Some(limit) = controls.get("referenceLimits").and_then(|limits| allowed(limits, "resolution"))
        && !includes_value(limit, resolution)
    {
        let list = limit.iter().map(value_to_string).collect::<Vec<_>>().join(", ");
        return Err(ToolFailure::new(format!("resolution \"{resolution}\" is not supported with references, frames or a voice; use one of {list}")));
    }
    check_count(model, control_count(controls, "maxCount"), settings, &mut options)?;
    if let Some(frames) = settings.get("frames").filter(|frames| !frames.is_null()) {
        let gif = options.get("format").and_then(Value::as_str) == Some("gif");
        let Some(range) = controls.get("frameRange").and_then(Value::as_array).filter(|range| gif && range.len() == 2) else {
            return Err(ToolFailure::new("frames are a gif's: pass format gif on a model that lists frameRange"));
        };
        let (low, high, frames) = (to_number(&range[0]), to_number(&range[1]), to_number(frames));
        if !whole_within(frames, low, high) {
            return Err(ToolFailure::new(format!("frames must be a whole number from {} to {}", number_to_string(low), number_to_string(high))));
        }
        options.insert("frames".into(), json_number(frames));
    }
    if kind != "image" {
        check_duration(controls, settings, &way, limited, counts.pictures, &mut options)?;
    }
    if !clean(settings.get("fps")).is_empty() {
        return Err(ToolFailure::new("fps is for Dreamina's edit:interpolate rework"));
    }
    if let Some(key) = ["mode", "detail", "upscaleModel"].into_iter().find(|key| !clean(settings.get(*key)).is_empty()) {
        return Err(ToolFailure::new(format!("{key} is for Dreamina's edit:upscale rework")));
    }
    // What the way needs before it runs (Studio's `studioWayMissing`): a rework its video, any other way the pictures
    // a model that starts from one asks for.
    if reworks_video(controls, &way) {
        if counts.videos == 0 {
            return Err(ToolFailure::new(format!("a video {way} works on one video: pass it in clips")));
        }
    } else if let Some(least) = control_count(controls, "minReferences").filter(|least| counts.pictures < *least) {
        return Err(ToolFailure::new(format!("this model starts from a picture: pass at least {least} in references")));
    }
    Ok((Value::Object(options), room(kind, controls, &way)))
}

/// Speech reads in one voice and a video lends voices to its people; a model with no Auto takes its first voice
/// (Studio's `studioSentVoice`). Records the voice option and answers whether any voice is sent.
fn voices_option(kind: &str, controls: &Value, settings: &Value, options: &mut Map<String, Value>) -> Done<bool> {
    let listed = controls.get("voices").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let lends = kind == "video";
    let (key, other, form) =
        if lends { ("voices", "voice", "a video takes voices: a list of voice ids") } else { ("voice", "voices", "speech takes one voice: pass voice") };
    if settings.get(other).is_some_and(|given| !given.is_null()) {
        return Err(ToolFailure::new(form));
    }
    let mut voices: Vec<String> = match settings.get(key) {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(ids)) if lends => ids.iter().map(|id| clean(Some(id))).filter(|id| !id.is_empty()).collect(),
        Some(id) if !lends && !id.is_array() && !id.is_object() => Some(clean(Some(id))).filter(|id| !id.is_empty()).into_iter().collect(),
        Some(_) => return Err(ToolFailure::new(form)),
    };
    if let Some(voice) = voices.iter().find(|voice| !listed.iter().any(|entry| entry.get("id").and_then(Value::as_str) == Some(voice.as_str()))) {
        return Err(ToolFailure::new(format!("voice \"{voice}\" is not one of this model's voices; list with kind, model and voices:true shows them")));
    }
    let most = if lends { control_count(controls, "maxVoices").unwrap_or(0) } else { 1 };
    if voices.is_empty() && truthy(controls.get("voiceRequired")) && most > 0 {
        voices.extend(listed.first().map(|entry| text(entry, "id")));
    }
    if voices.len() > most {
        return Err(ToolFailure::new(if most == 0 {
            "this model lends no voice to a video".to_owned()
        } else {
            format!("this model lends at most {most} voice(s); {} given", voices.len())
        }));
    }
    if let Some(first) = voices.first() {
        options.insert(key.into(), if lends { json!(voices) } else { json!(first) });
    }
    Ok(!voices.is_empty())
}

/// Checks `options.duration` of a video or audio run against the lengths the model and the run's way take, and records it.
fn check_duration(controls: &Value, settings: &Value, way: &str, limited: bool, pictures: usize, options: &mut Map<String, Value>) -> Done<()> {
    let Some(duration) = settings.get("duration").filter(|d| !d.is_null()) else { return Ok(()) };
    let seconds = to_number(duration);
    // A lane reads a missing or zero length as its own default, so anything else would run at a length not asked for.
    if !(seconds > 0.0 && seconds.is_finite()) {
        return Err(ToolFailure::new("duration must be a positive number of seconds"));
    }
    let shown = number_to_string(seconds);
    let reworked = reworks_video(controls, way);
    if reworked && way != "extend" {
        return Err(ToolFailure::new(format!("a video {way} keeps the clip's length; omit duration")));
    }
    // The lengths one resolution takes, else the model's own (Studio's `studioDurationsFor`); an extension has a range.
    let resolution = options.get("resolution").and_then(Value::as_str);
    let durations = if reworked {
        None
    } else {
        resolution
            .and_then(|resolution| controls.get("durationsByResolution").and_then(|by| by.get(resolution)))
            .and_then(Value::as_array)
            .filter(|listed| !listed.is_empty())
            .or_else(|| allowed(controls, "durations"))
    };
    if let Some(durations) = durations {
        if !durations.iter().any(|entry| to_number(entry) == seconds && entry.is_number()) {
            let list = durations.iter().map(value_to_string).collect::<Vec<_>>().join(", ");
            return Err(ToolFailure::new(format!("duration {shown}s is not supported; use one of {list}")));
        }
    } else if let Some((low, high)) = duration_range(controls, way, limited, pictures)
        && (seconds < low || seconds > high)
    {
        return Err(ToolFailure::new(format!("duration {shown}s is outside {}-{}s", number_to_string(low), number_to_string(high))));
    }
    options.insert("duration".into(), json_number(seconds));
    Ok(())
}

/// The call's `options`: an object whose every key is a choice or a setting the tool takes.
fn settings_of(args: &Value) -> Done<Value> {
    let settings = match args.get("options") {
        None | Some(Value::Null) => return Ok(json!({})),
        Some(Value::Object(settings)) => settings,
        Some(_) => return Err(ToolFailure::new("options must be an object of the model's settings")),
    };
    let known = || CHOICES.iter().map(|(key, _)| *key).chain(SETTINGS);
    match settings.keys().find(|key| !known().any(|known| known == key.as_str())) {
        Some(key) => Err(ToolFailure::new(format!("\"{key}\" is not a media option; use {}", known().collect::<Vec<_>>().join(", ")))),
        None => Ok(Value::Object(settings.clone())),
    }
}

/// Whether the pictures and clips fit the room the run's way leaves, judged before any file is read.
fn check_room(room: Room, counts: Counts) -> Done<()> {
    if counts.pictures > room.pictures {
        return Err(ToolFailure::new(if room.pictures == 0 {
            "this model takes no reference images".to_owned()
        } else {
            format!("this model takes at most {} reference image(s); {} given", room.pictures, counts.pictures)
        }));
    }
    for (given, most, what) in [(counts.videos, room.videos, "video"), (counts.audios, room.audios, "audio")] {
        if given > most {
            return Err(ToolFailure::new(if most == 0 {
                format!("this model takes no {what} clips")
            } else {
                format!("this model takes at most {most} {what} clip(s); {given} given")
            }));
        }
    }
    let given = counts.pictures + counts.videos + counts.audios;
    if let Some(total) = room.total
        && given > total
    {
        return Err(ToolFailure::new(format!("this model takes at most {total} references and clips together; {given} given")));
    }
    Ok(())
}

/// Whether `model` of `lane` lists `edit` among the edits it makes.
fn makes_edit(lane: &Value, model: &str, edit: &str) -> bool {
    models_of(lane, "image")
        .iter()
        .any(|entry| entry.get("id").and_then(Value::as_str) == Some(model) && entry.get("edits").and_then(|edits| edits.get(edit)).is_some())
}

/// How to follow a job still running: poll its status, which writes the file once it is done when a path was given.
fn next_action(verb: &str, job: &str, path: &str) -> String {
    if path.is_empty() {
        format!("{verb} media status job:{job}; the result joins the Studio gallery when status is done (pass path to write it).")
    } else {
        format!("{verb} media status job:{job} path:{path}; the file is written when status is done.")
    }
}

/// A Dreamina rework's options as given (`resolution`, `fps`, an upscale's `mode`, `detail` and `upscaleModel`, a
/// translation's `targetLanguages` and `subtitles`): the rework checks them against what the installed CLI accepts.
fn rework_options(model: &str, settings: &Value) -> Done<Value> {
    let mut options = Map::new();
    check_count(model, None, settings, &mut options)?;
    for key in ["resolution", "fps", "mode", "detail", "upscaleModel"] {
        let value = clean(settings.get(key));
        if !value.is_empty() {
            options.insert(key.into(), json!(value));
        }
    }
    if let Some(languages) = settings.get("targetLanguages").filter(|languages| !languages.is_null()) {
        options.insert("targetLanguages".into(), languages.clone());
    }
    match settings.get("subtitles") {
        None | Some(Value::Null) => {}
        Some(Value::Bool(wanted)) => {
            options.insert("subtitles".into(), json!(wanted));
        }
        Some(_) => return Err(ToolFailure::new("subtitles is true or false")),
    }
    Ok(Value::Object(options))
}

/// What a Dreamina rework takes in: as many of its kind as the CLI reworks at once (`sources` of its offer), and for
/// a video edit one video with the pictures it names, which the CLI states no limit for: as many as any video run
/// takes without a limit of its own.
fn rework_room(lane: &Value, kind: &str, model: &str) -> Room {
    if model == dreamina::EDIT_VIDEO_EDIT {
        return Room { pictures: DEFAULT_VIDEO_REFERENCES, videos: 1, ..NO_ROOM };
    }
    let controls = models_of(lane, kind).first().map_or(&Value::Null, |row| &row["controls"]);
    let offer = dreamina::edit_offers(kind, controls).into_iter().find(|offer| offer["model"] == model);
    let sources = offer.and_then(|offer| offer["sources"].as_u64()).map_or(1, |most| most as usize);
    if kind == "image" { Room { pictures: sources, ..NO_ROOM } } else { Room { videos: sources, ..NO_ROOM } }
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
        ("waitingFor", "waitingFor"),
        ("waitUntil", "waitUntil"),
        ("waitReason", "waitReason"),
        ("waitingBehind", "waitingBehind"),
        ("queuedAhead", "queuedAhead"),
    ] {
        if let Some(value) = job.get(key) {
            view.insert(name.into(), value.clone());
        }
    }
    if let Some(asset_ids) = job.get("assetIds").filter(|v| v.is_array()) {
        view.insert("assetIds".into(), asset_ids.clone());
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
    if let Some(warning) = job.get("warning").and_then(Value::as_str).map(js_trim).filter(|w| !w.is_empty()) {
        view.insert("warning".into(), json!(warning));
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
    // What a poll or reuse needs: state, metadata, credits, and the edit/board it came from (not the input prompt).
    for key in [
        "edit",
        "boardId",
        "mime",
        "createdAt",
        "credits",
        "bytes",
        "durationSeconds",
        "outputIndex",
        "referenceCount",
        "clipCount",
        "sourceIndex",
        "language",
        "subtitle",
    ] {
        if let Some(value) = asset.get(key).filter(|value| !value.is_null()) {
            view.insert(key.into(), value.clone());
        }
    }
    if let Some(warning) = asset.get("warning").and_then(Value::as_str).map(js_trim).filter(|w| !w.is_empty()) {
        view.insert("warning".into(), json!(warning));
    }
    if let Some(revised) = asset.get("revisedPrompt").and_then(Value::as_str).map(js_trim).filter(|r| !r.is_empty())
        && asset.get("prompt").and_then(Value::as_str).map(js_trim) != Some(revised)
    {
        view.insert("revisedPrompt".into(), json!(revised));
    }
    if let Some(sizes) = asset.get("dreaminaDraft").and_then(|draft| draft.get("resolutions")).filter(|sizes| sizes.is_array()) {
        view.insert("promoteTo".into(), sizes.clone());
    }
    view
}

/// A gallery asset as an `assets` row shows it: its prompt shortened, the edit it came from by name.
fn asset_row(asset: &Value) -> Value {
    let mut row = Map::new();
    row.insert("assetId".into(), asset.get("id").cloned().unwrap_or(Value::Null));
    for key in ["kind", "lane", "model", "createdAt", "boardId"] {
        if let Some(value) = asset.get(key).filter(|value| !value.is_null()) {
            row.insert(key.into(), value.clone());
        }
    }
    row.insert("prompt".into(), json!(preview(&text(asset, "prompt"))));
    if let Some(edit) = asset.get("edit").and_then(|edit| edit.get("id")) {
        row.insert("edit".into(), edit.clone());
    }
    Value::Object(row)
}

/// A prompt as a list row shows it: its first 160 characters.
fn preview(prompt: &str) -> String {
    let shown = mixdog_js::slice_utf16(prompt, 160);
    if shown.len() < prompt.len() { format!("{shown}…") } else { shown }
}

/// The assets a finished job saved, in order.
fn saved_assets(job: &Value) -> Vec<String> {
    let listed: Vec<String> =
        job.get("assetIds").and_then(Value::as_array).map_or_else(Vec::new, |ids| ids.iter().map(value_to_string).filter(|id| !id.is_empty()).collect());
    if listed.is_empty() { Some(text(job, "assetId")).filter(|id| !id.is_empty()).into_iter().collect() } else { listed }
}

/// One entry of `references` or `clips`: a file, or a gallery asset by `{ assetId }`.
enum Source {
    File(String),
    Asset(String),
}

/// The `references` or `clips` entries in order; an empty path is skipped and anything else malformed refused.
fn sources(value: Option<&Value>, name: &str) -> Done<Vec<Source>> {
    let malformed = || ToolFailure::new(format!("{name} must be an array of file paths or {{assetId}} entries"));
    let entries = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(entries)) => entries,
        Some(_) => return Err(malformed()),
    };
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        match entry {
            Value::String(path) if js_trim(path).is_empty() => {}
            Value::String(path) => out.push(Source::File(js_trim(path).to_owned())),
            Value::Object(asset) if !clean(asset.get("assetId")).is_empty() => out.push(Source::Asset(clean(asset.get("assetId")))),
            _ => return Err(malformed()),
        }
    }
    Ok(out)
}

/// The pictures and clips a request names, in order.
struct Inputs {
    references: Vec<Source>,
    clips: Vec<Source>,
}

impl Inputs {
    fn of(args: &Value) -> Done<Self> {
        Ok(Self { references: sources(args.get("references"), "references")?, clips: sources(args.get("clips"), "clips")? })
    }

    /// The first gallery asset among them: what a rework works on.
    fn first_asset(&self) -> Option<&str> {
        self.references.iter().chain(&self.clips).find_map(|source| match source {
            Source::Asset(id) => Some(id.as_str()),
            Source::File(_) => None,
        })
    }
}

/// The type of a clip file by its extension, as a browser names a picked file: a video or an audio type only.
fn clip_type(path: &str) -> Done<&'static str> {
    type_of_extension(extname(path))
        .map(|(_, mime)| mime)
        .filter(|mime| mime.starts_with("video/") || mime.starts_with("audio/"))
        .ok_or_else(|| ToolFailure::new(format!("clip \"{path}\" is not a video or an audio file")))
}

/// The kind a generate or a price makes: an edit makes a picture.
fn kind_of(args: &Value, action: &str) -> Done<String> {
    let kind = clean(args.get("kind"));
    if truthy(args.get("edit")) {
        return if kind.is_empty() || kind == "image" {
            Ok("image".to_owned())
        } else {
            Err(ToolFailure::new("an edit makes a picture: omit kind or pass kind image"))
        };
    }
    if MEDIA_KINDS.contains(&kind.as_str()) { Ok(kind) } else { Err(ToolFailure::new(format!("{action} requires kind: {}", MEDIA_KINDS.join(" | ")))) }
}

/// Whether `model` on `lane` is a Dreamina rework of a finished image or video, which no catalog lists.
fn is_rework(lane: &str, model: &str) -> bool {
    lane == DREAMINA_LANE && dreamina::is_edit(model)
}

/// The asset ids `delete_assets` and `set_board` work on: at least one.
fn ids_of(args: &Value, action: &str) -> Done<Vec<String>> {
    let ids: Vec<String> =
        args.get("ids").and_then(Value::as_array).map_or_else(Vec::new, |ids| ids.iter().map(|id| clean(Some(id))).filter(|id| !id.is_empty()).collect());
    if ids.is_empty() { Err(ToolFailure::new(format!("{action} requires ids: the gallery asset ids"))) } else { Ok(ids) }
}

/// Where the `index`-th of several results is written: `-index` before the path's extension.
fn numbered(target: &Path, index: usize) -> PathBuf {
    let path = target.to_string_lossy();
    let ext = extname(&path);
    PathBuf::from(format!("{}-{index}{ext}", &path[..path.len() - ext.len()]))
}

/// The files a reply names: the first as `output` with its `mime`, and every one as `outputs` when there are several.
fn written(out: &mut Map<String, Value>, copied: &[CopiedAsset]) {
    if let Some(first) = copied.first() {
        out.insert("output".into(), json!(first.output.to_string_lossy()));
        if let Some(mime) = first.mime {
            out.insert("mime".into(), json!(mime));
        }
    }
    if copied.len() > 1 {
        out.insert("outputs".into(), copied.iter().map(|copy| json!(copy.output.to_string_lossy())).collect());
    }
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

/// Copies each saved asset to `target`; several are numbered `name-1`, `name-2`, … in order.
async fn copy_assets(graph: &dyn MediaGraph, assets: &[String], target: &Path, overwrite: bool, io: DurabilityIo) -> Done<Vec<CopiedAsset>> {
    let mut copied = Vec::with_capacity(assets.len());
    for (index, asset) in assets.iter().enumerate() {
        let to = if assets.len() > 1 { numbered(target, index + 1) } else { target.to_owned() };
        copied.push(copy_asset(graph, asset, to, overwrite, io).await?);
    }
    Ok(copied)
}

// ── the service ───────────────────────────────────────────────────────────

type CanAsk = Arc<dyn Fn(&str) -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;

enum RouteOutcome {
    Resolved(Route),
    NeedsDefault { choices: Vec<Value>, edit: Option<String> },
}

enum RequestOutcome {
    Ready(Request),
    NeedsDefault { choices: Vec<Value>, edit: Option<String> },
}

pub struct MediaToolService {
    graph: Arc<dyn MediaGraph>,
    io: DurabilityIo,
    /// `getSession(sessionId)?.sourceType`: attributes generation spend in the usage ledger.
    source_type: Arc<dyn Fn(&str) -> String + Send + Sync>,
    /// Whether a live user can answer `ask_user` in `session_id` (false for schedules, webhooks,
    /// heartbeat, headless runs, and delegated workers; true for human, room member, and attended
    /// bot-home sessions).
    can_ask: CanAsk,
    /// Whether a user is behind `session_id`'s work: it can ask them, or it is a worker delegated
    /// under a session that can. Only such a generation becomes the last-used generator.
    attended: CanAsk,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    poll: Duration,
    /// Whether this process is shutting down: a call that ends with it leaves its job's record, which the next process collects
    /// the paid result by.
    closing: Arc<dyn Fn() -> bool + Send + Sync>,
    /// The generate calls whose job runs, or ended and is still in the job table, by job id.
    follows: Mutex<HashMap<String, Follow>>,
    /// The files the generate calls still running will write.
    writing: Arc<Mutex<Vec<PathBuf>>>,
}

/// The calling turn's side of one call.
struct Calling<'a> {
    cwd: &'a Path,
    session_id: &'a str,
    cancel: &'a CancellationToken,
    background: Option<&'a CallBackground>,
    answer_by: Option<std::time::Instant>,
}

/// A call's reply body and, when it told how a background call ended, that task's completion (`toolMeta`).
struct Answer {
    body: Value,
    completes: Option<Value>,
}

impl From<Value> for Answer {
    fn from(body: Value) -> Self {
        Self { body, completes: None }
    }
}

/// The completion of background task `task` as the result that tells it carries it: the task is then not announced again.
fn completion_of(task: &str, status: &str) -> Value {
    json!({ "code": "task-completion", "executionId": task, "status": status })
}

/// A generate call as a `status` or `cancel` of its job finds it.
struct Follow {
    session: String,
    background: CallBackground,
    target: Option<PathBuf>,
    /// The call's reply body and whether it failed, once it ended.
    reply: watch::Receiver<Option<(Value, bool)>>,
}

/// The reply body of a call's outcome, and whether the call failed.
fn body_of(action: &str, outcome: &Done<Value>) -> (Value, bool) {
    match outcome {
        Ok(value) => (value.clone(), false),
        Err(failure) => {
            let mut body = Map::new();
            body.insert("ok".into(), json!(false));
            body.insert("action".into(), json!(action));
            body.insert("error".into(), json!(failure.message));
            if let Some(code) = failure.code.as_ref().filter(|c| !c.is_empty()) {
                body.insert("code".into(), json!(code));
            }
            body.extend(failure.extra.clone());
            (Value::Object(body), true)
        }
    }
}

/// The tool wrapper may drop the waiting future as soon as cancellation fires: the job is then canceled before the drop
/// returns, as nothing waits for it afterwards.
struct WaitingJob<'a> {
    graph: &'a dyn MediaGraph,
    id: &'a str,
    cancel: &'a CancellationToken,
    closing: &'a (dyn Fn() -> bool + Send + Sync),
}

impl Drop for WaitingJob<'_> {
    fn drop(&mut self) {
        if self.cancel.is_cancelled() && !(self.closing)() {
            self.graph.cancel_now(self.id);
        }
    }
}

/// A `status` or `cancel` about to tell how a background call ends, whose task then does not announce it; taken back when
/// dropped before it told.
struct Telling<'a>(&'a CallBackground);

impl<'a> Telling<'a> {
    fn of(call: &'a CallBackground) -> Self {
        call.set_told(true);
        Self(call)
    }

    fn told(self) {
        std::mem::forget(self);
    }
}

impl Drop for Telling<'_> {
    fn drop(&mut self) {
        self.0.set_told(false);
    }
}

/// The files a generate call will write, held in the service's table while the call runs.
struct Writes {
    writing: Arc<Mutex<Vec<PathBuf>>>,
    targets: Vec<PathBuf>,
}

impl Drop for Writes {
    fn drop(&mut self) {
        let mut writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        for target in &self.targets {
            if let Some(at) = writing.iter().position(|held| held == target) {
                writing.swap_remove(at);
            }
        }
    }
}

/// Whether two targets may be one file: a target without an extension takes its result's.
fn may_be_one_file(a: &Path, b: &Path) -> bool {
    let name = |path: &Path| {
        let path = mixdog_workspace::pathguard::lexical(path).to_string_lossy().into_owned();
        if cfg!(any(windows, target_os = "macos")) { path.to_lowercase() } else { path }
    };
    let (a, b) = (name(a), name(b));
    let (a_ext, b_ext) = (extname(&a).len(), extname(&b).len());
    a == b || ((a_ext == 0) != (b_ext == 0) && a[..a.len() - a_ext] == b[..b.len() - b_ext])
}

impl MediaToolService {
    pub fn new(graph: Arc<dyn MediaGraph>, io: DurabilityIo, source_type: Arc<dyn Fn(&str) -> String + Send + Sync>) -> Self {
        let now: Arc<dyn Fn() -> i64 + Send + Sync> =
            Arc::new(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64));
        Self {
            graph,
            io,
            source_type,
            can_ask: Arc::new(|_| Box::pin(async { true })),
            attended: Arc::new(|_| Box::pin(async { true })),
            now,
            poll: Duration::from_millis(750),
            closing: Arc::new(|| false),
            follows: Mutex::default(),
            writing: Arc::default(),
        }
    }

    /// Sets how the service checks whether the process is shutting down.
    pub fn with_closing(mut self, closing: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.closing = Arc::new(closing);
        self
    }

    /// Sets how the service checks whether a user is behind the calling session's work.
    pub fn with_attended<F, Fut>(mut self, attended: F) -> Self
    where
        F: Fn(&str) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = bool> + Send + 'static,
    {
        self.attended = Arc::new(move |session_id| Box::pin(attended(session_id)));
        self
    }

    /// Sets how the service checks whether the calling session can ask a user to choose a default.
    pub fn with_can_ask<F, Fut>(mut self, can_ask: F) -> Self
    where
        F: Fn(&str) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = bool> + Send + 'static,
    {
        self.can_ask = Arc::new(move |session_id| Box::pin(can_ask(session_id)));
        self
    }

    /// A wall clock for the times a reply reports and a polling interval of the caller's (the tests'); the wait itself
    /// runs on the runtime's clock.
    pub fn with_timing(mut self, now: Arc<dyn Fn() -> i64 + Send + Sync>, poll: Duration) -> Self {
        self.now = now;
        self.poll = poll;
        self
    }

    /// `executeMediaTool(args, { cwd, signal, sessionId, sourceType })`: the reply envelope
    /// (`{ content: [{ type: 'text', text }], isError? }`) as a value.
    pub async fn execute(&self, args: &Value, cwd: &Path, session_id: &str, cancel: &CancellationToken) -> Value {
        let (body, failed, _) = self.answered(args, &Calling { cwd, session_id, cancel, background: None, answer_by: None }).await;
        reply(&body, failed)
    }

    /// The reply body, whether the call failed, and the background task whose end it told.
    async fn answered(&self, args: &Value, call: &Calling<'_>) -> (Value, bool, Option<Value>) {
        let empty = json!({});
        let args = if args.is_object() { args } else { &empty };
        let action = clean(args.get("action")).to_lowercase();
        let (outcome, completes) = match self.run(&action, args, call).await {
            Ok(answer) => (Ok(answer.body), answer.completes),
            Err(failure) => (Err(failure), None),
        };
        let (body, failed) = body_of(&action, &outcome);
        (body, failed, completes)
    }

    async fn run(&self, action: &str, args: &Value, call: &Calling<'_>) -> Done<Answer> {
        if !MEDIA_ACTIONS.contains(&action) {
            return Err(ToolFailure::new(format!("Unsupported media action \"{action}\"; use {}", MEDIA_ACTIONS.join(", "))));
        }
        match action {
            "list" => {
                let lanes = self.graph.lanes(None).await.map_err(ToolFailure::new)?;
                let kind = clean(args.get("kind"));
                let lane = clean(args.get("lane"));
                let model = clean(args.get("model"));
                let (start, count) = page_window(number_arg(args, "limit"), number_arg(args, "offset"));
                let voices = VoicePage { include: args.get("voices") == Some(&Value::Bool(true)), start, count };
                let wants_default = !kind.is_empty() && lane.is_empty() && model.is_empty();
                let pin = if wants_default { self.graph.pin(&kind).await } else { None };
                let remembered = if wants_default && pin.is_none() { self.graph.remembered(&kind).await } else { None };
                let listed = list_media_catalog(&lanes, &kind, &lane, &model, pin.as_ref(), remembered.as_ref(), voices)?;
                let mut out = Map::new();
                out.insert("ok".into(), json!(true));
                out.extend(listed.as_object().cloned().unwrap_or_default());
                Ok(Value::Object(out).into())
            }
            "generate" => self.generate(args, call).await.map(Answer::from),
            "price" => self.price(args, call.cwd, call.session_id).await.map(Answer::from),
            "status" => self.status(args, call).await,
            "cancel" => self.cancel(args, call.session_id).await,
            "jobs" => Ok(self.jobs(args).into()),
            "dreamina" => self.dreamina().await.map(Answer::from),
            _ => self.gallery(action, args).await.map(Answer::from),
        }
    }

    fn now(&self) -> i64 {
        (self.now)()
    }

    /// Follows the job until it ends or the call's wait, `bound` long, is over at `give_up_at` (`None`: a call that goes on in
    /// the background).
    async fn wait_for_job(&self, started: Value, give_up_at: Option<Instant>, bound: Duration, cancel: &CancellationToken) -> Done<WaitOutcome> {
        let mut job = started;
        let job_id = text(&job, "id");
        let waiting = WaitingJob { graph: self.graph.as_ref(), id: &job_id, cancel, closing: self.closing.as_ref() };
        while job.get("status").and_then(Value::as_str).is_some_and(|s| matches!(s, "running" | "queued")) {
            if cancel.is_cancelled() {
                if (self.closing)() {
                    return Err(ToolFailure::new("Mixdog is closing; the job's result is collected into the gallery"));
                }
                let reply = self.graph.cancel(&job_id).await;
                std::mem::forget(waiting);
                return Err(ToolFailure::new(match reply["error"].as_str() {
                    Some(error) => format!("the call was canceled, but the job was not: {error}"),
                    None => "generation canceled".to_owned(),
                }));
            }
            if give_up_at.is_some_and(|at| Instant::now() >= at) {
                drop(waiting);
                return Ok(WaitOutcome::TimedOut { job, timeout_s: bound.as_secs() });
            }
            let next = Instant::now() + self.poll;
            mixdog_rt::time::sleep_until(give_up_at.map_or(next, |at| at.min(next))).await;
            job = match self.graph.get(&job_id) {
                Some(job) => job,
                None if give_up_at.is_none() => self.left_the_table(job).await,
                None => job,
            };
        }
        drop(waiting);
        Ok(WaitOutcome::Finished(job))
    }

    /// A job last seen running that is no longer in the table: it ended and stayed there its time while the PC slept. What it
    /// saved says how.
    async fn left_the_table(&self, mut job: Value) -> Value {
        let made: Vec<Value> = self.graph.job_assets(&text(&job, "id")).await.iter().map(|asset| json!(text(asset, "id"))).collect();
        if made.is_empty() {
            job["status"] = json!("failed");
            job["error"] = json!("the job ended without a saved result");
        } else {
            job["status"] = json!("done");
            job["assetIds"] = Value::Array(made);
        }
        job
    }

    /// Everything of a generate call up to its job's start: the job as the start names it, or the reply that ends the call.
    async fn begin(&self, kind: &str, args: &Value, cwd: &Path, session_id: &str) -> Done<Begun> {
        let inputs = Inputs::of(args)?;
        let prompt = self.prompt_of(args, &inputs).await;
        if prompt.is_empty() {
            return Err(ToolFailure::new("generate requires prompt: the subject, the treatment, the mood, the framing, and what must not appear"));
        }
        // Without a path the result stays in the Studio gallery, as a Studio run's does.
        let requested_path = clean(args.get("path"));
        let target = (!requested_path.is_empty()).then(|| full_path(&requested_path, cwd));
        let overwrite = args.get("overwrite") == Some(&Value::Bool(true));
        let can_ask = (self.can_ask)(session_id).await;
        let request = match self.request(kind, &prompt, args, &inputs, cwd).await? {
            RequestOutcome::Ready(request) => request,
            RequestOutcome::NeedsDefault { choices, edit } => return self.needs_default_reply(kind, choices, edit.as_deref(), can_ask).map(Begun::Reply),
        };
        // Several results are written as name-1, name-2, …: each must be free before a paid run starts.
        let count = request.options.get("count").map_or(1, |count| to_number(count) as usize);
        let targets: Vec<PathBuf> = match &target {
            Some(target) if count > 1 => (1..=count).map(|index| numbered(target, index)).collect(),
            target => target.iter().cloned().collect(),
        };
        let writes = self.reserve(targets.clone(), overwrite)?;
        if target.as_ref().is_some_and(|target| !overwrite && !extname(&target.to_string_lossy()).is_empty()) {
            let taken = on_lane(self.io, move || targets.into_iter().find(|path| path_exists(path))).await.map_err(|e| ToolFailure::new(e.to_string()))?;
            if let Some(path) = taken {
                return Err(ToolFailure::new(format!("target \"{}\" already exists; choose a different path or pass overwrite:true", path.display()))
                    .with_code("MEDIA_TARGET_EXISTS"));
            }
        }
        let Request { mut input, lane, model, lane_source, options, references, clips } = request;
        input.insert("sessionId".into(), json!(session_id));
        input.insert("sourceType".into(), json!((self.source_type)(session_id)));
        input.insert("recordLastUsed".into(), json!((self.attended)(session_id).await));
        let job = self.graph.start(&Value::Object(input)).await.map_err(super::edits::for_agent)?;
        // What runs is what the start names: an edit may run on the model that makes it, with that edit's options.
        let lane_id = Some(text(&job, "lane")).filter(|named| !named.is_empty()).unwrap_or(lane);
        let model_id = Some(text(&job, "model")).filter(|named| !named.is_empty()).unwrap_or(model);
        let options = job.get("options").filter(|named| named.is_object()).cloned().unwrap_or(options);
        let mut base = Map::new();
        for (key, value) in [
            ("lane", json!(lane_id)),
            ("model", json!(model_id)),
            ("laneSource", json!(lane_source)),
            ("options", options),
            ("referenceCount", json!(references)),
        ] {
            base.insert(key.into(), value);
        }
        if clips > 0 {
            base.insert("clipCount".into(), json!(clips));
        }
        Ok(Begun::Started(Box::new(Started { job, prompt, requested_path, target, overwrite, lane_id, model_id, base, _writes: writes })))
    }

    /// Holds `targets` for a call until it ends; refused when a running call will write one of them, unless this one may
    /// overwrite it.
    fn reserve(&self, targets: Vec<PathBuf>, overwrite: bool) -> Done<Writes> {
        let mut writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        if !overwrite && let Some(path) = targets.iter().find(|target| writing.iter().any(|held| may_be_one_file(held, target))) {
            return Err(ToolFailure::new(format!(
                "a generation still running will write target \"{}\"; choose a different path or pass overwrite:true",
                path.display()
            ))
            .with_code("MEDIA_TARGET_EXISTS"));
        }
        writing.extend(targets.iter().cloned());
        Ok(Writes { writing: self.writing.clone(), targets })
    }

    async fn generate(&self, args: &Value, call: &Calling<'_>) -> Done<Value> {
        let kind = kind_of(args, "generate")?;
        // One bound from the call's start on the runtime's clock, its job's start within it: a song or a long reading is
        // composed in one call of up to ten minutes, as long as a video can take. Copying a finished result to its path
        // follows the bound, not within it: a copy cut short would leave a partial file at the path.
        let bound = Duration::from_secs(if kind == "image" { 180 } else { 900 });
        let give_up_at = Instant::now() + bound;
        let begun = match mixdog_rt::time::timeout_at(give_up_at, self.begin(&kind, args, call.cwd, call.session_id)).await {
            Ok(begun) => begun?,
            Err(_) => {
                return Err(
                    ToolFailure::new(format!("the generation did not start within {}s, so nothing was started", bound.as_secs())).with_code("MEDIA_TIMEOUT")
                );
            }
        };
        let started = match begun {
            Begun::Reply(reply) => return Ok(reply),
            Begun::Started(started) => *started,
        };
        let at_once = args.get("wait") == Some(&Value::Bool(false));
        let Some(background) = call.background else {
            if at_once {
                let mut out = started.under_way(&started.job, self.now());
                out.insert("nextAction".into(), json!(next_action("Poll", &text(&started.job, "id"), &started.requested_path)));
                return Ok(Value::Object(out));
            }
            return self.result_of(started, Some(give_up_at), bound, call).await;
        };
        background.describe(Value::Object(started.under_way(&started.job, self.now())).to_string());
        let ended = self.follow(&started, call.session_id, background);
        let wait_until = if at_once {
            background.go_on(BackgroundAsk::AtOnce);
            None
        } else {
            Some(call.answer_by.map_or(give_up_at, |by| give_up_at.min(Instant::from_std(by))))
        };
        let outcome = self.result_of(started, wait_until, bound, call).await;
        ended.send_replace(Some(body_of("generate", &outcome)));
        outcome
    }

    /// Remembers the call that generates its job until the job has left the table; what it returns takes the call's reply.
    fn follow(&self, started: &Started, session_id: &str, background: &CallBackground) -> watch::Sender<Option<(Value, bool)>> {
        let (ended, reply) = watch::channel(None);
        let follow = Follow { session: session_id.to_owned(), background: background.clone(), target: started.target.clone(), reply };
        let mut follows = self.follows.lock().unwrap_or_else(PoisonError::into_inner);
        follows.retain(|id, _| self.graph.get(id).is_some());
        follows.insert(text(&started.job, "id"), follow);
        ended
    }

    /// The background task that generates job `id` for the session, with what its call was given and its reply to come.
    fn background_call(&self, id: &str, session_id: &str) -> Option<BackgroundCall> {
        let follows = self.follows.lock().unwrap_or_else(PoisonError::into_inner);
        let follow = follows.get(id).filter(|follow| follow.session == session_id)?;
        let task = follow.background.task_id()?.to_owned();
        Some(BackgroundCall { background: follow.background.clone(), task, target: follow.target.clone(), reply: follow.reply.clone() })
    }

    /// The started job's result, written to the call's path. A call that may go on in the background does so once its wait is
    /// over; any other answers then with its job.
    async fn result_of(&self, started: Started, mut wait_until: Option<Instant>, bound: Duration, call: &Calling<'_>) -> Done<Value> {
        let mut running = started.job.clone();
        let job = loop {
            let (waiting, timeout_s) = match self.wait_for_job(running, wait_until, bound, call.cancel).await? {
                WaitOutcome::Finished(job) => break job,
                WaitOutcome::TimedOut { job, timeout_s } => (job, timeout_s),
            };
            let mut out = started.under_way(&waiting, self.now());
            if let Some(background) = call.background {
                background.describe(Value::Object(out).to_string());
                background.go_on(BackgroundAsk::WaitOver);
                (running, wait_until) = (waiting, None);
                continue;
            }
            let poll = next_action("poll", &text(&started.job, "id"), &started.requested_path);
            let behind = match (waiting["waitReason"].as_str(), waiting["waitUntil"].as_str(), waiting["waitingBehind"].as_array()) {
                (Some(reason), Some(until), _) => format!(" until {until} ({reason})"),
                (Some(reason), None, _) => format!(" ({reason})"),
                (None, _, Some(held)) => format!(" behind {} job(s) holding the lane's slots (waitingBehind)", held.len()),
                _ => String::new(),
            };
            out.insert("nextAction".into(), json!(format!("Still {}{behind} after {timeout_s}s; {poll}", text(&waiting, "status"))));
            return Ok(Value::Object(out));
        };
        let Started { job: first, prompt, target, overwrite, lane_id, model_id, base, .. } = started;
        let job_id = text(&first, "id");
        let kind = job.get("kind").or_else(|| first.get("kind")).cloned().unwrap_or_default();
        let assets = saved_assets(&job);
        if job.get("status").and_then(Value::as_str) != Some("done") || assets.is_empty() {
            let why = if truthy(job.get("error")) { text(&job, "error") } else { text(&job, "status") };
            let mut failure = ToolFailure::new(format!("generation failed on {lane_id}/{model_id}: {why}")).with("kind", kind).with("job", json!(job_id));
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
        let copied = match &target {
            Some(target) => copy_assets(self.graph.as_ref(), &assets, target, overwrite, self.io)
                .await
                .map_err(|err| err.with("job", json!(job_id)).with("assetId", json!(assets[0])))?,
            None => Vec::new(),
        };
        let elapsed = job_view(&job, self.now()).shift_remove("elapsedMs").unwrap_or(json!(0));
        let mut out = Map::new();
        out.insert("ok".into(), json!(true));
        out.insert("status".into(), json!("done"));
        out.insert("kind".into(), kind);
        written(&mut out, &copied);
        out.extend(base);
        if let Some(revised) = job.get("revisedPrompt").and_then(Value::as_str).map(js_trim).filter(|r| !r.is_empty() && *r != prompt.as_str()) {
            out.insert("revisedPrompt".into(), json!(revised));
        }
        if let Some(warning) = job.get("warning").and_then(Value::as_str).map(js_trim).filter(|w| !w.is_empty()) {
            out.insert("warning".into(), json!(warning));
        }
        out.insert("assetId".into(), json!(assets[0]));
        if assets.len() > 1 {
            out.insert("assetIds".into(), json!(assets));
        }
        // A rework of several sources or languages says which result came of which; what made nothing is in warning.
        if is_rework(&lane_id, &model_id) {
            let mut results = Vec::new();
            for id in &assets {
                if let Some(asset) = self.graph.asset_for(id).await.filter(|asset| asset.get("sourceIndex").is_some()) {
                    let mut result = json!({ "assetId": id, "sourceIndex": asset["sourceIndex"] });
                    if let Some(language) = asset.get("language").filter(|language| !language.is_null()) {
                        result["language"] = language.clone();
                    }
                    results.push(result);
                }
            }
            if !results.is_empty() {
                out.insert("results".into(), Value::Array(results));
            }
        }
        out.insert("elapsedMs".into(), elapsed);
        Ok(Value::Object(out))
    }

    /// Returned when neither a Settings pin nor a last-used generator exists and multiple signed-in
    /// generators could run the request.
    fn needs_default_reply(&self, kind: &str, choices: Vec<Value>, edit: Option<&str>, can_ask: bool) -> Done<Value> {
        let subject = match edit {
            Some(name) => format!("image generator that supports the \"{name}\" edit"),
            None => format!("{kind} generator"),
        };
        if can_ask {
            return Err(ToolFailure::new(format!(
                "No default {subject} is set yet. Ask the user which generator from `lanes` to use (ask_user takes 2-4 options; when more than four are listed, offer up to four or ask in plain text); then call again with the chosen `lane` and `model`."
            ))
            .with_code("MEDIA_DEFAULT_NOT_SET")
            .with("kind", json!(kind))
            .with("lanes", Value::Array(choices)));
        }
        Err(ToolFailure::new(format!(
            "No default {subject} is set, and no user is available to choose one in this run. Set a default in Settings › Media generation; if you are running as a delegated agent, report this back instead of choosing a generator."
        ))
        .with_code("MEDIA_DEFAULT_NOT_SET"))
    }

    /// `price`: what the generate these arguments name would spend, quoted without starting it.
    async fn price(&self, args: &Value, cwd: &Path, session_id: &str) -> Done<Value> {
        if truthy(args.get("edit")) {
            return Err(ToolFailure::new("price quotes a generation; an edit names no price before it runs"));
        }
        let kind = kind_of(args, "price")?;
        let inputs = Inputs::of(args)?;
        let prompt = self.prompt_of(args, &inputs).await;
        let request = match self.request(&kind, &prompt, args, &inputs, cwd).await? {
            RequestOutcome::Ready(request) => request,
            RequestOutcome::NeedsDefault { choices, edit } => {
                let can_ask = (self.can_ask)(session_id).await;
                return self.needs_default_reply(&kind, choices, edit.as_deref(), can_ask);
            }
        };
        let quote = self.graph.price(&Value::Object(request.input)).await?;
        let mut out = Map::new();
        for (key, value) in [
            ("ok", json!(true)),
            ("lane", json!(request.lane)),
            ("model", json!(request.model)),
            ("laneSource", json!(request.lane_source)),
            ("options", request.options),
            ("credits", quote.get("credits").cloned().unwrap_or(Value::Null)),
        ] {
            out.insert(key.into(), value);
        }
        if let Some(translation) = quote.get("translation").filter(|translation| !translation.is_null()) {
            out.insert("translation".into(), translation.clone());
        }
        Ok(Value::Object(out))
    }

    async fn lanes_for_entry(&self, entry: &Value) -> Done<(Vec<Value>, Option<String>)> {
        let account = Some(text(entry, "account")).filter(|a| !a.is_empty());
        let lane = text(entry, "lane");
        let account_provider = if account.is_some() { self.graph.account_provider(&lane) } else { String::new() };
        let scoped = account.as_deref().filter(|_| !account_provider.is_empty());
        let lanes = match scoped {
            Some(account) => self.graph.lanes(Some((&account_provider, account))).await,
            None => self.graph.lanes(None).await,
        }
        .map_err(ToolFailure::new)?;
        Ok((lanes, scoped.map(str::to_owned)))
    }

    /// The lane and model a request runs on, and why that lane.
    async fn route(&self, kind: &str, requested_lane: &str, requested_model: &str) -> Done<RouteOutcome> {
        let (kind, requested_lane, requested_model) = (kind.to_owned(), requested_lane.to_owned(), requested_model.to_owned());
        let (lanes, lane_idx, lane_source, model_id, active_account) = if !requested_lane.is_empty() {
            let lanes = self.graph.lanes(None).await.map_err(ToolFailure::new)?;
            let lane = pick_lane(&lanes, &kind, &requested_lane)?;
            let idx = lanes.iter().position(|l| std::ptr::eq(l, lane)).unwrap();
            let model_id = if !requested_model.is_empty() { requested_model } else { text(&lane[kind.as_str()], "defaultModel") };
            (lanes, idx, "requested", model_id, None)
        } else if !requested_model.is_empty() {
            // Model-only call: prefer the pinned lane when it lists the model, else the last-used lane,
            // else the unique signed-in non-Dreamina lane listing it.
            let mut chosen = None;
            let mut cached_unscoped: Option<Vec<Value>> = None;
            if let Some(pin) = self.graph.pin(&kind).await.filter(|p| truthy(p.get("lane"))) {
                let pin_lane = text(&pin, "lane");
                let (pin_lanes, scoped_pin) = self.lanes_for_entry(&pin).await?;
                if scoped_pin.is_none() {
                    cached_unscoped = Some(pin_lanes.clone());
                }
                if let Some(idx) = signed_in_lane_listing(&pin_lanes, &kind, &pin_lane, &requested_model) {
                    chosen = Some((pin_lanes, idx, "pinned", requested_model.clone(), scoped_pin));
                }
            }
            if chosen.is_none()
                && let Some(rem) = self.graph.remembered(&kind).await.filter(|r| truthy(r.get("lane")))
            {
                let rem_lane = text(&rem, "lane");
                let rem_account = Some(text(&rem, "account")).filter(|a| !a.is_empty());
                let rem_provider = if rem_account.is_some() { self.graph.account_provider(&rem_lane) } else { String::new() };
                let (rem_lanes, scoped_rem) = if let Some(account) = rem_account.as_deref().filter(|_| !rem_provider.is_empty()) {
                    (self.graph.lanes(Some((&rem_provider, account))).await.map_err(ToolFailure::new)?, Some(account.to_owned()))
                } else {
                    let l = match cached_unscoped.clone() {
                        Some(l) => l,
                        None => {
                            let l = self.graph.lanes(None).await.map_err(ToolFailure::new)?;
                            cached_unscoped = Some(l.clone());
                            l
                        }
                    };
                    (l, None)
                };
                if let Some(idx) = signed_in_lane_listing(&rem_lanes, &kind, &rem_lane, &requested_model) {
                    chosen = Some((rem_lanes, idx, "remembered", requested_model.clone(), scoped_rem));
                }
            }
            if let Some(found) = chosen {
                found
            } else {
                let lanes = match cached_unscoped {
                    Some(l) => l,
                    None => self.graph.lanes(None).await.map_err(ToolFailure::new)?,
                };
                let available_lanes: Vec<usize> = lanes
                    .iter()
                    .enumerate()
                    .filter(|(_, l)| truthy(l.get("authenticated")) && includes_kind(l, &kind) && l.get("id").and_then(Value::as_str) != Some(DREAMINA_LANE))
                    .map(|(i, _)| i)
                    .collect();
                if available_lanes.is_empty() {
                    return Err(no_signed_in_lane_error(&lanes, &kind));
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
            // Bare generate: Settings pin (never falls back), else last-used (never falls back when
            // signed out or catalog failed), else sole signed-in lane, else ask / fail closed.
            if let Some(pin) = self.graph.pin(&kind).await.filter(|p| truthy(p.get("lane"))) {
                let (lanes, scoped_pin) = self.lanes_for_entry(&pin).await?;
                let (idx, model_id) = resolve_configured_lane(&lanes, &kind, &text(&pin, "lane"), &text(&pin, "model"), ConfiguredOrigin::Pin)?;
                (lanes, idx, "pinned", model_id, scoped_pin)
            } else if let Some(rem) = self.graph.remembered(&kind).await.filter(|r| truthy(r.get("lane"))) {
                let (lanes, scoped_rem) = self.lanes_for_entry(&rem).await?;
                // With no generator of this kind signed in at all, that is what to say, not which one ran last.
                let any_usable = lanes.iter().any(|l| (truthy(l.get("authenticated")) && includes_kind(l, &kind)) || truthy(l.get("catalogError")));
                if !any_usable {
                    return Err(no_signed_in_lane_error(&lanes, &kind));
                }
                let (idx, model_id) = resolve_configured_lane(&lanes, &kind, &text(&rem, "lane"), &text(&rem, "model"), ConfiguredOrigin::Remembered)?;
                (lanes, idx, "remembered", model_id, scoped_rem)
            } else {
                let lanes = self.graph.lanes(None).await.map_err(ToolFailure::new)?;
                let choices = available_lanes_for_choice(&lanes, &kind);
                match choices.len() {
                    0 => return Err(no_signed_in_lane_error(&lanes, &kind)),
                    1 => {
                        let (idx, model_id) = sole_lane_for_kind(&lanes, &kind).expect("one signed-in lane");
                        (lanes, idx, "only", model_id, None)
                    }
                    _ => return Ok(RouteOutcome::NeedsDefault { choices, edit: None }),
                }
            }
        };
        Ok(RouteOutcome::Resolved(Route { lanes, index: lane_idx, source: lane_source, model: model_id, account: active_account }))
    }

    /// The engine an edit runs on when the call names none: the Settings pin, else the last-used
    /// generator, when its model makes the edit; else the sole edit-capable lane, else ask / fail closed.
    async fn edit_route(&self, edit: &str) -> Done<RouteOutcome> {
        let configured = match self.graph.pin("image").await.filter(|p| truthy(p.get("lane"))) {
            Some(pin) => Some((pin, ConfiguredOrigin::Pin, "pinned")),
            None => self.graph.remembered("image").await.filter(|r| truthy(r.get("lane"))).map(|rem| (rem, ConfiguredOrigin::Remembered, "remembered")),
        };
        if let Some((entry, origin, source)) = configured {
            let (lanes, account) = self.lanes_for_entry(&entry).await?;
            let (index, model) = resolve_configured_lane(&lanes, "image", &text(&entry, "lane"), &text(&entry, "model"), origin)?;
            if makes_edit(&lanes[index], &model, edit) {
                return Ok(RouteOutcome::Resolved(Route { lanes, index, source, model, account }));
            }
            let unscoped = if account.is_some() { self.graph.lanes(None).await.map_err(ToolFailure::new)? } else { lanes.clone() };
            let capable = edit_capable_lanes(&unscoped, edit);
            return match capable.as_slice() {
                // No signed-in model makes it: the start says the configured model does not.
                [] => Ok(RouteOutcome::Resolved(Route { lanes, index, source, model, account })),
                [(idx, c_model)] => Ok(RouteOutcome::Resolved(Route { lanes: unscoped, index: *idx, source: "only", model: c_model.clone(), account: None })),
                _ => Ok(RouteOutcome::NeedsDefault { choices: edit_lanes_for_choice(&unscoped, &capable), edit: Some(edit.to_owned()) }),
            };
        }
        let lanes = self.graph.lanes(None).await.map_err(ToolFailure::new)?;
        if !lanes.iter().any(|l| truthy(l.get("authenticated")) && includes_kind(l, "image")) {
            return Err(no_signed_in_lane_error(&lanes, "image"));
        }
        let capable = edit_capable_lanes(&lanes, edit);
        match capable.as_slice() {
            [] => Err(ToolFailure::new(format!("No signed-in image generator supports the \"{edit}\" edit."))),
            [(index, model)] => Ok(RouteOutcome::Resolved(Route { lanes, index: *index, source: "only", model: model.clone(), account: None })),
            _ => Ok(RouteOutcome::NeedsDefault { choices: edit_lanes_for_choice(&lanes, &capable), edit: Some(edit.to_owned()) }),
        }
    }

    /// The start request a generate or a price makes: the lane and model chosen, the options checked against the
    /// model's controls, the pictures and clips read in, the edit, and the board.
    async fn request(&self, kind: &str, prompt: &str, args: &Value, inputs: &Inputs, cwd: &Path) -> Done<RequestOutcome> {
        let (lane_arg, model_arg) = (clean(args.get("lane")), clean(args.get("model")));
        let settings = settings_of(args)?;
        let edit = args.get("edit").filter(|edit| !edit.is_null());
        let route = match edit.filter(|edit| edit.is_object()) {
            Some(edit) if lane_arg.is_empty() && model_arg.is_empty() => self.edit_route(&clean(edit.get("id"))).await?,
            _ => self.route(kind, &lane_arg, &model_arg).await?,
        };
        let route = match route {
            RouteOutcome::Resolved(route) => route,
            RouteOutcome::NeedsDefault { choices, edit } => return Ok(RequestOutcome::NeedsDefault { choices, edit }),
        };
        let lane = &route.lanes[route.index];
        let lane_id = text(lane, "id");
        let counts = if edit.is_some() { Counts::default() } else { self.counts(inputs).await? };
        let (options, room) = if edit.is_some() {
            // An edit carries its own settings and works on its one gallery picture, as Studio sends it.
            if settings.as_object().is_some_and(|settings| !settings.is_empty()) {
                return Err(ToolFailure::new("an edit takes its settings inside edit; omit options"));
            }
            if !inputs.references.is_empty() || !inputs.clips.is_empty() {
                return Err(ToolFailure::new("an edit works on its one gallery picture; omit references and clips"));
            }
            (json!({}), NO_ROOM)
        } else if is_rework(&lane_id, &route.model) {
            // A rework takes its pictures as references and its videos as clips.
            (rework_options(&route.model, &settings)?, rework_room(lane, kind, &route.model))
        } else {
            let Some(model) = model_controls(lane, kind, &route.model) else {
                let available: Vec<Value> = models_of(lane, kind).iter().map(|entry| entry["id"].clone()).collect();
                return Err(
                    ToolFailure::new(format!("model \"{}\" is not available on {lane_id} for {kind}", route.model)).with("available", Value::Array(available))
                );
            };
            let controls = model.get("controls").cloned().unwrap_or(Value::Null);
            build_options(kind, &route.model, &controls, &settings, counts)?
        };
        check_room(room, counts)?;
        let references = self.read_references(&inputs.references, cwd).await?;
        let clips = self.read_clips(&inputs.clips, cwd).await?;
        let edit = self.read_edit(args.get("edit"), cwd).await?;
        let board = self.board_of(args).await?;
        let mut input = Map::new();
        for (key, value) in [
            ("lane", json!(lane_id)),
            ("kind", json!(kind)),
            ("model", json!(route.model)),
            ("prompt", json!(prompt)),
            ("options", options.clone()),
            ("references", json!(references)),
        ] {
            input.insert(key.into(), value);
        }
        if !clips.is_empty() {
            input.insert("mediaReferences".into(), json!(clips));
        }
        if let Some(edit) = edit {
            input.insert("edit".into(), edit);
        }
        if !board.is_empty() {
            input.insert("boardId".into(), json!(board));
        }
        if let Some(account) = route.account {
            input.insert("account".into(), json!(account));
        }
        Ok(RequestOutcome::Ready(Request {
            input,
            lane: lane_id,
            model: route.model,
            lane_source: route.source,
            options,
            references: references.len(),
            clips: clips.len(),
        }))
    }

    async fn status(&self, args: &Value, call: &Calling<'_>) -> Done<Answer> {
        let id = clean(args.get("job"));
        let asset_arg = clean(args.get("assetId"));
        if id.is_empty() && asset_arg.is_empty() {
            return Err(ToolFailure::new("status requires job or assetId"));
        }
        let mut view = Map::new();
        let saved = |asset: &Value| Some(text(asset, "id")).filter(|id| !id.is_empty()).into_iter().collect::<Vec<_>>();
        let (is_done, assets) = if !id.is_empty() {
            if let Some(job) = self.graph.get(&id) {
                view.insert("ok".into(), json!(job.get("status").and_then(Value::as_str) != Some("failed")));
                view.extend(job_view(&job, self.now()));
                (job.get("status").and_then(Value::as_str) == Some("done"), saved_assets(&job))
            } else {
                // An expired job is found by what it saved: every result of a batch, in order.
                let made = self.graph.job_assets(&id).await;
                let found = if made.is_empty() { self.graph.asset_for(&id).await.into_iter().collect() } else { made };
                let Some(first) = found.first() else {
                    return Err(ToolFailure::new(format!("job \"{id}\" is not known (finished jobs expire after 10 minutes unless saved as an asset)")));
                };
                view.insert("ok".into(), json!(true));
                view.extend(asset_view(first, &id));
                if !view.contains_key("warning")
                    && let Some(warning) = found.iter().filter_map(|asset| asset.get("warning").and_then(Value::as_str).map(js_trim)).find(|w| !w.is_empty())
                {
                    view.insert("warning".into(), json!(warning));
                }
                let made: Vec<String> = found.iter().flat_map(saved).collect();
                if made.len() > 1 {
                    view.insert("assetIds".into(), json!(made));
                }
                (true, made)
            }
        } else if let Some(asset) = self.graph.asset_for(&asset_arg).await {
            view.insert("ok".into(), json!(true));
            view.extend(asset_view(&asset, ""));
            (true, saved(&asset))
        } else {
            return Err(ToolFailure::new(format!("asset \"{asset_arg}\" is not known")));
        };
        let path = clean(args.get("path"));
        let target = (!path.is_empty()).then(|| full_path(&path, call.cwd));
        let ended = !matches!(view.get("status").and_then(Value::as_str), Some("running" | "queued"));
        let mut copies = is_done && !assets.is_empty() && target.is_some();
        let mut completes = None;
        // The job's own call went on in the background and announces its end: a status that finds the job ended answers with
        // that call's reply, its file written, and is the announcement.
        if ended && let Some(BackgroundCall { background, task, target: given, mut reply }) = self.background_call(&id, call.session_id) {
            let telling = Telling::of(&background);
            let reply = reply.wait_for(Option::is_some).await.ok().and_then(|reply| reply.clone());
            if let Some((body, failed)) = reply {
                telling.told();
                copies = copies && (failed || given != target);
                if !(copies && failed) {
                    view.extend(body.as_object().cloned().unwrap_or_default());
                    view.shift_remove("action");
                }
                completes = Some(completion_of(&task, if failed { "failed" } else { "completed" }));
            }
        }
        if let Some(target) = target.filter(|_| copies) {
            let overwrite = args.get("overwrite") == Some(&Value::Bool(true));
            let copied = copy_assets(self.graph.as_ref(), &assets, &target, overwrite, self.io).await?;
            written(&mut view, &copied);
        }
        Ok(Answer { body: Value::Object(view), completes })
    }

    async fn cancel(&self, args: &Value, session_id: &str) -> Done<Answer> {
        let id = clean(args.get("job"));
        if id.is_empty() {
            return Err(ToolFailure::new("cancel requires job"));
        }
        // The cancel answers `{ id, canceled }` even for an unknown id, so the job itself is
        // looked up for both the existence check and the view.
        let Some(before) = self.graph.get(&id) else {
            return Err(ToolFailure::new(format!("job \"{id}\" is not known")));
        };
        // A call that waits for the job in the background ends with a cancel that stops it: this answer is its completion.
        let runs = matches!(before.get("status").and_then(Value::as_str), Some("running" | "queued"));
        let waits = self.background_call(&id, session_id).filter(|_| runs);
        let telling = waits.as_ref().map(|waits| Telling::of(&waits.background));
        let cancel_reply = self.graph.cancel(&id).await;
        let job = self.graph.get(&id).unwrap_or_else(|| before.clone());
        let submitted = dreamina_already_submitted(&before, &cancel_reply, &job);
        let canceled = cancel_reply["canceled"] == json!(true);
        let completes = waits.as_ref().zip(telling).filter(|_| canceled || submitted).map(|(waits, telling)| {
            telling.told();
            completion_of(&waits.task, "cancelled")
        });
        let mut out = Map::new();
        if submitted {
            out.insert("ok".into(), json!(false));
            out.extend(job_view(&job, self.now()));
            out.insert("canceled".into(), json!(false));
            out.insert("alreadySubmitted".into(), json!(true));
            out.insert("code".into(), json!(dreamina::MEDIA_ALREADY_SUBMITTED));
            out.insert(
                "error".into(),
                json!(
                    "Dreamina already submitted this run; it was not canceled, keeps running on Dreamina, and is still charged. Canceling stopped only Mixdog's waiting in this session: the next start of Mixdog collects the result, and until then it stays on your Dreamina canvas."
                ),
            );
            return Ok(Answer { body: Value::Object(out), completes });
        }
        let failed = cancel_reply["error"].as_str();
        out.insert("ok".into(), json!(failed.is_none()));
        out.extend(job_view(&job, self.now()));
        out.insert("canceled".into(), json!(canceled));
        if let Some(error) = failed {
            out.insert("cancelError".into(), json!(format!("The job was not canceled; its status above stands: {error}")));
        }
        Ok(Answer { body: Value::Object(out), completes })
    }

    /// The prompt, else the title Studio gives an edit or a rework: its source's prompt, else the edit's name. A video
    /// edit's prompt is what to change, which only the call can say.
    async fn prompt_of(&self, args: &Value, inputs: &Inputs) -> String {
        let prompt = clean(args.get("prompt"));
        if !prompt.is_empty() {
            return prompt;
        }
        let model = clean(args.get("model"));
        let (source, name) = match args.get("edit").filter(|edit| edit.is_object()) {
            Some(edit) => (clean(edit.get("assetId")), clean(edit.get("id"))),
            None if is_rework(&clean(args.get("lane")), &model) && model != dreamina::EDIT_VIDEO_EDIT => {
                (inputs.first_asset().unwrap_or_default().to_owned(), model)
            }
            None => return prompt,
        };
        let asset = if source.is_empty() { None } else { self.graph.asset_for(&source).await };
        asset.map(|asset| js_trim(&text(&asset, "prompt")).to_owned()).filter(|title| !title.is_empty()).unwrap_or(name)
    }

    /// The bytes and file name of a picture, clip or mask: a file under `cwd`, or a gallery asset's original; at most `most` bytes.
    async fn source_bytes(&self, source: &Source, cwd: &Path, most: usize, what: &str) -> Done<(Vec<u8>, String)> {
        let (file, shown) = match source {
            Source::File(path) => (full_path(path, cwd), path.as_str()),
            Source::Asset(id) => match self.graph.original_path(id).await {
                Some(path) => (path, id.as_str()),
                None => return Err(ToolFailure::new(format!("{what} asset \"{id}\" is not in the studio"))),
            },
        };
        let read = file.clone();
        // Node's `fs` on Windows reports the namespaced path, i.e. `path.resolve`d: `\` separators.
        let reported = mixdog_workspace::pathguard::lexical(&file);
        let bytes = io_in_lane(self.io, move |lane| read_file(lane, &read, most))
            .await
            .map_err(|e| io_tool_failure(&FsFailure { error: e, step: FsStep::Open(reported) }))?;
        if bytes.len() > most {
            return Err(ToolFailure::new(format!("{what} \"{shown}\" exceeds {} MB", most / 1024 / 1024)));
        }
        let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        Ok((bytes, name))
    }

    /// The name and bytes of each reference image (`readReferences`).
    async fn read_references(&self, sources: &[Source], cwd: &Path) -> Done<Vec<Value>> {
        let mut references = Vec::with_capacity(sources.len());
        for source in sources {
            let (bytes, name) = self.source_bytes(source, cwd, MAX_REFERENCE_BYTES, "reference").await?;
            // Admission inspects bytes, not extensions; the name identifies any refusal.
            references.push(json!({ "base64": base64::engine::general_purpose::STANDARD.encode(&bytes), "name": name }));
        }
        Ok(references)
    }

    /// The pictures, videos and audio clips `inputs` names, each clip known by its file's type or its gallery kind.
    async fn counts(&self, inputs: &Inputs) -> Done<Counts> {
        let mut counts = Counts { pictures: inputs.references.len(), ..Counts::default() };
        for source in &inputs.clips {
            let video = match source {
                Source::File(path) => clip_type(path)?.starts_with("video/"),
                Source::Asset(id) => match self.graph.asset_for(id).await.map(|asset| text(&asset, "kind")).as_deref() {
                    Some("video") => true,
                    Some("audio") => false,
                    Some(_) => return Err(ToolFailure::new(format!("clip asset \"{id}\" is a picture; pass it in references"))),
                    None => return Err(ToolFailure::new(format!("clip asset \"{id}\" is not in the studio"))),
                },
            };
            if video {
                counts.videos += 1;
            } else {
                counts.audios += 1;
            }
        }
        Ok(counts)
    }

    /// The clips as `mediaReferences`: a gallery clip by its id, a file whole with the type its extension names.
    async fn read_clips(&self, sources: &[Source], cwd: &Path) -> Done<Vec<Value>> {
        let mut clips = Vec::with_capacity(sources.len());
        for source in sources {
            let clip = match source {
                Source::Asset(id) => json!({ "assetId": id }),
                Source::File(path) => {
                    let mime = clip_type(path)?;
                    let (bytes, name) = self.source_bytes(source, cwd, MAX_GENERATED_MEDIA_BYTES, "clip").await?;
                    json!({ "base64": base64::engine::general_purpose::STANDARD.encode(&bytes), "mime": mime, "name": name })
                }
            };
            clips.push(clip);
        }
        Ok(clips)
    }

    /// `edit` as a start takes it, the area's mask read in from its file.
    async fn read_edit(&self, edit: Option<&Value>, cwd: &Path) -> Done<Option<Value>> {
        let Some(edit) = edit.filter(|edit| !edit.is_null()) else { return Ok(None) };
        let Some(fields) = edit.as_object() else {
            return Err(ToolFailure::new("edit must be an object: { id, assetId, resolution?, ratio?, instruction?, mask? }"));
        };
        let mut fields = fields.clone();
        let mask = clean(fields.get("mask"));
        if !mask.is_empty() {
            let (bytes, _) = self.source_bytes(&Source::File(mask), cwd, MAX_REFERENCE_BYTES, "mask").await?;
            fields.insert("mask".into(), json!(base64::engine::general_purpose::STANDARD.encode(&bytes)));
        }
        Ok(Some(Value::Object(fields)))
    }

    /// The board a generation lands on: one the gallery has, or none.
    async fn board_of(&self, args: &Value) -> Done<String> {
        let board = clean(args.get("boardId"));
        if board.is_empty() {
            return Ok(board);
        }
        let mut offset = 0usize;
        loop {
            let page = self
                .graph
                .gallery(GalleryCall::Boards { limit: Some(MAX_PAGE_LIMIT as f64), offset: (offset > 0).then_some(offset as f64) })
                .await
                .map_err(ToolFailure::new)?;
            let rows = page["boards"].as_array().map_or(&[][..], Vec::as_slice);
            if rows.iter().any(|row| row["id"].as_str() == Some(board.as_str())) {
                return Ok(board);
            }
            let total = page["total"].as_u64().map(|n| n as usize).unwrap_or(rows.len());
            offset += rows.len();
            if rows.is_empty() || rows.len() < MAX_PAGE_LIMIT || offset >= total {
                return Err(ToolFailure::new(format!("board \"{board}\" is not known; boards lists them")));
            }
        }
    }

    /// `jobs`: Studio's job table, the latest first, paged like `assets`, each job as `status` shows it with its prompt shortened.
    fn jobs(&self, args: &Value) -> Value {
        let now = self.now();
        let all = self.graph.jobs();
        let (start, count) = page_window(number_arg(args, "limit"), number_arg(args, "offset"));
        let jobs: Vec<Value> = all
            .iter()
            .skip(start)
            .take(count)
            .map(|job| {
                let mut row = job_view(job, now);
                row.insert("prompt".into(), json!(preview(&text(job, "prompt"))));
                Value::Object(row)
            })
            .collect();
        json!({ "ok": true, "total": all.len(), "jobs": jobs })
    }

    /// `dreamina`: the connection as Studio's connector settings show it, but the sign-in flow, which is the user's.
    async fn dreamina(&self) -> Done<Value> {
        let Some(status) = self.graph.dreamina().await else {
            return Err(ToolFailure::new("Dreamina is not available on this host."));
        };
        let mut out = Map::new();
        out.insert("ok".into(), json!(true));
        for key in [
            "installed",
            "version",
            "signedIn",
            "connected",
            "needsReconnect",
            "account",
            "space",
            "chosenSpace",
            "spaceMismatch",
            "teams",
            "recovering",
            "recoveryError",
            "accountError",
            "creditLimit",
            "error",
            "update",
        ] {
            if let Some(value) = status.get(key) {
                out.insert(key.into(), value.clone());
            }
        }
        Ok(Value::Object(out))
    }

    /// The gallery actions: a page of it, a deletion, and its boards.
    async fn gallery(&self, action: &str, args: &Value) -> Done<Value> {
        let board = clean(args.get("boardId"));
        let call = match action {
            "assets" => {
                let kind = clean(args.get("kind"));
                if !kind.is_empty() && !MEDIA_KINDS.contains(&kind.as_str()) {
                    return Err(ToolFailure::new(format!("kind must be one of {}", MEDIA_KINDS.join(", "))));
                }
                GalleryCall::Assets {
                    kind: Some(kind).filter(|kind| !kind.is_empty()),
                    board,
                    limit: number_arg(args, "limit"),
                    offset: number_arg(args, "offset"),
                }
            }
            "delete_assets" => GalleryCall::Delete(ids_of(args, action)?),
            "boards" => GalleryCall::Boards { limit: number_arg(args, "limit"), offset: number_arg(args, "offset") },
            "create_board" => GalleryCall::CreateBoard(clean(args.get("name"))),
            "rename_board" | "delete_board" if board.is_empty() => return Err(ToolFailure::new(format!("{action} requires boardId"))),
            "set_board" if args.get("boardId").is_none_or(Value::is_null) => {
                return Err(ToolFailure::new("set_board requires boardId: the board, or \"\" to take the assets off theirs"));
            }
            "rename_board" => GalleryCall::RenameBoard { id: board, name: clean(args.get("name")) },
            "delete_board" => GalleryCall::DeleteBoard(board),
            _ => GalleryCall::SetBoard { ids: ids_of(args, action)?, board: Some(board).filter(|board| !board.is_empty()) },
        };
        let answer = self.graph.gallery(call).await.map_err(ToolFailure::new)?;
        let mut out = Map::new();
        out.insert("ok".into(), json!(true));
        match action {
            "assets" => {
                out.insert("total".into(), answer["total"].clone());
                out.insert("assets".into(), answer["assets"].as_array().map_or_else(Vec::new, |assets| assets.iter().map(asset_row).collect()).into());
            }
            "delete_assets" => {
                out.insert("deleted".into(), answer["ids"].clone());
            }
            "boards" => {
                out.insert("total".into(), answer["total"].clone());
                out.insert("boards".into(), answer["boards"].clone());
            }
            "create_board" | "rename_board" => {
                out.insert("board".into(), answer);
            }
            "delete_board" => {
                out.insert("boardId".into(), answer["id"].clone());
                out.insert("removed".into(), answer["removed"].clone());
            }
            _ => {
                out.insert("moved".into(), answer["ids"].clone());
                out.insert("boardId".into(), answer["boardId"].clone());
            }
        }
        Ok(Value::Object(out))
    }
}

/// The place of `lane_id` in `lanes` when it is signed in, generates `kind` and lists `model`.
fn signed_in_lane_listing(lanes: &[Value], kind: &str, lane_id: &str, model: &str) -> Option<usize> {
    lanes.iter().position(|l| {
        truthy(l.get("authenticated"))
            && includes_kind(l, kind)
            && l.get("id").and_then(Value::as_str) == Some(lane_id)
            && model_controls(l, kind, model).is_some()
    })
}

fn dreamina_already_submitted(before: &Value, cancel_reply: &Value, after: &Value) -> bool {
    let has_code = |v: &Value, key: &str| v.get(key).and_then(Value::as_str) == Some(dreamina::MEDIA_ALREADY_SUBMITTED);
    if has_code(before, "errorCode")
        || has_code(after, "errorCode")
        || has_code(cancel_reply, "code")
        || has_code(cancel_reply, "errorCode")
        || truthy(cancel_reply.get("alreadySubmitted"))
    {
        return true;
    }
    let is_dreamina = before.get("lane").and_then(Value::as_str) == Some(DREAMINA_LANE) || after.get("lane").and_then(Value::as_str) == Some(DREAMINA_LANE);
    if !is_dreamina || before.get("status").and_then(Value::as_str) != Some("running") {
        return false;
    }
    // Dreamina raises progress above 0 only once it crosses into the non-cancelable submission step (0.05/0.1).
    truthy(before.get("submitted")) || truthy(after.get("submitted")) || to_number(before.get("progress").unwrap_or(&Value::Null)) > 0.0
}

/// The lane and model a request runs on: the lane catalog read, the lane's place in it, why that lane, and the
/// pinned account it runs under.
struct Route {
    lanes: Vec<Value>,
    index: usize,
    source: &'static str,
    model: String,
    account: Option<String>,
}

/// A start request as a generate or a price makes it, and what the reply reports of it.
struct Request {
    input: Map<String, Value>,
    lane: String,
    model: String,
    lane_source: &'static str,
    options: Value,
    references: usize,
    clips: usize,
}

enum WaitOutcome {
    Finished(Value),
    TimedOut { job: Value, timeout_s: u64 },
}

/// How a generate call's start ended: a reply that ends the call, or its job.
enum Begun {
    Reply(Value),
    Started(Box<Started>),
}

/// A generate call's job as its start named it, with what its reply carries.
struct Started {
    job: Value,
    prompt: String,
    requested_path: String,
    target: Option<PathBuf>,
    overwrite: bool,
    lane_id: String,
    model_id: String,
    base: Map<String, Value>,
    _writes: Writes,
}

impl Started {
    /// What the call answers while its job, now `job`, runs.
    fn under_way(&self, job: &Value, now: i64) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert("ok".into(), json!(true));
        out.extend(job_view(job, now));
        out.extend(self.base.clone());
        out
    }
}

/// A generate call that went on in the background.
struct BackgroundCall {
    background: CallBackground,
    task: String,
    target: Option<PathBuf>,
    reply: watch::Receiver<Option<(Value, bool)>>,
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
        Ok(self.answer(call, &CallOptions::default()).await?.parts)
    }

    async fn answer(&self, call: ServiceCall<'_>, options: &CallOptions) -> Result<ToolOutput, PortError> {
        let calling = Calling {
            cwd: call.cwd.as_path(),
            session_id: call.thread.as_str(),
            cancel: call.cancel,
            background: options.background.as_ref(),
            answer_by: options.answer_by,
        };
        let (body, failed, completes) = self.answered(call.args, &calling).await;
        Ok(ToolOutput { parts: envelope_to_parts(&reply(&body, failed))?, meta: completes, ..ToolOutput::default() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_options_takes_the_chatgpt_size_it_lists_and_refuses_an_aspect_it_does_not() {
        let controls = json!({ "size": ["auto", "1536x1024"], "quality": ["auto", "low", "medium", "high"], "background": ["auto", "transparent", "opaque"] });
        let none = Counts::default();
        let (opts, _) =
            build_options("image", "gpt-image-2", &controls, &json!({ "size": "1536x1024", "quality": "high", "background": "transparent" }), none).unwrap();
        assert_eq!(opts, json!({ "size": "1536x1024", "quality": "high", "background": "transparent" }));
        assert_eq!(
            build_options("image", "gpt-image-2", &controls, &json!({ "background": "auto" }), none).unwrap().0,
            json!({}),
            "auto is the lane's own background"
        );
        assert!(build_options("image", "gpt-image-2", &controls, &json!({ "aspectRatio": "16:9" }), none).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_job_answers_status_alike_before_and_after_it_is_swept() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use super::super::jobs::{GeneratedMedia, GenerationRequest, MediaGenerator, ResolvedMedia};
        use super::super::store::Marks;
        /// Answers hours after its slot time whatever it is told: the paid run charged through its job's gate first, the
        /// other without asking for a charge.
        #[derive(Default)]
        struct Late {
            asked: AtomicUsize,
            answered: AtomicUsize,
        }
        #[async_trait]
        impl MediaGenerator for Late {
            async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
                Ok(ResolvedMedia { kind: kind.into(), lane: lane.into(), model: model.into(), max_references: 0, request_model: None, controls: json!({}) })
            }
            async fn generate(&self, request: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
                self.asked.fetch_add(1, Ordering::SeqCst);
                let paid = request.prompt == "paid";
                if paid && !dreamina::try_mark_submitted_for_test(request.options[dreamina::JOB_ID_OPTION].as_str().unwrap_or_default()) {
                    return Err(MediaFailure::new("canceled", "MEDIA_CANCELED"));
                }
                let after = Duration::from_secs(3 * 3600);
                mixdog_rt::time::sleep(after).await;
                self.answered.fetch_add(1, Ordering::SeqCst);
                Ok(GeneratedMedia::single(b"png".to_vec(), "image/png", None, None, None))
            }
            async fn lanes(&self) -> Value {
                json!([])
            }
        }
        async fn status(service: &MediaToolService, cwd: &Path, job: &str, path: &str) -> Value {
            let envelope = service.execute(&json!({ "action": "status", "job": job, "path": path }), cwd, "s", &CancellationToken::new()).await;
            serde_json::from_str(envelope["content"][0]["text"].as_str().unwrap()).unwrap()
        }
        let wrote = |body: &Value| body["output"].as_str().is_some_and(|output| Path::new(output).exists());

        let dir = tempfile::tempdir().unwrap();
        let io = mixdog_rt::testing::tokens().durability_io;
        let base = Instant::now();
        let wall: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(move || 1_800_000_000_000 + base.elapsed().as_millis() as i64);
        let store = Arc::new(MediaStore::with_marks(dir.path(), io, Marks { now: wall.clone(), ..Marks::default() }));
        let lane = Arc::new(Late::default());
        let jobs = MediaJobs::new(store.clone(), lane.clone(), Some(4));
        let start = |prompt: &str| json!({ "lane": DREAMINA_LANE, "kind": "image", "model": "m", "prompt": prompt });
        let paid = text(&jobs.start(&start("paid")).await.unwrap(), "id");
        let unpaid = text(&jobs.start(&start("unpaid")).await.unwrap(), "id");
        while lane.answered.load(Ordering::SeqCst) < 2 || jobs.get(&paid).is_some_and(|job| job["status"] == "running") {
            mixdog_rt::time::sleep(Duration::from_secs(1)).await;
        }
        assert_eq!(lane.asked.load(Ordering::SeqCst), 2);
        let graph = Arc::new(StudioGraph { jobs: jobs.clone(), store, accounts: None, dreamina: None });
        let service = MediaToolService::new(graph, io, Arc::new(|_| String::new())).with_timing(wall, Duration::from_secs(1));
        let cwd = dir.path().join("project");
        let before = [status(&service, &cwd, &paid, "paid-before.png").await, status(&service, &cwd, &unpaid, "unpaid-before.png").await];
        mixdog_rt::time::sleep(Duration::from_secs(11 * 60)).await;
        jobs.list();
        assert!(jobs.get(&paid).is_none() && jobs.get(&unpaid).is_none(), "both are swept");
        let after = [status(&service, &cwd, &paid, "paid-after.png").await, status(&service, &cwd, &unpaid, "unpaid-after.png").await];
        for body in before.iter().chain(&after) {
            assert!(body["ok"] == true && body["status"] == "done" && wrote(body), "a late result is the job's: {body}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_generate_call_returns_while_its_job_still_waits_for_a_slot() {
        use super::super::jobs::{GeneratedMedia, GenerationRequest, MediaGenerator, ResolvedMedia};
        /// Answers only once told to stop.
        struct Endless;
        #[async_trait]
        impl MediaGenerator for Endless {
            async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
                Ok(ResolvedMedia { kind: kind.into(), lane: lane.into(), model: model.into(), max_references: 0, request_model: None, controls: json!({}) })
            }
            async fn generate(&self, request: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
                request.cancel.cancelled().await;
                Err(MediaFailure::new("stopped", "MEDIA_CANCELED"))
            }
            async fn lanes(&self) -> Value {
                json!([])
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let jobs = MediaJobs::new(store.clone(), Arc::new(Endless), Some(1));
        let request = json!({ "lane": "gemini", "kind": "image", "model": "m", "prompt": "draw" });
        let first = jobs.start(&request).await.unwrap();
        let second = jobs.start(&request).await.unwrap();
        assert_eq!(second["status"], "queued");
        let graph = Arc::new(StudioGraph { jobs, store, accounts: None, dreamina: None });
        let base = mixdog_rt::time::Instant::now();
        let service = MediaToolService::new(graph, mixdog_rt::testing::tokens().durability_io, Arc::new(|_| String::new()))
            .with_timing(Arc::new(move || base.elapsed().as_millis() as i64), Duration::from_secs(1));
        let bound = Duration::from_secs(180);
        let waited =
            mixdog_rt::time::timeout(Duration::from_secs(3600), service.wait_for_job(second, Some(Instant::now() + bound), bound, &CancellationToken::new()))
                .await;
        let Ok(Ok(WaitOutcome::TimedOut { job, timeout_s })) = waited else { panic!("the call must return while its job waits for a slot") };
        assert_eq!(timeout_s, 180);
        assert_eq!((job["status"].as_str(), job["waitingFor"].as_str(), job["queuedAhead"].as_u64()), (Some("queued"), Some("laneSlot"), Some(0)));
        assert_eq!(job["waitingBehind"], json!([first["id"]]), "it names the job holding the lane's slot");
    }

    #[tokio::test(start_paused = true)]
    async fn a_dropped_canceled_call_has_canceled_its_held_job_when_the_drop_returns() {
        use super::super::jobs::{GeneratedMedia, GenerationRequest, MediaGenerator, ResolvedMedia};
        /// Refuses every send for a limit that clears within the job's hold.
        struct Refusing;
        #[async_trait]
        impl MediaGenerator for Refusing {
            async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
                Ok(ResolvedMedia { kind: kind.into(), lane: lane.into(), model: model.into(), max_references: 0, request_model: None, controls: json!({}) })
            }
            async fn generate(&self, _: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
                let mut failure = MediaFailure::new("refused by the provider", "MEDIA_RATE_LIMITED");
                failure.wait = Some(super::super::upstream::ProviderWait::For(Duration::from_secs(60)));
                Err(failure)
            }
            async fn lanes(&self) -> Value {
                json!([])
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let jobs = MediaJobs::new(store.clone(), Arc::new(Refusing), Some(4));
        let id = text(&jobs.start(&json!({ "lane": "gemini", "kind": "image", "model": "m", "prompt": "draw" })).await.unwrap(), "id");
        let record = super::super::hold::held_path(store.renditions_dir().parent().unwrap(), &id);
        while !record.exists() {
            mixdog_rt::time::sleep(Duration::from_millis(10)).await;
        }
        let graph = StudioGraph { jobs: jobs.clone(), store, accounts: None, dreamina: None };
        let stop = CancellationToken::new();
        stop.cancel();
        drop(WaitingJob { graph: &graph, id: &id, cancel: &stop, closing: &|| false });
        assert!(!record.exists(), "a restart after the drop finds no record to send the job from");
    }

    #[test]
    fn a_held_job_says_what_it_waits_for_and_until_when() {
        let job =
            json!({ "id": "j", "status": "queued", "waitingFor": "providerLimit", "waitUntil": "2026-12-11T02:01:00.000Z", "waitReason": "rate limited" });
        let view = job_view(&job, 0);
        assert_eq!((&view["waitingFor"], &view["waitUntil"], &view["waitReason"]), (&job["waitingFor"], &job["waitUntil"], &job["waitReason"]));
    }
}
