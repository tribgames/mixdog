use std::sync::Arc;

use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ListedRoster;
use mixdog_core_api::domain::provider::ModelListing;
use mixdog_core_api::domain::provider::Provenance;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::RosterEffect;
use mixdog_core_api::domain::provider::RosterIdentity;
use mixdog_core_api::domain::provider::RosterRest;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ProviderId;

use super::oauth_cache::Cached;
use super::oauth_cache::OauthModelCache;
use super::oauth_cache::Published;
use super::oauth_cache::Roster;
use super::record::Capability;
use super::record::MetadataSource;
use super::record::ModelRecord;
use super::record::Rates;

/// One provider's listing wired to the catalog: the adapter's own
/// [`ModelListing`], read as catalog records. There is one listing contract;
/// this is the catalog's side of it, not a second one.
#[derive(Clone)]
pub struct ModelSource {
    provider: ProviderId,
    listing: Arc<dyn ModelListing>,
    /// What the provider answers in place of a listing that failed (Node's offline floor); only a registry adapter has one.
    floor: Option<Floor>,
    /// The route's 24 h roster cache, read before the fetch and written after it.
    cache: Option<OauthModelCache>,
    /// A forced refresh (`refreshCodexCatalog`: "ignores the 24h TTL"): the roster is fetched whatever the file holds, and written.
    bypass_cache: bool,
    /// The catalog shows rows of this provider already ([`Self::revalidating`]): a seed, or an empty list of a route that
    /// keeps a roster, is no complete answer even when no roster is kept.
    revalidating: bool,
    /// A recorded answer that stands in for the listing ([`Self::answering`]).
    #[cfg(any(test, feature = "test-support"))]
    answer: Option<Result<Vec<ModelRecord>, ProviderError>>,
    /// When `answer` is a saved roster ([`Self::with_saved_roster`]), its fetch time; `None` answers it as a listing.
    #[cfg(any(test, feature = "test-support"))]
    answer_saved_at: Option<u64>,
}

/// The offline floors of Node's providers (`listModels` answering its static list), generated from Node's own lists by
/// `benchmarks/rust-core/recorders/gen-offline-floors.mjs`.
const OFFLINE_FLOORS: &str = include_str!("offline_floors.json");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Floor {
    /// `anthropic.mjs` `listModels`: no key, a failed fetch or an empty listing answers `MODELS`.
    Anthropic,
    /// `anthropic-oauth.mjs` `listModels`: a failed fetch answers `MODELS` as full-id family rows (an empty listing stands).
    AnthropicOauth,
    /// `gemini.mjs` `listModels`: no key or a failed fetch answers `GEMINI_MODELS`.
    Gemini,
}

impl Floor {
    fn of(provider: &str) -> Option<Self> {
        match provider {
            "anthropic" => Some(Self::Anthropic),
            "anthropic-oauth" => Some(Self::AnthropicOauth),
            "gemini" => Some(Self::Gemini),
            _ => None,
        }
    }

    /// Whether an empty successful listing is answered by the floor too.
    fn covers_empty(self) -> bool {
        self == Self::Anthropic
    }

    /// The floor's rows for `provider`, as the catalog stores them.
    fn rows(self, provider: &ProviderId, env: &dyn Fn(&str) -> Option<String>) -> Vec<ModelRecord> {
        let floors: serde_json::Value = serde_json::from_str(OFFLINE_FLOORS).expect("the bundled floors are valid JSON");
        let list = floors[if self == Self::Gemini { "gemini" } else { "anthropic" }].as_array().cloned().unwrap_or_default();
        list.iter()
            .map(|row| {
                let text = |key: &str| row[key].as_str().unwrap_or_default().to_owned();
                let mut id = text("id");
                if self == Self::AnthropicOauth {
                    // ANTHROPIC_DEFAULT_<FAMILY>_MODEL overrides one family's id.
                    let variable = format!("ANTHROPIC_DEFAULT_{}_MODEL", text("family").to_uppercase());
                    if let Some(over) = env(&variable).filter(|v| !v.is_empty()) {
                        id = over;
                    }
                }
                let mut record = ModelRecord::new(provider.clone(), id);
                record.display_name = Some(text("name"));
                record.name = Some(text("name"));
                record.family = row["family"].as_str().map(str::to_owned);
                record.context_window = row["contextWindow"].as_u64();
                if self == Self::AnthropicOauth {
                    record.picker.tier = Some("family".to_owned());
                    record.picker.latest = true;
                }
                record.source = MetadataSource::Native;
                record
            })
            .collect()
    }
}

/// A [`ModelListing`] that reads through its adapter.
struct AdapterListing(Arc<dyn ProviderAdapter>);

#[async_trait::async_trait]
impl ModelListing for AdapterListing {
    async fn list_models(&self) -> Result<Vec<mixdog_core_api::domain::provider::ModelRecord>, ProviderError> {
        match self.0.models() {
            Some(listing) => listing.list_models().await,
            None => Ok(Vec::new()),
        }
    }

    async fn list_roster(&self) -> Result<ListedRoster, ProviderError> {
        match self.0.models() {
            Some(listing) => listing.list_roster().await,
            None => Ok(ListedRoster::fetched(Vec::new(), Default::default())),
        }
    }

