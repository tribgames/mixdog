//! The three listings against Node's recorded output (`cases.json`: Node's
//! `listModels` paths run with stubbed fetch and an empty data dir).

use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use bytes::Bytes;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::ModelListing;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::Provenance;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::WireRequest;
use serde_json::Value;
use serde_json::json;

use super::super::adapter::GoogleAdapter;
use super::super::auth::ApiKeyAuth;
use super::super::auth::Authorization;
use super::super::auth::RequestAuth;
use super::super::codec::GEMINI_ORIGIN;
use super::super::codec::GoogleCodec;
use super::super::policy;
use super::super::traits::ModelTraits;
use super::super::traits::ThinkingControl;
use super::*;
use crate::transport::HttpResponse;
use crate::transport::HttpSend;
use crate::transport::testing::Once;
const ANTIGRAVITY_ORIGIN: &str = "https://daily-cloudcode-pa.googleapis.com";

/// Serves the scripted answers in order and keeps what was sent.
struct Scripted {
    answers: Mutex<Vec<(u16, String)>>,
    sent: Mutex<Vec<WireRequest>>,
}

impl Scripted {
    fn new(answers: Vec<(u16, String)>) -> Arc<Self> {
        let mut answers = answers;
        answers.reverse();
        Arc::new(Self { answers: Mutex::new(answers), sent: Mutex::default() })
    }

    fn sent(&self) -> Vec<WireRequest> {
        self.sent.lock().unwrap().clone()
    }
}

#[async_trait]
impl HttpSend for Scripted {
    async fn send(&self, request: WireRequest, _exchange: crate::transport::Exchange) -> Result<HttpResponse, ProviderError> {
        self.sent.lock().unwrap().push(request);
        let (status, body) = self.answers.lock().unwrap().pop().expect("an answer was scripted");
        Ok(HttpResponse { status, headers: vec![], body: Box::new(Once(Some(Bytes::from(body)))) })
    }
}

struct Levels(ThinkingControl);

impl ModelTraits for Levels {
    fn is_gemini_family(&self, model: &str) -> bool {
        model.starts_with("gemini-")
    }
    fn thinking(&self, _: &str) -> ThinkingControl {
        self.0.clone()
    }
}

fn traits() -> Arc<dyn ModelTraits> {
    Arc::new(Levels(ThinkingControl::Unspecified))
}

struct Bearer;

#[async_trait]
impl RequestAuth for Bearer {
    async fn authorize(&self) -> Result<Authorization, ProviderError> {
        Ok(Authorization { headers: vec![("authorization".into(), "Bearer ya29.test".into())], identity: String::new() })
    }
    async fn rejected(&self, _: &Authorization) -> bool {
        false
    }
}

fn antigravity_adapter(http: Arc<Scripted>, project: &str, traits: Arc<dyn ModelTraits>) -> GoogleAdapter {
    GoogleAdapter::new(GoogleCodec::antigravity(ANTIGRAVITY_ORIGIN, project, "2.19.1", traits), policy::antigravity(), http, Arc::new(Bearer), String::new())
}

#[tokio::test]
async fn an_account_without_a_project_posts_an_empty_object() {
    let http = Scripted::new(vec![(200, json!({"models": {}}).to_string())]);
    let _ = antigravity_adapter(http.clone(), "", traits()).list_models().await;
    assert_eq!(http.sent()[0].body, b"{}");
}

fn request(model: &str, effort: &str, thinking_level: Option<&str>) -> ModelRequest {
    let options = RequestOptions {
        effort: Some(effort.into()),
        model_parameters: thinking_level.map(|level| json!({"thinkingLevel": level, "keep": 1})),
        ..RequestOptions::default()
    };
    ModelRequest { model: model.into(), messages: vec![Message::new(Role::User, Content::Text("hi".into()))], tools: vec![], options }
}

#[tokio::test]
async fn an_unlisted_id_is_sent_as_it_is() {
    let http = Scripted::new(vec![(400, json!({"error": {"code": 400}}).to_string())]);
    let adapter = antigravity_adapter(http.clone(), "p", traits());
    let _ = adapter.attempt(Arc::new(request("gemini-9-unlisted", "low", None))).await;
    let body: Value = serde_json::from_slice(&http.sent()[0].body).unwrap();
    assert_eq!(body["model"], "gemini-9-unlisted");
    assert_eq!(body["request"]["generationConfig"]["thinkingConfig"]["thinkingLevel"], "low");
}

#[tokio::test]
async fn a_catalog_ladder_narrows_the_levels_of_a_bare_gemini_wire() {
    let raw = json!({"models": {
        "gemini-3-flash": {"displayName": "Gemini 3 Flash", "maxTokens": 10, "supportsThinking": true},
        "claude-sonnet-4-6": {"displayName": "Claude Sonnet 4.6", "maxTokens": 10, "supportsThinking": true},
        "gpt-oss-120b": {"displayName": "GPT-OSS 120B", "maxTokens": 10, "supportsThinking": true},
        "gemini-3-quiet": {"displayName": "Gemini 3 Quiet", "maxTokens": 10, "supportsThinking": false},
    }});
    let levels = |control: ThinkingControl| {
        let records = antigravity_records(raw.to_string().as_bytes(), &Levels(control)).expect("listed");
        records.into_iter().map(|r| (r.id, r.reasoning_levels)).collect::<Vec<_>>()
    };
    let strings = |items: &[&str]| items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let narrowed = levels(ThinkingControl::Levels(strings(&["Minimal", "low", "high"])));
    assert!(narrowed.contains(&("gemini-3-flash".into(), strings(&["low", "high"]))));
    // Claude takes the gateway's levels whatever a catalog says; GPT-OSS and a
    // model the gateway does not flag as thinking-capable have none.
    assert!(narrowed.contains(&("claude-sonnet-4-6".into(), strings(&["low", "medium", "high"]))));
    assert!(narrowed.contains(&("gpt-oss-120b".into(), vec![])));
    assert!(narrowed.contains(&("gemini-3-quiet".into(), vec![])));
    let open = levels(ThinkingControl::Unspecified);
    assert!(open.contains(&("gemini-3-flash".into(), strings(&["low", "medium", "high"]))));
}

