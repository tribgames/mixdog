//! Fetch and cache of models.dev's `api.json`, as Node's
//! `createCatalogSource` does it (`model-catalog.mjs`):
//!
//! - `GET https://models.dev/api.json`, 10 s for the whole fetch;
//! - cached verbatim in `modelsdev-catalog.json` of the plugin data directory
//!   as `{"fetchedAt":<ms>,"data":<body>}\n`, written atomically under a lock
//!   and best-effort;
//! - a copy younger than 6 h (from disk or a fetch) is served as is; after a
//!   failed fetch the next try waits 60 s and the cached file (however old) is
//!   the fallback;
//! - a copy warmed from disk at boot is stale-ok for immediate reads, and its
//!   `fetchedAt` timestamp decides whether the next load refreshes from the
//!   network (a missing, zero, or future `fetchedAt` counts as stale);
//! - a forced refresh ignores both windows; concurrent loads share one fetch.
//!
//! Nothing here runs on a read path: catalog reads load an `ArcSwap`
//! snapshot, and the layer is applied when the catalog refreshes.
//!
//! The layer is kept beside the cache file as its projection (`<cache file>.projected`): the rows packed
//! ([`ModelsDev::pack`]) with their index, stamped with the content of the cache file their rows were parsed from
//! ([`Stamp::of_bytes`] of the very bytes read or written) and with the build that made them. A start reads the cache file,
//! and when its content is the one a projection by this build was made from, takes the projection's rows and parses
//! nothing; any other cache file is parsed (a first start, an upgrade, a file another process rewrote), and the parsed rows
//! are then packed on the bulk CPU lane and the projection written, the layer taking the packed rows in place as soon as
//! they are made. Two processes racing on the cache file can leave a projection that names content the file no longer
//! holds, never one read as another content's: the next start parses.

use crate::transport::deadlines::abort_signal;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use futures::FutureExt;
use futures::future::BoxFuture;
use futures::future::Shared;
use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::provider::WireRequest;
use mixdog_rt::CpuBulk;
use mixdog_rt::LaneToken;
use tokio_util::sync::CancellationToken;

use super::modelsdev::Kind;
use super::modelsdev::ModelsDev;
use super::modelsdev::Stamp;
use crate::oauth::CredentialIo;
use crate::transport::http::HttpSend;

pub const MODELS_DEV_URL: &str = "https://models.dev/api.json";
pub const MODELS_DEV_CACHE_FILE: &str = "modelsdev-catalog.json";
pub const REFRESH_AFTER: Duration = Duration::from_secs(6 * 60 * 60);
pub const RETRY_AFTER: Duration = Duration::from_secs(60);
const FETCH_DEADLINE: Duration = Duration::from_secs(10);

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

#[derive(Default)]
struct State {
    layer: Option<Arc<ModelsDev>>,
    cache_at: u64,
    /// True when `cache_at` is a recorded non-future fetch timestamp (from disk
    /// or a fetch) and no fetch has failed since; missing, zero, or future disk
    /// timestamps stay false.
    stamped: bool,
    retry_at: u64,
    flight: Option<Shared<BoxFuture<'static, ()>>>,
    /// The latest packing of a parsed layer ([`ModelsDevSource::pack_and_keep`]).
    packing: Option<Shared<BoxFuture<'static, ()>>>,
}

/// The disk copy as a start reads it.
struct Opened {
    layer: Arc<ModelsDev>,
    fetched_at: u64,
    /// The content of the cache file as it was read.
    source: Stamp,
    /// Read from the projection: the rows are packed already.
    packed: bool,
}

pub struct ModelsDevSource {
    http: Arc<dyn HttpSend>,
    url: String,
    path: PathBuf,
    /// The layer's projection file, read in place of the cache file once one made from it exists.
    projection: PathBuf,
    kind: Kind,
    io: CredentialIo,
    /// The overlay's document parser: models.dev's, or LiteLLM's.
    parse: fn(&[u8]) -> Option<ModelsDev>,
    /// Parses the disk cache envelope `{"fetchedAt":...,"data":...}` from one byte slice in a single pass.
    parse_cache: fn(&[u8]) -> Option<(ModelsDev, u64)>,
    label: &'static str,
    state: Mutex<State>,
    /// The lane a parsed layer is packed on ([`Self::pack_on`]); without one, parsed rows stay as they are.
    pack: std::sync::OnceLock<CpuBulk>,
}

