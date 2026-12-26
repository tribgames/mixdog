//! One logical fetch: an HTTP attempt (with one retry on a transient failure),
//! then the optional render stage, all inside one budget. Pages on the same host
//! take turns with a short gap; other hosts never wait on them.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

use async_trait::async_trait;
use mixdog_rt::CancelView;
use url::Url;

use super::error::FetchError;
use super::error::FetchKind;
use super::extract::assert_readable;
use super::http::DocumentBody;
use super::http::Fetcher;
use super::http::HopOutcome;
use super::http::Redirect;
use super::http::Session;
use super::http::meta_refresh_target;

const RETRY_FLOOR: Duration = Duration::from_millis(400);
const HOST_INTERVAL: Duration = Duration::from_millis(250);
const MAX_META_REFRESH: usize = 3;
pub const HTTP_STAGE: &str = "http";
pub const RENDER_STAGE: &str = "puppeteer";

#[derive(Clone, Debug)]
pub struct BinaryPayload {
    pub mime: String,
    pub bytes: Vec<u8>,
}

/// What a stage produced.
#[derive(Clone, Debug, Default)]
pub struct StagePage {
    pub url: String,
    pub title: String,
    pub content: String,
    pub extractor: String,
    /// `Extracted::format`, `content_type` and `excerpt`: they only size the cache entry.
    pub format: String,
    pub content_type: String,
    pub excerpt: String,
    pub excerpt_json_len: usize,
    /// Node's `redirects`: the HTTP stage records them (an empty list included), the browser
    /// stage has none.
    pub redirects: Option<Vec<Redirect>>,
    /// The HTTP response body exceeded `MAX_BODY_BYTES` and was cut at the cap.
    pub truncated: bool,
    /// Cookies were set during the fetch chain; never shared under another URL's cache key.
    pub has_cookies: bool,
    /// Present for non-text responses whose raw bytes are saved to session storage.
    pub binary: Option<BinaryPayload>,
}

/// Resolves a cookieless redirect hop against the shared cache and in-flight table so each
/// final URL in a batch is fetched at most once.
#[async_trait]
pub trait HopResolver: Send + Sync {
    async fn resolve(&self, from: &str, target: &Url, hops: usize) -> Result<Option<StagePage>, FetchError>;
}

/// The browser-rendered stage (implemented over the core CDP client).
#[async_trait]
pub trait PageRenderer: Send + Sync {
    async fn render(&self, url: &Url, budget: Duration) -> Result<StagePage, FetchError>;
}

#[derive(Clone, Debug)]
pub struct Failure {
    pub extractor: String,
    pub error: String,
    pub code: String,
    pub status: Option<u16>,
}

#[derive(Clone, Debug)]
pub struct Attempt {
    pub stage: String,
    pub ok: bool,
    pub elapsed_ms: u128,
    pub code: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Page {
    pub url: String,
    pub title: String,
    pub content: String,
    pub extractor: String,
    pub format: String,
    pub content_type: String,
    pub excerpt: String,
    pub excerpt_json_len: usize,
    pub redirects: Option<Vec<Redirect>>,
    pub truncated: bool,
    pub has_cookies: bool,
    pub binary: Option<BinaryPayload>,
    pub failures: Vec<Failure>,
    pub attempts: Vec<Attempt>,
}

impl Page {
    /// A page read back from a cached `{ tool: 'web_fetch', ...page }` payload, which may have
    /// been written by Node; `None` when it lacks the fields a result needs.
    pub(super) fn from_node(payload: &serde_json::Value) -> Option<Self> {
        let text = |key: &str| payload.get(key).and_then(serde_json::Value::as_str).map(str::to_string);
        let failures = failures_from_node(payload.get("failures")?.as_array()?)?;
        let attempts = attempts_from_node(payload.get("attempts")?.as_array()?)?;
        let redirects = match payload.get("redirects") {
            Some(serde_json::Value::Array(hops)) => Some(redirects_from_node(hops)?),
            _ => None,
        };
        let excerpt = text("excerpt").unwrap_or_default();
        Some(Self {
            url: text("url")?,
            title: text("title").unwrap_or_default(),
            content: text("content")?,
            extractor: text("extractor").unwrap_or_default(),
            format: text("format").unwrap_or_default(),
            content_type: text("contentType").unwrap_or_default(),
            excerpt_json_len: mixdog_js::utf16_len(&mixdog_js::json_stringify(&serde_json::json!(excerpt))),
            excerpt,
            redirects,
            truncated: payload.get("truncated").and_then(serde_json::Value::as_bool).unwrap_or(false),
            has_cookies: false,
            binary: None,
            failures,
            attempts,
        })
    }