/// The roster's shape, ids and display names as this machine's cached live roster holds them (wire id, display name), plus
/// the three flagged rows it carries: `gemini-4-carbon-disabled` (`disabled`), and two `chat_*` ids (`isInternal`).
fn live_roster() -> Value {
    let rows = [
        ("claude-sonnet-5-5-high", "Claude Sonnet 5.5 (High)"),
        ("claude-sonnet-5-5-medium", "Claude Sonnet 5.5 (Medium)"),
        ("claude-sonnet-5-5-low", "Claude Sonnet 5.5 (Low)"),
        ("claude-opus-5-5-high", "Claude Opus 5.5 (High)"),
        ("claude-opus-5-5-medium", "Claude Opus 5.5 (Medium)"),
        ("claude-opus-5-5-low", "Claude Opus 5.5 (Low)"),
        ("gemini-4-hydrogen-high", "Gemini 4 Hydrogen (High)"),
        ("gemini-4-hydrogen-medium", "Gemini 4 Hydrogen (Medium)"),
        ("gemini-4-hydrogen-low", "Gemini 4 Hydrogen (Low)"),
        ("gemini-4-neon-high", "Gemini 4 Neon (High)"),
        ("gemini-4-neon-medium", "Gemini 4 Neon (Medium)"),
        ("gemini-4-neon-low", "Gemini 4 Neon (Low)"),
        ("gemini-4-neon-xhigh", "Gemini 4 Neon (XHigh)"),
        ("gemini-4-argon-high", "Gemini 4 Argon (High)"),
        ("gemini-4-argon-medium", "Gemini 4 Argon (Medium)"),
        ("gemini-4-argon-low", "Gemini 4 Argon (Low)"),
        ("gemini-3.8-flash-high", "Gemini 3.8 Flash (High)"),
        ("gemini-3.8-flash-medium", "Gemini 3.8 Flash (Medium)"),
        ("gemini-3.8-flash-low", "Gemini 3.8 Flash (Low)"),
        ("gpt-oss-120b-medium", "GPT-OSS 120B (Medium)"),
        ("gemini-3-flash", "Gemini 3 Flash"),
        ("gemini-2.5-pro", "Gemini 2.5 Pro"),
    ];
    let mut models = serde_json::Map::new();
    for (wire, display) in rows {
        models.insert(wire.into(), json!({ "displayName": display, "maxTokens": 1_000_000, "maxOutputTokens": 64_000, "supportsThinking": true }));
    }
    models.insert(
        "gemini-4-carbon-disabled".into(),
        json!({ "displayName": "Gemini 4 Carbon", "maxTokens": 1_048_576, "disabled": true, "tagTitle": "Unavailable" }),
    );
    models.insert("model-hidden-from-users".into(), json!({ "displayName": "Hidden Model", "maxTokens": 32_768, "isInternal": true }));
    json!({ "models": models })
}

/// An XHigh row is the fourth effort of its model, and the old standalone id still resolves.
#[test]
fn an_xhigh_row_is_the_fourth_effort_of_its_model() {
    let records = antigravity_records(live_roster().to_string().as_bytes(), &Levels(ThinkingControl::Unspecified)).expect("listed");
    assert_eq!(records.iter().filter(|r| r.id.contains("neon")).count(), 1);
    let neon = records.iter().find(|r| r.id == "gemini-4-neon").expect("one Neon row");
    assert_eq!(neon.reasoning_levels, ["low", "medium", "high", "xhigh"]);
    assert_eq!(resolve_wire(&records, "gemini-4-neon", Some("xhigh")), ("gemini-4-neon-xhigh".to_owned(), None));
    assert_eq!(resolve_wire(&records, "gemini-4-neon-xhigh", Some("high")), ("gemini-4-neon-xhigh".to_owned(), None));
}

/// A session pinned to the old standalone XHigh id sends that wire id once and no thinkingLevel of its own, with a
/// tier map, a restored v2 cache that still holds the standalone row, or no roster at all.
#[tokio::test]
async fn a_session_pinned_to_the_old_xhigh_id_sends_no_second_effort() {
    let mut standalone = ModelRecord::new("gemini-4-neon-xhigh");
    standalone.wire = Some(WireIds::One("gemini-4-neon-xhigh".into()));
    standalone.reasoning_levels = vec!["low".into(), "medium".into(), "high".into()];
    let merged = antigravity_records(live_roster().to_string().as_bytes(), &Levels(ThinkingControl::Unspecified)).expect("listed");
    for roster in [merged, vec![standalone], Vec::new()] {
        for explicit in [Some("high"), None] {
            let http = Scripted::new(vec![(400, json!({"error": {"code": 400}}).to_string())]);
            let adapter = antigravity_adapter(http.clone(), "p", traits()).with_roster(&roster);
            let mut pinned = request("gemini-4-neon-xhigh", "high", Some("high"));
            if explicit.is_none() {
                pinned.options.effort = None;
            }
            let _ = adapter.attempt(Arc::new(pinned)).await;
            let body: Value = serde_json::from_slice(&http.sent()[0].body).unwrap();
            assert_eq!(body["model"], "gemini-4-neon-xhigh");
            let config = &body["request"]["generationConfig"];
            assert!(config.get("thinkingConfig").is_none_or(|c| c.get("thinkingLevel").is_none()), "{config}");
        }
    }
}

/// A row the service marks disabled or internal is not a model: it answers 404 when asked for, so the catalog never offers it.
#[test]
fn a_disabled_or_internal_roster_row_is_not_listed() {
    let records = antigravity_records(live_roster().to_string().as_bytes(), &Levels(ThinkingControl::Unspecified)).expect("listed");
    let ids: Vec<&str> = records.iter().map(|r| r.id.as_str()).collect();
    assert!(!ids.iter().any(|id| id.contains("carbon") || id.contains("hidden")), "{ids:?}");
    let wires: Vec<String> = records
        .iter()
        .flat_map(|r| match &r.wire {
            Some(WireIds::One(w)) => vec![w.clone()],
            Some(WireIds::Tiers(t)) => t.iter().map(|(_, w)| w.clone()).collect(),
            None => vec![],
        })
        .collect();
    assert!(!wires.iter().any(|w| w.contains("carbon") || w.contains("hidden")), "{wires:?}");
    assert!(ids.contains(&"gemini-4-argon"), "the served rows are still listed: {ids:?}");
}

/// The offline list holds only what the live roster lists: every fallback id is a model of it, each of its wire ids a wire id
/// of that model, none a retired id, and the default model (the first) among them.
#[test]
fn the_offline_fallback_holds_only_models_the_live_roster_serves() {
    let records = antigravity_records(live_roster().to_string().as_bytes(), &Levels(ThinkingControl::Unspecified)).expect("listed");
    for (id, _, wires) in crate::catalog::ANTIGRAVITY_FALLBACK {
        let record = records.iter().find(|r| r.id == id).unwrap_or_else(|| panic!("the fallback row {id} is not in the live roster"));
        let served: Vec<String> = match &record.wire {
            Some(WireIds::One(w)) => vec![w.clone()],
            Some(WireIds::Tiers(t)) => t.iter().map(|(_, w)| w.clone()).collect(),
            None => vec![],
        };
        for wire in wires {
            assert!(served.iter().any(|w| w == wire), "{id}: wire id {wire} is not served; the roster has {served:?}");
        }
    }
    for retired in ["gemini-3.1-pro", "claude-opus-4-6-thinking", "claude-sonnet-4-6"] {
        assert!(!crate::catalog::ANTIGRAVITY_FALLBACK.iter().any(|(id, _, wires)| *id == retired || wires.contains(&retired)), "{retired} is retired");
    }
    assert!(records.iter().any(|r| r.id == DEFAULT_ANTIGRAVITY_MODEL), "the default model is served");
}

/// The Gemini list that outlives its timer reads as the real Node function did (`sites.geminiModelList`):
/// `AbortSignal.timeout`'s own error, not `fetch failed`.
#[tokio::test(start_paused = true)]
async fn a_gemini_list_that_outlives_its_timer_reads_as_nodes() {
    use crate::transport::site_probe::TimingOut;
    use crate::transport::site_probe::assert_thrown;
    use crate::transport::site_probe::assert_transport;

    let transport = TimingOut::new();
    let adapter =
        GoogleAdapter::new(GoogleCodec::gemini(GEMINI_ORIGIN, traits()), policy::gemini(), transport.clone(), Arc::new(ApiKeyAuth::new("k")), String::new());
    let error = adapter.list_models().await.expect_err("the list never answers");
    assert_transport("geminiModelList", &transport);
    assert_thrown("geminiModelList", &error.message);
}

