//! A file only a session's `read` opens (an archive), attached to a message by every way a message is sent, over the real
//! session directory, intake, placement and tool gate: whether the session may read it is asked of the session itself.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mixdog_ai::service::model_proxy_inline::{AttachmentReader, ReadError};
use mixdog_core_api::call::{CallContext, CoreRequest};
use mixdog_core_api::domain::ext::{DocumentText, ExtError, PdfIntake};
use mixdog_core_api::domain::provider::MediaSupport;
use mixdog_core_api::ids::{ConnectionId, Method, OpId, ThreadId};
use mixdog_core_api::{CoreError, Reply, ThreadDirectory as _, ThreadHandle as _};
use mixdog_core_ports::ports::gate::{GateEnv, GateRun};
use mixdog_core_session::session::testing::Rig;
use mixdog_core_session::session::{PromptIntake, RunOutcome, SessionDirectory};
use mixdog_mcp::hook_bus::{HookBus, HookCommon};
use mixdog_rt::CancellationToken;
use mixdog_services::bots::{RoutineKind, RoutineTrigger, RoutineTurn, TurnSettle};
use mixdog_store::blobs::BlobStore;
use mixdog_store::schema::record::Header;
use mixdog_tools::policy::surface::SessionClass;
use mixdog_tools::policy::{ConnectorPermissions, MemoryGrantStore, ToolPolicy, ToolResolver};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::attachment_placement::AttachmentPlacement;
use super::attachment_store::{StoreFacts, StoreFiles, stored_bytes};
use super::prompt_intake::PdfPromptIntake;
use super::recipient_media::RouteMedia;
use super::tool_pool::dispatcher::PipelineDispatcher;
use super::tool_pool::session_attachments::{HandoffAttachments, LateAttachments};

struct NoDocuments;
#[async_trait]
impl DocumentText for NoDocuments {
    async fn office_text(&self, _: &ThreadId, _: &str, _: &str) -> Result<Option<String>, ExtError> {
        unreachable!("no document is attached")
    }
    async fn pdf_text(&self, _: &ThreadId, _: &str) -> Result<String, ExtError> {
        unreachable!("no document is attached")
    }
    async fn pdf_counts(&self, _: &ThreadId, _: &str) -> Result<PdfIntake, ExtError> {
        unreachable!("no document is attached")
    }
}

struct Stored(BlobStore, mixdog_rt::InteractiveIo);
#[async_trait]
impl AttachmentReader for Stored {
    async fn read(&self, reference: &str) -> Result<Vec<u8>, ReadError> {
        stored_bytes(&self.0, self.1, reference).await.ok_or(ReadError::Permanent)
    }
}

struct DocumentsAlone;
#[async_trait]
impl RouteMedia for DocumentsAlone {
    async fn support(&self, _: &str, _: &str) -> Option<MediaSupport> {
        Some(MediaSupport::documents(true, None))
    }
}

struct NoConnectors;
#[async_trait]
impl ConnectorPermissions for NoConnectors {
    fn needs_approval(&self, _: &str, _: &str) -> bool {
        false
    }
    fn disabled(&self, _: &str, _: &str) -> bool {
        false
    }
    fn project_disabled(&self, _: &ThreadId, _: &str) -> bool {
        false
    }
    async fn allow_always(&self, _: &str, _: &str) -> bool {
        false
    }
}

struct NoTools;
impl ToolResolver for NoTools {
    fn resolve(&self, _: Option<&str>, _: &str) -> Option<Arc<dyn mixdog_core_api::domain::tool::Tool>> {
        None
    }
}

/// The user's settings, with the tools they switch off.
struct Settings(&'static [&'static str]);
#[async_trait]
impl GateEnv for Settings {
    async fn run_of(&self, _: &ThreadId) -> Option<GateRun> {
        None
    }
    async fn is_contact_bot(&self, _: &str) -> bool {
        false
    }
    fn allow_all_actions(&self) -> bool {
        false
    }
    async fn connector_account(&self, _: &ThreadId, _: &Header, _: &mixdog_agent::env::GateCall) -> Result<Option<mixdog_agent::env::BoundAccount>, String> {
        Ok(None)
    }
    fn live_harness_disabled(&self, _: SessionClass) -> Vec<String> {
        self.0.iter().map(|tool| (*tool).to_owned()).collect()
    }
}

