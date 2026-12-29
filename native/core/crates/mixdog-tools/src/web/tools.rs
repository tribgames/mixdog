//! The four web tools over one shared service.

use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use futures::future::join_all;
use mixdog_ai::service::error_text::ErrorView;
use mixdog_ai::service::error_text::PresentOptions;
use mixdog_ai::service::error_text::present_error_text;
use mixdog_core_api::domain::tool::ImageData;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolAnnotations;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolErrorCode;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolOutput;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_core_api::ids::ThreadId;
use mixdog_protocol::JsonValue;
use mixdog_protocol::hangul::HangulFormat;
use serde_json::json;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use url::Url;

use super::args::FetchArgs;
use super::args::fetch_args;
use super::args::search_args;
use super::cache::CacheFile;
use super::cache::NodeCache;
use super::cache::node_cache_key;
use super::error::FetchError;
use super::error::FetchKind;
use super::extract_host::PageExtractor;
use super::format::FetchItem;
use super::format::continuation;
use super::format::format_fetch;
use super::format::windows;
use super::http::Fetcher;
use super::http::Redirect;
use super::lanes::WebLanes;
use super::pipeline::Attempt;
use super::pipeline::Failure;
use super::pipeline::HopResolver;
use super::pipeline::Page;
use super::pipeline::PageRenderer;
use super::pipeline::Pipeline;
use super::pipeline::PipelineFailure;
use super::pipeline::StagePage;
use super::search::NativeSearchError;
use super::search::NativeWebSearch;
use super::search::SearchArgs;
use super::search::SearchService;
use super::search::format_results;
use super::ssrf::AddressPolicy;

const PAGE_CACHE_TTL: Duration = Duration::from_secs(60 * 60);
/// The `name` of the plain `Error` Node throws for an address-policy block; it serves as the code.
const NODE_ERROR_NAME: &str = "Error";
const FETCH_CACHE_VERSION: &str = "document-pipeline-v3";

fn page_cache_key(url: &str) -> String {
    node_cache_key("fetch:url", &json!({ "url": url, "version": FETCH_CACHE_VERSION }))
}

fn aborted() -> PipelineFailure {
    let error = FetchError::new(FetchKind::Cancelled, "This operation was aborted");
    PipelineFailure { code: error.code(), error }
}

/// Node's `Math.max(1, Number(process.env[name]) || default)`: an unset, blank, zero or non-numeric value is the default, a
/// fraction is cut as `slice` and `Array.from({length})` cut it. Held under the semaphore's own ceiling.
fn env_limit(name: &str, default: usize) -> usize {
    limit_from(std::env::var(name).ok().as_deref(), default)
}

pub(super) fn limit_from(raw: Option<&str>, default: usize) -> usize {
    let number = raw.map_or(f64::NAN, mixdog_js::string_to_number);
    let number = if number.is_nan() || number == 0.0 { default as f64 } else { number };
    (number.max(1.0).floor() as usize).min(Semaphore::MAX_PERMITS)
}

fn fetch_url_cap() -> usize {
    env_limit("FETCH_URL_CAP", 10)
}

fn fetch_concurrency() -> usize {
    env_limit("FETCH_CONCURRENCY", 3)
}

fn search_fanout() -> usize {
    env_limit("WEB_SEARCH_FANOUT_CONCURRENCY", 10)
}
const LOCAL_BATCH_CAP: usize = 8;

pub struct WebConfig {
    /// Product version, sent in the user agent.
    pub version: String,
    pub renderer: Option<Arc<dyn PageRenderer>>,
    pub search: Option<Arc<dyn NativeWebSearch>>,
    pub request_timeout: Duration,
    /// Where the page and search caches persist (`cache.local.json` in the data directory);
    /// without it they live in memory only.
    pub cache_file: Option<CacheFile>,
    /// Data directory for session storage of saved binary responses; falls back to `cache_file`'s parent.
    pub data_dir: Option<PathBuf>,
    pub lanes: WebLanes,
    /// What extracts a fetched page's text; without one the core extracts it itself.
    pub extractor: Option<Arc<dyn PageExtractor>>,
    pub(crate) public_policy: AddressPolicy,
}

impl WebConfig {
    pub fn new(version: impl Into<String>, lanes: WebLanes) -> Self {
        Self {
            version: version.into(),
            lanes,
            renderer: None,
            search: None,
            request_timeout: Duration::from_secs(120),
            cache_file: None,
            data_dir: None,
            extractor: None,
            public_policy: AddressPolicy::PublicOnly,
        }
    }
}