fn vertex_adapter<H: HttpSend + 'static>(http: Arc<H>, place: super::super::serving::VertexPlace, auth: Arc<dyn RequestAuth>) -> GoogleAdapter {
    GoogleAdapter::new(GoogleCodec::vertex(place, traits()), policy::gemini(), http, auth, String::new())
}

#[tokio::test]
async fn vertex_express_adds_discovered_gemini_models_to_the_table() {
    use super::super::serving::VertexPlace;
    struct PublisherEndpoint {
        max_page_size: u64,
        pages: Vec<(Option<&'static str>, Value)>,
        sent: Mutex<Vec<WireRequest>>,
    }

    #[async_trait]
    impl HttpSend for PublisherEndpoint {
        async fn send(&self, request: WireRequest, _exchange: crate::transport::Exchange) -> Result<HttpResponse, ProviderError> {
            let parsed = url::Url::parse(&request.url).expect("valid publisher listing url");
            let page_size = parsed.query_pairs().find(|(k, _)| k == "pageSize").map(|(_, v)| v.into_owned());
            let page_token = parsed.query_pairs().find(|(k, _)| k == "pageToken").map(|(_, v)| v.into_owned());
            self.sent.lock().unwrap().push(request);
            if let Some(size) = page_size
                && size.parse::<u64>().ok().is_none_or(|n| n > self.max_page_size)
            {
                let body = json!({
                    "error": {
                        "code": 400,
                        "message": format!("Page size should be non-negative and the maximum size is {}.", self.max_page_size),
                        "status": "INVALID_ARGUMENT"
                    }
                })
                .to_string();
                return Ok(HttpResponse { status: 400, headers: vec![], body: Box::new(Once(Some(Bytes::from(body)))) });
            }
            let body = self.pages.iter().find(|(token, _)| *token == page_token.as_deref()).expect("a scripted page for the token").1.to_string();
            Ok(HttpResponse { status: 200, headers: vec![], body: Box::new(Once(Some(Bytes::from(body)))) })
        }
    }

    let page1 = json!({
        "publisherModels": [
            {"name": "publishers/google/models/gemini-4-argon", "versionId": "009", "launchStage": "GA"},
            {"name": "publishers/google/models/gemini-9-neon", "versionId": "001", "launchStage": "GA"},
            {"name": "publishers/google/models/gemini-9-neon-20260101", "launchStage": "GA"},
            {"name": "publishers/google/models/gemini-2.5-flash-preview-tts", "launchStage": "GA"},
            {"name": "publishers/google/models/gemini-live-2.5-flash", "launchStage": "GA"},
            {"name": "publishers/google/models/gemini-embedding-001", "launchStage": "GA"},
            {"name": "publishers/google/models/gemma-3", "launchStage": "GA"}
        ],
        "nextPageToken": "t2"
    });
    let page2 = json!({
        "publisherModels": [{"name": "publishers/google/models/gemini-9-hydrogen", "launchStage": "GA"}],
        "nextPageToken": "t3"
    });
    let page3 = json!({"publisherModels": [{"name": "publishers/google/models/gemini-9-neon-lite", "launchStage": "PRIVATE_PREVIEW"}]});
    let http = Arc::new(PublisherEndpoint { max_page_size: 300, pages: vec![(None, page1), (Some("t2"), page2), (Some("t3"), page3)], sent: Mutex::default() });
    let adapter = vertex_adapter(http.clone(), VertexPlace::express(), Arc::new(ApiKeyAuth::new("k")));
    let records = adapter.models().expect("lists models").list_models().await.expect("listed");
    let ids: Vec<&str> = records.iter().map(|r| r.id.as_str()).collect();
    // A model absent from the table is discovered across pages; no launch stage hides one.
    assert_eq!(&ids[ids.len() - 3..], ["gemini-9-neon", "gemini-9-hydrogen", "gemini-9-neon-lite"]);
    assert_eq!(ids.len(), 55);
    // Non-chat models and a dated snapshot beside its alias are the sanitizer's to drop.
    for gone in ["gemini-2.5-flash-preview-tts", "gemini-live-2.5-flash", "gemini-9-neon-20260101", "gemini-embedding-001", "gemma-3"] {
        assert!(!ids.contains(&gone), "{gone}");
    }
    // A collision keeps the table's hand-written facts.
    let argon = records.iter().find(|r| r.id == "gemini-4-argon").unwrap();
    assert_eq!((argon.name.as_deref(), argon.context_window), (Some("Gemini 4 Argon"), Some(1_048_576)));
    assert_eq!(argon.picker.reasoning_options[0].values, ["low", "medium", "high"]);
    assert!(argon.raw.is_none());
    let neon = records.iter().find(|r| r.id == "gemini-9-neon").unwrap();
    assert!(neon.picker.model_parameter_options.is_empty() && neon.picker.reasoning_options.is_empty());
    assert!(neon.raw.is_none());
    // Express: one publisher, default API page size, paged by token to the end.
    let sent = http.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[0].url, "https://aiplatform.googleapis.com/v1beta1/publishers/google/models");
    assert_eq!(sent[1].url, "https://aiplatform.googleapis.com/v1beta1/publishers/google/models?pageToken=t2");
    assert_eq!(sent[2].url, "https://aiplatform.googleapis.com/v1beta1/publishers/google/models?pageToken=t3");
    assert!(sent.iter().all(|req| !req.url.contains("pageSize")));
    // A table row keeps its hand-written facts.
    assert!(records.iter().any(|r| r.id == "xai/grok-4.7"));
}

/// A Vertex model the documented table names carries its ladder into the picker with no catalog loaded: Hydrogen's takes
/// `xhigh` (PR #369: HTTP 200), Argon's does not (HTTP 400); a model the table does not name declares none of its own.
#[test]
fn a_documented_vertex_model_carries_its_ladder_without_a_catalog() {
    let found =
        [("google", json!({"name": "publishers/google/models/gemini-4-hydrogen"})), ("google", json!({"name": "publishers/google/models/gemini-9-neon"}))];
    let table = vertex_table();
    let added = vertex_discovered(&found, &table);
    let ladder = |records: &[ModelRecord], id: &str| -> Vec<Vec<String>> {
        records.iter().find(|r| r.id == id).expect(id).picker.reasoning_options.iter().map(|o| o.values.clone()).collect()
    };
    assert_eq!(ladder(&added, "gemini-4-hydrogen"), [["low", "medium", "high", "xhigh"]]);
    assert_eq!(ladder(&table, "gemini-4-argon"), [["low", "medium", "high"]]);
    assert!(ladder(&added, "gemini-9-neon").is_empty());
    let stated = |records: &[ModelRecord], id: &str| records.iter().find(|r| r.id == id).expect(id).efforts_stated;
    assert!(stated(&added, "gemini-4-hydrogen") && stated(&table, "gemini-4-argon"), "a documented ladder is stated");
    assert!(!stated(&added, "gemini-9-neon"));
}

