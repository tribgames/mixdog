//! The catalog as the daemon runs it: one handle owning the snapshot, the
//! model sources built from the full config, and the models.dev source. The
//! cold start serves the cached metadata without the network; every refresh
//! lists the sources and loads models.dev concurrently, then publishes the
//! listings as they are; models.dev stays its own layer, read by
//! [`CatalogService::traits`] and the metadata lookup. Reads never refresh.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use arc_swap::ArcSwap;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_protocol::ProviderId;

use super::CatalogTraits;
use super::ListingLookup;
use super::ModelSource;
use super::ModelsDevSource;
use super::ProviderCatalog;
use super::RefreshOutcome;
use super::lookup::Lookup;
use super::record::Capability;
use super::rosters::Rosters;
use super::route_meta::RouteProvider;
use super::route_meta::RouteProviders;
use super::store::Ask;
use super::store::CatalogSnapshot;
use crate::oauth::CredentialIo;
use crate::transport::http::HttpSend;
use mixdog_rt::CpuBulk;

/// [`CatalogService::pass`]: held, both tables' rows are each decompressed once.
pub struct TablesPass {
    _tables: [Option<super::overlay::Passing>; 2],
}

/// `reg().getAllProviders()`: the registered providers by name, as they are when it is called.
type RegisteredProviders = Box<dyn Fn() -> Vec<(ProviderId, Arc<dyn ProviderAdapter>)> + Send + Sync>;

pub struct CatalogService {
    catalog: Arc<ProviderCatalog>,
    /// The listings a refresh asks when no registry is bound: the construction's (or `set_sources`).
    sources: ArcSwap<Vec<ModelSource>>,
    /// `reg().getAllProviders()`, bound by the readiness that owns the registry: the live registered providers, read
    /// when a refresh starts, in place of `sources`.
    registered: arc_swap::ArcSwapOption<RegisteredProviders>,
    metadata: Arc<ModelsDevSource>,
    /// The live-roster files, read from the data directory on every lookup.
    pub(super) rosters: ArcSwap<Rosters>,
    /// The signed-in account of each roster, shared by the listings that write the files and the readers of them.
    pub(super) roster_accounts: super::oauth_cache::RosterAccounts,
    /// The LiteLLM price table, the metadata lookup's base layer.
    litellm: Option<Arc<ModelsDevSource>>,
    /// The tables adapters run their listing steps against.
    listing: ListingLookup,
    /// The revision the price audit last judged (lastAuditedRevision).
    pub(super) audited: std::sync::Mutex<Option<String>>,
    /// Told when the startup catalog refresh the readiness observed has settled, failed or not
    /// (`rt.wakeDeferredWarmups()` in `provider-readiness.mjs`'s `settle`).
    settled: std::sync::Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>,
    /// The startup refresh the readiness observed has not settled (`rt.startupProviderCatalogRefreshPending`). A state,
    /// not an event: a background job scheduled after the refresh began, or after it settled, reads the same answer.
    /// It holds the id of the refresh that owns the flag (the latest observed; 0: nothing pending), so only that one
    /// clears it.
    startup_pending: std::sync::atomic::AtomicU64,
    /// `modelMetaByRoute` and its placeholder keys (`lookupModelMeta`).
    pub(super) meta: std::sync::Mutex<super::facts::MetaMemo>,
    /// `catalogRevision(reg())`, bound by the readiness that owns the registry; 0 until bound.
    revision: arc_swap::ArcSwapOption<Box<dyn Fn() -> u64 + Send + Sync>>,
    /// The revision the last full listing began under (`sharedCatalogKey`'s revision half); none before the first.
    listed_revision: std::sync::Mutex<Option<u64>>,
    /// `caches.providerModelsLoadSeq`, bound by the provider-models cache that owns it; 0 until bound.
    load_seq: arc_swap::ArcSwapOption<Box<dyn Fn() -> u64 + Send + Sync>>,
    /// `reg().getProvider`, bound by the readiness that owns the registry.
    providers: arc_swap::ArcSwapOption<RouteProviders>,
    /// `scheduleProviderModelWarmup`, bound by the provider-models cache that performs the warm-up.
    warmup: arc_swap::ArcSwapOption<Box<dyn Fn() + Send + Sync>>,
    /// The providers whose usage is priced as another's ([`Self::bind_shared_quotas`]).
    pub(super) shared_quotas: ArcSwap<BTreeMap<String, String>>,
}

