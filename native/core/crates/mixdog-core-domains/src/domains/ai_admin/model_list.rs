//! `model/list` over the resident [`CatalogService`]: the catalog snapshot's rows, flattened at every read (nothing
//! is cached here; the snapshot holds each provider's last-listing status). Hidden models leave the picker, the rest
//! are hydrated with the user's saved settings and sorted route-provider-first. A partial answer says so on every
//! row (`catalogPartial`, `catalogMissing`, `catalogRetryAt`); a quick read of a complete catalog is marked
//! `catalogComplete`. A forced read asks every provider again first.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use futures::FutureExt as _;
use futures::future::{BoxFuture, Shared};

use async_trait::async_trait;
use mixdog_ai::catalog::{CatalogService, CatalogSnapshot, ProviderReadiness};
use mixdog_ai::registry::effective::EffectiveProviders;
use mixdog_ai::registry::providers::NO_ENABLED_PROVIDERS;
use mixdog_ai::service::admin_models::{
    CatalogRowFacts, hydrate_provider_model_row, is_selectable_llm_model, model_proxy_client_mode, provider_available, sort_provider_models, with_catalog_state,
};
use mixdog_ai::service::admin_route::Obj;
use mixdog_ai::service::effort_configuration::UnsupportedEfforts;
use mixdog_ai::service::model_listing::listing_value;
use mixdog_app_protocol::v2::params::ModelListParams;
use mixdog_core_api::call::{CoreRequest, Reply};
use mixdog_core_api::error::CoreError;
use mixdog_core_api::ids::{ConnectionId, Method};
use mixdog_core_api::service::{Admit, DomainService};
use serde_json::{Map, Value, json};

use mixdog_core_config::config::Config;

const LIST: &str = "model/list";

pub struct ModelListService {
    pub catalog: Arc<CatalogService>,
    pub config: Config,
    /// The provider of the live route (`route().provider`): its models list first.
    pub primary_provider: Arc<dyn Fn() -> String + Send + Sync>,
    /// The models that rejected a mid-conversation effort update in this process.
    pub unsupported: Arc<UnsupportedEfforts>,
    /// The providers of the loaded config and the registry that serves them. `None` reads the
    /// catalog as it is (a host without a provider registry).
    pub host: Option<ListHost>,
}

/// What a read prepares before it lists (`prepare` of `provider-models/catalog-load.mjs`): the
/// providers of the loaded config, initialized in the registry, which hands the catalog its sources.
#[derive(Clone)]
pub struct ListHost {
    pub readiness: Arc<ProviderReadiness>,
    pub effective: Arc<EffectiveProviders>,
    /// The config whose canonical agent section the providers are merged onto.
    pub config: Config,
    /// `getRoute()`: the live Main route.
    pub route: Arc<dyn Fn() -> Obj + Send + Sync>,
    /// `config.providers` as the last load saw it (what the sync readers show).
    last: Arc<Mutex<serde_json::Map<String, Value>>>,
    /// The cache state; one lock, so an adoption cannot interleave with an invalidation.
    cache: Arc<Mutex<CacheState>>,
    /// Tests: one permit per caller that joined the load in flight, so a test waits for the reader instead of yielding.
    #[cfg(test)]
    pub(super) joined: Arc<tokio::sync::Semaphore>,
    /// Tests: runs inside `claim` between its ownership check and its sequence choice.
    #[cfg(test)]
    pub(super) claim_hook: Arc<Mutex<Option<Arc<dyn Fn(&ListHost) + Send + Sync>>>>,
}

#[derive(Clone)]
enum LoadOutcome {
    Ready { with_secrets: bool },
    NoListings,
}

type Load = Shared<BoxFuture<'static, Result<LoadOutcome, String>>>;

struct CatalogRead {
    models: Vec<Value>,
    /// Providers whose listing answered, including successful zero-model listings.
    complete_providers: Vec<String>,
    /// Providers whose latest listing answered with a reason their rows are not its whole answer, from the same snapshot as
    /// the rows: the reason's `{ message, errorKind }` when the user can act on it, else `null` (a cause that passes, asked
    /// again on the catalog's schedule). A provider in neither list has not answered yet.
    /// `None` when this read did not ask the providers: it states no failures, and the reason a provider's setup
    /// carries stands.
    failed_providers: Option<Map<String, Value>>,
}

