//! Usage pricing over the resident catalog: `priceUsage` (`cost.mjs`) and
//! `pricingCatalogRevisionSync` (`model-catalog.mjs`).
//!
//! A [`PricingCatalog`] exists only for a catalog whose LiteLLM and models.dev
//! tables are both resident, so a price or revision can never be read from a
//! cold one (which would price nothing and stamp an empty revision as checked).

use std::sync::Arc;

use mixdog_js::json_stringify as stringify;
use serde::Deserialize;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

use super::lookup::AUDIO_KEYS;
use super::lookup::DATED_PRICING;
use super::lookup::Obj;
use super::lookup::RATE_KEYS;
use super::lookup::models_dev_provider_id;
use super::lookup::priced_fast_elsewhere;
use super::lookup::web_search_price;
use super::service::CatalogService;
use crate::service::admin_route::jnum;
use crate::service::admin_route::truthy;

/// The catalog has not loaded its price tables.
#[derive(Debug, thiserror::Error)]
#[error("the pricing catalog is not loaded")]
pub struct ColdCatalog;

/// A catalog proven warm when it was built; the tables never unload.
#[derive(Clone)]
pub struct PricingCatalog {
    service: Arc<CatalogService>,
}

impl CatalogService {
    /// The pricing view, or [`ColdCatalog`] until both tables are resident
    /// (warm them from disk, or refresh, first).
    pub fn pricing(self: &Arc<Self>) -> Result<PricingCatalog, ColdCatalog> {
        self.warm_stamps().ok_or(ColdCatalog)?;
        Ok(PricingCatalog { service: self.clone() })
    }
}

impl CatalogService {
    /// The pricing view whether or not the tables are resident: what Node's `priceUsage` and
    /// `pricingCatalogRevisionSync` read after `warmCatalogFromDisk`, which finds nothing to load
    /// on a machine with no cache. Cold, a model no table names is unpriced and the revision is
    /// the empty-tables one (both recorded from Node). The usage-ledger refresh runs on this.
    pub fn pricing_unchecked(self: &Arc<Self>) -> PricingCatalog {
        PricingCatalog { service: self.clone() }
    }
}

/// priceUsage for a send whose catalog may still be cold: a model no table names is unpriced
/// (model-not-found), as in Node. Ledger rows are written whether or not the tables are loaded.
pub struct CatalogPricing(pub Arc<CatalogService>);
/// One route of the price audit (`pricingAuditRows`): a model, or a wire id of one, and the rates the catalog lacks for it.
#[derive(Clone, Debug, PartialEq)]
pub struct AuditRow {
    pub provider: String,
    pub model: String,
    pub missing_rates: Vec<&'static str>,
}

impl AuditRow {
    pub fn priced(&self) -> bool {
        self.missing_rates.is_empty()
    }
}