pub const LITELLM_URL: &str = "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";
pub const LITELLM_CACHE_FILE: &str = "litellm-catalog.json";

impl ModelsDevSource {
    /// `data_dir` is the plugin data directory.
    pub fn new(http: Arc<dyn HttpSend>, data_dir: PathBuf, io: CredentialIo) -> Arc<Self> {
        Self::with_url(http, MODELS_DEV_URL.to_owned(), data_dir, io)
    }

    pub fn with_url(http: Arc<dyn HttpSend>, url: String, data_dir: PathBuf, io: CredentialIo) -> Arc<Self> {
        let path = data_dir.join(MODELS_DEV_CACHE_FILE);
        Arc::new(Self {
            http,
            url,
            projection: projection_of(&path),
            path,
            kind: Kind::ModelsDev,
            io,
            parse: ModelsDev::parse,
            parse_cache: ModelsDev::parse_cache_slice,
            label: "models.dev ",
            state: Mutex::new(State::default()),
            pack: std::sync::OnceLock::new(),
        })
    }

    /// The LiteLLM price table, fetched and cached under the same rules
    /// (`litellm-catalog.json`, six hours, a one-minute retry after a failure).
    pub fn litellm(http: Arc<dyn HttpSend>, data_dir: PathBuf, io: CredentialIo) -> Arc<Self> {
        let path = data_dir.join(LITELLM_CACHE_FILE);
        Arc::new(Self {
            http,
            url: LITELLM_URL.to_owned(),
            projection: projection_of(&path),
            path,
            kind: Kind::Litellm,
            io,
            parse: ModelsDev::parse_litellm,
            parse_cache: ModelsDev::parse_litellm_cache_slice,
            label: "",
            state: Mutex::new(State::default()),
            pack: std::sync::OnceLock::new(),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Packs every layer this source parses from now on, on `lane`: the bulk CPU lane, as packing is a whole table's
    /// compression and verification, unbounded by any read, and so never takes a thread from the byte-bounded reads a
    /// session open waits on. The first lane given holds.
    pub fn pack_on(&self, lane: CpuBulk) {
        let _ = self.pack.set(lane);
    }

    /// The Anthropic OAuth route's model cache, in the data directory this source caches in.
    pub(super) fn oauth_model_cache(&self) -> super::oauth_cache::OauthModelCache {
        let dir = self.path.parent().map(std::path::Path::to_path_buf).unwrap_or_default();
        super::oauth_cache::OauthModelCache::new(dir, self.io)
    }

    /// The resident layer; no I/O.
    pub fn current(&self) -> Option<Arc<ModelsDev>> {
        self.lock().layer.clone()
    }

    /// When the resident layer was fetched (`cacheAt`); 0 while cold.
    pub(super) fn cache_at(&self) -> u64 {
        self.lock().cache_at
    }

    pub fn retry_pending(&self) -> bool {
        self.lock().retry_at != 0
    }

    /// Opens the disk copy as a read-lane job ([`open_disk`]), waited for when the lane is busy rather than read as no copy.
    /// The transient file buffer drops before the job returns.
    async fn read_disk(&self) -> Option<Opened> {
        let (path, projection, kind, parse_cache) = (self.path.clone(), self.projection.clone(), self.kind, self.parse_cache);
        self.io.read_job(move |lane| Ok(open_disk(lane, &path, &projection, kind, parse_cache))).await.ok().flatten()
    }

    /// Boot: a stale-ok copy from disk; never replaces a layer a fetch
    /// already produced, and stays cold when no usable file exists. A copy with
    /// a non-zero `fetchedAt` not in the future counts toward the 6 h freshness
    /// window.
    pub async fn warm_from_disk(self: &Arc<Self>) {
        if self.current().is_some() {
            return;
        }
        let Some(opened) = self.read_disk().await else { return };
        let adopted = {
            let mut state = self.lock();
            let adopted = state.layer.is_none();
            if adopted {
                let now = now_ms();
                state.layer = Some(opened.layer.clone());
                state.cache_at = if opened.fetched_at == 0 { now } else { opened.fetched_at };
                state.stamped = opened.fetched_at != 0 && opened.fetched_at <= now;
            }
            adopted
        };
        if adopted && !opened.packed {
            self.pack_and_keep(opened.layer, opened.fetched_at, Some(opened.source));
        }
    }

    /// Packs a parsed layer's rows as a bulk CPU job ([`Self::pack_on`]), the layer taking them in place as soon as they are
    /// made, then writes its projection for the next start, stamped `source`: the content the rows were parsed from (none
    /// writes no projection). A projection that is not written leaves the next start to parse the cache file again.
    fn pack_and_keep(self: &Arc<Self>, layer: Arc<ModelsDev>, fetched_at: u64, source: Option<Stamp>) {
        let Some(&lane) = self.pack.get() else { return };
        let this = self.clone();
        let packing = async move {
            let cancel = CancellationToken::new();
            let packed = layer.clone();
            let Ok(job) = lane.submit_wait(&cancel, move |_| packed.pack()).await else { return };
            let (Ok(true), Some(source)) = (job.await, source) else { return };
            let (kind, projection) = (this.kind, this.projection.clone());
            let written = this
                .io
                .write_job(move |lane| {
                    let Some(bytes) = Stamp::build(lane).and_then(|build| layer.projection(kind, fetched_at, source, build)) else { return Ok(()) };
                    let opts = mixdog_statefile::Opts { lock: true, fsync: false, ..mixdog_statefile::Opts::default() };
                    mixdog_statefile::write_file(lane, &projection, &bytes, &opts).map(drop).map_err(std::io::Error::other)
                })
                .await;
            if let Err(error) = written {
                tracing::debug!("[model-catalog] {}projection not written: {error}", this.label);
            }
        }
        .boxed()
        .shared();
        self.lock().packing = Some(packing.clone());
        tokio::spawn(packing);
    }

    /// Whether a layer was parsed (or fetched) and set to be packed: a start that read the projection parsed nothing.
    #[cfg(test)]
    pub(crate) fn packing_started(&self) -> bool {
        self.lock().packing.is_some()
    }

    /// Waits for the latest packing of a parsed layer to end.
    #[cfg(test)]
    pub(crate) async fn packed(&self) {
        let packing = self.lock().packing.clone();
        if let Some(packing) = packing {
            packing.await;
        }
    }

    /// The layer to apply now: the resident one when it is fresh or a retry
    /// is pending, else the result of one shared fetch. Never fails: a failed
    /// fetch falls back to the disk copy, then to whatever is resident.
    pub async fn load(self: &Arc<Self>, force: bool) -> Option<Arc<ModelsDev>> {
        let flight = {
            let mut state = self.lock();
            let now = now_ms();
            let fresh = state.stamped && state.layer.is_some() && now.checked_sub(state.cache_at).is_some_and(|age| age < REFRESH_AFTER.as_millis() as u64);
            if !force && (fresh || now < state.retry_at) {
                return state.layer.clone();
            }
            state
                .flight
                .get_or_insert_with(|| {
                    let this = self.clone();
                    let flight = async move {
                        this.fetch_once().await;
                        this.lock().flight = None;
                    }
                    .boxed()
                    .shared();
                    // The load runs to its end on its own task: a reader that stops waiting (a listing whose console answered
                    // first) never leaves it undriven.
                    tokio::spawn(flight.clone());
                    flight
                })
                .clone()
        };
        flight.await;
        self.current()
    }

    async fn fetch_once(self: &Arc<Self>) {
        match self.fetch().await {
            Ok((layer, body)) => {
                let fetched_at = now_ms();
                let source = self.store_best_effort(fetched_at, body).await;
                {
                    let mut state = self.lock();
                    state.layer = Some(layer.clone());
                    state.cache_at = fetched_at;
                    state.stamped = fetched_at != 0;
                    state.retry_at = 0;
                }
                self.pack_and_keep(layer, fetched_at, source);
            }
            Err(reason) => {
                mixdog_rt::node_stderr!("[model-catalog] {}fetch failed: {reason}", self.label);
                let disk = self.read_disk().await;
                {
                    let mut state = self.lock();
                    state.stamped = false;
                    state.retry_at = now_ms() + RETRY_AFTER.as_millis() as u64;
                    if let Some(opened) = &disk {
                        state.layer = Some(opened.layer.clone());
                        state.cache_at = if opened.fetched_at == 0 { now_ms() } else { opened.fetched_at };
                    }
                }
                if let Some(opened) = disk.filter(|opened| !opened.packed) {
                    self.pack_and_keep(opened.layer, opened.fetched_at, Some(opened.source));
                }
            }
        }
    }

    async fn fetch(&self) -> Result<(Arc<ModelsDev>, Vec<u8>), String> {
        let request = WireRequest { transport: TransportKind::Http1, method: "GET".into(), url: self.url.clone(), headers: Vec::new(), body: Vec::new() };
        // `AbortSignal.timeout(10_000)` over the whole exchange (`model-catalog.mjs:270`).
        let response = self.http.send(request, abort_signal(FETCH_DEADLINE)).await.map_err(|e| e.into_message())?;
        if !response.is_success() {
            return Err(format!("HTTP {}", response.status));
        }
        let body = response.read_all().await.map(|r| r.body).map_err(|e| e.into_message())?;
        // The parse of ~8 MB runs as a lane job.
        let parse = self.parse;
        let job = self.io.read.submit(&CancellationToken::new(), move |_| parse(&body).map(|layer| (Arc::new(layer), body))).map_err(|e| e.to_string())?;
        job.await.map_err(|e| e.to_string())?.ok_or_else(|| "not the catalog document".to_owned())
    }

    /// The body is stored verbatim: it already parsed. Not flushed: a copy the power took, or left unreadable, is fetched again.
    /// Answers the stamp of the bytes written, the content the projection made of this body names.
    async fn store_best_effort(&self, fetched_at: u64, body: Vec<u8>) -> Option<Stamp> {
        let path = self.path.clone();
        let job = self
            .io
            .write
            .submit(&CancellationToken::new(), move |lane| {
                let mut out = format!("{{\"fetchedAt\":{fetched_at},\"data\":").into_bytes();
                out.extend_from_slice(&body);
                out.extend_from_slice(b"}\n");
                let opts = mixdog_statefile::Opts { lock: true, fsync: false, ..mixdog_statefile::Opts::default() };
                mixdog_statefile::write_file(lane, &path, &out, &opts).map(|_| Stamp::of_bytes(&out))
            })
            .ok()?;
        match job.await {
            Ok(Ok(stamp)) => Some(stamp),
            Ok(Err(error)) => {
                tracing::debug!("[model-catalog] models.dev cache not written: {error}");
                None
            }
            Err(_) => None,
        }
    }
}

/// `<cache file>.projected`.
fn projection_of(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".projected");
    PathBuf::from(name)
}

/// The disk copy as a start reads it (blocking file I/O): the cache file, and in place of its parse the projection made from
/// exactly its content by this build, when one is whole. `None` when there is no readable cache file. The cache file's
/// bytes drop before the job returns.
fn open_disk<P: mixdog_fsio::ReadProof>(
    proof: &P,
    path: &Path,
    projection: &Path,
    kind: Kind,
    parse_cache: fn(&[u8]) -> Option<(ModelsDev, u64)>,
) -> Option<Opened> {
    let bytes = mixdog_fsio::read(proof, path).ok()?;
    let source = Stamp::of_bytes(&bytes);
    let stored = Stamp::build(proof).and_then(|build| ModelsDev::from_projection(&mixdog_fsio::read(proof, projection).ok()?, kind, source, build));
    if let Some((layer, fetched_at)) = stored {
        return Some(Opened { layer: Arc::new(layer), fetched_at, source, packed: true });
    }
    let (layer, fetched_at) = parse_cache(&bytes)?;
    Some(Opened { layer: Arc::new(layer), fetched_at, source, packed: false })
}

#[allow(clippy::disallowed_methods, reason = "the body of a lane job")]
pub(super) fn read_file(path: &std::path::Path) -> Option<Vec<u8>> {
    std::fs::read(path).ok()
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "fixture files are written and read directly")]
mod tests {
    use super::*;
    use crate::catalog::CatalogSnapshot;
    use crate::catalog::CatalogTraits;
    use crate::catalog::ModelSource;
    use crate::catalog::ModelTraits;
    use crate::catalog::ProviderCatalog;
    use crate::providers::compat::profile::Wire;
    use crate::transport::http::HttpResponse;
    use crate::transport::testing::Once;
    use async_trait::async_trait;
    use bytes::Bytes;
    use mixdog_core_api::domain::provider::DeliveryState;
    use mixdog_core_api::domain::provider::ErrorKind;
    use mixdog_core_api::domain::provider::ModelListing;
    use mixdog_core_api::domain::provider::ModelRecord as ListedRecord;
    use mixdog_core_api::domain::provider::ProviderError;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

