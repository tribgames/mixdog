//! The provider catalog of the composition (WP-AI-CORE): `ModelsDevSource` and `CatalogService`
//! cold-started from disk without the network, refreshed on the core ticker at Node's cadence.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::time::Duration;
use std::time::Instant;

use mixdog_ai::catalog::CatalogService;
use mixdog_ai::catalog::CatalogSnapshot;
use mixdog_ai::catalog::ModelSource;
use mixdog_ai::catalog::REFRESH_AFTER;
use mixdog_ai::oauth::CredentialIo;
use mixdog_ai::transport::http::HttpSend;
use mixdog_ai::transport::link::ReqwestLink;
use mixdog_core_api::domain::keepalive::KeepaliveSchedule;
use mixdog_core_domains::domains::ai_admin::model_warmup::WarmupGates;
use mixdog_core_domains::domains::ai_admin::model_warmup::WarmupMarks;

use crate::setup_host::TracedMarks;
use mixdog_rt::LaneToken;
use mixdog_rt::LaneTokens;
use mixdog_rt::TaskClass;
use mixdog_rt::TimerHandle;
use tokio_util::sync::CancellationToken;

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error("building the catalog HTTP client: {0}")]
    Http(reqwest::Error),
}

/// The catalog service and its warm-up loop.
pub struct CatalogHost {
    service: Arc<CatalogService>,
    warmup: Arc<CatalogWarmup>,
}

impl CatalogHost {
    pub fn service(&self) -> &Arc<CatalogService> {
        &self.service
    }

    /// The warm-up loop: the composition binds its busy probe, and the sessions' busy-state changes wake it.
    pub fn warmup(&self) -> &Arc<CatalogWarmup> {
        &self.warmup
    }

    /// Disarms the warm-up timer; a refresh already running finishes.
    pub fn stop(&self) {
        self.warmup.stop();
    }
}

/// The catalog's HTTP client: the real one, for the daemon. A composition takes it as a port so a test hands in a fake and
/// never reaches a network.
pub fn production_http() -> Result<Arc<dyn HttpSend>, CatalogError> {
    Ok(Arc::new(ReqwestLink::new(&KeepaliveSchedule::SPEC, false).map_err(CatalogError::Http)?))
}

/// `sources` are the model listings built from the full provider config (empty until the config
/// domain supplies it). The cold start reads no network; the first warm-up runs at Node's boot
/// delay (`modelCatalogWarmupDelayMs`) and refreshes both price tables, through `http`, when their
/// disk copies are missing or older than six hours, then every six hours.
pub async fn build_catalog(tokens: &LaneTokens, data_dir: &Path, sources: Vec<ModelSource>, http: Arc<dyn HttpSend>) -> Result<CatalogHost, CatalogError> {
    let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let initial = read_snapshot(tokens, data_dir.join("catalogs").join("snapshot.json")).await;
    let service = Arc::new(CatalogService::composed(initial, sources, http, data_dir.to_path_buf(), io, tokens.cpu_bulk).await);
    // Armed by the boot (`WarmupSchedulers::schedule_model_catalog_warmup`, `boot/session.mjs:124`).
    let warmup = CatalogWarmup::new(Arc::new(MetadataRefresh(service.clone())));
    Ok(CatalogHost { service, warmup })
}

/// Arms the first warm-up (`scheduleModelCatalogWarmup()`); switched off, the skip is marked. Its refresh is the metadata
/// tables' only (`warmCatalogsInBackground`): the providers' listings are the readiness' startup refresh and its 24 h
/// timer, so nothing waits on this one.
pub(crate) fn arm_first_warm(warmup: &Arc<CatalogWarmup>, env: &dyn Fn(&str) -> Option<String>) {
    match first_warm_delay(env) {
        Some(delay) => warmup.arm(delay),
        None => warmup.marks().profile("model-catalog:warm-skipped", Some(serde_json::json!({ "reason": "disabled" }))),
    }
}

/// `warmCatalogsInBackground()`: the warm-up's refresh.
#[async_trait::async_trait]
pub trait CatalogRefresh: Send + Sync {
    async fn warm(&self) -> Result<(), String>;
}

/// The catalog service's metadata tables, then the audit of the cached routes' prices. A table that fails to load keeps
/// its last rows and retries on its own schedule, so the refresh itself does not fail.
pub struct MetadataRefresh(pub Arc<CatalogService>);

#[async_trait::async_trait]
impl CatalogRefresh for MetadataRefresh {
    async fn warm(&self) -> Result<(), String> {
        self.0.refresh_metadata().await;
        self.0.audit_cached_pricing();
        Ok(())
    }
}

/// `warmup/catalog-warmup.mjs`: the first warm-up runs `modelCatalogWarmupDelayMs` after boot
/// (`MIXDOG_MODEL_CATALOG_WARMUP_DELAY_MS`, default 200, 0 to 60 000) unless
/// `MIXDOG_DISABLE_MODEL_CATALOG_WARMUP` turns the loop off.
fn first_warm_delay(env: &dyn Fn(&str) -> Option<String>) -> Option<Duration> {
    const DEFAULT_MS: f64 = 200.0;
    let disabled =
        env("MIXDOG_DISABLE_MODEL_CATALOG_WARMUP").is_some_and(|raw| matches!(mixdog_js::js_trim(&raw).to_lowercase().as_str(), "1" | "true" | "yes" | "on"));
    if disabled {
        return None;
    }
    // `envDelayMs`: unset or empty keeps the default; a non-number too; the rest is floored and clamped.
    let ms = match env("MIXDOG_MODEL_CATALOG_WARMUP_DELAY_MS").filter(|raw| !raw.is_empty()).map(|raw| mixdog_js::string_to_number(&raw)) {
        Some(n) if n.is_finite() => n.floor().clamp(0.0, 60_000.0),
        _ => DEFAULT_MS,
    };
    Some(Duration::from_millis(ms as u64))
}