/// One start of the core over the files of `rig`, whose settings switch `off` off. Each turn's prompt is told on `ran`.
struct Core {
    directory: Arc<SessionDirectory>,
    intake: Arc<dyn PromptIntake>,
    ran: mpsc::UnboundedReceiver<Value>,
}

fn core(rig: &Rig, off: &'static [&'static str]) -> Core {
    let (told, ran) = mpsc::unbounded_channel();
    rig.set_script(Arc::new(move |run| {
        let told = told.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            told.send(serde_json::to_value(&run.input.prompt).expect("a prompt")).expect("the test listens");
            RunOutcome::Completed(Default::default())
        })
    }));
    let tokens = mixdog_rt::testing::tokens();
    let data = rig._data.path();
    let (blobs, late) = (BlobStore::new(data), Arc::new(LateAttachments::default()));
    let reader = Arc::new(Stored(blobs.clone(), tokens.interactive_io));
    let intake: Arc<dyn PromptIntake> = Arc::new(PdfPromptIntake {
        reader: reader.clone(),
        docs: Arc::new(NoDocuments),
        media: Arc::new(DocumentsAlone),
        native_pdf: Arc::new(|_| true),
        placement: AttachmentPlacement {
            files: Arc::new(StoreFiles::new(blobs.clone(), data, &tokens)),
            facts: Arc::new(StoreFacts::new(blobs, &tokens).with_documents(Arc::new(NoDocuments))),
            docs: Arc::new(NoDocuments),
            reader,
            access: late.clone(),
            interactive: tokens.interactive_io,
            data_dir: data.to_owned(),
        },
        resizer: Arc::new(mixdog_exthost::ExtImageCodec::new(Arc::new(mixdog_core_api::domain::mock::MockExtPool::new(1)))),
    });
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.prompt_intake = intake.clone();
    let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
    let connectors = Arc::new(NoConnectors);
    let hooks =
        HookBus::new(data.join("hooks"), tokens.maintenance_io, Arc::new(mixdog_core_api::domain::mock::MockProcessManager::default()), None, None, None);
    let reads = PipelineDispatcher::new(
        directory.clone(),
        Arc::new(ToolPolicy::new(Arc::new(MemoryGrantStore::default()), connectors.clone())),
        connectors,
        Arc::new(NoTools),
        Arc::new(Settings(off)),
        Arc::new(super::mcp_seams::BusPostToolDispatch::new(hooks, Arc::new(|_: &str| HookCommon::default()))),
    );
    let attachments =
        HandoffAttachments { messages: directory.clone(), reads: Arc::new(reads), lane: tokens.durability_io, data_dir: data.to_owned(), scopes: Vec::new() };
    assert!(late.bind(Arc::new(attachments)).is_ok());
    Core { directory, intake, ran }
}

fn message(words: &str) -> Value {
    json!([
        { "type": "text", "text": words },
        { "type": "file", "data": STANDARD.encode(b"PK\x03\x04"), "mimeType": "application/zip", "filename": "backup.zip" },
    ])
}

/// `thread/start` with its first message, as New task sends it (`draft` with a submission id) or as any other caller does.
async fn started(core: &Core, words: &str, submission: Option<&str>) -> Result<ThreadId, CoreError> {
    let mut params = json!({ "opId": format!("op-{words}"), "kind": "task", "projectPath": "/ws", "initialInput": { "prompt": message(words) } });
    if let Some(id) = submission {
        params["draft"] = json!({});
        params["initialInput"]["options"] = json!({ "clientSubmissionId": id });
    }
    let request = CoreRequest {
        method: Method("thread/start"),
        params,
        op: Some(OpId::from(format!("op-{words}"))),
        ctx: CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Relay, CancellationToken::new()),
    };
    let Reply::Subscribe(subscribe) = core.directory.request(request).await? else { panic!("thread/start subscribes") };
    Ok(ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("a thread id")))
}