    pub(super) fn to_stage(&self) -> StagePage {
        StagePage {
            url: self.url.clone(),
            title: self.title.clone(),
            content: self.content.clone(),
            extractor: self.extractor.clone(),
            format: self.format.clone(),
            content_type: self.content_type.clone(),
            excerpt: self.excerpt.clone(),
            excerpt_json_len: self.excerpt_json_len,
            redirects: self.redirects.clone(),
            truncated: self.truncated,
            has_cookies: self.has_cookies,
            binary: self.binary.clone(),
        }
    }
}

fn failures_from_node(items: &[serde_json::Value]) -> Option<Vec<Failure>> {
    items
        .iter()
        .map(|item| {
            Some(Failure {
                extractor: item.get("extractor")?.as_str()?.to_string(),
                error: item.get("error")?.as_str()?.to_string(),
                code: item.get("code").and_then(serde_json::Value::as_str).unwrap_or_default().to_string(),
                status: item.get("status").and_then(serde_json::Value::as_u64).and_then(|n| u16::try_from(n).ok()),
            })
        })
        .collect()
}

fn attempts_from_node(items: &[serde_json::Value]) -> Option<Vec<Attempt>> {
    items
        .iter()
        .map(|item| {
            Some(Attempt {
                stage: item.get("stage")?.as_str()?.to_string(),
                ok: item.get("status")?.as_str()? == "success",
                elapsed_ms: u128::from(item.get("elapsedMs").and_then(serde_json::Value::as_u64).unwrap_or(0)),
                code: item.get("code").and_then(serde_json::Value::as_str).map(str::to_string),
            })
        })
        .collect()
}

fn redirects_from_node(hops: &[serde_json::Value]) -> Option<Vec<Redirect>> {
    hops.iter()
        .map(|hop| {
            Some(Redirect {
                url: hop.get("url")?.as_str()?.to_string(),
                status: hop.get("status").and_then(serde_json::Value::as_u64).and_then(|n| u16::try_from(n).ok()),
                location: hop.get("location")?.as_str()?.to_string(),
            })
        })
        .collect()
}

#[derive(Clone, Debug)]
pub struct PipelineFailure {
    pub error: FetchError,
    pub code: &'static str,
}

#[derive(Default)]
struct Trace {
    failures: Vec<Failure>,
    attempts: Vec<Attempt>,
}

struct HostGate {
    /// Queues same-host callers in turn.
    turn: mixdog_rt::Gate,
    /// When the next operation on the host may start; held for an instruction, never across an await.
    ready_at: Mutex<Instant>,
}

#[derive(Default)]
pub struct HostPacer {
    hosts: Mutex<HashMap<String, Arc<HostGate>>>,
}

impl HostPacer {
    fn gate(&self, host: &str) -> Arc<HostGate> {
        let mut hosts = self.hosts.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(gate) = hosts.get(host) {
            return gate.clone();
        }
        // Idle hosts whose gap has passed carry no state worth keeping.
        hosts.retain(|_, gate| {
            Arc::strong_count(gate) > 1 || gate.turn.is_busy() || *gate.ready_at.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) > Instant::now()
        });
        let gate = Arc::new(HostGate { turn: mixdog_rt::Gate::new(), ready_at: Mutex::new(Instant::now()) });
        hosts.insert(host.to_string(), gate.clone());
        gate
    }