    const API: &str =
        r#"{"anthropic":{"npm":"@ai-sdk/anthropic","models":{"claude-x":{"modalities":{"output":["text"]}},"tts-x":{"modalities":{"output":["audio"]}}}}}"#;

    struct Fake {
        calls: AtomicUsize,
        body: Mutex<Option<&'static str>>,
    }
    #[async_trait]
    impl HttpSend for Fake {
        async fn send(&self, request: WireRequest, _exchange: crate::transport::Exchange) -> Result<HttpResponse, ProviderError> {
            assert_eq!(request.method, "GET");
            self.calls.fetch_add(1, Ordering::SeqCst);
            let Some(body) = *self.body.lock().unwrap() else {
                return Err(ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent));
            };
            Ok(HttpResponse { status: 200, headers: Vec::new(), body: Box::new(Once(Some(Bytes::from_static(body.as_bytes())))) })
        }
    }

    struct Gateway;
    #[async_trait]
    impl ModelListing for Gateway {
        async fn list_models(&self) -> Result<Vec<ListedRecord>, ProviderError> {
            Ok(["claude-x", "tts-x"].map(ListedRecord::new).to_vec())
        }
    }

    fn gateway() -> ModelSource {
        ModelSource::new("gateway".into(), Arc::new(Gateway))
    }