impl CatalogRead {
    fn empty() -> Self {
        Self { models: Vec::new(), complete_providers: Vec::new(), failed_providers: None }
    }
}

struct Flight {
    id: u64,
    load: Load,
}

/// What `providerModelCaches` holds of a load.
struct CacheState {
    /// `caches.providerModelsPromise`: the load in flight, if any.
    flight: Option<Flight>,
    flights: u64,
    /// A full load completed (`caches.providerModelsCache.models` is set).
    loaded: bool,
    /// `caches.providerModelsLoadSeq`: a load that began under an older one is not adopted.
    seq: u64,
    /// The registry's catalog revision the cache was built under (`observedCatalogRevision`).
    observed: u64,
}

impl CacheState {
    /// `Object.assign(providerModelCaches, emptyModelCaches()); providerModelsLoadSeq += 1`.
    fn invalidate(&mut self) {
        self.reset();
        self.flight = None;
    }

    /// The cache goes and loads in flight are superseded, but the load in flight stays the one everyone joins: a load
    /// registers the providers it lists, which moves the revision under its own feet, and it must not stop being shared
    /// for that (Node drops the promise there, so a second reader starts a second load).
    fn reset(&mut self) {
        self.seq += 1;
        self.loaded = false;
    }

    /// `syncCatalogRevision`: the cache goes when the registry's catalog moved on.
    fn sync(&mut self, revision: u64) {
        if std::mem::replace(&mut self.observed, revision) != revision {
            self.reset();
        }
    }
}

/// `adoptProviderModelCache` caches a complete or partial answer only: a load where every provider failed stays
/// uncached and retryable.
fn answered(snapshot: &CatalogSnapshot) -> bool {
    snapshot.complete() || snapshot.partial()
}

/// The loaded config's agent section and its providers.
pub struct Loaded {
    pub agent: Obj,
    pub providers: serde_json::Map<String, Value>,
}

impl ListHost {
    pub fn new(
        readiness: Arc<ProviderReadiness>,
        effective: Arc<EffectiveProviders>,
        config: Config,
        route: Arc<dyn Fn() -> Obj + Send + Sync>,
        initial: serde_json::Map<String, Value>,
    ) -> Self {
        let cache = Arc::new(Mutex::new(CacheState { flight: None, flights: 0, loaded: false, seq: 0, observed: readiness.catalog_revision() }));
        // The catalog's fetching lookups pin only while this sequence stands (`snapshotIsCurrent`); read with the
        // revision synced, as `lookupModelMeta` reads it. Weak: the readiness owns the catalog that holds this.
        let (shared, owner) = (cache.clone(), Arc::downgrade(&readiness));
        readiness.bind_load_seq(move || {
            let mut cache = shared.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(readiness) = owner.upgrade() {
                cache.sync(readiness.catalog_revision());
            }
            cache.seq
        });
        Self {
            readiness,
            effective,
            config,
            route,
            last: Arc::new(Mutex::new(initial)),
            cache,
            #[cfg(test)]
            joined: Arc::new(tokio::sync::Semaphore::new(0)),
            #[cfg(test)]
            claim_hook: Arc::default(),
        }
    }

    /// Tests: the invalidation a concurrent caller makes, if it can take the cache lock now. `false`: the lock is held.
    #[cfg(test)]
    pub(super) fn invalidate_unless_locked(&self) -> bool {
        use std::sync::TryLockError;
        match self.cache.try_lock() {
            Ok(mut cache) => cache.invalidate(),
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner().invalidate(),
            Err(TryLockError::WouldBlock) => return false,
        }
        true
    }

    fn cache(&self) -> std::sync::MutexGuard<'_, CacheState> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The provider-models cache is dropped and loads in flight are superseded.
    pub(super) fn invalidate(&self) {
        self.cache().invalidate();
    }

    /// `Array.isArray(caches.providerModelsCache.models)` after `syncCatalogRevision()`.
    fn loaded_now(&self) -> bool {
        let mut cache = self.cache();
        cache.sync(self.readiness.catalog_revision());
        cache.loaded
    }

    /// The sequence a load starts under, the revision synced first.
    pub(super) fn begin(&self) -> u64 {
        let mut cache = self.cache();
        cache.sync(self.readiness.catalog_revision());
        cache.seq
    }

