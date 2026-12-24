//! Model facts the route layer asks the catalog for, Node-shaped:
//! `lookupModelMeta` (`provider-models/model-meta.mjs`), `getModelMetadataSync`
//! truthiness, `fastCapableFor` / `ultrafastCapableFor`
//! (`runtime-core/model-capabilities.mjs`), `openAiDirectSupportsFast` /
//! `Ultrafast`, `supportsAnthropicFastMode`, `modelSupportsServiceTier` and
//! `cachedRouteWindows` (`runtime-core/route-context-state.mjs`).
//!
//! Every read is one load of the resident snapshot; none refreshes. The rows
//! come from the Rust catalog, so a fact the catalog record does not carry
//! (the `fastPricing` / `ultrafastPricing` rate columns) is absent, and the
//! documented-id fallback decides, exactly as for a row silent on it.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;

use mixdog_protocol::ProviderId;
use serde_json::Value;
use serde_json::json;

use super::lookup::Obj;
use super::lookup::enrich_model;
use super::record::Capability;
use super::record::ModelRecord;
use super::record::Thinking;
use super::rosters::CachedWindows;
use super::route_meta::RouteProvider;
use super::service::CatalogService;
use super::store::CatalogSnapshot;
use crate::service::admin_route::clean;
use crate::service::admin_route::truthy;
const FAST_CAPABLE_PROVIDERS: [&str; 6] = ["anthropic", "anthropic-oauth", "openai", "openai-oauth", "cursor-oauth", "cursor-api"];

fn flag(c: Capability) -> Option<bool> {
    match c {
        Capability::Yes => Some(true),
        Capability::No => Some(false),
        Capability::Unknown => None,
    }
}

/// A catalog record as the row `lookupModelMeta` hands the route layer: the
/// fields it states, camelCase, undeclared ones left out.
fn row_of(record: &ModelRecord) -> Value {
    let mut row = serde_json::Map::new();
    row.insert("id".into(), json!(record.id));
    row.insert("provider".into(), json!(record.provider.as_str()));
    let mut put = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            row.insert(key.into(), value);
        }
    };
    put("displayName", record.display_name.as_ref().map(|v| json!(v)));
    put("family", record.family.as_ref().map(|v| json!(v)));
    put("contextWindow", record.context_window.map(|v| json!(v)));
    put("outputTokens", record.output_tokens.map(|v| json!(v)));
    put("inputCostPerM", record.rates.input.map(|v| json!(v)));
    put("outputCostPerM", record.rates.output.map(|v| json!(v)));
    put("cacheReadCostPerM", record.rates.cache_read.map(|v| json!(v)));
    put("cacheWriteCostPerM", record.rates.cache_write.map(|v| json!(v)));
    put("supportsVision", flag(record.vision).map(Value::Bool));
    put("supportsAudioInput", flag(record.audio).map(Value::Bool));
    put("supportsVideoInput", flag(record.video).map(Value::Bool));
    put("supportsFunctionCalling", flag(record.function_calling).map(Value::Bool));
    put("supportsReasoning", flag(record.reasoning).map(Value::Bool));
    put("supportsFastMode", flag(record.fast_mode).map(Value::Bool));
    let levels: &[String] = if record.reasoning_efforts.is_empty() {
        match &record.thinking {
            Thinking::Levels(levels) => levels,
            _ => &[],
        }
    } else {
        &record.reasoning_efforts
    };
    if !levels.is_empty() {
        put("reasoningOptions", Some(json!([{"type": "effort", "values": levels}])));
    }
    Value::Object(row)
}

struct MemoEntry {
    value: Arc<Value>,
    stamp: u64,
}

struct RememberedSnapshot {
    snapshot: Arc<CatalogSnapshot>,
    stamp: u64,
}

#[derive(Clone)]
struct OmittedRecord {
    provider: ProviderId,
    record: ModelRecord,
    stamp: u64,
}

/// `modelMetaByRoute` with `placeholderKeys` (`createModelMetaIndex`): the first answer for a (provider, model) is
/// pinned until a full load remembers the listed row, a fetching lookup replaces a placeholder, or the registry's
/// catalog revision moves and the memo is cleared.
#[derive(Default)]
pub(super) struct MetaMemo {
    /// `observedCatalogRevision`.
    revision: u64,
    /// Monotonic write counter ordering snapshot recalls against individual route writes.
    stamp: u64,
    rows: HashMap<String, MemoEntry>,
    /// Keys holding only the bare-id placeholder: a fetching lookup replaces them.
    placeholders: HashSet<String>,
    /// Latest catalog snapshot recalled by a completed load; expanded on demand per route.
    remembered: Option<RememberedSnapshot>,
    /// Compact records from earlier loads omitted by a later snapshot before invalidation;
    /// expanded on demand so unqueried routes stay resolvable without keeping old snapshots.
    omitted: HashMap<String, OmittedRecord>,
}

impl MetaMemo {
    /// `syncCatalogRevision`'s clearing of `modelMetaByRoute` and `placeholderKeys`.
    pub(super) fn observe(&mut self, revision: u64) {
        if std::mem::replace(&mut self.revision, revision) != revision {
            self.clear();
        }
    }

    pub(super) fn clear(&mut self) {
        self.rows.clear();
        self.placeholders.clear();
        self.remembered = None;
        self.omitted.clear();
    }

    pub(super) fn forget_rows(&mut self) {
        self.rows.clear();
        self.remembered = None;
        self.omitted.clear();
    }

    pub(super) fn forget_remembered(&mut self) {
        self.remembered = None;
        self.omitted.clear();
    }

    fn next_stamp(&mut self) -> u64 {
        self.stamp += 1;
        self.stamp
    }
}

