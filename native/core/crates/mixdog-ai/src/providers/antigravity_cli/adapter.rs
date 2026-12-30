//! [`ProviderAdapter`], [`ModelListing`], and [`CachedModelInfo`] implementation
//! for the native Antigravity CLI (`acp-antigravity`) provider.
#![allow(clippy::result_large_err, reason = "ProviderError is the contract's error type")]

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::RwLock;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::domain::keepalive::KeepaliveSchedule;
use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::media_input::MediaWire;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ErrorResponse;
use mixdog_core_api::domain::provider::Exposure;
use mixdog_core_api::domain::provider::ListedRoster;
use mixdog_core_api::domain::provider::ModelListing;
use mixdog_core_api::domain::provider::ModelRecord;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ModelStream;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::ReasoningOption;
use mixdog_core_api::domain::provider::RosterIdentity;
use mixdog_core_api::domain::provider::SendStages;
use mixdog_core_api::domain::provider::StreamEvent;
use mixdog_core_api::domain::provider::WireCodec;
use mixdog_core_api::domain::provider::WireDecoder;
use mixdog_core_api::domain::provider::WireRequest;
use mixdog_core_api::domain::retry::RetryPolicy;
use mixdog_image_egress::route::WireBranch;
use mixdog_protocol::ProviderId;
use mixdog_rt::TaskClass;
use mixdog_rt::time::Instant;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;
use tokio::sync::mpsc;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::catalog::CachedModelInfo;
use crate::catalog::ListingLookup;
use crate::catalog::guess_context_window;
use crate::catalog::restate_row;
use crate::catalog::stored_row;
use crate::oauth::CredentialFile;
use crate::oauth::CredentialIo;
use crate::providers::media_part::holds_media;
use crate::transport::HttpSend;

use super::acp_wire::AcpClient;
use super::acp_wire::AcpIncoming;
use super::acp_wire::AcpLaunchConfig;
use super::acp_wire::AcpRpcError;
use super::acp_wire::AcpSessionError;
use super::acp_wire::AgentDefConfig;
use super::acp_wire::AgyModelInfo;
use super::acp_wire::AgySessionConfig;
use super::acp_wire::EFFORT_TIERS;
use super::acp_wire::ParsedSessionConfig;
use super::acp_wire::apply_context_window_cap;
use super::acp_wire::classify_acp_error;
use super::acp_wire::effort_preference;
use super::acp_wire::initialize_media_wire;
use super::acp_wire::is_disabled_model_entry;
#[cfg(test)]
use super::acp_wire::is_disabled_model_id;
use super::acp_wire::is_excluded_model_id;
#[cfg(test)]
use super::acp_wire::is_own_orchestration_model;
use super::acp_wire::keeps_program_default;
#[cfg(test)]
use super::acp_wire::parse_session_config_detailed;
use super::acp_wire::strip_effort_suffix;
use super::acp_wire::write_agent_definition_on_lane;
use super::binary::BIN_ENV_OVERRIDE;
use super::binary::agy_base_env;
use super::binary::agy_bin_dir;
use super::binary::is_valid_version;
use super::binary::resolve_agy_binary_with_version_on_lane;
use super::credentials::AntigravityCliGrant;
use super::credentials::PROVIDER_ID;
use super::credentials::account_namespace_key;
use super::credentials::load_grant;
use super::credentials::sanitize_diagnostic;
use super::ephemeral::TempDirGuard;
use super::host::AgyHostPool;
use super::host::AgyHostTimers;
use super::host::LiveAgyTransport;
use super::host::PreparedAccount;
use super::host::STARTUP_TIMEOUT;
use super::host::StepParams;

/// Domain model specification alias used by [`agy_model_info_to_spec`].
pub type ModelSpec = ModelRecord;

/// Base prefix for per-account atomic model metadata cache files under `<data_dir>`.
pub const MODEL_CACHE_FILENAME: &str = "acp-antigravity-models.json";

const MODEL_CACHE_VERSION: u64 = 2;

const PROBE_AGENT_NAME: &str = "mixdog-probe";
const PROBE_AGENT_DESCRIPTION: &str = "Mixdog model catalog probe";

/// How long the program has to say what it takes. `agy acp` 1.6.4 answers `initialize` in 1.1 s when its file runs for the first
/// time and in 0.15 s after that (Windows, SSD); a slower disk or a virus scan has the rest.
const MEDIA_ANSWER_TIMEOUT: Duration = Duration::from_secs(10);

/// What a program answered, or is being asked, about the audio and video it takes; a failure with the time it came.
type MediaAnswer = watch::Receiver<Option<Result<MediaWire, (Instant, ProviderError)>>>;

fn read_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

fn write_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

fn safe_cache_account_key(account_key: &str) -> String {
    let trimmed = account_key.trim();
    if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
        trimmed.to_owned()
    } else {
        Sha256::digest(trimmed.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
    }
}

fn account_model_cache_path(data_dir: &Path, account_key: &str) -> PathBuf {
    let safe = safe_cache_account_key(account_key);
    data_dir.join(format!("acp-antigravity-models-{safe}.json"))
}

#[derive(Default)]
struct HydratedModelCache {
    rows: Vec<Arc<Value>>,
    active_model: Option<String>,
    default_models: Vec<String>,
}

struct CacheDiskSnapshot {
    rows: Vec<Arc<Value>>,
    active_model: Option<String>,
    default_models: Vec<String>,
}

fn is_gpt_oss_model(model_id: &str) -> bool {
    model_id.trim().to_ascii_lowercase().starts_with("gpt-oss")
}

fn default_supports_images(model_id: &str) -> bool {
    !is_gpt_oss_model(model_id)
}

fn is_legacy_clamped_window(model_id: &str, window: u64) -> bool {
    let lower = model_id.trim().to_ascii_lowercase();
    (is_gpt_oss_model(model_id) && window == 128_000) || ((lower.starts_with("gemini-") || lower.starts_with("claude-")) && window == 256_000)
}

fn repair_legacy_cached_row(row: &Value) -> Value {
    let Some(mut obj) = row.as_object().cloned() else {
        return row.clone();
    };
    let Some(id) = row.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
        return Value::Object(obj);
    };
    if let Some(fallback) = guess_context_window(id, PROVIDER_ID) {
        let current = obj.get("contextWindow").and_then(Value::as_u64).filter(|&n| n > 0);
        if current.is_none_or(|w| is_legacy_clamped_window(id, w)) {
            obj.insert("contextWindow".to_owned(), Value::from(fallback));
        }
        if obj.get("maxContextWindow").and_then(Value::as_u64).is_some_and(|w| is_legacy_clamped_window(id, w)) {
            obj.insert("maxContextWindow".to_owned(), Value::from(fallback));
        }
    }
    Value::Object(obj)
}

async fn read_model_cache_on_lane(data_dir: &Path, account_key: &str, io: CredentialIo) -> HydratedModelCache {
    let target = account_model_cache_path(data_dir, account_key);
    let expected_key = account_key.to_owned();
    let raw = match io
        .read_job(move |lane| match mixdog_fsio::read_to_string(lane, &target) {
            Ok(s) => Ok(Some(s)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        })
        .await
    {
        Ok(Some(raw)) => raw,
        _ => return HydratedModelCache::default(),
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
        return HydratedModelCache::default();
    };
    if parsed.get("accountKey").and_then(Value::as_str) != Some(expected_key.as_str()) {
        return HydratedModelCache::default();
    }
    let Some(entries) = parsed.get("models").and_then(Value::as_array) else {
        return HydratedModelCache::default();
    };
    let version = parsed.get("version").and_then(Value::as_u64).unwrap_or(1);
    let mut rows = Vec::new();
    let mut disabled_ids = HashSet::new();
    for entry in entries {
        let Some(id) = entry.as_object().and_then(|o| o.get("id")).and_then(Value::as_str).filter(|s| !s.is_empty()) else {
            continue;
        };
        if is_excluded_model_id(id) || is_disabled_model_entry(entry) {
            disabled_ids.insert(id.to_owned());
            continue;
        }
        let mut row = if version < MODEL_CACHE_VERSION { repair_legacy_cached_row(entry) } else { entry.clone() };
        if is_gpt_oss_model(id)
            && row.get("supportsVision") == Some(&Value::Bool(true))
            && let Some(obj) = row.as_object_mut()
        {
            obj.insert("supportsVision".to_owned(), Value::Bool(false));
        }
        rows.push(Arc::new(row));
    }
    if !disabled_ids.is_empty() {
        rows.retain(|row| row.get("id").and_then(Value::as_str).is_none_or(|id| !disabled_ids.contains(id)));
    }
    let active_model = parsed
        .get("activeModel")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !is_excluded_model_id(s) && !disabled_ids.contains(*s))
        .map(str::to_owned);
    let default_models = parsed
        .get("defaultModels")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !is_excluded_model_id(s) && !disabled_ids.contains(*s))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    HydratedModelCache { rows, active_model, default_models }
}

fn row_matches_runtime_window(row: &Value, window: u64) -> bool {
    row.get("context_window").and_then(Value::as_u64) == Some(window)
        && row.get("contextWindow").and_then(Value::as_u64) == Some(window)
        && row.get("maxContextWindow").and_then(Value::as_u64) == Some(window)
}

fn apply_runtime_window_to_row(row: &Value, window: u64) -> Value {
    let mut obj = row.as_object().cloned().unwrap_or_default();
    obj.insert("context_window".to_owned(), Value::from(window));
    obj.insert("contextWindow".to_owned(), Value::from(window));
    obj.insert("maxContextWindow".to_owned(), Value::from(window));
    Value::Object(obj)
}

fn apply_runtime_window_to_record(record: &mut ModelRecord, window: u64) {
    record.context_window = Some(window);
    record.max_context_window = Some(window);
    restate_row(record, "context_window", Some(Value::from(window)));
    restate_row(record, "contextWindow", Some(Value::from(window)));
    restate_row(record, "maxContextWindow", Some(Value::from(window)));
}

fn apply_runtime_windows_to_cache_items(
    runtime_windows: &mut HashMap<String, u64>,
    explicit_windows: &HashSet<String>,
    records: &mut [ModelRecord],
    rows: &mut [Arc<Value>],
) {
    for id in explicit_windows {
        runtime_windows.remove(id);
    }
    if runtime_windows.is_empty() {
        return;
    }
    for record in records {
        if let Some(&window) = runtime_windows.get(&record.id).filter(|&&n| n > 0) {
            apply_runtime_window_to_record(record, window);
        }
    }
    for row in rows {
        let Some(window) = row.get("id").and_then(Value::as_str).and_then(|id| runtime_windows.get(id).copied()).filter(|&n| n > 0) else {
            continue;
        };
        if !row_matches_runtime_window(row, window) {
            *row = Arc::new(apply_runtime_window_to_row(row, window));
        }
    }
}

fn build_runtime_model_row(
    provider_id: &ProviderId,
    listing: &ListingLookup,
    session_spec: Option<ModelRecord>,
    model_id: &str,
    window: u64,
) -> Option<Arc<Value>> {
    let mut raw = session_spec.unwrap_or_else(|| {
        let mut record = ModelRecord::new(model_id.to_owned());
        record.name = Some(model_id.to_owned());
        record.supports_images = Some(default_supports_images(model_id));
        record
    });
    let no_vision = raw.supports_images == Some(false);
    raw.context_window = Some(window);
    raw.max_context_window = Some(window);
    let mut enriched = listing.enrich_listed(PROVIDER_ID, vec![raw]);
    let mut record = enriched.pop()?;
    if no_vision {
        record.supports_images = Some(false);
        restate_row(&mut record, "supportsVision", Some(Value::Bool(false)));
    }
    apply_runtime_window_to_record(&mut record, window);
    let row = stored_row(provider_id, record);
    (!row.is_null()).then(|| Arc::new(row))
}

fn session_model_record(config: &AgySessionConfig, model_id: &str) -> Option<ModelRecord> {
    if is_excluded_model_id(model_id) {
        return None;
    }
    let info = config.models.iter().find(|info| info.id == model_id)?;
    let mut record = agy_model_info_to_spec(info, &config.thought_levels);
    if config.active_model.as_deref() == Some(info.id.as_str())
        && keeps_program_default(&info.id)
        && let Some(level) = &config.default_thought_level
        && record.reasoning_levels.contains(level)
    {
        record.default_reasoning_level = Some(level.clone());
    }
    Some(record)
}

struct RuntimeWindowReport<'a> {
    model_id: &'a str,
    window: u64,
    default_model_hint: Option<&'a str>,
}

fn record_runtime_window_in_memory(
    cache: &RwLock<AccountModelCache>,
    provider_id: &ProviderId,
    listing: &ListingLookup,
    account_key: &str,
    report: RuntimeWindowReport<'_>,
    make_session_spec: impl FnOnce() -> Option<ModelRecord>,
) -> Option<(u64, CacheDiskSnapshot)> {
    let model_id = report.model_id.trim();
    let window = report.window;
    if window == 0 || model_id.is_empty() || model_id.eq_ignore_ascii_case("default") || is_excluded_model_id(model_id) {
        return None;
    }
    let default_hint = report.default_model_hint.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default") && !is_excluded_model_id(s));

    {
        let mut guard = write_lock(cache);
        if guard.account_key.as_deref() != Some(account_key) {
            return None;
        }
        let mut default_changed = false;
        if let Some(active) = default_hint
            && guard.default_model.as_deref() != Some(active)
        {
            guard.default_model = Some(active.to_owned());
            default_changed = true;
        }
        guard.runtime_windows.insert(model_id.to_owned(), window);
        if let Some(models) = guard.models.as_mut()
            && let Some(record) = models.iter_mut().find(|r| r.id == model_id)
        {
            apply_runtime_window_to_record(record, window);
        }
        if let Some(existing) = guard.rows.iter_mut().find(|row| row.get("id").and_then(Value::as_str) == Some(model_id)) {
            if row_matches_runtime_window(existing, window) && !default_changed {
                return None;
            }
            if !row_matches_runtime_window(existing, window) {
                *existing = Arc::new(apply_runtime_window_to_row(existing, window));
            }
            guard.write_seq = guard.write_seq.wrapping_add(1);
            return Some((guard.write_seq, guard.disk_snapshot()));
        }
    }

    let built = build_runtime_model_row(provider_id, listing, make_session_spec(), model_id, window)?;
    let mut guard = write_lock(cache);
    if guard.account_key.as_deref() != Some(account_key) {
        return None;
    }
    let mut default_changed = false;
    if let Some(active) = default_hint
        && guard.default_model.as_deref() != Some(active)
    {
        guard.default_model = Some(active.to_owned());
        default_changed = true;
    }
    guard.runtime_windows.insert(model_id.to_owned(), window);
    if let Some(models) = guard.models.as_mut()
        && let Some(record) = models.iter_mut().find(|r| r.id == model_id)
    {
        apply_runtime_window_to_record(record, window);
    }
    if let Some(existing) = guard.rows.iter_mut().find(|row| row.get("id").and_then(Value::as_str) == Some(model_id)) {
        if row_matches_runtime_window(existing, window) && !default_changed {
            return None;
        }
        if !row_matches_runtime_window(existing, window) {
            *existing = Arc::new(apply_runtime_window_to_row(existing, window));
        }
    } else {
        guard.rows.push(built);
    }
    guard.write_seq = guard.write_seq.wrapping_add(1);
    Some((guard.write_seq, guard.disk_snapshot()))
}

async fn persist_model_cache_if_current(
    cache: &Arc<RwLock<AccountModelCache>>,
    write_gate: &Arc<Mutex<()>>,
    data_dir: &Path,
    io: &CredentialIo,
    account_key: &str,
    write_seq: u64,
    snapshot: &CacheDiskSnapshot,
) -> Result<bool, String> {
    let data_dir = data_dir.to_path_buf();
    let target = account_model_cache_path(&data_dir, account_key);
    let mut payload = serde_json::Map::new();
    payload.insert("version".to_owned(), Value::from(MODEL_CACHE_VERSION));
    payload.insert("provider".to_owned(), Value::from(PROVIDER_ID));
    payload.insert("accountKey".to_owned(), Value::from(account_key));
    if let Some(active) = snapshot.active_model.as_deref().filter(|s| !s.is_empty()) {
        payload.insert("activeModel".to_owned(), Value::from(active));
    }
    if !snapshot.default_models.is_empty() {
        payload.insert("defaultModels".to_owned(), json!(snapshot.default_models));
    }
    payload.insert("models".to_owned(), Value::Array(snapshot.rows.iter().map(|r| r.as_ref().clone()).collect()));
    let payload = Value::Object(payload);
    let content = serde_json::to_string_pretty(&payload).map_err(|err| format!("serialize model cache failed: {err}"))?;

    let nonce = rand::random::<u64>();
    let tmp_name = format!(".{}.{}.{nonce:016x}.tmp", target.file_name().and_then(|n| n.to_str()).unwrap_or(MODEL_CACHE_FILENAME), std::process::id());
    let tmp = data_dir.join(tmp_name);

    let cache = Arc::clone(cache);
    let write_gate = Arc::clone(write_gate);
    let account_key = account_key.to_owned();
    io.write_required(move |lane| {
        let _gate = write_gate.lock().unwrap_or_else(PoisonError::into_inner);
        {
            let guard = read_lock(&cache);
            if guard.account_key.as_deref() != Some(account_key.as_str()) || guard.write_seq != write_seq {
                return Ok(false);
            }
        }
        if let Ok(existing) = mixdog_fsio::read_to_string(lane, &target)
            && existing == content
        {
            return Ok(true);
        }
        mixdog_fsio::create_dir_all(lane, &data_dir)?;
        if let Err(err) = mixdog_fsio::write(lane, &tmp, content.as_bytes()) {
            let _ = mixdog_fsio::remove_file(lane, &tmp);
            return Err(err);
        }
        if let Err(err) = mixdog_fsio::rename(lane, &tmp, &target) {
            let _ = mixdog_fsio::remove_file(lane, &tmp);
            return Err(err);
        }
        Ok(true)
    })
    .await
    .map_err(|err| format!("write model cache failed: {err}"))
}

pub(crate) fn adapter_retry_policy() -> RetryPolicy {
    let mut policy = RetryPolicy::codex_default();
    for row in [&mut policy.request, &mut policy.midstream, &mut policy.transport, &mut policy.connection] {
        row.schedule.max_retries = 1;
        row.schedule.advice.ceiling = Some(crate::providers::google::policy::GEMINI_RETRY_ADVICE_LIMIT);
        row.by_kind.clear();
    }
    policy.recovery = None;
    policy.honor_should_retry_true = true;
    policy
}

fn default_effort_level(model: &str, efforts: &[String]) -> Option<String> {
    for preferred in effort_preference(model) {
        if let Some(found) = efforts.iter().find(|level| level.eq_ignore_ascii_case(preferred)) {
            return Some(found.clone());
        }
    }
    efforts.first().cloned()
}

/// Converts an [`AgyModelInfo`] advertised by `agy acp` `session/new` into a Mixdog [`ModelSpec`]
/// ([`ModelRecord`]), preserving positive provider-reported context windows and reasoning/effort capabilities.
pub fn agy_model_info_to_spec(info: &AgyModelInfo, thought_levels: &[String]) -> ModelSpec {
    let mut record = ModelRecord::new(info.id.clone());
    let display = info.name.trim();
    if !display.is_empty() {
        record.display_name = Some(display.to_owned());
        record.name = Some(display.to_owned());
    } else {
        record.name = Some(info.id.clone());
    }

    record.context_window = apply_context_window_cap(&info.id, info.context_window);
    record.supports_images = Some(default_supports_images(&info.id));

    let suffixed = strip_effort_suffix(info.id.trim()).is_some();
    let efforts = if info.efforts.is_empty() && !suffixed { thought_levels } else { &info.efforts };

    record.efforts_stated = true;
    record.supports_reasoning = Some(suffixed || !efforts.is_empty());
    if !efforts.is_empty() {
        record.default_reasoning_level = default_effort_level(&info.id, efforts);
        record.reasoning_levels = efforts.to_vec();
        record.picker.reasoning_options = vec![ReasoningOption { kind: "effort".to_owned(), values: efforts.to_vec() }];
    }

    record
}

/// Filters out internal orchestration and confirmed disabled models from an [`AgySessionConfig`]
/// and converts the remaining advertised models into Mixdog [`ModelRecord`]s.
pub fn agy_session_models_to_records(config: &AgySessionConfig) -> Vec<ModelRecord> {
    config
        .models
        .iter()
        .filter(|info| !is_excluded_model_id(&info.id))
        .map(|info| {
            let active = config.active_model.as_ref() == Some(&info.id);
            let levels = if active { config.thought_levels.as_slice() } else { &[] };
            let mut record = agy_model_info_to_spec(info, levels);
            if active
                && keeps_program_default(&info.id)
                && let Some(level) = &config.default_thought_level
                && record.reasoning_levels.contains(level)
            {
                record.default_reasoning_level = Some(level.clone());
            }
            record
        })
        .collect()
}

fn group_effort_variants(config: &AgySessionConfig, rows: Vec<ModelRecord>, listing: &ListingLookup) -> Vec<ModelRecord> {
    let mut result = Vec::new();
    let mut grouped = HashSet::new();
    for row in &rows {
        let Some((base, tier)) = strip_effort_suffix(&row.id) else {
            result.push(row.clone());
            continue;
        };
        if let Some(model) = rows.iter().find(|item| item.id == base) {
            if !model.reasoning_levels.iter().any(|level| level == tier) {
                result.push(row.clone());
            }
            continue;
        }
        if !grouped.insert(base) {
            continue;
        }
        let efforts: Vec<String> =
            EFFORT_TIERS.into_iter().filter(|level| rows.iter().any(|item| strip_effort_suffix(&item.id) == Some((base, *level)))).map(str::to_owned).collect();
        if efforts.len() == 1 {
            result.push(row.clone());
            continue;
        }
        let (concrete, _) = super::acp_wire::resolve_model_and_effort(config, base, None);
        let preferred = rows.iter().find(|r| r.id == concrete).unwrap_or(row);
        let name = preferred.display_name.as_deref().unwrap_or(base);
        let (name, default) = if let Some((_, tier)) = strip_effort_suffix(&preferred.id) {
            let clean = name.rsplit_once(' ').filter(|(_, last)| last.trim_matches(['(', ')']).eq_ignore_ascii_case(tier)).map_or(name, |(name, _)| name);
            (clean, Some(tier.to_owned()))
        } else {
            (name, None)
        };
        let info = AgyModelInfo { id: base.into(), name: name.into(), efforts, context_window: preferred.context_window, is_default: false };
        let mut model = agy_model_info_to_spec(&info, &[]);
        let no_vision = model.supports_images == Some(false);
        model.default_reasoning_level = default;
        let mut enriched = listing.enrich_listed(PROVIDER_ID, vec![model]);
        if no_vision {
            for item in &mut enriched {
                item.supports_images = Some(false);
                restate_row(item, "supportsVision", Some(Value::Bool(false)));
            }
        }
        result.extend(enriched);
    }
    result
}

/// The native CLI renews access in-process. Only a different refresh grant requires a new process.
fn credential_fingerprint(grant: &AntigravityCliGrant) -> String {
    super::reconcile::sha256_hex(grant.refresh_token.as_bytes())
}

fn transient_error(message: impl Into<String>, delivery: DeliveryState) -> ProviderError {
    let mut err = ProviderError::new(ErrorKind::Transient, delivery);
    err.message = message.into();
    err
}

fn invalid_request(message: impl Into<String>) -> ProviderError {
    let mut err = ProviderError::new(ErrorKind::InvalidRequest, DeliveryState::NotSent);
    err.should_retry = Some(false);
    err.message = message.into();
    err
}

