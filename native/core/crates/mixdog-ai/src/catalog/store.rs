use std::collections::BTreeMap;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use arc_swap::ArcSwap;
use futures::FutureExt;
use futures::future::BoxFuture;
use futures::future::Shared;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_protocol::ProviderId;
use serde::Deserialize;
use serde::Serialize;

use mixdog_core_api::domain::provider::RosterRest;

use super::failures::ListingReason;
use super::record::ModelRecord;
use super::sources::ModelSource;

/// One provider's immutable catalog rows, shared across snapshot generations so updating another
/// provider or listing status does not clone this provider's records.
#[derive(Clone, PartialEq, Default)]
pub struct ProviderModels(Arc<Vec<ModelRecord>>);

impl ProviderModels {
    pub fn as_slice(&self) -> &[ModelRecord] {
        self.0.as_slice()
    }

    pub(crate) fn shares_records(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for ProviderModels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::ops::Deref for ProviderModels {
    type Target = Vec<ModelRecord>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for ProviderModels {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}

impl<'a> IntoIterator for &'a ProviderModels {
    type Item = &'a ModelRecord;
    type IntoIter = std::slice::Iter<'a, ModelRecord>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl From<Vec<ModelRecord>> for ProviderModels {
    fn from(rows: Vec<ModelRecord>) -> Self {
        Self(Arc::new(rows))
    }
}

impl Serialize for ProviderModels {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.as_slice().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ProviderModels {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::<ModelRecord>::deserialize(deserializer).map(Self::from)
    }
}

/// Structural-sharing map of provider rosters: cloning shares the map in `O(1)`, and mutating one
/// provider copies only the outer map shell while sharing every unchanged provider's [`ProviderModels`].
#[derive(Clone, PartialEq, Default)]
pub struct CatalogModels(Arc<BTreeMap<ProviderId, ProviderModels>>);

impl CatalogModels {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, provider: ProviderId, rows: Vec<ModelRecord>) -> Option<ProviderModels> {
        Arc::make_mut(&mut self.0).insert(provider, ProviderModels::from(rows))
    }

    pub(super) fn insert_shared(&mut self, provider: ProviderId, rows: ProviderModels) -> Option<ProviderModels> {
        Arc::make_mut(&mut self.0).insert(provider, rows)
    }

    pub fn entry(&mut self, provider: ProviderId) -> std::collections::btree_map::Entry<'_, ProviderId, ProviderModels> {
        Arc::make_mut(&mut self.0).entry(provider)
    }

    pub fn retain(&mut self, f: impl FnMut(&ProviderId, &mut ProviderModels) -> bool) {
        Arc::make_mut(&mut self.0).retain(f);
    }

    pub fn remove(&mut self, provider: &ProviderId) -> Option<ProviderModels> {
        Arc::make_mut(&mut self.0).remove(provider)
    }

    pub fn clear(&mut self) {
        if !self.0.is_empty() {
            self.0 = Arc::new(BTreeMap::new());
        }
    }

    pub(crate) fn shares_map(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for CatalogModels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::ops::Deref for CatalogModels {
    type Target = BTreeMap<ProviderId, ProviderModels>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<'a> IntoIterator for &'a CatalogModels {
    type Item = (&'a ProviderId, &'a ProviderModels);
    type IntoIter = std::collections::btree_map::Iter<'a, ProviderId, ProviderModels>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl From<BTreeMap<ProviderId, Vec<ModelRecord>>> for CatalogModels {
    fn from(models: BTreeMap<ProviderId, Vec<ModelRecord>>) -> Self {
        Self(Arc::new(models.into_iter().map(|(provider, rows)| (provider, ProviderModels::from(rows))).collect()))
    }
}

impl Serialize for CatalogModels {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (*self.0).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CatalogModels {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        BTreeMap::<ProviderId, ProviderModels>::deserialize(deserializer).map(|models| Self(Arc::new(models)))
    }
}

/// The catalog at one generation; also the content of `catalogs/snapshot.json`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CatalogSnapshot {
    /// 0 is the compiled-in catalog; each completed refresh adds one.
    pub generation: u64,
    pub models: CatalogModels,
    /// How the last listing of each provider went. A provider never listed
    /// has no entry.
    #[serde(default)]
    pub status: BTreeMap<ProviderId, ProviderStatus>,
}

/// The outcome of a provider's latest listing, with the provider's rows in [`CatalogSnapshot::models`]: whether they are
/// its whole answer, and why not (`catalogMissing` / `catalogRetryAt` in the picker contract).
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(from = "StoredStatus", into = "StoredStatus")]
pub enum ProviderStatus {
    /// The rows are the provider's whole answer.
    Ok,
    /// The listing gave no rows; the provider's previous models are kept. `reason` is what the latest listing that answered
    /// stated, else that none has answered yet. Asked again by a non-forced refresh once `retry_at` (epoch ms) has passed.
    Missing { retry_at: u64, reason: ListingReason },
    /// The rows shown are not the provider's whole answer (a kept roster, a stand-in, a partial roster); `reason` is why, when
    /// the listing stated a cause. Asked again like a missing one once `retry_at` has passed.
    Stale { retry_at: u64, reason: Option<ListingReason> },
}

/// [`ProviderStatus`] as `catalogs/snapshot.json` holds it, readable in both directions across v1.5.0: that build keeps a
/// status's cause as `message` alone and requires it, so it is written beside `reason` and read where `reason` is absent.
#[derive(Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
enum StoredStatus {
    Ok,
    #[serde(rename_all = "camelCase")]
    Missing {
        retry_at: u64,
        #[serde(default)]
        reason: Option<ListingReason>,
        #[serde(default)]
        message: String,
    },
    #[serde(rename_all = "camelCase")]
    Stale {
        retry_at: u64,
        #[serde(default)]
        reason: Option<ListingReason>,
        #[serde(default)]
        message: String,
    },
}

impl From<StoredStatus> for ProviderStatus {
    fn from(stored: StoredStatus) -> Self {
        match stored {
            StoredStatus::Ok => Self::Ok,
            StoredStatus::Missing { retry_at, reason, message } => {
                Self::Missing { retry_at, reason: reason.unwrap_or_else(|| ListingReason::of_v150(message)) }
            }
            // v1.5.0 wrote every stale status a message, a cause or not: only a `reason` states one.
            StoredStatus::Stale { retry_at, reason, .. } => Self::Stale { retry_at, reason },
        }
    }
}

impl From<ProviderStatus> for StoredStatus {
    fn from(status: ProviderStatus) -> Self {
        let message = status.reason().map(|reason| reason.message.clone()).unwrap_or_default();
        match status {
            ProviderStatus::Ok => Self::Ok,
            ProviderStatus::Missing { retry_at, reason } => Self::Missing { retry_at, reason: Some(reason), message },
            ProviderStatus::Stale { retry_at, reason } => Self::Stale { retry_at, reason, message },
        }
    }
}

impl ProviderStatus {
    /// Why the rows are not the provider's whole answer, when a cause is known.
    pub fn reason(&self) -> Option<&ListingReason> {
        match self {
            Self::Ok => None,
            Self::Missing { reason, .. } => Some(reason),
            Self::Stale { reason, .. } => reason.as_ref(),
        }
    }
}

impl CatalogSnapshot {
    /// Why `provider`'s rows are not its whole answer, when a cause is known.
    pub fn reason(&self, provider: &ProviderId) -> Option<&ListingReason> {
        self.status.get(provider)?.reason()
    }

    /// `catalogComplete`: every listed provider answered.
    pub fn complete(&self) -> bool {
        self.status.values().all(|s| *s == ProviderStatus::Ok)
    }

    /// `catalogMissing`: the providers whose last listing failed.
    pub fn missing(&self) -> Vec<&ProviderId> {
        self.status.iter().filter(|(_, s)| matches!(s, ProviderStatus::Missing { .. } | ProviderStatus::Stale { .. })).map(|(id, _)| id).collect()
    }

    /// `catalogPartial`: some providers answered and some did not.
    pub fn partial(&self) -> bool {
        !self.complete() && self.status.values().any(|s| !matches!(s, ProviderStatus::Missing { .. }))
    }

    /// `catalogRetryAt`: when the first missing provider may be asked again;
    /// only a partial answer has one.
    pub fn retry_at(&self) -> Option<u64> {
        if !self.partial() {
            return None;
        }
        self.status
            .values()
            .filter_map(|s| match s {
                ProviderStatus::Missing { retry_at, .. } | ProviderStatus::Stale { retry_at, .. } => Some(*retry_at),
                ProviderStatus::Ok => None,
            })
            .min()
    }

    pub fn models_of(&self, provider: &ProviderId) -> &[ModelRecord] {
        self.models.get(provider).map_or(&[], ProviderModels::as_slice)
    }

    pub fn to_json(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(self)
    }

    /// A cache that does not parse is dropped, never migrated: the catalog is
    /// rebuildable.
    pub fn from_json(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice(bytes).ok()
    }
}

/// What one refresh did to each provider.
#[derive(Debug)]
pub struct RefreshOutcome {
    pub refreshed: Vec<ProviderId>,
    /// Providers whose listing failed; their previous models are kept.
    pub failed: Vec<(ProviderId, ProviderError)>,
}

/// A provider listing's deadline (`PROVIDER_CATALOG_TIMEOUT_MS`).
pub const LIST_DEADLINE: Duration = Duration::from_secs(4);
/// Backoff before a provider that failed is asked again by a non-forced
/// refresh (`PROVIDER_CATALOG_RETRY_MS`).
pub const RETRY_AFTER_MS: u64 = 30_000;
/// How old the providers' answers a read is given may grow before that read has them asked again in the background
/// ([`ProviderCatalog::claim_revalidation`]).
pub const REVALIDATE_AFTER_MS: u64 = 5 * 60_000;

/// Which providers a refresh asks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ask {
    /// Every provider (a forced refresh).
    All,
    /// Providers never listed, and failed ones whose backoff has passed. When
    /// no provider has answered, everyone, so a total failure stays
    /// immediately retryable.
    Due,
}

/// A listing that gave no rows: its failure, and whether the listing answered it (`false`: it is still running past the
/// deadline its caller waited out).
#[derive(Clone)]
struct Unlisted {
    error: ProviderError,
    answered: bool,
}

#[derive(Clone)]
struct ListedAnswer {
    rows: ProviderModels,
    complete: bool,
    reason: Option<ProviderError>,
    saved: bool,
    saved_at: Option<u64>,
    rest: Option<RosterRest>,
    on_published: Option<mixdog_core_api::domain::provider::RosterEffect>,
}

impl From<super::sources::SourceListing> for ListedAnswer {
    fn from(listed: super::sources::SourceListing) -> Self {
        Self {
            rows: ProviderModels::from(listed.rows),
            complete: listed.complete,
            reason: listed.reason,
            saved: listed.saved,
            saved_at: listed.saved_at,
            rest: listed.rest,
            on_published: listed.on_published,
        }
    }
}

type Listing = Result<ListedAnswer, Unlisted>;

/// A listing, and its place among every result the catalog obtained: a greater place is a later result.
type Obtained = (u64, Listing);

/// Per provider, the place of the result last published for it.
type Landed = HashMap<ProviderId, u64>;

/// A listing operation (`startOp`): driven on its own task until it settles,
/// whatever its callers do.
#[derive(Clone)]
struct Flight {
    epoch: u64,
    serial: u64,
    /// A caller's deadline passed while it waited on this operation (`op.timedOut`).
    timed_out: Arc<std::sync::atomic::AtomicBool>,
    work: Shared<BoxFuture<'static, Obtained>>,
}

/// The operation tables of `catalog-deadline.mjs`. An operation leaves both only
/// when its work settles, never when a caller gives up.
#[derive(Default)]
struct Flights {
    /// `pendingOps`: the latest operation started for each provider.
    latest: HashMap<ProviderId, Flight>,
    /// `runningOps`: every unsettled operation of each provider, of any epoch.
    running: HashMap<ProviderId, Vec<Flight>>,
}

impl Flights {
    /// The settlement cleanup (`catalog-deadline.mjs:87-92`).
    fn settle(&mut self, provider: &ProviderId, serial: u64) {
        if self.latest.get(provider).is_some_and(|f| f.serial == serial) {
            self.latest.remove(provider);
        }
        if let Some(running) = self.running.get_mut(provider) {
            running.retain(|f| f.serial != serial);
            if running.is_empty() {
                self.running.remove(provider);
            }
        }
    }