/// `timers.modelCatalogWarmupTimer`.
const SLOT: &str = "modelCatalogWarmupTimer";

#[derive(Default)]
struct WarmState {
    timer: Option<TimerHandle>,
    /// The warm-up found the runtime busy and waits for `wake` (`park`), not polling.
    parked: bool,
    closed: bool,
}

/// The model catalog warm-up loop (`warmup/catalog-warmup.mjs`, with `timer-arm.mjs`): one warm-up after the boot delay,
/// deferred while a turn runs or a session is being created and woken when that settles, then the next one `REFRESH_AFTER`
/// after it finishes (a failed refresh waits for the regular cycle too). A warm-up refreshes the LiteLLM and models.dev
/// tables and then audits the cached routes' prices (`warmCatalogsInBackground`); the providers' listings are not its.
pub struct CatalogWarmup {
    refresh: Arc<dyn CatalogRefresh>,
    /// The runtime's gates, which only exist once the session directory does; until then nothing is busy or closing.
    gates: OnceLock<Arc<dyn WarmupGates>>,
    state: Mutex<WarmState>,
}

impl CatalogWarmup {
    pub(crate) fn new(refresh: Arc<dyn CatalogRefresh>) -> Arc<Self> {
        Arc::new(Self { refresh, gates: OnceLock::new(), state: Mutex::new(WarmState::default()) })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, WarmState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Binds the runtime's gates (busy probe, close, marks).
    pub fn bind_gates(&self, gates: Arc<dyn WarmupGates>) {
        if self.gates.set(gates).is_err() {
            panic!("the catalog warm-up's gates are bound once");
        }
    }

    /// The bound gates' marks; a debug trace before they are bound.
    fn marks(&self) -> &dyn WarmupMarks {
        match self.gates.get() {
            Some(gates) => gates.as_ref(),
            None => &TracedMarks,
        }
    }

    fn closing(&self) -> bool {
        self.state().closed || self.gates.get().is_some_and(|gates| gates.closing())
    }

    /// `arm`: one pending timer, none once the runtime is closing.
    pub(crate) fn arm(self: &Arc<Self>, delay: Duration) {
        if self.closing() {
            return;
        }
        let mut state = self.state();
        if state.timer.is_some() {
            return;
        }
        let this = self.clone();
        state.timer = Some(mixdog_rt::ticker().register(Instant::now() + delay, move || this.on_timer()));
        drop(state);
        self.marks().armed(SLOT, delay);
    }

    /// `timers.modelCatalogWarmupTimer` is set.
    pub fn pending(&self) -> bool {
        self.state().timer.is_some()
    }

    fn on_timer(self: &Arc<Self>) {
        self.marks().running(SLOT, true);
        self.state().timer = None;
        if self.closing() {
            self.marks().running(SLOT, false);
            return;
        }
        {
            let mut state = self.state();
            // The check and the park are one step, so a wake cannot fall between them.
            if let Some(reason) = self.gates.get().and_then(|gates| gates.busy()) {
                state.parked = true;
                drop(state);
                self.marks().profile("model-catalog:warm-deferred", Some(serde_json::json!({ "reason": reason })));
                self.marks().running(SLOT, false);
                return;
            }
        }
        let this = self.clone();
        mixdog_rt::spawn("catalog.refresh", TaskClass::Work, async move {
            // A failed refresh waits for the regular cycle too.
            match this.refresh.warm().await {
                Ok(()) => this.marks().profile("model-catalog:warm-ready", None),
                Err(error) => this.marks().profile("model-catalog:warm-failed", Some(serde_json::json!({ "error": error }))),
            }
            this.arm(REFRESH_AFTER);
            this.marks().running(SLOT, false);
        });
    }

    /// `rt.wakeDeferredWarmups()`: the busy state changed (a turn started or ended, a session create settled); a parked
    /// warm-up re-checks once, on its own tick.
    pub fn wake(self: &Arc<Self>) {
        let parked = std::mem::take(&mut self.state().parked);
        if parked {
            self.arm(Duration::ZERO);
        }
    }

    fn stop(&self) {
        let mut state = self.state();
        state.closed = true;
        state.parked = false;
        if let Some(handle) = state.timer.take() {
            let _ = handle.cancel();
        }
    }
}
/// The snapshot restored from disk; a missing or unparsable cache is the empty catalog.
#[allow(clippy::disallowed_methods, reason = "runs as an interactive-io lane job")]
async fn read_snapshot(tokens: &LaneTokens, path: PathBuf) -> CatalogSnapshot {
    let Ok(job) = tokens.interactive_io.submit(&CancellationToken::new(), move |_lane| std::fs::read(path)) else {
        return CatalogSnapshot::default();
    };
    job.await.ok().and_then(Result::ok).and_then(|bytes| CatalogSnapshot::from_json(&bytes)).unwrap_or_default()
}
