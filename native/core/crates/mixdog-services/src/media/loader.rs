//! The media model catalog loader (`catalog.mjs` `createMediaModelLoader`): one catalog request in
//! flight per credential, a 24 h cache, and the last successful catalog as the answer while the
//! provider is down. A catalog that is revoked, forbidden or unpaid is never served from the past,
//! and a lane that fell back is not asked again for 60 s. Where the rows come from (credentials,
//! HTTP) and where they are kept (a file per credential) are the [`CatalogSource`] and
//! [`CatalogCache`] the caller supplies.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use serde_json::Value;

use super::catalog::{CatalogFailure, catalog_diagnostic};
use super::catalog_fetch::{PartialCatalog, decode_partial};
use super::lanes::CatalogRows;

const RETRY_MS: i64 = 60_000;

/// What `source(lane)` answers: the credential's cache key and the provider catalog revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub key: String,
    pub revision: String,
    /// `false` for a catalog that has its own cache (the Codex account catalog).
    pub cached: bool,
}

#[async_trait]
pub trait CatalogSource: Send + Sync + 'static {
    /// `source(lane)`: resolves the credential; a missing one fails here.
    async fn target(&self, lane: &str) -> Result<Target, CatalogFailure>;
    /// `target.fetchModels()`: the provider's rows (anything but an array is an invalid answer).
    async fn fetch(&self, lane: &str) -> Result<Value, CatalogFailure>;
}

/// `cache(key)` / `cache(key, stale)`: the catalog saved for a credential. `stale` reads it
/// whatever its age.
#[async_trait]
pub trait CatalogCache: Send + Sync + 'static {
    async fn load(&self, key: &str, stale: bool) -> Option<Vec<Value>>;
    async fn save(&self, key: &str, rows: &[Value]);
}
type Flight = Shared<BoxFuture<'static, Result<CatalogRows, CatalogFailure>>>;

#[derive(Clone)]
struct Retry {
    revision: String,
    at: i64,
    error: CatalogFailure,
    /// What a load answered from a partial catalog, answered again until the window ends.
    answer: Option<CatalogRows>,
}

#[derive(Default)]
struct State {
    pending: HashMap<String, Flight>,
    revisions: HashMap<String, String>,
    retry_after: HashMap<String, Retry>,
}

struct Pending {
    state: Arc<Mutex<State>>,
    key: String,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.state.lock().unwrap().pending.remove(&self.key);
    }
}

pub struct ModelLoader {
    source: Arc<dyn CatalogSource>,
    cache: Arc<dyn CatalogCache>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    state: Arc<Mutex<State>>,
}

/// `staleCatalog(rows, error)`.
fn stale(rows: Vec<Value>, error: &CatalogFailure) -> CatalogRows {
    CatalogRows { rows, warning: Some(format!("Using the last successful model catalog. {}", catalog_diagnostic(error).1)) }
}

/// Revoked credentials and exhausted billing must not look available merely because this account
/// had a successful catalog in the past.
fn allows_stale_fallback(error: &CatalogFailure) -> bool {
    !matches!(error.code.as_deref(), Some("MEDIA_AUTH_REJECTED" | "MEDIA_ACCESS_DENIED" | "MEDIA_BILLING_BLOCKED"))
}

fn partial_warning(partial: &PartialCatalog, kept: bool) -> String {
    let subject = match partial.side.as_str() {
        "video" => "Video models could not be loaded.",
        "voices" => "Speech voices could not be loaded.",
        _ => "Some models could not be loaded.",
    };
    let shown = if kept { " The last ones loaded are shown." } else { "" };
    format!("{subject}{shown} {}", catalog_diagnostic(&partial.error).1)
}

impl ModelLoader {
    pub fn new(source: Arc<dyn CatalogSource>, cache: Arc<dyn CatalogCache>, now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        Self { source, cache, now, state: Arc::default() }
    }

    /// `loadMediaModels(lane)`.
    pub async fn load(&self, lane: &str) -> Result<CatalogRows, CatalogFailure> {
        let Target { key, revision, cached } = self.source.target(lane).await?;
        let (flight, _owner) = {
            let mut state = self.state.lock().unwrap();
            // Joining a load in flight: the guard ends with this block, before any await.
            if let Some(flight) = state.pending.get(&key).cloned() {
                (flight, None)
            } else {
                let changed = state.revisions.get(&key).is_some_and(|known| *known != revision);
                let retry = state.retry_after.get(&key).filter(|retry| retry.revision == revision).cloned();
                let (source, cache, now, shared) = (self.source.clone(), self.cache.clone(), self.now.clone(), self.state.clone());
                let (lane, key_owned) = (lane.to_owned(), key.clone());
                let flight: Flight =
                    async move { Self::resolve(&source, &cache, &now, &shared, &lane, &key_owned, revision, cached, changed, retry).await }.boxed().shared();
                state.pending.insert(key.clone(), flight.clone());
                (flight, Some(Pending { state: self.state.clone(), key }))
            }
        };
        flight.await
    }