impl CatalogService {
    /// Cold start: `initial` is the snapshot restored from disk (or empty).
    /// The cached models.dev file, however old, is applied at once so
    /// `catalog_wire` and `outputs_text` carry data before the first refresh.
    pub async fn cold_start(initial: CatalogSnapshot, sources: Vec<ModelSource>, metadata: Arc<ModelsDevSource>) -> Self {
        metadata.warm_from_disk().await;
        Self::over_warmed(initial, sources, metadata)
    }

    /// [`Self::cold_start`] over a `metadata` source whose disk copy was already read (warm or found unusable): no read here.
    fn over_warmed(initial: CatalogSnapshot, sources: Vec<ModelSource>, metadata: Arc<ModelsDevSource>) -> Self {
        let catalog = Arc::new(ProviderCatalog::new(initial));
        let service = Self {
            catalog,
            sources: ArcSwap::from_pointee(sources),
            registered: arc_swap::ArcSwapOption::empty(),
            metadata,
            rosters: ArcSwap::from_pointee(Rosters::default()),
            roster_accounts: Default::default(),
            litellm: None,
            listing: ListingLookup::new(),
            audited: std::sync::Mutex::new(None),
            settled: std::sync::Mutex::new(Vec::new()),
            startup_pending: std::sync::atomic::AtomicU64::new(0),
            meta: std::sync::Mutex::default(),
            revision: arc_swap::ArcSwapOption::empty(),
            listed_revision: std::sync::Mutex::new(None),
            load_seq: arc_swap::ArcSwapOption::empty(),
            providers: arc_swap::ArcSwapOption::empty(),
            warmup: arc_swap::ArcSwapOption::empty(),
            shared_quotas: ArcSwap::from_pointee(BTreeMap::new()),
        };
        service.publish_listing();
        service
    }

    /// Binds the providers whose usage is priced as another provider's: each ACP agent's route, by the provider of
    /// Mixdog's own whose account and quota it runs on. A provider not named is priced as itself.
    pub fn bind_shared_quotas(&self, routes: BTreeMap<String, String>) {
        self.shared_quotas.store(Arc::new(routes));
    }

    /// Binds `catalogRevision(reg())`: the provider registry's catalog revision. The route-meta memo is dropped
    /// whenever it moves (`syncCatalogRevision`).
    pub fn bind_revision(&self, revision: impl Fn() -> u64 + Send + Sync + 'static) {
        let revision: Box<dyn Fn() -> u64 + Send + Sync> = Box::new(revision);
        let observed = revision();
        self.revision.store(Some(Arc::new(revision)));
        self.meta.lock().unwrap_or_else(std::sync::PoisonError::into_inner).observe(observed);
    }

    pub(super) fn catalog_revision(&self) -> u64 {
        self.revision.load().as_ref().map_or(0, |revision| revision())
    }

    /// Binds `reg().getProvider(name)`: the registered providers as the route-meta memo asks about them.
    pub fn bind_providers(&self, providers: RouteProviders) {
        self.providers.store(Some(Arc::new(providers)));
    }

    /// Binds `reg().getAllProviders()`: the providers registered at the moment it is called. Every refresh asks these from
    /// then on, read when it starts, as Node's refreshes walk the live registry (registry.mjs:617, 708, 729, 762) and its
    /// catalog load lists it (`sharedProviderCatalog(reg())`): a provider removed since is not asked, one added is.
    pub fn bind_registered(&self, registered: impl Fn() -> Vec<(ProviderId, Arc<dyn ProviderAdapter>)> + Send + Sync + 'static) {
        let registered: RegisteredProviders = Box::new(registered);
        self.registered.store(Some(Arc::new(registered)));
    }