/// Selectability check reusing `is_selectable_llm_model` over only the fields it inspects,
/// avoiding full `listing_value` / cache-row expansion during snapshot diffs.
fn is_selectable_record(record: &ModelRecord) -> bool {
    if record.id.is_empty() {
        return false;
    }
    let mut listing = serde_json::Map::new();
    listing.insert("id".into(), Value::String(record.id.clone()));
    if let Some(display) = &record.display_name {
        listing.insert("display".into(), Value::String(display.clone()));
    }
    if let Some(name) = &record.name {
        listing.insert("name".into(), Value::String(name.clone()));
    }
    if let Some(mode) = &record.mode {
        listing.insert("mode".into(), Value::String(mode.clone()));
    }
    crate::service::admin_models::is_selectable_llm_model(&Value::Object(listing))
}

fn preserve_omitted_records(memo: &mut MetaMemo, prev: &RememberedSnapshot, next: &CatalogSnapshot) {
    for (provider, prev_records) in &prev.snapshot.models {
        let next_records = next.models.get(provider);
        if next_records.is_some_and(|records| prev_records.shares_records(records)) {
            continue;
        }
        let next_ids: HashSet<&str> = next_records
            .map(|records| {
                records.iter().filter(|record| is_selectable_record(record)).map(|record| mixdog_js::js_trim(&record.id)).filter(|id| !id.is_empty()).collect()
            })
            .unwrap_or_default();
        for record in prev_records {
            let clean_id = mixdog_js::js_trim(&record.id);
            if clean_id.is_empty() || next_ids.contains(clean_id) {
                continue;
            }
            let key = meta_key(provider.as_str(), clean_id);
            if memo.omitted.get(&key).is_some_and(|entry| entry.stamp == prev.stamp) {
                continue;
            }
            if memo.rows.get(&key).is_some_and(|entry| entry.stamp >= prev.stamp && !memo.placeholders.contains(&key)) {
                continue;
            }
            if !is_selectable_record(record) {
                continue;
            }
            memo.omitted.insert(key, OmittedRecord { provider: provider.clone(), record: record.clone(), stamp: prev.stamp });
        }
    }
}

/// `modelMetaKey`.
fn meta_key(provider: &str, model: &str) -> String {
    format!("{}\n{}", mixdog_js::js_trim(provider), mixdog_js::js_trim(model))
}
fn placeholder(provider: &str, model: &str) -> Value {
    json!({"id": model, "provider": provider})
}

/// `{ ...cached, id: cached.id || modelId, provider: providerId }`.
fn normalized(cached: &Value, model: &str, provider: &str) -> Value {
    let mut row = cached.as_object().cloned().unwrap_or_default();
    if !truthy(row.get("id")) {
        row.insert("id".into(), json!(model));
    }
    row.insert("provider".into(), json!(provider));
    Value::Object(row)
}

/// `String(model?.id || model || '').trim()` for a route row or a bare id.
fn model_id(model: &Value) -> String {
    let id = if truthy(model.get("id")) { model.get("id") } else { Some(model) };
    clean(id)
}

/// `modelSupportsServiceTier`: the tier is listed, an additional speed tier,
/// or the model's default.
fn supports_service_tier(model: &Value, tier: &str) -> bool {
    if tier.is_empty() || !model.is_object() {
        return false;
    }
    let listed = |key: &str| model.get(key).and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    listed("serviceTiers").iter().any(|t| t.get("id").and_then(Value::as_str) == Some(tier))
        || listed("additionalSpeedTiers").iter().any(|t| t.as_str() == Some(tier))
        || model.get("defaultServiceTier").and_then(Value::as_str) == Some(tier)
}

fn digits(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| b.is_ascii_digit())
}

/// `(?:-\d{4}-\d{2}-\d{2})?$` over what follows a matched id prefix.
fn dated_or_end(rest: &str) -> bool {
    let mut parts = rest.split('-');
    rest.is_empty()
        || (parts.next() == Some("")
            && parts.next().is_some_and(|p| digits(p, 4))
            && parts.next().is_some_and(|p| digits(p, 2))
            && parts.next().is_some_and(|p| digits(p, 2))
            && parts.next().is_none())
}

/// `-\d{4}` right after an id prefix, or the end of the id.
fn year_or_end(rest: &str) -> bool {
    rest.is_empty() || rest.strip_prefix('-').is_some_and(|r| r.len() >= 4 && r.as_bytes()[..4].iter().all(u8::is_ascii_digit))
}

/// `PRE_CATALOG_GPT_56_PLUS` or `PRE_CATALOG_EARLIER_FAST`.
fn documented_fast(id: &str) -> bool {
    const PLUS: [&str; 7] = ["gpt-6-astra", "gpt-6-sol", "gpt-6-luna", "gpt-6.1-sol", "gpt-5.6-sol", "gpt-5.6-terra", "gpt-5.6-luna"];
    PLUS.iter().any(|base| id.strip_prefix(base).is_some_and(dated_or_end))
        || id.strip_prefix("gpt-5.").is_some_and(|tail| ["5", "4", "4-mini"].iter().any(|v| tail.strip_prefix(v).is_some_and(year_or_end)))
}

/// `PRE_CATALOG_ULTRAFAST`.
fn documented_ultrafast(id: &str) -> bool {
    ["gpt-6-astra", "gpt-6.1-sol"].iter().any(|base| id.strip_prefix(base).is_some_and(dated_or_end))
}

/// `^claude-opus-(?:4-8|5|5-5)(?:-\d{8})?(?:$|@)`: a later minor version is its own model (Anthropic serves 5.6 at standard
/// speed only).
fn known_anthropic_fast(id: &str) -> bool {
    let dated_or_end = |rest: &str| rest.is_empty() || rest.strip_prefix('-').is_some_and(|date| digits(date, 8));
    id.split('@')
        .next()
        .and_then(|id| id.strip_prefix("claude-opus-"))
        .is_some_and(|tail| ["4-8", "5", "5-5"].iter().any(|version| tail.strip_prefix(version).is_some_and(dated_or_end)))
}