/// The Gemini-wire traits of `provider` over a catalog holding `rows`, its listing, as the catalog records them.
fn provider_traits(provider: &str, rows: Vec<ModelRecord>) -> Arc<dyn ModelTraits> {
    let id = mixdog_protocol::ProviderId::from(provider);
    let mut snapshot = crate::catalog::CatalogSnapshot::default();
    snapshot.models.insert(id.clone(), rows.into_iter().map(|row| crate::catalog::catalog_record(&id, row)).collect());
    let catalog = Arc::new(crate::catalog::ProviderCatalog::new(snapshot));
    let traits: Arc<dyn crate::catalog::ModelTraits> = Arc::new(crate::catalog::CatalogTraits::new(catalog, id));
    Arc::new(super::super::traits::CatalogGoogleTraits(vec![traits]))
}

/// A bare Antigravity row the gateway flags only `supportsThinking` is offered the client's default ladder, which the
/// provider never stated: its effort goes out as v1.5.0 sent it, `minimal` included, and the wire's four levels still
/// keep `xhigh` from being sent.
#[tokio::test]
async fn a_bare_antigravity_rows_default_ladder_checks_nothing() {
    let raw = json!({"models": {"gemini-3-flash": {"displayName": "Gemini 3 Flash", "maxTokens": 10, "supportsThinking": true}}});
    let records = antigravity_records(raw.to_string().as_bytes(), &Levels(ThinkingControl::Unspecified)).expect("listed");
    assert_eq!(records[0].reasoning_levels, ["low", "medium", "high"], "the picker is offered the client's default");
    let traits = provider_traits("antigravity-oauth", records.clone());
    for (effort, sent) in [("minimal", true), ("high", true), ("xhigh", false)] {
        let http = Scripted::new(vec![(400, json!({"error": {"code": 400}}).to_string())]);
        let adapter = antigravity_adapter(http.clone(), "p", traits.clone()).with_roster(&records);
        let _ = adapter.attempt(Arc::new(request("gemini-3-flash", effort, None))).await;
        match http.sent().first() {
            Some(wire) => {
                assert!(sent, "{effort} was sent");
                let body: Value = serde_json::from_slice(&wire.body).unwrap();
                assert_eq!(body["request"]["generationConfig"]["thinkingConfig"]["thinkingLevel"], effort);
            }
            None => assert!(!sent, "{effort} was refused before sending"),
        }
    }
}

/// A ladder a serving vendor lends a relay's row is offered but checks nothing: OpenCode Go sends what v1.5.0 sent. A
/// ladder the provider's own catalog entry declares is checked: the Gemini API sends its `xhigh` and refuses the
/// `minimal` it leaves out, and OpenCode Go refuses `minimal` for a Gemini model its own entry declares.
#[test]
fn a_lent_ladder_is_offered_and_a_stated_one_is_checked() {
    let effort = |values: &[&str]| json!([{"type": "effort", "values": values}]);
    let lookup = crate::catalog::ListingLookup::with_models_dev(&json!({
        "google": {"models": {"gemini-9-x": {"id": "gemini-9-x", "reasoning": true, "reasoning_options": effort(&["low", "medium", "high", "xhigh"])}}},
        "opencode-go": {"models": {"gemini-9-y": {
            "id": "gemini-9-y", "reasoning": true, "provider": {"npm": "@ai-sdk/google"}, "reasoning_options": effort(&["low", "medium", "high"]),
        }}},
    }));
    let listed = |provider: &str, ids: &[&str]| lookup.enrich_listed(provider, ids.iter().map(|id| ModelRecord::new(*id)).collect());
    let gemini = listed("gemini", &["gemini-9-x"]);
    let opencode = listed("opencode-go-oauth", &["gemini-9-x", "gemini-9-y"]);
    let lent = opencode.iter().find(|r| r.id == "gemini-9-x").unwrap();
    assert_eq!(lent.picker.reasoning_options[0].values, ["low", "medium", "high", "xhigh"], "the lent ladder is still offered");
    assert_eq!(lent.enriched.0.as_ref().unwrap()["reasoningOptions"], effort(&["low", "medium", "high", "xhigh"]), "the stored row is unmarked");
    let level = |traits: &Arc<dyn ModelTraits>, model: &str, effort: &str| {
        let inner = GoogleCodec::gemini(GEMINI_ORIGIN, traits.clone()).build_inner(&request(model, effort, None)).map_err(|e| e.kind)?;
        Ok::<_, ErrorKind>(inner["generationConfig"]["thinkingConfig"]["thinkingLevel"].clone())
    };
    let gemini = provider_traits("gemini", gemini);
    assert_eq!(level(&gemini, "gemini-9-x", "xhigh"), Ok(json!("xhigh")));
    assert_eq!(level(&gemini, "gemini-9-x", "minimal"), Err(ErrorKind::InvalidRequest));
    let opencode = provider_traits("opencode-go-oauth", opencode);
    assert_eq!(level(&opencode, "gemini-9-x", "minimal"), Ok(json!("minimal")));
    assert_eq!(level(&opencode, "gemini-9-x", "xhigh"), Err(ErrorKind::InvalidRequest));
    assert_eq!(level(&opencode, "gemini-9-y", "high"), Ok(json!("high")));
    assert_eq!(level(&opencode, "gemini-9-y", "minimal"), Err(ErrorKind::InvalidRequest));
}

/// The Gemini-wire traits of `provider` over an empty catalog (no listing has answered) reading `lookup`'s resident tables.
fn unlisted_traits(provider: &str, lookup: &crate::catalog::ListingLookup) -> Arc<dyn ModelTraits> {
    let catalog = Arc::new(crate::catalog::ProviderCatalog::new(crate::catalog::CatalogSnapshot::default()));
    let traits: Arc<dyn crate::catalog::ModelTraits> = Arc::new(crate::catalog::CatalogTraits::new(catalog, provider.into()).with_listing(lookup.clone()));
    Arc::new(super::super::traits::CatalogGoogleTraits(vec![traits]))
}

/// A first send before any listing, with none running, keeps to the ladder the provider's own resident catalog entry
/// declares: the Gemini API sends the `xhigh` its entry declares. Antigravity's picker is lent the same ladder by the
/// serving vendor, which it never states, so its `xhigh` is refused before sending while a gateway level goes out.
#[tokio::test]
async fn a_first_send_before_any_listing_takes_an_own_xhigh_and_refuses_a_borrowed_one() {
    let lookup = crate::catalog::ListingLookup::with_models_dev(&json!({
        "google": {"models": {"gemini-9-neon": {"id": "gemini-9-neon", "reasoning": true, "reasoning_options": [{"type": "effort", "values": ["low", "medium", "high", "xhigh"]}]}}},
    }));
    let http = Scripted::new(vec![(400, json!({"error": {"code": 400}}).to_string())]);
    let gemini = GoogleAdapter::new(
        GoogleCodec::gemini(GEMINI_ORIGIN, unlisted_traits("gemini", &lookup)),
        policy::gemini(),
        http.clone(),
        Arc::new(ApiKeyAuth::new("k")),
        String::new(),
    );
    let _ = gemini.attempt(Arc::new(request("gemini-9-neon", "xhigh", None))).await;
    let body: Value = serde_json::from_slice(&http.sent()[0].body).unwrap();
    assert_eq!(body["generationConfig"]["thinkingConfig"]["thinkingLevel"], "xhigh");

    let offered = lookup.enrich_listed("antigravity-oauth", vec![ModelRecord::new("gemini-9-neon")]);
    assert_eq!(offered[0].picker.reasoning_options[0].values, ["low", "medium", "high", "xhigh"], "the picker offers the vendor's ladder");
    let traits = unlisted_traits("antigravity-oauth", &lookup);
    for (effort, sent) in [("high", true), ("xhigh", false)] {
        let http = Scripted::new(vec![(400, json!({"error": {"code": 400}}).to_string())]);
        let _ = antigravity_adapter(http.clone(), "p", traits.clone()).attempt(Arc::new(request("gemini-9-neon", effort, None))).await;
        assert_eq!(!http.sent().is_empty(), sent, "{effort}");
    }
}

