//! Replays what Node's `listModels` recorded (`providers/cursor-models`): the
//! same `AvailableModels` answer must give the same rows, and the same
//! request must be sent.
#![cfg(test)]

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::WireRequest;

use super::Access;
use super::AccessToken;
use super::CLIENT_VERSION_FLOOR;
use super::CursorAdapter;
use crate::providers::listing_row::testing::Replay;
use crate::transport::http::BidiOpen;
use crate::transport::http::FrameSink;
use crate::transport::http::HttpResponse;

struct NoBody;

#[async_trait]
impl crate::transport::http::BodyStream for NoBody {
    async fn next(&mut self) -> Option<Result<bytes::Bytes, mixdog_core_api::domain::provider::TransportFault>> {
        None
    }
}

struct Silent;

impl FrameSink for Silent {
    fn send(&self, _: Vec<u8>) -> Result<(), mixdog_core_api::domain::provider::TransportFault> {
        Ok(())
    }
}

struct Token;

#[async_trait]
impl AccessToken for Token {
    async fn access_token(&self) -> Result<Access, ProviderError> {
        Ok(Access::plain("fixture-cursor-token".to_owned()))
    }
    async fn after_rejection(&self, _rejected: &Access) -> Result<Access, ProviderError> {
        self.access_token().await
    }
    async fn renewed(&self) -> Result<Access, ProviderError> {
        self.access_token().await
    }
}

/// An in-place retry finds the account signed out while it obtains its credential: that is the retry's one credential
/// decision. Nothing is sent on the token the first attempt went out on.
#[tokio::test(start_paused = true)]
async fn an_in_place_retry_that_finds_the_sign_out_sends_nothing() {
    /// An account whose sign-in is removed while a renewal of it runs: a plain read still finds the token, a renewal
    /// finds the account signed out.
    struct Leaving;

    impl Leaving {
        fn signed_out() -> ProviderError {
            let mut error = ProviderError::new(mixdog_core_api::domain::provider::ErrorKind::Auth, mixdog_core_api::domain::provider::DeliveryState::NotSent);
            error.reauth_required = true;
            error.message = "Cursor OAuth is not connected.".to_owned();
            error
        }
    }

    #[async_trait]
    impl AccessToken for Leaving {
        async fn access_token(&self) -> Result<Access, ProviderError> {
            Ok(Access::plain("token-before-the-sign-out".to_owned()))
        }
        async fn after_rejection(&self, _rejected: &Access) -> Result<Access, ProviderError> {
            Err(Self::signed_out())
        }
        async fn renewed(&self) -> Result<Access, ProviderError> {
            Err(Self::signed_out())
        }
    }

    /// Every run is refused with a 500; the bearer of each is kept.
    struct Down(std::sync::Mutex<Vec<String>>);
    #[async_trait]
    impl BidiOpen for Down {
        async fn open(&self, request: WireRequest, _: Vec<u8>, _: crate::transport::Exchange) -> Result<(HttpResponse, Arc<dyn FrameSink>), ProviderError> {
            let bearer = request.headers.iter().find(|(name, _)| name == "authorization").map(|(_, value)| value.clone()).unwrap_or_default();
            self.0.lock().unwrap().push(bearer);
            Ok((HttpResponse { status: 500, headers: vec![], body: Box::new(NoBody) }, Arc::new(Silent)))
        }
    }

    let http = Arc::new(Replay::new(|_| (500, Vec::new())));
    let runs = Arc::new(Down(Default::default()));
    let adapter = CursorAdapter::new("cursor-api", None, Some(CLIENT_VERSION_FLOOR.into()), http, runs.clone(), Arc::new(Leaving));
    let request = Arc::new(mixdog_core_api::domain::provider::ModelRequest {
        model: "auto".into(),
        messages: vec![mixdog_core_api::domain::provider::Message::new(
            mixdog_core_api::domain::provider::Role::User,
            mixdog_core_api::domain::provider::Content::Text("hi".into()),
        )],
        tools: vec![],
        options: Default::default(),
    });
    assert_eq!(adapter.attempt(request.clone()).await.err().expect("the run is refused").status, Some(500));
    let error = adapter.attempt(request.clone()).await.err().expect("the retry is signed out");
    assert!(error.reauth_required, "{}", error.message);
    assert_eq!(*runs.0.lock().unwrap(), ["Bearer token-before-the-sign-out"], "the retry sent the signed-out account's token");
}