impl CatalogService {
    /// `pricingAuditRows(models, provider, metadataOf)` with `getModelMetadataSync` as the metadata: every picker id and every
    /// wire id of each model needs an input and an output rate, and a cache-read rate when the model caches prompts.
    pub fn audit_rows(&self, models: &[Value], provider: &str) -> Vec<AuditRow> {
        let mut rows = Vec::new();
        for model in models {
            let mut ids: Vec<String> = Vec::new();
            let mut add = |id: &str| {
                if !id.is_empty() && !ids.iter().any(|seen| seen == id) {
                    ids.push(id.to_owned());
                }
            };
            add(model.get("id").and_then(Value::as_str).unwrap_or_default());
            match model.get("wire") {
                Some(Value::String(wire)) => add(wire),
                Some(Value::Object(wires)) => wires.values().filter_map(Value::as_str).for_each(&mut add),
                _ => {}
            }
            let owner = if provider.is_empty() { model.get("provider").and_then(Value::as_str).unwrap_or_default() } else { provider };
            for id in ids {
                let meta = self.sync_meta(&id, owner);
                let has = |key: &str| meta.as_ref().and_then(|m| m.get(key)).is_some_and(|v| !v.is_null());
                let caches = meta.as_ref().is_some_and(|m| truthy(m.get("supportsPromptCaching")));
                let required: &[&'static str] =
                    if caches { &["inputCostPerM", "outputCostPerM", "cacheReadCostPerM"] } else { &["inputCostPerM", "outputCostPerM"] };
                let missing_rates = required.iter().copied().filter(|key| !has(key)).collect();
                rows.push(AuditRow { provider: owner.to_owned(), model: id, missing_rates });
            }
        }
        rows
    }

    /// `auditCachedModelPricing`: judges every cached roster route against the resident tables and reports the unpriced ones,
    /// once per table revision (`lastAuditedRevision`). Returns the report it logged.
    pub fn audit_cached_pricing(self: &Arc<Self>) -> Option<String> {
        let revision = self.pricing_unchecked().revision();
        let rows: Vec<AuditRow> =
            super::rosters::ROSTER_PROVIDERS.iter().flat_map(|provider| self.audit_rows(&self.rosters.load().cached_models(provider), provider)).collect();
        let unpriced: Vec<&AuditRow> = rows.iter().filter(|row| !row.priced()).collect();
        let mut audited = self.audited.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let report = (audited.as_deref() != Some(revision.as_str()) && !unpriced.is_empty()).then(|| {
            let routes: Vec<String> = unpriced.iter().map(|row| format!("{}/{} ({})", row.provider, row.model, row.missing_rates.join(", "))).collect();
            format!("[model-pricing] {}/{} catalog routes have no complete price: {}", unpriced.len(), rows.len(), routes.join("; "))
        });
        *audited = Some(revision);
        if let Some(report) = &report {
            mixdog_rt::node_stderr!("{report}");
        }
        report
    }
}
/// Media billed outside the text token slots (`args.media`).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Media {
    /// A provider-billed figure: the price, with or without a catalog row.
    pub reported_cost_usd: Option<f64>,
    /// The part of the input tokens that is pictures.
    pub input_image_tokens: f64,
    pub output_image_tokens: f64,
    pub output_video_tokens: f64,
    /// The pieces made, pictures or songs: the catalogues state both prices per image.
    pub images: f64,
    pub seconds: f64,
    pub resolution: Option<String>,
}

/// What the provider's usage object says beyond the token slots and is priced apart from them.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Reported {
    /// The speed the request was served at (Anthropic `usage.speed`).
    pub speed: Option<String>,
    /// The uncached and the cached part of the input that is audio.
    pub audio_input_tokens: f64,
    pub audio_cache_read_tokens: f64,
    /// Web searches the provider ran for the model and bills by the call.
    pub web_searches: f64,
}

impl Reported {
    pub const NONE: Reported = Reported { speed: None, audio_input_tokens: 0.0, audio_cache_read_tokens: 0.0, web_searches: 0.0 };

    /// Read from the usage object as the wire's decoder keeps it (`Usage::raw`).
    pub fn of(raw: &Value) -> Self {
        let audio = |keys: [&str; 2]| -> f64 {
            let entries = keys.iter().find_map(|key| raw.get(*key)).and_then(Value::as_array);
            let of_audio = entries.into_iter().flatten().filter(|entry| entry.get("modality").and_then(Value::as_str) == Some("AUDIO"));
            of_audio.filter_map(|entry| entry.get("tokenCount").or_else(|| entry.get("token_count")).and_then(Value::as_f64)).map(n).sum()
        };
        let cached = audio(["cacheTokensDetails", "cache_tokens_details"]);
        let searches = ["/server_side_tool_usage_details/web_search_calls", "/tool_usage/web_search/num_requests", "/server_tool_use/web_search_requests"];
        Reported {
            speed: raw.get("speed").and_then(Value::as_str).map(str::to_owned),
            audio_input_tokens: (audio(["promptTokensDetails", "prompt_tokens_details"]) - cached).max(0.0),
            audio_cache_read_tokens: cached,
            web_searches: searches.iter().find_map(|at| raw.pointer(at).and_then(Value::as_f64)).map_or(0.0, n),
        }
    }