    /// What a load takes after its preparation, under one hold of the cache lock: whether the cache is loaded, and
    /// the sequence to adopt under (the current one while the load still owns its sequence, else `started`, which
    /// `adopt` refuses).
    pub(super) fn claim(&self, started: u64) -> (bool, u64) {
        let mut cache = self.cache();
        let owns = cache.seq == started;
        #[cfg(test)]
        {
            let hook = self.claim_hook.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if let Some(hook) = hook {
                hook(self);
            }
        }
        cache.sync(self.readiness.catalog_revision());
        (cache.loaded, if owns { cache.seq } else { started })
    }

    /// `snapshotIsCurrent(revision, seq)`: the revision synced, no invalidation since the load took `seq`.
    pub(super) fn current(&self, seq: u64) -> bool {
        let mut cache = self.cache();
        cache.sync(self.readiness.catalog_revision());
        cache.seq == seq
    }

    /// `adoptProviderModelCache`: the revision is synced before the sequence is checked
    /// (`provider-models.mjs`), so a revision change during the load supersedes it; a load that is
    /// still current fills the cache, all under the one lock an invalidation takes.
    pub(super) fn adopt(&self, seq: u64) {
        let mut cache = self.cache();
        cache.sync(self.readiness.catalog_revision());
        if cache.seq == seq {
            cache.loaded = true;
        }
    }

    /// The providers of the last load, in configuration order.
    pub fn last_providers(&self) -> Vec<(String, Value)> {
        self.last.lock().unwrap_or_else(PoisonError::into_inner).iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    /// Waits for the load in flight, if any; nothing when none runs.
    pub async fn settle_warm(&self) {
        let running = self.cache().flight.as_ref().map(|flight| flight.load.clone());
        if let Some(load) = running {
            // A failed load reported itself to its readers (and the log); there is nothing to add here.
            let _ = load.await;
        }
    }

    /// `caches.providerModelsPromise` is set.
    pub fn load_in_flight(&self) -> bool {
        self.cache().flight.is_some()
    }

    /// The load in flight, or a new one that every warm and reader joins. With `load_secrets` the load prepares the
    /// secrets first, and only such a load is adopted as the cache. With `swallow` a failed warm load is logged and
    /// has no authoritative rows. The load's sequence is taken here, before anything it prepares.
    fn shared_load(&self, catalog: &Arc<CatalogService>, load_secrets: bool, swallow: bool) -> Load {
        let mut cache = self.cache();
        if let Some(flight) = &cache.flight {
            #[cfg(test)]
            self.joined.add_permits(1);
            return flight.load.clone();
        }
        cache.sync(self.readiness.catalog_revision());
        let started = cache.seq;
        cache.flights += 1;
        let id = cache.flights;
        let (host, catalog) = (self.clone(), catalog.clone());
        let handle = mixdog_rt::spawn("model-list-load", mixdog_rt::TaskClass::Work, async move {
            let outcome = host.run_load(&catalog, load_secrets, started).await;
            // `.finally(() => if (caches.providerModelsPromise === promise) = null)`
            let mut cache = host.cache();
            if cache.flight.as_ref().is_some_and(|flight| flight.id == id) {
                cache.flight = None;
            }
            outcome
        });
        let load: Load = async move {
            match handle.await {
                Ok(Err(error)) if swallow => {
                    tracing::warn!(%error, "[provider-models] the warm load failed");
                    Ok(LoadOutcome::NoListings)
                }
                Ok(outcome) => outcome,
                Err(error) => Err(error.to_string()),
            }
        }
        .boxed()
        .shared();
        cache.flight = Some(Flight { id, load: load.clone() });
        load
    }

    /// One load: the providers prepared, then the listings that are due, adopted when the load carries secrets. Over a loaded
    /// cache the providers whose retry time has passed are asked again without the load waiting for them.
    /// `started` is the sequence the load began under; one an invalidation superseded keeps it and `adopt` refuses it.
    async fn run_load(&self, catalog: &CatalogService, load_secrets: bool, started: u64) -> Result<LoadOutcome, String> {
        if !self.prepare(load_secrets, true).await? {
            return Ok(LoadOutcome::NoListings);
        }
        let (loaded, seq) = self.claim(started);
        list_due(catalog, loaded, || self.current(seq)).await;
        if load_secrets && answered(&catalog.snapshot()) {
            self.adopt(seq);
        }
        Ok(LoadOutcome::Ready { with_secrets: load_secrets })
    }
    /// `loadConfig()`: the canonical agent section with the providers merged onto it.
    pub async fn loaded(&self) -> Result<Loaded, String> {
        let agent = self.config.loaded_agent().await.map_err(|error| error.to_string())?;
        let providers = self.effective.load(&agent, true).await?;
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = providers.clone();
        Ok(Loaded { agent, providers })
    }

    /// `ensureProvidersReady(config.providers)`: the providers of the loaded config, initialized in
    /// the registry; every failure is the caller's, `NO_ENABLED_PROVIDERS` included.
    pub async fn ensure_ready(&self) -> Result<Loaded, String> {
        let loaded = self.loaded().await?;
        self.readiness.ensure_providers_ready(Some(loaded.providers.clone())).await.map_err(|error| error.message)?;
        Ok(loaded)
    }

    /// A load with secrets reads the full config first; one without prepares the providers of the runtime's config as
    /// it is now and reads no secret. `false`: no provider is enabled, so a fresh install has nothing to load. A
    /// non-forced load (`join`) then waits for the startup catalog refresh of the current epoch, so it never snapshots
    /// a catalog that refresh then drops.
    async fn prepare(&self, load_secrets: bool, join: bool) -> Result<bool, String> {
        let providers = if load_secrets { Some(self.loaded().await?.providers) } else { None };
        // A forced load in the client mode reads the PC's providers afresh first (`loadModelProxyProviderConfig({ force: true })`).
        let ready = match if join { Ok(()) } else { self.readiness.reread_remote().await } {
            Ok(()) => self.readiness.ensure_providers_ready(providers).await,
            Err(error) => Err(error),
        };
        match ready {
            Ok(()) => {}
            Err(error) if error.code == Some(NO_ENABLED_PROVIDERS) => return Ok(false),
            Err(error) => return Err(error.message),
        }
        if join {
            self.readiness.join_startup_refresh().await;
        }
        Ok(true)
    }
}

impl ModelListService {
    /// The catalog before the first read: a snapshot nothing was listed into (the compiled-in
    /// generation) is listed now, as Node's first full read loads every provider.
    pub async fn ready(&self, force: bool, provider: Option<&str>) {
        // The revision is synced before the load begins, so a registration that moved it does not supersede this load.
        let loaded = self.cache_loaded();
        let seq = self.host.as_ref().map(ListHost::begin);
        if force {
            // `forceRefresh && provider` (`catalog-load.mjs` `prepare`): only the providers the
            // name matches are asked again.
            match provider.filter(|p| !p.is_empty()) {
                Some(provider) => self.catalog.refresh_matching(provider).await,
                None => self.catalog.refresh().await,
            };
            if self.current(seq) {
                remember_loaded_rows(&self.catalog);
            }
            self.adopt(seq);
            return;
        }
        list_due(&self.catalog, loaded, || self.current(seq)).await;
        self.adopt(seq);
    }

