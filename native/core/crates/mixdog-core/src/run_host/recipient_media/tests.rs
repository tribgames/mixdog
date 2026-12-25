use std::collections::HashMap;
use std::sync::Mutex;

use mixdog_agent::agent_tool::flow::preset::DIRECT_PRESET;
use mixdog_agent::agent_tool::host::Released;
use mixdog_agent::agent_tool::host::Resumable;
use mixdog_agent::agent_tool::host::TurnMark;
use mixdog_agent::agent_tool::model_select::ListOptions;
use mixdog_agent::agent_tool::model_select::ModelRow;
use mixdog_agent::agent_tool::scope::Scope;
use mixdog_agent::agent_tool::scope::SessionFacts;
use mixdog_agent::agent_tool::scope::TagRecord;
use mixdog_ai::service::admin_route::Obj;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::media_input::MediaInputs;
use mixdog_core_api::domain::media_input::MediaWire;
use mixdog_core_ports::ports::route_facts::RouteFacts;
use mixdog_protocol::ToolCallId;
use mixdog_services::task_reports::collect::attachment_reference;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::run_host::agent_send_world::tests::Live;
use crate::run_host::agent_send_world::tests::NoBots;
use crate::run_host::agent_send_world::tests::rig;
use crate::run_host::compaction_world::RegisteredRouteTraits;

/// `deaf` reads text alone, `ears` audio by OpenAI's endpoint; nothing is known of any other.
struct Models;

#[async_trait]
impl RouteMedia for Models {
    async fn support(&self, _: &str, model: &str) -> Option<MediaSupport> {
        let heard = match model {
            "deaf" => false,
            "ears" => true,
            _ => return None,
        };
        let inputs = MediaInputs { audio: Some(heard), video: Some(false) };
        Some(MediaSupport::documents(true, None).with_media(inputs, MediaWire::OpenAiResponses))
    }
}

struct Agent;

impl AgentConfig for Agent {
    fn agent(&self) -> Obj {
        json!({ "agents": { "worker": { "provider": "openai", "model": "ears" } } }).as_object().unwrap().clone()
    }
}

fn route(model: &str) -> ModelRoute {
    ModelRoute { provider: "openai".into(), model: model.into() }
}

/// 0.1 s of 8 kHz mono 16-bit silence.
fn wav() -> Vec<u8> {
    let header = [&b"RIFF"[..], &1636_u32.to_le_bytes(), b"WAVEfmt ", &16_u32.to_le_bytes(), &[1, 0, 1, 0], &8000_u32.to_le_bytes()].concat();
    [header, 16_000_u32.to_le_bytes().to_vec(), vec![2, 0, 16, 0], b"data".to_vec(), 1600_u32.to_le_bytes().to_vec(), vec![0; 1600]].concat()
}

/// The check over an empty store, and a part that still holds the WAV it names.
fn held() -> (tempfile::TempDir, RecipientMedia, Value) {
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let id = attachment_reference(&wav()).unwrap();
    let part = json!({ "type": "file", "attachmentRef": id, "mimeType": "audio/wav", "filename": "memo.wav", "data": STANDARD.encode(wav()) });
    let check = RecipientMedia {
        media: Arc::new(Models),
        config: Arc::new(Agent),
        bots: Arc::new(NoBots),
        blobs: BlobStore::new(dir.path()),
        io: tokens.interactive_io,
        durability: tokens.durability_io,
    };
    (dir, check, part)
}

const REFUSAL: &str = "memo.wav was not sent to deaf: deaf takes no audio.";