    /// The tier that served a request `sent` at one: Anthropic can serve one sent fast at standard speed, and bills that.
    pub fn served<'a>(&self, sent: Option<&'a str>) -> Option<&'a str> {
        sent.filter(|tier| *tier != "fast" || self.speed.as_deref() != Some("standard"))
    }
}
/// The arguments of `priceUsage(args)`. A token count that is not a finite
/// non-negative number counts as zero, as in Node.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsageArgs {
    pub provider: String,
    pub model: String,
    pub requested_model: Option<String>,
    pub pricing_model: Option<String>,
    pub input_tokens: f64,
    pub input_tokens_inclusive: Option<bool>,
    pub input_tokens_known: Option<bool>,
    pub uncached_input_tokens: Option<f64>,
    pub output_tokens: f64,
    pub cache_read_tokens: f64,
    pub cache_write_tokens: f64,
    pub cache_write_1h_tokens: f64,
    pub request_service_tier: Option<String>,
    pub service_tier: Option<String>,
    pub kind: Option<String>,
    pub ts: Option<f64>,
    pub historical: bool,
    pub historical_aggregate: bool,
    pub media: Option<Media>,
    pub reported: Reported,
}

impl UsageArgs {
    /// The counts that are priced apart from the token slots, by their names in the rates of a stored row.
    fn counts(&self) -> [(&'static str, f64); 8] {
        let (reported, none) = (&self.reported, Media::default());
        let media = self.media.as_ref().unwrap_or(&none);
        [
            ("webSearchCalls", reported.web_searches),
            ("inputAudioTokens", reported.audio_input_tokens),
            ("cacheReadAudioTokens", reported.audio_cache_read_tokens),
            ("inputImageTokens", media.input_image_tokens),
            ("outputImageTokens", media.output_image_tokens),
            ("outputVideoTokens", media.output_video_tokens),
            ("images", media.images),
            ("seconds", media.seconds),
        ]
    }

    /// An unpriced row's rates keep every count, so that [`Self::with_stored_counts`] prices it later as it would have been.
    fn keep_counts(&self, rates: &mut Obj) {
        for (key, count) in self.counts().into_iter().filter(|(_, count)| n(*count) > 0.0) {
            rates.entry(key).or_insert_with(|| jnum(count));
        }
        if let Some(resolution) = self.media.as_ref().and_then(|media| media.resolution.as_deref()) {
            rates.insert("resolution".into(), Value::from(resolution));
        }
    }

    /// These arguments with the counts the `rates` of an unpriced row keep.
    pub fn with_stored_counts(self, rates: &Value) -> Self {
        let count = |key: &str| rates.get(key).and_then(Value::as_f64).map_or(0.0, n);
        let text = |key: &str| rates.get(key).and_then(Value::as_str);
        let media = Media {
            reported_cost_usd: None,
            input_image_tokens: count("inputImageTokens"),
            output_image_tokens: count("outputImageTokens"),
            output_video_tokens: count("outputVideoTokens"),
            images: count("images"),
            seconds: count("seconds"),
            resolution: text("resolution").map(str::to_owned),
        };
        let reported = Reported {
            speed: None,
            audio_input_tokens: count("inputAudioTokens"),
            audio_cache_read_tokens: count("cacheReadAudioTokens"),
            web_searches: count("webSearchCalls"),
        };
        let is_media = media != Media::default() || text("unpricedReason") == Some("usage-not-reported");
        Self { media: is_media.then_some(media), reported, ..self }
    }
}

/// `{input, costUsd, rates}`: `None` is an unknown price, not a free request.
#[derive(Clone, Debug)]
pub struct PricedUsage {
    pub input: f64,
    pub cost_usd: Option<f64>,
    /// The price snapshot, in the field order the route signature depends on.
    pub rates: Obj,
}

impl PricedUsage {
    /// `JSON.stringify(rates)`.
    pub fn rates_json(&self) -> String {
        stringify(&Value::Object(self.rates.clone()))
    }
}

fn n(value: f64) -> f64 {
    if value.is_finite() && value >= 0.0 { value } else { 0.0 }
}

fn non_empty(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|v| !v.is_empty())
}