    #[allow(clippy::too_many_arguments, reason = "one load's whole input")]
    async fn resolve(
        source: &Arc<dyn CatalogSource>,
        cache: &Arc<dyn CatalogCache>,
        now: &Arc<dyn Fn() -> i64 + Send + Sync>,
        shared: &Arc<Mutex<State>>,
        lane: &str,
        key: &str,
        revision: String,
        cached: bool,
        changed: bool,
        retry: Option<Retry>,
    ) -> Result<CatalogRows, CatalogFailure> {
        if cached {
            // A lane that fell back is not asked again until its window ends, and answers as it did then.
            if let Some(retry) = retry.filter(|retry| now() < retry.at) {
                if let Some(answer) = retry.answer {
                    return Ok(answer);
                }
                if let Some(previous) = cache.load(key, true).await {
                    return Ok(stale(previous, &retry.error));
                }
            }
            if !changed && let Some(rows) = cache.load(key, false).await {
                shared.lock().unwrap().revisions.insert(key.to_owned(), revision);
                return Ok(CatalogRows { rows, warning: None });
            }
        }
        // The request starts on the next turn (`Promise.resolve().then(fetch)`), so a call made
        // right behind this one joins it instead of starting its own.
        tokio::task::yield_now().await;
        enum FetchOutcome {
            Full(Vec<Value>),
            Partial(PartialCatalog),
            Failed(CatalogFailure),
        }
        let outcome = match source.fetch(lane).await {
            Ok(Value::Array(rows)) => FetchOutcome::Full(rows),
            Ok(value) => match decode_partial(&value) {
                Some(partial) => FetchOutcome::Partial(partial),
                None => FetchOutcome::Failed(CatalogFailure::default()),
            },
            Err(error) => FetchOutcome::Failed(error),
        };
        match outcome {
            FetchOutcome::Full(rows) => {
                if cached {
                    cache.save(key, &rows).await;
                }
                let mut state = shared.lock().unwrap();
                state.revisions.insert(key.to_owned(), revision);
                state.retry_after.remove(key);
                Ok(CatalogRows { rows, warning: None })
            }
            FetchOutcome::Partial(partial) => {
                let previous = if cached { cache.load(key, true).await } else { None };
                // Only the side list that failed comes from the last full catalog; the rest is what was just read.
                let previous = previous.filter(|_| allows_stale_fallback(&partial.error));
                let warning = Some(partial_warning(&partial, previous.is_some()));
                let rows = match previous {
                    Some(previous) => partial.completed_from(previous),
                    None => partial.rows.clone(),
                };
                let answer = CatalogRows { rows, warning };
                shared
                    .lock()
                    .unwrap()
                    .retry_after
                    .insert(key.to_owned(), Retry { revision, at: now() + RETRY_MS, error: partial.error.clone(), answer: Some(answer.clone()) });
                Ok(answer)
            }
            // Only this credential's last successful catalog is a safe offline fallback. A
            // successful empty catalog is authoritative, not an outage.
            FetchOutcome::Failed(error) => {
                let previous = if cached { cache.load(key, true).await } else { None };
                match previous {
                    Some(previous) if allows_stale_fallback(&error) => {
                        shared.lock().unwrap().retry_after.insert(key.to_owned(), Retry { revision, at: now() + RETRY_MS, error: error.clone(), answer: None });
                        Ok(stale(previous, &error))
                    }
                    _ => Err(error),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

    use serde_json::json;

    use super::*;
    use crate::media::catalog_fetch::{Auth, CatalogHttp, HttpFailure, HttpReply, fetch_media_model_rows};

    struct SeqHttp(Mutex<VecDeque<Result<HttpReply, HttpFailure>>>);

    #[async_trait]
    impl CatalogHttp for SeqHttp {
        async fn get(&self, _url: &str, _headers: &[(String, String)], _timeout: std::time::Duration) -> Result<HttpReply, HttpFailure> {
            self.0.lock().unwrap().pop_front().expect("unexpected http get")
        }
    }

    struct StubWorld {
        lane: &'static str,
        http: Arc<SeqHttp>,
        fetches: AtomicUsize,
        saved: Mutex<HashMap<String, Vec<Value>>>,
        expired: Mutex<bool>,
    }

    #[async_trait]
    impl CatalogSource for StubWorld {
        async fn target(&self, _lane: &str) -> Result<Target, CatalogFailure> {
            Ok(Target { key: "k".into(), revision: "r1".into(), cached: true })
        }

        async fn fetch(&self, _lane: &str) -> Result<Value, CatalogFailure> {
            self.fetches.fetch_add(1, Ordering::SeqCst);
            let auth = Auth { token: "tok".into(), base_url: "https://gw.example/v1".into(), ..Auth::default() };
            fetch_media_model_rows(self.http.as_ref(), self.lane, &auth).await.map_err(|e| e.failure())
        }
    }

    #[async_trait]
    impl CatalogCache for StubWorld {
        async fn load(&self, key: &str, stale: bool) -> Option<Vec<Value>> {
            if !stale && *self.expired.lock().unwrap() {
                return None;
            }
            self.saved.lock().unwrap().get(key).cloned()
        }

        async fn save(&self, key: &str, rows: &[Value]) {
            self.saved.lock().unwrap().insert(key.to_owned(), rows.to_vec());
            *self.expired.lock().unwrap() = false;
        }
    }

    fn ok_json(body: Value) -> Result<HttpReply, HttpFailure> {
        Ok(HttpReply { status: 200, body: body.to_string() })
    }

    #[tokio::test]
    async fn a_failed_side_list_comes_from_the_cache_while_the_rest_is_read_fresh() {
        let http = Arc::new(SeqHttp(Mutex::new(VecDeque::from([
            ok_json(json!({"data": [{"id": "img-1"}]})),
            ok_json(json!({"data": [{"id": "vid-1"}]})),
            ok_json(json!({"data": [{"id": "img-2"}]})),
            Err(HttpFailure { message: "timeout".into(), timed_out: true }),
        ]))));
        let world = Arc::new(StubWorld { lane: "nano-gpt", http, fetches: AtomicUsize::new(0), saved: Mutex::default(), expired: Mutex::new(false) });
        let loader = ModelLoader::new(world.clone(), world.clone(), Arc::new(|| 1_000_000));

        let initial = loader.load("nano-gpt").await.unwrap();
        assert_eq!(initial.rows.len(), 2);
        assert!(initial.warning.is_none());

        *world.expired.lock().unwrap() = true;
        let degraded = loader.load("nano-gpt").await.unwrap();
        let ids: Vec<&str> = degraded.rows.iter().filter_map(|row| row["id"].as_str()).collect();
        assert_eq!(ids, ["img-2", "vid-1"], "the image list just read, with the last video list");
        assert!(
            degraded
                .warning
                .as_deref()
                .is_some_and(|w| w.contains("Video models could not be loaded. The last ones loaded are shown.") && w.contains("timed out"))
        );
        assert_eq!(world.saved.lock().unwrap()["k"], initial.rows, "cache is not overwritten with partial rows");

        let fetches = world.fetches.load(Ordering::SeqCst);
        assert_eq!(loader.load("nano-gpt").await.unwrap().rows, degraded.rows, "the retry window answers as the fallback did");
        assert_eq!(world.fetches.load(Ordering::SeqCst), fetches, "nothing is read again inside the window");
    }

    #[tokio::test]
    async fn failed_xai_voices_without_cache_warns_and_is_not_cached() {
        let http = Arc::new(SeqHttp(Mutex::new(VecDeque::from([
            ok_json(json!({"data": [{"id": "grok-imagine-image"}]})),
            Ok(HttpReply { status: 503, body: String::new() }),
            ok_json(json!({"data": [{"id": "grok-imagine-image"}]})),
            ok_json(json!({"voices": [{"voice_id": "eve", "name": "Eve"}]})),
        ]))));
        let world = Arc::new(StubWorld { lane: "xai", http, fetches: AtomicUsize::new(0), saved: Mutex::default(), expired: Mutex::new(false) });
        let clock = Arc::new(AtomicI64::new(1_000_000));
        let now = clock.clone();
        let loader = ModelLoader::new(world.clone(), world.clone(), Arc::new(move || now.load(Ordering::SeqCst)));

        let partial = loader.load("xai").await.unwrap();
        assert_eq!(partial.rows, vec![json!({"id": "grok-imagine-image"})]);
        assert!(partial.warning.as_deref().is_some_and(|w| w.contains("Speech voices could not be loaded")));
        assert!(!world.saved.lock().unwrap().contains_key("k"), "partial catalog must not be cached");

        clock.fetch_add(RETRY_MS, Ordering::SeqCst);
        let recovered = loader.load("xai").await.unwrap();
        assert_eq!(recovered.rows.len(), 2);
        assert!(recovered.warning.is_none());
        assert_eq!(world.saved.lock().unwrap()["k"].len(), 2);
    }
}