fn map_probe_rpc_error(err: AcpRpcError) -> ProviderError {
    match err {
        AcpRpcError::Rpc { code, message, .. } => match classify_acp_error(&message, Some(code)) {
            AcpSessionError::LostSession(msg) => transient_error(sanitize_diagnostic(&msg), DeliveryState::NotSent),
            AcpSessionError::Provider(mut provider_err) => {
                provider_err.delivery = DeliveryState::NotSent;
                provider_err.message = sanitize_diagnostic(&provider_err.message);
                provider_err
            }
        },
        AcpRpcError::Timeout { method, timeout_ms } => {
            let mut err = transient_error(format!("Antigravity CLI {method} timed out after {timeout_ms} ms"), DeliveryState::NotSent);
            err.timed_out = true;
            err
        }
        AcpRpcError::Closed { exit_code, stderr_tail } => {
            let trimmed = stderr_tail.trim();
            if !trimmed.is_empty()
                && let AcpSessionError::Provider(mut err) = classify_acp_error(trimmed, None)
                && err.kind != ErrorKind::Unknown
            {
                err.delivery = DeliveryState::NotSent;
                err.message = sanitize_diagnostic(&err.message);
                return err;
            }
            let sanitized = sanitize_diagnostic(trimmed);
            let detail = if sanitized.is_empty() {
                format!("Antigravity CLI probe exited unexpectedly (code={exit_code:?})")
            } else {
                format!("Antigravity CLI probe exited unexpectedly (code={exit_code:?}): {sanitized}")
            };
            transient_error(detail, DeliveryState::NotSent)
        }
        AcpRpcError::Spawn(msg) => transient_error(format!("failed to spawn Antigravity CLI: {}", sanitize_diagnostic(&msg)), DeliveryState::NotSent),
        AcpRpcError::Write(msg) => transient_error(format!("failed to write to Antigravity CLI: {}", sanitize_diagnostic(&msg)), DeliveryState::NotSent),
        AcpRpcError::Protocol(msg) => transient_error(format!("invalid Antigravity CLI response: {}", sanitize_diagnostic(&msg)), DeliveryState::NotSent),
    }
}

/// Placeholder [`WireDecoder`] for [`AntigravityCliCodec`] (ACP streams bypass HTTP byte decoding).
struct PlaceholderDecoder;

impl WireDecoder for PlaceholderDecoder {
    fn feed(&mut self, _unit: &[u8]) -> Result<Vec<StreamEvent>, ProviderError> {
        Ok(Vec::new())
    }

    fn finish(&mut self) -> Result<Vec<StreamEvent>, ProviderError> {
        Ok(Vec::new())
    }

    fn terminal_seen(&self) -> bool {
        true
    }

    fn exposure(&self) -> Exposure {
        Exposure::default()
    }
}

/// Lightweight [`WireCodec`] declaring [`WireBranch::InlineOnly`] so Mixdog's image egress
/// pipeline passes inline base64 images to the ACP prompt encoder.
struct AntigravityCliCodec;

impl WireCodec for AntigravityCliCodec {
    fn transport(&self) -> TransportKind {
        TransportKind::Http1
    }

    fn image_branch(&self, _request: &ModelRequest) -> WireBranch {
        WireBranch::InlineOnly
    }

    fn encode(&self, _request: &ModelRequest) -> Result<WireRequest, ProviderError> {
        Err(invalid_request("Antigravity CLI uses stdio ACP rather than HTTP wire encoding"))
    }

    fn decoder(&self, _request: &ModelRequest) -> Box<dyn WireDecoder> {
        Box::new(PlaceholderDecoder)
    }

    fn classify(&self, response: &ErrorResponse) -> ProviderError {
        let text = String::from_utf8_lossy(&response.body);
        let detail = if text.trim().is_empty() { format!("Antigravity CLI error (status={:?})", response.status) } else { sanitize_diagnostic(text.trim()) };
        transient_error(detail, DeliveryState::Accepted)
    }
}

/// `agy` passes a refusal of the prompt on in words alone. One of a prompt with audio or video gets the kind and the status it
/// had, by which the file is remembered as refused.
fn state_prompt_refusal(err: &mut ProviderError) {
    const REFUSALS: [&str; 4] = ["invalid prompt: ", "invalid argument", "invalid_argument", "unable to process input"];
    let said = err.message.to_ascii_lowercase();
    if err.kind == ErrorKind::Unknown && err.status.is_none() && REFUSALS.iter().any(|words| said.contains(words)) {
        err.kind = ErrorKind::InvalidRequest;
        err.status = Some(400);
        err.should_retry = Some(false);
    }
}

/// Event stream for one [`AntigravityCliAdapter::attempt`]; dropping it cancels the in-flight step.
struct AntigravityCliStream {
    rx: mpsc::Receiver<Result<StreamEvent, ProviderError>>,
    cancel: CancellationToken,
    delivery: DeliveryState,
    /// Whether the request holds audio or video.
    media: bool,
    began: Instant,
}

/// The CLI repeats a limit or a full server by itself for a little over two minutes before it passes it on.
const CLI_RETRY_LOOP: Duration = Duration::from_secs(120);

impl AntigravityCliStream {
    fn new(rx: mpsc::Receiver<Result<StreamEvent, ProviderError>>, cancel: CancellationToken, media: bool) -> Self {
        Self { rx, cancel, delivery: DeliveryState::NotSent, media, began: Instant::now() }
    }
}

impl Drop for AntigravityCliStream {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[async_trait]
impl ModelStream for AntigravityCliStream {
    async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
        let mut item = self.rx.recv().await?;
        match &mut item {
            Ok(_) => self.delivery = DeliveryState::Accepted,
            Err(err) => {
                self.delivery = err.delivery;
                if self.media {
                    state_prompt_refusal(err);
                }
                if matches!(err.kind, ErrorKind::RateLimited | ErrorKind::Overloaded) && self.began.elapsed() >= CLI_RETRY_LOOP {
                    err.should_retry = Some(false);
                }
            }
        }
        Some(item)
    }

    fn delivery(&self) -> DeliveryState {
        self.delivery
    }

    // Leaf stream: `next` awaits nothing after the host sends its terminal event.
    fn on_wire_left(&mut self, _left: Arc<dyn Fn() + Send + Sync>) {}
}

#[derive(Default)]
struct AccountModelCache {
    account_key: Option<String>,
    account_epoch: u64,
    models: Option<Vec<ModelRecord>>,
    rows: Vec<Arc<Value>>,
    default_model: Option<String>,
    default_variants: Vec<String>,
    runtime_windows: HashMap<String, u64>,
    write_seq: u64,
    disk_hydrated: bool,
}

impl AccountModelCache {
    fn hydrate(&mut self, hydrated: HydratedModelCache) {
        self.disk_hydrated = true;
        if self.default_model.is_none() {
            self.default_model = hydrated.active_model;
        }
        if self.default_variants.is_empty() {
            self.default_variants = hydrated.default_models;
        }
        if self.rows.is_empty() {
            self.rows = hydrated.rows;
            for row in &self.rows {
                if let Some(id) = row.get("id").and_then(Value::as_str)
                    && let Some(window) = row.get("context_window").and_then(Value::as_u64).filter(|&n| n > 0)
                {
                    self.runtime_windows.entry(id.to_owned()).or_insert(window);
                }
            }
            apply_runtime_windows_to_cache_items(&mut self.runtime_windows, &HashSet::new(), &mut [], &mut self.rows);
        }
    }

    fn disk_snapshot(&self) -> CacheDiskSnapshot {
        CacheDiskSnapshot { rows: self.rows.clone(), active_model: self.default_model.clone(), default_models: self.default_variants.clone() }
    }
}

fn find_cached_row<'a>(rows: &'a [Arc<Value>], model_id: &str) -> Option<&'a Arc<Value>> {
    rows.iter().find(|row| row.get("id").and_then(Value::as_str) == Some(model_id))
}

fn resolve_cached_row(cache: &AccountModelCache, model: &str) -> Option<Arc<Value>> {
    let trimmed = model.trim();
    if trimmed.is_empty() || is_excluded_model_id(trimmed) {
        return None;
    }
    if let Some(exact) = find_cached_row(&cache.rows, trimmed) {
        return Some(Arc::clone(exact));
    }
    if trimmed.eq_ignore_ascii_case("default") {
        let active = cache.default_model.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
        return find_cached_row(&cache.rows, active).cloned();
    }
    if let Some((base, _)) = strip_effort_suffix(trimmed) {
        return find_cached_row(&cache.rows, base).cloned();
    }
    if keeps_program_default(trimmed) {
        if let Some(default_variant) = cache
            .default_variants
            .iter()
            .find_map(|id| strip_effort_suffix(id).filter(|(base, _)| *base == trimmed).and_then(|_| find_cached_row(&cache.rows, id)))
        {
            return Some(Arc::clone(default_variant));
        }
        if let Some(active) = cache.default_model.as_deref()
            && strip_effort_suffix(active).is_some_and(|(base, _)| base == trimmed)
            && let Some(row) = find_cached_row(&cache.rows, active)
        {
            return Some(Arc::clone(row));
        }
    }
    for tier in effort_preference(trimmed) {
        let candidate = format!("{trimmed}-{tier}");
        if let Some(row) = find_cached_row(&cache.rows, &candidate) {
            return Some(Arc::clone(row));
        }
    }
    None
}

#[cfg(test)]
#[async_trait]
trait CatalogBackend: Send + Sync {
    async fn prepare(&self) -> Result<PreparedAccount, ProviderError>;
    async fn probe(&self, binary: PathBuf, gemini_dir: PathBuf) -> Result<AgySessionConfig, ProviderError>;
    async fn installed(&self) -> PathBuf {
        PathBuf::from("agy")
    }
    async fn initialize(&self, _binary: PathBuf) -> Result<Value, ProviderError> {
        Ok(json!({ "protocolVersion": 1 }))
    }
    async fn probe_parsed(&self, binary: PathBuf, gemini_dir: PathBuf) -> Result<ParsedSessionConfig, ProviderError> {
        let config = self.probe(binary, gemini_dir).await?;
        let explicit_windows = explicit_window_ids(&config);
        let disabled_models =
            config.models.iter().map(|info| &info.id).chain(config.active_model.iter()).filter(|id| is_disabled_model_id(id)).cloned().collect();
        Ok(ParsedSessionConfig { config, explicit_windows, disabled_models, tier_id: None })
    }
}

/// Native Antigravity CLI (`acp-antigravity`) provider adapter backed by a stateful [`AgyHostPool`].
pub struct AntigravityCliAdapter {
    id: ProviderId,
    data_dir: PathBuf,
    credential_file: CredentialFile,
    http: Arc<dyn HttpSend>,
    download_http: reqwest::Client,
    pool: Arc<AgyHostPool>,
    listing: ListingLookup,
    cache: Arc<RwLock<AccountModelCache>>,
    cache_write_lock: Arc<Mutex<()>>,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    policy: RetryPolicy,
    keepalive: KeepaliveSchedule,
    codec: AntigravityCliCodec,
    /// The audio and video the installed program takes, asked of it once for each binary.
    media: Mutex<Option<(PathBuf, MediaAnswer)>>,
    #[cfg(test)]
    catalog_backend: Option<Arc<dyn CatalogBackend>>,
}

impl AntigravityCliAdapter {
    pub fn new(data_dir: PathBuf, credential_file: CredentialFile, http: Arc<dyn HttpSend>, download_http: reqwest::Client, listing: ListingLookup) -> Self {
        let io = credential_file.io();
        let pool = Arc::new(AgyHostPool::with_transport(AgyHostTimers::default(), Arc::new(LiveAgyTransport::with_io(io))));
        let cache = Arc::new(RwLock::new(AccountModelCache::default()));

        if tokio::runtime::Handle::try_current().is_ok() {
            let bg_cache = Arc::clone(&cache);
            let bg_data_dir = data_dir.clone();
            let bg_cred = credential_file.clone();
            drop(mixdog_rt::spawn("ai.antigravity_cli.hydrate_cache", TaskClass::Work, async move {
                let Ok(Some(grant)) = load_grant(&bg_cred).await else {
                    return;
                };
                let Ok(account_key) = account_namespace_key(&grant) else {
                    return;
                };
                let hydrated = read_model_cache_on_lane(&bg_data_dir, &account_key, bg_cred.io()).await;
                let mut guard = write_lock(&bg_cache);
                if guard.account_key.is_none() && guard.account_epoch == 0 && !guard.disk_hydrated {
                    guard.account_key = Some(account_key);
                    guard.hydrate(hydrated);
                }
            }));
        }

        Self {
            id: ProviderId::from(PROVIDER_ID),
            data_dir,
            credential_file,
            http,
            download_http,
            pool,
            listing,
            cache,
            cache_write_lock: Arc::new(Mutex::new(())),
            clock: Arc::new(mixdog_rt::time::now_ms),
            policy: adapter_retry_policy(),
            keepalive: KeepaliveSchedule::SPEC,
            codec: AntigravityCliCodec,
            media: Mutex::default(),
            #[cfg(test)]
            catalog_backend: None,
        }
    }

    #[cfg(test)]
    fn with_catalog_backend(mut self, backend: Arc<dyn CatalogBackend>) -> Self {
        self.catalog_backend = Some(backend);
        self
    }

    /// Replaces the adapter's host pool (useful for sharing a pool or configuring custom timers).
    #[must_use]
    pub fn with_pool(mut self, pool: Arc<AgyHostPool>) -> Self {
        self.pool = pool;
        self
    }

    /// Replaces the adapter's millisecond wall clock (useful for deterministic testing).
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        self.clock = clock;
        self
    }

    /// Returns a handle to the underlying stateful [`AgyHostPool`].
    pub fn pool(&self) -> Arc<AgyHostPool> {
        Arc::clone(&self.pool)
    }

    /// Returns the last listed models cached in memory, if any.
    pub fn cached_models(&self) -> Option<Vec<ModelRecord>> {
        read_lock(&self.cache).models.clone()
    }

    /// Path to the per-account atomic model metadata cache file (`<data_dir>/acp-antigravity-models-<account_key>.json`).
    pub fn model_cache_path_for_account(&self, account_key: &str) -> PathBuf {
        account_model_cache_path(&self.data_dir, account_key)
    }

    /// Hydrates the in-memory model metadata cache from disk on the read I/O lane for the active account.
    pub async fn hydrate_model_cache(&self) {
        let account = match load_grant(&self.credential_file).await {
            Ok(Some(grant)) => account_namespace_key(&grant).ok(),
            _ => None,
        };
        self.sync_active_account(account.as_deref()).await;
    }

    async fn prepare_account(&self) -> Result<PreparedAccount, ProviderError> {
        #[cfg(test)]
        if let Some(backend) = self.catalog_backend.as_ref() {
            return backend.prepare().await;
        }
        LiveAgyTransport::prepare_account(&self.data_dir, &self.credential_file, &self.http, &self.download_http, (self.clock)()).await
    }

    async fn is_current_credential_account(&self, account_key: &str) -> bool {
        match load_grant(&self.credential_file).await {
            Ok(Some(grant)) => account_namespace_key(&grant).ok().as_deref() == Some(account_key),
            Ok(None) | Err(_) => false,
        }
    }

    async fn probe_session_config(
        &self,
        binary: PathBuf,
        gemini_dir: PathBuf,
        grant: &AntigravityCliGrant,
    ) -> Result<(ParsedSessionConfig, HashMap<String, String>), ProviderError> {
        #[cfg(test)]
        if let Some(backend) = self.catalog_backend.as_ref() {
            let parsed = backend.probe_parsed(binary, gemini_dir).await?;
            super::credentials::record_plan(&self.credential_file, grant, parsed.config.plan_name.as_deref(), parsed.tier_id.as_deref()).await;
            let defaults = active_default_thought(&parsed.config).into_iter().collect();
            return Ok((parsed, defaults));
        }
        let (credential_file, grant) = (self.credential_file.clone(), grant.clone());
        // On a task of its own: a caller that stops waiting must not cut off the removal of the probe's files.
        let probe = mixdog_rt::spawn("ai.antigravity_cli.probe", TaskClass::Work, async move { run_probe(binary, gemini_dir, &credential_file, &grant).await });
        probe.await.unwrap_or_else(|err| Err(transient_error(format!("Antigravity CLI probe ended early: {err}"), DeliveryState::NotSent)))
    }

    async fn installed_binary(&self) -> Result<PathBuf, ProviderError> {
        #[cfg(test)]
        if let Some(backend) = self.catalog_backend.as_ref() {
            return Ok(backend.installed().await);
        }
        let resolved = resolve_agy_binary_with_version_on_lane(&self.data_dir, &self.download_http, self.credential_file.io()).await;
        resolved.map(|(binary, _)| binary).map_err(|why| transient_error(sanitize_diagnostic(&why), DeliveryState::NotSent))
    }

    /// Asks `binary` by ACP `initialize`, which needs no sign-in, in a folder that is no account's.
    fn ask_media(&self, binary: PathBuf) -> MediaAnswer {
        #[cfg(test)]
        let backend = self.catalog_backend.clone();
        let (dir, io) = (self.data_dir.join("acp-agents").join("antigravity-cli-initialize"), self.credential_file.io());
        let asking = async move {
            #[cfg(test)]
            if let Some(backend) = backend {
                return backend.initialize(binary).await;
            }
            let (client, _incoming, _) = spawn_probe(binary, &dir, io).await?;
            client.initialize(MEDIA_ANSWER_TIMEOUT).await.map_err(map_probe_rpc_error)
        };
        // On a task of its own: one that stops waiting must not end it for the others. The client it drops ends the process.
        let (tell, answer) = watch::channel(None);
        drop(mixdog_rt::spawn("ai.antigravity_cli.media", TaskClass::Work, async move {
            let told = match mixdog_rt::time::timeout(MEDIA_ANSWER_TIMEOUT, asking).await {
                Ok(Ok(answer)) => Ok(initialize_media_wire(&answer)),
                Ok(Err(error)) => Err(error),
                Err(_) => Err(transient_error(format!("it did not answer within {} seconds", MEDIA_ANSWER_TIMEOUT.as_secs()), DeliveryState::NotSent)),
            };
            let told = told.map_err(|mut error| {
                error.message = format!("Nothing was sent. Antigravity CLI could not be asked whether it takes audio and video: {}", error.message);
                error.should_retry = Some(false);
                (Instant::now(), error)
            });
            let _ = tell.send(Some(told));
        }));
        answer
    }

    #[cfg(test)]
    fn enrich_session_config(&self, session_config: &AgySessionConfig) -> Vec<ModelRecord> {
        let explicit = explicit_window_ids(session_config);
        self.enrich_session_config_with_explicit(session_config, &explicit)
    }

    fn enrich_session_config_with_explicit(&self, session_config: &AgySessionConfig, explicit_windows: &HashSet<String>) -> Vec<ModelRecord> {
        let raw_records = agy_session_models_to_records(session_config);
        let listing_input: Vec<ModelRecord> = raw_records
            .iter()
            .cloned()
            .map(|mut record| {
                if !explicit_windows.contains(&record.id) {
                    record.context_window = None;
                }
                record
            })
            .collect();
        let mut enriched = self.listing.enrich_listed(PROVIDER_ID, listing_input);
        for (record, raw) in enriched.iter_mut().zip(&raw_records) {
            if raw.supports_images == Some(false) {
                record.supports_images = Some(false);
                restate_row(record, "supportsVision", Some(Value::Bool(false)));
            }
            let explicit_window = explicit_windows.contains(&record.id).then(|| raw.context_window.filter(|&n| n > 0)).flatten();
            let resolved = explicit_window.or_else(|| record.context_window.filter(|&n| n > 0)).or_else(|| apply_context_window_cap(&record.id, None));
            if resolved != record.context_window {
                record.context_window = resolved;
                restate_row(record, "contextWindow", resolved.map(Value::from));
            }
            if let Some(window) = resolved {
                let align_max = |max: u64| if explicit_window.is_some() { max != window } else { max < window };
                if record.max_context_window.is_some_and(align_max) {
                    record.max_context_window = Some(window);
                    restate_row(record, "maxContextWindow", Some(Value::from(window)));
                } else if record.enriched.0.as_ref().and_then(|row| row.get("maxContextWindow")).and_then(Value::as_u64).is_some_and(align_max) {
                    restate_row(record, "maxContextWindow", Some(Value::from(window)));
                }
            }
        }
        enriched
    }

    async fn sync_active_account(&self, account_key: Option<&str>) -> u64 {
        let Some(key) = account_key else {
            let mut guard = write_lock(&self.cache);
            guard.account_key = None;
            guard.account_epoch = guard.account_epoch.wrapping_add(1);
            guard.models = None;
            guard.rows.clear();
            guard.default_model = None;
            guard.default_variants.clear();
            guard.runtime_windows.clear();
            guard.write_seq = guard.write_seq.wrapping_add(1);
            guard.disk_hydrated = false;
            return guard.account_epoch;
        };

        let (epoch, needs_hydrate) = {
            let mut guard = write_lock(&self.cache);
            if guard.account_key.as_deref() != Some(key) {
                guard.account_key = Some(key.to_owned());
                guard.account_epoch = guard.account_epoch.wrapping_add(1);
                guard.models = None;
                guard.rows.clear();
                guard.default_model = None;
                guard.default_variants.clear();
                guard.runtime_windows.clear();
                guard.write_seq = guard.write_seq.wrapping_add(1);
                guard.disk_hydrated = false;
            }
            (guard.account_epoch, !guard.disk_hydrated && guard.rows.is_empty())
        };

        if needs_hydrate {
            let hydrated = read_model_cache_on_lane(&self.data_dir, key, self.credential_file.io()).await;
            let mut guard = write_lock(&self.cache);
            if guard.account_key.as_deref() == Some(key) && guard.account_epoch == epoch && !guard.disk_hydrated {
                guard.hydrate(hydrated);
            }
        }
        epoch
    }

    #[cfg(test)]
    async fn store_rows_for_account(&self, account_key: &str, records: &[ModelRecord], persist_disk: bool) -> Vec<ModelRecord> {
        self.store_probed_rows_for_account(account_key, None, None, records, persist_disk).await
    }

    async fn store_probed_rows_for_account(
        &self,
        account_key: &str,
        expected_epoch: Option<u64>,
        parsed: Option<&ParsedSessionConfig>,
        records: &[ModelRecord],
        persist_disk: bool,
    ) -> Vec<ModelRecord> {
        let mut models = records.to_vec();
        let mut stored: Vec<Arc<Value>> = models.iter().map(|record| Arc::new(stored_row(&self.id, record.clone()))).filter(|row| !row.is_null()).collect();
        let empty_set = HashSet::new();
        let explicit_windows = parsed.map_or(&empty_set, |p| &p.explicit_windows);
        let disabled_models = parsed.map_or(&empty_set, |p| &p.disabled_models);
        let allow_empty_persist = models.is_empty() && !disabled_models.is_empty();
        let (write_seq, snapshot) = {
            let mut guard = write_lock(&self.cache);
            let stale = match expected_epoch {
                Some(epoch) => guard.account_key.as_deref() != Some(account_key) || guard.account_epoch != epoch,
                None => guard.account_key.as_deref().is_some_and(|active| active != account_key),
            };
            if stale {
                return Vec::new();
            }
            for id in disabled_models {
                guard.runtime_windows.remove(id);
            }
            guard.account_key = Some(account_key.to_owned());
            if models.is_empty() {
                guard.runtime_windows.clear();
                guard.default_model = None;
                guard.default_variants.clear();
            } else {
                apply_runtime_windows_to_cache_items(&mut guard.runtime_windows, explicit_windows, &mut models, &mut stored);
                if let Some(cfg) = parsed.map(|p| &p.config) {
                    guard.default_model =
                        cfg.active_model.as_deref().filter(|id| !is_excluded_model_id(id) && !disabled_models.contains(*id)).map(str::to_owned);
                    guard.default_variants = cfg
                        .models
                        .iter()
                        .filter(|m| m.is_default && !is_excluded_model_id(&m.id) && !disabled_models.contains(&m.id))
                        .map(|m| m.id.clone())
                        .collect();
                }
            }
            guard.models = Some(models.clone());
            guard.rows = stored.clone();
            guard.write_seq = guard.write_seq.wrapping_add(1);
            guard.disk_hydrated = true;
            (guard.write_seq, guard.disk_snapshot())
        };
        if persist_disk
            && (!snapshot.rows.is_empty() || allow_empty_persist)
            && let Err(err) = persist_model_cache_if_current(
                &self.cache,
                &self.cache_write_lock,
                &self.data_dir,
                &self.credential_file.io(),
                account_key,
                write_seq,
                &snapshot,
            )
            .await
        {
            tracing::warn!(
                target: "mixdog_ai::antigravity_cli",
                error = %sanitize_diagnostic(&err),
                "failed to write Antigravity CLI model cache"
            );
        }
        models
    }

    async fn installed_version_on_lane(&self) -> Option<String> {
        if let Ok(override_path) = std::env::var(BIN_ENV_OVERRIDE)
            && !override_path.trim().is_empty()
        {
            return None;
        }
        let bin_dir = agy_bin_dir(&self.data_dir);
        let binary_name = if cfg!(windows) { "agy.exe" } else { "agy" };
        self.credential_file
            .io()
            .read_job(move |lane| {
                let install_path = bin_dir.join("install.json");
                let raw = match mixdog_fsio::read_to_string(lane, &install_path) {
                    Ok(s) => s,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                    Err(err) => return Err(err),
                };
                let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
                    return Ok(None);
                };
                let Some(version) = parsed.get("version").and_then(Value::as_str).filter(|v| is_valid_version(v)) else {
                    return Ok(None);
                };
                let binary_path = bin_dir.join(version).join(binary_name);
                Ok(mixdog_fsio::is_file(lane, &binary_path).then(|| version.to_owned()))
            })
            .await
            .ok()
            .flatten()
    }

    async fn list_with_account(&self) -> Result<(Vec<ModelRecord>, RosterIdentity), ProviderError> {
        let prepared = self.prepare_account().await?;
        let superseded = || transient_error("Antigravity CLI account changed while listing models", DeliveryState::NotSent);
        if !self.is_current_credential_account(&prepared.account_key).await {
            return Err(superseded());
        }
        let account_epoch = self.sync_active_account(Some(&prepared.account_key)).await;
        let (parsed, defaults) = self.probe_session_config(prepared.binary, prepared.gemini_dir, &prepared.grant).await?;
        if !self.is_current_credential_account(&prepared.account_key).await {
            return Err(superseded());
        }
        let mut enriched = self.enrich_session_config_with_explicit(&parsed.config, &parsed.explicit_windows);
        for model in &mut enriched {
            if let Some(level) = defaults.get(&model.id).filter(|_| keeps_program_default(&model.id)) {
                model.default_reasoning_level = Some(level.clone());
                restate_row(model, "defaultReasoningLevel", Some(json!(level)));
            }
        }
        let enriched = if !enriched.is_empty() || !parsed.disabled_models.is_empty() {
            self.store_probed_rows_for_account(&prepared.account_key, Some(account_epoch), Some(&parsed), &enriched, true).await
        } else {
            enriched
        };
        if read_lock(&self.cache).account_epoch != account_epoch {
            return Err(superseded());
        }
        let identity = RosterIdentity { account: Some(prepared.account_key), endpoint: None, client_version: prepared.binary_version };
        Ok((group_effort_variants(&parsed.config, enriched, &self.listing), identity))
    }
}