pub struct WebService {
    public: Arc<Fetcher>,
    loopback: Fetcher,
    pipeline: Arc<Pipeline>,
    cache: Arc<NodeCache>,
    data_dir: Option<PathBuf>,
    search: SearchService,
    timeout: Duration,
}

fn unavailable(capability: &str, message: String) -> ToolError {
    ToolError::new(ToolErrorCode::Unavailable { capability: capability.to_string(), reason: message.clone() }, message)
}

/// Node's `toolFailure` text (`index.mjs:120-125`): the message as `presentErrorText(normalizeErrorMessage(message), { surface })`
/// words it, so a provider's status and JSON body read as one reason.
pub(super) fn failure_text(message: &str, surface: &str) -> String {
    let options = PresentOptions { surface: surface.to_owned(), ..PresentOptions::default() };
    present_error_text(&ErrorView::message(crate::fs::normalize_error_message(message, None)), &options)
}

fn search_failure_text(error: &NativeSearchError) -> String {
    format!("Web search failed: {}", failure_text(error.message(), "web_search"))
}

fn failed(message: String) -> ToolError {
    ToolError::new(ToolErrorCode::Failed { reason: message.clone() }, message)
}

fn text_output(text: String) -> ToolOutput {
    ToolOutput { parts: vec![ToolPart::Text(text)], ..ToolOutput::default() }
}

type FetchFlightOutcome = Option<Result<Arc<Page>, PipelineFailure>>;

struct FetchFlight {
    outcome: tokio::sync::watch::Receiver<FetchFlightOutcome>,
}

#[derive(Default)]
struct FlightState {
    inflight: HashMap<String, Arc<FetchFlight>>,
    /// Directed `from -> to` wait edges for redirect cycle detection across concurrent batch slots.
    waiting_on: HashMap<String, String>,
}

struct BatchFlights {
    pipeline: Arc<Pipeline>,
    cache: Arc<NodeCache>,
    timeout: Duration,
    cancel: CancellationToken,
    state: Mutex<FlightState>,
}

struct RemoveEdge<'a> {
    state: &'a Mutex<FlightState>,
    from: String,
}

impl Drop for RemoveEdge<'_> {
    fn drop(&mut self) {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).waiting_on.remove(&self.from);
    }
}

struct RemoveFlight<'a> {
    state: &'a Mutex<FlightState>,
    key: String,
}

impl Drop for RemoveFlight<'_> {
    fn drop(&mut self) {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).inflight.remove(&self.key);
    }
}

impl BatchFlights {
    fn new(pipeline: Arc<Pipeline>, cache: Arc<NodeCache>, timeout: Duration, cancel: CancellationToken) -> Self {
        Self { pipeline, cache, timeout, cancel, state: Mutex::new(FlightState::default()) }
    }

    async fn await_flight(mut outcome: tokio::sync::watch::Receiver<FetchFlightOutcome>, cancel: &CancellationToken) -> Result<Arc<Page>, PipelineFailure> {
        loop {
            if let Some(result) = outcome.borrow().clone() {
                return result;
            }
            tokio::select! {
                () = cancel.cancelled() => return Err(aborted()),
                changed = outcome.changed() => {
                    if changed.is_err() {
                        return Err(aborted());
                    }
                }
            }
        }
    }

    async fn fetch(&self, target: Url, hops: usize) -> Result<Arc<Page>, PipelineFailure> {
        let key_url = target.as_str().to_string();
        let cache_key = page_cache_key(&key_url);
        if let Some(payload) = self.cache.get(&cache_key).await
            && let Some(page) = Page::from_node(&payload)
        {
            return Ok(Arc::new(page));
        }
        let flight = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(existing) = state.inflight.get(&key_url).cloned() {
                Err(existing.outcome.clone())
            } else {
                let (tx, rx) = tokio::sync::watch::channel(None);
                state.inflight.insert(key_url.clone(), Arc::new(FetchFlight { outcome: rx }));
                Ok(tx)
            }
        };
        let sender = match flight {
            Ok(tx) => tx,
            Err(existing) => return Self::await_flight(existing, &self.cancel).await,
        };
        let _cleanup = RemoveFlight { state: &self.state, key: key_url.clone() };
        let outcome = self.pipeline.run_with_resolver(&target, self.timeout, &self.cancel.clone().into(), hops, Some(self)).await;
        let result = match outcome {
            Ok(page) => {
                if page.binary.is_none() {
                    self.cache.put(cache_key, page_payload(&page, &key_url), PAGE_CACHE_TTL, excerpt_size_gap(&page)).await;
                    if page.url != key_url && !page.has_cookies {
                        self.cache.put(page_cache_key(&page.url), page_payload(&page, &page.url), PAGE_CACHE_TTL, excerpt_size_gap(&page)).await;
                    }
                }
                Ok(Arc::new(page))
            }
            Err(failure) => Err(failure),
        };
        let _ = sender.send(Some(result.clone()));
        result
    }
}