    /// Whether a load begun under `seq` is still current. A host without a provider registry has no cache sequence
    /// to outlive.
    fn current(&self, seq: Option<u64>) -> bool {
        match (&self.host, seq) {
            (Some(host), Some(seq)) => host.current(seq),
            _ => true,
        }
    }

    /// The authoritative load ran. A refresh with no source publishes a new generation too, so the snapshot cannot
    /// say whether the providers were ever asked. A load where every listed provider failed stays uncached and
    /// retryable: only a complete or partial answer is adopted.
    fn adopt(&self, seq: Option<u64>) {
        if !answered(&self.catalog.snapshot()) {
            return;
        }
        if let (Some(host), Some(seq)) = (&self.host, seq) {
            host.adopt(seq);
        }
    }

    /// `Array.isArray(caches.providerModelsCache.models)` after `syncCatalogRevision()`. A host without a
    /// provider registry has no cache of its own: the catalog is loaded once something was listed into it.
    pub fn cache_loaded(&self) -> bool {
        match &self.host {
            Some(host) => host.loaded_now(),
            None => {
                let snapshot = self.catalog.snapshot();
                snapshot.generation != 0 || !snapshot.status.is_empty()
            }
        }
    }

    /// `invalidateProviderCaches()`: the shared catalog starts a new epoch and the cache above it is dropped.
    pub fn invalidate(&self) {
        self.catalog.invalidate_accounts();
        self.catalog.forget_route_meta();
        if let Some(host) = &self.host {
            host.invalidate();
        }
    }