/// The next turn's message was `words` with the archive told by the path of its stored copy.
async fn told_by_path(core: &mut Core, words: &str) {
    let content = tokio::time::timeout(std::time::Duration::from_secs(60), core.ran.recv()).await.expect("the turn runs").expect("a prompt");
    assert_eq!(content[0]["text"], words, "{content}");
    by_path(&content[1]);
}

fn by_path(part: &Value) {
    let reference = part["reference"].as_str().unwrap_or_else(|| panic!("told by its path: {part}"));
    let path = reference.lines().find_map(|line| line.strip_prefix("Path: ")).unwrap_or_else(|| panic!("a path: {reference}"));
    assert!(Path::new(path).is_file(), "{path}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_archive_goes_out_with_a_first_message_and_into_a_cold_conversation_as_into_a_running_one() {
    let rig = Rig::new();
    let mut first = core(&rig, &[]);
    let thread = started(&first, "new task", Some("sub-new")).await.expect("New task sends it");
    told_by_path(&mut first, "new task").await;
    started(&first, "started", None).await.expect("a started thread sends it");
    told_by_path(&mut first, "started").await;

    // Each of these is the first use of the conversation after a restart.
    let restarted = async |last: Core| {
        last.directory.shutdown().await;
        core(&rig, &[])
    };
    let mut typed = restarted(first).await;
    let handle = typed.directory.open_handle(&thread, &CallContext::internal("test")).await.expect("opened");
    for words in ["cold", "running"] {
        let params = json!({ "threadId": thread, "opId": format!("op-{words}"), "input": { "prompt": message(words) } });
        let sent = CoreRequest { method: Method("turn/start"), params, op: Some(OpId::from(format!("op-{words}"))), ctx: CallContext::internal("test") };
        handle.request(sent).await.expect("sent");
        told_by_path(&mut typed, words).await;
    }
    drop(handle);

    let mut room = restarted(typed).await;
    room.directory.accept_chained_turn(&thread, &message("room"), "sub-room", 0, &[], &serde_json::Map::new(), "").await.expect("a room's member takes it");
    told_by_path(&mut room, "room").await;

    let mut routine = restarted(room).await;
    let turn = RoutineTurn {
        id: "routine_1".into(),
        session_id: thread.as_str().into(),
        agent_id: "lead".into(),
        kind: RoutineKind::Schedule,
        name: "daily".into(),
        content: message("routine"),
        skill_selection: String::new(),
        trigger: RoutineTrigger { kind: RoutineKind::Schedule, name: "daily".into(), event: None },
    };
    let settled = routine.directory.run_routine_turn(turn, Box::new(|| {}), CancellationToken::new()).await;
    assert!(matches!(settled, TurnSettle::Done { .. }), "{settled:?}");
    told_by_path(&mut routine, "routine").await;

    // An agent's turn opens its session and has its files placed there (`agent_registry::flow`).
    let agent = restarted(routine).await;
    let _open = agent.directory.open_handle(&thread, &CallContext::internal("test")).await.expect("opened");
    let digest = mixdog_store::blobs::digest_of(b"PK\x03\x04");
    let stored = mixdog_store::blobs::hex(&digest);
    let part = json!({ "type": "file", "attachmentRef": stored, "mimeType": "application/zip", "filename": "backup.zip" });
    by_path(&agent.intake.place(&thread, json!([part])).await[0]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_archive_a_session_may_not_read_is_refused_by_its_code_and_a_new_task_leaves_nothing() {
    let rig = Rig::new();
    rig.store.listed.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut core = core(&rig, &["read"]);
    for submission in [Some("sub-refused"), None] {
        let refused = started(&core, "refused", submission).await.expect_err("refused");
        assert!(matches!(&refused, CoreError::DomainError { code: Some(code), .. } if code.as_ref() == "media-file-access"), "{refused:?}");
        assert!(core.directory.loaded_ids().is_empty(), "no thread is left");
    }
    assert!(core.ran.try_recv().is_err(), "no turn ran");
}
