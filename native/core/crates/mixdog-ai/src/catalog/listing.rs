//! What an adapter does to its listed rows, as Node does it at each adapter
//! (`enrichModels`, then `sanitizeModelList`): the shared steps, over the
//! adapter's own [`ModelRecord`]s. The adapter calls them at the sites Node
//! does, and wraps them with its own steps (the compat family restores native
//! limits and mode, Grok clears `outputTokens`); no step is applied by the
//! catalog on its behalf.
//!
//! The rows carry the limits, display name, vision/reasoning flags, effort
//! ladder (`picker.reasoning_options`) and mode. Prices and the other
//! capability flags have no field on a listed row; they are derived from the
//! same tables whenever the catalog is asked for a model's facts
//! (`CatalogService::model_meta`).

use std::sync::Arc;

use arc_swap::ArcSwap;
use mixdog_core_api::domain::media_input::MediaInputs;
use mixdog_core_api::domain::provider::EnrichedRow;
use mixdog_core_api::domain::provider::ModelRecord;
use mixdog_core_api::domain::provider::ReasoningOption;
use serde_json::Value;
use serde_json::json;

use super::ModelsDev;
use super::ModelsDevSource;
use super::lookup::Lookup;
use super::lookup::enrich_model_stating;
use super::lookup::models_dev_provider_id;
use super::rosters::Rosters;
use super::sanitize::Context;
use super::sanitize::sanitize_model_list;
use super::sanitize::stale_months;

/// The resident tables the enrichment reads.
#[derive(Default, Clone)]
struct Layers {
    litellm: Option<Arc<ModelsDev>>,
    models_dev: Option<Arc<ModelsDev>>,
    rosters: Arc<Rosters>,
    /// Where the models.dev table loads from, for a listing that must not read it cold ([`ListingLookup::load_models_dev`]).
    source: Option<Arc<ModelsDevSource>>,
}

/// A handle adapters hold to run the listing steps. The catalog service
/// publishes the tables into it; before it does (a cold start) the steps see
/// empty tables, as Node's do before its catalogs load.
#[derive(Clone, Default)]
pub struct ListingLookup(Arc<ArcSwap<Layers>>, RosterRefresh);

/// What a provider's roster refresh runs (`_refreshModelCache`): the forced listing of that provider, which ignores the
/// roster's TTL and rewrites its file. Bound once by the process composition, read by every adapter that replays an
/// unknown model after a refresh (OpenAI's Codex route, Anthropic's subscription route).
pub type RefreshRoster = Arc<dyn Fn(String) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send + Sync>;

#[derive(Clone, Default)]
struct RosterRefresh(Arc<std::sync::OnceLock<RefreshRoster>>);

/// The Node-shaped row the lookup reads for a listed record.
fn row_of(provider: &str, record: &ModelRecord) -> Value {
    let mut row = serde_json::Map::new();
    row.insert("id".into(), json!(record.id));
    row.insert("provider".into(), json!(provider));
    if let Some(v) = &record.display_name {
        row.insert("display".into(), json!(v));
    }
    if let Some(v) = &record.name {
        row.insert("name".into(), json!(v));
    }
    if let Some(v) = record.context_window {
        row.insert("contextWindow".into(), json!(v));
    }
    if let Some(v) = record.max_context_window {
        row.insert("maxContextWindow".into(), json!(v));
    }
    if let Some(v) = record.runtime_context_window {
        row.insert("runtimeContextWindow".into(), json!(v));
    }
    if let Some(v) = record.max_output_tokens {
        row.insert("outputTokens".into(), json!(v));
    }
    for (key, value) in prices(record) {
        if let Some(v) = value.filter(|v| v.is_finite()) {
            row.insert(key.into(), json!(v));
        }
    }
    if let Some(v) = record.supports_images {
        row.insert("supportsVision".into(), json!(v));
    }
    if let Some(v) = record.supports_audio {
        row.insert("supportsAudioInput".into(), json!(v));
    }
    if let Some(v) = record.supports_video {
        row.insert("supportsVideoInput".into(), json!(v));
    }
    if let Some(v) = record.supports_reasoning {
        row.insert("supportsReasoning".into(), json!(v));
    }
    if let Some(v) = record.supports_prompt_caching {
        row.insert("supportsPromptCaching".into(), json!(v));
    }
    if !record.reasoning_levels.is_empty() {
        row.insert("reasoningLevels".into(), json!(record.reasoning_levels));
    }
    if !record.picker.reasoning_options.is_empty() {
        row.insert("reasoningOptions".into(), json!(record.picker.reasoning_options));
    }
    if let Some(v) = &record.mode {
        row.insert("mode".into(), json!(v));
    }
    if let Some(v) = record.created {
        row.insert("created".into(), json!(v));
    }
    if let Some(v) = &record.reasoning_content_field {
        row.insert("reasoningContentField".into(), json!(v));
    }
    Value::Object(row)
}