    /// `collectProviderModels({ force, quick })`.
    pub async fn rows(&self, force: bool, quick: bool) -> Result<Vec<Value>, String> {
        self.rows_for(force, quick, None).await
    }

    /// The providers of the loaded config, read again (`ensureFullConfig()` and the keychain
    /// prewarm of the web-search load); a no-op without a host.
    pub async fn refresh_providers(&self) -> Result<(), String> {
        match &self.host {
            Some(host) => host.loaded().await.map(|_| ()),
            None => Ok(()),
        }
    }

    /// `ensureProvidersReady(config.providers)` as the web-search load runs it, which does not
    /// catch (`web-search-catalog.mjs`, `loadWebSearchProviderModelsFresh`); a no-op without a host.
    pub async fn ensure_ready(&self) -> Result<(), String> {
        match &self.host {
            Some(host) => host.ensure_ready().await.map(|_| ()),
            None => Ok(()),
        }
    }

    /// `collectProviderModels({ force, quick, provider })`: `provider` scopes a forced refresh. `Err`
    /// is a provider load that failed, which Node's `collectProviderModels` rejects with.
    pub async fn rows_for(&self, force: bool, quick: bool, provider: Option<&str>) -> Result<Vec<Value>, String> {
        Ok(self.read_catalog(force, quick, provider).await?.models)
    }

    async fn read_catalog(&self, force: bool, quick: bool, provider: Option<&str>) -> Result<CatalogRead, String> {
        let authoritative_read = match &self.host {
            Some(host) if !force => {
                let snapshot = self.catalog.snapshot();
                if quick && !self.cache_loaded() {
                    // A quick read before any load answers from the profile and seeds the full load in the background
                    // (`warmProviderModelCache({ loadSecrets: true })`, joining a load already in flight).
                    self.warm_cache(true);
                    let Loaded { agent, providers } = host.loaded().await?;
                    return Ok(CatalogRead {
                        models: self.quick_rows(&snapshot, &providers, &agent, &(host.route)()),
                        complete_providers: Vec::new(),
                        failed_providers: None,
                    });
                }
                if quick {
                    ask_in_background(&self.catalog);
                    true
                } else {
                    // The one load in flight is joined, never raced (`startSharedLoad`); a read that finds none starts it.
                    match host.shared_load(&self.catalog, true, false).await? {
                        LoadOutcome::Ready { with_secrets } => with_secrets,
                        LoadOutcome::NoListings => return Ok(CatalogRead::empty()),
                    }
                }
            }
            Some(host) => {
                if !host.prepare(true, false).await? {
                    return Ok(CatalogRead::empty());
                }
                self.ready(force, provider).await;
                true
            }
            None => {
                if !force && quick && self.cache_loaded() {
                    ask_in_background(&self.catalog);
                } else {
                    self.ready(force, provider).await;
                }
                true
            }
        };
        Ok(self.read_rows(authoritative_read, quick, force))
    }

    fn read_rows(&self, authoritative_read: bool, quick: bool, force: bool) -> CatalogRead {
        let snapshot = self.catalog.snapshot();
        let config = self.config.agent();
        let developer = config.get("developer").cloned().unwrap_or(Value::Null);
        let client_mode = model_proxy_client_mode(&|name| std::env::var(name).ok());
        let _pass = self.catalog.pass();
        let cache_rows: Vec<Value> =
            collect_picker_rows(&self.catalog, &snapshot, |name| provider_available(name, client_mode, &developer)).into_iter().map(Value::Object).collect();
        let mut rows = self.hydrate_cache_rows(&snapshot, &cache_rows, &config, &developer, client_mode, true);
        let (complete_providers, failed_providers) = if authoritative_read {
            (
                snapshot
                    .status
                    .iter()
                    .filter(|(_, status)| matches!(status, mixdog_ai::catalog::ProviderStatus::Ok))
                    .map(|(id, _)| id.as_str().to_owned())
                    .collect(),
                Some(
                    snapshot
                        .status
                        .iter()
                        .filter_map(|(id, status)| {
                            status.reason().filter(|reason| reason.answered).map(|reason| (id.as_str().to_owned(), reason.view().unwrap_or(Value::Null)))
                        })
                        .collect(),
                ),
            )
        } else {
            (Vec::new(), None)
        };
        if snapshot.partial() {
            let missing: Vec<String> = snapshot.missing().iter().map(|id| id.as_str().to_owned()).collect();
            let retry_at = snapshot.retry_at().map_or(f64::NAN, |at| at as f64);
            rows = with_catalog_state(rows, Some((&missing, retry_at)));
        }
        // A quick answer from the loaded catalog already is the full catalog unless a provider revalidates against a
        // live client version; omitting `catalogComplete` ensures the caller follows up with the full read.
        if quick && !force && snapshot.complete() && !self.has_live_version_source() {
            for row in &mut rows {
                if let Some(row) = row.as_object_mut() {
                    row.insert("catalogComplete".into(), Value::Bool(true));
                }
            }
        }
        CatalogRead { models: rows, complete_providers, failed_providers }
    }