    /// The listings a refresh starting now asks: the registered providers when a registry is bound, else the
    /// construction's list.
    pub fn sources(&self) -> Arc<Vec<ModelSource>> {
        match self.registered.load().as_ref() {
            Some(registered) => Arc::new(registered().into_iter().filter_map(|(provider, adapter)| self.model_source(provider, adapter)).collect()),
            None => self.sources.load_full(),
        }
    }

    /// Binds `scheduleProviderModelWarmup`: what a non-fetching route-meta miss asks the provider-models cache to do (load
    /// the catalog, so the placeholder is replaced by the load's rows).
    pub fn bind_warmup(&self, warmup: impl Fn() + Send + Sync + 'static) {
        let warmup: Box<dyn Fn() + Send + Sync> = Box::new(warmup);
        self.warmup.store(Some(Arc::new(warmup)));
    }

    pub(super) fn schedule_warmup(&self) {
        if let Some(warmup) = self.warmup.load().as_ref() {
            warmup();
        }
    }

    /// Binds what is told when a listing no reader waited for changed the rows: a background revalidation, the 24 h refresh,
    /// or a listing that landed after its refresh.
    pub fn on_revalidated(&self, told: impl Fn() + Send + Sync + 'static) {
        self.catalog.on_rows_changed(told);
    }

    /// A read of the listed catalog: the providers whose answers grew older than [`super::store::REVALIDATE_AFTER_MS`] are
    /// asked again in the background, the read keeps the rows it has, and the change is told once it lands.
    pub fn revalidate_aged(&self) {
        let claimed = self.catalog.claim_revalidation(&self.sources());
        if claimed.is_empty() {
            return;
        }
        let catalog = self.catalog.clone();
        drop(mixdog_rt::spawn("catalog.revalidate", mixdog_rt::TaskClass::Work, async move {
            catalog.revalidate(&claimed).await;
        }));
    }

    /// `reg().getProvider(name)`; `None` when none is registered (or none is bound).
    pub(super) fn route_provider(&self, name: &str) -> Option<RouteProvider> {
        (self.providers.load().as_ref()?)(name)
    }

    /// Binds `caches.providerModelsLoadSeq`, the sequence the provider-models cache above the catalog keeps (read with
    /// the registry revision synced, as `lookupModelMeta` reads it). 0 until bound.
    pub fn bind_load_seq(&self, seq: impl Fn() -> u64 + Send + Sync + 'static) {
        let seq: Box<dyn Fn() -> u64 + Send + Sync> = Box::new(seq);
        self.load_seq.store(Some(Arc::new(seq)));
    }

    pub(super) fn load_seq(&self) -> u64 {
        self.load_seq.load().as_ref().map_or(0, |seq| seq())
    }

    /// The catalog as the daemon composes it, the one place that decides which layers it has: cold-started
    /// from `initial`, with the models.dev table, the LiteLLM table (`litellm-catalog.json`, fetched and cached
    /// as models.dev is) and the roster files, all in the plugin data directory `data_dir`. A table parsed from its cache file
    /// or a fetch is packed on `pack` ([`ModelsDevSource::pack_on`]).
    pub async fn composed(
        initial: CatalogSnapshot,
        sources: Vec<ModelSource>,
        http: Arc<dyn HttpSend>,
        data_dir: PathBuf,
        io: CredentialIo,
        pack: CpuBulk,
    ) -> Self {
        let metadata = ModelsDevSource::new(http.clone(), data_dir.clone(), io);
        let litellm = ModelsDevSource::litellm(http, data_dir.clone(), io);
        metadata.pack_on(pack);
        litellm.pack_on(pack);
        // Both cached tables are read once and at once, each parsed on its own lane job.
        tokio::join!(metadata.warm_from_disk(), litellm.warm_from_disk());
        Self::over_warmed(initial, sources, metadata).attach_litellm(litellm).with_rosters(data_dir)
    }
    /// The one listing lookup: the handle this service publishes its tables into. Every adapter reads it, so the
    /// composition hands this handle to them rather than making its own.
    pub fn listing_lookup(&self) -> ListingLookup {
        self.listing.clone()
    }