/// Listing opens no run.
struct NoRun;

#[async_trait]
impl BidiOpen for NoRun {
    async fn open(
        &self,
        _request: WireRequest,
        _first: Vec<u8>,
        _exchange: crate::transport::Exchange,
    ) -> Result<(HttpResponse, Arc<dyn FrameSink>), ProviderError> {
        unreachable!("a listing opens no run")
    }
}

fn adapter(answer: Vec<u8>) -> (Arc<Replay>, CursorAdapter) {
    let http = Arc::new(Replay::new(move |_request: &WireRequest| (200, answer.clone())));
    let adapter = CursorAdapter::new("cursor-api", None, Some(CLIENT_VERSION_FLOOR.into()), http.clone(), Arc::new(NoRun), Arc::new(Token));
    (http, adapter)
}

fn lists_with(answer: impl Fn(&WireRequest) -> (u16, Vec<u8>) + Send + Sync + 'static) -> (Arc<Replay>, CursorAdapter) {
    let http = Arc::new(Replay::new(answer));
    let adapter = CursorAdapter::new("cursor-api", None, Some(CLIENT_VERSION_FLOOR.into()), http.clone(), Arc::new(NoRun), Arc::new(Token));
    (http, adapter)
}

/// `AvailableModels` answering no rows falls to the legacy `GetUsableModels` (`fetchCursorModelsOnce`).
#[tokio::test]
async fn an_empty_available_models_falls_to_the_legacy_call() {
    let (http, adapter) = lists_with(|request| {
        if request.url.ends_with("/GetUsableModels") {
            // ModelDetails { modelId: "m1", displayName: "Model One" }
            (200, vec![0x0A, 0x0F, 0x0A, 0x02, b'm', b'1', 0x22, 0x09, b'M', b'o', b'd', b'e', b'l', b' ', b'O', b'n', b'e'])
        } else {
            (200, Vec::new())
        }
    });
    let records = adapter.models().expect("lists").list_models().await.unwrap();
    let ids: Vec<&str> = records.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["auto", "m1"]);
    assert_eq!(records[1].display_name.as_deref(), Some("Model One"));
    assert_eq!(http.requests.lock().unwrap().len(), 2);
}
/// `_loadCursorCatalog` is one cache: the rows a listing refreshed are the catalog the next send resolves from.
#[tokio::test]
async fn a_listing_refreshes_the_catalog_the_sends_read() {
    let (_http, adapter) = lists_with(|request| {
        if request.url.ends_with("/GetUsableModels") {
            (200, vec![0x0A, 0x0F, 0x0A, 0x02, b'm', b'1', 0x22, 0x09, b'M', b'o', b'd', b'e', b'l', b' ', b'O', b'n', b'e'])
        } else {
            (200, Vec::new())
        }
    });
    assert!(adapter.catalog.load_full().is_none());
    adapter.models().expect("lists").list_models().await.unwrap();
    let kept = adapter.catalog.load_full().expect("the listing's catalog is kept for sends");
    assert!(kept.iter().any(|m| m.id == "m1"));
}

/// Hands out `first`, and `renewed` once a refusal of it is reported.
struct Renewing {
    renewals: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl AccessToken for Renewing {
    async fn access_token(&self) -> Result<Access, ProviderError> {
        Ok(Access::plain("first-cursor-token".to_owned()))
    }
    async fn after_rejection(&self, _rejected: &Access) -> Result<Access, ProviderError> {
        self.renewals.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Access::plain("renewed-cursor-token".to_owned()))
    }
    async fn renewed(&self) -> Result<Access, ProviderError> {
        self.access_token().await
    }
}

fn bearer(request: &WireRequest) -> &str {
    request.headers.iter().find(|(name, _)| name == "authorization").map_or("", |(_, value)| value.as_str())
}