pub(super) fn prices(record: &ModelRecord) -> [(&'static str, Option<f64>); 4] {
    [
        ("inputCostPerM", record.input_cost_per_m),
        ("outputCostPerM", record.output_cost_per_m),
        ("cacheReadCostPerM", record.cache_read_cost_per_m),
        ("cacheWriteCostPerM", record.cache_write_cost_per_m),
    ]
}

fn finite(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|v| v.is_finite())
}

fn positive(value: Option<&Value>) -> Option<u64> {
    value.and_then(Value::as_f64).filter(|n| *n > 0.0).map(|n| n as u64)
}

/// A provider's own step after `enrichModels` writes a key of the row it stores (`{ ...row, contextWindow }`,
/// `name`, ...); `None` removes the key. The record's typed field is set by the caller. A record with no stored row
/// has nothing to restate.
pub fn restate_row(record: &mut ModelRecord, key: &str, value: Option<Value>) {
    let Some(row) = record.enriched.0.as_mut() else { return };
    match value {
        Some(value) => row.insert(key.to_owned(), value),
        None => row.shift_remove(key),
    };
}

/// The compat family's step after enrichment (`openai-compat-models.mjs:184-190`):
/// the listing's own limits and mode are restored over what enrichment derived.
/// `native` and `enriched` are the same rows, in the same order.
pub fn keep_native(native: &[ModelRecord], enriched: Vec<ModelRecord>) -> Vec<ModelRecord> {
    enriched
        .into_iter()
        .zip(native)
        .map(|(mut row, native)| {
            if native.context_window.is_some_and(|n| n > 0) {
                row.context_window = native.context_window;
                restate_row(&mut row, "contextWindow", native.context_window.map(Value::from));
            }
            if native.max_output_tokens.is_some_and(|n| n > 0) {
                row.max_output_tokens = native.max_output_tokens;
                restate_row(&mut row, "outputTokens", native.max_output_tokens.map(Value::from));
            }
            if native.mode.as_deref().is_some_and(|m| !m.is_empty()) {
                row.mode.clone_from(&native.mode);
                restate_row(&mut row, "mode", native.mode.clone().map(Value::from));
            }
            row
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_stated_cache_read_price_marks_prompt_caching() {
        let lookup = ListingLookup::with_models_dev(&json!({"openai": {"models": {
            "cached-model": {"id": "cached-model", "cost": {"input": 1.0, "output": 2.0, "cache_read": 0.1}},
            "plain-model": {"id": "plain-model", "cost": {"input": 1.0, "output": 2.0}},
        }}}));
        assert!(lookup.supports_prompt_caching("openai", "cached-model"));
        assert!(!lookup.supports_prompt_caching("openai", "plain-model"));
        assert!(!lookup.supports_prompt_caching("openai", "unknown-model"));
    }

    #[test]
    fn the_models_dev_rows_are_read_under_the_mapped_provider_id() {
        let lookup = ListingLookup::with_models_dev(&json!({
            "openai": {"models": {"gpt-x": {"id": "gpt-x"}}},
            "anthropic": {"models": {}},
        }));
        let openai = lookup.models_dev_models("openai").unwrap();
        assert_eq!(openai.keys().collect::<Vec<_>>(), ["gpt-x"]);
        assert_eq!(lookup.models_dev_models("openai-oauth"), Some(openai), "openai-oauth is read from `openai`");
        assert_eq!(lookup.models_dev_models("Anthropic-OAuth"), Some(serde_json::Map::new()), "an empty mapped cache is an empty map");
        assert_eq!(lookup.models_dev_models("google"), None, "a provider the document does not hold");
        assert_eq!(lookup.models_dev_models(""), None, "no provider maps to no id");
        assert_eq!(ListingLookup::new().models_dev_models("openai"), None, "a cold catalog");
    }

    fn catalog_with_gpt_x() -> ListingLookup {
        ListingLookup::with_models_dev(&json!({"openai": {"models": {"gpt-x": {
            "id": "gpt-x", "name": "GPT X", "tool_call": true, "reasoning": true,
            "limit": {"context": 128000, "output": 4096},
            "cost": {"input": 2.5, "output": 10.0, "cache_read": 1.25},
            "modalities": {"input": ["text", "image"]},
        }}}}))
    }

    #[test]
    fn a_listed_row_gains_the_catalogs_name_limits_prices_and_capabilities() {
        let enriched = catalog_with_gpt_x().enrich_listed("openai", vec![ModelRecord::new("gpt-x")]).remove(0);
        assert_eq!(enriched.display_name.as_deref(), Some("GPT X"));
        assert_eq!((enriched.context_window, enriched.max_output_tokens), (Some(128000), Some(4096)));
        assert_eq!((enriched.input_cost_per_m, enriched.output_cost_per_m, enriched.cache_read_cost_per_m), (Some(2.5), Some(10.0), Some(1.25)));
        assert_eq!((enriched.supports_images, enriched.supports_reasoning, enriched.supports_prompt_caching), (Some(true), Some(true), Some(true)));
        let stored = enriched.enriched.0.expect("the enriched row is stored");
        assert_eq!(stored.get("id"), Some(&json!("gpt-x")));
    }

    #[test]
    fn what_the_listing_states_about_a_row_stays() {
        let mut listed = ModelRecord::new("gpt-x");
        listed.display_name = Some("My label".into());
        listed.supports_images = Some(false);
        listed.supports_reasoning = Some(false);
        listed.context_window = Some(64000);
        let enriched = catalog_with_gpt_x().enrich_listed("openai", vec![listed]).remove(0);
        assert_eq!(enriched.display_name.as_deref(), Some("My label"));
        assert_eq!((enriched.supports_images, enriched.supports_reasoning), (Some(false), Some(false)));
        assert_eq!(enriched.context_window, Some(64000), "a window the provider stated is not replaced by the catalog's");
        assert_eq!(enriched.max_output_tokens, Some(4096), "a limit the provider left out is filled");
    }

    #[test]
    fn a_model_the_catalog_does_not_know_comes_back_with_its_own_facts_and_only_finite_prices() {
        let mut listed = ModelRecord::new("go-only-model");
        listed.context_window = Some(32000);
        listed.input_cost_per_m = Some(0.4);
        listed.output_cost_per_m = Some(1.6);
        listed.cache_read_cost_per_m = Some(f64::NAN);
        let enriched = catalog_with_gpt_x().enrich_listed("openai", vec![listed]).remove(0);
        assert_eq!((enriched.context_window, enriched.input_cost_per_m, enriched.output_cost_per_m), (Some(32000), Some(0.4), Some(1.6)));
        assert_eq!(enriched.cache_read_cost_per_m, None, "a price that is not finite is left out");
        assert_eq!(enriched.display_name, None);
    }

    #[test]
    fn rows_are_enriched_in_order_and_an_empty_catalog_changes_nothing() {
        let rows = vec![ModelRecord::new("b"), ModelRecord::new("a")];
        let out = ListingLookup::new().enrich_listed("openai", rows);
        assert_eq!(out.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        assert!(out.iter().all(|r| r.context_window.is_none() && r.display_name.is_none()));
    }

    #[test]
    fn the_compat_step_keeps_native_limits_and_mode() {
        let mut native = ModelRecord::new("m");
        native.context_window = Some(1000);
        native.mode = Some("responses".into());
        let mut enriched = ModelRecord::new("m");
        enriched.context_window = Some(9);
        enriched.max_output_tokens = Some(77);
        enriched.mode = Some("chat".into());
        let kept = keep_native(std::slice::from_ref(&native), vec![enriched]).remove(0);
        assert_eq!((kept.context_window, kept.max_output_tokens, kept.mode.as_deref()), (Some(1000), Some(77), Some("responses")));
    }

    fn media_of(record: &ModelRecord) -> (Option<bool>, Option<bool>) {
        (record.supports_audio, record.supports_video)
    }

    #[test]
    fn audio_and_video_come_from_the_catalogue_and_the_providers_own_word_wins_both_ways() {
        let lookup = ListingLookup::with_models_dev(&json!({"openai": {"models": {
            "hears": {"id": "hears", "modalities": {"input": ["text", "audio"]}},
            "deaf": {"id": "deaf", "modalities": {"input": ["text"]}},
            "silent": {"id": "silent"},
        }}}));
        let mut refused = ModelRecord::new("hears");
        refused.supports_audio = Some(false);
        let mut stated = ModelRecord::new("deaf");
        stated.supports_audio = Some(true);
        let rows = vec![ModelRecord::new("hears"), ModelRecord::new("silent"), refused, stated];
        let rows = lookup.enrich_listed("openai-oauth", rows);
        assert_eq!(media_of(&rows[0]), (Some(true), Some(false)));
        assert_eq!(media_of(&rows[1]), (None, None), "a row that lists no modalities is unknown");
        assert_eq!(media_of(&rows[2]), (Some(false), Some(false)));
        assert_eq!(rows[2].enriched.0.as_ref().unwrap()["supportsAudioInput"], json!(false), "the stored row says what the account said");
        assert_eq!(media_of(&rows[3]), (Some(true), Some(false)));
        assert_eq!(lookup.media_inputs("openai", "hears"), MediaInputs { audio: Some(true), video: Some(false) });
        assert_eq!(lookup.media_inputs("openai", "unheard-of"), MediaInputs::default());
    }
}

impl ListingLookup {
    pub fn new() -> Self {
        Self::default()
    }

    /// Binds the refresh every adapter sharing this handle asks for (the first binding stands).
    pub fn bind_roster_refresh(&self, refresh: RefreshRoster) {
        let _ = (self.1).0.set(refresh);
    }

    /// `_refreshModelCache` of `provider`: its roster fetched again whatever the file holds. Nothing until a refresh is bound.
    pub async fn refresh_roster(&self, provider: &str) {
        if let Some(refresh) = (self.1).0.get() {
            refresh(provider.to_owned()).await;
        }
    }

    /// A lookup whose only resident table is this models.dev document (test hook).
    #[cfg(test)]
    pub(crate) fn with_models_dev(document: &Value) -> Self {
        let lookup = Self::new();
        let models_dev = ModelsDev::parse(&serde_json::to_vec(document).unwrap()).expect("a models.dev document");
        lookup.publish(None, Some(Arc::new(models_dev)), Arc::default(), None);
        lookup
    }

    pub(super) fn publish(
        &self,
        litellm: Option<Arc<ModelsDev>>,
        models_dev: Option<Arc<ModelsDev>>,
        rosters: Arc<Rosters>,
        source: Option<Arc<ModelsDevSource>>,
    ) {
        self.0.store(Arc::new(Layers { litellm, models_dev, rosters, source }));
    }

    /// `await loadModelsDevCatalog()` (`model-catalog.mjs`): the models.dev table is resident once this returns, read
    /// from disk or fetched when it is stale (a fresh one is not fetched again), and a failed load keeps whatever was
    /// there. A listing that needs the table awaits this before its synchronous read. A lookup bound to no source
    /// (a test's) has nothing to load.
    pub async fn load_models_dev(&self) {
        let Some(source) = self.0.load().source.clone() else { return };
        let layer = source.load(false).await;
        self.0.rcu(|layers| Layers { models_dev: layer.clone().or_else(|| layers.models_dev.clone()), ..Layers::clone(layers) });
    }

    fn with<R>(&self, read: impl FnOnce(&Lookup<'_>, Option<&super::Overlay>) -> R) -> R {
        self.with_rosters(None, read)
    }

    /// [`Self::with`] reading `rosters` in place of the roster files, when given.
    fn with_rosters<R>(&self, rosters: Option<&Rosters>, read: impl FnOnce(&Lookup<'_>, Option<&super::Overlay>) -> R) -> R {
        let layers = self.0.load();
        let litellm = layers.litellm.as_deref().map(ModelsDev::projected);
        let models_dev = layers.models_dev.as_deref().map(ModelsDev::projected);
        read(
            &Lookup {
                litellm: litellm.as_deref().unwrap_or(super::Overlay::empty()),
                models_dev: models_dev.as_deref().unwrap_or(super::Overlay::empty()),
                rosters: rosters.unwrap_or(&layers.rosters),
            },
            models_dev.as_deref(),
        )
    }

    /// `enrichModels(rows)` for `provider`'s rows.
    pub fn enrich_listed(&self, provider: &str, rows: Vec<ModelRecord>) -> Vec<ModelRecord> {
        self.with(|lookup, _| enrich_listed(lookup, provider, rows))
    }

    /// The effort entry `provider`'s own resident catalog entry declares for exactly `model` (its rows, a verified
    /// correction, its seed), read without any roster file.
    pub fn declared_effort(&self, provider: &str, model: &str) -> Option<Value> {
        self.with_rosters(Some(&Rosters::default()), |lookup, _| lookup.stated_effort(model, provider))
    }

    /// Whether `provider`'s `model` reads audio and video, as its saved roster and the resident tables say.
    pub fn media_inputs(&self, provider: &str, model: &str) -> MediaInputs {
        self.with(|lookup, _| media_inputs(lookup, provider, model))
    }

    /// [`Self::media_inputs`] of the catalogues alone, without any roster file.
    pub fn declared_media_inputs(&self, provider: &str, model: &str) -> MediaInputs {
        self.with_rosters(Some(&Rosters::default()), |lookup, _| media_inputs(lookup, provider, model))
    }

    /// Whether `provider` sends `model` over the Gemini wire ([`Lookup::gemini_wire`]).
    pub fn gemini_wire(&self, provider: &str, model: &str) -> bool {
        self.with(|lookup, _| lookup.gemini_wire(provider, model))
    }

    /// `getModelsDevProviderModelsSync(provider)` (`model-catalog.mjs:438`): the resident models.dev
    /// rows of the provider's models.dev id (`modelsDevProviderId`, so `openai-oauth` reads `openai`),
    /// id → row; `None` before the catalog has loaded or when the provider has no entry.
    pub fn models_dev_models(&self, provider: &str) -> Option<serde_json::Map<String, Value>> {
        let id = models_dev_provider_id(provider)?;
        self.with(|_, models_dev| models_dev?.provider_models(&id))
    }

    /// The SDK package (`npm`) the resident models.dev table states for the provider itself; `None` before the table has
    /// loaded or when it states none.
    pub fn models_dev_package(&self, provider: &str) -> Option<String> {
        let id = models_dev_provider_id(provider)?;
        self.0.load().models_dev.as_ref()?.provider_package(&mixdog_protocol::ProviderId::from(id.as_str())).map(str::to_owned)
    }

    /// Whether a models.dev table is resident: a provider it has no entry for has no rows in it, while a cold lookup has
    /// no answer at all ([`Self::load_models_dev`] gives it one).
    pub fn models_dev_resident(&self) -> bool {
        self.0.load().models_dev.is_some()
    }

    /// `getModelMetadataSync(model, provider)?.supportsPromptCaching`: the flag of the resident
    /// tables for a model no provider row states. Only a stated `true` marks caching.
    pub fn supports_prompt_caching(&self, provider: &str, model: &str) -> bool {
        self.with(|lookup, _| lookup.lookup(model, provider, None).is_some_and(|meta| meta.get("supportsPromptCaching") == Some(&Value::Bool(true))))
    }

    /// `getModelMetadataSync(model, provider)?.outputTokens`: the model's declared output limit in the resident
    /// tables (the built-in rows included), when positive.
    pub fn output_tokens(&self, provider: &str, model: &str) -> Option<u64> {
        self.with(|lookup, _| lookup.lookup(model, provider, None)?.get("outputTokens")?.as_u64().filter(|n| *n > 0))
    }

    /// `sanitizeModelList(rows, { provider })`, read against the resident
    /// models.dev table, the clock and `MIXDOG_MODEL_STALE_MONTHS`.
    pub fn sanitize_listed(&self, provider: &str, rows: Vec<ModelRecord>) -> Vec<ModelRecord> {
        self.with(|_, models_dev| {
            let ctx = Context {
                models_dev,
                now_ms: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64),
                stale_months: stale_months(std::env::var("MIXDOG_MODEL_STALE_MONTHS").ok().as_deref()),
            };
            sanitize_model_list(rows, provider, &ctx)
        })
    }
}

fn media_inputs(lookup: &Lookup<'_>, provider: &str, model: &str) -> MediaInputs {
    let meta = lookup.lookup(model, provider, None).unwrap_or_default();
    let stated = |key: &str| meta.get(key).and_then(Value::as_bool);
    MediaInputs { audio: stated("supportsAudioInput"), video: stated("supportsVideoInput") }
}

/// `enrichModels`: the catalog's facts layered under each row; what the row
/// states stays (limits and display name are gap-filled only). On the Gemini
/// wire a ladder the provider's own catalog entry declares marks the row's
/// efforts stated; a ladder a serving vendor lends does not.
pub fn enrich_listed(lookup: &Lookup<'_>, provider: &str, rows: Vec<ModelRecord>) -> Vec<ModelRecord> {
    rows.into_iter()
        .map(|mut record| {
            let (out, stated) = enrich_model_stating(lookup, &row_of(provider, &record), record.efforts_stated);
            record.efforts_stated |= stated;
            if record.display_name.is_none() {
                record.display_name = out.get("display").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
            }
            record.context_window = positive(out.get("contextWindow"));
            record.max_output_tokens = positive(out.get("outputTokens"));
            // `enrichModels` writes the lookup's prices over the row's, so a
            // known model drops a listed price the catalog does not state.
            record.input_cost_per_m = finite(out.get("inputCostPerM"));
            record.output_cost_per_m = finite(out.get("outputCostPerM"));
            record.cache_read_cost_per_m = finite(out.get("cacheReadCostPerM"));
            record.cache_write_cost_per_m = finite(out.get("cacheWriteCostPerM"));
            if record.supports_images.is_none() {
                record.supports_images = out.get("supportsVision").and_then(Value::as_bool);
            }
            record.supports_audio = record.supports_audio.or_else(|| out.get("supportsAudioInput").and_then(Value::as_bool));
            record.supports_video = record.supports_video.or_else(|| out.get("supportsVideoInput").and_then(Value::as_bool));
            if record.supports_reasoning.is_none() {
                record.supports_reasoning = out.get("supportsReasoning").and_then(Value::as_bool);
            }
            if record.supports_prompt_caching.is_none() {
                record.supports_prompt_caching = out.get("supportsPromptCaching").and_then(Value::as_bool);
            }
            record.picker.reasoning_options =
                serde_json::from_value::<Vec<ReasoningOption>>(out.get("reasoningOptions").cloned().unwrap_or(Value::Null)).unwrap_or_default();
            if let Some(field) = out.get("reasoningContentField").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                record.reasoning_content_field = Some(field.to_owned());
            }
            if let Some(mode) = out.get("mode").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                record.mode = Some(mode.to_owned());
            }
            // `{ ...m, ...enrichment }`: the row the provider stored, over whatever full row the record already held
            // (`listing_row::record`).
            let mut stored = record.enriched.0.take().unwrap_or_default();
            stored.extend(out.as_object().cloned().unwrap_or_default());
            record.enriched = EnrichedRow(Some(stored));
            record
        })
        .collect()
}