    fn has_live_version_source(&self) -> bool {
        self.catalog.sources().iter().any(mixdog_ai::catalog::ProviderCatalog::revalidates_on_open)
    }

    /// `warmProviderModelCache({ loadSecrets })`: the load in the background. Nothing starts when the cache is loaded
    /// or a load is in flight (Node's `models` / `promise` guard); a load without secrets runs but is never adopted.
    pub fn warm_cache(&self, load_secrets: bool) {
        let Some(host) = &self.host else { return };
        if self.cache_loaded() || host.load_in_flight() {
            return;
        }
        drop(host.shared_load(&self.catalog, load_secrets, true));
    }

    /// Waits for the load in flight, if any.
    pub async fn settle_warm(&self) {
        if let Some(host) = &self.host {
            host.settle_warm().await;
        }
    }

    /// `Array.isArray(caches.providerModelsCache.models) || caches.providerModelsPromise`: nothing left for a warm to do.
    pub fn warm_needed(&self) -> bool {
        self.host.as_ref().is_some_and(|host| !self.cache_loaded() && !host.load_in_flight())
    }
    /// The catalog flattened into deduplicated cache rows; a hidden custom model leaves the picker.
    pub fn cache_rows(&self, snapshot: &CatalogSnapshot) -> Vec<Value> {
        collect_picker_rows(&self.catalog, snapshot, |_| true).into_iter().map(Value::Object).collect()
    }

    /// `providerModelsFromCacheRows`: availability applied at read time, then hydrated and sorted.
    pub fn from_cache_rows(&self, snapshot: &CatalogSnapshot, rows: &[Value]) -> Vec<Value> {
        self.cache_rows_with_options(snapshot, rows, true)
    }

    /// Web-search catalog hydration: ignores Main's `modelSettings` effort so each row's
    /// `resolvedEffort` matches what a pinned Web Search route with no effort sends.
    pub fn from_web_search_cache_rows(&self, snapshot: &CatalogSnapshot, rows: &[Value]) -> Vec<Value> {
        self.cache_rows_with_options(snapshot, rows, false)
    }

    fn cache_rows_with_options(&self, snapshot: &CatalogSnapshot, rows: &[Value], include_saved_effort: bool) -> Vec<Value> {
        let config = self.config.agent();
        let developer = config.get("developer").cloned().unwrap_or(Value::Null);
        let client_mode = model_proxy_client_mode(&|name| std::env::var(name).ok());
        let _pass = self.catalog.pass();
        self.hydrate_cache_rows(snapshot, rows, &config, &developer, client_mode, include_saved_effort)
    }