/// What the model probe asks of its `agy acp` process.
#[async_trait]
trait ProbeClient: Send + Sync {
    async fn initialize(&self) -> Result<(), AcpRpcError>;
    async fn open(&self, cwd: &Path) -> Result<ParsedSessionConfig, AcpRpcError>;
    async fn select_model(&self, session_id: &str, model_id: &str) -> Result<Value, AcpRpcError>;
    async fn shutdown(&self);
}

#[async_trait]
impl ProbeClient for AcpClient {
    async fn initialize(&self) -> Result<(), AcpRpcError> {
        AcpClient::initialize(self, STARTUP_TIMEOUT).await.map(drop)
    }

    async fn open(&self, cwd: &Path) -> Result<ParsedSessionConfig, AcpRpcError> {
        self.new_session_parsed(cwd, Vec::new(), None, STARTUP_TIMEOUT).await
    }

    async fn select_model(&self, session_id: &str, model_id: &str) -> Result<Value, AcpRpcError> {
        self.set_config_option(session_id, "model", model_id, STARTUP_TIMEOUT).await
    }

    async fn shutdown(&self) {
        AcpClient::shutdown(self).await;
    }
}

type ProbedCatalog = (ParsedSessionConfig, HashMap<String, String>);

/// Starts `agy acp` for a question of the app's own, outside any conversation, and tells the folder it runs in.
async fn spawn_probe(
    binary: PathBuf,
    gemini_dir: &Path,
    io: CredentialIo,
) -> Result<(AcpClient, mpsc::UnboundedReceiver<AcpIncoming>, PathBuf), ProviderError> {
    let probe_cfg = AgentDefConfig {
        name: PROBE_AGENT_NAME.to_owned(),
        description: PROBE_AGENT_DESCRIPTION.to_owned(),
        builtin_tools: Vec::new(),
        mcp_server: None,
        body: String::new(),
    };
    write_agent_definition_on_lane(gemini_dir, &probe_cfg, io)
        .await
        .map_err(|err| transient_error(sanitize_diagnostic(&format!("failed to write probe agent definition: {err}")), DeliveryState::NotSent))?;

    let cwd = std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir());
    let env: Vec<(String, String)> = agy_base_env().into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    let launch =
        AcpLaunchConfig { binary, agent_name: PROBE_AGENT_NAME.to_owned(), gemini_dir: gemini_dir.to_owned(), cwd: cwd.clone(), env, extra_args: Vec::new() };
    let (client, incoming) = AcpClient::spawn(&launch).map_err(map_probe_rpc_error)?;
    Ok((client, incoming, cwd))
}

async fn run_probe(
    binary: PathBuf,
    gemini_dir: PathBuf,
    credential_file: &CredentialFile,
    grant: &AntigravityCliGrant,
) -> Result<ProbedCatalog, ProviderError> {
    let (client, _incoming, cwd) = spawn_probe(binary, &gemini_dir, credential_file.io()).await?;
    read_catalog(&client, &cwd, &gemini_dir, credential_file, grant).await.map_err(map_probe_rpc_error)
}

/// Reads the model catalog over one session of `client`, and ends both the process and the session's files whatever came of it.
async fn read_catalog(
    client: &impl ProbeClient,
    cwd: &Path,
    gemini_dir: &Path,
    credential_file: &CredentialFile,
    grant: &AntigravityCliGrant,
) -> Result<ProbedCatalog, AcpRpcError> {
    let mut files = None;
    let result = async {
        client.initialize().await?;
        let mut parsed = client.open(cwd).await?;
        files = Some(TempDirGuard::for_session(gemini_dir, &parsed.config.session_id, Some(credential_file.io())));
        super::credentials::record_plan(credential_file, grant, parsed.config.plan_name.as_deref(), parsed.tier_id.as_deref()).await;
        let mut defaults: HashMap<String, String> = active_default_thought(&parsed.config).into_iter().collect();
        for model in &mut parsed.config.models {
            if parsed.config.active_model.as_ref() == Some(&model.id) || strip_effort_suffix(&model.id).is_some() {
                continue;
            }
            let reply = match client.select_model(&parsed.config.session_id, &model.id).await {
                Ok(reply) => reply,
                Err(AcpRpcError::Rpc { code: -32601, .. }) => break,
                Err(AcpRpcError::Rpc { .. }) => continue,
                Err(err) => return Err(err),
            };
            if let Some(options) = reply.get("configOptions").and_then(Value::as_array) {
                let mut selected = AgySessionConfig::default();
                selected.update_thought_options(options);
                if let Some(default) = selected.default_thought_level.filter(|level| selected.thought_levels.contains(level)) {
                    defaults.insert(model.id.clone(), default);
                }
                model.efforts = selected.thought_levels;
            }
        }
        Ok((parsed, defaults))
    }
    .await;

    client.shutdown().await;
    if let Some(mut files) = files {
        files.cleanup_on_lane(credential_file.io()).await;
    }
    result
}

fn active_default_thought(config: &AgySessionConfig) -> Option<(String, String)> {
    let active = config.active_model.as_deref().filter(|id| !is_excluded_model_id(id) && strip_effort_suffix(id).is_none())?;
    let default = config.default_thought_level.as_deref()?;
    config.thought_levels.iter().any(|level| level == default).then(|| (active.to_owned(), default.to_owned()))
}

#[cfg(test)]
fn explicit_window_ids(session_config: &AgySessionConfig) -> HashSet<String> {
    session_config
        .models
        .iter()
        .filter(|info| !is_excluded_model_id(&info.id) && info.context_window.is_some_and(|w| w > 0))
        .map(|info| info.id.clone())
        .collect()
}

#[async_trait]
impl ModelListing for AntigravityCliAdapter {
    async fn list_models(&self) -> Result<Vec<ModelRecord>, ProviderError> {
        Ok(self.list_with_account().await?.0)
    }

    async fn list_roster(&self) -> Result<ListedRoster, ProviderError> {
        let (rows, identity) = self.list_with_account().await?;
        Ok(ListedRoster::fetched(rows, identity))
    }

    async fn roster_identity(&self) -> RosterIdentity {
        let account = match load_grant(&self.credential_file).await {
            Ok(Some(grant)) => account_namespace_key(&grant).ok(),
            _ => None,
        };
        self.sync_active_account(account.as_deref()).await;
        let client_version = self.installed_version_on_lane().await;
        RosterIdentity { account, endpoint: None, client_version }
    }
}

impl CachedModelInfo for AntigravityCliAdapter {
    fn cached_row(&self, model: &str) -> Option<Arc<Value>> {
        let guard = read_lock(&self.cache);
        let concrete = resolve_cached_row(&guard, model)?;
        let Some((base, level)) = concrete.get("id").and_then(Value::as_str).and_then(strip_effort_suffix).filter(|(base, _)| *base == model.trim()) else {
            return Some(concrete);
        };
        let levels: Vec<_> =
            ["low", "medium", "high", "xhigh"].into_iter().filter(|tier| find_cached_row(&guard.rows, &format!("{base}-{tier}")).is_some()).collect();
        if levels.len() < 2 {
            return Some(concrete);
        }
        let mut row = (*concrete).clone();
        row["reasoningLevels"] = json!(levels);
        row["reasoningOptions"] = json!([{ "kind": "effort", "values": levels }]);
        row["defaultReasoningLevel"] = json!(level);
        Some(Arc::new(row))
    }
}

#[async_trait]
impl ProviderAdapter for AntigravityCliAdapter {
    fn id(&self) -> &ProviderId {
        &self.id
    }

    fn codec(&self) -> &dyn WireCodec {
        &self.codec
    }

    fn retry_policy(&self) -> &RetryPolicy {
        &self.policy
    }

    fn send_stages(&self, _model: &str) -> SendStages {
        SendStages { reconnecting: false, ..Default::default() }
    }

    fn keepalive(&self) -> &KeepaliveSchedule {
        &self.keepalive
    }

    fn models(&self) -> Option<&dyn ModelListing> {
        Some(self)
    }

    fn native_pdf(&self) -> bool {
        false
    }

    fn native_documents(&self) -> Option<bool> {
        Some(false)
    }

    fn input_excludes_cache(&self) -> Option<bool> {
        Some(true)
    }

    async fn media_wire(&self, _request: &ModelRequest) -> MediaWire {
        let known = self.media.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(|(binary, answer)| match &*answer.borrow() {
            Some(Ok(wire)) => Some((binary.clone(), *wire)),
            _ => None,
        });
        match known {
            Some((asked, wire)) if self.installed_binary().await.is_ok_and(|installed| installed == asked) => wire,
            _ => MediaWire::Unlearned,
        }
    }

    async fn learn_media(&self, _request: &ModelRequest) -> Result<(), ProviderError> {
        let binary = self.installed_binary().await?;
        // A failure stands for as long as its question may take: the check of a message and its send right after fail as one.
        let stands = |answer: &MediaAnswer| match &*answer.borrow() {
            Some(Ok(_)) => true,
            Some(Err((at, _))) => at.elapsed() < MEDIA_ANSWER_TIMEOUT,
            None => answer.has_changed().is_ok(),
        };
        let mut answer = {
            let mut media = self.media.lock().unwrap_or_else(PoisonError::into_inner);
            let known = media.as_ref().filter(|(asked, answer)| *asked == binary && stands(answer)).map(|(_, answer)| answer.clone());
            known.unwrap_or_else(|| media.insert((binary.clone(), self.ask_media(binary))).1.clone())
        };
        match answer.wait_for(Option::is_some).await.as_deref() {
            Ok(Some(Err((_, error)))) => Err(error.clone()),
            Ok(_) => Ok(()),
            Err(_) => {
                Err(transient_error("Nothing was sent. The question to Antigravity CLI whether it takes audio and video ended early.", DeliveryState::NotSent))
            }
        }
    }

    async fn takes_vision(&self, request: &ModelRequest) -> bool {
        let requested = request.model.trim();
        if is_gpt_oss_model(requested) {
            return false;
        }
        if let Some(row) = self.cached_row(requested) {
            if row.get("id").and_then(Value::as_str).is_some_and(is_gpt_oss_model) {
                return false;
            }
            if let Some(vision) = row.get("supportsVision").and_then(Value::as_bool) {
                return vision;
            }
        }
        true
    }

    fn release_send(&self, _group: &str) {}

    fn release_session(&self, session_id: &str) {
        let removed = self.pool.remove_scope(session_id);
        if removed.is_empty() {
            return;
        }
        if tokio::runtime::Handle::try_current().is_ok() {
            drop(mixdog_rt::spawn("ai.antigravity_cli.release_session", TaskClass::Work, async move {
                for handle in removed {
                    handle.lock().await.shutdown().await;
                }
            }));
        }
    }

    fn release_unloaded_session(&self, session_id: &str) {
        self.release_session(session_id);
    }

    fn release_transport_scope(&self, scope: &str) {
        self.release_session(scope);
    }

    async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
        if request.model.trim().is_empty() {
            return Err(invalid_request("Antigravity CLI requires a model id. Pick a model in Mixdog."));
        }
        let prepared = self.prepare_account().await?;
        let current_exe = std::env::current_exe()
            .map_err(|err| transient_error(format!("failed to resolve current executable for MCP bridge: {err}"), DeliveryState::NotSent))?;
        let explicit_scope = AgyHostPool::has_explicit_scope(&request);
        let scope_key = AgyHostPool::scope_key_for_request(&request);
        let credential_version = Some(credential_fingerprint(&prepared.grant));

        let current = self.is_current_credential_account(&prepared.account_key).await;
        if current {
            self.sync_active_account(Some(&prepared.account_key)).await;
        }

        request.options.send_identity.raise_requesting_once();
        let host_reservation = self.pool.reserve(&prepared.account_key, &scope_key).await;
        if explicit_scope && current && self.pool.has_other_account_for_scope(&prepared.account_key, &scope_key) {
            let pool = Arc::clone(&self.pool);
            let account = prepared.account_key.clone();
            let scope = scope_key.clone();
            // The credential lock covers retirement, never transport shutdown.
            let retired =
                super::credentials::with_current_account(&self.credential_file, account.clone(), move |_| Ok(pool.retire_other_accounts(&account, &scope)))
                    .await;
            for stale in retired.unwrap_or_default() {
                stale.lock().await.shutdown().await;
            }
        }

        let params = StepParams {
            request: Arc::clone(&request),
            binary: prepared.binary,
            gemini_dir: prepared.gemini_dir,
            current_exe,
            credential_version,
            extra_env: Vec::new(),
            io: Some(self.credential_file.io()),
        };

        let (tx, rx) = mpsc::channel(128);
        let cancel = CancellationToken::new();
        let step_cancel = cancel.clone();
        let cleanup_pool = (!explicit_scope).then(|| Arc::clone(&self.pool));
        let cleanup_scope = (!explicit_scope).then_some(scope_key);
        let account_key = prepared.account_key.clone();
        let requested_model = request.model.trim().to_owned();
        let cache = Arc::clone(&self.cache);
        let cache_write_lock = Arc::clone(&self.cache_write_lock);
        let provider_id = self.id.clone();
        let listing = self.listing.clone();
        let data_dir = self.data_dir.clone();
        let io = self.credential_file.io();

        request.options.send_identity.raise_transport();
        let cancellation_usage = crate::registry::accounted::cancellation_usage();
        let step_disposition = crate::registry::accounted::step_disposition();
        drop(mixdog_rt::spawn("ai.antigravity_cli.step", TaskClass::Work, async move {
            let persist_target = {
                let mut host = host_reservation.lock().await;
                host.cancellation_usage = cancellation_usage;
                host.step_disposition = step_disposition;
                host.run_step(params, tx, step_cancel).await;
                host.cancellation_usage = None;
                host.step_disposition = None;
                let reported = host.reported_context_window().filter(|&n| n > 0);
                let active_model = host
                    .session_config()
                    .and_then(|cfg| cfg.active_model.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default") && !is_excluded_model_id(s))
                    .map(str::to_owned);
                let reported_model = active_model.clone().or_else(|| {
                    let req = requested_model.as_str();
                    (!req.is_empty() && !req.eq_ignore_ascii_case("default") && !is_excluded_model_id(req)).then(|| req.to_owned())
                });
                let default_model_hint = requested_model.eq_ignore_ascii_case("default").then_some(active_model).flatten();
                let persist = reported.zip(reported_model).and_then(|(window, model_id)| {
                    let report = RuntimeWindowReport { model_id: &model_id, window, default_model_hint: default_model_hint.as_deref() };
                    record_runtime_window_in_memory(&cache, &provider_id, &listing, &account_key, report, || {
                        host.session_config().and_then(|cfg| session_model_record(cfg, &model_id))
                    })
                });
                if cleanup_pool.is_some() {
                    host.shutdown().await;
                }
                persist
            };
            if let Some((write_seq, snapshot)) = persist_target
                && let Err(err) = persist_model_cache_if_current(&cache, &cache_write_lock, &data_dir, &io, &account_key, write_seq, &snapshot).await
            {
                tracing::warn!(
                    target: "mixdog_ai::antigravity_cli",
                    error = %sanitize_diagnostic(&err),
                    "failed to write Antigravity CLI model cache"
                );
            }
            if let (Some(pool), Some(scope)) = (cleanup_pool, cleanup_scope) {
                pool.release_scope(&scope).await;
            }
        }));

        Ok(Box::new(AntigravityCliStream::new(rx, cancel, holds_media(&request.messages))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mixdog_core_api::domain::provider::RequestOptions;

    use super::super::credentials::save_grant;
    use crate::oauth::http::testing::Scripted;

    fn test_adapter(data_dir: PathBuf) -> AntigravityCliAdapter {
        let tokens = mixdog_rt::testing::tokens();
        let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let cred_file = CredentialFile::new(data_dir.join("acp-antigravity-oauth.json"), io);
        let http: Arc<dyn HttpSend> = Scripted::new(&[]);
        AntigravityCliAdapter::new(data_dir, cred_file, http, reqwest::Client::new(), ListingLookup::new())
    }

    fn test_grant(email: &str) -> AntigravityCliGrant {
        AntigravityCliGrant {
            access_token: format!("ya29.token-for-{email}"),
            refresh_token: format!("1//refresh-for-{email}"),
            expires_at_ms: 4_000_000_000_000,
            email: Some(email.to_owned()),
            account_id: None,
        }
    }

    /// An `agy` process whose one session has its files from `session/new` on.
    struct FakeProbe {
        gemini_dir: PathBuf,
        opened: Result<(), AcpRpcError>,
        selected: Result<Value, AcpRpcError>,
        files_at_shutdown: Mutex<Option<usize>>,
    }

    impl FakeProbe {
        fn files(&self) -> [PathBuf; 6] {
            let cli = self.gemini_dir.join("antigravity-cli");
            let database = |suffix: &str| cli.join("conversations").join(format!("probe-1.db{suffix}"));
            [database(""), database("-wal"), database("-shm"), database(".checkpoints"), cli.join("annotations/probe-1.pbtxt"), cli.join("brain/probe-1/note")]
        }

        #[allow(clippy::disallowed_methods, reason = "Test-only fixture setup; preserve the filesystem case.")]
        fn left(&self) -> usize {
            self.files().iter().filter(|file| file.exists()).count()
        }
    }

    #[async_trait]
    impl ProbeClient for FakeProbe {
        async fn initialize(&self) -> Result<(), AcpRpcError> {
            Ok(())
        }

        #[allow(clippy::disallowed_methods, reason = "Test-only fixture setup; preserve the filesystem case.")]
        async fn open(&self, _cwd: &Path) -> Result<ParsedSessionConfig, AcpRpcError> {
            for file in self.files() {
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, b"x").unwrap();
            }
            self.opened.clone()?;
            let model = |id: &str| AgyModelInfo { id: id.to_owned(), name: id.to_owned(), efforts: Vec::new(), context_window: None, is_default: false };
            let config = AgySessionConfig { session_id: "probe-1".to_owned(), models: vec![model("claude-sonnet-5-5")], ..Default::default() };
            Ok(ParsedSessionConfig { config, ..Default::default() })
        }

        async fn select_model(&self, _session_id: &str, _model_id: &str) -> Result<Value, AcpRpcError> {
            self.selected.clone()
        }

        async fn shutdown(&self) {
            *self.files_at_shutdown.lock().unwrap() = Some(self.left());
        }
    }

    /// One probe over `client`; whether the read succeeded.
    async fn probe_over(client: &FakeProbe) -> bool {
        let adapter = test_adapter(client.gemini_dir.clone());
        read_catalog(client, &client.gemini_dir, &client.gemini_dir, &adapter.credential_file, &test_grant("probe@example.com")).await.is_ok()
    }

    #[tokio::test]
    #[allow(clippy::disallowed_methods, reason = "Test-only fixture setup; preserve the filesystem case.")]
    async fn the_probes_files_go_once_its_process_ended_however_the_read_ended() {
        let timeout = AcpRpcError::Timeout { method: "session/set_config_option".to_owned(), timeout_ms: 1 };
        let closed = AcpRpcError::Closed { exit_code: None, stderr_tail: String::new() };
        for (selected, read) in [(Ok(json!({})), true), (Err(timeout), false), (Err(closed), false)] {
            let tmp = tempfile::tempdir().expect("tempdir");
            let client = FakeProbe { gemini_dir: tmp.path().to_path_buf(), opened: Ok(()), selected, files_at_shutdown: Mutex::default() };
            assert_eq!(probe_over(&client).await, read);
            assert_eq!(*client.files_at_shutdown.lock().unwrap(), Some(6), "a process that still runs has them open");
            assert_eq!(client.left(), 0);
        }
    }

    #[tokio::test]
    #[allow(clippy::disallowed_methods, reason = "Test-only fixture setup; preserve the filesystem case.")]
    async fn a_probe_cut_off_before_it_named_its_session_is_left_to_the_sweep() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let timeout = AcpRpcError::Timeout { method: "session/new".to_owned(), timeout_ms: 1 };
        let client = FakeProbe { gemini_dir: tmp.path().to_path_buf(), opened: Err(timeout), selected: Ok(json!({})), files_at_shutdown: Mutex::default() };
        assert!(!probe_over(&client).await);
        assert_eq!(client.left(), 6);
    }

    #[tokio::test]
    async fn adapter_metadata_and_codec_capabilities_match_contract() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let adapter = test_adapter(tmp.path().to_path_buf());
        let req = ModelRequest { model: "gemini-2.5-pro".to_owned(), messages: Vec::new(), tools: Vec::new(), options: RequestOptions::default() };

        assert_eq!(adapter.id().as_str(), PROVIDER_ID);
        assert_eq!(adapter.codec().image_branch(&req), WireBranch::InlineOnly);
        assert!(adapter.takes_vision(&req).await);
        assert!(!adapter.native_pdf());
        assert_eq!(adapter.native_documents(), Some(false));
        assert!(crate::registry::accounted::adapter_input_excludes_cache(&adapter));
        assert!(adapter.models().is_some());
    }