/// The ladder Google documents for each model that takes another than the wire's four, its cyber variants included.
#[test]
fn each_documented_model_has_its_own_ladder() {
    for (id, levels) in [
        ("gemini-3.1-pro-preview", &["low", "medium", "high"][..]),
        ("gemini-3-pro-preview", &["low", "high"]),
        ("gemini-3.7-flash", &["low", "medium", "high"]),
        ("gemini-3.8-flash-cyber", &["low", "medium", "high"]),
        ("gemini-4-argon-cyber-permissive", &["low", "medium", "high"]),
        ("gemini-4-carbon", &["low", "medium", "high"]),
        ("gemini-4-neon", &["low", "medium", "high", "xhigh"]),
        ("models/gemini-4-hydrogen", &["low", "medium", "high", "xhigh"]),
    ] {
        assert_eq!(documented_levels(id).expect(id), levels, "{id}");
    }
    assert_eq!(documented_levels("gemini-3.6-flash"), None);
}

/// Vertex AI's table rows keep the documented table's ladder, listed or not, as v1.5.0 offered it: Argon's is offered and
/// checked. A Gemini row it documents none for (3.6 Flash) is offered no effort whatever Vertex AI's catalog entry declares,
/// so the route's effort is dropped and its send carries no `thinkingLevel`; a level asked of it directly keeps the wire's
/// four.
#[tokio::test]
async fn vertex_table_rows_keep_the_documented_ladder_only() {
    use super::super::serving::VertexPlace;
    let lookup = crate::catalog::ListingLookup::with_models_dev(&json!({
        "google-vertex": {"models": {"gemini-3.6-flash": {"id": "gemini-3.6-flash", "reasoning": true, "reasoning_options": [{"type": "effort", "values": ["low", "medium", "high"]}]}}},
    }));
    let http = Scripted::new(vec![(200, json!({"publisherModels": []}).to_string())]);
    let listed = vertex_adapter(http, VertexPlace::express(), Arc::new(ApiKeyAuth::new("k"))).with_listing_lookup(lookup.clone()).list_models().await.unwrap();
    let picker_row = |id: &str| {
        let record = crate::catalog::catalog_record(&"vertex-ai".into(), listed.iter().find(|r| r.id == id).expect(id).clone());
        Value::Object(crate::service::admin_models::provider_model_cache_row("vertex-ai", &crate::service::model_listing::listing_value(&record), false))
    };
    let offered = |id: &str| crate::effort::effort_options_for("vertex-ai", &picker_row(id), None);
    assert_eq!(offered("gemini-4-argon"), ["low", "medium", "high"]);
    assert!(offered("gemini-3.6-flash").is_empty(), "3.6 Flash is offered no effort");
    let routed = crate::effort::coerce_effort_for("vertex-ai", &picker_row("gemini-3.6-flash"), "minimal", None);
    assert_eq!(routed, None, "the route's effort is dropped");
    let vertex = |rows: Vec<ModelRecord>| {
        let id = mixdog_protocol::ProviderId::from("vertex-ai");
        let mut snapshot = crate::catalog::CatalogSnapshot::default();
        snapshot.models.insert(id.clone(), rows.into_iter().map(|row| crate::catalog::catalog_record(&id, row)).collect());
        let catalog = crate::catalog::CatalogTraits::new(Arc::new(crate::catalog::ProviderCatalog::new(snapshot)), id).with_listing(lookup.clone());
        Arc::new(super::super::traits::provider_traits("vertex-ai", Arc::new(catalog))) as Arc<dyn ModelTraits>
    };
    let level = |traits: &Arc<dyn ModelTraits>, request: &ModelRequest| {
        let inner = GoogleCodec::vertex(VertexPlace::express(), traits.clone()).build_inner(request).map_err(|e| e.kind)?;
        Ok::<_, ErrorKind>(inner["generationConfig"]["thinkingConfig"]["thinkingLevel"].clone())
    };
    for (traits, when) in [(vertex(listed.clone()), "listed"), (vertex(Vec::new()), "unlisted")] {
        assert_eq!(traits.thinking("gemini-4-argon"), ThinkingControl::Levels(offered("gemini-4-argon")), "{when}");
        let mut send = request("gemini-3.6-flash", "minimal", None);
        send.options.effort = routed.clone();
        assert_eq!(level(&traits, &send), Ok(Value::Null), "{when}: no thinkingLevel");
        assert_eq!(level(&traits, &request("gemini-3.6-flash", "minimal", None)), Ok(json!("minimal")), "{when}");
        assert_eq!(level(&traits, &request("gemini-3.6-flash", "xhigh", None)), Err(ErrorKind::InvalidRequest), "{when}");
    }
}