#[async_trait]
impl HopResolver for BatchFlights {
    async fn resolve(&self, from: &str, target: &Url, hops: usize) -> Result<Option<StagePage>, FetchError> {
        let to = target.as_str().to_string();
        let cache_key = page_cache_key(&to);
        if let Some(payload) = self.cache.get(&cache_key).await
            && let Some(page) = Page::from_node(&payload)
        {
            return Ok(Some(page.to_stage()));
        }
        {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if from == to {
                return Ok(None);
            }
            let mut cur = to.as_str();
            while let Some(next) = state.waiting_on.get(cur) {
                if next == from {
                    return Ok(None);
                }
                cur = next.as_str();
            }
            state.waiting_on.insert(from.to_string(), to);
        }
        let _edge = RemoveEdge { state: &self.state, from: from.to_string() };
        match Box::pin(self.fetch(target.clone(), hops)).await {
            Ok(page) => Ok(Some(page.to_stage())),
            Err(failure) => Err(failure.error),
        }
    }
}

mod binary_store {
    #![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "lane job bodies are the sanctioned home of blocking file I/O (clippy.toml)")]

    use std::io::Write;
    use std::path::Path;
    use std::path::PathBuf;

    use mixdog_core_api::ids::ThreadId;
    use mixdog_protocol::hangul::HangulFormat;
    use mixdog_rt::DurabilityIo;
    use mixdog_rt::InLane;
    use mixdog_rt::LaneToken;
    use sha2::Digest;
    use sha2::Sha256;
    use tokio_util::sync::CancellationToken;
    use url::Url;

    use super::super::error::FetchError;
    use super::super::error::FetchKind;

    fn safe_segment(value: &str) -> String {
        let mapped: String = value.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
        if mapped.is_empty() { "_invalid".to_string() } else { mapped.chars().take(64).collect() }
    }

    fn extension_for(mime: &str, url: &str) -> String {
        let from_mime = match mime {
            "application/pdf" => Some("pdf"),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => Some("docx"),
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => Some("xlsx"),
            "application/vnd.openxmlformats-officedocument.presentationml.presentation" => Some("pptx"),
            "application/msword" => Some("doc"),
            "application/vnd.ms-excel" => Some("xls"),
            "application/vnd.ms-powerpoint" => Some("ppt"),
            "image/png" => Some("png"),
            "image/jpeg" => Some("jpg"),
            "image/gif" => Some("gif"),
            "image/webp" => Some("webp"),
            "image/svg+xml" => Some("svg"),
            "application/zip" => Some("zip"),
            "application/gzip" => Some("gz"),
            _ => HangulFormat::of_mime(mime).map(HangulFormat::extension),
        };
        if let Some(ext) = from_mime {
            return ext.to_string();
        }
        if let Ok(parsed) = Url::parse(url)
            && let Some(segment) = parsed.path_segments().and_then(Iterator::last)
            && let Some((_, ext)) = segment.rsplit_once('.')
            && (1..=10).contains(&ext.len())
            && ext.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return ext.to_ascii_lowercase();
        }
        "bin".to_string()
    }

    fn write_bytes(lane: &InLane<DurabilityIo>, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        if let Ok(existing) = std::fs::read(path)
            && existing == bytes
        {
            return Ok(());
        }
        if let Some(dir) = path.parent() {
            mixdog_statefile::create_private_dir_all(lane, dir)?;
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        let temp = path.with_extension(format!("tmp-{}-{}", std::process::id(), &id[..12]));
        let mut file = mixdog_statefile::create_new(lane, &temp, mixdog_statefile::Access::OwnerOnly, 0o600)?;
        let written = file.write_all(bytes).and_then(|()| file.sync_all(lane));
        drop(file);
        let published = written.and_then(|()| match std::fs::hard_link(&temp, path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(_) => std::fs::rename(&temp, path),
        });
        let _ = std::fs::remove_file(&temp);
        published
    }

    pub(super) async fn save(
        lane: DurabilityIo,
        cancel: &CancellationToken,
        data_dir: Option<&Path>,
        thread_id: &ThreadId,
        url: &str,
        mime: &str,
        bytes: Vec<u8>,
    ) -> Result<PathBuf, FetchError> {
        let dir = match data_dir {
            Some(data_dir) => crate::exec::session_scratch_dir(data_dir, thread_id.as_str())
                .unwrap_or_else(|| data_dir.join("scratch").join(safe_segment(thread_id.as_str())))
                .join("web-fetch"),
            None => std::env::temp_dir().join("mixdog-web-fetch").join(safe_segment(thread_id.as_str())),
        };
        let digest = Sha256::digest(&bytes);
        let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
        let ext = extension_for(mime, url);
        let path = dir.join(format!("{hex}.{ext}"));
        let target = path.clone();
        let handle = lane
            .submit(cancel, move |lane| write_bytes(lane, &target, &bytes))
            .map_err(|_| FetchError::new(FetchKind::Network, "failed to schedule binary write"))?;
        match handle.await {
            Ok(Ok(())) => Ok(path),
            Ok(Err(error)) => Err(FetchError::new(FetchKind::Network, format!("failed to save binary response: {error}"))),
            Err(_) => Err(FetchError::new(FetchKind::Cancelled, "binary write cancelled")),
        }
    }
}