    #[test]
    fn agy_model_info_to_spec_applies_context_caps_and_bare_thought_levels() {
        let thought_levels = vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()];

        let claude = AgyModelInfo {
            id: "claude-sonnet-4-6".to_owned(),
            name: "Claude Sonnet 4.6".to_owned(),
            efforts: Vec::new(),
            context_window: Some(1_000_000),
            is_default: false,
        };
        let spec = agy_model_info_to_spec(&claude, &thought_levels);
        assert_eq!(spec.id, "claude-sonnet-4-6");
        assert_eq!(spec.display_name.as_deref(), Some("Claude Sonnet 4.6"));
        assert_eq!(spec.context_window, Some(1_000_000));
        assert_eq!(spec.supports_images, Some(true));
        assert_eq!(spec.supports_reasoning, Some(true));
        assert!(spec.efforts_stated);
        assert_eq!(spec.reasoning_levels, thought_levels);
        assert_eq!(spec.default_reasoning_level.as_deref(), Some("medium"));
        assert_eq!(spec.picker.reasoning_options.len(), 1);
        assert_eq!(spec.picker.reasoning_options[0].kind, "effort");
        assert_eq!(spec.picker.reasoning_options[0].values, thought_levels);

        let gpt_oss = AgyModelInfo {
            id: "gpt-oss-120b".to_owned(),
            name: "GPT-OSS 120B".to_owned(),
            efforts: vec!["low".to_owned(), "high".to_owned()],
            context_window: Some(500_000),
            is_default: false,
        };
        let gpt_spec = agy_model_info_to_spec(&gpt_oss, &thought_levels);
        assert_eq!(gpt_spec.context_window, Some(500_000));
        assert_eq!(gpt_spec.reasoning_levels, vec!["low".to_owned(), "high".to_owned()]);
        assert_eq!(gpt_spec.default_reasoning_level.as_deref(), Some("high"));