    /// Runs `operation` once it is this caller's turn on `host`.
    async fn run<T>(&self, host: &str, operation: impl std::future::Future<Output = Result<T, FetchError>>) -> Result<T, FetchError> {
        let gate = self.gate(host);
        gate.turn
            // Node's pacer has no shutdown; the caller's own cancel (`Pipeline::run`) ends the wait and the operation.
            .run(&mixdog_rt::CancellationToken::new(), async {
                let ready_at = *gate.ready_at.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                mixdog_rt::time::sleep_until(tokio::time::Instant::from_std(ready_at)).await;
                let result = operation.await;
                let mut next = Instant::now() + HOST_INTERVAL;
                if let Err(error) = &result
                    && let Some(asked) = Instant::now().checked_add(error.retry_after)
                {
                    next = next.max(asked);
                }
                *gate.ready_at.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = next;
                result
            })
            .await
            .unwrap_or_else(|_| Err(FetchError::new(FetchKind::Cancelled, "fetch cancelled")))
    }
}

/// What ends a run early: the caller's cancel and the total deadline.
struct Cut<'a> {
    deadline: Instant,
    budget: Duration,
    cancel: &'a CancelView,
}

impl Cut<'_> {
    /// Node's attempt failure for the abort reason: a caller's reason is a plain error (`NETWORK_ERROR`); an abort
    /// without one is the platform's `AbortError` (`FETCH_CANCELLED`).
    fn aborted(&self) -> FetchError {
        match self.cancel.reason() {
            Some(reason) => FetchError::new(FetchKind::Network, reason.to_string()),
            None => FetchError::new(FetchKind::Cancelled, "This operation was aborted"),
        }
    }

    fn total(&self) -> FetchError {
        FetchError::new(FetchKind::Timeout, format!("Fetch exceeded {}ms total budget", self.budget.as_millis()))
    }
}

pub struct Pipeline {
    fetcher: Arc<Fetcher>,
    renderer: Option<Arc<dyn PageRenderer>>,
    pacer: HostPacer,
}

fn retryable_status(status: u16) -> bool {
    matches!(status, 408 | 429 | 500 | 502 | 503 | 504)
}

impl Pipeline {
    pub fn new(fetcher: Arc<Fetcher>, renderer: Option<Arc<dyn PageRenderer>>) -> Self {
        Self { fetcher, renderer, pacer: HostPacer::default() }
    }

    /// Runs the stages within `budget`. A caller cancel or the total deadline cuts the running attempt, which is
    /// traced with the cut (Node aborts the stage with the abort reason); the run then fails with that reason.
    pub async fn run_with_resolver(
        &self,
        url: &Url,
        budget: Duration,
        cancel: &CancelView,
        hops: usize,
        resolver: Option<&dyn HopResolver>,
    ) -> Result<Page, PipelineFailure> {
        let cut = Cut { deadline: Instant::now() + budget, budget, cancel };
        let mut trace = Trace::default();
        let outcome = self.run_stages(url, &cut, &mut trace, hops, resolver).await;
        match outcome {
            Ok(page) => Ok(Page { failures: trace.failures, attempts: trace.attempts, ..page }),
            Err(mut error) => {
                if cancel.is_cancelled() {
                    error = FetchError::new(FetchKind::Cancelled, cut.aborted().message);
                } else if Instant::now() >= cut.deadline
                    // The last stage's budget ends with the total one; a stage cut off at the deadline is the
                    // total deadline.
                    || (error.kind == FetchKind::StageTimeout && Instant::now() + Duration::from_millis(10) >= cut.deadline)
                {
                    error = cut.total();
                }
                Err(PipelineFailure { code: error.code(), error })
            }
        }
    }