fn saved_binary_text(mime: &str, bytes_len: usize, path: &Path) -> String {
    let mut lines = vec![format!("Saved binary response ({mime}, {bytes_len} bytes) to: {}", path.display())];
    if mime == "application/pdf" {
        lines.push("Use the read tool (with pages) or the office tool to inspect this PDF.".to_string());
    } else if matches!(
        mime,
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
            | "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
            | "application/vnd.openxmlformats-officedocument.presentationml.presentation"
            | "application/msword"
            | "application/vnd.ms-excel"
            | "application/vnd.ms-powerpoint"
    ) || HangulFormat::of_mime(mime).is_some()
    {
        lines.push("Use the office tool to inspect this document.".to_string());
    }
    lines.join("\n")
}

/// What one address of a bounded batch gave.
enum Fetched {
    /// A page, cut once every address of the call has answered.
    Page {
        url: String,
        body: String,
    },
    Parts(Vec<ToolPart>),
}

impl Fetched {
    fn text(text: String) -> Self {
        Self::Parts(vec![ToolPart::Text(text)])
    }

    /// The parts of `slots`, whose pages share what one result holds.
    fn parts(slots: Vec<Self>, args: &FetchArgs) -> Vec<ToolPart> {
        let several = args.urls.len() > 1;
        let (mut bodies, mut fixed) = (Vec::new(), 0);
        for slot in &slots {
            match slot {
                Self::Page { url, body } => {
                    bodies.push(body.as_str());
                    fixed += mixdog_js::utf16_len(url) + 2;
                }
                Self::Parts(parts) => {
                    fixed += parts.iter().map(|part| if let ToolPart::Text(text) = part { mixdog_js::utf16_len(text) } else { 0 }).sum::<usize>()
                }
            }
        }
        let mut windows = windows(&bodies, fixed, several, args.start_index, args.max_length).into_iter();
        let mut parts = Vec::new();
        for slot in slots {
            match slot {
                Self::Page { url, .. } => {
                    parts.extend(windows.next().map(|window| ToolPart::Text(format!("{url}\n\n{}{}", window.content, continuation(&window, several)))));
                }
                Self::Parts(given) => parts.extend(given),
            }
        }
        parts
    }
}

impl WebService {
    pub fn new(config: WebConfig) -> Result<Arc<Self>, FetchError> {
        let data_dir = config.data_dir.or_else(|| config.cache_file.as_ref().and_then(|file| file.path.parent().map(Path::to_path_buf)));
        let public = Arc::new(Fetcher::new(config.public_policy, &config.version, config.lanes)?.extracting_with(config.extractor.clone()));
        let cache = Arc::new(NodeCache::new(config.cache_file));
        Ok(Arc::new(Self {
            loopback: Fetcher::new(AddressPolicy::LoopbackOnly, &config.version, config.lanes)?.extracting_with(config.extractor),
            pipeline: Arc::new(Pipeline::new(public.clone(), config.renderer)),
            public,
            search: SearchService::new(config.search, cache.clone()),
            cache,
            data_dir,
            timeout: config.request_timeout,
        }))
    }

    /// Writes any unsaved cache entries now (Node `flushCacheState`, run on stop).
    pub async fn flush_cache(&self) {
        self.cache.flush().await;
    }

    pub fn tools(self: &Arc<Self>) -> Vec<Arc<dyn Tool>> {
        vec![
            Arc::new(WebSearchTool::new(self.clone())),
            Arc::new(WebFetchTool::new(self.clone())),
            Arc::new(LocalFetchTool::new(self.clone())),
            Arc::new(ImageFetchTool::new(self.clone())),
        ]
    }