        let custom =
            AgyModelInfo { id: "custom-model-v1".to_owned(), name: " ".to_owned(), efforts: Vec::new(), context_window: Some(400_000), is_default: false };
        let custom_spec = agy_model_info_to_spec(&custom, &[]);
        assert_eq!(custom_spec.display_name, None);
        assert_eq!(custom_spec.name.as_deref(), Some("custom-model-v1"));
        assert_eq!(custom_spec.context_window, Some(400_000));
        assert_eq!(custom_spec.supports_reasoning, Some(false));
        assert!(custom_spec.reasoning_levels.is_empty());
    }

    #[test]
    fn a_model_nobody_chose_an_effort_for_is_shown_and_sent_at_high_and_claude_as_before() {
        let tiers = |base: &str| {
            ["low", "medium", "high"].map(|tier| AgyModelInfo {
                id: format!("{base}-{tier}"),
                name: format!("{base} {tier}"),
                efforts: Vec::new(),
                context_window: None,
                is_default: false,
            })
        };
        let config = AgySessionConfig {
            session_id: "default-effort".to_owned(),
            models: ["gemini-4-carbon", "gemini-helium", "gemini-4-neon", "claude-opus-5-5"].iter().flat_map(|base| tiers(base)).collect(),
            active_model: None,
            default_thought_level: None,
            thought_level_option_id: None,
            thought_levels: Vec::new(),
            plan_name: None,
        };
        let shown = group_effort_variants(&config, agy_session_models_to_records(&config), &ListingLookup::new());
        for (model, level) in [("gemini-4-carbon", "high"), ("gemini-helium", "high"), ("gemini-4-neon", "high"), ("claude-opus-5-5", "medium")] {
            let row = shown.iter().find(|row| row.id == model).expect("grouped tiers");
            assert_eq!(row.default_reasoning_level.as_deref(), Some(level), "{model} shown");
            assert_eq!(super::super::acp_wire::resolve_model_and_effort(&config, model, None).0, format!("{model}-{level}"), "{model} sent");
            assert_eq!(super::super::acp_wire::resolve_model_and_effort(&config, model, Some("low")).0, format!("{model}-low"), "{model} chosen");
            let info = AgyModelInfo { id: model.to_owned(), name: model.to_owned(), efforts: Vec::new(), context_window: None, is_default: false };
            let spec = agy_model_info_to_spec(&info, &["low", "medium", "high"].map(str::to_owned));
            assert_eq!(spec.default_reasoning_level.as_deref(), Some(level), "{model} with its own levels");
        }
    }

    /// The level the program is on, or marks, is neither shown nor kept for a Gemini model; a Claude model keeps it.
    #[test]
    fn the_programs_own_level_is_shown_for_claude_only() {
        for (model, shown) in [("gemini-4-carbon", "high"), ("claude-opus-5-5", "low")] {
            let levels = ["low", "medium", "high"].map(str::to_owned).to_vec();
            let config = AgySessionConfig {
                models: vec![AgyModelInfo { id: model.into(), name: model.into(), efforts: levels.clone(), context_window: None, is_default: true }],
                active_model: Some(model.to_owned()),
                default_thought_level: Some("low".to_owned()),
                thought_levels: levels,
                ..AgySessionConfig::default()
            };
            assert_eq!(agy_session_models_to_records(&config)[0].default_reasoning_level.as_deref(), Some(shown), "{model}");
            assert_eq!(session_model_record(&config, model).unwrap().default_reasoning_level.as_deref(), Some(shown), "{model}");

            let row = |tier: &str| Arc::new(json!({ "id": format!("{model}-{tier}") }));
            let cache = AccountModelCache {
                rows: vec![row("low"), row("high")],
                default_model: Some(format!("{model}-low")),
                default_variants: vec![format!("{model}-low")],
                ..AccountModelCache::default()
            };
            assert_eq!(resolve_cached_row(&cache, model).unwrap()["id"], format!("{model}-{shown}"));
        }
    }

    #[test]
    fn agy_model_info_to_spec_does_not_attach_thought_levels_to_effort_suffixed_models() {
        let thought_levels = vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()];
        let suffixed = AgyModelInfo {
            id: "gemini-3-pro-high".to_owned(),
            name: "Gemini 3 Pro (High)".to_owned(),
            efforts: Vec::new(),
            context_window: None,
            is_default: true,
        };
        let spec = agy_model_info_to_spec(&suffixed, &thought_levels);
        assert_eq!(spec.context_window, guess_context_window("gemini-3-pro-high", PROVIDER_ID));
        assert_eq!(spec.supports_reasoning, Some(true));
        assert!(spec.efforts_stated);
        assert!(spec.reasoning_levels.is_empty());
        assert!(spec.picker.reasoning_options.is_empty());
        assert_eq!(spec.default_reasoning_level, None);
    }

    #[tokio::test]
    async fn session_catalog_filters_orchestration_models_and_persists_atomic_disk_cache() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let writer = test_adapter(tmp.path().to_path_buf());
        let grant = test_grant("alice@example.com");
        let account_key = account_namespace_key(&grant).expect("account key");
        save_grant(&writer.credential_file, &grant).await.expect("save grant");

        let cfg = AgySessionConfig {
            session_id: "probe-1".to_owned(),
            models: vec![
                AgyModelInfo {
                    id: "gemini-pro-orchestrator-v1".to_owned(),
                    name: "Orchestrator".to_owned(),
                    efforts: Vec::new(),
                    context_window: Some(1_000_000),
                    is_default: false,
                },
                AgyModelInfo {
                    id: "claude-sonnet-4-6".to_owned(),
                    name: "Claude Sonnet 4.6".to_owned(),
                    efforts: Vec::new(),
                    context_window: Some(1_000_000),
                    is_default: true,
                },
                AgyModelInfo {
                    id: "gpt-oss-120b".to_owned(),
                    name: "GPT-OSS 120B".to_owned(),
                    efforts: vec!["low".to_owned(), "high".to_owned()],
                    context_window: Some(500_000),
                    is_default: false,
                },
            ],
            active_model: Some("claude-sonnet-4-6".to_owned()),
            default_thought_level: None,
            thought_level_option_id: Some("thought_level".to_owned()),
            thought_levels: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
            plan_name: None,
        };

        let enriched = writer.enrich_session_config(&cfg);
        assert_eq!(enriched.len(), 2, "orchestration model must be filtered out");
        assert!(enriched.iter().all(|m| !is_own_orchestration_model(&m.id)));
        assert_eq!(enriched[0].id, "claude-sonnet-4-6");
        assert_eq!(enriched[0].context_window, Some(1_000_000));
        assert_eq!(enriched[1].id, "gpt-oss-120b");
        assert_eq!(enriched[1].context_window, Some(500_000));

        writer.store_rows_for_account(&account_key, &enriched, true).await;
        let cache_path = writer.model_cache_path_for_account(&account_key);
        let disk_raw = writer
            .credential_file
            .io()
            .read_job({
                let path = cache_path.clone();
                move |lane| mixdog_fsio::read_to_string(lane, &path)
            })
            .await
            .expect("model cache file written");
        assert!(disk_raw.contains("claude-sonnet-4-6"));
        assert!(disk_raw.contains(&account_key));
        assert!(!disk_raw.contains("gemini-pro-orchestrator"));

        // A brand-new adapter hydrates asynchronously from the per-account disk cache.
        let reader = test_adapter(tmp.path().to_path_buf());
        reader.hydrate_model_cache().await;
        let row = reader.cached_row("claude-sonnet-4-6").expect("hydrated from disk cache");
        assert_eq!(row.get("id").and_then(Value::as_str), Some("claude-sonnet-4-6"));
        assert_eq!(row.get("contextWindow").and_then(Value::as_u64), Some(1_000_000));
        assert!(reader.cached_row("gemini-pro-orchestrator-v1").is_none());
    }

    #[tokio::test]
    async fn release_methods_remove_and_shutdown_matching_scopes() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let adapter = test_adapter(tmp.path().to_path_buf());
        let pool = adapter.pool();

        let _ = pool.get_or_create("acct-1", "sess-a").await;
        let _ = pool.get_or_create("acct-1", "sess-b").await;
        let _ = pool.get_or_create("acct-1", "scope-c").await;
        assert_eq!(pool.len(), 3);

        adapter.release_session("sess-a");
        assert_eq!(pool.len(), 2);

        adapter.release_unloaded_session("sess-b");
        assert_eq!(pool.len(), 1);

        adapter.release_transport_scope("scope-c");
        assert!(pool.is_empty());
    }

    #[test]
    fn credential_fingerprint_survives_access_renewal_but_not_a_new_refresh_grant() {
        let mut grant = test_grant("user@example.com");
        let version = credential_fingerprint(&grant);
        assert_eq!(version.len(), 64);
        assert!(!version.contains(&grant.access_token));
        assert!(!version.contains(&grant.refresh_token));

        grant.access_token.push('2');
        grant.expires_at_ms += 3_600_000;
        assert_eq!(version, credential_fingerprint(&grant), "renewal must not restart a native ACP turn");
        grant.refresh_token.push('2');
        assert_ne!(version, credential_fingerprint(&grant));
    }

    struct FakeCatalogBackend {
        data_dir: PathBuf,
        io: CredentialIo,
        grant: AntigravityCliGrant,
        account_key: String,
        version: Arc<std::sync::Mutex<String>>,
        models: Vec<AgyModelInfo>,
    }

    #[async_trait]
    impl CatalogBackend for FakeCatalogBackend {
        async fn prepare(&self) -> Result<PreparedAccount, ProviderError> {
            let version = self.version.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let bin_dir = agy_bin_dir(&self.data_dir);
            let binary_name = if cfg!(windows) { "agy.exe" } else { "agy" };
            let binary_path = bin_dir.join(&version).join(binary_name);
            let install_path = bin_dir.join("install.json");
            let install_json = json!({ "version": version, "checkedAt": 1_700_000_000_000_u64 }).to_string();

            self.io
                .write_required({
                    let ver_dir = bin_dir.join(&version);
                    let binary_path = binary_path.clone();
                    move |lane| {
                        mixdog_fsio::create_dir_all(lane, &ver_dir)?;
                        mixdog_fsio::write(lane, &binary_path, b"fake-agy")?;
                        mixdog_fsio::write(lane, &install_path, install_json.as_bytes())?;
                        Ok(())
                    }
                })
                .await
                .expect("write fake install");

            Ok(PreparedAccount {
                grant: self.grant.clone(),
                account_key: self.account_key.clone(),
                gemini_dir: self.data_dir.join("runtime").join(&self.account_key),
                binary: binary_path,
                binary_version: Some(version),
            })
        }

        async fn probe(&self, _binary: PathBuf, _gemini_dir: PathBuf) -> Result<AgySessionConfig, ProviderError> {
            Ok(AgySessionConfig {
                session_id: "probe-fake".to_owned(),
                models: self.models.clone(),
                active_model: self.models.first().map(|m| m.id.clone()),
                default_thought_level: None,
                thought_level_option_id: Some("thought_level".to_owned()),
                thought_levels: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
                plan_name: None,
            })
        }
    }

    #[tokio::test]
    async fn roster_groups_only_the_efforts_offered_by_the_base_model_and_keeps_pinned_ids() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let adapter = test_adapter(tmp.path().to_path_buf());
        let grant = test_grant("roster@example.com");
        save_grant(&adapter.credential_file, &grant).await.expect("save grant");
        let model = |id: &str, name: &str, levels: &[&str]| AgyModelInfo {
            id: id.into(),
            name: name.into(),
            efforts: levels.iter().map(|level| (*level).to_owned()).collect(),
            context_window: Some(1_048_576),
            is_default: false,
        };
        let backend = FakeCatalogBackend {
            data_dir: tmp.path().to_path_buf(),
            io: adapter.credential_file.io(),
            account_key: account_namespace_key(&grant).expect("account key"),
            grant,
            version: Arc::new(std::sync::Mutex::new("1.6.0".to_owned())),
            models: vec![
                model("gemini-4-neon-high", "Gemini 4 Neon (High)", &[]),
                model("gemini-4-neon", "Gemini 4 Neon", &["low", "medium", "high", "xhigh"]),
                model("gemini-4-neon-xhigh", "Gemini 4 Neon (XHigh)", &[]),
                model("other", "Other", &["low", "medium"]),
                model("other-low", "Other (Low)", &[]),
                model("other-high", "Other High", &[]),
            ],
        };
        let adapter = adapter.with_catalog_backend(Arc::new(backend));
        let listed = adapter.list_roster().await.expect("model list");
        assert_eq!(listed.rows.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["gemini-4-neon", "other", "other-high"]);
        let neon = &listed.rows[0];
        assert_eq!(neon.display_name.as_deref(), Some("Gemini 4 Neon"));
        assert_eq!(neon.reasoning_levels, ["low", "medium", "high", "xhigh"]);
        assert_eq!(neon.default_reasoning_level.as_deref(), Some("high"));
        assert_eq!(neon.context_window, Some(1_048_576));
        assert_eq!(adapter.cached_row("gemini-4-neon-xhigh").unwrap()["id"], "gemini-4-neon-xhigh");
    }

    #[tokio::test]
    async fn list_roster_stamps_resolved_account_and_version_on_first_install_and_upgrade() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let grant = test_grant("first-install@example.com");
        let account_key = account_namespace_key(&grant).expect("account key");

        let version = Arc::new(std::sync::Mutex::new("1.6.0".to_owned()));
        let base_adapter = test_adapter(tmp.path().to_path_buf());
        save_grant(&base_adapter.credential_file, &grant).await.expect("save grant");

        let backend = Arc::new(FakeCatalogBackend {
            data_dir: tmp.path().to_path_buf(),
            io: base_adapter.credential_file.io(),
            grant: grant.clone(),
            account_key: account_key.clone(),
            version: Arc::clone(&version),
            models: vec![AgyModelInfo {
                id: "claude-sonnet-4-6".to_owned(),
                name: "Claude Sonnet 4.6".to_owned(),
                efforts: Vec::new(),
                context_window: Some(1_000_000),
                is_default: true,
            }],
        });
        let adapter = base_adapter.with_catalog_backend(backend);

        // Before first install, roster_identity reports no installed client version.
        let before = adapter.roster_identity().await;
        assert_eq!(before.account.as_deref(), Some(account_key.as_str()));
        assert_eq!(before.client_version, None);

        // list_roster performs install + probe and stamps the resolved version without rejecting itself.
        let first = adapter.list_roster().await.expect("first-install list_roster must succeed");
        assert_eq!(first.rows.len(), 1);
        assert_eq!(first.rows[0].id, "claude-sonnet-4-6");
        assert_eq!(first.identity, RosterIdentity { account: Some(account_key.clone()), endpoint: None, client_version: Some("1.6.0".to_owned()) });

        // Background upgrade to 1.7.0 during a subsequent list_roster also returns the new resolved version.
        *version.lock().unwrap_or_else(PoisonError::into_inner) = "1.7.0".to_owned();
        let upgraded = adapter.list_roster().await.expect("upgraded list_roster must succeed");
        assert_eq!(upgraded.identity, RosterIdentity { account: Some(account_key), endpoint: None, client_version: Some("1.7.0".to_owned()) });
    }

    #[tokio::test]
    async fn per_account_model_cache_isolates_accounts_and_clears_on_switch() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let adapter = test_adapter(tmp.path().to_path_buf());

        let grant_a = test_grant("alice@example.com");
        let key_a = account_namespace_key(&grant_a).expect("key a");
        let grant_b = test_grant("bob@example.com");
        let key_b = account_namespace_key(&grant_b).expect("key b");
        assert_ne!(key_a, key_b);

        save_grant(&adapter.credential_file, &grant_a).await.expect("save grant a");
        let cfg_a = AgySessionConfig {
            session_id: "sess-a".to_owned(),
            models: vec![AgyModelInfo {
                id: "claude-acct-a".to_owned(),
                name: "Claude Acct A".to_owned(),
                efforts: Vec::new(),
                context_window: Some(256_000),
                is_default: true,
            }],
            active_model: Some("claude-acct-a".to_owned()),
            default_thought_level: None,
            thought_level_option_id: None,
            thought_levels: Vec::new(),
            plan_name: None,
        };
        let models_a = adapter.enrich_session_config(&cfg_a);
        adapter.store_rows_for_account(&key_a, &models_a, true).await;
        assert!(adapter.cached_row("claude-acct-a").is_some());

        // Switching to account B must clear account A's in-memory rows and never leak them.
        save_grant(&adapter.credential_file, &grant_b).await.expect("save grant b");
        let id_b = adapter.roster_identity().await;
        assert_eq!(id_b.account.as_deref(), Some(key_b.as_str()));
        assert!(adapter.cached_row("claude-acct-a").is_none(), "account A metadata must not leak to account B");
        assert!(adapter.cached_models().is_none());

        // Persisting account B's models stores them in a separate per-account file.
        let cfg_b = AgySessionConfig {
            session_id: "sess-b".to_owned(),
            models: vec![AgyModelInfo {
                id: "gemini-acct-b".to_owned(),
                name: "Gemini Acct B".to_owned(),
                efforts: Vec::new(),
                context_window: Some(128_000),
                is_default: true,
            }],
            active_model: Some("gemini-acct-b".to_owned()),
            default_thought_level: None,
            thought_level_option_id: None,
            thought_levels: Vec::new(),
            plan_name: None,
        };
        let models_b = adapter.enrich_session_config(&cfg_b);
        adapter.store_rows_for_account(&key_b, &models_b, true).await;
        assert!(adapter.cached_row("gemini-acct-b").is_some());
        assert!(adapter.cached_row("claude-acct-a").is_none());
        assert_ne!(adapter.model_cache_path_for_account(&key_a), adapter.model_cache_path_for_account(&key_b));

        // Switching back to account A reloads account A's cache and drops account B's rows.
        save_grant(&adapter.credential_file, &grant_a).await.expect("restore grant a");
        adapter.hydrate_model_cache().await;
        assert!(adapter.cached_row("claude-acct-a").is_some());
        assert!(adapter.cached_row("gemini-acct-b").is_none());
    }

    #[test]
    fn probe_and_codec_errors_classify_raw_diagnostics_and_redact_secrets() {
        let rpc_err = map_probe_rpc_error(AcpRpcError::Closed {
            exit_code: Some(1),
            stderr_tail: "HTTP 401 UNAUTHENTICATED Authorization: Bearer ya29.probe-secret-xyz".to_owned(),
        });
        assert_eq!(rpc_err.kind, ErrorKind::Auth);
        assert!(rpc_err.reauth_required);
        assert!(!rpc_err.message.contains("ya29.probe-secret-xyz"), "probe token leaked: {}", rpc_err.message);

        let codec = AntigravityCliCodec;
        let classified = codec.classify(&ErrorResponse {
            status: Some(500),
            headers: Vec::new(),
            body: b"upstream error Authorization: Bearer ya29.codec-secret-abc".to_vec(),
        });
        assert_eq!(classified.kind, ErrorKind::Transient);
        assert!(!classified.message.contains("ya29.codec-secret-abc"), "codec token leaked: {}", classified.message);
    }

    struct ScriptedUsageConnection {
        session_config: AgySessionConfig,
        incoming_tx: mpsc::UnboundedSender<super::super::acp_wire::AcpIncoming>,
        usage_size: u64,
    }

    #[async_trait]
    impl super::super::host::AcpConnection for ScriptedUsageConnection {
        async fn initialize(&self, _timeout: std::time::Duration) -> Result<Value, AcpRpcError> {
            Ok(json!({ "protocolVersion": 1 }))
        }

        async fn new_session_with_meta(
            &self,
            _cwd: &Path,
            _mcp_servers: Vec<Value>,
            _meta: Option<Value>,
            _timeout: std::time::Duration,
        ) -> Result<AgySessionConfig, AcpRpcError> {
            Ok(self.session_config.clone())
        }

        async fn set_model(&self, _session_id: &str, _model_id: &str, _timeout: std::time::Duration) -> Result<Value, AcpRpcError> {
            Ok(json!({}))
        }

        async fn set_config_option(&self, _session_id: &str, _config_id: &str, _value: &str, _timeout: std::time::Duration) -> Result<Value, AcpRpcError> {
            Ok(json!({}))
        }

        fn prompt(&self, session_id: &str, _blocks: &[super::super::reconcile::AcpContentBlock]) -> Result<super::super::host::PromptFuture, AcpRpcError> {
            let _ = self.incoming_tx.send(super::super::acp_wire::AcpIncoming::Update {
                session_id: session_id.to_owned(),
                update: super::super::acp_wire::AcpNotification::UsageUpdate { used: 12_345, size: self.usage_size, cost: None },
            });
            let _ = self.incoming_tx.send(super::super::acp_wire::AcpIncoming::Update {
                session_id: session_id.to_owned(),
                update: super::super::acp_wire::AcpNotification::TextChunk("ok".to_owned()),
            });
            Ok(Box::pin(async { Ok(super::super::acp_wire::PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }) }))
        }

        fn cancel(&self, _session_id: &str) -> Result<(), AcpRpcError> {
            Ok(())
        }

        fn respond_permission(&self, _rpc_id: Value, _decision: super::super::acp_wire::PermissionDecision, _options: &[Value]) -> Result<(), AcpRpcError> {
            Ok(())
        }

        fn stderr_tail(&self) -> String {
            String::new()
        }

        async fn shutdown(&self) {}
    }

    struct ScriptedUsageTransport {
        session_config: AgySessionConfig,
        sizes: std::sync::Mutex<std::collections::VecDeque<u64>>,
    }

    #[async_trait]
    impl super::super::host::AgyTransport for ScriptedUsageTransport {
        async fn start_session(&self, _params: &StepParams, _system_prompt: &str, _cwd: &Path) -> Result<super::super::host::StartedTransport, ProviderError> {
            let usage_size = self.sizes.lock().unwrap_or_else(PoisonError::into_inner).pop_front().unwrap_or(0);
            let (incoming_tx, acp_incoming) = mpsc::unbounded_channel();
            let (_mcp_tx, mcp_calls) = mpsc::unbounded_channel();
            Ok(super::super::host::StartedTransport {
                connection: Arc::new(ScriptedUsageConnection { session_config: self.session_config.clone(), incoming_tx, usage_size }),
                acp_incoming,
                mcp_bridge: None,
                mcp_calls,
                mcp_servers: Vec::new(),
            })
        }
    }

    /// The CLI passes a limit on at once, or after repeating it by itself: only the first is worth another run of it.
    #[tokio::test]
    async fn a_limit_the_cli_repeated_for_two_minutes_is_not_sent_again() {
        for (waited, retry) in [(Duration::ZERO, Some(true)), (CLI_RETRY_LOOP, Some(false))] {
            let (tx, rx) = mpsc::channel(1);
            let mut limit = ProviderError::new(ErrorKind::RateLimited, DeliveryState::Accepted);
            limit.should_retry = Some(true);
            tx.send(Err(limit)).await.unwrap();
            let mut stream = AntigravityCliStream::new(rx, CancellationToken::new(), false);
            stream.began = stream.began.checked_sub(waited).unwrap();
            let error = stream.next().await.unwrap().unwrap_err();
            assert_eq!(error.should_retry, retry, "{waited:?}");
        }
    }

    async fn drain_stream_expect_completed(mut stream: Box<dyn ModelStream>) {
        let mut saw_completed = false;
        while let Some(item) = stream.next().await {
            let event = item.expect("stream event must succeed");
            if matches!(event, StreamEvent::Completed { .. }) {
                saw_completed = true;
            }
        }
        assert!(saw_completed, "expected StreamEvent::Completed before stream closed");
    }

    async fn read_account_cache_json(adapter: &AntigravityCliAdapter, account_key: &str) -> Option<Value> {
        let path = adapter.model_cache_path_for_account(account_key);
        let raw = adapter
            .credential_file
            .io()
            .read_job(move |lane| match mixdog_fsio::read_to_string(lane, &path) {
                Ok(s) => Ok(Some(s)),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(err) => Err(err),
            })
            .await
            .ok()
            .flatten()?;
        serde_json::from_str::<Value>(&raw).ok()
    }

    async fn wait_for_persisted_runtime_window(adapter: &AntigravityCliAdapter, account_key: &str, model_id: &str, expected_window: u64) -> Value {
        for _ in 0..80 {
            let mem_ok = adapter.cached_row(model_id).and_then(|r| r.get("context_window").and_then(Value::as_u64)) == Some(expected_window);
            if mem_ok
                && let Some(disk) = read_account_cache_json(adapter, account_key).await
                && disk.get("models").and_then(Value::as_array).is_some_and(|models| {
                    models.iter().any(|entry| {
                        entry.get("id").and_then(Value::as_str) == Some(model_id)
                            && entry.get("context_window").and_then(Value::as_u64) == Some(expected_window)
                            && entry.get("contextWindow").and_then(Value::as_u64) == Some(expected_window)
                            && entry.get("maxContextWindow").and_then(Value::as_u64) == Some(expected_window)
                    })
                })
            {
                return disk;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("timed out waiting for runtime window {expected_window} for {model_id} to persist to disk");
    }

    #[tokio::test]
    async fn attempt_records_runtime_usage_update_window_for_account_and_model_only() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let grant_a = test_grant("runtime-a@example.com");
        let key_a = account_namespace_key(&grant_a).expect("key a");
        let grant_b = test_grant("runtime-b@example.com");
        let key_b = account_namespace_key(&grant_b).expect("key b");

        let models = vec![
            AgyModelInfo {
                id: "claude-sonnet-5-5".to_owned(),
                name: "Claude Sonnet 5.5".to_owned(),
                efforts: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
                context_window: None,
                is_default: true,
            },
            AgyModelInfo {
                id: "gemini-4-neon".to_owned(),
                name: "Gemini 4 Neon".to_owned(),
                efforts: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
                context_window: Some(1_048_576),
                is_default: false,
            },
        ];
        let session_config = AgySessionConfig {
            session_id: "sess-runtime".to_owned(),
            models: models.clone(),
            active_model: Some("claude-sonnet-5-5".to_owned()),
            default_thought_level: None,
            thought_level_option_id: Some("thought_level".to_owned()),
            thought_levels: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
            plan_name: None,
        };

        let base_adapter = test_adapter(tmp.path().to_path_buf());
        save_grant(&base_adapter.credential_file, &grant_a).await.expect("save grant a");
        let backend = Arc::new(FakeCatalogBackend {
            data_dir: tmp.path().to_path_buf(),
            io: base_adapter.credential_file.io(),
            grant: grant_a.clone(),
            account_key: key_a.clone(),
            version: Arc::new(std::sync::Mutex::new("1.6.0".to_owned())),
            models,
        });
        let transport = Arc::new(ScriptedUsageTransport { session_config, sizes: std::sync::Mutex::new(std::collections::VecDeque::from([524_288, 0])) });
        let pool = Arc::new(AgyHostPool::with_transport(AgyHostTimers::default(), transport));
        let adapter = base_adapter.with_catalog_backend(backend).with_pool(pool);

        let listed = adapter.list_roster().await.expect("initial list_roster");
        assert_eq!(listed.rows.len(), 2);

        let req = Arc::new(ModelRequest {
            model: "claude-sonnet-5-5".to_owned(),
            messages: vec![mixdog_core_api::domain::provider::Message::new(
                mixdog_core_api::domain::provider::Role::User,
                mixdog_core_api::domain::provider::Content::Text("hello".into()),
            )],
            tools: Vec::new(),
            options: RequestOptions::default(),
        });
        let stream = adapter.attempt(Arc::clone(&req)).await.expect("attempt 1");
        drain_stream_expect_completed(stream).await;

        // Verify the runtime window persisted to disk BEFORE any subsequent list_roster can mask failures.
        let disk = wait_for_persisted_runtime_window(&adapter, &key_a, "claude-sonnet-5-5", 524_288).await;
        assert_eq!(disk.get("version").and_then(Value::as_u64), Some(MODEL_CACHE_VERSION));
        assert_eq!(disk.get("accountKey").and_then(Value::as_str), Some(key_a.as_str()));
        let disk_models = disk.get("models").and_then(Value::as_array).expect("disk models array");
        let disk_sibling = disk_models.iter().find(|entry| entry.get("id").and_then(Value::as_str) == Some("gemini-4-neon")).expect("disk sibling");
        assert_eq!(disk_sibling.get("contextWindow").and_then(Value::as_u64), Some(1_048_576));
        assert_eq!(disk_sibling.get("context_window"), None);

        // Cold hydration directly from the runtime-persisted file (before any relist) must observe 524_288.
        let cold_reader = test_adapter(tmp.path().to_path_buf());
        cold_reader.hydrate_model_cache().await;
        let cold_claude = cold_reader.cached_row("claude-sonnet-5-5").expect("cold hydrated claude");
        assert_eq!(cold_claude.get("context_window").and_then(Value::as_u64), Some(524_288));
        assert_eq!(cold_claude.get("contextWindow").and_then(Value::as_u64), Some(524_288));
        assert_eq!(cold_claude.get("maxContextWindow").and_then(Value::as_u64), Some(524_288));

        let updated = adapter.cached_row("claude-sonnet-5-5").expect("claude cached row");
        assert_eq!(updated.get("context_window").and_then(Value::as_u64), Some(524_288));
        assert_eq!(updated.get("contextWindow").and_then(Value::as_u64), Some(524_288));
        assert_eq!(updated.get("maxContextWindow").and_then(Value::as_u64), Some(524_288));

        // Sibling model on the same account must remain untouched.
        let sibling = adapter.cached_row("gemini-4-neon").expect("gemini cached row");
        assert_eq!(sibling.get("contextWindow").and_then(Value::as_u64), Some(1_048_576));
        assert_eq!(sibling.get("context_window"), None);

        // Re-recording the identical window is a no-op (no disk write scheduled).
        assert!(
            record_runtime_window_in_memory(
                &adapter.cache,
                &adapter.id,
                &adapter.listing,
                &key_a,
                RuntimeWindowReport { model_id: "claude-sonnet-5-5", window: 524_288, default_model_hint: None },
                || None,
            )
            .is_none()
        );

        // A subsequent step reporting size=0 must not overwrite the live window.
        let stream2 = adapter.attempt(req).await.expect("attempt 2");
        drain_stream_expect_completed(stream2).await;
        let after_zero = adapter.cached_row("claude-sonnet-5-5").expect("claude after zero");
        assert_eq!(after_zero.get("context_window").and_then(Value::as_u64), Some(524_288));
        assert_eq!(after_zero.get("contextWindow").and_then(Value::as_u64), Some(524_288));

        // Subsequent list_roster for the same account preserves the live runtime window over a missing-window probe.
        let relisted = adapter.list_roster().await.expect("relist same account");
        let relisted_claude = relisted.rows.iter().find(|r| r.id == "claude-sonnet-5-5").expect("relisted claude");
        assert_eq!(relisted_claude.context_window, Some(524_288));

        // Switching to account B must not leak account A's runtime window.
        save_grant(&adapter.credential_file, &grant_b).await.expect("save grant b");
        let _ = adapter.roster_identity().await;
        assert!(adapter.cached_row("claude-sonnet-5-5").is_none());

        // Switching back to account A re-hydrates the persisted runtime window from disk.
        save_grant(&adapter.credential_file, &grant_a).await.expect("restore grant a");
        adapter.hydrate_model_cache().await;
        let rehydrated = adapter.cached_row("claude-sonnet-5-5").expect("rehydrated claude");
        assert_eq!(rehydrated.get("context_window").and_then(Value::as_u64), Some(524_288));
        assert_eq!(rehydrated.get("contextWindow").and_then(Value::as_u64), Some(524_288));
        assert_eq!(rehydrated.get("maxContextWindow").and_then(Value::as_u64), Some(524_288));
        assert_ne!(key_a, key_b);
    }

    #[tokio::test]
    async fn runtime_window_for_stale_account_does_not_bleed_after_account_switch() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let adapter = test_adapter(tmp.path().to_path_buf());
        let grant_a = test_grant("stale-a@example.com");
        let key_a = account_namespace_key(&grant_a).expect("key a");
        let grant_b = test_grant("active-b@example.com");
        let key_b = account_namespace_key(&grant_b).expect("key b");

        let cfg_b = AgySessionConfig {
            session_id: "sess-b".to_owned(),
            models: vec![AgyModelInfo {
                id: "claude-sonnet-5-5".to_owned(),
                name: "Claude Sonnet 5.5".to_owned(),
                efforts: Vec::new(),
                context_window: Some(1_000_000),
                is_default: true,
            }],
            active_model: Some("claude-sonnet-5-5".to_owned()),
            default_thought_level: None,
            thought_level_option_id: None,
            thought_levels: Vec::new(),
            plan_name: None,
        };
        let models_b = adapter.enrich_session_config(&cfg_b);
        adapter.store_rows_for_account(&key_b, &models_b, false).await;

        let persist = record_runtime_window_in_memory(
            &adapter.cache,
            &adapter.id,
            &adapter.listing,
            &key_a,
            RuntimeWindowReport { model_id: "claude-sonnet-5-5", window: 300_000, default_model_hint: None },
            || None,
        );
        assert!(persist.is_none(), "stale account runtime window must be ignored");
        let row_b = adapter.cached_row("claude-sonnet-5-5").expect("account B row intact");
        assert_eq!(row_b.get("contextWindow").and_then(Value::as_u64), Some(1_000_000));
        assert_eq!(row_b.get("context_window"), None);
    }

    #[tokio::test]
    async fn cold_hydration_repairs_legacy_clamped_cache_and_preserves_v2_provider_windows() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let setup = test_adapter(tmp.path().to_path_buf());
        let grant = test_grant("legacy-cache@example.com");
        let account_key = account_namespace_key(&grant).expect("account key");
        save_grant(&setup.credential_file, &grant).await.expect("save grant");

        let cache_path = setup.model_cache_path_for_account(&account_key);
        let legacy_payload = json!({
            "provider": PROVIDER_ID,
            "accountKey": account_key,
            "models": [
                { "id": "claude-sonnet-5-5", "provider": PROVIDER_ID, "contextWindow": 256_000, "maxContextWindow": 256_000 },
                { "id": "gpt-oss-120b-medium", "provider": PROVIDER_ID, "contextWindow": 128_000, "maxContextWindow": 128_000 },
                { "id": "claude-sonnet-4-6", "provider": PROVIDER_ID, "contextWindow": 64_000, "maxContextWindow": 64_000 },
                { "id": "custom-model", "provider": PROVIDER_ID, "contextWindow": 400_000 }
            ]
        })
        .to_string();
        setup
            .credential_file
            .io()
            .write_required({
                let path = cache_path.clone();
                let bytes = legacy_payload.clone().into_bytes();
                move |lane| mixdog_fsio::write(lane, &path, &bytes)
            })
            .await
            .expect("write legacy cache");

        let legacy_reader = test_adapter(tmp.path().to_path_buf());
        legacy_reader.hydrate_model_cache().await;
        let repaired = legacy_reader.cached_row("claude-sonnet-5-5").expect("repaired legacy row");
        assert_eq!(repaired.get("contextWindow").and_then(Value::as_u64), guess_context_window("claude-sonnet-5-5", PROVIDER_ID));
        assert_eq!(repaired.get("maxContextWindow").and_then(Value::as_u64), guess_context_window("claude-sonnet-5-5", PROVIDER_ID));
        assert_eq!(repaired.get("context_window"), None, "legacy repair must not fabricate a live runtime field");
        let repaired_gpt = legacy_reader.cached_row("gpt-oss-120b-medium").expect("repaired gpt-oss row");
        assert_eq!(repaired_gpt.get("contextWindow").and_then(Value::as_u64), guess_context_window("gpt-oss-120b-medium", PROVIDER_ID));
        assert_eq!(repaired_gpt.get("maxContextWindow").and_then(Value::as_u64), guess_context_window("gpt-oss-120b-medium", PROVIDER_ID));
        let smaller_valid = legacy_reader.cached_row("claude-sonnet-4-6").expect("smaller valid legacy row");
        assert_eq!(smaller_valid.get("contextWindow").and_then(Value::as_u64), Some(64_000), "valid smaller legacy window must not be inflated");
        assert_eq!(smaller_valid.get("maxContextWindow").and_then(Value::as_u64), Some(64_000));
        let custom = legacy_reader.cached_row("custom-model").expect("custom legacy row");
        assert_eq!(custom.get("contextWindow").and_then(Value::as_u64), Some(400_000));

        // Legacy hydration must not rewrite the file on disk.
        let still_legacy = legacy_reader
            .credential_file
            .io()
            .read_job({
                let path = cache_path.clone();
                move |lane| mixdog_fsio::read_to_string(lane, &path)
            })
            .await
            .expect("read legacy cache");
        assert_eq!(still_legacy, legacy_payload);

        // A v2 cache preserves explicit provider-reported windows verbatim (even when equal to legacy cap values).
        let v2_payload = json!({
            "version": MODEL_CACHE_VERSION,
            "provider": PROVIDER_ID,
            "accountKey": account_key,
            "models": [
                { "id": "claude-sonnet-5-5", "provider": PROVIDER_ID, "context_window": 256_000, "contextWindow": 256_000, "maxContextWindow": 256_000 }
            ]
        })
        .to_string();
        setup
            .credential_file
            .io()
            .write_required({
                let path = cache_path;
                let bytes = v2_payload.into_bytes();
                move |lane| mixdog_fsio::write(lane, &path, &bytes)
            })
            .await
            .expect("write v2 cache");

        let fresh_reader = test_adapter(tmp.path().to_path_buf());
        fresh_reader.hydrate_model_cache().await;
        let preserved = fresh_reader.cached_row("claude-sonnet-5-5").expect("v2 row");
        assert_eq!(preserved.get("context_window").and_then(Value::as_u64), Some(256_000));
        assert_eq!(preserved.get("contextWindow").and_then(Value::as_u64), Some(256_000));
        assert_eq!(preserved.get("maxContextWindow").and_then(Value::as_u64), Some(256_000));
    }

    #[tokio::test]
    async fn late_disk_write_cannot_overwrite_newer_runtime_report() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let adapter = test_adapter(tmp.path().to_path_buf());
        let grant = test_grant("write-order@example.com");
        let account_key = account_namespace_key(&grant).expect("account key");
        save_grant(&adapter.credential_file, &grant).await.expect("save grant");

        let cfg = AgySessionConfig {
            session_id: "sess-order".to_owned(),
            models: vec![AgyModelInfo {
                id: "gemini-4-neon".to_owned(),
                name: "Gemini 4 Neon".to_owned(),
                efforts: Vec::new(),
                context_window: None,
                is_default: true,
            }],
            active_model: Some("gemini-4-neon".to_owned()),
            default_thought_level: None,
            thought_level_option_id: None,
            thought_levels: Vec::new(),
            plan_name: None,
        };
        let models = adapter.enrich_session_config(&cfg);
        adapter.store_rows_for_account(&account_key, &models, true).await;

        let (older_seq, older_snapshot) = record_runtime_window_in_memory(
            &adapter.cache,
            &adapter.id,
            &adapter.listing,
            &account_key,
            RuntimeWindowReport { model_id: "gemini-4-neon", window: 524_288, default_model_hint: None },
            || None,
        )
        .expect("older runtime report");
        let (newer_seq, newer_snapshot) = record_runtime_window_in_memory(
            &adapter.cache,
            &adapter.id,
            &adapter.listing,
            &account_key,
            RuntimeWindowReport { model_id: "gemini-4-neon", window: 1_048_576, default_model_hint: None },
            || None,
        )
        .expect("newer runtime report");

        let wrote_newer = persist_model_cache_if_current(
            &adapter.cache,
            &adapter.cache_write_lock,
            &adapter.data_dir,
            &adapter.credential_file.io(),
            &account_key,
            newer_seq,
            &newer_snapshot,
        )
        .await
        .expect("persist newer");
        assert!(wrote_newer);

        let wrote_older = persist_model_cache_if_current(
            &adapter.cache,
            &adapter.cache_write_lock,
            &adapter.data_dir,
            &adapter.credential_file.io(),
            &account_key,
            older_seq,
            &older_snapshot,
        )
        .await
        .expect("skip stale write");
        assert!(!wrote_older, "late disk write must be skipped when a newer report exists");

        let reader = test_adapter(tmp.path().to_path_buf());
        reader.hydrate_model_cache().await;
        let row = reader.cached_row("gemini-4-neon").expect("hydrated row");
        assert_eq!(row.get("context_window").and_then(Value::as_u64), Some(1_048_576));
        assert_eq!(row.get("contextWindow").and_then(Value::as_u64), Some(1_048_576));
        assert_eq!(row.get("maxContextWindow").and_then(Value::as_u64), Some(1_048_576));
    }

    #[tokio::test]
    async fn attempt_records_runtime_window_under_resolved_concrete_model_and_resolves_aliases() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let grant = test_grant("alias-runtime@example.com");
        let account_key = account_namespace_key(&grant).expect("account key");

        let models = vec![
            AgyModelInfo {
                id: "claude-sonnet-5-5".to_owned(),
                name: "Claude Sonnet 5.5".to_owned(),
                efforts: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
                context_window: None,
                is_default: true,
            },
            AgyModelInfo {
                id: "gemini-4-neon-high".to_owned(),
                name: "Gemini 4 Neon High".to_owned(),
                efforts: Vec::new(),
                context_window: None,
                is_default: false,
            },
            AgyModelInfo {
                id: "gemini-4-neon-medium".to_owned(),
                name: "Gemini 4 Neon Medium".to_owned(),
                efforts: Vec::new(),
                context_window: Some(1_048_576),
                is_default: false,
            },
        ];
        let session_config = AgySessionConfig {
            session_id: "sess-alias".to_owned(),
            models: models.clone(),
            active_model: Some("claude-sonnet-5-5".to_owned()),
            default_thought_level: None,
            thought_level_option_id: Some("thought_level".to_owned()),
            thought_levels: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
            plan_name: None,
        };

        let base_adapter = test_adapter(tmp.path().to_path_buf());
        save_grant(&base_adapter.credential_file, &grant).await.expect("save grant");
        let backend = Arc::new(FakeCatalogBackend {
            data_dir: tmp.path().to_path_buf(),
            io: base_adapter.credential_file.io(),
            grant: grant.clone(),
            account_key: account_key.clone(),
            version: Arc::new(std::sync::Mutex::new("1.6.0".to_owned())),
            models,
        });
        let transport = Arc::new(ScriptedUsageTransport { session_config, sizes: std::sync::Mutex::new(std::collections::VecDeque::from([524_288, 786_432])) });
        let pool = Arc::new(AgyHostPool::with_transport(AgyHostTimers::default(), transport));
        let adapter = base_adapter.with_catalog_backend(backend).with_pool(pool);
        let listed = adapter.list_models().await.expect("initial model list");
        let neon = listed.iter().find(|model| model.id == "gemini-4-neon").expect("grouped tiers");
        assert_eq!(neon.reasoning_levels, ["medium", "high"]);
        assert_eq!(neon.default_reasoning_level.as_deref(), Some("high"));
        assert_eq!(listed.len(), 2);

        // 1. Requesting "default" records runtime size under the concrete active model ("claude-sonnet-5-5").
        let default_req = Arc::new(ModelRequest {
            model: "default".to_owned(),
            messages: vec![mixdog_core_api::domain::provider::Message::new(
                mixdog_core_api::domain::provider::Role::User,
                mixdog_core_api::domain::provider::Content::Text("hello default".into()),
            )],
            tools: Vec::new(),
            options: RequestOptions::default(),
        });
        let stream1 = adapter.attempt(default_req).await.expect("attempt default");
        drain_stream_expect_completed(stream1).await;
        let disk1 = wait_for_persisted_runtime_window(&adapter, &account_key, "claude-sonnet-5-5", 524_288).await;
        assert_eq!(disk1.get("activeModel").and_then(Value::as_str), Some("claude-sonnet-5-5"));
        assert!(
            !disk1.get("models").and_then(Value::as_array).expect("models").iter().any(|entry| entry.get("id").and_then(Value::as_str) == Some("default")),
            "must not store alias 'default' as a concrete cached model row"
        );
        for alias in ["claude-sonnet-5-5", "default", "claude-sonnet-5-5-high"] {
            let row = adapter.cached_row(alias).expect("alias row");
            assert_eq!(row.get("id").and_then(Value::as_str), Some("claude-sonnet-5-5"), "alias={alias}");
            assert_eq!(row.get("context_window").and_then(Value::as_u64), Some(524_288), "alias={alias}");
        }

        // 2. Requesting bare "gemini-4-neon" resolves to concrete "gemini-4-neon-high" without bleeding into "-medium".
        let bare_req = Arc::new(ModelRequest {
            model: "gemini-4-neon".to_owned(),
            messages: vec![mixdog_core_api::domain::provider::Message::new(
                mixdog_core_api::domain::provider::Role::User,
                mixdog_core_api::domain::provider::Content::Text("hello bare".into()),
            )],
            tools: Vec::new(),
            options: RequestOptions::default(),
        });
        let stream2 = adapter.attempt(bare_req).await.expect("attempt bare");
        drain_stream_expect_completed(stream2).await;
        let disk2 = wait_for_persisted_runtime_window(&adapter, &account_key, "gemini-4-neon-high", 786_432).await;
        assert_eq!(disk2.get("activeModel").and_then(Value::as_str), Some("claude-sonnet-5-5"));
        assert!(
            !disk2
                .get("models")
                .and_then(Value::as_array)
                .expect("models")
                .iter()
                .any(|entry| entry.get("id").and_then(Value::as_str) == Some("gemini-4-neon")),
            "must record concrete suffixed model id rather than bare alias"
        );
        for alias in ["gemini-4-neon-high", "gemini-4-neon"] {
            let row = adapter.cached_row(alias).expect("gemini alias row");
            assert_eq!(row.get("id").and_then(Value::as_str), Some("gemini-4-neon-high"), "alias={alias}");
            assert_eq!(row.get("context_window").and_then(Value::as_u64), Some(786_432), "alias={alias}");
        }
        let sibling = adapter.cached_row("gemini-4-neon-medium").expect("medium sibling");
        assert_eq!(sibling.get("contextWindow").and_then(Value::as_u64), Some(1_048_576));
        assert_eq!(sibling.get("context_window"), None);

        // 3. Cold hydration preserves alias lookups across restarts.
        let restarted = test_adapter(tmp.path().to_path_buf());
        restarted.hydrate_model_cache().await;
        assert_eq!(restarted.cached_row("default").and_then(|r| r.get("context_window").and_then(Value::as_u64)), Some(524_288));
        assert_eq!(restarted.cached_row("claude-sonnet-5-5-high").and_then(|r| r.get("context_window").and_then(Value::as_u64)), Some(524_288));
        assert_eq!(restarted.cached_row("gemini-4-neon").and_then(|r| r.get("context_window").and_then(Value::as_u64)), Some(786_432));
        assert_eq!(restarted.cached_row("gemini-4-neon").unwrap()["reasoningLevels"], json!(["medium", "high"]));
        assert!(restarted.cached_row("gemini-4-neon-medium").is_some_and(|r| r.get("context_window").is_none()));
    }

    struct DelayedProbeBackend {
        data_dir: PathBuf,
        grant: AntigravityCliGrant,
        account_key: String,
        models: Vec<AgyModelInfo>,
        probe_started: Arc<tokio::sync::Notify>,
        release_probe: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl CatalogBackend for DelayedProbeBackend {
        async fn prepare(&self) -> Result<PreparedAccount, ProviderError> {
            Ok(PreparedAccount {
                grant: self.grant.clone(),
                account_key: self.account_key.clone(),
                gemini_dir: self.data_dir.join("runtime").join(&self.account_key),
                binary: self.data_dir.join("fake-agy"),
                binary_version: Some("1.6.0".to_owned()),
            })
        }

        async fn probe(&self, _binary: PathBuf, _gemini_dir: PathBuf) -> Result<AgySessionConfig, ProviderError> {
            self.probe_started.notify_one();
            self.release_probe.notified().await;
            Ok(AgySessionConfig {
                session_id: "probe-delayed".to_owned(),
                models: self.models.clone(),
                active_model: self.models.first().map(|m| m.id.clone()),
                default_thought_level: None,
                thought_level_option_id: None,
                thought_levels: Vec::new(),
                plan_name: None,
            })
        }
    }

    #[tokio::test]
    async fn delayed_probe_from_previous_account_cannot_clobber_active_account() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let grant_a = test_grant("delayed-a@example.com");
        let key_a = account_namespace_key(&grant_a).expect("key a");
        let grant_b = test_grant("delayed-b@example.com");
        let key_b = account_namespace_key(&grant_b).expect("key b");

        let probe_started = Arc::new(tokio::sync::Notify::new());
        let release_probe = Arc::new(tokio::sync::Notify::new());
        let models_a = vec![AgyModelInfo {
            id: "claude-acct-a".to_owned(),
            name: "Claude Acct A".to_owned(),
            efforts: Vec::new(),
            context_window: Some(500_000),
            is_default: true,
        }];

        let base_adapter = test_adapter(tmp.path().to_path_buf());
        save_grant(&base_adapter.credential_file, &grant_a).await.expect("save grant a");
        let backend = Arc::new(DelayedProbeBackend {
            data_dir: tmp.path().to_path_buf(),
            grant: grant_a.clone(),
            account_key: key_a.clone(),
            models: models_a.clone(),
            probe_started: Arc::clone(&probe_started),
            release_probe: Arc::clone(&release_probe),
        });
        let adapter = Arc::new(base_adapter.with_catalog_backend(backend));

        let delayed_task = tokio::spawn({
            let adapter = Arc::clone(&adapter);
            async move { adapter.list_roster().await }
        });
        probe_started.notified().await;

        // Switch signed-in account to B while A's probe is still in flight.
        save_grant(&adapter.credential_file, &grant_b).await.expect("save grant b");
        let id_b = adapter.roster_identity().await;
        assert_eq!(id_b.account.as_deref(), Some(key_b.as_str()));
        let cfg_b = AgySessionConfig {
            session_id: "sess-b".to_owned(),
            models: vec![AgyModelInfo {
                id: "gemini-acct-b".to_owned(),
                name: "Gemini Acct B".to_owned(),
                efforts: Vec::new(),
                context_window: Some(1_048_576),
                is_default: true,
            }],
            active_model: Some("gemini-acct-b".to_owned()),
            default_thought_level: None,
            thought_level_option_id: None,
            thought_levels: Vec::new(),
            plan_name: None,
        };
        let enriched_b = adapter.enrich_session_config(&cfg_b);
        adapter.store_rows_for_account(&key_b, &enriched_b, true).await;

        // Release A's delayed probe and ensure active account B stays intact.
        release_probe.notify_one();
        assert!(delayed_task.await.expect("join delayed task").is_err(), "stale roster must not be published");

        assert_eq!(read_lock(&adapter.cache).account_key.as_deref(), Some(key_b.as_str()));
        assert_eq!(adapter.cached_row("gemini-acct-b").and_then(|r| r.get("contextWindow").and_then(Value::as_u64)), Some(1_048_576));
        assert!(adapter.cached_row("claude-acct-a").is_none(), "delayed probe from A must not appear under active B");
        assert_eq!(adapter.cached_models().map(|m| m.into_iter().map(|r| r.id).collect::<Vec<_>>()), Some(vec!["gemini-acct-b".to_owned()]));
        assert!(read_account_cache_json(&adapter, &key_a).await.is_none(), "stale delayed probe must not persist A's disk cache");

        // Direct store_rows_for_account for inactive A must also refuse to clobber active B.
        let cfg_a =
            AgySessionConfig { session_id: "sess-a".to_owned(), models: models_a, active_model: Some("claude-acct-a".to_owned()), ..Default::default() };
        let enriched_a = adapter.enrich_session_config(&cfg_a);
        adapter.store_rows_for_account(&key_a, &enriched_a, true).await;
        assert_eq!(read_lock(&adapter.cache).account_key.as_deref(), Some(key_b.as_str()));
        assert!(adapter.cached_row("gemini-acct-b").is_some());
        assert!(adapter.cached_row("claude-acct-a").is_none());
    }

    struct MutableCatalogBackend {
        data_dir: PathBuf,
        grant: AntigravityCliGrant,
        account_key: String,
        models: Arc<std::sync::Mutex<Vec<AgyModelInfo>>>,
    }

    #[async_trait]
    impl CatalogBackend for MutableCatalogBackend {
        async fn prepare(&self) -> Result<PreparedAccount, ProviderError> {
            Ok(PreparedAccount {
                grant: self.grant.clone(),
                account_key: self.account_key.clone(),
                gemini_dir: self.data_dir.join("runtime").join(&self.account_key),
                binary: self.data_dir.join("fake-agy"),
                binary_version: Some("1.6.0".to_owned()),
            })
        }

        async fn probe(&self, _binary: PathBuf, _gemini_dir: PathBuf) -> Result<AgySessionConfig, ProviderError> {
            let models = self.models.lock().unwrap_or_else(PoisonError::into_inner).clone();
            Ok(AgySessionConfig {
                session_id: "probe-mutable".to_owned(),
                active_model: models.first().map(|m| m.id.clone()),
                models,
                default_thought_level: None,
                thought_level_option_id: Some("thought_level".to_owned()),
                thought_levels: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
                plan_name: None,
            })
        }
    }

    #[tokio::test]
    async fn fresh_explicit_provider_window_overrides_cached_runtime_window_across_refresh_and_restart() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let grant = test_grant("fresh-override@example.com");
        let account_key = account_namespace_key(&grant).expect("account key");

        let initial_models = vec![AgyModelInfo {
            id: "claude-sonnet-5-5".to_owned(),
            name: "Claude Sonnet 5.5".to_owned(),
            efforts: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
            context_window: None,
            is_default: true,
        }];
        let models_handle = Arc::new(std::sync::Mutex::new(initial_models.clone()));
        let session_config = AgySessionConfig {
            session_id: "sess-override".to_owned(),
            models: initial_models,
            active_model: Some("claude-sonnet-5-5".to_owned()),
            default_thought_level: None,
            thought_level_option_id: Some("thought_level".to_owned()),
            thought_levels: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
            plan_name: None,
        };

        let base_adapter = test_adapter(tmp.path().to_path_buf());
        save_grant(&base_adapter.credential_file, &grant).await.expect("save grant");
        let backend = Arc::new(MutableCatalogBackend {
            data_dir: tmp.path().to_path_buf(),
            grant: grant.clone(),
            account_key: account_key.clone(),
            models: Arc::clone(&models_handle),
        });
        let transport =
            Arc::new(ScriptedUsageTransport { session_config, sizes: std::sync::Mutex::new(std::collections::VecDeque::from([524_288, 300_000, 320_000])) });
        let pool = Arc::new(AgyHostPool::with_transport(AgyHostTimers::default(), transport));
        let adapter = base_adapter.with_catalog_backend(Arc::clone(&backend) as Arc<dyn CatalogBackend>).with_pool(pool);

        adapter.list_roster().await.expect("initial list_roster");
        let req = Arc::new(ModelRequest {
            model: "claude-sonnet-5-5".to_owned(),
            messages: vec![mixdog_core_api::domain::provider::Message::new(
                mixdog_core_api::domain::provider::Role::User,
                mixdog_core_api::domain::provider::Content::Text("hello".into()),
            )],
            tools: Vec::new(),
            options: RequestOptions::default(),
        });

        // 1. Same-process refresh with a fresh explicit provider window must beat an older runtime report.
        drain_stream_expect_completed(adapter.attempt(Arc::clone(&req)).await.expect("attempt 1")).await;
        wait_for_persisted_runtime_window(&adapter, &account_key, "claude-sonnet-5-5", 524_288).await;

        models_handle.lock().unwrap_or_else(PoisonError::into_inner)[0].context_window = Some(1_048_576);
        let refreshed = adapter.list_roster().await.expect("refresh explicit same process");
        assert_eq!(refreshed.rows[0].context_window, Some(1_048_576));
        let row_after_refresh = adapter.cached_row("claude-sonnet-5-5").expect("refreshed row");
        assert_eq!(row_after_refresh.get("contextWindow").and_then(Value::as_u64), Some(1_048_576));
        assert_eq!(row_after_refresh.get("context_window"), None, "stale runtime context_window must be cleared by fresh explicit provider data");
        let disk_after_refresh = read_account_cache_json(&adapter, &account_key).await.expect("disk after refresh");
        let disk_entry = &disk_after_refresh.get("models").and_then(Value::as_array).expect("models")[0];
        assert_eq!(disk_entry.get("contextWindow").and_then(Value::as_u64), Some(1_048_576));
        assert_eq!(disk_entry.get("context_window"), None);

        // 2. Across restart: cold hydration serves persisted runtime window, then a fresh explicit probe replaces it.
        drain_stream_expect_completed(adapter.attempt(Arc::clone(&req)).await.expect("attempt 2")).await;
        wait_for_persisted_runtime_window(&adapter, &account_key, "claude-sonnet-5-5", 300_000).await;

        let restarted = test_adapter(tmp.path().to_path_buf()).with_catalog_backend(Arc::clone(&backend) as Arc<dyn CatalogBackend>);
        restarted.hydrate_model_cache().await;
        assert_eq!(restarted.cached_row("claude-sonnet-5-5").and_then(|r| r.get("context_window").and_then(Value::as_u64)), Some(300_000));

        models_handle.lock().unwrap_or_else(PoisonError::into_inner)[0].context_window = Some(1_000_000);
        let refreshed_restart = restarted.list_roster().await.expect("refresh explicit after restart");
        assert_eq!(refreshed_restart.rows[0].context_window, Some(1_000_000));
        let restarted_row = restarted.cached_row("claude-sonnet-5-5").expect("restarted refreshed row");
        assert_eq!(restarted_row.get("contextWindow").and_then(Value::as_u64), Some(1_000_000));
        assert_eq!(restarted_row.get("context_window"), None);

        // A missing window is not evidence that the last measured limit changed.
        drain_stream_expect_completed(adapter.attempt(req).await.expect("attempt 3")).await;
        wait_for_persisted_runtime_window(&adapter, &account_key, "claude-sonnet-5-5", 320_000).await;

        let restarted_missing = test_adapter(tmp.path().to_path_buf()).with_catalog_backend(backend as Arc<dyn CatalogBackend>);
        wait_for_persisted_runtime_window(&restarted_missing, &account_key, "claude-sonnet-5-5", 320_000).await;

        models_handle.lock().unwrap_or_else(PoisonError::into_inner)[0].context_window = None;
        let refreshed_missing = restarted_missing.list_roster().await.expect("refresh missing after restart");
        assert_eq!(refreshed_missing.rows[0].context_window, Some(320_000));
        assert_eq!(restarted_missing.cached_row("claude-sonnet-5-5").and_then(|r| r.get("context_window").and_then(Value::as_u64)), Some(320_000));
    }

    async fn write_cache_file(adapter: &AntigravityCliAdapter, account_key: &str, payload: Value) {
        let path = adapter.model_cache_path_for_account(account_key);
        let bytes = payload.to_string().into_bytes();
        adapter.credential_file.io().write_required(move |lane| mixdog_fsio::write(lane, &path, &bytes)).await.expect("write cache payload");
    }

    #[tokio::test]
    async fn disabled_models_are_filtered_from_session_listing_and_hydrated_disk_cache() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base_adapter = test_adapter(tmp.path().to_path_buf());
        let grant = test_grant("disabled-filter@example.com");
        let account_key = account_namespace_key(&grant).expect("account key");
        save_grant(&base_adapter.credential_file, &grant).await.expect("save grant");

        let model = |id: &str, name: &str, efforts: &[&str], ctx: u64, is_default: bool| AgyModelInfo {
            id: id.to_owned(),
            name: name.to_owned(),
            efforts: efforts.iter().map(|s| (*s).to_owned()).collect(),
            context_window: Some(ctx),
            is_default,
        };
        let backend = Arc::new(FakeCatalogBackend {
            data_dir: tmp.path().to_path_buf(),
            io: base_adapter.credential_file.io(),
            grant,
            account_key: account_key.clone(),
            version: Arc::new(std::sync::Mutex::new("1.5.31".to_owned())),
            models: vec![
                model("gemini-4-carbon-disabled", "Gemini 4 Carbon", &[], 1_048_576, false),
                model("gemini-4-neon", "Gemini 4 Neon", &["low", "medium", "high", "xhigh"], 1_048_576, true),
                model("gpt-oss-120b-medium", "GPT-OSS 120B (Medium)", &[], 131_072, false),
            ],
        });
        let adapter = base_adapter.with_catalog_backend(backend);
        let listed = adapter.list_roster().await.expect("list roster");
        assert_eq!(listed.rows.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["gemini-4-neon", "gpt-oss-120b-medium"]);
        assert!(adapter.cached_row("gemini-4-carbon-disabled").is_none());

        write_cache_file(
            &adapter,
            &account_key,
            json!({
                "version": MODEL_CACHE_VERSION,
                "provider": PROVIDER_ID,
                "accountKey": account_key,
                "activeModel": "gemini-4-carbon-disabled",
                "defaultModels": ["gemini-4-carbon-disabled", "gemini-4-neon"],
                "models": [
                    { "id": "gemini-4-carbon-disabled", "provider": PROVIDER_ID, "contextWindow": 1_048_576 },
                    { "id": "gemini-4-flagged", "provider": PROVIDER_ID, "disabled": true, "contextWindow": 1_048_576 },
                    { "id": "gemini-4-neon", "provider": PROVIDER_ID, "contextWindow": 1_048_576 }
                ]
            }),
        )
        .await;

        let reader = test_adapter(tmp.path().to_path_buf());
        reader.hydrate_model_cache().await;
        assert!(reader.cached_row("gemini-4-carbon-disabled").is_none());
        assert!(reader.cached_row("gemini-4-flagged").is_none());
        assert!(reader.cached_row("default").is_none(), "disabled activeModel must not resolve default");
        assert!(reader.cached_row("gemini-4-neon").is_some());
    }

    #[derive(Clone)]
    enum ScriptedProbe {
        Response(Value),
        Fail(&'static str),
    }

    struct ScriptedParsedBackend {
        data_dir: PathBuf,
        grant: AntigravityCliGrant,
        account_key: String,
        next: std::sync::Mutex<ScriptedProbe>,
    }

    #[async_trait]
    impl CatalogBackend for ScriptedParsedBackend {
        async fn prepare(&self) -> Result<PreparedAccount, ProviderError> {
            Ok(PreparedAccount {
                grant: self.grant.clone(),
                account_key: self.account_key.clone(),
                gemini_dir: self.data_dir.join("runtime").join(&self.account_key),
                binary: self.data_dir.join("fake-agy"),
                binary_version: Some("1.5.31".to_owned()),
            })
        }

        async fn probe(&self, _binary: PathBuf, _gemini_dir: PathBuf) -> Result<AgySessionConfig, ProviderError> {
            unreachable!("ScriptedParsedBackend overrides probe_parsed")
        }

        async fn probe_parsed(&self, _binary: PathBuf, _gemini_dir: PathBuf) -> Result<ParsedSessionConfig, ProviderError> {
            match self.next.lock().unwrap_or_else(PoisonError::into_inner).clone() {
                ScriptedProbe::Response(raw) => parse_session_config_detailed(&raw).map_err(|err| transient_error(err, DeliveryState::NotSent)),
                ScriptedProbe::Fail(msg) => Err(transient_error(msg, DeliveryState::NotSent)),
            }
        }
    }

    #[tokio::test]
    async fn all_disabled_probe_invalidates_cached_models_and_defaults_while_probe_error_preserves_cache() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base_adapter = test_adapter(tmp.path().to_path_buf());
        let grant = test_grant("all-disabled-cache@example.com");
        let account_key = account_namespace_key(&grant).expect("account key");
        save_grant(&base_adapter.credential_file, &grant).await.expect("save grant");

        let backend = Arc::new(ScriptedParsedBackend {
            data_dir: tmp.path().to_path_buf(),
            grant,
            account_key: account_key.clone(),
            next: std::sync::Mutex::new(ScriptedProbe::Response(json!({
                "sessionId": "probe-enabled",
                "models": {
                    "currentModelId": "gemini-4-neon",
                    "availableModels": [
                        { "modelId": "gemini-4-neon", "name": "Gemini 4 Neon", "contextWindow": 1_048_576, "isDefault": true },
                        { "modelId": "claude-opus-5-5", "name": "Claude Opus 5.5", "contextWindow": 1_000_000, "isDefault": true }
                    ]
                }
            }))),
        });
        let adapter = base_adapter.with_catalog_backend(Arc::clone(&backend) as Arc<dyn CatalogBackend>);

        let initial = adapter.list_roster().await.expect("initial list");
        assert_eq!(initial.rows.len(), 2);
        assert!(adapter.cached_row("gemini-4-neon").is_some());
        assert!(adapter.cached_row("default").is_some());

        *backend.next.lock().unwrap_or_else(PoisonError::into_inner) = ScriptedProbe::Fail("probe timed out");
        assert!(adapter.list_roster().await.is_err());
        assert!(adapter.cached_row("gemini-4-neon").is_some());
        assert!(adapter.cached_row("claude-opus-5-5").is_some());
        assert!(adapter.cached_row("default").is_some());
        let after_err = read_account_cache_json(&adapter, &account_key).await.expect("disk preserved after error");
        assert_eq!(after_err["models"].as_array().map(Vec::len), Some(2));
        assert_eq!(after_err["activeModel"].as_str(), Some("gemini-4-neon"));

        *backend.next.lock().unwrap_or_else(PoisonError::into_inner) = ScriptedProbe::Response(json!({ "sessionId": "probe-omitted" }));
        assert!(adapter.list_roster().await.expect("omitted list").rows.is_empty());
        assert!(adapter.cached_row("gemini-4-neon").is_some());
        assert!(adapter.cached_row("default").is_some());

        *backend.next.lock().unwrap_or_else(PoisonError::into_inner) = ScriptedProbe::Response(json!({
            "sessionId": "probe-all-disabled",
            "models": {
                "currentModelId": "gemini-4-neon",
                "availableModels": [
                    { "modelId": "gemini-4-neon", "disabled": true },
                    { "modelId": "gemini-4-carbon-disabled" }
                ]
            }
        }));
        assert!(adapter.list_roster().await.expect("all-disabled list").rows.is_empty());
        assert!(adapter.cached_models().is_some_and(|rows| rows.is_empty()));
        assert!(adapter.cached_row("gemini-4-neon").is_none());
        assert!(adapter.cached_row("claude-opus-5-5").is_none());
        assert!(adapter.cached_row("default").is_none());
        let after_disabled = read_account_cache_json(&adapter, &account_key).await.expect("disk invalidated");
        assert_eq!(after_disabled["models"], json!([]));
        assert!(after_disabled.get("activeModel").is_none());
        assert!(after_disabled.get("defaultModels").is_none());

        let restarted = test_adapter(tmp.path().to_path_buf());
        restarted.hydrate_model_cache().await;
        assert!(restarted.cached_row("gemini-4-neon").is_none());
        assert!(restarted.cached_row("claude-opus-5-5").is_none());
        assert!(restarted.cached_row("default").is_none());
    }

    #[tokio::test]
    async fn gpt_oss_models_report_no_vision_in_spec_and_takes_vision_even_with_stale_cache() {
        let model = |id: &str, name: &str| AgyModelInfo {
            id: id.to_owned(),
            name: name.to_owned(),
            efforts: Vec::new(),
            context_window: Some(131_072),
            is_default: false,
        };
        assert_eq!(agy_model_info_to_spec(&model("gpt-oss-120b-medium", "GPT-OSS 120B (Medium)"), &[]).supports_images, Some(false));
        assert_eq!(agy_model_info_to_spec(&model("gpt-oss-120b", "GPT-OSS 120B"), &[]).supports_images, Some(false));
        assert_eq!(agy_model_info_to_spec(&model("gemini-4-neon", "Gemini 4 Neon"), &[]).supports_images, Some(true));
        assert_eq!(agy_model_info_to_spec(&model("claude-opus-5-5", "Claude Opus 5.5"), &[]).supports_images, Some(true));

        let req = |id: &str| ModelRequest { model: id.to_owned(), messages: Vec::new(), tools: Vec::new(), options: RequestOptions::default() };

        let tmp = tempfile::tempdir().expect("tempdir");
        let cold = test_adapter(tmp.path().to_path_buf());
        assert!(!cold.takes_vision(&req("gpt-oss-120b-medium")).await);
        assert!(!cold.takes_vision(&req("gpt-oss-120b")).await);
        assert!(cold.takes_vision(&req("gemini-4-neon")).await);

        let grant = test_grant("gpt-oss-vision@example.com");
        let account_key = account_namespace_key(&grant).expect("account key");
        save_grant(&cold.credential_file, &grant).await.expect("save grant");

        write_cache_file(
            &cold,
            &account_key,
            json!({
                "version": MODEL_CACHE_VERSION,
                "provider": PROVIDER_ID,
                "accountKey": account_key,
                "activeModel": "gpt-oss-120b-medium",
                "models": [
                    { "id": "gpt-oss-120b-medium", "provider": PROVIDER_ID, "supportsVision": true, "contextWindow": 131_072 },
                    { "id": "custom-text-only", "provider": PROVIDER_ID, "supportsVision": false, "contextWindow": 128_000 },
                    { "id": "gemini-4-neon", "provider": PROVIDER_ID, "supportsVision": true, "contextWindow": 1_048_576 }
                ]
            }),
        )
        .await;

        let hydrated = test_adapter(tmp.path().to_path_buf());
        hydrated.hydrate_model_cache().await;
        assert_eq!(hydrated.cached_row("gpt-oss-120b-medium").and_then(|r| r.get("supportsVision").and_then(Value::as_bool)), Some(false));
        assert!(!hydrated.takes_vision(&req("gpt-oss-120b-medium")).await);
        assert!(!hydrated.takes_vision(&req("default")).await);
        assert!(!hydrated.takes_vision(&req("custom-text-only")).await);
        assert!(hydrated.takes_vision(&req("gemini-4-neon")).await);
    }

    struct DefaultThoughtBackend {
        data_dir: PathBuf,
        grant: AntigravityCliGrant,
        account_key: String,
    }

    #[async_trait]
    impl CatalogBackend for DefaultThoughtBackend {
        async fn prepare(&self) -> Result<PreparedAccount, ProviderError> {
            Ok(PreparedAccount {
                grant: self.grant.clone(),
                account_key: self.account_key.clone(),
                gemini_dir: self.data_dir.join("runtime").join(&self.account_key),
                binary: self.data_dir.join("fake-agy"),
                binary_version: Some("1.5.31".to_owned()),
            })
        }

        async fn probe(&self, _binary: PathBuf, _gemini_dir: PathBuf) -> Result<AgySessionConfig, ProviderError> {
            let levels = vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()];
            Ok(AgySessionConfig {
                session_id: "probe-default-thought".to_owned(),
                models: vec![AgyModelInfo {
                    id: "claude-opus-5-5".to_owned(),
                    name: "Claude Opus 5.5".to_owned(),
                    efforts: levels.clone(),
                    context_window: Some(1_000_000),
                    is_default: true,
                }],
                active_model: Some("claude-opus-5-5".to_owned()),
                default_thought_level: Some("high".to_owned()),
                thought_level_option_id: Some("thought_level".to_owned()),
                thought_levels: levels,
                plan_name: None,
            })
        }
    }

    #[tokio::test]
    async fn active_model_default_thought_level_persists_in_cached_row_and_listed_roster() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base_adapter = test_adapter(tmp.path().to_path_buf());
        let grant = test_grant("default-thought@example.com");
        let account_key = account_namespace_key(&grant).expect("account key");
        save_grant(&base_adapter.credential_file, &grant).await.expect("save grant");

        let adapter = base_adapter.with_catalog_backend(Arc::new(DefaultThoughtBackend { data_dir: tmp.path().to_path_buf(), grant, account_key }));
        let listed = adapter.list_roster().await.expect("list roster");
        assert_eq!(listed.rows.len(), 1);
        assert_eq!(listed.rows[0].default_reasoning_level.as_deref(), Some("high"));
        assert_eq!(adapter.cached_row("claude-opus-5-5").and_then(|r| r["defaultReasoningLevel"].as_str().map(str::to_owned)).as_deref(), Some("high"));

        let restarted = test_adapter(tmp.path().to_path_buf());
        restarted.hydrate_model_cache().await;
        assert_eq!(restarted.cached_row("claude-opus-5-5").and_then(|r| r["defaultReasoningLevel"].as_str().map(str::to_owned)).as_deref(), Some("high"));
    }

    struct SwitchableCatalogBackend {
        data_dir: PathBuf,
        current: Arc<std::sync::Mutex<(AntigravityCliGrant, String)>>,
    }

    #[async_trait]
    impl CatalogBackend for SwitchableCatalogBackend {
        async fn prepare(&self) -> Result<PreparedAccount, ProviderError> {
            let (grant, account_key) = self.current.lock().unwrap_or_else(PoisonError::into_inner).clone();
            Ok(PreparedAccount {
                grant,
                gemini_dir: self.data_dir.join("runtime").join(&account_key),
                account_key,
                binary: self.data_dir.join("fake-agy"),
                binary_version: Some("1.6.0".to_owned()),
            })
        }

        async fn probe(&self, _binary: PathBuf, _gemini_dir: PathBuf) -> Result<AgySessionConfig, ProviderError> {
            Ok(AgySessionConfig {
                session_id: "probe-switchable".to_owned(),
                models: vec![AgyModelInfo {
                    id: "claude-sonnet-5-5".to_owned(),
                    name: "Claude Sonnet 5.5".to_owned(),
                    efforts: Vec::new(),
                    context_window: Some(1_000_000),
                    is_default: true,
                }],
                active_model: Some("claude-sonnet-5-5".to_owned()),
                default_thought_level: None,
                thought_level_option_id: None,
                thought_levels: Vec::new(),
                plan_name: None,
            })
        }
    }

    struct RolloverTrackingConnection {
        session_config: AgySessionConfig,
        incoming_tx: mpsc::UnboundedSender<super::super::acp_wire::AcpIncoming>,
        shutdown_called: Arc<std::sync::atomic::AtomicBool>,
    }

    #[async_trait]
    impl super::super::host::AcpConnection for RolloverTrackingConnection {
        async fn initialize(&self, _timeout: std::time::Duration) -> Result<Value, AcpRpcError> {
            Ok(json!({ "protocolVersion": 1 }))
        }

        async fn new_session_with_meta(
            &self,
            _cwd: &Path,
            _mcp_servers: Vec<Value>,
            _meta: Option<Value>,
            _timeout: std::time::Duration,
        ) -> Result<AgySessionConfig, AcpRpcError> {
            Ok(self.session_config.clone())
        }

        async fn set_model(&self, _session_id: &str, _model_id: &str, _timeout: std::time::Duration) -> Result<Value, AcpRpcError> {
            Ok(json!({}))
        }

        async fn set_config_option(&self, _session_id: &str, _config_id: &str, _value: &str, _timeout: std::time::Duration) -> Result<Value, AcpRpcError> {
            Ok(json!({}))
        }

        fn prompt(&self, session_id: &str, _blocks: &[super::super::reconcile::AcpContentBlock]) -> Result<super::super::host::PromptFuture, AcpRpcError> {
            let _ = self.incoming_tx.send(super::super::acp_wire::AcpIncoming::Update {
                session_id: session_id.to_owned(),
                update: super::super::acp_wire::AcpNotification::TextChunk("ok".to_owned()),
            });
            Ok(Box::pin(async { Ok(super::super::acp_wire::PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }) }))
        }

        fn cancel(&self, _session_id: &str) -> Result<(), AcpRpcError> {
            Ok(())
        }

        fn respond_permission(&self, _rpc_id: Value, _decision: super::super::acp_wire::PermissionDecision, _options: &[Value]) -> Result<(), AcpRpcError> {
            Ok(())
        }

        fn stderr_tail(&self) -> String {
            String::new()
        }

        async fn shutdown(&self) {
            self.shutdown_called.store(true, std::sync::atomic::Ordering::Release);
        }
    }

    struct RolloverTrackingTransport {
        session_config: AgySessionConfig,
        started: Arc<std::sync::Mutex<Vec<(PathBuf, Arc<std::sync::atomic::AtomicBool>)>>>,
    }

    #[async_trait]
    impl super::super::host::AgyTransport for RolloverTrackingTransport {
        async fn start_session(&self, params: &StepParams, _system_prompt: &str, _cwd: &Path) -> Result<super::super::host::StartedTransport, ProviderError> {
            let (incoming_tx, acp_incoming) = mpsc::unbounded_channel();
            let (_mcp_tx, mcp_calls) = mpsc::unbounded_channel();
            let shutdown_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
            self.started.lock().unwrap_or_else(PoisonError::into_inner).push((params.gemini_dir.clone(), Arc::clone(&shutdown_called)));
            Ok(super::super::host::StartedTransport {
                connection: Arc::new(RolloverTrackingConnection { session_config: self.session_config.clone(), incoming_tx, shutdown_called }),
                acp_incoming,
                mcp_bridge: None,
                mcp_calls,
                mcp_servers: Vec::new(),
            })
        }
    }

    #[tokio::test]
    async fn attempt_retires_old_account_host_for_same_explicit_scope_only_and_ignores_stale_account() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let grant_a = test_grant("rollover-a@example.com");
        let key_a = account_namespace_key(&grant_a).expect("key a");
        let grant_b = test_grant("rollover-b@example.com");
        let key_b = account_namespace_key(&grant_b).expect("key b");

        let session_config = AgySessionConfig {
            session_id: "sess-rollover".to_owned(),
            models: vec![AgyModelInfo {
                id: "claude-sonnet-5-5".to_owned(),
                name: "Claude Sonnet 5.5".to_owned(),
                efforts: Vec::new(),
                context_window: Some(1_000_000),
                is_default: true,
            }],
            active_model: Some("claude-sonnet-5-5".to_owned()),
            default_thought_level: None,
            thought_level_option_id: None,
            thought_levels: Vec::new(),
            plan_name: None,
        };

        let base_adapter = test_adapter(tmp.path().to_path_buf());
        save_grant(&base_adapter.credential_file, &grant_a).await.expect("save grant a");
        let current = Arc::new(std::sync::Mutex::new((grant_a.clone(), key_a.clone())));
        let backend = Arc::new(SwitchableCatalogBackend { data_dir: tmp.path().to_path_buf(), current: Arc::clone(&current) });
        let started = Arc::new(std::sync::Mutex::new(Vec::new()));
        let transport = Arc::new(RolloverTrackingTransport { session_config, started: Arc::clone(&started) });
        let timers = AgyHostTimers { idle_stop: std::time::Duration::from_secs(600), ..AgyHostTimers::default() };
        let pool = Arc::new(AgyHostPool::with_transport(timers, transport));
        let adapter = base_adapter.with_catalog_backend(backend).with_pool(pool);

        let make_req = |session_id: &str| {
            Arc::new(ModelRequest {
                model: "claude-sonnet-5-5".to_owned(),
                messages: vec![mixdog_core_api::domain::provider::Message::new(
                    mixdog_core_api::domain::provider::Role::User,
                    mixdog_core_api::domain::provider::Content::Text("hello".into()),
                )],
                tools: Vec::new(),
                options: RequestOptions { session_id: Some(session_id.to_owned()), ..RequestOptions::default() },
            })
        };
        let wait_idle = |key: &str, scope: &str| {
            let pool = adapter.pool();
            let key = key.to_owned();
            let scope = scope.to_owned();
            async move {
                let handle = pool.get_or_create(&key, &scope).await;
                let _guard = handle.lock().await;
            }
        };

        drain_stream_expect_completed(adapter.attempt(make_req("sess-1")).await.expect("a sess-1")).await;
        wait_idle(&key_a, "sess-1").await;
        drain_stream_expect_completed(adapter.attempt(make_req("sess-2")).await.expect("a sess-2")).await;
        wait_idle(&key_a, "sess-2").await;
        assert_eq!(adapter.pool().len(), 2);

        // Switch the credential file to account B.
        save_grant(&adapter.credential_file, &grant_b).await.expect("save grant b");
        *current.lock().unwrap_or_else(PoisonError::into_inner) = (grant_b.clone(), key_b.clone());

        // An isolated compaction summary carrying sess-1 is ephemeral and must not evict account A's host.
        let compaction_req = Arc::new(ModelRequest {
            model: "claude-sonnet-5-5".to_owned(),
            messages: vec![
                mixdog_core_api::domain::provider::Message::new(
                    mixdog_core_api::domain::provider::Role::System,
                    mixdog_core_api::domain::provider::Content::Text("Summarize".into()),
                ),
                mixdog_core_api::domain::provider::Message::new(
                    mixdog_core_api::domain::provider::Role::User,
                    mixdog_core_api::domain::provider::Content::Text("Conversation body".into()),
                ),
            ],
            tools: Vec::new(),
            options: RequestOptions { session_id: Some("sess-1".to_owned()), request_kind: Some("compaction".to_owned()), ..RequestOptions::default() },
        });
        drain_stream_expect_completed(adapter.attempt(compaction_req).await.expect("compaction")).await;
        for _ in 0..80 {
            let compacted =
                started.lock().unwrap_or_else(PoisonError::into_inner).get(2).is_some_and(|(_, flag)| flag.load(std::sync::atomic::Ordering::Acquire));
            if adapter.pool().len() == 2 && compacted {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        {
            let log = started.lock().unwrap_or_else(PoisonError::into_inner);
            assert!(!log[0].1.load(std::sync::atomic::Ordering::Acquire), "ephemeral compaction must not retire sess-1");
            assert!(!log[1].1.load(std::sync::atomic::Ordering::Acquire), "ephemeral compaction must not retire sess-2");
        }

        // An explicit-scope attempt for sess-1 on current account B retires only account A's sess-1 host.
        drain_stream_expect_completed(adapter.attempt(make_req("sess-1")).await.expect("b sess-1")).await;
        wait_idle(&key_b, "sess-1").await;
        {
            let log = started.lock().unwrap_or_else(PoisonError::into_inner);
            assert!(log[0].0.ends_with(&key_a), "first host must belong to account A");
            assert!(log[3].0.ends_with(&key_b), "rolled-over host must belong to account B");
            assert!(log[0].1.load(std::sync::atomic::Ordering::Acquire), "old account host for sess-1 must shut down on rollover");
            assert!(!log[1].1.load(std::sync::atomic::Ordering::Acquire), "old account host for unrelated sess-2 must stay live");
            assert!(!log[3].1.load(std::sync::atomic::Ordering::Acquire), "new account host for sess-1 must stay live");
        }
        assert_eq!(adapter.pool().len(), 2);

        // A stale attempt prepared for account A after credentials already moved to B must not retire B's host.
        *current.lock().unwrap_or_else(PoisonError::into_inner) = (grant_a, key_a.clone());
        drain_stream_expect_completed(adapter.attempt(make_req("sess-1")).await.expect("stale a sess-1")).await;
        wait_idle(&key_a, "sess-1").await;
        {
            let log = started.lock().unwrap_or_else(PoisonError::into_inner);
            assert!(!log[3].1.load(std::sync::atomic::Ordering::Acquire), "stale account attempt must not evict current account host");
        }

        adapter.pool().shutdown_all().await;
    }

    type GatePair = (Arc<tokio::sync::Notify>, tokio::sync::oneshot::Receiver<()>);

    struct GatedSwitchableCatalogBackend {
        data_dir: PathBuf,
        current: Arc<std::sync::Mutex<(AntigravityCliGrant, String)>>,
        prepare_gate: Arc<std::sync::Mutex<Option<GatePair>>>,
    }

    #[async_trait]
    impl CatalogBackend for GatedSwitchableCatalogBackend {
        async fn prepare(&self) -> Result<PreparedAccount, ProviderError> {
            let (grant, account_key) = self.current.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let gate = self.prepare_gate.lock().unwrap_or_else(PoisonError::into_inner).take();
            if let Some((entered, release)) = gate {
                entered.notify_one();
                let _ = release.await;
            }
            Ok(PreparedAccount {
                grant,
                gemini_dir: self.data_dir.join("runtime").join(&account_key),
                account_key,
                binary: self.data_dir.join("fake-agy"),
                binary_version: Some("1.6.0".to_owned()),
            })
        }

        async fn probe(&self, _binary: PathBuf, _gemini_dir: PathBuf) -> Result<AgySessionConfig, ProviderError> {
            Ok(AgySessionConfig {
                session_id: "probe-gated-switchable".to_owned(),
                models: vec![AgyModelInfo {
                    id: "claude-sonnet-5-5".to_owned(),
                    name: "Claude Sonnet 5.5".to_owned(),
                    efforts: Vec::new(),
                    context_window: Some(1_000_000),
                    is_default: true,
                }],
                active_model: Some("claude-sonnet-5-5".to_owned()),
                default_thought_level: None,
                thought_level_option_id: None,
                thought_levels: Vec::new(),
                plan_name: None,
            })
        }
    }

    struct GatedRolloverConnection {
        session_config: AgySessionConfig,
        incoming_tx: mpsc::UnboundedSender<super::super::acp_wire::AcpIncoming>,
        shutdown_called: Arc<std::sync::atomic::AtomicBool>,
        prompt_gates: Arc<std::sync::Mutex<std::collections::VecDeque<GatePair>>>,
    }

    #[async_trait]
    impl super::super::host::AcpConnection for GatedRolloverConnection {
        async fn initialize(&self, _timeout: std::time::Duration) -> Result<Value, AcpRpcError> {
            Ok(json!({ "protocolVersion": 1 }))
        }

        async fn new_session_with_meta(
            &self,
            _cwd: &Path,
            _mcp_servers: Vec<Value>,
            _meta: Option<Value>,
            _timeout: std::time::Duration,
        ) -> Result<AgySessionConfig, AcpRpcError> {
            Ok(self.session_config.clone())
        }

        async fn set_model(&self, _session_id: &str, _model_id: &str, _timeout: std::time::Duration) -> Result<Value, AcpRpcError> {
            Ok(json!({}))
        }

        async fn set_config_option(&self, _session_id: &str, _config_id: &str, _value: &str, _timeout: std::time::Duration) -> Result<Value, AcpRpcError> {
            Ok(json!({}))
        }

        fn prompt(&self, session_id: &str, _blocks: &[super::super::reconcile::AcpContentBlock]) -> Result<super::super::host::PromptFuture, AcpRpcError> {
            let gate = self.prompt_gates.lock().unwrap_or_else(PoisonError::into_inner).pop_front();
            let incoming_tx = self.incoming_tx.clone();
            let sid = session_id.to_owned();
            Ok(Box::pin(async move {
                if let Some((entered, release)) = gate {
                    entered.notify_one();
                    let _ = release.await;
                }
                let _ = incoming_tx.send(super::super::acp_wire::AcpIncoming::Update {
                    session_id: sid,
                    update: super::super::acp_wire::AcpNotification::TextChunk("ok".to_owned()),
                });
                Ok(super::super::acp_wire::PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null })
            }))
        }

        fn cancel(&self, _session_id: &str) -> Result<(), AcpRpcError> {
            Ok(())
        }

        fn respond_permission(&self, _rpc_id: Value, _decision: super::super::acp_wire::PermissionDecision, _options: &[Value]) -> Result<(), AcpRpcError> {
            Ok(())
        }

        fn stderr_tail(&self) -> String {
            String::new()
        }

        async fn shutdown(&self) {
            self.shutdown_called.store(true, std::sync::atomic::Ordering::Release);
        }
    }

    struct GatedRolloverTransport {
        session_config: AgySessionConfig,
        started: Arc<std::sync::Mutex<Vec<(PathBuf, Arc<std::sync::atomic::AtomicBool>)>>>,
        prompt_gates: Arc<std::sync::Mutex<std::collections::VecDeque<GatePair>>>,
    }

    #[async_trait]
    impl super::super::host::AgyTransport for GatedRolloverTransport {
        async fn start_session(&self, params: &StepParams, _system_prompt: &str, _cwd: &Path) -> Result<super::super::host::StartedTransport, ProviderError> {
            let (incoming_tx, acp_incoming) = mpsc::unbounded_channel();
            let (_mcp_tx, mcp_calls) = mpsc::unbounded_channel();
            let shutdown_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
            self.started.lock().unwrap_or_else(PoisonError::into_inner).push((params.gemini_dir.clone(), Arc::clone(&shutdown_called)));
            Ok(super::super::host::StartedTransport {
                connection: Arc::new(GatedRolloverConnection {
                    session_config: self.session_config.clone(),
                    incoming_tx,
                    shutdown_called,
                    prompt_gates: Arc::clone(&self.prompt_gates),
                }),
                acp_incoming,
                mcp_bridge: None,
                mcp_calls,
                mcp_servers: Vec::new(),
            })
        }
    }

    #[tokio::test]
    async fn attempt_preserves_inflight_old_account_host_across_transport_scope_and_blocks_paused_stale_prepare() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let grant_a = test_grant("rollover-live-a@example.com");
        let key_a = account_namespace_key(&grant_a).expect("key a");
        let grant_b = test_grant("rollover-live-b@example.com");
        let key_b = account_namespace_key(&grant_b).expect("key b");

        let session_config = AgySessionConfig {
            session_id: "sess-gated-rollover".to_owned(),
            models: vec![AgyModelInfo {
                id: "claude-sonnet-5-5".to_owned(),
                name: "Claude Sonnet 5.5".to_owned(),
                efforts: Vec::new(),
                context_window: Some(1_000_000),
                is_default: true,
            }],
            active_model: Some("claude-sonnet-5-5".to_owned()),
            default_thought_level: None,
            thought_level_option_id: None,
            thought_levels: Vec::new(),
            plan_name: None,
        };

        let base_adapter = test_adapter(tmp.path().to_path_buf());
        save_grant(&base_adapter.credential_file, &grant_a).await.expect("save grant a");
        let current = Arc::new(std::sync::Mutex::new((grant_a.clone(), key_a.clone())));
        let prepare_gate = Arc::new(std::sync::Mutex::new(None));
        let backend = Arc::new(GatedSwitchableCatalogBackend {
            data_dir: tmp.path().to_path_buf(),
            current: Arc::clone(&current),
            prepare_gate: Arc::clone(&prepare_gate),
        });
        let started = Arc::new(std::sync::Mutex::new(Vec::new()));
        let prompt_gates = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
        let transport = Arc::new(GatedRolloverTransport { session_config, started: Arc::clone(&started), prompt_gates: Arc::clone(&prompt_gates) });
        let timers = AgyHostTimers { idle_stop: std::time::Duration::from_secs(600), ..AgyHostTimers::default() };
        let pool = Arc::new(AgyHostPool::with_transport(timers, transport));
        let adapter = base_adapter.with_catalog_backend(backend).with_pool(pool);

        let make_scope_messages_req = |scope: &str, messages: Vec<mixdog_core_api::domain::provider::Message>| {
            Arc::new(ModelRequest {
                model: "claude-sonnet-5-5".to_owned(),
                messages,
                tools: Vec::new(),
                options: RequestOptions { transport_scope: Some(scope.to_owned()), ..RequestOptions::default() },
            })
        };
        let make_scope_req = |scope: &str, text: &str| {
            make_scope_messages_req(
                scope,
                vec![mixdog_core_api::domain::provider::Message::new(
                    mixdog_core_api::domain::provider::Role::User,
                    mixdog_core_api::domain::provider::Content::Text(text.into()),
                )],
            )
        };
        let wait_idle = |key: &str, scope: &str| {
            let pool = adapter.pool();
            let key = key.to_owned();
            let scope = scope.to_owned();
            async move {
                let handle = pool.get_or_create(&key, &scope).await;
                let _guard = handle.lock().await;
            }
        };

        // Start an actively in-flight Account A attempt on transport_scope "scope-1".
        let a1_entered = Arc::new(tokio::sync::Notify::new());
        let (a1_release_tx, a1_release_rx) = tokio::sync::oneshot::channel();
        prompt_gates.lock().unwrap_or_else(PoisonError::into_inner).push_back((Arc::clone(&a1_entered), a1_release_rx));
        let stream_a1 = adapter.attempt(make_scope_req("scope-1", "turn a1")).await.expect("a scope-1");
        a1_entered.notified().await;

        // Also create an unrelated idle Account A host on "scope-2".
        drain_stream_expect_completed(adapter.attempt(make_scope_req("scope-2", "turn a2")).await.expect("a scope-2")).await;
        wait_idle(&key_a, "scope-2").await;

        // Switch credentials to Account B while Account A's "scope-1" turn is still active.
        save_grant(&adapter.credential_file, &grant_b).await.expect("save grant b");
        *current.lock().unwrap_or_else(PoisonError::into_inner) = (grant_b.clone(), key_b.clone());

        // Account B's first attempt on "scope-1" must preserve Account A's active host and unrelated scope-2.
        drain_stream_expect_completed(adapter.attempt(make_scope_req("scope-1", "turn b1")).await.expect("b scope-1")).await;
        wait_idle(&key_b, "scope-1").await;
        {
            let log = started.lock().unwrap_or_else(PoisonError::into_inner);
            assert_eq!(log.len(), 3);
            assert!(log[0].0.ends_with(&key_a));
            assert!(log[1].0.ends_with(&key_a));
            assert!(log[2].0.ends_with(&key_b));
            assert!(!log[0].1.load(std::sync::atomic::Ordering::Acquire), "in-flight old-account host must stay live");
            assert!(!log[1].1.load(std::sync::atomic::Ordering::Acquire), "unrelated scope-2 host must stay live");
            assert!(!log[2].1.load(std::sync::atomic::Ordering::Acquire), "new account host must stay live");
        }
        assert_eq!(adapter.pool().len(), 3);

        // Complete Account A's active turn; Account B's continuation on "scope-1" now retires only A's "scope-1" host.
        let _ = a1_release_tx.send(());
        drain_stream_expect_completed(stream_a1).await;
        wait_idle(&key_a, "scope-1").await;

        let b_cont_req = make_scope_messages_req(
            "scope-1",
            vec![
                mixdog_core_api::domain::provider::Message::new(
                    mixdog_core_api::domain::provider::Role::User,
                    mixdog_core_api::domain::provider::Content::Text("turn b1".into()),
                ),
                mixdog_core_api::domain::provider::Message::new(
                    mixdog_core_api::domain::provider::Role::Assistant,
                    mixdog_core_api::domain::provider::Content::Text("ok".into()),
                ),
                mixdog_core_api::domain::provider::Message::new(
                    mixdog_core_api::domain::provider::Role::User,
                    mixdog_core_api::domain::provider::Content::Text("turn b2".into()),
                ),
            ],
        );
        drain_stream_expect_completed(adapter.attempt(b_cont_req).await.expect("b scope-1 continuation")).await;
        wait_idle(&key_b, "scope-1").await;
        {
            let log = started.lock().unwrap_or_else(PoisonError::into_inner);
            assert_eq!(log.len(), 3, "continuation on account B must reuse its existing live host");
            assert!(log[0].1.load(std::sync::atomic::Ordering::Acquire), "now-idle old-account host for scope-1 must shut down on next rollover turn");
            assert!(!log[1].1.load(std::sync::atomic::Ordering::Acquire), "unrelated scope-2 host must stay live");
            assert!(!log[2].1.load(std::sync::atomic::Ordering::Acquire), "account B host for scope-1 must stay live");
        }
        assert_eq!(adapter.pool().len(), 2);

        // Pause prepare() on Account B, switch credentials back to Account A, complete Account A on "scope-3",
        // then release the stale Account B attempt; it must not evict current Account A's host.
        let prep_entered = Arc::new(tokio::sync::Notify::new());
        let (prep_release_tx, prep_release_rx) = tokio::sync::oneshot::channel();
        *prepare_gate.lock().unwrap_or_else(PoisonError::into_inner) = Some((Arc::clone(&prep_entered), prep_release_rx));
        let mut stale_b_fut = std::pin::pin!(adapter.attempt(make_scope_req("scope-3", "stale b")));
        tokio::select! {
            biased;
            _ = &mut stale_b_fut => panic!("stale attempt must wait at prepare gate"),
            () = prep_entered.notified() => {}
        }

        save_grant(&adapter.credential_file, &grant_a).await.expect("save grant a again");
        *current.lock().unwrap_or_else(PoisonError::into_inner) = (grant_a, key_a.clone());
        drain_stream_expect_completed(adapter.attempt(make_scope_req("scope-3", "current a")).await.expect("current a scope-3")).await;
        wait_idle(&key_a, "scope-3").await;

        let _ = prep_release_tx.send(());
        drain_stream_expect_completed(stale_b_fut.await.expect("stale b scope-3")).await;
        wait_idle(&key_b, "scope-3").await;
        {
            let log = started.lock().unwrap_or_else(PoisonError::into_inner);
            assert_eq!(log.len(), 5);
            assert!(log[3].0.ends_with(&key_a));
            assert!(log[4].0.ends_with(&key_b));
            assert!(!log[3].1.load(std::sync::atomic::Ordering::Acquire), "paused stale attempt must not evict current account host");
        }

        adapter.pool().shutdown_all().await;
    }

    /// An installed program that answers `initialize` with `answer` once `answers` has a permit, and fails when that is closed, counting how often it is asked and
    /// how often the account is prepared.
    struct AskedBackend {
        base: FakeCatalogBackend,
        answer: Value,
        answers: tokio::sync::Semaphore,
        asked: std::sync::Mutex<Vec<PathBuf>>,
        prepared: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl CatalogBackend for AskedBackend {
        async fn prepare(&self) -> Result<PreparedAccount, ProviderError> {
            self.prepared.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.base.prepare().await
        }
        async fn installed(&self) -> PathBuf {
            PathBuf::from(self.base.version.lock().unwrap().clone())
        }
        async fn probe(&self, binary: PathBuf, gemini_dir: PathBuf) -> Result<AgySessionConfig, ProviderError> {
            self.base.probe(binary, gemini_dir).await
        }
        async fn initialize(&self, binary: PathBuf) -> Result<Value, ProviderError> {
            self.asked.lock().unwrap().push(binary);
            let _permit = self.answers.acquire().await.map_err(|_| transient_error("it ended", DeliveryState::NotSent))?;
            Ok(self.answer.clone())
        }
    }

    /// The conversations of a program: what each prompt held, and how the next ones end (`Ok` with a line of the answer, "ok" when
    /// none is left).
    #[derive(Default)]
    struct Talk {
        given: std::sync::Mutex<Vec<Vec<Value>>>,
        ends: std::sync::Mutex<std::collections::VecDeque<Result<String, AcpRpcError>>>,
        /// The sessions that were loaded again.
        loaded: std::sync::Mutex<Vec<String>>,
    }

    struct TalkingConnection {
        answer: Value,
        talk: Arc<Talk>,
        incoming: mpsc::UnboundedSender<AcpIncoming>,
    }

    #[async_trait]
    impl super::super::host::AcpConnection for TalkingConnection {
        async fn initialize(&self, _: std::time::Duration) -> Result<Value, AcpRpcError> {
            Ok(self.answer.clone())
        }
        async fn load_session(
            &self,
            id: &str,
            cwd: &Path,
            servers: Vec<Value>,
            meta: Option<Value>,
            timeout: std::time::Duration,
        ) -> Result<AgySessionConfig, AcpRpcError> {
            self.talk.loaded.lock().unwrap().push(id.to_owned());
            self.new_session_with_meta(cwd, servers, meta, timeout).await
        }
        async fn new_session_with_meta(&self, _: &Path, _: Vec<Value>, _: Option<Value>, _: std::time::Duration) -> Result<AgySessionConfig, AcpRpcError> {
            Ok(AgySessionConfig {
                session_id: "talk".to_owned(),
                models: vec![media_model()],
                active_model: Some(media_model().id),
                default_thought_level: None,
                thought_level_option_id: None,
                thought_levels: Vec::new(),
                plan_name: None,
            })
        }
        async fn set_model(&self, _: &str, _: &str, _: std::time::Duration) -> Result<Value, AcpRpcError> {
            Ok(json!({}))
        }
        async fn set_config_option(&self, _: &str, _: &str, _: &str, _: std::time::Duration) -> Result<Value, AcpRpcError> {
            Ok(json!({}))
        }
        fn prompt(&self, session_id: &str, blocks: &[super::super::reconcile::AcpContentBlock]) -> Result<super::super::host::PromptFuture, AcpRpcError> {
            self.talk.given.lock().unwrap().push(blocks.iter().map(super::super::reconcile::AcpContentBlock::to_acp_json).collect());
            let end = self.talk.ends.lock().unwrap().pop_front().unwrap_or_else(|| Ok("ok".to_owned()));
            if let Ok(line) = &end {
                let update = super::super::acp_wire::AcpNotification::TextChunk(line.clone());
                let _ = self.incoming.send(AcpIncoming::Update { session_id: session_id.to_owned(), update });
            }
            let result = end.map(|_| super::super::acp_wire::PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null });
            Ok(Box::pin(async { result }))
        }
        fn cancel(&self, _: &str) -> Result<(), AcpRpcError> {
            Ok(())
        }
        fn respond_permission(&self, _: Value, _: super::super::acp_wire::PermissionDecision, _: &[Value]) -> Result<(), AcpRpcError> {
            Ok(())
        }
        fn stderr_tail(&self) -> String {
            String::new()
        }
        async fn shutdown(&self) {}
    }

    struct TalkingTransport {
        answer: Value,
        talk: Arc<Talk>,
    }

    #[async_trait]
    impl super::super::host::AgyTransport for TalkingTransport {
        async fn start_session(&self, _: &StepParams, _: &str, _: &Path) -> Result<super::super::host::StartedTransport, ProviderError> {
            let (incoming, acp_incoming) = mpsc::unbounded_channel();
            let (_, mcp_calls) = mpsc::unbounded_channel();
            Ok(super::super::host::StartedTransport {
                connection: Arc::new(TalkingConnection { answer: self.answer.clone(), talk: Arc::clone(&self.talk), incoming }),
                acp_incoming,
                mcp_bridge: None,
                mcp_calls,
                mcp_servers: Vec::new(),
            })
        }
    }

    fn media_model() -> AgyModelInfo {
        AgyModelInfo {
            id: "gemini-4-neon".to_owned(),
            name: "Gemini 4 Neon".to_owned(),
            efforts: Vec::new(),
            context_window: Some(1_048_576),
            is_default: true,
        }
    }

    /// The provider as the registry holds it, on a program that answers `initialize` with `answer`; Gemini models hear and see,
    /// Claude models do not.
    struct MediaRig {
        adapter: Arc<AntigravityCliAdapter>,
        guarded: Arc<dyn ProviderAdapter>,
        backend: Arc<AskedBackend>,
        talk: Arc<Talk>,
        home: Arc<tempfile::TempDir>,
    }

    impl MediaRig {
        async fn new(answer: Value) -> Self {
            Self::at(Arc::new(tempfile::tempdir().unwrap()), answer).await
        }

        /// The app started again on the same files.
        async fn restarted(&self) -> Self {
            Self::at(Arc::clone(&self.home), self.backend.answer.clone()).await
        }

        async fn at(home: Arc<tempfile::TempDir>, answer: Value) -> Self {
            use mixdog_core_api::domain::media_input::MediaInputs;
            let grant = test_grant("media@example.com");
            let base = test_adapter(home.path().to_path_buf());
            save_grant(&base.credential_file, &grant).await.unwrap();
            let backend = Arc::new(AskedBackend {
                base: FakeCatalogBackend {
                    data_dir: home.path().to_path_buf(),
                    io: base.credential_file.io(),
                    account_key: account_namespace_key(&grant).unwrap(),
                    grant,
                    version: Arc::new(std::sync::Mutex::new("1.6.4".to_owned())),
                    models: vec![media_model()],
                },
                answer: answer.clone(),
                answers: tokio::sync::Semaphore::new(1),
                asked: std::sync::Mutex::default(),
                prepared: Default::default(),
            });
            let talk = Arc::new(Talk::default());
            let pool = Arc::new(AgyHostPool::with_transport(AgyHostTimers::default(), Arc::new(TalkingTransport { answer, talk: Arc::clone(&talk) })));
            let adapter = Arc::new(base.with_catalog_backend(Arc::clone(&backend) as Arc<dyn CatalogBackend>).with_pool(pool));
            let inputs = |model: &str| {
                let takes = Some(!model.starts_with("claude"));
                MediaInputs { audio: takes, video: takes }
            };
            let guarded = crate::registry::egress::EgressGuard::with_inputs(Arc::clone(&adapter) as Arc<dyn ProviderAdapter>, Arc::new(inputs));
            Self { adapter, guarded, backend, talk, home }
        }

        /// The answer to `messages`, each of one part, sent to `model`.
        async fn say(&self, model: &str, messages: &[mixdog_core_api::domain::provider::ContentPart]) -> Result<String, ProviderError> {
            use mixdog_core_api::domain::provider::{Content, Message, MessageSource, Role};
            let messages = messages
                .iter()
                .map(|part| {
                    let mut message = Message::new(Role::User, Content::Parts(vec![part.clone()]));
                    message.source = Some(MessageSource::Prompt);
                    message
                })
                .collect();
            self.send(self.request(model, messages)).await
        }

        fn request(&self, model: &str, messages: Vec<mixdog_core_api::domain::provider::Message>) -> Arc<ModelRequest> {
            let options = RequestOptions { session_id: Some("thread".into()), ..RequestOptions::default() };
            Arc::new(ModelRequest { model: model.into(), messages, tools: Vec::new(), options })
        }

        async fn send(&self, request: Arc<ModelRequest>) -> Result<String, ProviderError> {
            let mut stream = self.guarded.attempt(request).await?;
            let mut said = String::new();
            while let Some(event) = stream.next().await {
                if let StreamEvent::TextDelta(text) = event? {
                    said.push_str(&text);
                }
            }
            Ok(said)
        }

        fn asked(&self) -> usize {
            self.backend.asked.lock().unwrap().len()
        }

        /// The type of each block of the prompts given since the last look.
        fn given(&self) -> Vec<Vec<String>> {
            let given = std::mem::take(&mut *self.talk.given.lock().unwrap());
            given.iter().map(|blocks| blocks.iter().map(|block| block["type"].as_str().unwrap().to_owned()).collect()).collect()
        }
    }

    fn takes_media() -> Value {
        json!({
            "protocolVersion": 1,
            "agentInfo": { "name": "Antigravity ACP Server", "version": "1.6.4" },
            "agentCapabilities": { "promptCapabilities": { "image": true, "audio": true, "embeddedContext": true } },
        })
    }

    fn sound_data() -> String {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(crate::media_facts::tests::wav(40))
    }

    fn sound_check() -> mixdog_core_api::domain::provider::ContentPart {
        mixdog_core_api::domain::provider::ContentPart::File {
            source: mixdog_core_api::domain::provider::BinarySource::Base64(sound_data()),
            mime_type: "audio/wav".into(),
            filename: Some("sound-check.wav".into()),
            text: None,
        }
    }

    fn words(text: &str) -> mixdog_core_api::domain::provider::ContentPart {
        mixdog_core_api::domain::provider::ContentPart::Text(text.into(), None)
    }

    #[tokio::test]
    async fn the_installed_program_is_asked_once_what_it_takes_before_any_conversation_runs() {
        let rig = MediaRig::new(takes_media()).await;
        assert_eq!(rig.say("gemini-4-neon", &[words("hello")]).await.unwrap(), "ok");
        assert_eq!(rig.asked(), 0, "a message without a file needs no answer");
        for _ in 0..2 {
            assert_eq!(rig.say("gemini-4-neon", &[sound_check()]).await.unwrap(), "ok");
        }
        assert_eq!(rig.asked(), 1);
        assert_eq!(rig.given(), [vec!["text"], vec!["audio"], vec!["audio"]]);
        *rig.backend.base.version.lock().unwrap() = "1.6.5".to_owned();
        rig.say("gemini-4-neon", &[sound_check()]).await.unwrap();
        assert_eq!(rig.asked(), 2, "an update is another program");
        rig.adapter.pool().shutdown_all().await;
    }

    fn about_gemini() -> ModelRequest {
        ModelRequest { model: "gemini-4-neon".into(), messages: Vec::new(), tools: Vec::new(), options: RequestOptions::default() }
    }

    #[tokio::test]
    async fn what_the_program_takes_is_learned_without_the_account_and_once() {
        let rig = MediaRig::new(takes_media()).await;
        assert_eq!(rig.guarded.media_wire(&about_gemini()).await, MediaWire::Unlearned);
        for _ in 0..3 {
            rig.guarded.learn_media(&about_gemini()).await.unwrap();
        }
        assert_eq!(rig.guarded.media_wire(&about_gemini()).await, MediaWire::AntigravityAcp);
        assert_eq!((rig.asked(), rig.backend.prepared.load(std::sync::atomic::Ordering::Relaxed)), (1, 0));
    }

    #[tokio::test]
    async fn one_question_answers_all_that_wait_and_outlives_the_one_that_asked_it() {
        let rig = MediaRig::new(takes_media()).await;
        rig.backend.answers.forget_permits(1);
        let ask = || {
            let guarded = Arc::clone(&rig.guarded);
            mixdog_rt::spawn("test.ask", TaskClass::Work, async move { guarded.learn_media(&about_gemini()).await })
        };
        let (first, second) = (ask(), ask());
        while rig.asked() == 0 {
            tokio::task::yield_now().await;
        }
        first.abort();
        assert!(first.await.is_err_and(|ended| ended.is_cancelled()));
        rig.backend.answers.add_permits(1);
        second.await.unwrap().unwrap();
        assert_eq!(rig.asked(), 1);
        assert_eq!(rig.guarded.media_wire(&about_gemini()).await, MediaWire::AntigravityAcp);
    }

    /// An update whose program hangs: what the one before took says nothing of it, and a new file does not wait twice.
    #[tokio::test]
    async fn a_program_that_does_not_answer_fails_the_send_once_in_plain_words() {
        let rig = MediaRig::new(takes_media()).await;
        rig.guarded.learn_media(&about_gemini()).await.unwrap();
        *rig.backend.base.version.lock().unwrap() = "1.6.5".to_owned();
        rig.backend.answers.forget_permits(1);
        tokio::time::pause();
        let start = Instant::now();
        assert!(rig.guarded.learn_media(&about_gemini()).await.is_err(), "the check of the message");
        let failed = rig.say("gemini-4-neon", &[sound_check()]).await.expect_err("nothing answered");
        let waited = start.elapsed();
        assert!(waited >= MEDIA_ANSWER_TIMEOUT && waited < MEDIA_ANSWER_TIMEOUT + Duration::from_secs(1), "{waited:?}");
        assert_eq!(
            failed.message,
            "Nothing was sent. Antigravity CLI could not be asked whether it takes audio and video: it did not answer within 10 seconds"
        );
        assert_eq!((failed.should_retry, failed.delivery), (Some(false), DeliveryState::NotSent));
        assert!(rig.given().is_empty());
        assert_eq!(rig.guarded.media_wire(&about_gemini()).await, MediaWire::Unlearned);

        rig.backend.answers.add_permits(1);
        tokio::time::advance(MEDIA_ANSWER_TIMEOUT).await;
        rig.guarded.learn_media(&about_gemini()).await.unwrap();
        assert_eq!(rig.asked(), 3);
    }

    #[tokio::test]
    async fn a_failure_nobody_waited_for_is_as_old_as_its_question() {
        let rig = MediaRig::new(takes_media()).await;
        rig.backend.answers.forget_permits(1);
        tokio::time::pause();
        let guarded = Arc::clone(&rig.guarded);
        let waiter = mixdog_rt::spawn("test.ask", TaskClass::Work, async move { guarded.learn_media(&about_gemini()).await });
        while rig.asked() == 0 {
            tokio::task::yield_now().await;
        }
        waiter.abort();
        tokio::time::sleep(MEDIA_ANSWER_TIMEOUT * 3).await;
        rig.backend.answers.add_permits(1);
        rig.guarded.learn_media(&about_gemini()).await.unwrap();
        assert_eq!(rig.asked(), 2);
    }

    #[tokio::test]
    async fn an_old_file_goes_with_the_next_message_unless_the_program_does_not_tell_what_it_takes() {
        let rig = MediaRig::new(takes_media()).await;
        assert_eq!(rig.say("gemini-4-neon", &[sound_check(), words("go on")]).await.unwrap(), "ok");
        assert_eq!((rig.asked(), rig.given()), (1, vec![vec!["audio".to_owned(), "text".to_owned()]]));
        *rig.backend.base.version.lock().unwrap() = "1.6.5".to_owned();
        rig.backend.answers.close();
        assert_eq!(rig.say("gemini-4-neon", &[sound_check(), words("go on")]).await.unwrap(), "ok");
        assert_eq!((rig.asked(), rig.given()), (2, vec![vec!["text".to_owned(); 2]]));
        rig.adapter.pool().shutdown_all().await;
    }

    /// The app starts again and the conversation goes on: its checkpoint holds the old file, so the session is loaded and given the
    /// new text alone.
    #[tokio::test]
    async fn a_restarted_app_loads_the_session_that_holds_an_old_file_and_sends_only_the_new_text() {
        use mixdog_core_api::domain::provider::{Content, Message, MessageSource, Role};
        let mut answer = takes_media();
        answer["agentCapabilities"]["loadSession"] = json!(true);
        let person = |part| {
            let mut message = Message::new(Role::User, Content::Parts(vec![part]));
            message.source = Some(MessageSource::Prompt);
            message
        };
        let mut history = vec![person(sound_check())];
        let before = MediaRig::new(answer).await;
        assert_eq!(before.send(before.request("gemini-4-neon", history.clone())).await.unwrap(), "ok");
        assert_eq!(before.given(), [vec!["audio"]]);
        before.adapter.pool().shutdown_all().await;

        let after = before.restarted().await;
        history.extend([Message::new(Role::Assistant, Content::Text("ok".into())), person(words("and now?"))]);
        let request = after.request("gemini-4-neon", history);
        assert_eq!(after.send(Arc::clone(&request)).await.unwrap(), "ok");
        assert_eq!(*after.talk.loaded.lock().unwrap(), ["talk"]);
        assert_eq!(after.talk.given.lock().unwrap()[0].last(), Some(&json!({ "type": "text", "text": "and now?" })));
        assert_eq!(after.given(), [vec!["text", "text"]], "the notice of a loaded session, and the message");
        assert!(!request.options.send_identity.take_stages().iter().any(|(stage, _)| *stage == "notice"));
        after.adapter.pool().shutdown_all().await;
    }

    #[tokio::test]
    async fn audio_is_refused_before_it_is_sent_to_a_program_or_a_model_that_does_not_take_it() {
        let deaf_program = json!({ "protocolVersion": 1, "agentCapabilities": { "promptCapabilities": { "image": true } } });
        for (answer, model, code, said) in [
            (deaf_program, "gemini-4-neon", "media-endpoint", "the connection to gemini-4-neon cannot carry audio files."),
            (takes_media(), "claude-sonnet-5-5", "media-model", "claude-sonnet-5-5 takes no audio."),
        ] {
            let rig = MediaRig::new(answer).await;
            let refused = rig.say(model, &[sound_check()]).await.expect_err("refused");
            assert_eq!((refused.code.as_deref(), refused.delivery), (Some(code), DeliveryState::NotSent));
            assert_eq!(refused.message, format!("sound-check.wav was not sent to {model}: {said}"));
            assert!(rig.given().is_empty());
        }
    }

    #[tokio::test]
    async fn a_file_the_provider_refused_is_left_out_of_the_next_message_and_its_bytes_are_in_no_error() {
        let unreadable = format!("\n⚠ Unable to process input audio. Request: {{\"data\":\"{}", &sound_data()[..200]);
        let turned_down = || AcpRpcError::Rpc { code: -32602, message: "Invalid prompt: prompt[1]: audio: media exceeds 20MB limit".into(), data: Value::Null };
        for (end, code) in [
            (Ok(unreadable), Some("media-format")),
            (Ok("\n⚠ Request contains an invalid argument.\n".to_owned()), None),
            (Err(turned_down()), Some("media-format")),
        ] {
            let rig = MediaRig::new(takes_media()).await;
            rig.talk.ends.lock().unwrap().push_back(end);
            let refused = rig.say("gemini-4-neon", &[sound_check()]).await.expect_err("refused");
            assert_eq!((refused.code.as_deref(), refused.kind), (code, ErrorKind::InvalidRequest), "{}", refused.message);
            assert!(!refused.message.contains(&sound_data()[..16]), "{}", refused.message);
            assert_eq!(rig.say("gemini-4-neon", &[sound_check(), words("go on")]).await.unwrap(), "ok");
            assert_eq!(rig.given(), [vec!["audio"], vec!["text", "text"]]);
            rig.adapter.pool().shutdown_all().await;
        }
    }
}