/// `SNAPSHOT_SUFFIX` removed: `-\d{4}-\d{2}-\d{2}$`.
fn without_snapshot(id: &str) -> &str {
    let Some(cut) = id.len().checked_sub(11) else { return id };
    match id.get(cut..) {
        Some(tail) if tail.starts_with('-') && dated_or_end(tail) => &id[..cut],
        _ => id,
    }
}

impl CatalogService {
    fn record_of<R>(&self, provider: &str, model: &str, read: impl FnOnce(&ModelRecord) -> R) -> Option<R> {
        let snapshot = self.snapshot();
        snapshot.models_of(&ProviderId::from(provider)).iter().find(|r| r.id == model).map(read)
    }

    /// Enriches a catalog record directly without re-scanning the snapshot.
    pub fn listed_meta_of(&self, record: &ModelRecord) -> Value {
        let listed = row_of(record);
        self.with_lookup(|lookup| enrich_model(lookup, &listed))
    }

    /// Builds the cache row (`providerModelCacheRow`) from `record` and its already-built `listing`
    /// object, computing `listed_meta_of` only for providers that support web search.
    pub fn cache_row_of(&self, provider: &str, record: &ModelRecord, listing: &Value) -> Obj {
        let web_search = if crate::service::routes::is_web_search_capable_provider(provider) {
            let catalog_row = self.listed_meta_of(record);
            crate::service::routes::web_search_capable_for(provider, &record.id, Some(listing), Some(&catalog_row))
        } else {
            false
        };
        crate::service::admin_models::provider_model_cache_row(provider, listing, web_search)
    }

    /// The selectable cache row of `record` (`providerModelCacheRow`), or `None` when the id is
    /// empty or the model is not selectable. Hidden custom models still produce a row so routes on
    /// them keep resolving.
    pub fn loaded_row_of(&self, provider: &str, record: &ModelRecord) -> Option<Obj> {
        if record.id.is_empty() {
            return None;
        }
        let listing = crate::service::model_listing::listing_value(record);
        if !crate::service::admin_models::is_selectable_llm_model(&listing) {
            return None;
        }
        Some(self.cache_row_of(provider, record, &listing))
    }

    fn snapshot_loaded_row(&self, snapshot: &CatalogSnapshot, provider: &str, model: &str) -> Option<Value> {
        let clean_provider = mixdog_js::js_trim(provider);
        let clean_model = mixdog_js::js_trim(model);
        if clean_provider.is_empty() || clean_model.is_empty() {
            return None;
        }
        let (name, records) = match snapshot.models.get(&ProviderId::from(clean_provider)) {
            Some(records) => (clean_provider, records),
            None => snapshot.models.iter().find(|(id, _)| mixdog_js::js_trim(id.as_str()) == clean_provider).map(|(id, records)| (id.as_str(), records))?,
        };
        records
            .iter()
            .filter(|record| !record.id.is_empty() && mixdog_js::js_trim(&record.id) == clean_model)
            .find_map(|record| self.loaded_row_of(name, record))
            .map(Value::Object)
    }

    /// Resolves `key` from `MetaMemo`, expanding from the latest remembered snapshot on demand when
    /// that snapshot is newer than any per-route entry. `Err(stamp)` returns the snapshot stamp
    /// that was already checked (or `None` if no snapshot was remembered) so callers can detect a
    /// concurrent snapshot update before falling through.
    fn lookup_memo(&self, key: &str, provider: &str, model: &str, allow_placeholder: bool) -> Result<Arc<Value>, Option<u64>> {
        loop {
            let (snapshot, snap_stamp, omitted) = {
                let memo = self.memo();
                let remembered = memo.remembered.as_ref();
                if let Some(entry) = memo.rows.get(key)
                    && remembered.is_none_or(|snap| entry.stamp >= snap.stamp)
                {
                    return if allow_placeholder || !memo.placeholders.contains(key) {
                        Ok(Arc::clone(&entry.value))
                    } else {
                        Err(remembered.map(|snap| snap.stamp))
                    };
                }
                let Some(snap) = remembered else {
                    return Err(None);
                };
                let omitted = memo.omitted.get(key).filter(|entry| memo.rows.get(key).is_none_or(|existing| entry.stamp > existing.stamp)).cloned();
                (Arc::clone(&snap.snapshot), snap.stamp, omitted)
            };
            let loaded = self
                .snapshot_loaded_row(&snapshot, provider, model)
                .or_else(|| omitted.as_ref().and_then(|entry| self.loaded_row_of(entry.provider.as_str(), &entry.record).map(Value::Object)))
                .map(Arc::new);
            let mut memo = self.memo();
            if memo.remembered.as_ref().map(|snap| snap.stamp) != Some(snap_stamp) {
                continue;
            }
            if let Some(row) = loaded {
                if let Some(existing) = memo.rows.get(key)
                    && existing.stamp > snap_stamp
                {
                    return if allow_placeholder || !memo.placeholders.contains(key) { Ok(Arc::clone(&existing.value)) } else { Err(Some(snap_stamp)) };
                }
                memo.placeholders.remove(key);
                memo.omitted.remove(key);
                memo.rows.insert(key.to_owned(), MemoEntry { value: Arc::clone(&row), stamp: snap_stamp });
                return Ok(row);
            }
            if let Some(existing) = memo.rows.get_mut(key) {
                if existing.stamp < snap_stamp {
                    existing.stamp = snap_stamp;
                }
                let value = Arc::clone(&existing.value);
                return if allow_placeholder || !memo.placeholders.contains(key) { Ok(value) } else { Err(Some(snap_stamp)) };
            }
            return Err(Some(snap_stamp));
        }
    }

    /// The provider's listed row of the model, enriched from the catalog layers (`enrichModels`), or the bare
    /// `{id, provider}` placeholder when the provider lists no such model. Not the route memo: the rows a listing
    /// itself builds (`providerModelCacheRow`, the web-search scan) read the listing as it is now.
    pub fn listed_meta(&self, provider: &str, model: &str) -> Value {
        match self.record_of(provider, model, row_of) {
            Some(listed) => self.with_lookup(|lookup| enrich_model(lookup, &listed)),
            None => json!({"id": model, "provider": provider}),
        }
    }