    async fn run_stages(&self, url: &Url, cut: &Cut<'_>, trace: &mut Trace, hops: usize, resolver: Option<&dyn HopResolver>) -> Result<Page, FetchError> {
        let deadline = cut.deadline;
        let mut last: Option<FetchError> = None;
        for retry in 0..2 {
            match self.attempt(HTTP_STAGE, url, cut, trace, hops, resolver).await {
                Ok(page) => return Ok(page),
                Err(error) => {
                    if cut.cancel.is_cancelled() || Instant::now() >= deadline {
                        return Err(error);
                    }
                    // Policy blocks and Cloudflare challenges cannot be solved by retries or the browser render stage.
                    if matches!(error.kind, FetchKind::Policy | FetchKind::Challenge) {
                        return Err(error);
                    }
                    if let Some(status) = error.status
                        && !retryable_status(status)
                        && status != 403
                    {
                        return Err(error);
                    }
                    let transient = error.kind == FetchKind::NetworkTransient || error.status.is_some_and(retryable_status);
                    let delay = error.retry_after.max(RETRY_FLOOR);
                    if !transient || retry == 1 {
                        last = Some(error);
                        break;
                    }
                    if Instant::now().checked_add(delay).is_none_or(|at| at >= deadline) {
                        return Err(error);
                    }
                    last = Some(error);
                    tokio::select! {
                        () = cut.cancel.cancelled() => return Err(cut.aborted()),
                        () = mixdog_rt::time::sleep(delay) => {}
                    }
                }
            }
        }
        let last = last.expect("the loop exits with an error");
        // Rendering does not fix a rate limit or a failing upstream server.
        if last.status.is_some_and(|status| status != 403) {
            return Err(last);
        }
        if self.renderer.is_none() {
            return Err(last);
        }
        self.attempt(RENDER_STAGE, url, cut, trace, hops, None).await
    }

    async fn attempt(
        &self,
        stage: &'static str,
        url: &Url,
        cut: &Cut<'_>,
        trace: &mut Trace,
        hops: usize,
        resolver: Option<&dyn HopResolver>,
    ) -> Result<Page, FetchError> {
        // An attempt that never starts is not traced.
        if cut.cancel.is_cancelled() {
            return Err(cut.aborted());
        }
        if Instant::now() >= cut.deadline {
            return Err(cut.total());
        }
        let deadline = cut.deadline;
        let started = Instant::now();
        let remaining = deadline.saturating_duration_since(Instant::now());
        let budget = if stage == HTTP_STAGE {
            Duration::from_millis(12_000.min((remaining.as_millis() as f64 * 0.45).floor() as u64).max(1))
        } else {
            remaining.max(Duration::from_millis(1))
        };
        let work = async {
            let page = mixdog_rt::time::timeout(budget, self.execute(stage, url, budget, hops, resolver))
                .await
                .map_err(|_| FetchError::new(FetchKind::StageTimeout, format!("{stage} timed out")))??;
            if page.binary.is_none() {
                assert_readable(&page.content)?;
            }
            Ok(page)
        };
        // Node's abort wins over a stage result arriving in the same tick; a stage budget ending with the total one
        // fires first (its timer was armed later but due at the same instant, and the stage reports it).
        let result = tokio::select! {
            biased;
            () = cut.cancel.cancelled() => Err(cut.aborted()),
            result = work => result,
            () = mixdog_rt::time::sleep_until(mixdog_rt::time::Instant::from_std(deadline)) => Err(cut.total()),
        };
        let elapsed_ms = started.elapsed().as_millis();
        match result {
            Ok(page) => {
                trace.attempts.push(Attempt { stage: stage.to_string(), ok: true, elapsed_ms, code: None });
                Ok(Page {
                    url: page.url,
                    title: page.title,
                    content: page.content,
                    extractor: page.extractor,
                    format: page.format,
                    content_type: page.content_type,
                    excerpt: page.excerpt,
                    excerpt_json_len: page.excerpt_json_len,
                    redirects: page.redirects,
                    truncated: page.truncated,
                    has_cookies: page.has_cookies,
                    binary: page.binary,
                    failures: Vec::new(),
                    attempts: Vec::new(),
                })
            }
            Err(error) => {
                trace.failures.push(Failure {
                    extractor: stage.to_string(),
                    error: error.message.clone(),
                    code: error.code().to_string(),
                    status: error.status,
                });
                trace.attempts.push(Attempt { stage: stage.to_string(), ok: false, elapsed_ms, code: Some(error.code().to_string()) });
                Err(error)
            }
        }
    }