    fn publish_listing(&self) {
        self.listing.publish(self.litellm.as_ref().and_then(|s| s.current()), self.metadata.current(), self.rosters.load_full(), Some(self.metadata.clone()));
    }

    /// Adds the LiteLLM price table (a [`ModelsDevSource::litellm`] source):
    /// its cached copy is warmed now, and every refresh loads it with models.dev.
    pub async fn with_litellm(self, source: Arc<ModelsDevSource>) -> Self {
        source.warm_from_disk().await;
        self.attach_litellm(source)
    }

    /// [`Self::with_litellm`] for a source whose disk copy was already read.
    fn attach_litellm(mut self, source: Arc<ModelsDevSource>) -> Self {
        self.litellm = Some(source);
        self.publish_listing();
        self
    }

    /// Runs `read` over the resident overlay tables and the roster files (what
    /// `getModelMetadataSync` reads); no I/O, never waits on a refresh.
    pub(super) fn with_lookup<R>(&self, read: impl FnOnce(&Lookup<'_>) -> R) -> R {
        let litellm = self.litellm.as_ref().and_then(|s| s.current()).map(|layer| layer.projected());
        let models_dev = self.metadata.current().map(|layer| layer.projected());
        let rosters = self.rosters.load();
        read(&Lookup {
            litellm: litellm.as_deref().unwrap_or(super::Overlay::empty()),
            models_dev: models_dev.as_deref().unwrap_or(super::Overlay::empty()),
            rosters: &rosters,
        })
    }

    /// A pass over both tables until it is dropped ([`super::overlay::Overlay::passing`]): a read of many models (the
    /// picker's rows) decompresses each packed row once however many of its lookups read it. Answers are unchanged.
    pub fn pass(&self) -> TablesPass {
        let table = |layer: Option<Arc<super::ModelsDev>>| layer.and_then(|layer| layer.projected().passing());
        TablesPass { _tables: [table(self.metadata.current()), table(self.litellm.as_ref().and_then(|source| source.current()))] }
    }

    /// Waits for both tables' parsed rows to be packed and their projections written.
    #[cfg(test)]
    pub(super) async fn tables_packed(&self) {
        self.metadata.packed().await;
        if let Some(litellm) = &self.litellm {
            litellm.packed().await;
        }
    }

    /// Whether either table was parsed from its cache file (or fetched) rather than read from its projection.
    #[cfg(test)]
    pub(super) fn parsed_a_table(&self) -> bool {
        self.metadata.packing_started() || self.litellm.as_ref().is_some_and(|source| source.packing_started())
    }

    /// Both tables are resident with their rows packed.
    #[cfg(test)]
    pub(super) fn tables_held_packed(&self) -> bool {
        let packed = |layer: Option<Arc<super::ModelsDev>>| layer.is_some_and(|layer| layer.projected().is_packed());
        packed(self.metadata.current()) && packed(self.litellm.as_ref().and_then(|source| source.current()))
    }

    /// No resident table holds its rows packed.
    #[cfg(test)]
    pub(super) fn tables_held_parsed(&self) -> bool {
        let packed = |layer: Option<Arc<super::ModelsDev>>| layer.is_some_and(|layer| layer.projected().is_packed());
        !packed(self.metadata.current()) && !packed(self.litellm.as_ref().and_then(|source| source.current()))
    }

    /// `(LiteLLM, models.dev)` fetch times, only when both tables are
    /// resident: the one place that decides a catalog is warm.
    pub(super) fn warm_stamps(&self) -> Option<(u64, u64)> {
        let litellm = self.litellm.as_ref().filter(|s| s.current().is_some())?;
        self.metadata.current()?;
        Some((litellm.cache_at(), self.metadata.cache_at()))
    }

    /// `(LiteLLM, models.dev)` digests of the resident documents, only when both are resident ([`Self::warm_stamps`]): the
    /// same documents fetched again keep them.
    pub(super) fn warm_digests(&self) -> Option<(u64, u64)> {
        let litellm = self.litellm.as_ref()?.current()?;
        let models_dev = self.metadata.current()?;
        Some((litellm.digest(), models_dev.digest()))
    }

    /// Reads the providers' live-roster files from `data_dir` on every lookup (`readModelsFromCacheFile`), so a
    /// file another process writes is seen by the next one; nothing is held between lookups.
    pub fn with_rosters(self, data_dir: PathBuf) -> Self {
        self.rosters.store(Arc::new(Rosters::in_dir(data_dir).with_accounts(self.roster_accounts.clone())));
        self.publish_listing();
        self
    }
    /// Registers `notify` to run each time the startup catalog refresh the readiness observed settles. Node wakes every
    /// parked background warm-up then (`settle`, `provider-readiness.mjs:154-158`), a failed refresh included.
    pub fn on_refresh_settled(&self, notify: Arc<dyn Fn() + Send + Sync>) {
        self.settled.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(notify);
    }

    /// The startup catalog refresh the readiness observed is running (`rt.startupProviderCatalogRefreshPending`).
    pub fn refresh_in_flight(&self) -> bool {
        self.startup_pending.load(std::sync::atomic::Ordering::SeqCst) != 0
    }

    /// The readiness observed startup refresh `refresh` (an id from 1), which has not settled: it owns the flag now.
    pub fn mark_startup_refresh_pending(&self, refresh: u64) {
        self.startup_pending.store(refresh, std::sync::atomic::Ordering::SeqCst);
    }

    /// Startup refresh `refresh` settled. Only the latest observed one settles the flag (`isLatest()`,
    /// provider-readiness.mjs:152-157): when it still owns it, nothing is pending, then the parked warm-ups are woken; a
    /// superseded one changes nothing. Node checks and clears in one synchronous step; here the check and the clear are
    /// one compare-and-set on the owner, so a refresh observed in between keeps its flag.
    pub fn settle_startup_refresh(&self, refresh: u64) {
        // Before the callbacks, so the wake they give finds nothing pending.
        let ordering = std::sync::atomic::Ordering::SeqCst;
        if self.startup_pending.compare_exchange(refresh, 0, ordering, ordering).is_ok() {
            self.refresh_settled();
        }
    }

    /// Replaces the wall clock that stamps a failed listing's retry time (a test on virtual time).
    pub fn with_clock(mut self, now_ms: Arc<dyn Fn() -> u64 + Send + Sync>) -> Self {
        Arc::get_mut(&mut self.catalog).expect("the catalog is not shared before the service is").set_clock(now_ms);
        self
    }

    fn refresh_settled(&self) {
        // The callbacks run outside the lock: one of them may register another.
        let notify: Vec<_> = self.settled.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        for callback in notify {
            callback();
        }
    }

    /// The listing source of a registered adapter, wired to this service's data directory (the Anthropic
    /// OAuth route's model cache lives there); `None` for an adapter that lists no models.
    pub fn model_source(&self, provider: ProviderId, adapter: Arc<dyn ProviderAdapter>) -> Option<ModelSource> {
        ModelSource::of_adapter(provider, adapter)
            .map(|source| source.with_oauth_cache(self.metadata.oauth_model_cache().with_accounts(self.roster_accounts.clone())))
    }

    /// The catalog readers hold.
    pub fn catalog(&self) -> Arc<ProviderCatalog> {
        self.catalog.clone()
    }

    /// The traits of `provider`'s models: its catalog rows, the models.dev
    /// layer for what a row does not state, and the resident listing tables
    /// for the ladder its own catalog entry declares.
    pub fn traits(&self, provider: ProviderId) -> CatalogTraits {
        CatalogTraits::new(self.catalog.clone(), provider).with_models_dev(self.metadata.clone()).with_listing(self.listing.clone())
    }

    /// The effort ladder `provider`'s Gemini-wire sends of `model` are checked against, as its picker offers it: `None` off
    /// the Gemini wire, for a budget-only model, or where the provider states none.
    pub fn gemini_ladder(&self, provider: &str, model: &str) -> Option<Vec<String>> {
        use crate::providers::google::traits::{ModelTraits as _, ThinkingControl, provider_traits};
        if !self.listing.gemini_wire(provider, model) {
            return None;
        }
        match provider_traits(provider, Arc::new(self.traits(ProviderId::from(provider)))).thinking(model) {
            ThinkingControl::Levels(levels) => Some(levels),
            _ => None,
        }
    }

    /// `getCachedModelInfo(model) ?? getModelMetadataSync(model, provider)` marks prompt caching:
    /// the model's catalog row when `provider` lists it (a row is the cached info, so its flag
    /// decides even when it states none), else the resident tables.
    pub fn prompt_caching(&self, provider: &str, model: &str) -> bool {
        let snapshot = self.catalog.snapshot();
        match snapshot.models_of(&ProviderId::from(provider)).iter().find(|record| record.id == model) {
            Some(record) => record.prompt_caching == Capability::Yes,
            None => self.listing.supports_prompt_caching(provider, model),
        }
    }

    /// Whether the model's catalog row states that its provider caches no prompt; a row that states nothing says neither.
    pub fn states_no_prompt_caching(&self, provider: &str, model: &str) -> bool {
        let snapshot = self.catalog.snapshot();
        snapshot.models_of(&ProviderId::from(provider)).iter().any(|record| record.id == model && record.prompt_caching == Capability::No)
    }

    /// `providerCachedModelsSync(provider)` (`provider-catalog-cache.mjs:86`): the provider's
    /// live-roster rows, each id once, read from the data directory.
    pub fn cached_models(&self, provider: &str) -> Vec<serde_json::Value> {
        self.rosters.load().cached_models(provider)
    }

    /// The file of the roster the signed-in identity's listing keeps for `provider`, for a reader that parses the file itself:
    /// none when the provider keeps none or no identity is known (nothing is then served).
    pub fn roster_file(&self, provider: &str) -> Option<String> {
        let roster = super::oauth_cache::Roster::of(provider)?;
        Some(roster.keyed_file(&self.roster_accounts.get(roster)?))
    }

    /// States `key` as the signed-in identity of `provider`'s roster, as its listing does: for a test of a reader of the
    /// roster files that runs no listing.
    #[cfg(any(test, feature = "test-support"))]
    pub fn sign_in_roster(&self, provider: &str, key: &str) {
        let roster = super::oauth_cache::Roster::of(provider).expect("a provider that keeps a roster");
        self.roster_accounts.note(roster, Some(key));
    }

    /// Whether a saved roster record (the whole file's JSON) was fetched for the signed-in identity: the one rule every
    /// reader of a roster file applies.
    pub fn roster_serves(&self, provider: &str, record: &serde_json::Value) -> bool {
        let Some(roster) = super::oauth_cache::Roster::of(provider) else { return false };
        self.roster_accounts.get(roster).is_some_and(|key| super::oauth_cache::record_is_fetched_for(record, &key))
    }

    /// `rejectedEffortLevelsSync`'s store: what endpoints refused per route, keyed by [`crate::effort::rejection_key`].
    pub fn effort_rejections(&self) -> std::collections::HashMap<String, crate::effort::RejectionEntry> {
        self.rosters.load().effort_rejections()
    }

    /// Stored rejection record for one `(provider, model)` route, if any.
    pub fn effort_rejection(&self, provider: &str, model: &str) -> Option<crate::effort::RejectionEntry> {
        self.effort_rejections().remove(&crate::effort::rejection_key(provider, model))
    }

    /// Authoritative Anthropic effort metadata row for `model`, built from `CatalogCaps`.
    pub fn anthropic_route_effort_row(self: &Arc<Self>, model: &str) -> serde_json::Value {
        self.anthropic_caps().route_effort_row(model)
    }

    /// The Anthropic capability reader over this catalog and the process's effort flag.
    pub fn anthropic_caps(self: &Arc<Self>) -> crate::providers::anthropic::catalog_caps::CatalogCaps {
        let flag = std::env::var("MIXDOG_ANTHROPIC_ALWAYS_ENABLE_EFFORT").ok();
        crate::providers::anthropic::catalog_caps::CatalogCaps::with_flag(self.clone(), flag.as_deref())
    }

    /// `getModelsDevProviderModelsSync(provider)` (`model-catalog.mjs:438`): the resident
    /// models.dev rows of one provider; `None` while the catalog is cold.
    pub fn models_dev_models(&self, provider: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
        self.listing.models_dev_models(provider)
    }

    pub fn snapshot(&self) -> Arc<CatalogSnapshot> {
        self.catalog.snapshot()
    }

    /// Replaces the listings a refresh asks while no registry is bound ([`Self::bind_registered`]).
    pub fn set_sources(&self, sources: Vec<ModelSource>) {
        self.sources.store(Arc::new(sources));
    }

    /// One refresh: model listings and models.dev (fetched only when its
    /// cache is stale or a retry is due), published as one snapshot.
    pub async fn refresh(&self) -> RefreshOutcome {
        self.refresh_asking(Ask::All, None, true).await
    }

    /// [`Self::refresh`] asking `sources`, the providers read when the refresh began (`refreshCatalogs` walks the
    /// registry once, before its listings wait for the metadata, registry.mjs:762-766).
    pub async fn refresh_of(&self, sources: Arc<Vec<ModelSource>>) -> RefreshOutcome {
        self.refresh_asking(Ask::All, Some(sources), true).await
    }

    /// A non-forced refresh: asks only the providers that are due (never
    /// listed, or failed with their backoff passed), or every provider once the registry's catalog revision moved
    /// since the last full listing began (`sharedProviderCatalog` keys its answer by `catalogRevision(reg())`).
    pub async fn refresh_due(&self) -> RefreshOutcome {
        self.refresh_asking(Ask::Due, None, false).await
    }

    /// A provider-scoped forced refresh (`catalog-load.mjs` `prepare`, `forceRefresh && provider`):
    /// only the providers whose id `wanted` names are asked (`providerRows`: the ids that equal
    /// it once reduced to lowercase letters and digits, else the ids that contain it); every other
    /// provider keeps what it loaded.
    pub async fn refresh_matching(&self, wanted: &str) -> RefreshOutcome {
        let only: Vec<ModelSource> = {
            let sources = self.sources();
            let ids: Vec<&str> = sources.iter().map(|s| s.provider().as_str()).collect();
            let names = matching_providers(&ids, wanted);
            // A forced refresh asks the provider again whatever its saved roster holds (`refreshCodexCatalog`).
            sources.iter().filter(|s| names.contains(&s.provider().as_str())).cloned().map(ModelSource::bypassing_cache).collect()
        };
        let outcome = self.catalog.refresh_asking(&only, Ask::All).await;
        self.publish_listing();
        outcome
    }

    /// `refreshProviderCatalogsOnStartup`'s listing: `sources`, the providers registered when the refresh began
    /// (registry.mjs:708), asked again, no metadata table.
    pub async fn refresh_providers(&self, sources: &[ModelSource]) -> RefreshOutcome {
        self.catalog.refresh_whole(sources, Ask::All).await
    }

    /// `warmCatalogsInBackground`'s loads: the LiteLLM and models.dev tables (fetched only when stale or a retry is due),
    /// no provider listing.
    pub async fn refresh_metadata(&self) {
        let litellm = async {
            if let Some(source) = &self.litellm {
                source.load(false).await;
            }
        };
        futures::future::join(self.metadata.load(false), litellm).await;
        self.publish_listing();
    }

    /// Binds the catalog revision's move (`moved`) to the listings that land after their refresh published them missing:
    /// such an answer is told to its readers as a refresh's is, the listing tables published again and the revision moved.
    /// The move is that listing's answer, not a new provider set, so a due refresh does not ask every provider again for it.
    pub fn on_late_answer(self: &Arc<Self>, moved: impl Fn() + Send + Sync + 'static) {
        let service = Arc::downgrade(self);
        self.catalog.on_late_answer(move || {
            let Some(service) = service.upgrade() else { return };
            let before = service.catalog_revision();
            moved();
            {
                let mut listed = service.listed_revision.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if *listed == Some(before) {
                    *listed = Some(service.catalog_revision());
                }
            }
            service.publish_listing();
        });
    }

    /// An auth/account change: the rows listed under the previous account are
    /// dropped (`invalidateSharedProviderCatalog`).
    pub fn invalidate_accounts(&self) {
        self.roster_accounts.forget_all();
        self.catalog.invalidate_accounts();
        self.forget_remembered_snapshot();
    }
    /// `sources`: the providers the caller read when its refresh began; `None` reads them now.
    /// `forced`: a refresh the user or the 24 h timer asked for, which asks each provider again whatever its saved roster
    /// holds (`refreshCodexCatalog`); otherwise a saved roster within its TTL answers.
    async fn refresh_asking(&self, ask: Ask, sources: Option<Arc<Vec<ModelSource>>>, forced: bool) -> RefreshOutcome {
        let sources = sources.unwrap_or_else(|| self.sources());
        let sources = if forced { Arc::new(sources.iter().cloned().map(ModelSource::bypassing_cache).collect::<Vec<_>>()) } else { sources };
        let revision = self.catalog_revision();
        let ask = {
            let mut listed = self.listed_revision.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let moved = listed.is_some_and(|listed| listed != revision);
            *listed = Some(revision);
            if moved { Ask::All } else { ask }
        };
        let litellm = async {
            if let Some(source) = &self.litellm {
                source.load(false).await;
            }
        };
        let (outcome, _, ()) = futures::future::join3(self.catalog.refresh_whole(&sources, ask), self.metadata.load(false), litellm).await;
        self.publish_listing();
        outcome
    }
}

/// `norm(value)` of `model-select.mjs`: lower-cased, reduced to ASCII letters and digits.
fn norm(value: &str) -> String {
    value.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

/// `providerRows(rows, provider)` over provider ids: the ids that equal `wanted` once normalized,
/// else the ids that contain it; every id when `wanted` is empty.
fn matching_providers<'a>(ids: &[&'a str], wanted: &str) -> Vec<&'a str> {
    if wanted.is_empty() {
        return ids.to_vec();
    }
    let wanted = norm(wanted);
    let exact: Vec<&str> = ids.iter().copied().filter(|id| norm(id) == wanted).collect();
    if !exact.is_empty() {
        return exact;
    }
    ids.iter().copied().filter(|id| norm(id).contains(&wanted)).collect()
}

#[cfg(test)]
mod matching_tests {
    use super::matching_providers;

    #[test]
    fn a_name_picks_the_exact_provider_else_the_ones_containing_it() {
        let ids = ["openai", "openai-oauth", "anthropic"];
        assert_eq!(matching_providers(&ids, "OpenAI"), ["openai"]);
        assert_eq!(matching_providers(&ids, "oauth"), ["openai-oauth"]);
        assert_eq!(matching_providers(&ids, "zzz"), Vec::<&str>::new());
        assert_eq!(matching_providers(&ids, ""), ids);
    }
}