    /// `lookupModelMeta(provider, model)` (`provider-models/model-meta.mjs`): the memo's answer for the route, which
    /// the first lookup pins (see [`MetaMemo`]).
    pub fn model_meta(&self, provider: &str, model: &str) -> Value {
        self.model_meta_in(provider, model, None)
    }

    /// [`Self::model_meta`] with the provider's config entry, which a caller may hold: the rows a custom provider's
    /// config states are the provider's own (`CustomListing` stores them from the moment it is built), so the memo
    /// reads them from the provider and the entry adds nothing.
    pub fn model_meta_in(&self, provider: &str, model: &str, _entry: Option<&Value>) -> Value {
        let key = meta_key(provider, model);
        let mut memo = loop {
            let checked_snap = match self.lookup_memo(&key, provider, model, true) {
                Ok(meta) => return (*meta).clone(),
                Err(stamp) => stamp,
            };
            let memo = self.memo();
            if memo.remembered.as_ref().map(|snap| snap.stamp) != checked_snap {
                continue;
            }
            if let Some(entry) = memo.rows.get(&key) {
                return (*entry.value).clone();
            }
            break memo;
        };
        let mut warm = false;
        let meta = match self.route_provider(provider) {
            Some(RouteProvider { listing: Some(_), cached }) => match cached.and_then(|cached| cached.cached_row(model)) {
                // `typeof providerImpl.getCachedModelInfo === 'function'` and it answers.
                Some(cached) => Arc::new(normalized(&cached, model, provider)),
                None => {
                    // Not fetching: the bare placeholder, which a fetching lookup replaces.
                    memo.placeholders.insert(key.clone());
                    warm = true;
                    Arc::new(placeholder(provider, model))
                }
            },
            // No provider, or none with `listModels`: the fallback is pinned for good.
            _ => Arc::new(placeholder(provider, model)),
        };
        let stamp = memo.next_stamp();
        memo.rows.insert(key, MemoEntry { value: Arc::clone(&meta), stamp });
        drop(memo);
        // `scheduleProviderModelWarmup()`: the load that follows replaces the placeholder (`remember`).
        if warm {
            self.schedule_warmup();
        }
        (*meta).clone()
    }

    /// `lookupModelMeta(provider, model, { allowFetch: true })`: a pinned row stands (a placeholder does not); the
    /// provider's cached row, else what its `listModels()` returns in this call (`models.find(m => m.id === model)`,
    /// the row unchanged) or the fallback. That answer is pinned only while the registry's catalog revision and the
    /// provider-models load sequence are the ones the fetch began under (`snapshotIsCurrent`); a listing that throws
    /// answers the fallback and pins nothing.
    pub async fn model_meta_fetching(&self, provider: &str, model: &str, _entry: Option<&Value>) -> Value {
        let key = meta_key(provider, model);
        let (revision, seq) = loop {
            let checked_snap = match self.lookup_memo(&key, provider, model, false) {
                Ok(meta) => return (*meta).clone(),
                Err(stamp) => stamp,
            };
            let memo = self.memo();
            if memo.remembered.as_ref().map(|snap| snap.stamp) != checked_snap {
                continue;
            }
            if let Some(entry) = memo.rows.get(&key).filter(|_| !memo.placeholders.contains(&key)) {
                return (*entry.value).clone();
            }
            break (self.catalog_revision(), self.load_seq());
        };
        let listing = match self.route_provider(provider) {
            Some(RouteProvider { listing: Some(listing), cached }) => {
                if let Some(cached) = cached.and_then(|cached| cached.cached_row(model)) {
                    let meta = Arc::new(normalized(&cached, model, provider));
                    let mut memo = self.memo();
                    let stamp = memo.next_stamp();
                    memo.rows.insert(key, MemoEntry { value: Arc::clone(&meta), stamp });
                    return (*meta).clone();
                }
                listing
            }
            _ => {
                let meta = Arc::new(placeholder(provider, model));
                let mut memo = self.memo();
                let stamp = memo.next_stamp();
                memo.rows.insert(key, MemoEntry { value: Arc::clone(&meta), stamp });
                return (*meta).clone();
            }
        };
        let Ok(rows) = listing.list_rows().await else { return placeholder(provider, model) };
        let meta = rows.into_iter().find(|row| row.get("id").and_then(Value::as_str) == Some(model)).unwrap_or_else(|| Arc::new(placeholder(provider, model)));
        let mut memo = self.memo();
        if revision == self.catalog_revision() && seq == self.load_seq() {
            memo.placeholders.remove(&key);
            memo.omitted.remove(&key);
            let stamp = memo.next_stamp();
            memo.rows.insert(key, MemoEntry { value: Arc::clone(&meta), stamp });
        }
        (*meta).clone()
    }
    /// `providerImpl.getCachedModelInfo(model)` asked of the registered provider itself, outside the memo (the step
    /// judge's ladder asks every provider this way): `None` for a provider without the function or without the row.
    pub fn cached_row(&self, provider: &str, model: &str) -> Option<Arc<Value>> {
        // Publication can succeed even when saving the roster failed. The picker uses the published rows.
        if provider == "openai-oauth"
            && let Some(rows) = self.snapshot().models.get(&ProviderId::from(provider))
        {
            let listed = rows.iter().find(|r| r.id == model)?;
            let mut row = crate::service::model_listing::listing_value(listed);
            if let Some(budget) = listed.persistent_turn_budget {
                row["persistentTurnBudget"] = json!(budget);
            }
            return Some(Arc::new(row));
        }
        if let Some(row) = self.route_provider(provider).and_then(|route| route.cached).and_then(|cached| cached.cached_row(model)) {
            return Some(row);
        }
        // `openai-oauth.mjs` `getCachedModelInfo(model)` is `findCachedCodexModel(model)`: the saved Codex roster's row
        // (an expired file too), which is where an account's models carry their reasoning levels.
        if provider == "openai-oauth" {
            return self.rosters.load().row(provider, model).map(Arc::new);
        }
        None
    }