    async fn fetch_one(&self, url: &str, ctx: &ToolContext, flights: &Arc<BatchFlights>) -> FetchItem {
        let error_item = |error: &FetchError, code: &str| FetchItem::Error { url: url.to_string(), error: error.message.clone(), error_code: code.to_string() };
        // Node's `assertPublicUrl` throws a plain `Error` before the pipeline runs: the item
        // carries the message and the error's name as its code, and no diagnostics.
        let mut target = match self.public.parse_url(url) {
            Ok(target) => target,
            Err(error) => return error_item(&error, NODE_ERROR_NAME),
        };
        target.set_fragment(None);
        let requested_url = target.as_str().to_string();
        match flights.fetch(target, 0).await {
            Ok(page) => {
                let mut saved = None;
                if let Some(binary) = &page.binary {
                    match binary_store::save(
                        ctx.io.durability,
                        &ctx.cancel,
                        self.data_dir.as_deref(),
                        &ctx.thread_id,
                        &page.url,
                        &binary.mime,
                        binary.bytes.clone(),
                    )
                    .await
                    {
                        Ok(path) => saved = Some(saved_binary_text(&binary.mime, binary.bytes.len(), &path)),
                        Err(error) => return error_item(&error, error.code()),
                    }
                }
                FetchItem::Success { requested_url, page, saved }
            }
            Err(failure) => error_item(&failure.error, failure.code),
        }
    }

    #[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
    async fn web_fetch(&self, args: FetchArgs, ctx: &ToolContext) -> ToolOutcome {
        let urls = &args.urls[..args.urls.len().min(fetch_url_cap())];
        let truncated = if args.urls.len() > urls.len() { args.urls.len() } else { 0 };
        // Preserve the request's positions (including repetitions) but only scrape each exact URL once.
        let mut unique = Vec::new();
        let mut indices = HashMap::new();
        let positions: Vec<_> = urls
            .iter()
            .map(|url| {
                *indices.entry(url.as_str()).or_insert_with(|| {
                    unique.push(url.as_str());
                    unique.len() - 1
                })
            })
            .collect();
        let gate = Semaphore::new(fetch_concurrency());
        let flights = Arc::new(BatchFlights::new(self.pipeline.clone(), self.cache.clone(), self.timeout, ctx.cancel.clone()));
        let (gate, flights) = (&gate, &flights);
        let fetched = join_all(unique.into_iter().map(|url| async move {
            let _turn = gate.acquire().await;
            self.fetch_one(url, ctx, flights).await
        }))
        .await;
        self.cache.flush().await;
        let items: Vec<_> = positions.into_iter().map(|index| &fetched[index]).collect();
        let failures = items.iter().filter(|item| matches!(item, FetchItem::Error { .. })).count();
        let all_failed = failures == items.len();
        let lead = if failures == 0 || all_failed { String::new() } else { format!("[web_fetch] {failures}/{} failed\n\n", items.len()) };
        let text = format_fetch(&items, &lead, truncated, args.start_index, args.max_length);
        if all_failed { Err(failed(text)) } else { Ok(text_output(text)) }
    }

    #[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
    async fn web_search(&self, args: &JsonValue, thread: &ThreadId, cancel: &CancellationToken) -> ToolOutcome {
        let input = search_args(args)?;
        // Node fans out on the list as given (`args.keywords.length > 1`) and de-duplicates inside the fan-out, so a list of
        // the same query twice is one `### Query:` section; a list of one is searched as that list.
        let fanned_out = input.queries.len() > 1;
        let listed_alone = input.listed && !fanned_out;
        let mut queries: Vec<String> = Vec::new();
        for query in input.queries {
            if !queries.contains(&query) {
                queries.push(query);
            }
        }
        let one = |query: String| SearchArgs {
            query,
            listed: listed_alone,
            site: input.site.clone(),
            locale: input.locale.clone(),
            context_size: input.context_size.clone(),
            max_results: input.max_results,
        };
        if let [only] = queries.as_slice()
            && !fanned_out
        {
            return match self.search.search(&one(only.clone()), thread, cancel).await {
                Ok(payload) => Ok(text_output(format_results(&payload))),
                Err(error) => {
                    let text = search_failure_text(&error);
                    Err(if matches!(error, NativeSearchError::Unavailable(_)) { unavailable("web_search", text) } else { failed(text) })
                }
            };
        }
        self.search_fanned_out(&queries, &one, thread, cancel).await
    }