    /// `isStalled(name, kind)`: an unsettled operation overran a deadline.
    fn stalled(&self, provider: &ProviderId) -> bool {
        self.running.get(provider).is_some_and(|ops| ops.iter().any(|f| f.timed_out.load(Ordering::SeqCst)))
    }
}

fn timeout_error(message: String) -> ProviderError {
    let mut err = ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent);
    err.code = Some("ETIMEDOUT".to_owned());
    err.message = message;
    err
}

pub(super) fn deadline_error(provider: &ProviderId) -> ProviderError {
    timeout_error(format!("provider \"{provider}\" catalog list did not finish within {}ms", LIST_DEADLINE.as_millis()))
}

/// A caller that finds its own operation past a deadline (`catalog-deadline.mjs:149`).
fn pending_error(provider: &ProviderId) -> ProviderError {
    timeout_error(format!("provider \"{provider}\" catalog list is still pending after its deadline"))
}

/// A caller of a newer epoch that finds an older operation stalled (`catalog-deadline.mjs:142`).
fn stalled_error(provider: &ProviderId) -> ProviderError {
    timeout_error(format!("provider \"{provider}\" catalog list ignored its deadline and is still pending"))
}

struct Listed {
    epoch: u64,
    /// Each listing with the instant it ended (`now_ms`): a failure's backoff
    /// runs from there, not from when the whole refresh publishes.
    entries: Vec<(ProviderId, Obtained, u64)>,
    /// For a listing of the whole catalog, its providers: the published snapshot holds only these, as Node's catalog
    /// is one entry per provider registered when its load began (`sharedProviderCatalog`).
    whole: Option<Vec<ProviderId>>,
    /// The listings this refresh stopped waiting for, still running: each is published when it lands.
    late: Vec<(ModelSource, Shared<BoxFuture<'static, Obtained>>)>,
    /// The partial rosters this refresh obtained, each with the rest of its answer and its place: completed once what it
    /// lacked is there, unless a later result of the provider landed first.
    completing: Vec<(ModelSource, RosterRest, u64)>,
}

impl Listed {
    /// One provider's result, published on its own.
    fn one(epoch: u64, provider: ProviderId, obtained: Obtained, ended_at: u64) -> Self {
        Self { epoch, entries: vec![(provider, obtained, ended_at)], whole: None, late: Vec::new(), completing: Vec::new() }
    }
}

/// What lands after its refresh published: a listing the refresh stopped waiting for, or the rest of a partial roster with
/// the place of the roster it completes.
enum Late {
    Answer(Shared<BoxFuture<'static, Obtained>>),
    Rest(RosterRest, u64),
}

/// One provider's answer as a publish lands it: its rows (none for a listing that gave none) and its status.
struct Landing {
    provider: ProviderId,
    place: u64,
    rows: Option<ProviderModels>,
    status: ProviderStatus,
    failed: Option<ProviderError>,
    saved: bool,
    /// When the rows were fetched from the provider: now for its answer, the file's time for a saved roster.
    fetched_at: u64,
    /// What the listing's adapter takes on with these rows, run only when this answer lands.
    effect: Option<mixdog_core_api::domain::provider::RosterEffect>,
}

/// What a publish writes: shared with the listings that land after their refresh stopped waiting for them.
#[derive(Clone)]
struct Board {
    current: Arc<ArcSwap<CatalogSnapshot>>,
    epoch: Arc<AtomicU64>,
    publish_lock: Arc<Mutex<Landed>>,
    /// Per provider, when the rows it shows were fetched from it.
    fetched: Arc<Mutex<HashMap<ProviderId, u64>>>,
    rows_changed: Arc<arc_swap::ArcSwapOption<Box<dyn Fn() + Send + Sync>>>,
}

pub struct ProviderCatalog {
    current: Arc<ArcSwap<CatalogSnapshot>>,
    /// Bumped on an auth/account change: listings started before it are not
    /// joined and publish nothing.
    epoch: Arc<AtomicU64>,
    /// Serializes the epoch check + publish of a refresh against
    /// `invalidate_accounts`, so a stale listing can never land after the
    /// snapshot was cleared; holds the place of each provider's last published result.
    publish_lock: Arc<Mutex<Landed>>,
    /// The next place a result obtained takes ([`Obtained`]).
    places: Arc<AtomicU64>,
    serial: AtomicU64,
    flights: Arc<Mutex<Flights>>,
    now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
    /// Told when a late listing was published ([`Self::on_late_answer`]).
    landed: Arc<arc_swap::ArcSwapOption<Box<dyn Fn() + Send + Sync>>>,
    /// Per provider, when the rows it shows were fetched from it ([`Board::fetched`]).
    fetched: Arc<Mutex<HashMap<ProviderId, u64>>>,
    /// Told when a listing no reader waited for changed the rows ([`Self::on_rows_changed`]).
    rows_changed: Arc<arc_swap::ArcSwapOption<Box<dyn Fn() + Send + Sync>>>,
    /// When a revalidation was last claimed on the catalog's clock.
    revalidated: Mutex<Option<u64>>,
    /// Test-only seam: runs after a listing is spawned and before the caller polls its deadline, standing in for a
    /// caller descheduled there while another worker runs the listing.
    #[cfg(test)]
    after_spawn: Option<Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::FullProviderConfig;
    use crate::catalog::ProviderEntry;
    use crate::catalog::SourceFactory;
    use crate::catalog::build_sources;
    use async_trait::async_trait;
    use mixdog_core_api::domain::provider::DeliveryState;
    use mixdog_core_api::domain::provider::ErrorKind;

    use mixdog_core_api::domain::provider::ModelListing;
    use mixdog_core_api::domain::provider::ModelRecord as ListedRecord;

    struct Keyed {
        key: Option<String>,
    }

    #[async_trait]
    impl ModelListing for Keyed {
        async fn list_models(&self) -> Result<Vec<ListedRecord>, ProviderError> {
            match &self.key {
                Some(_) => Ok(vec![ListedRecord::new("m")]),
                None => Err(ProviderError::new(ErrorKind::Auth, DeliveryState::NotSent)),
            }
        }
    }

