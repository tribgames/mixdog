//! [`RoomDaemon`] over the session directory: the calls a room makes on its log and its members'
//! sessions (`appendRoomRows`, `readItems` + `roomRowsOfItems`, `submitToSession`, `readSession`,
//! `abortSession` of `session-host.ts`).

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::CoreError;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_rooms::rooms::live::{RoomDaemon, RoomViewUpdate};
use mixdog_core_rooms::rooms::member_turn::{SubmitOptions, SubmitRefusal};
use mixdog_core_rooms::rooms::turn_prompt::RoomPrompt;
use mixdog_core_session::session::SessionDirectory;
use mixdog_core_session::session::room_log::SessionRoomLog;
use serde_json::Value;

use super::room_approvals::room_view_of;

pub type RepublishCatalog = Arc<dyn Fn() + Send + Sync>;

/// A room log's decorated republish is the rooms' [`RoomApprovals::publish_view`]
/// (`room_approvals::SessionRoomApprovals`), not a daemon call.
///
/// [`RoomApprovals::publish_view`]: mixdog_core_rooms::rooms::live::RoomApprovals::publish_view
pub struct DirectoryRoomDaemon {
    directory: Arc<SessionDirectory>,
    log: SessionRoomLog,
    republish_catalog: RepublishCatalog,
    /// Run between the opening of a room log and the post into it (a replay releases the log there, as a daemon's detach does).
    #[cfg(any(test, feature = "test-support"))]
    between_open_and_post: Option<BetweenOpenAndPost>,
}

#[cfg(any(test, feature = "test-support"))]
pub type BetweenOpenAndPost = Arc<dyn Fn(ThreadId) -> futures::future::BoxFuture<'static, ()> + Send + Sync>;