/// The part as a prompt carries it once its file is stored.
fn stored(part: &Value) -> Value {
    let mut part = part.clone();
    part.as_object_mut().unwrap().shift_remove(HELD_BYTES);
    part
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_file_is_never_stored_and_one_that_is_taken_is() {
    let (_dir, check, memo) = held();
    let note = json!({ "type": "text", "textKind": "file", "attachmentRef": attachment_reference(b"hi").unwrap(), "filename": "n.txt", "data": STANDARD.encode("hi") });
    let parts = [note.clone(), memo.clone()];
    let path = |part: &Value| check.blobs.path(&digest_of_reference(part["attachmentRef"].as_str().unwrap()).unwrap());
    assert_eq!(check.admit(Some(&route("deaf")), &parts).await, Err(REFUSAL.to_owned()));
    assert!(!path(&memo).exists() && !path(&note).exists(), "nothing of a refused call is stored");
    assert_eq!(check.admit(Some(&route("ears")), &parts).await, Ok(vec![stored(&note), stored(&memo)]));
    assert_eq!(mixdog_statefile::read_content(&path(&memo)).unwrap().unwrap(), wav());
    // Stored already, as an attachment the conversation shows is: its bytes are read from the store.
    let shown = [stored(&memo)];
    assert_eq!(check.admit(Some(&route("deaf")), &shown).await, Err(REFUSAL.to_owned()));
    for unknown in [None, Some(route("unheard-of"))] {
        assert_eq!(check.admit(unknown.as_ref(), &shown).await, Ok(shown.to_vec()), "{unknown:?}");
    }
    let pdf = json!({ "type": "file", "attachmentRef": memo["attachmentRef"], "mimeType": "application/pdf", "filename": "a.pdf" });
    assert_eq!(check.admit(Some(&route("deaf")), std::slice::from_ref(&pdf)).await, Ok(vec![pdf]), "a document is not this check's");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_file_without_a_name_is_called_by_what_it_is() {
    let (_dir, check, mut memo) = held();
    memo.as_object_mut().unwrap().shift_remove("filename");
    assert_eq!(check.admit(Some(&route("deaf")), &[memo]).await, Err("The audio file was not sent to deaf: deaf takes no audio.".to_owned()));

    // Each fits a request alone, the two together do not.
    let sees = MediaSupport::documents(true, None).with_media(MediaInputs { audio: None, video: Some(true) }, MediaWire::Gemini);
    let clip = MediaItem { format: media_format("video/mp4").unwrap(), bytes: 60_000_000, seconds: None };
    let refused = refused_by(&sees, &[(String::new(), clip), (String::new(), clip)], "eyes").expect("too large together");
    assert!(refused.starts_with("The file was not sent to eyes: the audio and video of this request come to"), "{refused}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_route_of_the_next_turn_decides_and_the_agents_own_only_where_the_session_has_none() {
    let (_dir, check, _) = held();
    let deaf = json!({ "provider": "openai", "model": "deaf" });
    let ears = json!({ "provider": "openai", "model": "ears" });
    let with = |own: &Value, pending: &Value| {
        let mut session = own.clone();
        session["pendingRoute"] = pending.clone();
        session
    };
    for (session, expected) in [(deaf.clone(), "deaf"), (with(&ears, &deaf), "deaf"), (with(&deaf, &ears), "ears"), (json!({ "agent": "worker" }), "ears")] {
        assert_eq!(recipient_route(&check, session.as_object(), "Worker").await, Some(route(expected)), "{session}");
    }
    assert_eq!(recipient_route(&check, None, "worker").await, Some(route("ears")));
    assert_eq!(recipient_route(&check, None, "").await, None);
}

/// The registry's names are lower case.
struct Registered;

#[async_trait]
impl RouteFacts for Registered {
    fn is_known(&self, _: &str, _: &Map<String, Value>) -> bool {
        true
    }
    async fn ensure_ready(&self, _: &Map<String, Value>, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn model_meta(&self, _: &str, _: &str) -> Value {
        Value::Null
    }
    fn window_meta(&self, _: &str, _: &str, _: &Value) -> Option<Value> {
        None
    }
    fn catalog_knows(&self, _: &str, _: &str) -> bool {
        false
    }
    fn fast_capable(&self, _: &str, _: &Value, _: Option<&str>, _: &Value) -> bool {
        false
    }
    fn ultrafast_capable(&self, _: &str, _: &Value) -> bool {
        false
    }
    fn registered(&self, provider: &str) -> Option<Arc<dyn mixdog_core_api::domain::provider::ProviderAdapter>> {
        (provider == "anthropic").then(|| Arc::new(mixdog_core_api::domain::mock::MockProvider::new([])) as _)
    }
}

#[tokio::test]
async fn a_provider_named_in_capitals_is_the_registered_one() {
    let media = RegisteredRouteTraits::new(Arc::new(Registered));
    assert!(media.support("Anthropic", "claude-x").await.is_some());
}

/// The parts each call reached the worker with.
struct Runs(Mutex<Vec<Vec<Value>>>);

#[async_trait]
impl AgentPort for Runs {
    async fn execute(&self, request: AgentRequest<'_>) -> Result<AgentReply, PortError> {
        self.0.lock().unwrap().push(request.attachment_parts);
        Ok(AgentReply::Text("ran".into()))
    }
}

struct On(&'static str);

#[async_trait]
impl WorkerRoutes for On {
    async fn route(&self, _: &ThreadId, _: &Value) -> Option<ModelRoute> {
        Some(route(self.0))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_call_with_audio_its_model_cannot_take_fails_before_the_worker_is_asked() {
    let (_dir, check, memo) = held();
    let (inner, check) = (Arc::new(Runs(Mutex::default())), Arc::new(check));
    let (thread, call, cwd, cancel) = (ThreadId::from("t"), ToolCallId::from("c"), AbsPath::new(std::env::temp_dir()).unwrap(), CancellationToken::new());
    let ask = async |model: &'static str| {
        let agents = MediaCheckedAgents { inner: inner.clone(), routes: Arc::new(On(model)), check: check.clone() };
        let request = AgentRequest {
            thread: &thread,
            turn: None,
            call: &call,
            parent_task_id: None,
            args: json!({ "action": "spawn", "agent": "worker" }),
            attachment_parts: vec![memo.clone()],
            cwd: &cwd,
            cancel: &cancel,
        };
        agents.execute(request).await
    };
    assert_eq!(ask("deaf").await.unwrap_err().to_string(), format!("agent: {REFUSAL}"));
    assert!(inner.0.lock().unwrap().is_empty());
    assert_eq!(ask("ears").await.unwrap(), AgentReply::Text("ran".into()));
    assert_eq!(*inner.0.lock().unwrap(), [[stored(&memo)]]);
}

/// A registry that knows one worker, by its tag.
struct OneWorker;

const WORKER: &str = "sess_worker";

#[async_trait]
impl Registry for OneWorker {
    async fn resolve_tombstone_owners(&self) {}
    async fn refresh_tags_from_sessions(&self, _: bool, _: &Scope) -> Result<(), String> {
        Ok(())
    }
    async fn resolve_tag(&self, tag: &str, _: &Scope, _: ResolveOptions) -> Result<Option<String>, String> {
        Ok((tag == "helper").then(|| WORKER.to_owned()))
    }
    async fn live_session(&self, _: &str) -> Option<SessionFacts> {
        None
    }
    fn tag_session(&self, _: &str) -> Option<String> {
        None
    }
    fn has_tag_agent(&self, _: &str) -> bool {
        false
    }
    async fn tag_for_session(&self, _: &str) -> Option<String> {
        None
    }
    fn unbind_tag(&self, _: &str) {}
    async fn bind_tag(&self, _: &str, _: &SessionFacts, _: &str) {}
    fn forget_terminal_session(&self, _: Option<&str>, _: &str) {}
    fn remove_worker_row(&self, _: &str) {}
    fn mark_released(&self, _: &[String]) {}
    fn read_worker_rows(&self, _: &Scope) -> Result<Vec<TagRecord>, String> {
        Ok(Vec::new())
    }
    fn release_closed_at(&self, _: &Scope, _: Option<&str>, _: &str, _: &[String], _: Option<&HashMap<String, Option<TurnMark>>>) -> Released {
        Released::default()
    }
    fn read_all_tag_tombstones(&self) -> Vec<TagRecord> {
        Vec::new()
    }
    fn tag_tombstone_for_tag(&self, _: &str, _: &Scope) -> Option<TagRecord> {
        None
    }
    fn consume_tag_tombstone(&self, _: &TagRecord) {}
    async fn last_tag_session(&self, _: &str, _: &Scope) -> Option<TagRecord> {
        None
    }
    async fn resumable_tag_session(&self, _: &str, _: &str, _: &Scope) -> Result<Option<Resumable>, String> {
        Ok(None)
    }
}

struct Lead;

impl CallerScopes for Lead {
    fn scope_of(&self, _: &ThreadId) -> Scope {
        Scope::default()
    }
}

struct NoModels;

#[async_trait]
impl ModelCatalog for NoModels {
    async fn list(&self, _: ListOptions) -> Result<Vec<ModelRow>, String> {
        Ok(Vec::new())
    }
}

/// The agent as Settings have it now.
struct Configured(&'static str);

impl AgentConfig for Configured {
    fn agent(&self) -> Obj {
        json!({ "agents": { "worker": { "provider": "openai", "model": self.0 } } }).as_object().unwrap().clone()
    }
}

/// A worker's agent got another model in Settings since its last turn: a send that names none goes on that model, so that
/// model decides on the file, not the one the worker's record still names. A worker started on a named model keeps it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_send_to_a_worker_is_judged_on_the_model_its_agent_was_switched_to_since() {
    for (recorded, configured, preset, taken) in
        [("deaf", "ears", "agent-worker", true), ("ears", "deaf", "agent-worker", false), ("deaf", "ears", DIRECT_PRESET, false)]
    {
        let (_dir, check, memo) = held();
        let blob = check.blobs.path(&digest_of_reference(memo["attachmentRef"].as_str().unwrap()).unwrap());
        let (inner, check) = (Arc::new(Runs(Mutex::default())), Arc::new(check));
        let row = json!({ "id": WORKER, "parentSessionId": "sess_parent", "owner": "agent", "agent": "worker", "status": "idle" });
        let mut record = row.clone();
        record.as_object_mut().unwrap().extend(json!({ "provider": "openai", "model": recorded, "presetName": preset }).as_object().unwrap().clone());
        let mut rig = rig(vec![row.as_object().unwrap().clone()], Live::default(), true, vec![(WORKER.into(), record.as_object().unwrap().clone())]);
        rig.world.config = Arc::new(Configured(configured));
        let routes = LiveWorkerRoutes {
            catalog: Arc::new(NoModels),
            scopes: Arc::new(Lead),
            registry: Arc::new(OneWorker),
            sessions: Arc::new(rig.world),
            check: check.clone(),
        };
        let agents = MediaCheckedAgents { inner: inner.clone(), routes: Arc::new(routes), check };
        let (thread, call, cwd, cancel) = (ThreadId::from("t"), ToolCallId::from("c"), AbsPath::new(std::env::temp_dir()).unwrap(), CancellationToken::new());
        let request = AgentRequest {
            thread: &thread,
            turn: None,
            call: &call,
            parent_task_id: None,
            args: json!({ "action": "send", "tag": "helper", "prompt": "Listen." }),
            attachment_parts: vec![memo.clone()],
            cwd: &cwd,
            cancel: &cancel,
        };
        let sent = agents.execute(request).await.map_err(|error| error.to_string());
        let expected = if taken { Ok(AgentReply::Text("ran".into())) } else { Err(format!("agent: {REFUSAL}")) };
        assert_eq!(sent, expected, "{recorded} to {configured} under {preset}");
        assert_eq!((inner.0.lock().unwrap().len(), blob.exists()), (usize::from(taken), taken));
        assert!(rig.routes.0.lock().unwrap().is_empty(), "the lookup moves no worker");
    }
}