    /// `meta.remember(provider, model, meta)`: the row replaces what the route memo holds.
    pub fn remember_meta(&self, provider: &str, model: &str, meta: Value) {
        let key = meta_key(provider, model);
        let mut memo = self.memo();
        memo.placeholders.remove(&key);
        memo.omitted.remove(&key);
        let stamp = memo.next_stamp();
        memo.rows.insert(key, MemoEntry { value: Arc::new(meta), stamp });
    }

    /// Recalls `snapshot` as the loaded catalog backing the route memo without eagerly expanding
    /// every model into resident JSON; routes materialize on demand on lookup. Selectable records
    /// omitted from a newer snapshot stay resolvable until invalidation without retaining old snapshots.
    pub fn remember_loaded_snapshot(&self, snapshot: Arc<CatalogSnapshot>) {
        let mut memo = self.memo();
        let stamp = memo.next_stamp();
        if let Some(prev) = memo.remembered.take()
            && !prev.snapshot.models.shares_map(&snapshot.models)
        {
            preserve_omitted_records(&mut memo, &prev, &snapshot);
            if !memo.omitted.is_empty() {
                memo.omitted.retain(|_, entry| {
                    let clean_id = mixdog_js::js_trim(&entry.record.id);
                    snapshot
                        .models
                        .get(&entry.provider)
                        .is_none_or(|records| !records.iter().any(|r| mixdog_js::js_trim(&r.id) == clean_id && is_selectable_record(r)))
                });
            }
        }
        memo.remembered = Some(RememberedSnapshot { snapshot, stamp });
    }

    /// `modelMetaByRoute.clear()` of `invalidateProviderCaches` (the placeholder keys stay, as in Node).
    pub fn forget_route_meta(&self) {
        self.memo().forget_rows();
    }

    pub(super) fn forget_remembered_snapshot(&self) {
        self.memo().forget_remembered();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn route_memo_entries(&self) -> usize {
        self.memo().rows.len()
    }

    /// The route memo, dropped first when the registry's catalog revision moved (`syncCatalogRevision`).
    fn memo(&self) -> std::sync::MutexGuard<'_, MetaMemo> {
        let mut memo = self.meta.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        memo.observe(self.catalog_revision());
        memo
    }

    /// `getModelMetadataSync(id, provider)`: the merged catalog metadata.
    pub fn sync_meta(&self, id: &str, provider: &str) -> Option<Obj> {
        if id.is_empty() {
            return None;
        }
        self.with_lookup(|lookup| lookup.lookup(id, provider, None))
    }

    /// Whether the catalog has metadata for the model, which is what
    /// `set-route.mjs:57` asks (`getModelMetadataSync(model, provider)` is non-null).
    pub fn catalog_knows(&self, model: &str, provider: &str) -> bool {
        self.sync_meta(model, provider).is_some()
    }

    /// The `supportsFastMode` the catalog declares for `provider`'s model.
    fn declared_fast(&self, provider: &str, id: &str) -> Option<bool> {
        self.sync_meta(id, provider)?.get("supportsFastMode").and_then(Value::as_bool)
    }

    /// `openAiCatalogMeta(model)`: the metadata of the id, else of the id
    /// without a dated snapshot suffix.
    fn openai_catalog_meta(&self, id: &str) -> Option<Obj> {
        if id.is_empty() {
            return None;
        }
        self.sync_meta(id, "openai").or_else(|| {
            let base = without_snapshot(id);
            (base != id && !base.is_empty()).then(|| self.sync_meta(base, "openai")).flatten()
        })
    }
    /// `openAiDirectSupportsFast`: the catalog's declaration decides, a
    /// published Priority rate is the same declaration, and a row silent on
    /// Fast keeps the documented ids.
    fn openai_direct_fast(&self, model: &Value) -> bool {
        let id = model_id(model);
        if let Some(meta) = self.openai_catalog_meta(&id) {
            if let Some(declared) = meta.get("supportsFastMode").and_then(Value::as_bool) {
                return declared;
            }
            if truthy(meta.get("fastPricing")) {
                return true;
            }
        }
        documented_fast(&id)
    }

    /// `fastCapableFor(provider, model, effort, modelParameters)`.
    pub fn fast_capable(&self, provider: &str, model: &Value, effort: Option<&str>, params: &Value) -> bool {
        let p = mixdog_js::js_trim(provider);
        if !FAST_CAPABLE_PROVIDERS.contains(&p) {
            return false;
        }
        if p == "cursor-oauth" || p == "cursor-api" {
            return cursor_fast(model, effort, params);
        }
        if p == "openai-oauth" {
            return supports_service_tier(model, "priority");
        }
        if let Some(own) = model.get("supportsFastMode").and_then(Value::as_bool) {
            return own;
        }
        let id = model_id(model);
        if let Some(declared) = self.declared_fast(p, &id) {
            return declared;
        }
        match p {
            "openai" => self.openai_direct_fast(model),
            _ => self.supports_anthropic_fast_mode(&id),
        }
    }

    /// `supportsAnthropicFastMode(model)`: the catalog's declaration decides;
    /// the id pattern is the offline floor for a model it says nothing about.
    pub fn supports_anthropic_fast_mode(&self, model: &str) -> bool {
        let id = model.to_lowercase().replace('.', "-");
        !id.is_empty() && self.declared_fast("anthropic", &id).unwrap_or_else(|| known_anthropic_fast(&id))
    }

    /// `ultrafastCapableFor(provider, model)`.
    pub fn ultrafast_capable(&self, provider: &str, model: &Value) -> bool {
        match mixdog_js::js_trim(provider) {
            "openai" => {
                let id = model_id(model);
                self.openai_catalog_meta(&id).is_some_and(|m| truthy(m.get("ultrafastPricing"))) || documented_ultrafast(&id)
            }
            "openai-oauth" => supports_service_tier(model, "ultrafast"),
            _ => false,
        }
    }