    async fn execute(
        &self,
        stage: &'static str,
        url: &Url,
        budget: Duration,
        hops: usize,
        resolver: Option<&dyn HopResolver>,
    ) -> Result<StagePage, FetchError> {
        match (stage, &self.renderer) {
            (RENDER_STAGE, Some(renderer)) => {
                let host = url.host_str().unwrap_or_default().to_string();
                self.pacer.run(&host, renderer.render(url, budget)).await
            }
            _ => self.scrape_http(url, hops, resolver).await,
        }
    }

    async fn scrape_http(&self, url: &Url, initial_hops: usize, resolver: Option<&dyn HopResolver>) -> Result<StagePage, FetchError> {
        let session = Session::default();
        let mut current = url.clone();
        let mut redirects = Vec::new();
        let mut http_hops = initial_hops;
        let mut meta_hops = 0usize;
        loop {
            let host = current.host_str().unwrap_or_default().to_string();
            let outcome = self.pacer.run(&host, self.fetcher.fetch_document_hop(&current, &session, http_hops)).await?;
            match outcome {
                HopOutcome::Redirect { next, status } => {
                    redirects.push(Redirect { url: current.to_string(), status: Some(status), location: next.to_string() });
                    http_hops += 1;
                    if let Some(resolved) = resolve_hop(resolver, &session, url, &next, http_hops, &mut redirects).await? {
                        return Ok(resolved);
                    }
                    current = next;
                }
                HopOutcome::Document(document) => match document.body {
                    DocumentBody::Binary { mime, bytes } => {
                        return Ok(StagePage {
                            url: document.url.to_string(),
                            content_type: mime.clone(),
                            redirects: Some(redirects),
                            truncated: document.truncated,
                            has_cookies: session.has_cookies(),
                            binary: Some(BinaryPayload { mime, bytes }),
                            ..StagePage::default()
                        });
                    }
                    DocumentBody::Text(body) => {
                        let content_type = document.content_type.to_lowercase();
                        let html = content_type.contains("text/html") || content_type.contains("application/xhtml+xml");
                        if let Some(target) = html.then(|| meta_refresh_target(&body, &document.url)).flatten() {
                            if meta_hops >= MAX_META_REFRESH {
                                return Err(FetchError::policy("Too many redirects (meta refresh)"));
                            }
                            meta_hops += 1;
                            redirects.push(Redirect { url: document.url.to_string(), status: None, location: target.to_string() });
                            if let Some(resolved) = resolve_hop(resolver, &session, url, &target, 0, &mut redirects).await? {
                                return Ok(resolved);
                            }
                            current = target;
                            http_hops = 0;
                            continue;
                        }
                        let final_url = document.url.clone();
                        let extracted = self.fetcher.extract(document.url, body, document.content_type).await?;
                        return Ok(StagePage {
                            url: final_url.to_string(),
                            title: extracted.title,
                            content: extracted.content,
                            extractor: extracted.extractor.to_string(),
                            format: extracted.format.to_string(),
                            content_type: extracted.content_type,
                            excerpt: extracted.excerpt,
                            excerpt_json_len: extracted.excerpt_json_len,
                            redirects: Some(redirects),
                            truncated: document.truncated,
                            has_cookies: session.has_cookies(),
                            binary: None,
                        });
                    }
                },
            }
        }
    }
}

/// The page `resolver` answers a cookieless hop to `target` with (from the cache or a fetch already in flight), its own
/// redirects after `redirects`.
async fn resolve_hop(
    resolver: Option<&dyn HopResolver>,
    session: &Session,
    from: &Url,
    target: &Url,
    hops: usize,
    redirects: &mut Vec<Redirect>,
) -> Result<Option<StagePage>, FetchError> {
    if session.has_cookies() {
        return Ok(None);
    }
    let Some(resolver) = resolver else { return Ok(None) };
    let Some(mut resolved) = resolver.resolve(from.as_str(), target, hops).await? else { return Ok(None) };
    let mut chain = std::mem::take(redirects);
    if let Some(mut tail) = resolved.redirects.take() {
        chain.append(&mut tail);
    }
    resolved.redirects = Some(chain);
    Ok(Some(resolved))
}
