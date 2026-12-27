//! The three listings against Node's recorded output (`cases.json`: Node's
//! `listModels` paths run with stubbed fetch and an empty data dir).

use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use bytes::Bytes;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::Message;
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

fn vertex_adapter<H: HttpSend + 'static>(http: Arc<H>, place: super::super::serving::VertexPlace, auth: Arc<dyn RequestAuth>) -> GoogleAdapter {
    GoogleAdapter::new(GoogleCodec::vertex(place, traits()), policy::gemini(), http, auth, String::new())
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