/// A listing whose sign-in is refused and renewed lists again on the renewed token: the account's own models are what the
/// catalog records, not the static list.
#[tokio::test(start_paused = true)]
async fn a_refused_listing_whose_sign_in_is_renewed_lists_the_accounts_models() {
    let http = Arc::new(Replay::new(|request: &WireRequest| {
        if bearer(request) == "Bearer first-cursor-token" {
            (401, Vec::new())
        } else if request.url.ends_with("/GetUsableModels") {
            (200, vec![0x0A, 0x0F, 0x0A, 0x02, b'm', b'1', 0x22, 0x09, b'M', b'o', b'd', b'e', b'l', b' ', b'O', b'n', b'e'])
        } else {
            (200, Vec::new())
        }
    }));
    let tokens = Arc::new(Renewing { renewals: Default::default() });
    let adapter = CursorAdapter::new("cursor-oauth", None, Some(CLIENT_VERSION_FLOOR.into()), http, Arc::new(NoRun), tokens.clone());
    let provider = mixdog_protocol::ProviderId::from("cursor-oauth");
    let source = crate::catalog::ModelSource::of_adapter(provider.clone(), Arc::new(adapter)).expect("Cursor lists models");
    let catalog = crate::catalog::ProviderCatalog::new(crate::catalog::CatalogSnapshot::default());
    catalog.refresh(&[source]).await;
    let ids: Vec<String> = catalog.snapshot().models_of(&provider).iter().map(|r| r.id.clone()).collect();
    assert!(ids.iter().any(|id| id == "m1"), "{ids:?}");
    assert_eq!(catalog.snapshot().status.get(&provider), Some(&crate::catalog::ProviderStatus::Ok));
    assert_eq!(tokens.renewals.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// The session's `selectedContextWindow` rides the request's `model_parameters` beside the route's choices (the header
/// key `mixdog-core` must copy there, as it does `providerCacheOpts`): a window above the model's standard one selects its
/// Max variant on the adapter's own selection path.
#[test]
fn the_sessions_selected_window_picks_the_max_variant_on_the_adapters_path() {
    use super::models::{CursorModel, Variant};
    let variant = |max_mode| Variant { parameters: vec![], max_mode, default_max: max_mode, default_non_max: !max_mode, legacy_slug: String::new() };
    let model = CursorModel {
        id: "m".into(),
        name: "M".into(),
        description: String::new(),
        context_window: 200_000,
        max_context_window: 1_000_000,
        supports_max_mode: true,
        supports_non_max_mode: true,
        supports_vision: false,
        vision_known: false,
        supports_reasoning: false,
        definitions: vec![],
        variants: vec![variant(false), variant(true)],
        aliases: vec![],
    };
    let (_http, adapter) = adapter(Vec::new());
    let ask = |parameters: Option<serde_json::Value>| {
        let request = mixdog_core_api::domain::provider::ModelRequest {
            model: "m".into(),
            messages: vec![],
            tools: vec![],
            options: mixdog_core_api::domain::provider::RequestOptions { model_parameters: parameters, ..Default::default() },
        };
        adapter.selection(std::slice::from_ref(&model), &request).unwrap().max_mode
    };
    assert!(!ask(None));
    assert!(!ask(Some(serde_json::json!({"selectedContextWindow": 200_000}))));
    assert!(ask(Some(serde_json::json!({"selectedContextWindow": 1_000_000}))));
}

/// A throttle that refuses the open: a first request's is the service's verdict and keeps the conversation; on a
/// conversation a run completed on, the retry runs under a fresh id, and that id's refusal stands.
#[tokio::test(start_paused = true)]
async fn a_throttled_conversation_is_retried_under_a_fresh_id() {
    struct Throttled(std::sync::Mutex<Vec<Vec<u8>>>);

    #[async_trait]
    impl BidiOpen for Throttled {
        async fn open(&self, _: WireRequest, first: Vec<u8>, _: crate::transport::Exchange) -> Result<(HttpResponse, Arc<dyn FrameSink>), ProviderError> {
            self.0.lock().unwrap().push(first);
            Ok((HttpResponse { status: 429, headers: vec![], body: Box::new(NoBody) }, Arc::new(Silent)))
        }
    }

    let http = Arc::new(Replay::new(|_| (500, Vec::new())));
    let runs = Arc::new(Throttled(Default::default()));
    let adapter = CursorAdapter::new("cursor-api", None, Some(CLIENT_VERSION_FLOOR.into()), http, runs.clone(), Arc::new(Token));
    let request = Arc::new(mixdog_core_api::domain::provider::ModelRequest {
        model: "auto".into(),
        messages: vec![mixdog_core_api::domain::provider::Message::new(
            mixdog_core_api::domain::provider::Role::User,
            mixdog_core_api::domain::provider::Content::Text("hi".into()),
        )],
        tools: vec![],
        options: mixdog_core_api::domain::provider::RequestOptions { session_id: Some("s1".into()), ..Default::default() },
    });
    // The conversation id each refused request carried, read off the request itself.
    let sent = |request: Arc<mixdog_core_api::domain::provider::ModelRequest>, expected_status: u16| {
        let (adapter, runs) = (&adapter, &runs);
        async move {
            let error = adapter.attempt(request).await.err().expect("throttled");
            assert_eq!(error.status, Some(expected_status));
            let body = runs.0.lock().unwrap().last().expect("a request").clone();
            let field = |bytes: &[u8], wanted: u32| {
                let mut reader = crate::providers::connect::pb::Reader::new(bytes);
                std::iter::from_fn(|| reader.next_field().ok().flatten()).find(|(n, _)| *n == wanted).map(|(_, v)| v.bytes().to_vec()).expect("the field")
            };
            String::from_utf8(field(&field(&body[5..], 1), 5)).expect("an id")
        }
    };
    let derived = super::request::conversation_id("s1");
    assert_eq!(sent(request.clone(), 429).await, derived);
    assert_eq!(sent(request.clone(), 429).await, derived, "a first request's refusal is the service's verdict: the same conversation is asked again");

    // The process starts with the conversation under way: the transcript holds a turn of the assistant, and the
    // service holds the conversation as surely as after a run completed here.
    let mut under_way = (*request).clone();
    under_way.options.session_id = Some("s2".into());
    under_way.messages = ["hi", "hello", "again"]
        .iter()
        .enumerate()
        .map(|(at, text)| {
            let role = if at == 1 { mixdog_core_api::domain::provider::Role::Assistant } else { mixdog_core_api::domain::provider::Role::User };
            mixdog_core_api::domain::provider::Message::new(role, mixdog_core_api::domain::provider::Content::Text((*text).into()))
        })
        .collect();
    let under_way = Arc::new(under_way);
    let derived = super::request::conversation_id("s2");
    assert_eq!(sent(under_way.clone(), 503).await, derived, "the rotated refusal surfaces as transient 503");
    let fresh = sent(under_way.clone(), 429).await;
    assert_ne!(fresh, derived, "the retry carries a fresh conversation id");
    assert_eq!(sent(under_way.clone(), 429).await, fresh, "and the fresh id's refusal stands");
}

/// A run is asked with the tools this side offers and no tool of the service's own; a unary call names none.
#[test]
fn a_run_limits_the_service_to_the_tools_of_this_side() {
    let limit = |unary: bool| super::rpc_headers("t", "1", unary).into_iter().find(|(name, _)| name == "x-cursor-agent-allowed-tools").map(|(_, value)| value);
    assert_eq!((limit(false).as_deref(), limit(true)), (Some("mcp_tool_call"), None));
}

/// Three failed rounds (0.5, 1.5, 3 s apart) answer the static list and keep nothing.
#[tokio::test(start_paused = true)]
async fn a_catalog_that_never_answers_lists_the_static_models() {
    let (http, adapter) = lists_with(|_| (500, Vec::new()));
    let records = adapter.models().expect("lists").list_models().await.unwrap();
    assert_eq!(records[0].id, "auto");
    assert!(records.iter().any(|r| r.id == "composer-2.5"));
    // Four rounds of the two calls.
    assert_eq!(http.requests.lock().unwrap().len(), 8);
    assert!(adapter.catalog.load_full().is_none());
    // Neither the catalog nor the cached-model-info rows keep the static list.
    use crate::catalog::CachedModelInfo;
    assert!(adapter.cached_row("composer-2.5").is_none());
    let (_, cached) = lists_with(|_| (500, Vec::new()));
    assert!(cached.cached_models("t").await.unwrap().iter().any(|m| m.id == "composer-2.5"));
    assert!(cached.catalog.load_full().is_none(), "a send's catalog read keeps no fallback either");
}