    struct Factory;
    impl SourceFactory for Factory {
        fn source(&self, entry: &ProviderEntry) -> Option<Arc<dyn ModelListing>> {
            Some(Arc::new(Keyed { key: entry.settings.get("apiKey")?.as_str().map(str::to_owned) }))
        }
    }

    #[tokio::test]
    async fn sources_are_built_from_the_full_config_secrets_included() {
        let config = FullProviderConfig {
            providers: vec![
                ProviderEntry { id: "a".into(), enabled: true, settings: serde_json::json!({"apiKey": "sk-live"}) },
                ProviderEntry { id: "off".into(), enabled: false, settings: serde_json::json!({"apiKey": "x"}) },
            ],
        };
        let sources = build_sources(&config, &Factory);
        assert_eq!(sources.len(), 1);
        let catalog = ProviderCatalog::new(CatalogSnapshot::default());
        let outcome = catalog.refresh(&sources).await;
        assert_eq!(outcome.refreshed, vec![ProviderId::from("a")]);
        assert_eq!(catalog.snapshot().models_of(&"a".into()).len(), 1);
        assert_eq!(catalog.snapshot().generation, 1);
    }

    /// Lists after `delay` (never, when `None`) and counts the calls.
    struct Slow {
        delay: Option<Duration>,
        calls: Arc<AtomicU64>,
    }

    fn slow(id: &str, delay: Option<Duration>) -> (ModelSource, Arc<AtomicU64>) {
        let calls = Arc::new(AtomicU64::new(0));
        (ModelSource::new(id.into(), Arc::new(Slow { delay, calls: calls.clone() })), calls)
    }

    /// Fails at once and counts the calls.
    struct Failing(Arc<AtomicU64>);

