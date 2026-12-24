use std::sync::Mutex;

use mixdog_ai::service::admin_route::Obj;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::media_input::MediaInputs;
use mixdog_core_api::domain::media_input::MediaWire;
use mixdog_protocol::ToolCallId;
use mixdog_rt::LaneToken;
use mixdog_services::task_reports::collect::store_attachment;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::run_host::agent_send_world::tests::NoBots;

/// `deaf` reads text alone, `ears` audio by OpenAI's endpoint; nothing is known of any other.
struct Models;

#[async_trait]
impl RouteMedia for Models {
    async fn support(&self, route: &ModelRoute) -> Option<MediaSupport> {
        let heard = match route.model.as_str() {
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

/// The check over a store holding one WAV, and the part that names it.
async fn stored() -> (tempfile::TempDir, RecipientMedia, Value) {
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let blobs = BlobStore::new(dir.path());
    let store = blobs.clone();
    let id = tokens.durability_io.submit(&CancellationToken::new(), move |lane| store_attachment(&store, lane, &wav())).unwrap().await.unwrap().unwrap();
    let part = json!({ "type": "file", "attachmentRef": id, "mimeType": "audio/wav", "filename": "memo.wav" });
    let check = RecipientMedia { media: Arc::new(Models), config: Arc::new(Agent), bots: Arc::new(NoBots), blobs, io: tokens.interactive_io };
    (dir, check, part)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_is_refused_only_when_no_route_the_recipient_may_run_on_takes_it() {
    let (_dir, check, memo) = stored().await;
    let refusal = "memo.wav was not sent to deaf: deaf takes no audio.".to_owned();
    assert_eq!(check.refusal(&[route("deaf")], std::slice::from_ref(&memo)).await, Some(refusal));
    for routes in [vec![], vec![route("ears")], vec![route("deaf"), route("ears")], vec![route("deaf"), route("unheard-of")]] {
        assert_eq!(check.refusal(&routes, std::slice::from_ref(&memo)).await, None, "{routes:?}");
    }
    let pdf = json!({ "type": "file", "attachmentRef": memo["attachmentRef"], "mimeType": "application/pdf", "filename": "a.pdf" });
    assert_eq!(check.refusal(&[route("deaf")], &[pdf]).await, None, "a document is not this check's");
    assert_eq!(check.agent_route("Worker").await, Some(route("ears")));
}

struct Runs(Mutex<usize>);

#[async_trait]
impl AgentPort for Runs {
    async fn execute(&self, _: AgentRequest<'_>) -> Result<AgentReply, PortError> {
        *self.0.lock().unwrap() += 1;
        Ok(AgentReply::Text("ran".into()))
    }
}

struct On(&'static str);

#[async_trait]
impl WorkerRoutes for On {
    async fn routes(&self, _: &ThreadId, _: &Value) -> Vec<ModelRoute> {
        vec![route(self.0)]
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_call_with_audio_its_model_cannot_take_fails_before_the_worker_is_asked() {
    let (_dir, check, memo) = stored().await;
    let (inner, check) = (Arc::new(Runs(Mutex::new(0))), Arc::new(check));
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
    assert_eq!(ask("deaf").await.unwrap_err().to_string(), "agent: memo.wav was not sent to deaf: deaf takes no audio.");
    assert_eq!(*inner.0.lock().unwrap(), 0);
    assert_eq!(ask("ears").await.unwrap(), AgentReply::Text("ran".into()));
}