    fn hydrate_cache_rows(
        &self,
        snapshot: &CatalogSnapshot,
        rows: &[Value],
        config: &Obj,
        developer: &Value,
        client_mode: bool,
        include_saved_effort: bool,
    ) -> Vec<Value> {
        let facts = CatalogRowFacts::new(&self.catalog, snapshot, &self.unsupported, config);
        let mut rows: Vec<Value> = rows
            .iter()
            .filter(|row| provider_available(row.get("provider").and_then(Value::as_str).unwrap_or_default(), client_mode, developer))
            .map(|row| {
                if include_saved_effort {
                    hydrate_provider_model_row(config, row, &facts)
                } else {
                    mixdog_ai::service::admin_models::hydrate_web_search_model_row(config, row, &facts)
                }
            })
            .collect();
        sort_provider_models(&mut rows, &(self.primary_provider)());
        rows
    }
}

/// The picker rows of a snapshot (`rowsForEntry` over every entry, deduplicated by provider and id):
/// empty ids and non-selectable models are left out; hidden models leave the picker while still
/// reserving their id against later duplicates and still resolving on demand in the route memo.
fn collect_picker_rows(catalog: &CatalogService, snapshot: &CatalogSnapshot, mut allow_provider: impl FnMut(&str) -> bool) -> Vec<Obj> {
    let mut seen: HashSet<(&str, &str)> = HashSet::new();
    let mut rows = Vec::new();
    let _pass = catalog.pass();
    for (provider, records) in &snapshot.models {
        let name = provider.as_str();
        if !allow_provider(name) {
            continue;
        }
        for record in records {
            if record.id.is_empty() || seen.contains(&(name, record.id.as_str())) {
                continue;
            }
            let listing = listing_value(record);
            if !is_selectable_llm_model(&listing) {
                continue;
            }
            seen.insert((name, record.id.as_str()));
            if record.hidden {
                continue;
            }
            rows.push(catalog.cache_row_of(name, record, &listing));
        }
    }
    rows
}
/// The listings a load asks for: every due provider on an unloaded cache, else a revalidation on open; and behind either,
/// what [`ask_in_background`] asks. The load's rows go to the route memo while `current` holds (`catalog-load.mjs`
/// `remember`).
async fn list_due(catalog: &CatalogService, loaded: bool, current: impl FnOnce() -> bool) {
    if !loaded {
        catalog.refresh_due().await;
    }
    ask_in_background(catalog);
    let listed = !loaded || catalog.catalog().revalidate_on_open(&catalog.sources()).await;
    if listed && current() {
        remember_loaded_rows(catalog);
    }
}

/// What a read of a listed catalog asks without waiting for it: the overdue providers and the aged ones.
fn ask_in_background(catalog: &CatalogService) {
    ask_overdue_non_codex(catalog);
    drop(catalog.revalidate_aged());
}

/// Claims overdue non-Codex providers for background refresh; Codex is revalidated on picker open through
/// [`mixdog_ai::catalog::ProviderCatalog::revalidate_on_open`] so it never races with or doubles its live lookup.
fn ask_overdue_non_codex(catalog: &CatalogService) {
    let sources: Vec<_> = catalog.sources().iter().filter(|source| !mixdog_ai::catalog::ProviderCatalog::revalidates_on_open(source)).cloned().collect();
    let claimed = catalog.catalog().claim_overdue(&sources);
    if claimed.is_empty() {
        return;
    }
    let store = catalog.catalog();
    drop(mixdog_rt::spawn("catalog.overdue-refresh", mixdog_rt::TaskClass::Work, async move { store.refresh_claimed(&claimed).await }));
}

/// `if (meta.snapshotIsCurrent(revision, seq)) meta.remember(row.provider, row.id, row)` over the load's rows; the
/// caller says the load is still current. The snapshot itself backs the route memo lazily so unqueried rows stay
/// unexpanded while hidden custom models still resolve on demand for routes already on them.
fn remember_loaded_rows(catalog: &CatalogService) {
    catalog.remember_loaded_snapshot(catalog.snapshot());
}

fn invalid(expected: &str) -> CoreError {
    CoreError::InvalidParams { path: "params".into(), expected: expected.into() }
}

#[async_trait]
impl DomainService for ModelListService {
    fn methods(&self) -> &'static [&'static str] {
        &[LIST]
    }

    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        let params: ModelListParams = serde_json::from_value(req.params).map_err(|e| invalid(&e.to_string()))?;
        // `refresh` is the setup tool's name for `force`.
        let force = params.force == Some(true) || params.refresh == Some(true);
        let read = self.read_catalog(force, params.quick == Some(true), None).await.map_err(|message| CoreError::DomainError {
            domain: "providers".into(),
            code: None,
            message: Some(message.into()),
            detail: None,
        })?;
        let value = if params.with_catalog_state == Some(true) {
            json!({ "models": read.models, "completeProviders": read.complete_providers, "failedProviders": read.failed_providers })
        } else {
            Value::Array(read.models)
        };
        Ok(Reply::Value(value))
    }

    fn notify(&self, _: Method, _: Value, _: ConnectionId) -> Admit {
        Admit::Accepted
    }
}