/// `isInclusiveProvider`: every provider but Anthropic's reports the prompt
/// total including the cached portion.
fn is_inclusive_provider(provider: &str) -> bool {
    let p = provider.to_lowercase();
    !p.is_empty() && p != "anthropic" && p != "anthropic-oauth"
}

fn num(map: &Obj, key: &str) -> Option<f64> {
    map.get(key).and_then(Value::as_f64)
}

/// `meta[key] || {}`: a service tier's published rate columns.
fn section<'a>(meta: &'a Obj, key: &str, empty: &'a Obj) -> &'a Obj {
    meta.get(key).filter(|v| truthy(Some(v))).and_then(Value::as_object).unwrap_or(empty)
}

/// `meta` with the rates in force at `ts` where the model has dated ones ([`DATED_PRICING`]); a price asked without a time is that of now.
fn of_its_day(mut meta: Obj, ts: Option<f64>) -> Obj {
    let Some(dated) = meta.shift_remove(DATED_PRICING) else { return meta };
    let at = ts.unwrap_or_else(|| chrono::Utc::now().timestamp_millis() as f64);
    let from = |entry: &Value| entry["from"].as_f64().unwrap_or(f64::INFINITY);
    let begun = dated.as_array().into_iter().flatten().filter(|entry| from(entry) <= at);
    let Some(dated) = begun.max_by(|a, b| from(a).total_cmp(&from(b))) else { return meta };
    if let Some(rates) = dated["rates"].as_object() {
        // What the day's rates do not state (audio apart, long prompts) the model does not have on that day.
        for key in AUDIO_KEYS.into_iter().chain(["fastPricing", "ultrafastPricing", "flexPricing"]) {
            meta.shift_remove(key);
        }
        meta.extend(rates.clone());
        meta.insert("pricingSource".into(), Value::from("override"));
    }
    if let Some(times) = dated["cacheWriteTimes"].as_f64() {
        let with_write = |set: &mut Obj| {
            if let Some(input) = num(set, "inputCostPerM") {
                set.insert("cacheWriteCostPerM".into(), jnum(input * times));
            }
        };
        with_write(&mut meta);
        for tier in ["fastPricing", "ultrafastPricing", "flexPricing"] {
            meta.get_mut(tier).and_then(Value::as_object_mut).into_iter().for_each(with_write);
        }
    }
    meta
}

/// `ratesForPrompt`: the base rates, replaced by each crossed tier's.
fn rates_for_prompt(meta: &Obj, prompt_tokens: f64) -> [Option<f64>; 4] {
    let mut out = RATE_KEYS.map(|key| num(meta, key));
    for tier in meta.get("pricingTiers").and_then(Value::as_array).into_iter().flatten() {
        let Some(tier) = tier.as_object() else { continue };
        if num(tier, "aboveInputTokens").is_some_and(|above| prompt_tokens <= above) {
            continue;
        }
        for (slot, key) in out.iter_mut().zip(RATE_KEYS) {
            if let Some(rate) = num(tier, key) {
                *slot = Some(rate);
            }
        }
    }
    out
}

struct Charges {
    usd: f64,
    charged: bool,
    missing: Vec<&'static str>,
    rates: Obj,
}