/// A send that asks for no thinking level reads no ladder: the model's traits are never asked, so no catalog entry or
/// roster is read for it; a send that asks for one is checked.
#[test]
fn a_send_without_effort_reads_no_ladder() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Counted(AtomicUsize);
    impl ModelTraits for Counted {
        fn is_gemini_family(&self, model: &str) -> bool {
            model.starts_with("gemini-")
        }
        fn thinking(&self, _: &str) -> ThinkingControl {
            self.0.fetch_add(1, Ordering::SeqCst);
            ThinkingControl::Unspecified
        }
    }
    let counted = Arc::new(Counted(AtomicUsize::new(0)));
    let codec = GoogleCodec::gemini(GEMINI_ORIGIN, counted.clone());
    let mut plain = request("gemini-9-x", "high", None);
    plain.options.effort = None;
    let inner = codec.build_inner(&plain).unwrap();
    assert!(inner["generationConfig"]["thinkingConfig"].get("thinkingLevel").is_none());
    assert_eq!(counted.0.load(Ordering::SeqCst), 0, "no ladder is read");
    assert_eq!(codec.build_inner(&request("gemini-9-x", "high", None)).unwrap()["generationConfig"]["thinkingConfig"]["thinkingLevel"], "high");
    assert_eq!(counted.0.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_failed_vertex_publisher_listing_logs_status_and_message_and_keeps_prior_models() {
    use super::super::serving::VertexPlace;
    let ok_page = json!({"publisherModels": [{"name": "publishers/google/models/gemini-9-neon", "launchStage": "GA"}]}).to_string();
    let err_body = serde_json::to_string_pretty(&json!({
        "error": {
            "code": 400,
            "message": "Page size should be non-negative and the maximum size is 300.",
            "status": "INVALID_ARGUMENT"
        }
    }))
    .unwrap();
    let http = Scripted::new(vec![(200, ok_page), (400, err_body)]);
    let adapter = vertex_adapter(http, VertexPlace::express(), Arc::new(ApiKeyAuth::new("k")));

    let first = adapter.models().unwrap().list_roster().await.unwrap();
    assert_eq!(first.provenance, Provenance::Fetched);
    assert!(first.rows.iter().any(|r| r.id == "gemini-9-neon"));

    let (lines, _capture) = mixdog_rt::node_log::capture();
    let second = adapter.models().unwrap().list_roster().await.unwrap();
    assert_eq!(second.provenance, Provenance::Seed);
    assert!(second.rows.iter().any(|r| r.id == "gemini-9-neon"), "previous fetched list is kept");

    let logged: Vec<String> = lines.lock().unwrap().iter().map(|(_, _, line)| line.clone()).collect();
    let matching: Vec<&String> = logged.iter().filter(|l| l.contains("[vertex-ai] publisher google model listing failed")).collect();
    assert_eq!(matching.len(), 1, "expected one failure log line, got {logged:?}");
    let line = matching[0];
    assert!(!line.contains('\n') && !line.contains('\r'), "must be one line: {line:?}");
    assert!(line.contains("400"), "missing HTTP status: {line}");
    assert!(line.contains("Page size should be non-negative and the maximum size is 300."), "missing API message: {line}");
}

#[tokio::test]
async fn vertex_project_lists_anthropic_too_and_a_failed_listing_leaves_the_table() {
    use super::super::serving::VertexPlace;
    let google = json!({"publisherModels": []});
    let claude = json!({"publisherModels": [
        {"name": "publishers/anthropic/models/claude-opus-9", "launchStage": "GA"},
        {"name": "publishers/anthropic/models/claude-opus-4-5", "launchStage": "GA"}
    ]});
    let http = Scripted::new(vec![(200, google.to_string()), (200, claude.to_string())]);
    let adapter = vertex_adapter(http.clone(), VertexPlace::project("p", None, None), Arc::new(Bearer));
    let records = adapter.models().unwrap().list_models().await.unwrap();
    let added = records.last().unwrap();
    assert_eq!(added.id, "claude-opus-9");
    assert_eq!(added.family.as_deref(), Some("opus"));
    assert!(added.raw.is_none());
    assert!(http.sent()[1].url.contains("/publishers/anthropic/models"));

    // A permission refusal settles the refresh (asking again sooner changes nothing): the table or what was found stands.
    let http = Scripted::new(vec![(403, "{}".into()), (403, "{}".into())]);
    let adapter = vertex_adapter(http, VertexPlace::project("p", None, None), Arc::new(Bearer));
    let refused = adapter.models().unwrap().list_roster().await.unwrap();
    assert_eq!((refused.rows.len(), refused.provenance), (52, Provenance::Fetched));
    // One publisher refused beside one that lists: what the other found.
    let found = json!({"publisherModels": [{"name": "publishers/google/models/gemini-9-neon"}]}).to_string();
    let http = Scripted::new(vec![(200, found.clone()), (403, "{}".into())]);
    let adapter = vertex_adapter(http, VertexPlace::project("p", None, None), Arc::new(Bearer));
    let partly = adapter.models().unwrap().list_roster().await.unwrap();
    assert_eq!((partly.rows.len(), partly.provenance), (53, Provenance::Fetched));

    // A listing that fails is no answer: the roster is shown stale (asked again later) with what was found before.
    // Neither is a spent daily quota, which resets.
    let spent = json!({"error": {"code": 429, "status": "RESOURCE_EXHAUSTED", "details": [{
        "@type": "type.googleapis.com/google.rpc.QuotaFailure",
        "violations": [{"quotaId": "ListPublisherModelsRequestsPerDayPerProject"}]
    }]}})
    .to_string();
    let http = Scripted::new(vec![(200, found), (200, claude.to_string()), (500, "{}".into()), (500, "{}".into()), (429, spent), (200, claude.to_string())]);
    let adapter = vertex_adapter(http, VertexPlace::project("p", None, None), Arc::new(Bearer));
    let first = adapter.models().unwrap().list_roster().await.unwrap();
    assert_eq!((first.rows.len(), first.provenance), (54, Provenance::Fetched));
    for _ in ["a fault", "a spent quota"] {
        let later = adapter.models().unwrap().list_roster().await.unwrap();
        assert_eq!((later.rows.len(), later.provenance), (54, Provenance::Seed));
    }
}

/// Issue #613: the publisher listing names no project, so a gcloud user login says which one to bill or Google refuses it
/// for lacking a quota project; a service account and an express key send as before.
#[tokio::test]
async fn a_gcloud_user_login_names_its_project_on_the_publisher_listing() {
    use super::super::serving::VertexPlace;
    let google = json!({"publisherModels": [
        {"name": "publishers/google/models/gemini-4-hydrogen", "launchStage": "GA"},
        {"name": "publishers/google/models/gemini-4-neon", "launchStage": "GA"}
    ]})
    .to_string();
    let user_project =
        |request: &WireRequest| request.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("x-goog-user-project")).map(|(_, value)| value.clone());

    let http = Scripted::new(vec![(200, google.clone()), (200, json!({"publisherModels": []}).to_string())]);
    let adapter = vertex_adapter(http.clone(), VertexPlace::project("p", None, None).with_user_project("quota-proj"), Arc::new(Bearer));
    let ids: Vec<String> = adapter.models().unwrap().list_models().await.unwrap().into_iter().map(|r| r.id).collect();
    assert!(ids.iter().any(|id| id == "gemini-4-hydrogen") && ids.iter().any(|id| id == "gemini-4-neon"), "{ids:?}");
    let sent = http.sent();
    assert_eq!(sent.len(), 2);
    assert!(sent.iter().all(|request| user_project(request).as_deref() == Some("quota-proj")));

    let http = Scripted::new(vec![(200, google.clone()), (200, json!({"publisherModels": []}).to_string())]);
    let adapter = vertex_adapter(http.clone(), VertexPlace::project("p", None, None), Arc::new(Bearer));
    adapter.models().unwrap().list_models().await.unwrap();
    assert!(http.sent().iter().all(|request| user_project(request).is_none()), "a service account names no billing project");

    let http = Scripted::new(vec![(200, google)]);
    let adapter = vertex_adapter(http.clone(), VertexPlace::express(), Arc::new(ApiKeyAuth::new("k")));
    adapter.models().unwrap().list_models().await.unwrap();
    assert!(http.sent().iter().all(|request| user_project(request).is_none()), "an express key names no billing project");
}

#[tokio::test]
async fn a_discovered_claude_the_configured_location_does_not_serve_is_not_listed() {
    use super::super::serving::VertexPlace;
    let google = json!({"publisherModels": []}).to_string();
    let claude = json!({"publisherModels": [
        {"name": "publishers/anthropic/models/claude-sonnet-4"},
        {"name": "publishers/anthropic/models/claude-opus-9"}
    ]})
    .to_string();
    for (location, listed) in [("global", false), ("us-east5", true)] {
        let http = Scripted::new(vec![(200, google.clone()), (200, claude.clone())]);
        let adapter = vertex_adapter(http, VertexPlace::project("p", Some(location), None), Arc::new(Bearer));
        let records = adapter.models().unwrap().list_models().await.unwrap();
        assert_eq!(records.iter().any(|r| r.id == "claude-sonnet-4"), listed, "{location}");
    }
}