    fn fixture(body: Option<&'static str>) -> (tempfile::TempDir, Arc<Fake>, Arc<ModelsDevSource>) {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let fake = Arc::new(Fake { calls: AtomicUsize::new(0), body: Mutex::new(body) });
        let source = ModelsDevSource::new(fake.clone(), dir.path().to_owned(), CredentialIo { read: tokens.interactive_io, write: tokens.durability_io });
        (dir, fake, source)
    }

    fn cache_text(dir: &tempfile::TempDir) -> String {
        std::fs::read_to_string(dir.path().join(MODELS_DEV_CACHE_FILE)).unwrap()
    }

    #[tokio::test]
    async fn cold_start_with_a_cached_file_serves_metadata_without_the_network() {
        let (dir, fake, source) = fixture(None);
        std::fs::write(dir.path().join(MODELS_DEV_CACHE_FILE), format!("{{\"fetchedAt\":1,\"data\":{API}}}\n")).unwrap();
        let catalog = Arc::new(ProviderCatalog::new(CatalogSnapshot::default()));
        catalog.refresh(&[gateway()]).await;
        let traits = CatalogTraits::new(catalog.clone(), "gateway".into()).with_models_dev(source.clone());
        assert_eq!(traits.catalog_wire("claude-x"), None, "nothing warmed yet");
        source.warm_from_disk().await;
        assert_eq!(traits.catalog_wire("claude-x"), Some(Wire::Messages));
        assert!(catalog.snapshot().models_of(&"gateway".into()).iter().all(|r| r.npm.is_none()), "the layer is read beside the listing, never merged into it");
        assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
        // The disk copy has fetchedAt=1 (older than 6 h), so the next load fetches.
        *fake.body.lock().unwrap() = Some(API);
        source.load(false).await;
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn disk_copy_age_decides_whether_load_fetches() {
        let now = now_ms();
        let stale_at = now.saturating_sub(REFRESH_AFTER.as_millis() as u64 + 1_000);

        // Fresh disk copy (< 6 h): warmed at boot, served with no download; force still fetches.
        let (dir, fake, source) = fixture(Some(API));
        let fresh_at = now.saturating_sub(60_000);
        std::fs::write(dir.path().join(MODELS_DEV_CACHE_FILE), format!("{{\"fetchedAt\":{fresh_at},\"data\":{API}}}\n")).unwrap();
        source.warm_from_disk().await;
        assert!(source.load(false).await.is_some_and(|l| l.find(&"anthropic".into(), "claude-x").is_some()));
        assert_eq!(fake.calls.load(Ordering::SeqCst), 0, "fresh disk copy skips network fetch");
        assert!(source.load(true).await.is_some());
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1, "forced refresh ignores disk freshness");

        // Stale disk copy (>= 6 h): warmed at boot, then refreshed once on first load.
        let (dir, fake, source) = fixture(Some(API));
        std::fs::write(dir.path().join(MODELS_DEV_CACHE_FILE), format!("{{\"fetchedAt\":{stale_at},\"data\":{API}}}\n")).unwrap();
        source.warm_from_disk().await;
        assert_eq!(fake.calls.load(Ordering::SeqCst), 0);
        assert!(source.load(false).await.is_some());
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1, "stale disk copy refreshes");
        assert!(source.load(false).await.is_some());
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1, "refreshed copy stays fresh");

        // Missing or zero fetchedAt: warmed for immediate reads, still refreshed on load.
        let (dir, fake, source) = fixture(Some(API));
        std::fs::write(dir.path().join(MODELS_DEV_CACHE_FILE), format!("{{\"fetchedAt\":0,\"data\":{API}}}\n")).unwrap();
        source.warm_from_disk().await;
        assert!(source.current().is_some());
        assert!(source.load(false).await.is_some());
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1, "zero fetchedAt counts as stale");

        // Future fetchedAt (clock ran ahead): treated as unstamped, warmed for immediate reads, refreshed on load.
        let (dir, fake, source) = fixture(Some(API));
        let future_at = now.saturating_add(REFRESH_AFTER.as_millis() as u64);
        std::fs::write(dir.path().join(MODELS_DEV_CACHE_FILE), format!("{{\"fetchedAt\":{future_at},\"data\":{API}}}\n")).unwrap();
        source.warm_from_disk().await;
        assert!(source.current().is_some());
        assert!(source.load(false).await.is_some());
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1, "future fetchedAt counts as unstamped");

        // Missing disk copy: stays cold at boot, refreshed on first load.
        let (_dir, fake, source) = fixture(Some(API));
        source.warm_from_disk().await;
        assert!(source.current().is_none());
        assert!(source.load(false).await.is_some());
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1, "missing disk copy fetches");
    }

    #[tokio::test]
    async fn refresh_fetches_caches_and_swaps_the_snapshot_atomically() {
        let (dir, fake, source) = fixture(Some(API));
        let catalog = Arc::new(ProviderCatalog::new(CatalogSnapshot::default()));
        let held = catalog.snapshot();
        let sources = vec![gateway()];
        catalog.refresh(&sources).await;
        source.load(false).await;
        // A reader that held the old snapshot is unaffected.
        assert!(held.models_of(&"gateway".into()).is_empty());
        let traits = CatalogTraits::new(catalog.clone(), "gateway".into()).with_models_dev(source.clone());
        assert_eq!(traits.catalog_wire("claude-x"), Some(Wire::Messages));
        assert!(!traits.outputs_text("tts-x"));
        // Cached verbatim in Node's shape.
        let text = cache_text(&dir);
        assert!(text.starts_with("{\"fetchedAt\":") && text.ends_with(&format!("\"data\":{API}}}\n")));
        // Younger than 6 h and fetched remotely: served without a fetch.
        source.load(false).await;
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
        // A forced refresh ignores the window.
        source.load(true).await;
        assert_eq!(fake.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn the_service_applies_the_cached_file_at_start_and_a_fresh_layer_on_refresh() {
        let (dir, fake, source) = fixture(Some(API));
        std::fs::write(dir.path().join(MODELS_DEV_CACHE_FILE), format!("{{\"fetchedAt\":1,\"data\":{API}}}\n")).unwrap();
        let sources = vec![gateway()];
        let service = super::super::CatalogService::cold_start(CatalogSnapshot::default(), sources, source).await;
        assert_eq!(fake.calls.load(Ordering::SeqCst), 0, "cold start never touches the network");
        let outcome = service.refresh().await;
        assert!(outcome.failed.is_empty());
        let traits = service.traits("gateway".into());
        assert_eq!(traits.catalog_wire("claude-x"), Some(Wire::Messages));
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1, "the disk copy was stale, so the refresh fetched");
    }

    #[tokio::test]
    async fn a_failed_fetch_falls_back_to_the_cached_file_and_waits_a_minute() {
        let (dir, fake, source) = fixture(None);
        std::fs::write(dir.path().join(MODELS_DEV_CACHE_FILE), format!("{{\"fetchedAt\":5,\"data\":{API}}}\n")).unwrap();
        let layer = source.load(false).await.expect("disk fallback");
        assert!(layer.find(&"anthropic".into(), "claude-x").is_some());
        assert!(source.retry_pending());
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
        source.load(false).await;
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1, "no retry inside 60 s");
        assert!(source.load(true).await.is_some());
        assert_eq!(fake.calls.load(Ordering::SeqCst), 2, "force ignores the retry window");
    }

    #[tokio::test]
    async fn concurrent_loads_share_one_fetch() {
        let (_dir, fake, source) = fixture(Some(API));
        let (a, b) = tokio::join!(source.load(false), source.load(false));
        assert!(a.is_some() && b.is_some());
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    }

    /// A first run with no disk cache: the listing awaits the load (`await loadModelsDevCatalog()`), then reads the
    /// table through the one lookup the catalog publishes into.
    #[tokio::test]
    async fn the_listing_lookup_loads_the_table_a_cold_catalog_lacks() {
        let (_dir, fake, source) = fixture(Some(API));
        let catalog = super::super::CatalogService::cold_start(CatalogSnapshot::default(), Vec::new(), source).await;
        let lookup = catalog.listing_lookup();
        assert!(lookup.models_dev_models("anthropic").is_none(), "cold: nothing resident yet");
        lookup.load_models_dev().await;
        assert!(lookup.models_dev_models("anthropic").is_some_and(|models| models.contains_key("claude-x")));
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    }

    /// The fetch that outlives its timer is logged as the real Node loader logged it (`sites.modelsDev`): the signal's own text.
    #[tokio::test(start_paused = true)]
    async fn a_fetch_that_outlives_its_timer_reads_as_nodes() {
        use crate::transport::site_probe::{TimingOut, assert_transport, logged};

        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let transport = TimingOut::new();
        let source = ModelsDevSource::new(transport.clone(), dir.path().to_owned(), CredentialIo { read: tokens.interactive_io, write: tokens.durability_io });
        let reason = source.fetch().await.map(|_| ()).expect_err("never answers");
        assert_transport("modelsDev", &transport);
        let logged = logged("modelsDev")[0].to_owned();
        assert_eq!(logged, format!("[model-catalog] models.dev fetch failed: {reason}"));
    }
}