impl DirectoryRoomDaemon {
    /// `republish_catalog` is the room summaries' publish (wp-session-32 `RoomSummaries::republish`).
    pub fn new(directory: Arc<SessionDirectory>, republish_catalog: RepublishCatalog) -> Self {
        Self {
            log: SessionRoomLog::new(directory.clone()),
            directory,
            republish_catalog,
            #[cfg(any(test, feature = "test-support"))]
            between_open_and_post: None,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_between_open_and_post(mut self, hook: BetweenOpenAndPost) -> Self {
        self.between_open_and_post = Some(hook);
        self
    }
}

fn failed(error: impl std::fmt::Debug) -> String {
    format!("{error:?}")
}

/// A refused post as the rooms log it: Node's `String(error)`, `Error: <message>` (`agent-rooms.ts:476`).
fn node_error(error: mixdog_core_api::CoreError) -> String {
    match error {
        mixdog_core_api::CoreError::DomainError { message: Some(message), .. } => format!("Error: {message}"),
        other => failed(other),
    }
}

/// The refusal of a turn for a file the session's model does not take; `None` for any other error.
pub(super) fn media_refusal(error: CoreError) -> Option<SubmitRefusal> {
    match error {
        CoreError::DomainError { code: Some(code), message: Some(reason), .. } if code.starts_with("media-") => {
            Some(SubmitRefusal { code: code.to_string(), reason: reason.to_string() })
        }
        _ => None,
    }
}

/// The model content of a room prompt: its text, or its parts.
fn content_of(prompt: &RoomPrompt) -> Value {
    match prompt {
        RoomPrompt::Text(text) => Value::String(text.clone()),
        RoomPrompt::Parts(parts) => Value::Array(parts.clone()),
    }
}

#[async_trait]
impl RoomDaemon for DirectoryRoomDaemon {
    async fn append_rows(&self, session_id: &str, messages: Vec<Value>, view: RoomViewUpdate) -> Result<(), String> {
        let view = room_view_of(view.exchange, &view.questions);
        #[cfg(any(test, feature = "test-support"))]
        if let Some(hook) = &self.between_open_and_post {
            // The product's own open and post, in its two steps, with the hook between them.
            let handle = mixdog_core_session::session::room_log::open_for_post(&self.directory, session_id).await.map_err(node_error)?;
            hook(ThreadId::from(session_id)).await;
            return mixdog_core_session::session::room_log::post_on_opened_with_view(&handle, messages, view).await.map(drop).map_err(node_error);
        }
        self.log.append_rows_with_view(session_id, messages, view).await.map(drop).map_err(node_error)
    }

    async fn room_rows(&self, session_id: &str) -> Result<Vec<Value>, String> {
        self.directory.room_rows(&ThreadId::from(session_id)).await.map_err(failed)
    }

    async fn submit(&self, session_id: &str, prompt: &RoomPrompt, options: &SubmitOptions) -> Result<bool, SubmitRefusal> {
        let id = options.id.as_deref().unwrap_or_default();
        let room_row = options.room_row.as_deref().unwrap_or_default();
        // The exchange that owns the submission rides the member's durable queued entry (`transcriptMeta.roomExchange`).
        let mut meta = serde_json::Map::new();
        if let Some(exchange) = options.exchange.as_deref().filter(|exchange| !exchange.is_empty()) {
            meta.insert("roomExchange".into(), Value::String(exchange.to_owned()));
        }
        let thread = ThreadId::from(session_id);
        match self.directory.accept_chained_turn(&thread, &content_of(prompt), id, options.hop.unwrap_or(0), &[], &meta, room_row).await {
            Ok(_) => Ok(true),
            Err(error) => media_refusal(error).map_or(Ok(false), Err),
        }
    }

    /// The room's user Stop of its frozen member submissions in `session_id` ([`SessionDirectory::stop_work`]).
    async fn stop_work(&self, session_id: &str, submissions: &[String]) -> Result<(), String> {
        self.directory.stop_work(&ThreadId::from(session_id), submissions.to_vec()).await.map_err(node_error)
    }

    /// The Stop's seal: `submissions` are terminal in `session_id` at once ([`SessionDirectory::latch_work`]).
    fn latch_work(&self, session_id: &str, submissions: &[String]) {
        self.directory.latch_work(&ThreadId::from(session_id), submissions);
    }

    async fn read_snapshot(&self, session_id: &str) -> Result<Value, String> {
        self.directory.member_snapshot(&ThreadId::from(session_id)).await.map_err(failed)
    }

    /// `abortSession(id, {})`: a turn running in the session is cancelled; none is no error.
    async fn abort(&self, session_id: &str) -> Result<(), String> {
        self.directory.interrupt_running_turn(&ThreadId::from(session_id)).map(drop).map_err(failed)
    }

    fn republish_catalog(&self) {
        (self.republish_catalog)();
    }

    fn redact_text(&self, session_id: &str, text: &str) -> String {
        self.directory.deps().sensitive.redact_text(&ThreadId::from(session_id), text)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use mixdog_store::schema::record::Header;
    use serde_json::json;

    use super::*;
    use mixdog_core_session::session::testing::RecordTranscript;
    use mixdog_core_session::session::testing::Rig;

    /// Over the real directory: posted messages read back as rows, the snapshot of an idle session
    /// is not busy, an abort with no turn running is not an error, and the catalog republish is
    /// the caller's.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_room_log_reads_back_and_an_idle_member_aborts_quietly() {
        let rig = Rig::new();
        // The rows are read through the stored-record transcript, the one that shows a room message as its room line.
        let mut deps = rig.deps_parts(rig.store.clone());
        deps.transcript = Arc::new(RecordTranscript::new());
        let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
        let told = Arc::new(Mutex::new(Vec::<String>::new()));
        let catalog = told.clone();
        let daemon = DirectoryRoomDaemon::new(directory.clone(), Arc::new(move || catalog.lock().unwrap().push("catalog".into())));
        let mut header = Header::new();
        header.insert("createdAt".into(), json!(1));
        header.insert("updatedAt".into(), json!(1));
        directory.create_with_id(ThreadId::from("sess_room_abc123"), header, json!({})).await.unwrap();
        let message = json!({
            "role": "assistant",
            "content": "yo",
            "meta": { "source": "agent-room", "room": { "kind": "speech", "speaker": "gh" }, "transcript": { "at": 5, "messageId": "s1" } },
        });
        daemon.append_rows("sess_room_abc123", vec![message], RoomViewUpdate::default()).await.unwrap();
        let rows = daemon.room_rows("sess_room_abc123").await.unwrap();
        assert_eq!((rows[0]["id"].as_str(), rows[0]["text"].as_str()), (Some("s1"), Some("yo")));
        assert_eq!(daemon.read_snapshot("sess_room_abc123").await.unwrap()["busy"], json!(false));
        daemon.abort("sess_room_abc123").await.unwrap();
        assert!(daemon.read_snapshot("sess_none").await.is_err());
        daemon.republish_catalog();
        assert_eq!(*told.lock().unwrap(), ["catalog"]);
    }
}