/// `mediaCharges`: a used unit without a catalog rate is reported missing, never free.
fn media_charges(meta: &Obj, media: &Media, image_in: f64, image_out: f64, video_out: f64) -> Charges {
    let mut out = Charges { usd: 0.0, charged: false, missing: Vec::new(), rates: Obj::new() };
    let mut bill = |amount: f64, key: &'static str, rate: Option<f64>, scale: f64| {
        if amount <= 0.0 {
            return;
        }
        out.charged = true;
        match rate {
            None => out.missing.push(key),
            Some(rate) => {
                out.usd += (amount * rate) / scale;
                out.rates.insert(key.into(), jnum(rate));
            }
        }
    };
    bill(image_in, "inputImageCostPerM", num(meta, "inputImageCostPerM"), 1_000_000.0);
    bill(image_out, "outputImageCostPerM", num(meta, "outputImageCostPerM"), 1_000_000.0);
    bill(video_out, "outputVideoCostPerM", num(meta, "outputVideoCostPerM"), 1_000_000.0);
    bill(n(media.images), "outputCostPerImage", num(meta, "outputCostPerImage"), 1.0);
    let resolution = media.resolution.as_deref().unwrap_or("").to_lowercase();
    let per_second = meta
        .get("outputCostPerSecondByResolution")
        .and_then(|by| by.get(&resolution))
        .filter(|rate| !rate.is_null())
        .and_then(Value::as_f64)
        .or_else(|| num(meta, "outputCostPerSecond"));
    bill(n(media.seconds), "outputCostPerSecond", per_second, 1.0);
    out
}

/// The audio rate of `slot` ([`AUDIO_KEYS`]) under the rates that apply, `text` being the same slot's rate for text. The
/// outer `None`: the catalog prices the model's audio as its text; the inner: it prices audio apart, but not at this tier
/// or prompt length.
fn audio_rate(meta: &Obj, applied: &Obj, slot: usize, text: Option<f64>) -> Option<Option<f64>> {
    let (key, text_key) = (AUDIO_KEYS[slot], if slot == 0 { "inputCostPerM" } else { "cacheReadCostPerM" });
    if num(meta, key)? == num(meta, text_key).unwrap_or(f64::NAN) {
        return None;
    }
    Some(num(applied, key).filter(|_| text == num(applied, text_key)))
}

/// Number(x.toFixed(6))
fn round6(value: f64) -> f64 {
    mixdog_js::math::to_fixed(value, 6).parse().unwrap_or(value)
}

/// 2026-08-16T16:00:00Z: <https://api-docs.deepseek.com/news/news260813>.
const PEAK_HOURS_SINCE: f64 = 1_786_896_000_000.0;

/// UTC weekday 1..=5 at 01:00-04:00 or 06:00-10:00 (DeepSeek's published
/// peak window); an unrepresentable time is not peak, as an invalid Date.
fn is_peak(ts: f64) -> bool {
    use chrono::Datelike;
    use chrono::Timelike;
    let Some(date) = chrono::DateTime::from_timestamp_millis(ts as i64) else { return false };
    let hour = date.hour();
    (1..=5).contains(&date.weekday().num_days_from_sunday()) && ((1..4).contains(&hour) || (6..10).contains(&hour))
}

impl PricingCatalog {
    /// `pricingCatalogRevisionSync()`: changes whenever any price may; its first number counts the changes of the prices and rules written here.
    pub fn revision(&self) -> String {
        let (litellm_at, models_dev_at) = self.service.warm_stamps().unwrap_or_default();
        self.revision_of(litellm_at, models_dev_at)
    }

    /// [`Self::revision`] from what the documents hold instead of when they were fetched: a refetch of the same documents
    /// (every catalog refresh, or a stale disk copy replaced from the network) keeps it.
    pub fn content_revision(&self) -> String {
        let (litellm, models_dev) = self.service.warm_digests().unwrap_or_default();
        self.revision_of(litellm, models_dev)
    }

    /// Both price documents are resident: before that nothing can be priced from them.
    pub fn is_warm(&self) -> bool {
        self.service.warm_digests().is_some()
    }

    fn revision_of(&self, litellm_at: u64, models_dev_at: u64) -> String {
        let aliases: Vec<Value> = self
            .service
            .rosters
            .load()
            .cached_models("antigravity-oauth")
            .iter()
            .map(|row| {
                let mut alias = Obj::new();
                for key in ["id", "wire", "pricingModel"] {
                    if let Some(value) = row.get(key) {
                        alias.insert(key.into(), value.clone());
                    }
                }
                Value::Object(alias)
            })
            .collect();
        let shared = self.service.shared_quotas.load();
        let text = if shared.is_empty() {
            stringify(&json!([3, litellm_at, models_dev_at, aliases]))
        } else {
            stringify(&json!([3, litellm_at, models_dev_at, aliases, &**shared]))
        };
        Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
    }