    async fn roster_identity(&self) -> mixdog_core_api::domain::provider::RosterIdentity {
        match self.0.models() {
            Some(listing) => listing.roster_identity().await,
            None => Default::default(),
        }
    }

    fn show_roster(&self, rows: &[mixdog_core_api::domain::provider::ModelRecord]) {
        if let Some(listing) = self.0.models() {
            listing.show_roster(rows);
        }
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::mock::MockProvider;
    use mixdog_core_api::domain::provider::PickerFields;
    use mixdog_core_api::domain::provider::ServiceTier;

    use super::*;

    async fn list_through_the_catalog() -> (mixdog_core_api::domain::provider::ModelRecord, ModelRecord) {
        mixdog_rt::testing::tokens();
        let mut provider = MockProvider::new([]);
        let mut listed = mixdog_core_api::domain::provider::ModelRecord::new("m1");
        listed.supports_reasoning = Some(false);
        listed.hidden = true;
        listed.default_reasoning_level = Some("high".into());
        listed.mode = Some("chat".into());
        listed.created = Some(1_700_000_000);
        listed.alias_target = Some("anthropic/claude-x".into());
        listed.wire = Some(mixdog_core_api::domain::provider::WireIds::Tiers(vec![("high".into(), "m1-high".into())]));
        listed.context_window = Some(272_000);
        listed.max_context_window = Some(1_000_000);
        listed.input_cost_per_m = Some(0.4);
        listed.output_cost_per_m = Some(1.6);
        listed.cache_read_cost_per_m = Some(0.0);
        listed.cache_write_cost_per_m = Some(f64::INFINITY);
        listed.name = Some("m1-name".into());
        listed.provider_name = Some("My Gateway".into());
        listed.manual = true;
        listed.supports_reasoning_effort_updates = Some(false);
        listed.supports_prompt_caching = Some(true);
        listed.reasoning_content_field = Some("reasoning_content".into());
        listed.picker = PickerFields {
            release_date: Some("2026-03-17".into()),
            access_programs: Some(Vec::new()),
            service_tiers: vec![ServiceTier { id: "priority".into(), name: "Fast".into(), description: String::new() }],
            tier: Some("version".into()),
            latest: true,
            description: Some("a model".into()),
            default_service_tier: Some("priority".into()),
            default_model_parameters: [("context".to_owned(), "272k".to_owned())].into(),
            default_fast: true,
            supports_max_mode: true,
            ..PickerFields::default()
        };
        provider.models = vec![listed.clone()];
        let source = ModelSource::of_adapter("mock".into(), Arc::new(provider)).expect("the mock lists models");
        let mut records = source.list().await.unwrap();
        assert_eq!(records.len(), 1);
        (listed, records.remove(0))
    }

    fn through_the_cache_file(record: &ModelRecord) -> ModelRecord {
        serde_json::from_value(serde_json::to_value(record).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn an_adapters_listing_reaches_the_catalog_with_its_picker_fields() {
        let (listed, record) = list_through_the_catalog().await;
        assert_eq!(record.provider, ProviderId::from("mock"));
        assert_eq!(record.reasoning, Capability::No);
        assert!(record.hidden);
        assert_eq!(record.default_effort.as_deref(), Some("high"));
        assert_eq!(record.mode.as_deref(), Some("chat"));
        assert_eq!(record.created, Some(1_700_000_000));
        assert_eq!(record.alias_target.as_deref(), Some("anthropic/claude-x"));
        assert_eq!(record.wire, listed.wire);
        assert_eq!(record.max_context_window, Some(1_000_000));
        assert_eq!(record.picker, listed.picker, "an empty access list stays empty, not absent");
    }

    #[tokio::test]
    async fn the_catalog_cache_keeps_the_wire_ids_and_the_context_ceiling() {
        let (listed, record) = list_through_the_catalog().await;
        let cached = through_the_cache_file(&record);
        assert_eq!(cached.wire, listed.wire, "the catalog cache keeps the wire ids");
        assert_eq!(serde_json::to_value(&record).unwrap()["maxContextWindow"], 1_000_000, "the cached row carries Node's key");
        assert_eq!(cached.max_context_window, Some(1_000_000));
    }

    #[tokio::test]
    async fn a_listed_price_that_is_not_finite_is_left_out() {
        let (_, record) = list_through_the_catalog().await;
        let json = serde_json::to_value(&record).unwrap();
        assert_eq!((json["rates"]["input"].as_f64(), json["rates"]["output"].as_f64(), json["rates"]["cacheRead"].as_f64()), (Some(0.4), Some(1.6), Some(0.0)));
        let cached = through_the_cache_file(&record);
        assert_eq!((cached.rates.cache_write, cached.rates), (None, record.rates));
    }

    #[tokio::test]
    async fn every_fact_the_model_list_row_reads_survives_the_bridge_and_the_cache_file() {
        let (listed, record) = list_through_the_catalog().await;
        let cached = through_the_cache_file(&record);
        for record in [&record, &cached] {
            assert_eq!(record.name.as_deref(), Some("m1-name"));
            assert_eq!(record.display_name.as_deref(), Some("m1-name"), "the label falls back to the name");
            assert_eq!(record.provider_name.as_deref(), Some("My Gateway"));
            assert!(record.manual);
            assert_eq!(record.supports_reasoning_effort_updates, Some(false));
            assert_eq!(record.prompt_caching, Capability::Yes);
            assert_eq!(record.reasoning_content_field.as_deref(), Some("reasoning_content"));
            assert_eq!(record.picker, listed.picker);
        }
    }
}

fn tri(value: Option<bool>) -> Capability {
    match value {
        Some(true) => Capability::Yes,
        Some(false) => Capability::No,
        None => Capability::Unknown,
    }
}

#[derive(Clone, Debug)]
pub struct ProviderEntry {
    pub id: ProviderId,
    pub enabled: bool,
    /// The provider's settings exactly as configured, API keys included.
    pub settings: JsonValue,
}

/// The provider configuration as loaded, secrets included. The only input of
/// [`build_sources`]; a redacted view for display or logs is a separate type
/// with no conversion to this one.
#[derive(Clone, Debug)]
pub struct FullProviderConfig {
    pub providers: Vec<ProviderEntry>,
}

/// Builds the listing source of one provider from its full entry.
pub trait SourceFactory: Send + Sync {
    fn source(&self, entry: &ProviderEntry) -> Option<Arc<dyn ModelListing>>;
}

/// One source per enabled provider the factory knows.
pub fn build_sources(config: &FullProviderConfig, factory: &dyn SourceFactory) -> Vec<ModelSource> {
    config.providers.iter().filter(|entry| entry.enabled).filter_map(|entry| Some(ModelSource::new(entry.id.clone(), factory.source(entry)?))).collect()
}
#[cfg(test)]
mod floor_tests {
    use async_trait::async_trait;
    use mixdog_core_api::domain::provider::DeliveryState;
    use mixdog_core_api::domain::provider::ErrorKind;

    use super::*;

    /// A listing that answers what it is given: rows, or a transport failure.
    struct Scripted(Option<Vec<mixdog_core_api::domain::provider::ModelRecord>>);

    #[async_trait]
    impl ModelListing for Scripted {
        async fn list_models(&self) -> Result<Vec<mixdog_core_api::domain::provider::ModelRecord>, ProviderError> {
            self.0.clone().ok_or_else(|| ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent))
        }
    }

    fn source(provider: &str, rows: Option<Vec<mixdog_core_api::domain::provider::ModelRecord>>) -> ModelSource {
        let id = ProviderId::from(provider);
        ModelSource { floor: Floor::of(provider), ..ModelSource::new(id, Arc::new(Scripted(rows))) }
    }

    fn ids(rows: &[ModelRecord]) -> Vec<&str> {
        rows.iter().map(|r| r.id.as_str()).collect()
    }

    #[tokio::test]
    async fn an_empty_api_key_listing_is_the_floor_but_an_empty_oauth_listing_stands() {
        assert_eq!(source("anthropic", Some(Vec::new())).list().await.unwrap().len(), 3);
        assert!(source("anthropic-oauth", Some(Vec::new())).list().await.unwrap().is_empty());
        assert!(source("gemini", Some(Vec::new())).list().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_failed_gemini_listing_answers_the_gemini_floor_and_another_provider_still_fails() {
        let rows = source("gemini", None).list().await.unwrap();
        assert_eq!(ids(&rows), ["gemini-3.8-flash", "gemini-3.1-pro-preview", "gemini-3.5-flash-lite"]);
        assert!(rows.iter().all(|r| r.context_window == Some(1_048_576) && r.family.is_none()));
        assert!(source("openai", None).list().await.is_err());
    }

    /// Regression: a floor answered in place of a failed fetch is no answer of the provider: the failure is recorded (told
    /// when the user can act on it) and only the provider's own listing clears it.
    #[tokio::test]
    async fn a_floor_answer_records_the_failed_fetch_and_only_a_listing_clears_it() {
        struct Refused;

        #[async_trait]
        impl ModelListing for Refused {
            async fn list_models(&self) -> Result<Vec<mixdog_core_api::domain::provider::ModelRecord>, ProviderError> {
                let mut error = ProviderError::new(ErrorKind::Auth, DeliveryState::Accepted);
                error.message = "invalid x-api-key".to_owned();
                Err(error)
            }
        }

        let catalog = crate::catalog::ProviderCatalog::new(crate::catalog::CatalogSnapshot::default());
        let provider = ProviderId::from("anthropic");
        let refused = ModelSource { floor: Floor::of("anthropic"), ..ModelSource::new(provider.clone(), Arc::new(Refused)) };
        catalog.refresh(&[refused]).await;
        assert_eq!(catalog.snapshot().models_of(&provider).len(), 3, "the floor is shown");
        assert!(catalog.snapshot().reason(&provider).is_some_and(|r| r.told && r.message.contains("x-api-key")), "the rejected key is told");
        catalog.refresh(&[source("anthropic", Some(vec![mixdog_core_api::domain::provider::ModelRecord::new("claude-x")]))]).await;
        assert!(catalog.snapshot().reason(&provider).is_none(), "the provider's listing clears it");
    }

    /// A background revalidation of a provider that answers with nothing: neither its floor nor its seed, which no listing
    /// states a cause for, takes the place of the rows shown.
    #[tokio::test]
    async fn a_revalidation_answered_by_the_floor_or_the_seed_keeps_the_rows() {
        use mixdog_core_api::domain::provider::ModelRecord as Listed;

        struct Seeded;

        #[async_trait]
        impl ModelListing for Seeded {
            async fn list_models(&self) -> Result<Vec<Listed>, ProviderError> {
                Ok(vec![Listed::new("seed")])
            }
            async fn list_roster(&self) -> Result<ListedRoster, ProviderError> {
                Ok(ListedRoster { provenance: Provenance::Seed, ..ListedRoster::fetched(self.list_models().await?, Default::default()) })
            }
        }

        let (dir, tokens) = (tempfile::tempdir().unwrap(), mixdog_rt::testing::tokens());
        let io = crate::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let seeded = ModelSource::new("mimo-oauth".into(), Arc::new(Seeded)).with_oauth_cache(OauthModelCache::new(dir.path().to_path_buf(), io));
        for degraded in [source("anthropic", Some(Vec::new())), seeded] {
            let provider = degraded.provider().clone();
            let clock = Arc::new(std::sync::atomic::AtomicU64::new(1_000));
            let now = clock.clone();
            let catalog = crate::catalog::ProviderCatalog::new(crate::catalog::CatalogSnapshot::default())
                .with_clock(Arc::new(move || now.load(std::sync::atomic::Ordering::SeqCst)));
            catalog.refresh(&[source(provider.as_str(), Some(vec![Listed::new("live")]))]).await;
            clock.fetch_add(crate::catalog::REVALIDATE_AFTER_MS, std::sync::atomic::Ordering::SeqCst);
            let claimed = catalog.claim_revalidation(&[degraded]);
            assert_eq!(claimed.len(), 1, "{provider:?}");
            assert!(!catalog.revalidate(&claimed).await, "{provider:?}");
            let snapshot = catalog.snapshot();
            assert_eq!(ids(snapshot.models_of(&provider)), ["live"], "{provider:?}");
            assert_eq!(snapshot.status.get(&provider), Some(&crate::catalog::ProviderStatus::Ok), "{provider:?}");
        }
    }
}

impl ModelSource {
    pub fn new(provider: ProviderId, listing: Arc<dyn ModelListing>) -> Self {
        Self {
            provider,
            listing,
            floor: None,
            cache: None,
            bypass_cache: false,
            revalidating: false,
            #[cfg(any(test, feature = "test-support"))]
            answer: None,
            #[cfg(any(test, feature = "test-support"))]
            answer_saved_at: None,
        }
    }

    /// A registered provider whose every listing answers `answer`, already as the catalog stores it: a recording's
    /// provider replayed with the records its listing produced, which an adapter record cannot restate in full.
    #[cfg(any(test, feature = "test-support"))]
    pub fn answering(provider: ProviderId, answer: Result<Vec<ModelRecord>, ProviderError>) -> Self {
        struct Unused;
        #[async_trait::async_trait]
        impl ModelListing for Unused {
            async fn list_models(&self) -> Result<Vec<mixdog_core_api::domain::provider::ModelRecord>, ProviderError> {
                unreachable!("an answering source never lists")
            }
        }
        Self { answer: Some(answer), ..Self::new(provider, Arc::new(Unused)) }
    }

    /// Answers `rows` as the saved roster fetched at `fetched_at` (ms), until a refresh bypasses it for the listing.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_saved_roster(mut self, rows: Vec<ModelRecord>, fetched_at: u64) -> Self {
        (self.answer, self.answer_saved_at) = (Some(Ok(rows)), Some(fetched_at));
        self
    }

    /// Gives an OAuth route that keeps a live roster its disk cache (`anthropic-oauth-models.json`,
    /// `openai-oauth-models.json`); any other provider has none.
    pub fn with_oauth_cache(mut self, cache: OauthModelCache) -> Self {
        self.cache = Roster::of(self.provider.as_str()).map(|roster| cache.for_roster(roster));
        self
    }

    /// The registry-to-catalog bridge: `adapter`'s listing, or `None` for an
    /// adapter that lists no models (`ProviderAdapter::models`).
    pub fn of_adapter(provider: ProviderId, adapter: Arc<dyn ProviderAdapter>) -> Option<Self> {
        adapter.models()?;
        let floor = Floor::of(provider.as_str());
        Some(Self { floor, ..Self::new(provider, Arc::new(AdapterListing(adapter))) })
    }

    /// The same source for a forced refresh, or the retry of a failed listing: its saved roster is not served while the
    /// fetch succeeds.
    pub fn bypassing_cache(mut self) -> Self {
        self.bypass_cache = true;
        self
    }

    /// The same source for a background refresh behind rows already shown: past the saved roster, and with no answer settled
    /// that the provider did not give.
    pub fn revalidating(self) -> Self {
        Self { revalidating: true, ..self.bypassing_cache() }
    }

    pub fn provider(&self) -> &ProviderId {
        &self.provider
    }

    /// One fetch: the adapter's records, as the catalog stores them.
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    pub async fn list(&self) -> Result<Vec<ModelRecord>, ProviderError> {
        let listed = self.listing().await?;
        // No catalog publishes this answer: its caller is the one it is shown to.
        if let Some(effect) = &listed.on_published {
            effect.run();
        }
        Ok(listed.rows)
    }

    /// [`Self::list`], and whether the rows are not the provider's answer to this listing (a kept roster, an unavailable
    /// list): why.
    ///
    /// The rule of a roster that is kept on disk (every OAuth route's), one for all routes:
    /// - the roster is the signed-in account's (the provider account its credential names, else its roster row): a fresh
    ///   roster of that account answers without a fetch, and the lists kept for other accounts of the route are discarded
    ///   once the route's account changed;
    /// - the fetch is coalesced per account, made with the credential signed in, and its rows are written under the
    ///   account of the credential that fetched them while that account is still the route's, never over a newer fetch;
    /// - the answer is delivered only while that account is still the one signed in: a listing that outlived its account
    ///   lists again for the account signed in now;
    /// - a failed fetch answers as the route's Node listing did: Anthropic its public floor, Codex the list kept for an
    ///   older client within its TTL (unless the credential was rejected) else no list, Grok the failure; the compat
    ///   routes and Antigravity keep their last good roster (unless the credential was rejected), else the failure;
    /// - a successful answer with no models, or the provider's seed in place of a listing, never replaces a kept roster: no
    ///   route's account is entitled to nothing, so it is a degraded answer, and the kept roster is shown, not complete;
    /// - rows shown in place of the provider's answer carry the cause the listing stated, so the catalog says why;
    /// - a partial roster (the rows the provider stated without the catalog that completes them) is shown in place of none
    ///   kept, never stored, with the rest of the same answer, which the catalog completes once that catalog is there
    ///   ([`Self::completed`]).
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    pub async fn listing(&self) -> Result<SourceListing, ProviderError> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(answer) = self.answer.as_ref().filter(|_| self.answer_saved_at.is_none() || !self.bypass_cache) {
            return answer.clone().map(|rows| SourceListing {
                rows,
                complete: true,
                reason: None,
                saved: self.answer_saved_at.is_some(),
                saved_at: self.answer_saved_at,
                rest: None,
                on_published: None,
            });
        }
        let env = |name: &str| std::env::var(name).ok();
        let Some(cache) = &self.cache else {
            return match crate::client_versions::for_listing(self.listing.list_roster()).await {
                Ok(listed) if listed.rows.is_empty() && listed.provenance == Provenance::Fetched && self.floor.is_some_and(Floor::covers_empty) => {
                    let floor = self.floor.expect("checked").rows(&self.provider, &env);
                    Ok(SourceListing { rows: floor, complete: false, reason: None, saved: false, saved_at: None, rest: None, on_published: None })
                }
                Ok(listed) => Ok(self.answered(listed)),
                Err(error) => self.failed(error, &env),
            };
        };
        let mut looked_up = false;
        loop {
            // Who the roster is for: the identity of the credential now signed in (a cache is read and written under it).
            // The first sample of a listing asks for the live client version before deciding whether the roster is fresh.
            let identity = if std::mem::replace(&mut looked_up, true) {
                self.listing.roster_identity().await
            } else {
                crate::client_versions::for_listing(self.listing.roster_identity()).await
            };
            let sampled = super::oauth_cache::roster_key(&identity);
            // Every answer is delivered past this one check, after the last await that produced it: the account this
            // listing was for is still the one signed in. Otherwise its answer is nobody's, and the listing is the account's
            // signed in now.
            let Some(answer) = self.answer_for(cache, &identity, sampled.as_deref()).await else { continue };
            if super::oauth_cache::roster_key(&self.listing.roster_identity().await) != sampled {
                continue;
            }
            return match answer {
                Answer::Rows { rows, complete, reason, rest, effect } => Ok(SourceListing { complete, reason, rest, ..self.shown(rows, effect) }),
                Answer::Saved(rows, fetched_at) => Ok(SourceListing { saved: true, saved_at: fetched_at, ..self.shown(rows, None) }),
                Answer::Failed { error, previous, within_ttl } => self.roster_failed(cache.roster(), error, previous, within_ttl, &env),
            };
        }
    }

    /// The answer of a kept roster to a listing for `identity` (its key `sampled`), not yet delivered; `None` when the fetch
    /// was made with another account's credential.
    async fn answer_for(&self, cache: &OauthModelCache, identity: &RosterIdentity, sampled: Option<&str>) -> Option<Answer> {
        let (cached, fetched_at) = cache.read_aged_for(identity).await;
        let (previous, within_ttl) = match cached {
            Cached::Fresh(rows) if !self.bypass_cache => return Some(Answer::Saved(rows, fetched_at)),
            Cached::Fresh(rows) | Cached::OlderClient(rows) => (Some(rows), true),
            Cached::Stale(rows) => (Some(rows), false),
            Cached::Missing | Cached::Damaged(_) => (None, false),
        };
        let refreshed = match cache.refresh(self.listing.clone(), sampled).await {
            Ok(refreshed) => refreshed,
            Err(error) => return Some(Answer::Failed { error, previous, within_ttl }),
        };
        let listed = &refreshed.listed;
        // The account the answer was fetched with, when it names one (a seed names none).
        if super::oauth_cache::roster_key(&listed.identity).is_some_and(|used| Some(used.as_str()) != sampled) {
            return None;
        }
        let (cause, rest, effect) = (listed.cause.clone(), listed.rest.clone(), listed.on_published.clone());
        Some(match (listed.provenance, refreshed.published) {
            (Provenance::Proxied { complete }, _) => Answer::Rows { rows: listed.rows.clone(), complete, reason: cause, rest: None, effect },
            // The seed (or a partial roster) stands in for what the provider could not say; a roster it said earlier is better.
            // A seed shown for a listing that answered with nothing, with no roster kept, is all there is to show: settled, as
            // in v1.5.0, and not asked again on the retry schedule.
            (provenance @ (Provenance::Seed | Provenance::Partial), _) => {
                let settled = provenance == Provenance::Seed && cause.is_none() && previous.is_none() && !self.revalidating;
                Answer::Rows { rows: previous.unwrap_or_else(|| listed.rows.clone()), complete: settled, reason: cause, rest, effect }
            }
            (Provenance::Fetched, Published::Empty) => match previous {
                Some(rows) => Answer::Rows { rows, complete: false, reason: None, rest: None, effect },
                None => Answer::Rows { rows: listed.rows.clone(), complete: !self.revalidating, reason: None, rest: None, effect },
            },
            // A newer fetch of this roster was written first: that is the roster, not this older answer, whose own state
            // the adapter does not take on.
            (Provenance::Fetched, Published::Superseded) => match cache.read_for(&listed.identity).await {
                Cached::Fresh(rows) | Cached::OlderClient(rows) | Cached::Stale(rows) => {
                    Answer::Rows { rows, complete: true, reason: None, rest: None, effect: None }
                }
                Cached::Missing | Cached::Damaged(_) => Answer::Rows { rows: listed.rows.clone(), complete: true, reason: None, rest: None, effect },
            },
            (Provenance::Fetched, _) => Answer::Rows { rows: listed.rows.clone(), complete: true, reason: None, rest: None, effect },
        })
    }

    /// The rest of a partial roster this source answered: the whole roster of the same answer, while the account it was for
    /// is still the one signed in; `None` while what it lacked still cannot be read, so the catalog's own schedule asks again.
    pub async fn completed(&self, rest: &RosterRest) -> Option<SourceListing> {
        let whole = rest.complete().await?;
        if self.cache.is_some() && super::oauth_cache::roster_key(&self.listing.roster_identity().await) != super::oauth_cache::roster_key(&whole.identity) {
            return None;
        }
        Some(self.answered(whole))
    }

    /// A listing's own answer: its rows, complete when the provider stated them whole, with the cause it stated.
    fn answered(&self, listed: ListedRoster) -> SourceListing {
        let complete = matches!(listed.provenance, Provenance::Fetched | Provenance::Proxied { complete: true });
        SourceListing { complete, reason: listed.cause, rest: listed.rest, ..self.shown(listed.rows, listed.on_published) }
    }

    /// The roster the picker shows is the roster the listing's own readers describe, from where the catalog publishes it,
    /// with what the listing's adapter takes on with it (`effect`).
    fn shown(&self, rows: Vec<mixdog_core_api::domain::provider::ModelRecord>, effect: Option<RosterEffect>) -> SourceListing {
        let (listing, described) = (self.listing.clone(), rows.clone());
        SourceListing {
            rows: rows.into_iter().map(|record| catalog_record(&self.provider, record)).collect(),
            complete: true,
            reason: None,
            saved: false,
            saved_at: None,
            rest: None,
            on_published: Some(RosterEffect::new(move || listing.show_roster(&described)).then(effect)),
        }
    }

    /// `rows` shown in place of the answer of a fetch that failed with `error`.
    fn shown_after(&self, rows: Vec<mixdog_core_api::domain::provider::ModelRecord>, error: ProviderError) -> SourceListing {
        SourceListing { complete: false, reason: Some(error), ..self.shown(rows, None) }
    }

    /// A failed fetch of a kept roster, by its route's rule (see [`Self::listing`]); `previous` is the signed-in account's
    /// kept roster, `within_ttl` whether it is within its TTL.
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    fn roster_failed(
        &self,
        roster: Roster,
        error: ProviderError,
        previous: Option<Vec<mixdog_core_api::domain::provider::ModelRecord>>,
        within_ttl: bool,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<SourceListing, ProviderError> {
        let rejected = matches!(error.kind, ErrorKind::Auth | ErrorKind::Permission);
        let provider = self.provider.as_str();
        match roster {
            Roster::Anthropic | Roster::Grok => self.failed(error, env),
            Roster::Codex => match previous.filter(|_| within_ttl && !rejected) {
                Some(rows) => {
                    tracing::warn!(provider, kind = ?error.kind, "[provider] listModels failed; showing the list fetched for an older client");
                    Ok(self.shown_after(rows, error))
                }
                None => {
                    tracing::warn!(provider, kind = ?error.kind, "[provider] listModels failed; no model list is available");
                    Ok(self.shown_after(Vec::new(), error))
                }
            },
            Roster::Mimo | Roster::CommandCode | Roster::OpencodeGo | Roster::MuseCode | Roster::Antigravity => match previous.filter(|_| !rejected) {
                Some(rows) => {
                    tracing::warn!(provider, kind = ?error.kind, "[provider] listModels failed; keeping the last good roster");
                    Ok(self.shown_after(rows, error))
                }
                None => self.failed(error, env),
            },
        }
    }

    /// A failed fetch with no roster kept: the floor where the provider has one (Node's offline answer), else the failure
    /// (which is the catalog's retry state).
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    fn failed(&self, error: ProviderError, env: &dyn Fn(&str) -> Option<String>) -> Result<SourceListing, ProviderError> {
        if let Some(floor) = self.floor {
            // Node writes the failure to stderr and answers its floor. The floor is no answer of the provider: it carries the
            // failure, and only the provider's own listing clears it.
            tracing::warn!(provider = self.provider.as_str(), kind = ?error.kind, "[provider] listModels failed; answering the offline floor");
            return Ok(SourceListing {
                rows: floor.rows(&self.provider, env),
                complete: false,
                reason: Some(error),
                saved: false,
                saved_at: None,
                rest: None,
                on_published: None,
            });
        }
        Err(error)
    }
}

/// What a source's listing answers: the rows to show, whether they are the provider's whole answer, and why not.
#[derive(Clone, Debug)]
pub struct SourceListing {
    pub rows: Vec<ModelRecord>,
    /// `rows` are the provider's whole answer to this listing.
    pub complete: bool,
    /// Why they are not, as the listing stated it; `None` when they are, or when the provider answered with nothing usable
    /// (an empty list or its seed, shown as what is known).
    pub reason: Option<ProviderError>,
    /// `rows` are the saved roster, read without asking the provider: no answer of the provider, so they clear no reason.
    pub saved: bool,
    /// When the saved roster was fetched (ms), when its file says.
    pub saved_at: Option<u64>,
    /// For a partial roster: the whole roster of the same answer, which [`ModelSource::completed`] gives once it is there.
    pub rest: Option<RosterRest>,
    /// What the listing's adapter takes on with these rows, run where the catalog publishes them.
    pub on_published: Option<RosterEffect>,
}

/// A kept roster's answer to one listing, before it is delivered.
enum Answer {
    /// The rows to show, whether they are the provider's whole answer, why not, and the rest of a partial one.
    Rows {
        rows: Vec<mixdog_core_api::domain::provider::ModelRecord>,
        complete: bool,
        reason: Option<ProviderError>,
        rest: Option<RosterRest>,
        effect: Option<RosterEffect>,
    },
    /// The saved roster, fresh enough to answer without a fetch, and when it was fetched.
    Saved(Vec<mixdog_core_api::domain::provider::ModelRecord>, Option<u64>),
    /// The fetch failed: the account's kept roster, and whether it is within its TTL.
    Failed { error: ProviderError, previous: Option<Vec<mixdog_core_api::domain::provider::ModelRecord>>, within_ttl: bool },
}

/// An adapter's listed record as a catalog record: what the provider states,
/// before metadata enrichment.
pub(crate) fn catalog_record(provider: &ProviderId, listed: mixdog_core_api::domain::provider::ModelRecord) -> ModelRecord {
    catalog_record_row(provider, listed).0
}
/// [`catalog_record`], and the row the provider's listing completed and stores (`getCachedModelInfo`), which the typed
/// fields cannot restate: a custom provider's is its effective row, every other row is the one `enrichModels` wrote
/// and the provider's own later steps adjusted (`None`: the listing kept none).
fn catalog_record_row(provider: &ProviderId, listed: mixdog_core_api::domain::provider::ModelRecord) -> (ModelRecord, Option<JsonValue>) {
    let mut record = ModelRecord::new(provider.clone(), listed.id);
    // `display || name` is every Node reader's label.
    let (display, images, reasoning, raw) = (listed.display_name.clone(), listed.supports_images, listed.supports_reasoning, listed.raw.clone());
    record.display_name = listed.display_name.or_else(|| listed.name.clone());
    record.name = listed.name;
    record.provider_name = listed.provider_name;
    record.manual = listed.manual;
    record.supports_reasoning_effort_updates = listed.supports_reasoning_effort_updates;
    record.supports_reasoning_summaries = listed.supports_reasoning_summaries;
    if provider.as_str() == "openai-oauth" {
        record.persistent_turn_budget = raw
            .as_ref()
            .and_then(|row| row.pointer("/model_messages/persistent_turn_budget"))
            .or_else(|| listed.enriched.0.as_ref()?.get("persistentTurnBudget"))
            .and_then(crate::providers::openai::config::CodexPersistent::from_budget);
    }
    record.thinking_adaptive = listed.thinking_adaptive;
    record.thinking_enabled = listed.thinking_enabled;
    record.efforts_stated = listed.efforts_stated;
    record.reasoning_content_field = listed.reasoning_content_field;
    record.prompt_caching = tri(listed.supports_prompt_caching);
    record.context_window = listed.context_window;
    record.max_context_window = listed.max_context_window;
    record.runtime_context_window = listed.runtime_context_window;
    record.output_tokens = listed.max_output_tokens;
    record.rates = Rates {
        input: listed.input_cost_per_m.filter(|v| v.is_finite()),
        output: listed.output_cost_per_m.filter(|v| v.is_finite()),
        cache_read: listed.cache_read_cost_per_m.filter(|v| v.is_finite()),
        cache_write: listed.cache_write_cost_per_m.filter(|v| v.is_finite()),
    };
    record.reasoning = tri(listed.supports_reasoning);
    record.reasoning_efforts = listed.reasoning_levels;
    record.vision = tri(listed.supports_images);
    record.audio = tri(listed.supports_audio);
    record.video = tri(listed.supports_video);
    record.hidden = listed.hidden;
    record.default_effort = listed.default_reasoning_level;
    record.mode = listed.mode;
    record.created = listed.created;
    record.alias_target = listed.alias_target;
    record.wire = listed.wire;
    record.picker = listed.picker;
    record.family = listed.family;
    record.effective = listed.raw.as_ref().is_some_and(|raw| raw.get("inherited").is_some());
    let row = if record.effective {
        Some(effective_row_of(&record, display.as_deref(), images, reasoning, raw.as_ref(), listed.enriched.0.as_ref()))
    } else {
        listed.enriched.0.clone().map(JsonValue::Object)
    };
    // `enrichModels` writes the lookup's capability flags over the row's own (`GUESSED_FLAGS`), so the listed row states them.
    let flag = |key: &str| listed.enriched.0.as_ref().and_then(|row| row.get(key)).and_then(|v| v.as_bool());
    record.function_calling = tri(flag("supportsFunctionCalling"));
    if let Some(on) = flag("supportsVision") {
        record.vision = tri(Some(on));
    }
    if let Some(on) = flag("supportsReasoning") {
        record.reasoning = tri(Some(on));
    }
    record.source = MetadataSource::Native;
    (record, row)
}
/// The row an adapter's listing stored for `listed` (`None`: it kept none).
pub fn listed_row_of(provider: &ProviderId, listed: mixdog_core_api::domain::provider::ModelRecord) -> Option<JsonValue> {
    catalog_record_row(provider, listed).1
}
/// The producer function of the stored-row contract (see `route_meta`): the row the provider's listing completed for
/// `listed`, as Node's provider stores it, or `Value::Null` when the record kept none. Nothing is substituted.
pub fn stored_row(provider: &ProviderId, listed: mixdog_core_api::domain::provider::ModelRecord) -> JsonValue {
    listed_row_of(provider, listed).unwrap_or(JsonValue::Null)
}
/// A custom provider's effective row (`effectiveRow`, `custom-provider-config.mjs`), key for key as the recorded
/// listing has it: the display the provider stated (not the `display || name` label), the flags it stated false, its
/// output limit (`null` when none), its inherited values and, when it names effort levels, both ladders even when
/// empty.
fn effective_row_of(
    record: &ModelRecord,
    display: Option<&str>,
    images: Option<bool>,
    reasoning: Option<bool>,
    raw: Option<&JsonValue>,
    enriched: Option<&serde_json::Map<String, JsonValue>>,
) -> JsonValue {
    let mut row = match crate::service::model_listing::listing_value(record) {
        JsonValue::Object(row) => row,
        _ => serde_json::Map::new(),
    };
    for key in ["display", "supportsVision", "supportsReasoning"] {
        row.shift_remove(key);
    }
    if let Some(display) = display {
        row.insert("display".into(), serde_json::json!(display));
    }
    if let Some(on) = images {
        row.insert("supportsVision".into(), serde_json::json!(on));
    }
    let leveled = raw.and_then(|raw| raw.get("leveled")).and_then(JsonValue::as_bool) == Some(true);
    row.insert("outputTokens".into(), serde_json::json!(record.output_tokens));
    // A compat-discovered row carries the discovery's `created`, `null` when it lists none.
    if raw.and_then(|raw| raw.get("createdStated")).and_then(JsonValue::as_bool) == Some(true) {
        row.insert("created".into(), serde_json::json!(record.created));
    }
    row.insert("supportsReasoning".into(), serde_json::json!(reasoning == Some(true)));
    if let Some(inherited) = raw.and_then(|raw| raw.get("inherited")) {
        row.insert("inherited".into(), inherited.clone());
    }
    // `enrichModels` writes `mode` (`null` when neither the catalog nor the row names one) onto the rows it enriched.
    if let Some(mode) = enriched.and_then(|row| row.get("mode")) {
        row.insert("mode".into(), mode.clone());
    }
    if leveled {
        row.insert("reasoningOptions".into(), serde_json::json!(record.picker.reasoning_options));
        row.insert("reasoningLevels".into(), serde_json::json!(record.reasoning_efforts));
    }
    JsonValue::Object(row)
}