    #[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
    async fn search_fanned_out(&self, queries: &[String], one: &impl Fn(String) -> SearchArgs, thread: &ThreadId, cancel: &CancellationToken) -> ToolOutcome {
        let gate = Semaphore::new(search_fanout());
        let gate = &gate;
        let results = join_all(queries.iter().map(|query| async move {
            let _turn = gate.acquire().await;
            self.search.search(&one(query.clone()), thread, cancel).await
        }))
        .await;
        let mut failures = 0;
        let mut unavailable_queries = 0;
        let sections: Vec<String> = queries
            .iter()
            .zip(results)
            .map(|(query, result)| {
                let text = match result {
                    Ok(payload) => format_results(&payload),
                    Err(error) => {
                        failures += 1;
                        if matches!(error, NativeSearchError::Unavailable(_)) {
                            unavailable_queries += 1;
                        }
                        search_failure_text(&error)
                    }
                };
                format!("### Query: {query}\n\n{text}")
            })
            .collect();
        let joined = sections.join("\n\n---\n\n");
        if failures == 0 {
            return Ok(text_output(joined));
        }
        let total = queries.len();
        if failures == total {
            let text = format!("[web_search] {failures}/{total} queries failed.\n\n{joined}");
            return Err(if unavailable_queries == total { unavailable("web_search", text) } else { failed(text) });
        }
        let text = format!("[web_search] {failures}/{total} queries failed; successful results are retained.\n\n{joined}");
        let mut error = failed(text.clone());
        error.partial = Some(Box::new(text_output(text)));
        Err(error)
    }

    #[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
    async fn local_fetch(&self, args: FetchArgs, cancel: &CancellationToken) -> ToolOutcome {
        self.bounded_batch("local_fetch", &args, cancel, |url| async move {
            let parsed = self.loopback.parse_url(&url)?;
            let body = self.loopback.fetch_text(&parsed).await?;
            Ok(Fetched::Page { url, body })
        })
        .await
    }

    #[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
    async fn image_fetch(&self, args: FetchArgs, cancel: &CancellationToken) -> ToolOutcome {
        self.bounded_batch("image_fetch", &args, cancel, |url| async move {
            let parsed = self.public.parse_url(&url)?;
            let (mime, bytes) = self.public.fetch_image(&parsed).await?;
            Ok(Fetched::Parts(vec![
                ToolPart::Text(format!("Downloaded image: {url} ({mime}, {} bytes)", bytes.len())),
                ToolPart::Image { mime, data: ImageData::Bytes(bytes), width: None, height: None },
            ]))
        })
        .await
    }

    /// Sequential URLs under one request deadline. A failed URL does not discard or block other slots.
    #[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
    async fn bounded_batch<F, Fut>(&self, surface: &str, args: &FetchArgs, cancel: &CancellationToken, each: F) -> ToolOutcome
    where
        F: Fn(String) -> Fut,
        Fut: std::future::Future<Output = Result<Fetched, FetchError>>,
    {
        if args.urls.len() > LOCAL_BATCH_CAP {
            return Err(ToolError::new(
                ToolErrorCode::InvalidArgs { field: "url".to_owned(), reason: format!("maximum of {LOCAL_BATCH_CAP} URLs") },
                format!("Error: fetch batch exceeds maximum of {LOCAL_BATCH_CAP} URLs."),
            ));
        }
        let mut slots = Vec::new();
        let mut errors = Vec::new();
        let mut successes = 0;
        let run = async {
            for url in &args.urls {
                match each(url.clone()).await {
                    Ok(slot) => {
                        successes += 1;
                        slots.push(slot);
                    }
                    Err(error) if error.kind == FetchKind::Cancelled => return Err(error),
                    Err(error) => {
                        let message = format!("Fetch failed: {}", failure_text(&error.message, surface));
                        slots.push(Fetched::text(format!("[{url}] {message}")));
                        errors.push(message);
                    }
                }
            }
            Ok(())
        };
        let outcome = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(FetchError::new(FetchKind::Cancelled, "Fetch cancelled")),
            result = mixdog_rt::time::timeout(self.timeout, run) => match result {
                Ok(result) => result,
                Err(_) => Err(FetchError::new(
                    FetchKind::Timeout,
                    "The operation was aborted due to timeout",
                )),
            },
        };
        let stopped = outcome.is_err();
        let mut error = match outcome {
            Ok(()) if errors.is_empty() => return Ok(ToolOutput { parts: Fetched::parts(slots, args), ..ToolOutput::default() }),
            Ok(()) if successes == 0 => return Err(failed(errors.join("\n"))),
            Ok(()) => {
                let summary = format!("[{surface}] {}/{} failed", errors.len(), args.urls.len());
                slots.insert(0, Fetched::text(summary));
                return Ok(ToolOutput { parts: Fetched::parts(slots, args), ..ToolOutput::default() });
            }
            Err(error) if error.kind == FetchKind::Cancelled => ToolError::new(ToolErrorCode::Cancelled, "Fetch cancelled"),
            Err(error) => failed(format!("Fetch failed: {}", failure_text(&error.message, surface))),
        };
        if successes > 0 {
            if stopped {
                slots.push(Fetched::text(error.message_for_model.clone()));
            }
            error.partial = Some(Box::new(ToolOutput { parts: Fetched::parts(slots, args), ..ToolOutput::default() }));
        }
        Err(error)
    }
}