    /// `cachedRouteWindows(provider, model)`: the windows the provider's
    /// persisted roster row states, from the roster snapshot of the last refresh.
    pub fn cached_windows(&self, provider: &str, model: &str) -> Option<CachedWindows> {
        self.rosters.load().windows(provider, model)
    }
}

/// The Cursor branch of `fastCapableFor`: fast variants by effort and parameters.
fn cursor_fast(model: &Value, effort: Option<&str>, params: &Value) -> bool {
    let fast_efforts: Vec<String> = model.get("fastEfforts").and_then(Value::as_array).map(|a| a.iter().map(|v| clean(Some(v))).collect()).unwrap_or_default();
    if model.get("fastCapable") != Some(&Value::Bool(true)) && fast_efforts.is_empty() {
        return false;
    }
    let selected = clean(effort.map(Value::from).as_ref());
    if let Some(variants) = model.get("parameterVariants").and_then(Value::as_array).filter(|v| !v.is_empty()) {
        let empty = serde_json::Map::new();
        let parameters = params.as_object().unwrap_or(&empty);
        return variants.iter().any(|variant| {
            variant.get("fast").and_then(Value::as_str) == Some("true")
                && (selected.is_empty() || !truthy(variant.get("effort")) || clean(variant.get("effort")) == selected)
                && parameters.iter().all(|(key, value)| !truthy(variant.get(key)) || clean(variant.get(key)) == clean(Some(value)))
        });
    }
    selected.is_empty() || fast_efforts.is_empty() || fast_efforts.contains(&selected)
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::catalog::CatalogSnapshot;
    use crate::catalog::ModelsDevSource;

    pub(in crate::catalog) struct Offline;
    #[async_trait::async_trait]
    impl crate::transport::http::HttpSend for Offline {
        async fn send(
            &self,
            _: mixdog_core_api::domain::provider::WireRequest,
            _exchange: crate::transport::Exchange,
        ) -> Result<crate::transport::http::HttpResponse, mixdog_core_api::domain::provider::ProviderError> {
            Err(mixdog_core_api::domain::provider::ProviderError::new(
                mixdog_core_api::domain::provider::ErrorKind::Transient,
                mixdog_core_api::domain::provider::DeliveryState::NotSent,
            ))
        }
    }

    #[test]
    fn documented_ids_match_the_node_patterns() {
        for id in ["gpt-5.5", "gpt-5.4-mini", "gpt-5.4-2025", "gpt-5.5-1234x", "gpt-6-sol-2026-01-02", "gpt-5.6-terra"] {
            assert!(documented_fast(id), "{id}");
        }
        for id in ["gpt-5.3", "gpt-5.5x", "gpt-5.4-mini-1", "gpt-6-sol-2026-01", "gpt-5.6", "xgpt-5.5"] {
            assert!(!documented_fast(id), "{id}");
        }
        assert!(documented_ultrafast("gpt-6.1-sol-2026-01-02"));
        assert!(!documented_ultrafast("gpt-6-luna"));
        assert!(known_anthropic_fast("claude-opus-4-8-20260101") && known_anthropic_fast("claude-opus-5@x"));
        assert!(!known_anthropic_fast("claude-opus-4-80") && !known_anthropic_fast("claude-opus-4-7"));
        assert!(known_anthropic_fast("claude-opus-5") && known_anthropic_fast("claude-opus-5-5-20261001"));
        assert!(!known_anthropic_fast("claude-opus-5-6") && !known_anthropic_fast("claude-opus-5-6-20261221"));
        assert_eq!(without_snapshot("gpt-5-2025-08-07"), "gpt-5");
        assert_eq!(without_snapshot("gpt-5-20250807"), "gpt-5-20250807");
    }

    pub(in crate::catalog) fn io() -> crate::oauth::CredentialIo {
        let tokens = mixdog_rt::testing::tokens();
        crate::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io }
    }
    async fn service_in(dir: &std::path::Path, records: Vec<ModelRecord>) -> CatalogService {
        let mut snapshot = CatalogSnapshot::default();
        for record in records {
            snapshot.models.entry(record.provider.clone()).or_default().push(record);
        }
        let metadata = ModelsDevSource::new(Arc::new(Offline), dir.to_path_buf(), io());
        CatalogService::cold_start(snapshot, Vec::new(), metadata).await
    }
    async fn service(records: Vec<ModelRecord>) -> CatalogService {
        let dir = tempfile::tempdir().unwrap();
        service_in(dir.path(), records).await
    }
    async fn write_roster(dir: &std::path::Path, file: &str, text: &str) {
        let (path, text) = (dir.join(file), text.to_owned());
        io().write_job(move |lane| {
            mixdog_statefile::write_file(lane, &path, text.as_bytes(), &mixdog_statefile::Opts::default()).map(drop).map_err(std::io::Error::other)
        })
        .await
        .unwrap();
    }
    /// Node reads the roster file on every call (`readModelsFromCacheFile`): a service built before the file
    /// existed sees it at once, sees a rewrite at once, and holds nothing in between. The file is the one of the identity
    /// the listings noted, and only a roster fetched for it is read.
    #[tokio::test]
    async fn cached_windows_read_the_roster_file_on_every_call() {
        let dir = tempfile::tempdir().unwrap();
        let s = service_in(dir.path(), Vec::new()).await.with_rosters(dir.path().to_path_buf());
        s.roster_accounts.note(super::super::oauth_cache::Roster::Codex, Some("acct-1"));
        let file = super::super::oauth_cache::Roster::Codex.keyed_file("acct-1");
        assert!(s.cached_windows("openai-oauth", "gpt-5.5").is_none(), "no file yet");
        write_roster(dir.path(), "openai-oauth-models.json", r#"{"models":[{"id":"gpt-5.5","contextWindow":64000}]}"#).await;
        assert!(s.cached_windows("openai-oauth", "gpt-5.5").is_none(), "the 1.4.5 file names no account and is not read");
        write_roster(
            dir.path(),
            &file,
            r#"{"account":"acct-1","provenance":"fetched","models":[{"id":"gpt-5.5","contextWindow":272000,"maxContextWindow":1000000}]}"#,
        )
        .await;
        let w = s.cached_windows("openai-oauth", "gpt-5.5").unwrap();
        assert_eq!(serde_json::to_value(w).unwrap(), json!({"contextWindow": 272000.0, "maxContextWindow": 1000000.0}));
        assert!(s.cached_windows("openai-oauth", "other").is_none());
        write_roster(dir.path(), &file, r#"{"account":"acct-1","provenance":"fetched","models":[{"id":"gpt-5.5","contextWindow":128000}]}"#).await;
        let w = s.cached_windows("openai-oauth", "gpt-5.5").unwrap();
        assert_eq!((w.context_window, w.max_context_window), (128000.0, 0.0), "the rewrite is what the next call reads");
        write_roster(dir.path(), &file, "not json").await;
        assert!(s.cached_windows("openai-oauth", "gpt-5.5").is_none(), "a damaged file is no rows");
    }
    #[tokio::test]
    async fn published_subscription_levels_win_over_the_previous_roster_file() {
        let dir = tempfile::tempdir().unwrap();
        let provider = "openai-oauth";
        let mut enabled = ModelRecord::new(ProviderId::from(provider), "new");
        enabled.reasoning_efforts = vec!["high".into(), "persistent".into()];
        let mut disabled = ModelRecord::new(ProviderId::from(provider), "old");
        disabled.reasoning_efforts = vec!["high".into()];
        let s = service_in(dir.path(), vec![enabled, disabled]).await.with_rosters(dir.path().to_path_buf());
        let roster = super::super::oauth_cache::Roster::Codex;
        s.roster_accounts.note(roster, Some("acct-1"));
        let stale = json!({"account":"acct-1","provenance":"fetched","models":[
            {"id":"new","reasoningLevels":["high"]},
            {"id":"old","reasoningLevels":["high","persistent"]}
        ]});
        write_roster(dir.path(), &roster.keyed_file("acct-1"), &stale.to_string()).await;
        let offers = |id| crate::effort::effort_options_for(provider, &s.cached_row(provider, id).unwrap(), None);
        assert_eq!(offers("new"), ["high", "persistent"]);
        assert_eq!(offers("old"), ["high"]);
    }

    #[tokio::test]
    async fn cursor_fast_follows_variants_and_efforts() {
        let s = service(Vec::new()).await;
        let model = json!({"id": "c", "fastCapable": true, "fastEfforts": ["low", "high"]});
        assert!(s.fast_capable("cursor-oauth", &model, Some("high"), &json!({})));
        assert!(!s.fast_capable("cursor-oauth", &model, Some("medium"), &json!({})));
        assert!(s.fast_capable("cursor-api", &model, None, &json!({})));
        assert!(!s.fast_capable("cursor-oauth", &json!({"id": "c"}), None, &json!({})));
        let variants = json!({"id": "c", "fastCapable": true, "parameterVariants": [
            {"fast": "true", "effort": "high", "thinking": "on"},
            {"fast": "false", "effort": "low"}
        ]});
        assert!(s.fast_capable("cursor-oauth", &variants, Some("high"), &json!({"thinking": "on"})));
        assert!(!s.fast_capable("cursor-oauth", &variants, Some("high"), &json!({"thinking": "off"})));
        assert!(!s.fast_capable("cursor-oauth", &variants, Some("low"), &json!({})));
    }

    #[tokio::test]
    async fn remembered_snapshot_expands_on_demand_preserving_hidden_rows_precedence_and_invalidation() {
        use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

        struct CountingListing(Arc<AtomicUsize>);
        #[async_trait::async_trait]
        impl crate::catalog::ListedRows for CountingListing {
            async fn list_rows(&self) -> Result<Vec<Arc<Value>>, ()> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(vec![Arc::new(json!({"id": "fetched-only", "provider": "custom-1", "display": "Fetched"}))])
            }
        }

        let mut visible = ModelRecord::new(ProviderId::from("custom-1"), "m-visible");
        visible.display_name = Some("Visible Model".into());
        visible.context_window = Some(128_000);
        visible.effective = true;
        let mut hidden = ModelRecord::new(ProviderId::from("custom-1"), "m-hidden");
        hidden.display_name = Some("Hidden Model".into());
        hidden.hidden = true;
        hidden.manual = true;
        hidden.effective = true;
        let mut embed = ModelRecord::new(ProviderId::from("custom-1"), "text-embedding-3");
        embed.mode = Some("embedding".into());

        let s = service(vec![visible, hidden, embed]).await;
        let fetches = Arc::new(AtomicUsize::new(0));
        let rev = Arc::new(AtomicU64::new(1));
        {
            let rev = Arc::clone(&rev);
            s.bind_revision(move || rev.load(Ordering::SeqCst));
        }
        {
            let fetches = Arc::clone(&fetches);
            s.bind_providers(Arc::new(move |provider| {
                (provider == "custom-1").then(|| RouteProvider { cached: None, listing: Some(Arc::new(CountingListing(Arc::clone(&fetches)))) })
            }));
        }
        let populated = s.snapshot();

        // Cold lookup pins a placeholder before any load.
        assert_eq!(s.model_meta("custom-1", "m-visible"), json!({"id": "m-visible", "provider": "custom-1"}));
        assert_eq!(s.route_memo_entries(), 1);

        // Recalling the loaded snapshot expands zero extra routes upfront.
        s.remember_loaded_snapshot(Arc::clone(&populated));
        assert_eq!(s.route_memo_entries(), 1, "unqueried catalog models must not be eagerly expanded into MetaMemo");

        // Fetching lookup resolves the loaded row in place of the placeholder without calling list_rows.
        let resolved = s.model_meta_fetching("custom-1", "m-visible", None).await;
        assert_eq!(resolved["display"], json!("Visible Model"));
        assert_eq!(resolved["contextWindow"], json!(128_000));
        assert_eq!(fetches.load(Ordering::SeqCst), 0);

        // Hidden custom model resolves on demand when queried.
        let hidden_row = s.model_meta("custom-1", "m-hidden");
        assert_eq!(hidden_row["display"], json!("Hidden Model"));
        assert_eq!(hidden_row["hidden"], json!(true));
        assert_eq!(s.route_memo_entries(), 2);

        // Non-selectable model is not served from the remembered snapshot.
        assert_eq!(s.model_meta("custom-1", "text-embedding-3"), json!({"id": "text-embedding-3", "provider": "custom-1"}));

        // Explicit remember_meta after a load overrides the remembered snapshot.
        s.remember_meta("custom-1", "m-visible", json!({"id": "m-visible", "provider": "custom-1", "display": "Overridden"}));
        assert_eq!(s.model_meta("custom-1", "m-visible")["display"], json!("Overridden"));

        // Missing route still fetches when model_meta_fetching is asked.
        let fetched = s.model_meta_fetching("custom-1", "fetched-only", None).await;
        assert_eq!(fetched["display"], json!("Fetched"));
        assert_eq!(fetches.load(Ordering::SeqCst), 1);

        // A later refresh omitting an unqueried custom model or reclassifying its display to an excluded type without a revision bump preserves its earlier metadata until invalidation.
        let mut omitted_model = ModelRecord::new(ProviderId::from("custom-1"), "m-omitted");
        omitted_model.display_name = Some("Omitted Custom".into());
        omitted_model.context_window = Some(64_000);
        omitted_model.effective = true;
        let mut reclassified_model = ModelRecord::new(ProviderId::from("custom-1"), "m-reclassified");
        reclassified_model.display_name = Some("Custom Chat".into());
        reclassified_model.context_window = Some(32_000);
        reclassified_model.effective = true;
        let mut kept_model = ModelRecord::new(ProviderId::from("custom-1"), "m-kept");
        kept_model.display_name = Some("Kept V1".into());
        kept_model.effective = true;
        let mut snap1 = CatalogSnapshot::default();
        snap1.models.insert(ProviderId::from("custom-1"), vec![omitted_model.clone(), reclassified_model.clone(), kept_model.clone()]);
        let mut reclassified_excluded = reclassified_model.clone();
        reclassified_excluded.display_name = Some("Custom Image".into());
        let mut kept_v2 = kept_model;
        kept_v2.display_name = Some("Kept V2".into());
        let mut snap2 = CatalogSnapshot::default();
        snap2.models.insert(ProviderId::from("custom-1"), vec![reclassified_excluded.clone(), kept_v2.clone()]);
        let mut omitted_excluded = omitted_model.clone();
        omitted_excluded.display_name = Some("Omitted Audio".into());
        let mut snap2b = CatalogSnapshot::default();
        snap2b.models.insert(ProviderId::from("custom-1"), vec![omitted_excluded, reclassified_excluded, kept_v2.clone()]);
        s.forget_route_meta();
        s.remember_loaded_snapshot(Arc::new(snap1));
        s.remember_loaded_snapshot(Arc::new(snap2));
        s.remember_loaded_snapshot(Arc::new(snap2b));
        assert_eq!(s.route_memo_entries(), 0, "replacing a snapshot must not eagerly expand omitted or kept rows");
        let omitted_meta = s.model_meta("custom-1", "m-omitted");
        assert_eq!(omitted_meta["display"], json!("Omitted Custom"));
        assert_eq!(omitted_meta["contextWindow"], json!(64_000));
        let reclassified_meta = s.model_meta("custom-1", "m-reclassified");
        assert_eq!(reclassified_meta["display"], json!("Custom Chat"));
        assert_eq!(reclassified_meta["contextWindow"], json!(32_000));
        assert_eq!(s.model_meta("custom-1", "m-kept")["display"], json!("Kept V2"));

        // Re-adding previously omitted or excluded models as selectable supersedes the carried records.
        let mut omitted_v2 = omitted_model;
        omitted_v2.display_name = Some("Omitted Restored".into());
        let mut reclassified_v2 = reclassified_model;
        reclassified_v2.display_name = Some("Custom Chat V2".into());
        let mut snap3 = CatalogSnapshot::default();
        snap3.models.insert(ProviderId::from("custom-1"), vec![omitted_v2, reclassified_v2, kept_v2]);
        s.remember_loaded_snapshot(Arc::new(snap3));
        assert_eq!(s.model_meta("custom-1", "m-omitted")["display"], json!("Omitted Restored"));
        assert_eq!(s.model_meta("custom-1", "m-reclassified")["display"], json!("Custom Chat V2"));
        // forget_route_meta clears cached entries, remembered snapshot, and omitted records.
        s.forget_route_meta();
        assert_eq!(s.route_memo_entries(), 0);
        assert_eq!(s.model_meta("custom-1", "m-hidden"), json!({"id": "m-hidden", "provider": "custom-1"}));
        assert_eq!(s.model_meta("custom-1", "m-omitted"), json!({"id": "m-omitted", "provider": "custom-1"}));

        // Account invalidation drops remembered snapshot and omitted records even before forget_route_meta.
        s.remember_loaded_snapshot(Arc::clone(&populated));
        s.remember_loaded_snapshot(Arc::new(CatalogSnapshot::default()));
        s.invalidate_accounts();
        assert_eq!(s.model_meta("custom-1", "m-visible"), json!({"id": "m-visible", "provider": "custom-1"}));

        // Revision change clears everything including remembered snapshot and omitted records.
        s.remember_loaded_snapshot(populated);
        s.remember_loaded_snapshot(Arc::new(CatalogSnapshot::default()));
        rev.fetch_add(1, Ordering::SeqCst);
        assert_eq!(s.route_memo_entries(), 0);
        assert_eq!(s.model_meta("custom-1", "m-visible"), json!({"id": "m-visible", "provider": "custom-1"}));
    }
}