#[tokio::test]
async fn a_slow_publisher_listing_answers_the_table_inside_the_catalog_budget() {
    use super::super::serving::VertexPlace;
    struct Hang;
    #[async_trait]
    impl HttpSend for Hang {
        async fn send(&self, _: WireRequest, _: crate::transport::Exchange) -> Result<HttpResponse, ProviderError> {
            std::future::pending().await
        }
    }
    tokio::time::pause();
    let adapter = GoogleAdapter::new(
        GoogleCodec::vertex(VertexPlace::express(), traits()),
        policy::gemini(),
        Arc::new(Hang),
        Arc::new(ApiKeyAuth::new("k")),
        String::new(),
    );
    let began = tokio::time::Instant::now();
    let listed = adapter.models().unwrap().list_roster().await.unwrap();
    assert_eq!((listed.rows.len(), listed.provenance), (52, Provenance::Seed));
    assert!(began.elapsed() < crate::catalog::LIST_DEADLINE, "answered after {:?}", began.elapsed());
}

#[tokio::test]
async fn a_partial_publisher_listing_keeps_fetched_pages_and_marks_for_retry() {
    use super::super::serving::VertexPlace;
    struct SlowLaterPage {
        pages: Mutex<Vec<String>>,
    }
    #[async_trait]
    impl HttpSend for SlowLaterPage {
        async fn send(&self, _: WireRequest, _: crate::transport::Exchange) -> Result<HttpResponse, ProviderError> {
            let next = self.pages.lock().unwrap().pop();
            match next {
                Some(body) => Ok(HttpResponse { status: 200, headers: vec![], body: Box::new(Once(Some(Bytes::from(body)))) }),
                None => std::future::pending().await,
            }
        }
    }

    let page1 = json!({
        "publisherModels": [{"name": "publishers/google/models/gemini-9-neon", "launchStage": "GA"}],
        "nextPageToken": "t2"
    })
    .to_string();
    let page2 = json!({
        "publisherModels": [{"name": "publishers/google/models/gemini-9-hydrogen", "launchStage": "GA"}],
        "nextPageToken": "t3"
    })
    .to_string();
    let http = Arc::new(SlowLaterPage { pages: Mutex::new(vec![page2, page1]) });
    tokio::time::pause();
    let adapter = vertex_adapter(http, VertexPlace::express(), Arc::new(ApiKeyAuth::new("k")));

    let (lines, _capture) = mixdog_rt::node_log::capture();
    let began = tokio::time::Instant::now();
    let listed = adapter.models().unwrap().list_roster().await.unwrap();

    assert_eq!(listed.provenance, Provenance::Seed, "incomplete listing stays marked for retry");
    let ids: Vec<&str> = listed.rows.iter().map(|r| r.id.as_str()).collect();
    assert!(ids.contains(&"gemini-9-neon") && ids.contains(&"gemini-9-hydrogen"), "fetched pages must be kept: {ids:?}");
    assert_eq!(listed.rows.len(), 54);
    assert!(began.elapsed() < crate::catalog::LIST_DEADLINE, "answered after {:?}", began.elapsed());

    let logged: Vec<String> = lines.lock().unwrap().iter().map(|(_, _, line)| line.clone()).collect();
    let matching: Vec<&String> = logged.iter().filter(|l| l.contains("[vertex-ai] publisher google model listing timed out")).collect();
    assert_eq!(matching.len(), 1, "expected one timeout log line, got {logged:?}");
    assert!(matching[0].contains("2 pages") && matching[0].contains("2 models"), "missing counts in log line: {}", matching[0]);
}

#[tokio::test]
async fn a_partial_publisher_listing_merges_into_the_kept_set_across_later_failures() {
    use super::super::serving::VertexPlace;
    enum Step {
        Ok(String),
        Hang,
    }
    struct ScriptedSteps(Mutex<std::collections::VecDeque<Step>>);
    #[async_trait]
    impl HttpSend for ScriptedSteps {
        async fn send(&self, _: WireRequest, _: crate::transport::Exchange) -> Result<HttpResponse, ProviderError> {
            let step = self.0.lock().unwrap().pop_front().expect("a scripted step");
            match step {
                Step::Ok(body) => Ok(HttpResponse { status: 200, headers: vec![], body: Box::new(Once(Some(Bytes::from(body)))) }),
                Step::Hang => std::future::pending().await,
            }
        }
    }

    let first_complete = json!({"publisherModels": [{"name": "publishers/google/models/gemini-9-neon", "launchStage": "GA"}]}).to_string();
    let partial_page1 = json!({
        "publisherModels": [{"name": "publishers/google/models/gemini-9-hydrogen", "launchStage": "GA"}],
        "nextPageToken": "t2"
    })
    .to_string();
    let final_complete = json!({"publisherModels": [{"name": "publishers/google/models/gemini-9-neon-lite", "launchStage": "GA"}]}).to_string();
    let http = Arc::new(ScriptedSteps(Mutex::new(std::collections::VecDeque::from([
        Step::Ok(first_complete),
        Step::Ok(partial_page1),
        Step::Hang,
        Step::Hang,
        Step::Ok(final_complete),
    ]))));
    tokio::time::pause();
    let adapter = vertex_adapter(http, VertexPlace::express(), Arc::new(ApiKeyAuth::new("k")));

    let first = adapter.models().unwrap().list_roster().await.unwrap();
    assert_eq!(first.provenance, Provenance::Fetched);
    assert!(first.rows.iter().any(|r| r.id == "gemini-9-neon"));

    let second = adapter.models().unwrap().list_roster().await.unwrap();
    assert_eq!(second.provenance, Provenance::Seed);
    assert!(second.rows.iter().any(|r| r.id == "gemini-9-neon") && second.rows.iter().any(|r| r.id == "gemini-9-hydrogen"));

    // A later failure before page 1 must still include the partial discovery B alongside A.
    let third = adapter.models().unwrap().list_roster().await.unwrap();
    assert_eq!(third.provenance, Provenance::Seed);
    let ids: Vec<&str> = third.rows.iter().map(|r| r.id.as_str()).collect();
    assert!(ids.contains(&"gemini-9-neon") && ids.contains(&"gemini-9-hydrogen"), "partial discoveries must survive later failures: {ids:?}");

    // Only a complete listing replaces the kept set.
    let fourth = adapter.models().unwrap().list_roster().await.unwrap();
    assert_eq!(fourth.provenance, Provenance::Fetched);
    let ids: Vec<&str> = fourth.rows.iter().map(|r| r.id.as_str()).collect();
    assert!(ids.contains(&"gemini-9-neon-lite") && !ids.contains(&"gemini-9-neon") && !ids.contains(&"gemini-9-hydrogen"), "{ids:?}");
}