/// The payload Node caches for a fetched page, `{ tool, ...page }` as the pipeline returns it.
/// `httpStatus` is a placeholder: a cached page is always 2xx, so it is three digits either way.
pub(super) fn page_payload(page: &Page, requested_url: &str) -> serde_json::Value {
    let tried: Vec<&str> = page.attempts.iter().map(|attempt| attempt.stage.as_str()).collect();
    let mut map = serde_json::Map::new();
    map.insert("tool".into(), json!("web_fetch"));
    map.insert("url".into(), json!(page.url));
    map.insert("title".into(), json!(page.title));
    map.insert("content".into(), json!(page.content));
    map.insert("excerpt".into(), json!(page.excerpt));
    map.insert("extractor".into(), json!(page.extractor));
    map.insert("format".into(), json!(page.format));
    map.insert("contentType".into(), json!(page.content_type));
    map.insert("httpStatus".into(), json!(200));
    if let Some(redirects) = &page.redirects {
        map.insert("redirects".into(), json!(redirects.iter().map(redirect_record).collect::<Vec<_>>()));
    }
    if page.truncated {
        map.insert("truncated".into(), json!(true));
    }
    map.insert("requestedUrl".into(), json!(requested_url));
    map.insert("triedExtractors".into(), json!(tried));
    map.insert("failures".into(), json!(page.failures.iter().map(failure_record).collect::<Vec<_>>()));
    map.insert("attempts".into(), json!(page.attempts.iter().map(attempt_record).collect::<Vec<_>>()));
    serde_json::Value::Object(map)
}

fn failure_record(failure: &Failure) -> serde_json::Value {
    let mut item = json!({ "extractor": failure.extractor, "error": failure.error, "code": failure.code });
    if let (Some(status), Some(map)) = (failure.status, item.as_object_mut()) {
        map.insert("status".into(), json!(status));
    }
    item
}

fn attempt_record(attempt: &Attempt) -> serde_json::Value {
    let elapsed = u64::try_from(attempt.elapsed_ms).unwrap_or(u64::MAX);
    match &attempt.code {
        None => json!({ "stage": attempt.stage, "status": "success", "elapsedMs": elapsed }),
        Some(code) => json!({ "stage": attempt.stage, "status": "error", "elapsedMs": elapsed, "code": code }),
    }
}

fn redirect_record(hop: &Redirect) -> serde_json::Value {
    match hop.status {
        Some(status) => json!({ "url": hop.url, "status": status, "location": hop.location }),
        None => json!({ "url": hop.url, "location": hop.location, "status": "meta-refresh" }),
    }
}

/// Units the excerpt takes in Node's serialized entry beyond what the stored text takes: a cut
/// inside a surrogate pair is a lone surrogate there (six units escaped), U+FFFD here.
pub(super) fn excerpt_size_gap(page: &Page) -> usize {
    let shown = mixdog_js::utf16_len(&mixdog_js::json_stringify(&json!(page.excerpt)));
    page.excerpt_json_len - shown
}

fn fetch_schema(url_description: &str) -> JsonValue {
    json!({
        "type": "object",
        "properties": {
            "url": {
                "anyOf": [{ "type": "string" }, { "type": "array", "items": { "type": "string" } }],
                "description": url_description,
            },
            "startIndex": { "type": "integer", "minimum": 0, "description": "UTF-16 offset." },
            "maxLength": { "type": "integer", "minimum": 0, "description": "UTF-16 length; default 48000, shared by the URLs of a call; 0 unlimited." },
        },
        "required": ["url"],
        "additionalProperties": false,
    })
}