    #[async_trait]
    impl ModelListing for Failing {
        async fn list_models(&self) -> Result<Vec<ListedRecord>, ProviderError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent))
        }
    }

    fn failing(id: &str) -> (ModelSource, Arc<AtomicU64>) {
        let calls = Arc::new(AtomicU64::new(0));
        (ModelSource::new(id.into(), Arc::new(Failing(calls.clone()))), calls)
    }

    fn clocked(clock: &Arc<AtomicU64>) -> ProviderCatalog {
        let clock = clock.clone();
        ProviderCatalog::new(CatalogSnapshot::default()).with_clock(Arc::new(move || clock.load(Ordering::SeqCst)))
    }

    #[tokio::test(start_paused = true)]
    async fn a_provider_past_its_deadline_is_missing_with_a_backoff_and_keeps_its_models() {
        let clock = Arc::new(AtomicU64::new(1_000));
        let catalog = clocked(&clock);
        let (fast, _) = slow("fast", Some(Duration::from_millis(10)));
        let (hung, _) = slow("hung", None);
        let first = catalog.refresh(&[fast.clone(), hung.clone()]).await;
        assert_eq!(first.failed.len(), 1);
        let snap = catalog.snapshot();
        assert!(snap.partial() && !snap.complete());
        assert_eq!(snap.missing(), vec![&ProviderId::from("hung")]);
        assert_eq!(snap.retry_at(), Some(31_000));
        assert_eq!(snap.models_of(&"fast".into()).len(), 1);

        // A provider that answered once keeps its models through a failure.
        let kept = clocked(&clock);
        let (ok, _) = slow("hung", Some(Duration::from_millis(1)));
        kept.refresh(&[fast.clone(), ok]).await;
        kept.refresh(&[fast, hung]).await;
        assert_eq!(kept.snapshot().models_of(&"hung".into()).len(), 1);
        assert!(kept.snapshot().partial());
    }

    #[tokio::test(start_paused = true)]
    async fn a_listing_that_answers_after_the_deadline_is_in_the_next_snapshot() {
        let clock = Arc::new(AtomicU64::new(1_000));
        let catalog = clocked(&clock);
        let (late, calls) = slow("late", Some(LIST_DEADLINE + Duration::from_secs(2)));
        let outcome = catalog.refresh(std::slice::from_ref(&late)).await;
        assert_eq!(outcome.failed.len(), 1, "the refresh stopped waiting at the deadline");
        assert!(catalog.snapshot().models_of(&"late".into()).is_empty());
        mixdog_rt::time::sleep(Duration::from_secs(3)).await;
        let snap = catalog.snapshot();
        assert_eq!(snap.models_of(&"late".into()).len(), 1, "the late answer was kept");
        assert_eq!(snap.status.get(&ProviderId::from("late")), Some(&ProviderStatus::Ok));
        assert_eq!(calls.load(Ordering::SeqCst), 1, "no other listing was started");
    }

    /// A listing that lands behind its refresh, or the retry of a failed one, tells the readers of the rows when it changed
    /// them and only then.
    #[tokio::test(start_paused = true)]
    async fn a_listing_no_reader_waited_for_tells_a_change_of_the_rows_and_nothing_else() {
        let clock = Arc::new(AtomicU64::new(0));
        let catalog = clocked(&clock);
        let told = Arc::new(AtomicU64::new(0));
        let count = told.clone();
        catalog.on_rows_changed(move || {
            count.fetch_add(1, Ordering::SeqCst);
        });
        let (late, _) = slow("late", Some(LIST_DEADLINE + Duration::from_secs(1)));
        for _ in ["new rows", "the same rows"] {
            catalog.refresh(std::slice::from_ref(&late)).await;
            mixdog_rt::time::sleep(Duration::from_secs(2)).await;
            assert_eq!(catalog.snapshot().models_of(&"late".into()).len(), 1);
            assert_eq!(told.load(Ordering::SeqCst), 1);
        }

        let (ids, fail) = (Arc::new(Mutex::new(vec!["m"])), Arc::new(std::sync::atomic::AtomicBool::new(true)));
        let retried = [ModelSource::new("retried".into(), Arc::new(Shifting { ids, fail: fail.clone(), calls: Arc::default() }))];
        catalog.refresh(&retried).await;
        clock.store(RETRY_AFTER_MS, Ordering::SeqCst);
        fail.store(false, Ordering::SeqCst);
        catalog.refresh_claimed(&catalog.claim_overdue(&retried)).await;
        assert_eq!(told.load(Ordering::SeqCst), 2, "the retry's rows");
    }

    #[tokio::test(start_paused = true)]
    async fn an_overdue_failure_is_claimed_once_and_its_retry_time_moves_ahead() {
        let clock = Arc::new(AtomicU64::new(0));
        let catalog = clocked(&clock);
        let (good, _) = slow("good", Some(Duration::from_millis(1)));
        let (bad, bad_calls) = failing("bad");
        let sources = [good, bad];
        catalog.refresh_asking(&sources, Ask::Due).await;
        assert!(catalog.claim_overdue(&sources).is_empty(), "inside its backoff");
        clock.store(RETRY_AFTER_MS, Ordering::SeqCst);
        let claimed = catalog.claim_overdue(&sources);
        assert_eq!(claimed.iter().map(|s| s.provider().as_str()).collect::<Vec<_>>(), ["bad"]);
        assert!(catalog.claim_overdue(&sources).is_empty(), "a second reader claims it again");
        assert_eq!(catalog.snapshot().retry_at(), Some(RETRY_AFTER_MS + LIST_DEADLINE.as_millis() as u64), "the answer is due by the deadline");
        catalog.refresh_claimed(&claimed).await;
        assert_eq!(bad_calls.load(Ordering::SeqCst), 2);
        assert!(catalog.snapshot().retry_at().is_some_and(|at| at > RETRY_AFTER_MS), "the retry time handed out is ahead of now");
    }

    /// Lists the ids it holds now, or fails while `fail` is set; counts the calls.
    struct Shifting {
        ids: Arc<Mutex<Vec<&'static str>>>,
        fail: Arc<std::sync::atomic::AtomicBool>,
        calls: Arc<AtomicU64>,
    }

    #[async_trait]
    impl ModelListing for Shifting {
        async fn list_models(&self) -> Result<Vec<ListedRecord>, ProviderError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail.load(Ordering::SeqCst) {
                return Err(ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent));
            }
            Ok(self.ids.lock().unwrap().iter().map(|id| ListedRecord::new(*id)).collect())
        }
    }

    struct Revalidated {
        catalog: ProviderCatalog,
        clock: Arc<AtomicU64>,
        sources: [ModelSource; 1],
        ids: Arc<Mutex<Vec<&'static str>>>,
        fail: Arc<std::sync::atomic::AtomicBool>,
        calls: Arc<AtomicU64>,
        told: Arc<AtomicU64>,
    }

    /// A catalog listed once with `claude-opus-5-5` fetched just now.
    async fn listed_once() -> Revalidated {
        let clock = Arc::new(AtomicU64::new(10 * REVALIDATE_AFTER_MS));
        let catalog = clocked(&clock);
        let told = Arc::new(AtomicU64::new(0));
        catalog.on_late_answer({
            let told = told.clone();
            move || {
                told.fetch_add(1, Ordering::SeqCst);
            }
        });
        let (ids, fail, calls) = (Arc::new(Mutex::new(vec!["claude-opus-5-5"])), Arc::default(), Arc::new(AtomicU64::new(0)));
        let source = ModelSource::new("anthropic".into(), Arc::new(Shifting { ids: ids.clone(), fail: Arc::clone(&fail), calls: calls.clone() }));
        let sources = [source];
        catalog.refresh(&sources).await;
        assert!(catalog.claim_revalidation(&sources).is_empty(), "rows fetched just now are not asked again on the first read");
        Revalidated { catalog, clock, sources, ids, fail, calls, told }
    }

    fn listed_ids(catalog: &ProviderCatalog) -> Vec<String> {
        catalog.snapshot().models_of(&"anthropic".into()).iter().map(|r| r.id.clone()).collect()
    }

    #[tokio::test(start_paused = true)]
    async fn a_roster_read_from_disk_is_revalidated_by_the_first_read_that_finds_it_aged() {
        let clock = Arc::new(AtomicU64::new(10 * REVALIDATE_AFTER_MS));
        let catalog = clocked(&clock);
        let (ids, calls) = (Arc::new(Mutex::new(vec!["claude-opus-5-5", "claude-opus-5-6"])), Arc::new(AtomicU64::new(0)));
        let four_minutes_ago = clock.load(Ordering::SeqCst) - 4 * 60_000;
        let sources = [ModelSource::new("anthropic".into(), Arc::new(Shifting { ids, fail: Arc::default(), calls: calls.clone() }))
            .with_saved_roster(vec![ModelRecord::new("anthropic".into(), "claude-opus-5-5")], four_minutes_ago)];
        catalog.refresh(&sources).await;
        assert!(catalog.claim_revalidation(&sources).is_empty(), "a roster fetched within the age is not asked again");
        clock.fetch_add(60_000 - 1, Ordering::SeqCst);
        assert!(catalog.claim_revalidation(&sources).is_empty());

        clock.fetch_add(1, Ordering::SeqCst);
        let claimed = catalog.claim_revalidation(&sources);
        assert_eq!(claimed.len(), 1, "the reads that asked nothing did not put it off");
        assert!(catalog.claim_revalidation(&sources).is_empty(), "once");
        assert!(catalog.revalidate(&claimed).await);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(listed_ids(&catalog), ["claude-opus-5-5", "claude-opus-5-6"]);
    }

    /// The age a claim waits out is the previous account's: the new account's aged roster is asked again by its first read. A
    /// provider that fails then is asked no sooner than any other.
    #[tokio::test(start_paused = true)]
    async fn an_account_change_revalidates_the_new_accounts_aged_roster_at_once() {
        let r = listed_once().await;
        r.clock.fetch_add(REVALIDATE_AFTER_MS, Ordering::SeqCst);
        assert_eq!(r.catalog.claim_revalidation(&r.sources).len(), 1);

        r.catalog.invalidate_accounts();
        let aged = r.clock.load(Ordering::SeqCst) - REVALIDATE_AFTER_MS;
        let sources = [r.sources[0].clone().with_saved_roster(vec![ModelRecord::new("anthropic".into(), "claude-opus-5-6")], aged)];
        r.catalog.refresh(&sources).await;
        assert_eq!(r.calls.load(Ordering::SeqCst), 1, "the new account's saved roster answered");
        r.fail.store(true, Ordering::SeqCst);
        let claimed = r.catalog.claim_revalidation(&sources);
        assert_eq!(claimed.len(), 1, "the previous account's claim does not put it off");
        assert!(!r.catalog.revalidate(&claimed).await);
        assert_eq!(r.calls.load(Ordering::SeqCst), 2);
        r.clock.fetch_add(REVALIDATE_AFTER_MS - 1, Ordering::SeqCst);
        assert!(r.catalog.claim_revalidation(&sources).is_empty(), "the failed provider waits out the age");
    }

    #[tokio::test(start_paused = true)]
    async fn an_aged_catalog_is_revalidated_once_in_the_background_and_the_new_model_lands() {
        let r = listed_once().await;
        *r.ids.lock().unwrap() = vec!["claude-opus-5-5", "claude-opus-5-6"];
        r.clock.fetch_add(REVALIDATE_AFTER_MS, Ordering::SeqCst);
        let claimed = r.catalog.claim_revalidation(&r.sources);
        assert_eq!(claimed.len(), 1);
        assert!(r.catalog.claim_revalidation(&r.sources).is_empty(), "a second read while one is claimed asks nothing");
        assert!(r.catalog.revalidate(&claimed).await, "the rows changed");
        assert_eq!(r.calls.load(Ordering::SeqCst), 2, "exactly one more listing");
        assert_eq!(listed_ids(&r.catalog), ["claude-opus-5-5", "claude-opus-5-6"]);
        assert_eq!(r.told.load(Ordering::SeqCst), 1, "the readers were told");
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_revalidation_keeps_the_rows_and_says_nothing() {
        let r = listed_once().await;
        r.fail.store(true, Ordering::SeqCst);
        r.clock.fetch_add(REVALIDATE_AFTER_MS, Ordering::SeqCst);
        let claimed = r.catalog.claim_revalidation(&r.sources);
        assert!(!r.catalog.revalidate(&claimed).await);
        assert_eq!(r.calls.load(Ordering::SeqCst), 2, "the provider was asked");
        assert_eq!(listed_ids(&r.catalog), ["claude-opus-5-5"]);
        assert_eq!(r.catalog.snapshot().status.get(&ProviderId::from("anthropic")), Some(&ProviderStatus::Ok), "no failure is shown");
        assert_eq!(r.told.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_due_refresh_waits_out_the_backoff_and_a_total_failure_is_retried_at_once() {
        let clock = Arc::new(AtomicU64::new(0));
        let catalog = clocked(&clock);
        let (good, good_calls) = slow("good", Some(Duration::from_millis(1)));
        let (bad, bad_calls) = failing("bad");
        let sources = [good, bad];
        catalog.refresh_asking(&sources, Ask::Due).await;
        assert_eq!((good_calls.load(Ordering::SeqCst), bad_calls.load(Ordering::SeqCst)), (1, 1));
        // Inside the backoff only nothing is due: the partial answer stands.
        clock.store(29_999, Ordering::SeqCst);
        catalog.refresh_asking(&sources, Ask::Due).await;
        assert_eq!((good_calls.load(Ordering::SeqCst), bad_calls.load(Ordering::SeqCst)), (1, 1));
        clock.store(30_000, Ordering::SeqCst);
        catalog.refresh_asking(&sources, Ask::Due).await;
        assert_eq!((good_calls.load(Ordering::SeqCst), bad_calls.load(Ordering::SeqCst)), (1, 2));
        // Forced asks everyone.
        catalog.refresh(&sources).await;
        assert_eq!(good_calls.load(Ordering::SeqCst), 2);

        let (only, only_calls) = failing("only");
        let total = clocked(&clock);
        total.refresh_asking(std::slice::from_ref(&only), Ask::Due).await;
        total.refresh_asking(std::slice::from_ref(&only), Ask::Due).await;
        assert_eq!(only_calls.load(Ordering::SeqCst), 2, "nobody answered: not held back");
        assert_eq!(total.snapshot().retry_at(), None, "a total failure has no retry time");
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_refreshes_share_one_listing_per_provider() {
        let clock = Arc::new(AtomicU64::new(0));
        let catalog = clocked(&clock);
        let (one, calls) = slow("one", Some(Duration::from_millis(100)));
        let sources = [one];
        futures::future::join(catalog.refresh(&sources), catalog.refresh(&sources)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(catalog.snapshot().complete());
    }

    #[test]
    #[allow(clippy::disallowed_methods, reason = "test: gives a real thread time to block on the held publish lock")]
    fn an_account_change_cannot_land_inside_a_publish() {
        let catalog = Arc::new(ProviderCatalog::new(CatalogSnapshot::default()));
        let publishing = catalog.publish_lock.lock().unwrap();
        let changer = {
            let catalog = catalog.clone();
            std::thread::spawn(move || catalog.invalidate_accounts())
        };
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(catalog.epoch.load(Ordering::SeqCst), 0, "the change waits for the publish to finish");
        drop(publishing);
        changer.join().unwrap();
        assert_eq!(catalog.epoch.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn failed_source_keeps_previous_models_and_snapshot_round_trips() {
        let catalog = ProviderCatalog::new(CatalogSnapshot::default());
        let good = ModelSource::new("a".into(), Arc::new(Keyed { key: Some("k".into()) }));
        catalog.refresh(&[good]).await;
        let broken = ModelSource::new("a".into(), Arc::new(Keyed { key: None }));
        let outcome = catalog.refresh(&[broken]).await;
        assert_eq!(outcome.failed.len(), 1);
        let snap = catalog.snapshot();
        assert_eq!(snap.models_of(&"a".into()).len(), 1);
        let again = CatalogSnapshot::from_json(&snap.to_json().unwrap()).unwrap();
        assert_eq!(&again, &*snap);
        assert!(CatalogSnapshot::from_json(b"not json").is_none());
    }

    #[async_trait]
    impl ModelListing for Slow {
        async fn list_models(&self) -> Result<Vec<ListedRecord>, ProviderError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            match self.delay {
                Some(delay) => mixdog_rt::time::sleep(delay).await,
                None => std::future::pending::<()>().await,
            }
            Ok(vec![ListedRecord::new("m")])
        }
    }
    #[tokio::test(start_paused = true)]
    async fn a_listing_begun_before_an_account_change_is_not_published() {
        let clock = Arc::new(AtomicU64::new(0));
        let catalog = clocked(&clock);
        let (one, calls) = slow("one", Some(Duration::from_millis(100)));
        let sources = [one];
        let refresh = catalog.refresh(&sources);
        let change = async {
            mixdog_rt::time::sleep(Duration::from_millis(10)).await;
            catalog.invalidate_accounts();
        };
        futures::future::join(refresh, change).await;
        assert!(catalog.snapshot().models_of(&"one".into()).is_empty());
        assert!(catalog.snapshot().status.is_empty());
        catalog.refresh(&sources).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2, "the new epoch asks again");
        assert_eq!(catalog.snapshot().models_of(&"one".into()).len(), 1);
    }
    /// Says when it is asked, then answers once `open` is notified.
    struct Gated {
        asked: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        open: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl ModelListing for Gated {
        async fn list_models(&self) -> Result<Vec<ListedRecord>, ProviderError> {
            if let Some(asked) = self.asked.lock().unwrap().take() {
                let _ = asked.send(());
            }
            self.open.notified().await;
            Ok(vec![ListedRecord::new("x")])
        }
    }

    /// Regression: a refresh that read a provider early and waits on another publishes after a later refresh of that
    /// provider failed; its older answer neither lands over that failure nor clears it, and the rest of it lands.
    #[tokio::test]
    async fn an_older_result_of_a_provider_never_lands_over_a_newer_one() {
        let clock = Arc::new(AtomicU64::new(1_000));
        let catalog = Arc::new(clocked(&clock));
        let go = ProviderId::from("go");
        let rows = |id: &str| Ok(vec![ModelRecord::new(go.clone(), id)]);
        catalog.refresh(&[ModelSource::answering(go.clone(), rows("first"))]).await;

        let (asked, entered) = tokio::sync::oneshot::channel();
        let open = Arc::new(tokio::sync::Notify::new());
        let other = ModelSource::new("other".into(), Arc::new(Gated { asked: Mutex::new(Some(asked)), open: open.clone() }));
        let older = tokio::spawn({
            let (catalog, early) = (catalog.clone(), ModelSource::answering(go.clone(), rows("early")));
            async move { catalog.refresh(&[early, other]).await }
        });
        entered.await.unwrap();
        clock.store(2_000, Ordering::SeqCst);
        let mut refused = ProviderError::new(ErrorKind::InvalidRequest, DeliveryState::NotSent);
        refused.message = "Nothing is enabled".into();
        catalog.refresh(&[ModelSource::answering(go.clone(), Err(refused))]).await;
        open.notify_one();
        older.await.unwrap();

        let snapshot = catalog.snapshot();
        assert!(
            matches!(snapshot.status.get(&go), Some(ProviderStatus::Missing { reason, .. }) if reason.message == "Nothing is enabled" && reason.told),
            "{:?}",
            snapshot.status
        );
        assert_eq!(snapshot.models_of(&go).iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["first"], "the early answer did not land");
        assert_eq!(snapshot.status.get(&ProviderId::from("other")), Some(&ProviderStatus::Ok), "the rest of the older refresh lands");
    }

    fn whole(rows: Vec<ModelRecord>, saved: bool) -> crate::catalog::SourceListing {
        crate::catalog::SourceListing { rows, complete: true, reason: None, saved, saved_at: None, rest: None, on_published: None }
    }

    fn failed(kind: ErrorKind, message: &str, answered: bool) -> Listing {
        let mut error = ProviderError::new(kind, DeliveryState::NotSent);
        error.message = message.to_owned();
        Err(Unlisted { error, answered })
    }

    /// Regression: a saved roster read is no answer of the provider: landing after a failure, however late it was read, it
    /// leaves the failure standing; the provider's own answer clears it.
    #[test]
    fn a_saved_roster_read_never_clears_a_standing_failure() {
        let catalog = ProviderCatalog::new(CatalogSnapshot::default());
        let go = ProviderId::from("go");
        let rows = || vec![ModelRecord::new(go.clone(), "m")];
        let landing = |place, listing| Listed::one(0, go.clone(), (place, listing), 0);
        catalog.publish(landing(1, failed(ErrorKind::Transient, "lost", true)));
        catalog.publish(landing(2, Ok(whole(rows(), true).into())));
        assert!(matches!(catalog.snapshot().status.get(&go), Some(ProviderStatus::Missing { .. })), "{:?}", catalog.snapshot().status);
        catalog.publish(landing(3, Ok(whole(rows(), false).into())));
        assert_eq!(catalog.snapshot().status.get(&go), Some(&ProviderStatus::Ok));
        assert!(catalog.snapshot().reason(&go).is_none(), "the provider's answer clears it");
    }

    /// Regression: a result dropped because a later one landed is not in its refresh's outcome.
    #[test]
    fn an_overtaken_result_is_not_in_its_refresh_outcome() {
        let catalog = ProviderCatalog::new(CatalogSnapshot::default());
        let go = ProviderId::from("go");
        let newer = catalog.publish(Listed::one(0, go.clone(), (2, Ok(whole(vec![ModelRecord::new(go.clone(), "new")], false).into())), 0));
        assert_eq!(newer.refreshed, [go.clone()]);
        let older = catalog.publish(Listed::one(0, go.clone(), (1, failed(ErrorKind::Transient, "lost", true)), 0));
        assert!(older.refreshed.is_empty() && older.failed.is_empty(), "{older:?}");
        assert_eq!(catalog.snapshot().models_of(&go).iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["new"]);
    }

    /// Regression: what a listing's adapter takes on with a roster (its wires, the rows its readers describe) is taken on
    /// only when that roster is published: a result a later one overtook changes nothing, and neither does a snapshot
    /// written by v1.5.0 fail to read.
    #[test]
    fn only_a_published_roster_changes_its_adapter_and_a_v150_snapshot_reads() {
        use mixdog_core_api::domain::provider::RosterEffect;
        let catalog = ProviderCatalog::new(CatalogSnapshot::default());
        let go = ProviderId::from("go");
        let taken = Arc::new(Mutex::new(Vec::new()));
        let roster = |name: &'static str| {
            let taken = taken.clone();
            let effect = RosterEffect::new(move || taken.lock().unwrap().push(name));
            ListedAnswer::from(crate::catalog::SourceListing { on_published: Some(effect), ..whole(vec![ModelRecord::new(go.clone(), name)], false) })
        };
        catalog.publish(Listed::one(0, go.clone(), (2, Ok(roster("new"))), 0));
        catalog.publish(Listed::one(0, go.clone(), (1, Ok(roster("old"))), 0));
        assert_eq!(*taken.lock().unwrap(), ["new"]);
        let v150 = br#"{"generation":3,"models":{},"status":{"a":{"state":"ok"},"b":{"state":"missing","retryAt":5,"message":"lost"},"c":{"state":"stale","retryAt":5,"message":""}}}"#;
        let read = CatalogSnapshot::from_json(v150).expect("a v1.5.0 snapshot reads");
        assert_eq!(read.reason(&ProviderId::from("b")).map(|reason| (reason.message.as_str(), reason.told)), Some(("lost", false)));
        assert_eq!(read.status.get(&ProviderId::from("c")), Some(&ProviderStatus::Stale { retry_at: 5, reason: None }));
        let written: serde_json::Value = serde_json::from_slice(&read.to_json().unwrap()).unwrap();
        assert_eq!(written["status"]["b"]["message"], "lost", "v1.5.0 requires the message");
    }

    /// Regression: the reason follows the latest listing that answered. A deadline (no answer yet) leaves the told reason
    /// standing; once the user fixed the cause, the next answered listing's outcome replaces it, even one that passes by
    /// itself, and a whole answer clears it.
    #[test]
    fn the_reason_is_the_latest_answered_listings() {
        let catalog = ProviderCatalog::new(CatalogSnapshot::default());
        let go = ProviderId::from("go");
        let reason = |catalog: &ProviderCatalog| catalog.snapshot().reason(&go).map(|r| (r.message.clone(), r.told, r.answered));
        catalog.publish(Listed::one(0, go.clone(), (1, failed(ErrorKind::Auth, "Signed out.", true)), 0));
        catalog.publish(Listed::one(0, go.clone(), (2, failed(ErrorKind::Transient, "still listing", false)), 0));
        assert_eq!(reason(&catalog), Some(("Signed out.".to_owned(), true, true)), "a deadline is no answer");
        catalog.publish(Listed::one(0, go.clone(), (3, failed(ErrorKind::Transient, "connection reset", true)), 0));
        assert_eq!(reason(&catalog), Some(("connection reset".to_owned(), false, true)), "the latest answer stands, told or not");
        catalog.publish(Listed::one(0, go.clone(), (4, Ok(whole(vec![ModelRecord::new(go.clone(), "m")], false).into())), 0));
        assert_eq!(reason(&catalog), None);
    }

    /// Regression: a listing that answered while its caller was held past the deadline is that caller's result; the
    /// deadline neither lands over it nor leaves the answer to be dropped as overtaken.
    #[tokio::test(start_paused = true)]
    async fn an_answer_obtained_before_its_deadline_is_handled_wins() {
        let clock = Arc::new(AtomicU64::new(1_000));
        let mut catalog = clocked(&clock);
        catalog.after_spawn = Some(Arc::new(|| mixdog_rt::time::sleep(LIST_DEADLINE + Duration::from_millis(1)).boxed()));
        let (quick, calls) = slow("quick", Some(Duration::from_millis(1)));
        let outcome = catalog.refresh(std::slice::from_ref(&quick)).await;
        assert_eq!(outcome.refreshed, [ProviderId::from("quick")], "{:?}", outcome.failed);
        mixdog_rt::time::sleep(LIST_DEADLINE).await;
        let snapshot = catalog.snapshot();
        assert_eq!(snapshot.status.get(&ProviderId::from("quick")), Some(&ProviderStatus::Ok));
        assert_eq!(snapshot.models_of(&"quick".into()).len(), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failures_backoff_runs_from_when_it_failed_not_from_the_slowest_listing() {
        let start = tokio::time::Instant::now();
        let catalog = ProviderCatalog::new(CatalogSnapshot::default()).with_clock(Arc::new(move || 1_000 + start.elapsed().as_millis() as u64));
        let failing = ModelSource::new("a".into(), Arc::new(Keyed { key: None }));
        let (slow_ok, _) = slow("b", Some(Duration::from_secs(3)));
        catalog.refresh(&[failing, slow_ok]).await;
        match catalog.snapshot().status.get(&ProviderId::from("a")) {
            Some(ProviderStatus::Missing { retry_at, .. }) => assert_eq!(*retry_at, 1_000 + RETRY_AFTER_MS),
            other => panic!("a should be missing, got {other:?}"),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn live_rosters_revalidate_on_open_and_ask_due_while_other_ok_providers_stay_skipped() {
        let clock = Arc::new(AtomicU64::new(1_000));
        let catalog = clocked(&clock);
        let (codex, codex_calls) = slow("openai-oauth", Some(Duration::from_millis(1)));
        let (agy, agy_calls) = slow("acp-antigravity", Some(Duration::from_millis(1)));
        let (other, other_calls) = slow("anthropic", Some(Duration::from_millis(1)));
        let sources = [codex, agy, other];
        catalog.refresh_asking(&sources, Ask::Due).await;
        assert_eq!((codex_calls.load(Ordering::SeqCst), other_calls.load(Ordering::SeqCst)), (1, 1));
        assert!(catalog.snapshot().complete());

        assert!(catalog.revalidate_on_open(&sources).await);
        assert_eq!(agy_calls.load(Ordering::SeqCst), 2);
        assert_eq!((codex_calls.load(Ordering::SeqCst), other_calls.load(Ordering::SeqCst)), (2, 1));

        catalog.refresh_asking(&sources, Ask::Due).await;
        assert_eq!(agy_calls.load(Ordering::SeqCst), 3);
        assert_eq!((codex_calls.load(Ordering::SeqCst), other_calls.load(Ordering::SeqCst)), (3, 1));
    }

    #[tokio::test(start_paused = true)]
    async fn claim_overdue_and_partial_publish_share_unchanged_provider_models() {
        let clock = Arc::new(AtomicU64::new(0));
        let catalog = clocked(&clock);
        let stable = ProviderId::from("stable");
        let moving = ProviderId::from("moving");
        let (bad_source, _) = failing("bad");
        catalog
            .refresh(&[
                ModelSource::answering(stable.clone(), Ok(vec![ModelRecord::new(stable.clone(), "s1"), ModelRecord::new(stable.clone(), "s2")])),
                ModelSource::answering(moving.clone(), Ok(vec![ModelRecord::new(moving.clone(), "m1")])),
                bad_source.clone(),
            ])
            .await;
        let initial = catalog.snapshot();

        clock.store(RETRY_AFTER_MS, Ordering::SeqCst);
        let claimed = catalog.claim_overdue(std::slice::from_ref(&bad_source));
        assert_eq!(claimed.len(), 1);
        let after_claim = catalog.snapshot();
        assert!(initial.models.shares_map(&after_claim.models), "claim_overdue must share the models map without cloning");

        // Re-publishing the identical roster keeps both the provider vec and outer map shared.
        catalog.refresh_asking(&[ModelSource::answering(moving.clone(), Ok(vec![ModelRecord::new(moving.clone(), "m1")]))], Ask::All).await;
        let after_same = catalog.snapshot();
        assert!(after_claim.models.shares_map(&after_same.models), "identical roster publish shares the models map");

        // Updating one provider keeps every unchanged provider's record slice shared.
        catalog.refresh_asking(&[ModelSource::answering(moving.clone(), Ok(vec![ModelRecord::new(moving.clone(), "m2")]))], Ask::All).await;
        let after_move = catalog.snapshot();
        assert!(!after_same.models.shares_map(&after_move.models));
        assert!(
            after_same.models.get(&stable).unwrap().shares_records(after_move.models.get(&stable).unwrap()),
            "unchanged provider records must not be cloned on another provider's publish"
        );
        assert_eq!(after_move.models_of(&moving).iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["m2"]);

        // Status-only failure update shares the models map untouched.
        catalog.refresh_asking(&[bad_source], Ask::All).await;
        let after_fail = catalog.snapshot();
        assert!(after_move.models.shares_map(&after_fail.models), "status-only failure publish must share the models map");

        // JSON snapshot contract stays identical.
        let round_tripped = CatalogSnapshot::from_json(&after_fail.to_json().unwrap()).unwrap();
        assert_eq!(&round_tripped, &*after_fail);

        // Account invalidation drops all previous models.
        catalog.invalidate_accounts();
        let cleared = catalog.snapshot();
        assert!(cleared.models.is_empty() && cleared.status.is_empty());
    }
}

impl ProviderCatalog {
    pub fn new(initial: CatalogSnapshot) -> Self {
        Self {
            current: Arc::new(ArcSwap::from_pointee(initial)),
            epoch: Arc::new(AtomicU64::new(0)),
            publish_lock: Arc::default(),
            places: Arc::default(),
            serial: AtomicU64::new(0),
            flights: Arc::default(),
            now_ms: Arc::new(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)),
            landed: Arc::default(),
            fetched: Arc::default(),
            rows_changed: Arc::default(),
            revalidated: Mutex::new(None),
            #[cfg(test)]
            after_spawn: None,
        }
    }

    /// Binds what a refresh's caller does once its answer is published, for a listing that lands after its refresh
    /// published it missing: its readers are told as a refresh's are.
    pub fn on_late_answer(&self, landed: impl Fn() + Send + Sync + 'static) {
        self.landed.store(Some(Arc::new(Box::new(landed))));
    }

    /// Binds what is told when a listing no reader waited for changed the rows.
    pub fn on_rows_changed(&self, told: impl Fn() + Send + Sync + 'static) {
        self.rows_changed.store(Some(Arc::new(Box::new(told))));
    }

    /// Tells the bound readers when the rows are other ones than at `before`.
    pub(super) fn tell_rows_changed_since(&self, before: &CatalogSnapshot) {
        self.board().tell_rows_changed_since(before);
    }

    /// Replaces the wall clock that stamps `retry_at` (tests).
    pub fn with_clock(mut self, now_ms: Arc<dyn Fn() -> u64 + Send + Sync>) -> Self {
        self.set_clock(now_ms);
        self
    }

    /// [`with_clock`](Self::with_clock) in place.
    pub fn set_clock(&mut self, now_ms: Arc<dyn Fn() -> u64 + Send + Sync>) {
        self.now_ms = now_ms;
    }

    /// An auth/account change (`invalidateSharedProviderCatalog`): the rows
    /// listed under the previous account are dropped, so the next due refresh
    /// asks every provider, and listings still running for the old one are
    /// neither joined nor published. They keep running, and one that stalled
    /// still holds its provider (`bumpProviderCatalogGeneration` leaves the
    /// operation tables alone).
    pub fn invalidate_accounts(&self) {
        let _publishing = self.publish_lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.epoch.fetch_add(1, Ordering::SeqCst);
        // The statuses, and the reasons they carry, belonged to the previous account too (`clearProviderCatalogFailures`).
        let generation = self.current.load().generation + 1;
        self.current.store(Arc::new(CatalogSnapshot { generation, models: CatalogModels::default(), status: BTreeMap::new() }));
        // After the statuses are gone: a claim still reading the previous account's sets this before it is cleared.
        *self.revalidated.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// One bounded, single-flight listing (`boundedProviderCatalogOp`). The
    /// caller waits at most the deadline; the operation runs on until it
    /// settles, and while it overran a deadline nobody asks the provider again.
    /// A caller whose deadline passed gets the operation too, to publish its
    /// answer when it lands.
    async fn list_bounded(&self, source: &ModelSource, epoch: u64) -> (Obtained, Option<Shared<BoxFuture<'static, Obtained>>>) {
        let provider = source.provider().clone();
        // The deadline's instant is fixed before the listing can start (Node arms it synchronously, `CD:123-124`, and
        // runs the provider a microtask later, `:73-74`): another worker may run the listing at once, and its own
        // timer must never be due before this one.
        let deadline = mixdog_rt::time::sleep(LIST_DEADLINE);
        let flight = {
            let mut flights = self.flights.lock().unwrap_or_else(PoisonError::into_inner);
            match flights.latest.get(&provider) {
                // `catalog-deadline.mjs:146-150`: fail fast instead of waiting out another deadline.
                Some(flight) if flight.epoch == epoch && flight.timed_out.load(Ordering::SeqCst) => {
                    return ((self.place(), Err(Unlisted { error: pending_error(&provider), answered: false })), None);
                }
                Some(flight) if flight.epoch == epoch => flight.clone(),
                // Superseded (`:140-145`): a stalled operation of any epoch holds the provider.
                _ if flights.stalled(&provider) => {
                    return ((self.place(), Err(Unlisted { error: stalled_error(&provider), answered: false })), None);
                }
                _ => {
                    let serial = self.serial.fetch_add(1, Ordering::SeqCst);
                    let (source, tables, settled, places) = (source.clone(), self.flights.clone(), provider.clone(), self.places.clone());
                    // The work leaves the tables inside its own future, so no caller sees its answer while it is
                    // still listed (`settled.then` cleanup runs before the callers' races in Node). It takes its place
                    // as it leaves, under the tables' lock: a listing of the provider that starts once it left is placed
                    // after it, and a deadline handled while it is listed before it.
                    let work: Shared<BoxFuture<'static, Obtained>> = async move {
                        let listing = source.listing().await.map(ListedAnswer::from).map_err(|error| Unlisted { error, answered: true });
                        let mut tables = tables.lock().unwrap_or_else(PoisonError::into_inner);
                        let place = places.fetch_add(1, Ordering::SeqCst);
                        tables.settle(&settled, serial);
                        drop(tables);
                        (place, listing)
                    }
                    .boxed()
                    .shared();
                    let flight = Flight { epoch, serial, timed_out: Arc::default(), work: work.clone() };
                    flights.latest.insert(provider.clone(), flight.clone());
                    flights.running.entry(provider.clone()).or_default().push(flight.clone());
                    tokio::spawn(work.map(drop));
                    flight
                }
            }
        };
        #[cfg(test)]
        if let Some(hook) = &self.after_spawn {
            hook().await;
        }
        // An answer obtained before the deadline is handled is the result, whichever is polled first.
        tokio::select! {
            biased;
            obtained = flight.work.clone() => (obtained, None),
            () = deadline => {
                // Still listed: placed under the tables' lock, before the answer it stands in for. Only the caller that
                // marks the operation late takes its answer; later callers fail fast above.
                let late = {
                    let flights = self.flights.lock().unwrap_or_else(PoisonError::into_inner);
                    flights.running.get(&provider).is_some_and(|ops| ops.iter().any(|op| op.serial == flight.serial)).then(|| {
                        let first = !flight.timed_out.swap(true, Ordering::SeqCst);
                        (self.place(), first)
                    })
                };
                match late {
                    Some((place, first)) => ((place, Err(Unlisted { error: deadline_error(&provider), answered: false })), first.then_some(flight.work)),
                    // The operation left the tables: its answer was obtained before the deadline was handled.
                    None => (flight.work.await, None),
                }
            }
        }
    }

    /// The place of a result obtained now.
    fn place(&self) -> u64 {
        self.places.fetch_add(1, Ordering::SeqCst)
    }

    /// One atomic load; never waits on a refresh.
    pub fn snapshot(&self) -> Arc<CatalogSnapshot> {
        self.current.load_full()
    }

    /// Claims the providers of `sources` whose retry time has passed (on the catalog's clock), for one listing of them:
    /// each is given the listing deadline to answer, its retry time moved to then, so a reader handed the catalog meanwhile
    /// is told when the answer can be there and no other reader claims it again.
    pub fn claim_overdue(&self, sources: &[ModelSource]) -> Vec<ModelSource> {
        let _publishing = self.publish_lock.lock().unwrap_or_else(PoisonError::into_inner);
        let now = (self.now_ms)();
        let current = self.current.load_full();
        let overdue = |source: &&ModelSource| matches!(current.status.get(source.provider()), Some(ProviderStatus::Missing { retry_at, .. } | ProviderStatus::Stale { retry_at, .. }) if now >= *retry_at);
        let claimed: Vec<ModelSource> = sources.iter().filter(overdue).cloned().collect();
        if claimed.is_empty() {
            return claimed;
        }
        let answer_by = now + LIST_DEADLINE.as_millis() as u64;
        let mut status = current.status.clone();
        for source in &claimed {
            if let Some(ProviderStatus::Missing { retry_at, .. } | ProviderStatus::Stale { retry_at, .. }) = status.get_mut(source.provider()) {
                *retry_at = answer_by;
            }
        }
        self.current.store(Arc::new(CatalogSnapshot { generation: current.generation, models: current.models.clone(), status }));
        claimed
    }

    /// Whether the picker should recheck a roster that depends on the live client or account. The source's saved roster still
    /// answers the recheck while both are the ones it was fetched for.
    pub fn revalidates_on_open(source: &ModelSource) -> bool {
        matches!(source.provider().as_str(), "openai-oauth" | "acp-antigravity")
    }

    /// Revalidates providers whose roster currency depends on a live client version, bounded by [`LIST_DEADLINE`] and
    /// coalesced through [`Self::list_bounded`]. Returns `true` when any such source was listed.
    pub async fn revalidate_on_open(&self, sources: &[ModelSource]) -> bool {
        let live: Vec<ModelSource> = sources.iter().filter(|s| Self::revalidates_on_open(s)).cloned().collect();
        if live.is_empty() {
            return false;
        }
        self.refresh_asking(&live, Ask::All).await;
        true
    }

    /// Lists the providers [`Self::claim_overdue`] claimed; their answer is told to the readers as a late answer is.
    pub async fn refresh_claimed(&self, claimed: &[ModelSource]) {
        let listed = self.list_all(claimed, Ask::All).await;
        let before = self.snapshot();
        if self.publish_told(listed).1
            && let Some(landed) = self.landed.load_full()
        {
            landed();
        }
        self.tell_rows_changed_since(&before);
    }

    /// Claims the providers of `sources` that answered and whose rows were fetched [`REVALIDATE_AFTER_MS`] ago or longer (a
    /// roster read from disk keeps the time it was fetched), to be asked again in the background; a claim is followed by no
    /// other for that long, unless the account changed. A provider revalidated on open, or one still failing (its retry is
    /// [`Self::claim_overdue`]'s), is not claimed.
    pub fn claim_revalidation(&self, sources: &[ModelSource]) -> Vec<ModelSource> {
        let now = (self.now_ms)();
        let aged = |at: u64| now.saturating_sub(at) >= REVALIDATE_AFTER_MS;
        let mut last = self.revalidated.lock().unwrap_or_else(PoisonError::into_inner);
        if last.is_some_and(|at| !aged(at)) {
            return Vec::new();
        }
        let current = self.current.load();
        let fetched = self.fetched.lock().unwrap_or_else(PoisonError::into_inner);
        let claimed: Vec<ModelSource> = sources
            .iter()
            .filter(|s| !Self::revalidates_on_open(s) && matches!(current.status.get(s.provider()), Some(ProviderStatus::Ok)))
            .filter(|s| fetched.get(s.provider()).is_some_and(|at| aged(*at)))
            .cloned()
            .map(ModelSource::revalidating)
            .collect();
        if !claimed.is_empty() {
            *last = Some(now);
        }
        claimed
    }

    /// Asks the providers [`Self::claim_revalidation`] claimed again. Only a provider's own complete answer lands, whenever
    /// it comes: a failure, a deadline, an offline floor or a seed keeps the rows shown and says nothing. Whether the rows
    /// changed; the readers are told as of a late answer when they did.
    pub async fn revalidate(&self, claimed: &[ModelSource]) -> bool {
        let provider_answered = |listing: &Listing| matches!(listing, Ok(answer) if answer.complete && answer.reason.is_none());
        let before = self.snapshot();
        let mut listed = self.list_all(claimed, Ask::All).await;
        let (epoch, late) = (listed.epoch, std::mem::take(&mut listed.late));
        listed.entries.retain(|(_, (_, listing), _)| provider_answered(listing));
        if !listed.entries.is_empty() {
            self.publish_told(listed);
        }
        let board = self.board();
        for (source, work) in late {
            let (place, listing) = work.await;
            if provider_answered(&listing) {
                board.publish(Listed::one(epoch, source.provider().clone(), (place, listing), (self.now_ms)()), false);
            }
        }
        let changed = before.models != self.snapshot().models;
        if changed && let Some(landed) = self.landed.load_full() {
            landed();
        }
        board.tell_rows_changed_since(&before);
        changed
    }

    /// Lists every source concurrently and publishes one new snapshot. A
    /// failing source keeps its previous models. Runs off the read path.
    pub async fn refresh(&self, sources: &[ModelSource]) -> RefreshOutcome {
        self.refresh_asking(sources, Ask::All).await
    }

    /// [`refresh`](Self::refresh), asking only the providers `ask` selects.
    pub async fn refresh_asking(&self, sources: &[ModelSource], ask: Ask) -> RefreshOutcome {
        let listed = self.list_all(sources, ask).await;
        self.publish(listed)
    }

    /// [`refresh_asking`](Self::refresh_asking) of the whole catalog: `sources` are every provider it has, so the
    /// models and status of any other (one removed from the registry since) leave the published snapshot.
    pub async fn refresh_whole(&self, sources: &[ModelSource], ask: Ask) -> RefreshOutcome {
        let mut listed = self.list_all(sources, ask).await;
        listed.whole = Some(sources.iter().map(|s| s.provider().clone()).collect());
        self.publish(listed)
    }

    fn board(&self) -> Board {
        Board {
            current: self.current.clone(),
            epoch: self.epoch.clone(),
            publish_lock: self.publish_lock.clone(),
            fetched: self.fetched.clone(),
            rows_changed: self.rows_changed.clone(),
        }
    }

    /// Publishes the refresh, then each listing it stopped waiting for when that one lands, after the refresh's own
    /// publish: the deadline bounds the wait, not whether the answer is kept.
    fn publish(&self, listed: Listed) -> RefreshOutcome {
        self.publish_told(listed).0
    }

    /// [`Self::publish`], and whether the refresh's own answer was published.
    fn publish_told(&self, mut listed: Listed) -> (RefreshOutcome, bool) {
        let (epoch, late, completing) = (listed.epoch, std::mem::take(&mut listed.late), std::mem::take(&mut listed.completing));
        let (outcome, published) = self.board().publish(listed, false);
        for (source, work) in late {
            self.publish_later(epoch, source, Late::Answer(work));
        }
        // Only a partial roster that landed is completed: one overtaken is nobody's to complete.
        for (source, rest, place) in completing.into_iter().filter(|(source, ..)| outcome.refreshed.contains(source.provider())) {
            self.publish_later(epoch, source, Late::Rest(rest, place));
        }
        (outcome, published)
    }

    /// Publishes, through the ordinary publication, what lands after a refresh published: a listing it stopped waiting for,
    /// then the rest of a partial roster (that listing's, or one the refresh published) once what it lacked is there
    /// ([`ModelSource::completed`]). The rest takes the place of the partial roster it completes, so it lands only while no
    /// later result of the provider has; each is told to the readers as a refresh's answer is.
    fn publish_later(&self, epoch: u64, source: ModelSource, late: Late) {
        let (board, now_ms, landed) = (self.board(), self.now_ms.clone(), self.landed.clone());
        tokio::spawn(async move {
            let publish = |listed: Listed, late: bool| {
                let before = board.current.load_full();
                let (outcome, published) = board.publish(listed, late);
                if let Some(landed) = landed.load_full().filter(|_| published) {
                    landed();
                }
                board.tell_rows_changed_since(&before);
                outcome
            };
            let provider = source.provider().clone();
            let (rest, place) = match late {
                Late::Answer(work) => {
                    let (place, listing) = work.await;
                    let rest = listing.as_ref().ok().and_then(|listed| listed.rest.clone());
                    let outcome = publish(Listed::one(epoch, provider.clone(), (place, listing), now_ms()), true);
                    let Some(rest) = rest.filter(|_| outcome.refreshed.contains(&provider)) else { return };
                    (rest, place)
                }
                Late::Rest(rest, place) => (rest, place),
            };
            let Some(whole) = source.completed(&rest).await else { return };
            publish(Listed::one(epoch, provider, (place, Ok(whole.into())), now_ms()), false);
        });
    }

    /// Lists the providers `ask` selects, concurrently. A provider not asked
    /// is absent from the result and keeps its models and status.
    async fn list_all(&self, sources: &[ModelSource], ask: Ask) -> Listed {
        let epoch = self.epoch.load(Ordering::SeqCst);
        let now = (self.now_ms)();
        let current = self.current.load();
        let nobody_answered = !sources.iter().any(|s| matches!(current.status.get(s.provider()), Some(ProviderStatus::Ok | ProviderStatus::Stale { .. })));
        let asked: Vec<ModelSource> = sources
            .iter()
            .filter(|s| match ask {
                Ask::All => true,
                Ask::Due => {
                    nobody_answered
                        || match current.status.get(s.provider()) {
                            None => true,
                            Some(ProviderStatus::Ok) => Self::revalidates_on_open(s),
                            Some(ProviderStatus::Missing { retry_at, .. } | ProviderStatus::Stale { retry_at, .. }) => {
                                Self::revalidates_on_open(s) || now >= *retry_at
                            }
                        }
                }
            })
            // A provider whose status carries a reason is asked itself: its saved roster answering would publish that reason
            // as cleared although the provider said nothing. One shown as what is known with no cause (an empty or seed
            // answer) settles from its saved roster.
            .map(|s| match current.reason(s.provider()) {
                Some(_) => s.clone().bypassing_cache(),
                None => s.clone(),
            })
            .collect();
        let listings = futures::future::join_all(asked.iter().map(|s| async move {
            let (obtained, late) = self.list_bounded(s, epoch).await;
            let rest = obtained.1.as_ref().ok().and_then(|listed| listed.rest.clone()).map(|rest| (s.clone(), rest, obtained.0));
            ((s.provider().clone(), obtained, (self.now_ms)()), late.map(|work| (s.clone(), work)), rest)
        }))
        .await;
        let mut listed = Listed { epoch, entries: Vec::new(), whole: None, late: Vec::new(), completing: Vec::new() };
        for (entry, late, completing) in listings {
            listed.entries.push(entry);
            listed.late.extend(late);
            listed.completing.extend(completing);
        }
        listed
    }
}

impl Board {
    fn tell_rows_changed_since(&self, before: &CatalogSnapshot) {
        if before.models != self.current.load().models
            && let Some(told) = self.rows_changed.load_full()
        {
            told();
        }
    }

    /// `late`: one listing that landed after its refresh published it missing; it replaces only that missing answer,
    /// never a status published since. Per provider, a result lands only while no result obtained after it has landed,
    /// and a saved roster read, which is no answer of the provider, only where no reason stands. Each result that lands
    /// is the provider's rows and status as its listing produced them: the reason is the latest answered listing's, so a
    /// listing that has not answered yet keeps the one that stands. The outcome names only the results that landed; the
    /// flag says whether anything was published.
    fn publish(&self, listed: Listed, late: bool) -> (RefreshOutcome, bool) {
        let nothing = || RefreshOutcome { refreshed: Vec::new(), failed: Vec::new() };
        // Concurrent refreshes each publish a complete snapshot; the later
        // generation number wins. A listing begun before an account change
        // describes the previous account and is not published.
        let mut places = self.publish_lock.lock().unwrap_or_else(PoisonError::into_inner);
        if self.epoch.load(Ordering::SeqCst) != listed.epoch {
            return (nothing(), false);
        }
        let current = self.current.load_full();
        let mut answers = Vec::new();
        for (provider, (place, listing), ended_at) in listed.entries {
            let retry_at = ended_at + RETRY_AFTER_MS;
            answers.push(match listing {
                // Kept in listing order, as Node's catalog keeps it: the picker's sort is not total (duplicate ids,
                // comparator ties), so its answer depends on that order.
                Ok(listed) => {
                    let status = if listed.complete {
                        ProviderStatus::Ok
                    } else {
                        ProviderStatus::Stale { retry_at, reason: listed.reason.as_ref().map(|error| ListingReason::answered(provider.as_str(), error)) }
                    };
                    let fetched_at = listed.saved_at.unwrap_or(ended_at);
                    Landing { provider, place, rows: Some(listed.rows), status, failed: None, saved: listed.saved, fetched_at, effect: listed.on_published }
                }
                Err(Unlisted { error, answered }) => {
                    let reason = if answered {
                        ListingReason::answered(provider.as_str(), &error)
                    } else {
                        current.reason(&provider).filter(|standing| standing.answered).cloned().unwrap_or_else(|| ListingReason::unanswered(&error))
                    };
                    Landing {
                        provider,
                        place,
                        rows: None,
                        status: ProviderStatus::Missing { retry_at, reason },
                        failed: Some(error),
                        saved: false,
                        fetched_at: ended_at,
                        effect: None,
                    }
                }
            });
        }
        if late && !answers.iter().all(|answer| matches!(current.status.get(&answer.provider), Some(ProviderStatus::Missing { .. }))) {
            return (nothing(), false);
        }
        answers.retain(|answer| {
            let overtaken = places.get(&answer.provider).is_some_and(|landed| *landed > answer.place);
            !overtaken && !(answer.saved && current.reason(&answer.provider).is_some())
        });
        if late && answers.is_empty() {
            return (nothing(), false);
        }
        let mut outcome = nothing();
        let mut models = current.models.clone();
        let mut status = current.status.clone();
        for answer in answers {
            match answer.failed {
                Some(error) => outcome.failed.push((answer.provider.clone(), error)),
                None => outcome.refreshed.push(answer.provider.clone()),
            }
            // Only a listing of the current account lands (`callerGeneration === generation`).
            if !answer.saved {
                places.insert(answer.provider.clone(), answer.place);
            }
            // The adapter's state is the published roster's: taken on here, in landing order, and nowhere else.
            if let Some(effect) = answer.effect {
                effect.run();
            }
            if answer.rows.is_some() {
                self.fetched.lock().unwrap_or_else(PoisonError::into_inner).insert(answer.provider.clone(), answer.fetched_at);
            }
            if let Some(rows) = answer.rows
                && models.get(&answer.provider).is_none_or(|prev| prev.as_slice() != rows.as_slice())
            {
                models.insert_shared(answer.provider.clone(), rows);
            }
            status.insert(answer.provider, answer.status);
        }
        if let Some(whole) = &listed.whole {
            if models.keys().any(|provider| !whole.contains(provider)) {
                models.retain(|provider, _| whole.contains(provider));
            }
            status.retain(|provider, _| whole.contains(provider));
        }
        // `publish_lock` serializes every writer (`publish`, `claim_overdue`, `invalidate_accounts`), so one store suffices without re-cloning.
        self.current.store(Arc::new(CatalogSnapshot { generation: current.generation + 1, models, status }));
        (outcome, true)
    }
}