#[tokio::test]
async fn a_repeated_publisher_page_token_ends_incomplete_without_replacing_kept_models() {
    use super::super::serving::VertexPlace;
    let initial = json!({"publisherModels": [{"name": "publishers/google/models/gemini-9-neon", "launchStage": "GA"}]}).to_string();
    let cycle_p1 = json!({
        "publisherModels": [{"name": "publishers/google/models/gemini-9-hydrogen", "launchStage": "GA"}],
        "nextPageToken": "tA"
    })
    .to_string();
    let cycle_p2 = json!({
        "publisherModels": [{"name": "publishers/google/models/gemini-9-neon-lite", "launchStage": "GA"}],
        "nextPageToken": "tB"
    })
    .to_string();
    let cycle_p3 = json!({"publisherModels": [], "nextPageToken": "tA"}).to_string();
    let self_p1 = json!({"publisherModels": [], "nextPageToken": "tLoop"}).to_string();
    let self_p2 = json!({"publisherModels": [], "nextPageToken": "tLoop"}).to_string();

    let http = Scripted::new(vec![(200, initial), (200, cycle_p1), (200, cycle_p2), (200, cycle_p3), (200, self_p1), (200, self_p2)]);
    let adapter = vertex_adapter(http.clone(), VertexPlace::express(), Arc::new(ApiKeyAuth::new("k")));

    let first = adapter.models().unwrap().list_roster().await.unwrap();
    assert_eq!(first.provenance, Provenance::Fetched);

    let (lines, _capture) = mixdog_rt::node_log::capture();
    let cycled = adapter.models().unwrap().list_roster().await.unwrap();
    assert_eq!(cycled.provenance, Provenance::Seed, "A -> B -> A cycle must be marked incomplete for retry");
    let ids: Vec<&str> = cycled.rows.iter().map(|r| r.id.as_str()).collect();
    assert!(
        ids.contains(&"gemini-9-neon") && ids.contains(&"gemini-9-hydrogen") && ids.contains(&"gemini-9-neon-lite"),
        "pages fetched before repetition and prior kept models must stay: {ids:?}"
    );
    assert_eq!(http.sent().len(), 4, "must stop immediately on repeated token tA without re-fetching");

    let immediate = adapter.models().unwrap().list_roster().await.unwrap();
    assert_eq!(immediate.provenance, Provenance::Seed, "A -> A repeat must be marked incomplete for retry");
    let ids: Vec<&str> = immediate.rows.iter().map(|r| r.id.as_str()).collect();
    assert!(
        ids.contains(&"gemini-9-neon") && ids.contains(&"gemini-9-hydrogen") && ids.contains(&"gemini-9-neon-lite"),
        "immediate repeat must not replace a better kept set: {ids:?}"
    );
    assert_eq!(http.sent().len(), 6, "must stop immediately on repeated token tLoop");

    let logged: Vec<String> = lines.lock().unwrap().iter().map(|(_, _, line)| line.clone()).collect();
    let matching: Vec<&String> = logged.iter().filter(|l| l.contains("repeated page token")).collect();
    assert_eq!(matching.len(), 2, "expected one log line per repeated-token cycle, got {logged:?}");
}

#[tokio::test]
async fn a_permission_refusal_logs_status_and_message_and_keeps_prior_models() {
    use super::super::serving::VertexPlace;
    let ok_page = json!({"publisherModels": [{"name": "publishers/google/models/gemini-9-neon", "launchStage": "GA"}]}).to_string();
    let denied = json!({
        "error": {
            "code": 403,
            "message": "Permission 'aiplatform.publisherModels.list' denied.",
            "status": "PERMISSION_DENIED"
        }
    })
    .to_string();
    let more_page = json!({
        "publisherModels": [{"name": "publishers/google/models/gemini-9-argon", "launchStage": "GA"}],
        "nextPageToken": "t2"
    })
    .to_string();
    let http = Scripted::new(vec![(200, ok_page), (403, denied.clone()), (200, more_page), (403, denied)]);
    let adapter = vertex_adapter(http, VertexPlace::express(), Arc::new(ApiKeyAuth::new("k")));

    let first = adapter.models().unwrap().list_roster().await.unwrap();
    assert_eq!(first.provenance, Provenance::Fetched);
    assert!(first.rows.iter().any(|r| r.id == "gemini-9-neon"));

    let (lines, _capture) = mixdog_rt::node_log::capture();
    let refused = adapter.models().unwrap().list_roster().await.unwrap();
    assert_eq!(refused.provenance, Provenance::Fetched, "a refusal settles the refresh: no early retry");
    assert!(refused.rows.iter().any(|r| r.id == "gemini-9-neon"), "kept set must stay on 403");

    let logged: Vec<String> = lines.lock().unwrap().iter().map(|(_, _, line)| line.clone()).collect();
    let matching: Vec<&String> = logged.iter().filter(|l| l.contains("[vertex-ai] publisher google model listing failed")).collect();
    assert_eq!(matching.len(), 1, "expected one failure log line, got {logged:?}");
    let line = matching[0];
    assert!(!line.contains('\n') && !line.contains('\r'), "must be one line: {line:?}");
    assert!(line.contains("403"), "missing HTTP status: {line}");
    assert!(line.contains("Permission 'aiplatform.publisherModels.list' denied."), "missing API message: {line}");

    let refused_later = adapter.models().unwrap().list_roster().await.unwrap();
    assert_eq!(refused_later.provenance, Provenance::Fetched);
    assert!(refused_later.rows.iter().any(|r| r.id == "gemini-9-neon"), "kept set must stay on a later-page 403");
    assert!(!refused_later.rows.iter().any(|r| r.id == "gemini-9-argon"), "a page before a refusal is not kept");
}

#[tokio::test]
async fn normalized_google_records_drop_raw_json_while_keeping_family_and_roster_cache() {
    let gemini = gemini_records(&[json!({
        "name": "models/gemini-2.5-pro",
        "displayName": "Gemini 2.5 Pro",
        "inputTokenLimit": 1_048_576,
        "outputTokenLimit": 65_536,
        "supportedGenerationMethods": ["generateContent"]
    })]);
    assert_eq!(gemini.len(), 1);
    assert!(gemini[0].raw.is_none());
    assert_eq!(gemini[0].family.as_deref(), Some("gemini-pro"));

    let body = json!({
        "models": {
            "gemini-3-pro-low": {
                "displayName": "Gemini 3 Pro (Low)",
                "maxTokens": 1_048_576,
                "maxOutputTokens": 65_536,
                "supportsImages": true,
                "supportsThinking": true
            },
            "gemini-3-pro-high": {
                "displayName": "Gemini 3 Pro (High)",
                "maxTokens": 1_048_576,
                "maxOutputTokens": 65_536,
                "supportsImages": true,
                "supportsThinking": true
            }
        }
    });
    let records = antigravity_records(&serde_json::to_vec(&body).unwrap(), traits().as_ref()).unwrap();
    assert_eq!(records.len(), 1);
    assert!(records[0].raw.is_none());
    assert_eq!(antigravity_family(&records, &records[0].id).as_deref(), Some("gemini-pro"));
    assert_eq!(antigravity_family(&records, "gemini-3-pro-high").as_deref(), Some("gemini-pro"));

    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let cache = super::super::roster_cache::RosterCache::new(
        dir.path().to_path_buf(),
        crate::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io },
    );
    cache.save(&records).await;
    let reloaded = cache.load(true).await.expect("reloaded roster");
    assert_eq!(reloaded.len(), 1);
    assert!(reloaded[0].raw.is_none());
    assert_eq!(antigravity_family(&reloaded, &reloaded[0].id).as_deref(), Some("gemini-pro"));
    assert_eq!(reloaded[0].wire, records[0].wire);
}