/// `hidden` is Node's `public: false`: a runtime-only target no model is shown (the spec's `public`).
fn spec(name: &str, title: &str, trigger: Option<&str>, description: &str, schema: JsonValue, open_world: bool, hidden: bool) -> ToolSpec {
    ToolSpec {
        name: name.to_string(),
        title: Some(title.to_string()),
        trigger: trigger.map(str::to_owned),
        public: !hidden,
        aliases: Vec::new(),
        description: description.to_string(),
        input_schema: schema,
        annotations: ToolAnnotations {
            title: Some(title.to_string()),
            read_only_hint: Some(true),
            destructive_hint: Some(false),
            idempotent_hint: Some(true),
            open_world_hint: Some(open_world),
            ..ToolAnnotations::default()
        },
        parallel_safe: true,
        exclusive_with: Vec::new(),
    }
}

macro_rules! web_tool {
    ($tool:ident, $name:literal, $title:literal, $trigger:expr, $description:literal, $schema:expr, $open_world:literal, $hidden:literal, |$svc:ident, $ctx:ident, $args:ident| $body:expr) => {
        pub struct $tool {
            service: Arc<WebService>,
            spec: ToolSpec,
        }

        impl $tool {
            pub fn new(service: Arc<WebService>) -> Self {
                Self { service, spec: spec($name, $title, $trigger, $description, $schema, $open_world, $hidden) }
            }
        }

        #[async_trait]
        impl Tool for $tool {
            fn spec(&self) -> &ToolSpec {
                &self.spec
            }

            async fn call(&self, $ctx: &ToolContext, $args: JsonValue) -> ToolOutcome {
                let $svc = &self.service;
                $body
            }
        }
    };
}

web_tool!(
    WebSearchTool,
    "web_search",
    "Mixdog Web Search",
    Some("Unfamiliar names, products, models, recent or external facts; search before answering from memory."),
    "Search the web for recent, external, or unfamiliar facts. When used, end with source URLs as links.",
    json!({
        "type": "object",
        "properties": {
            "query": {
                "anyOf": [{ "type": "string" }, { "type": "array", "items": { "type": "string" } }],
                "description": "Query or batch.",
            },
            "site": {
                "type": "string",
                "description": "Domain(s), e.g. \"a.com OR b.com\" (also comma/space/| or site:).",
            },
            "maxResults": { "type": "integer", "minimum": 1, "maximum": 20, "description": "Default 10." },
            "locale": {
                "anyOf": [
                    { "type": "string" },
                    {
                        "type": "object",
                        "properties": {
                            "country": { "type": "string" },
                            "language": { "type": "string" },
                            "region": { "type": "string" },
                            "city": { "type": "string" },
                            "timezone": { "type": "string" },
                        },
                        "additionalProperties": false,
                    },
                ],
                "description": "Tag (e.g. ko-KR) or location object.",
            },
            "contextSize": {
                "type": "string",
                "enum": ["low", "medium", "high"],
                "description": "Search context size (OpenAI/ACP lanes only); default low.",
            },
        },
        "required": ["query"],
        "additionalProperties": false,
    }),
    true,
    false,
    |service, ctx, args| service.web_search(&args, &ctx.thread_id, &ctx.cancel).await
);

web_tool!(
    WebFetchTool,
    "web_fetch",
    "Mixdog Web Fetch",
    Some("Page or docs body from a known URL; not discovery (web_search)."),
    "Fetch known URLs (binaries saved to session; >10 MiB cut); discovery: web_search. Non-loopback private or sign-in-only URLs fail; use gh in shell or a connected MCP server.",
    fetch_schema(
        "Public or loopback URL(s): <=10 public by default (configurable; extras dropped), <=8 all-loopback or all-image (rejected if over); keep loopback and public separate; other private addresses fail."
    ),
    true,
    false,
    |service, ctx, args| service.web_fetch(fetch_args(&args)?, ctx).await
);

web_tool!(
    LocalFetchTool,
    "local_fetch",
    "Mixdog Loopback Fetch",
    None,
    "Runtime-only loopback HTTP(S) fetch target.",
    fetch_schema("Loopback URL or up to 8 (rejected if over)."),
    false,
    true,
    |service, ctx, args| service.local_fetch(fetch_args(&args)?, &ctx.cancel).await
);

web_tool!(
    ImageFetchTool,
    "image_fetch",
    "Mixdog Image Fetch",
    None,
    "Runtime-only bounded public image fetch target.",
    fetch_schema("Public image URL or up to 8 (rejected if over)."),
    true,
    true,
    |service, ctx, args| service.image_fetch(fetch_args(&args)?, &ctx.cancel).await
);