    /// `priceUsage(args)`. The usage of a provider bound to a shared quota ([`CatalogService::bind_shared_quotas`]) is priced
    /// as that quota's provider's.
    pub fn price_usage(&self, args: &UsageArgs) -> PricedUsage {
        let shared = self.service.shared_quotas.load();
        let provider = shared.get(&args.provider).map_or(args.provider.as_str(), String::as_str);
        let cached = n(args.cache_read_tokens);
        let written = n(args.cache_write_tokens);
        let written_1h = n(args.cache_write_1h_tokens).min(written);
        let inclusive = args.input_tokens_inclusive.unwrap_or_else(|| is_inclusive_provider(provider));
        let input = if args.input_tokens_known == Some(false) {
            0.0
        } else if let Some(uncached) = args.uncached_input_tokens {
            n(uncached)
        } else if inclusive {
            (n(args.input_tokens) - cached - written).max(0.0)
        } else {
            n(args.input_tokens)
        };
        // `resolveModelPricingIdentity`: the transport's explicit SKU wins, then
        // Grok's requested SKU, then the model. A Grok request under a name that is not one of the provider's is priced as
        // the model that ran.
        let requested = non_empty(&args.requested_model);
        let selected = non_empty(&args.pricing_model).or_else(|| requested.filter(|_| provider == "grok-oauth")).unwrap_or(&args.model);
        let known = |model: &str| self.service.sync_meta(model, provider).is_some();
        let foreign = provider == "grok-oauth" && selected != args.model && !known(selected) && known(&args.model);
        let selected = if foreign { &args.model } else { selected };
        let pricing_model = self.service.with_lookup(|lookup| lookup.pricing_model(provider, selected));
        let meta = self.service.sync_meta(&pricing_model, provider).map(|meta| of_its_day(meta, args.ts));

        let mut provenance = Obj::new();
        provenance.insert("requestedModel".into(), requested.map_or(Value::Null, Value::from));
        provenance.insert("pricingModel".into(), Value::from(pricing_model.clone()));
        let from_meta = |key: &str| meta.as_ref().and_then(|m| m.get(key)).filter(|v| truthy(Some(v))).cloned();
        provenance.insert("pricingProvider".into(), from_meta("pricingProvider").unwrap_or_else(|| Value::from(provider)));
        provenance.insert("pricingSource".into(), from_meta("pricingSource").unwrap_or(Value::Null));
        if args.input_tokens_known == Some(false) {
            provenance.insert("inputTokensKnown".into(), Value::Bool(false));
        }
        let sent = args.reported.served(non_empty(&args.request_service_tier));
        if let Some(tier) = sent {
            provenance.insert("requestServiceTier".into(), Value::from(tier));
        }
        if let Some(tier) = non_empty(&args.service_tier) {
            provenance.insert("serviceTier".into(), Value::from(tier));
        }
        if written_1h != 0.0 {
            provenance.insert("cacheWrite1hTokens".into(), jnum(written_1h));
        }
        let search_price = models_dev_provider_id(provider).and_then(|vendor| web_search_price(&vendor));
        let searches = search_price.map_or(0.0, |_| n(args.reported.web_searches));
        if searches > 0.0 {
            provenance.insert("webSearchCalls".into(), jnum(searches));
        }
        let unpriced = |mut rates: Obj, reason: &str| {
            args.keep_counts(&mut rates);
            rates.insert("unpricedReason".into(), Value::from(reason));
            PricedUsage { input, cost_usd: None, rates }
        };

        let media = args.media.as_ref();
        if let Some(reported) = media.and_then(|m| m.reported_cost_usd).filter(|c| c.is_finite() && *c >= 0.0) {
            provenance.insert("pricingSource".into(), Value::from("provider"));
            return PricedUsage { input, cost_usd: Some(round6(reported)), rates: provenance };
        }
        let Some(meta) = meta.filter(|_| args.input_tokens_known != Some(false)) else {
            let reason = if args.input_tokens_known == Some(false) { "unmeasured-input" } else { "model-not-found" };
            return unpriced(provenance, reason);
        };

        let prompt_tokens = input + cached + written;
        // The tier the request carried decides its rate, except on API routes where a
        // reported `default`/`provisioned_throughput` downgrades to Standard and a reported
        // premium tier upgrades to it where the model publishes that tier's rates (a
        // committed-capacity tier such as Anthropic's Priority Tier has none and stays Standard).
        // Of two premium tiers there, the reported one served the request.
        let sent_tier = sent.unwrap_or("");
        let reported_tier = non_empty(&args.service_tier);
        let api = args.kind.as_deref() == Some("api");
        let is_premium = |tier: &str| matches!(tier, "priority" | "ultrafast" | "fast");
        let sent_premium = is_premium(sent_tier);
        let rates_key = |tier: &str| if tier == "ultrafast" { "ultrafastPricing" } else { "fastPricing" };
        let published = |tier: &str| meta.get(rates_key(tier)).and_then(Value::as_object).is_some_and(|rates| !rates.is_empty());
        let reported_premium =
            api && reported_tier.is_some_and(|tier| is_premium(tier) && if sent_premium { rates_key(tier) != rates_key(sent_tier) } else { published(tier) });
        let downgraded = api && matches!(reported_tier, Some("default" | "provisioned_throughput"));
        let premium = (sent_premium && !downgraded) || reported_premium;
        let premium_tier = if reported_premium { reported_tier.unwrap_or("") } else { sent_tier };
        // Anthropic fast mode is a flat 2x on fast-capable Opus; every other
        // premium request needs the model's published Fast/Priority rates.
        let anthropic_fast =
            premium && premium_tier == "fast" && (self.service.supports_anthropic_fast_mode(&pricing_model) || priced_fast_elsewhere(&pricing_model));
        let empty = Obj::new();
        let rate_meta: &Obj = if reported_tier == Some("flex") || (reported_tier.is_none() && sent_tier == "flex") {
            section(&meta, "flexPricing", &empty)
        } else if premium && !anthropic_fast {
            section(&meta, rates_key(premium_tier), &empty)
        } else {
            &meta
        };
        let has_tiers_over = rate_meta
            .get("pricingTiers")
            .and_then(Value::as_array)
            .is_some_and(|tiers| tiers.iter().any(|t| t.as_object().and_then(|t| num(t, "aboveInputTokens")).is_some_and(|above| prompt_tokens > above)));
        if args.historical_aggregate && has_tiers_over {
            // A daily sum cannot establish which requests crossed a context boundary.
            return unpriced(provenance, "request-boundaries-unavailable");
        }
        let mut multiplier = 1.0;
        // DeepSeek's schedule is UTC. A legacy record gets it from the day it began; a day's sum has no hour and keeps the list rate.
        if let Some(off_peak) = num(&meta, "offPeakMultiplier").filter(|m| *m != 0.0)
            && let Some(ts) = args.ts.filter(|t| t.is_finite())
            && (!args.historical || (!args.historical_aggregate && ts >= PEAK_HOURS_SINCE))
            && !is_peak(ts)
        {
            multiplier *= off_peak;
        }
        if anthropic_fast {
            multiplier *= 2.0;
        }
        let image_in = media.map_or(0.0, |m| n(m.input_image_tokens).min(input));
        let image_out = media.map_or(0.0, |m| n(m.output_image_tokens).min(n(args.output_tokens)));
        let video_out = media.map_or(0.0, |m| n(m.output_video_tokens).min(n(args.output_tokens) - image_out));
        let tier_rates = rates_for_prompt(rate_meta, prompt_tokens);
        let audio = [(args.reported.audio_input_tokens, input - image_in, 0), (args.reported.audio_cache_read_tokens, cached, 2)];
        let audio: Vec<(usize, f64, Option<f64>)> = audio
            .into_iter()
            .enumerate()
            .map(|(slot, (tokens, of, text))| (slot, n(tokens).min(of), tier_rates[text]))
            .filter(|(_, tokens, _)| *tokens > 0.0)
            .filter_map(|(slot, tokens, text)| Some((slot, tokens, audio_rate(&meta, rate_meta, slot, text)?.map(|rate| rate * multiplier))))
            .collect();
        let audio_in = |at: usize| audio.iter().find(|(slot, ..)| *slot == at).map_or(0.0, |(_, tokens, _)| *tokens);
        let tokens = [input - image_in - audio_in(0), n(args.output_tokens) - image_out - video_out, cached - audio_in(1), written - written_1h];
        let mut rates = provenance;
        let mut priced: [Option<f64>; 4] = [None; 4];
        for (i, key) in RATE_KEYS.iter().enumerate() {
            priced[i] = tier_rates[i].map(|rate| rate * multiplier);
            rates.insert((*key).into(), priced[i].map_or(Value::Null, jnum));
        }
        let cache_write_1h = (written_1h != 0.0).then(|| priced[0].map(|input_rate| input_rate * 2.0));
        if let Some(rate) = cache_write_1h {
            rates.insert("cacheWrite1hCostPerM".into(), rate.map_or(Value::Null, jnum));
        }
        for (slot, tokens, rate) in &audio {
            rates.insert(["inputAudioTokens", "cacheReadAudioTokens"][*slot].into(), jnum(*tokens));
            rates.insert(AUDIO_KEYS[*slot].into(), rate.map_or(Value::Null, jnum));
        }
        if let Some(price) = search_price.filter(|_| searches > 0.0) {
            rates.insert("webSearchCostPerCall".into(), jnum(price));
        }
        if image_in > 0.0 {
            rates.insert("inputImageTokens".into(), jnum(image_in));
        }
        let mut missing: Vec<&str> =
            RATE_KEYS.iter().zip(tokens).zip(priced).filter(|((_, amount), rate)| *amount > 0.0 && rate.is_none()).map(|((key, _), _)| *key).collect();
        if cache_write_1h == Some(None) {
            missing.push("cacheWrite1hCostPerM");
        }
        missing.extend(audio.iter().filter(|(.., rate)| rate.is_none()).map(|(slot, ..)| AUDIO_KEYS[*slot]));
        let charge = match media {
            Some(media) => media_charges(&meta, media, image_in, image_out, video_out),
            None => Charges { usd: 0.0, charged: false, missing: Vec::new(), rates: Obj::new() },
        };
        missing.extend(&charge.missing);
        if media.is_some() && !charge.charged && tokens.iter().all(|amount| *amount == 0.0) && written_1h == 0.0 {
            return unpriced(rates, "usage-not-reported");
        }
        if !missing.is_empty() {
            args.keep_counts(&mut rates);
            rates.insert("unpricedReason".into(), Value::from("missing-rate"));
            rates.insert("missingRates".into(), Value::from(missing));
            return PricedUsage { input, cost_usd: None, rates };
        }
        let sum = tokens.iter().zip(priced).fold(0.0, |sum, (amount, rate)| sum + amount * rate.unwrap_or(0.0));
        let one_hour = written_1h * cache_write_1h.flatten().unwrap_or(0.0);
        let audio_cost: f64 = audio.iter().map(|(_, tokens, rate)| tokens * rate.unwrap_or(0.0)).sum();
        let cost = (sum + audio_cost + one_hour) / 1_000_000.0 + charge.usd + searches * search_price.unwrap_or(0.0);
        rates.extend(charge.rates);
        PricedUsage { input, cost_usd: Some(round6(cost)), rates }
    }
}

impl crate::registry::accounting::UsagePricing for CatalogPricing {
    fn price_usage(&self, args: &UsageArgs) -> PricedUsage {
        PricingCatalog { service: self.0.clone() }.price_usage(args)
    }
}
