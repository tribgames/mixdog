//! What the session notification producer (`notify_producer.rs`) reads from this process: the recorded answer of a turn
//! (`thread/finalAnswer/read` of the session directory), the agent that owns an unattended run, on-demand catalog rows
//! and stored-goal startup seeding, and the fixed texts of a toast in the language the desktop published.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_connections::notifier::{AnswerReadError, AttachmentKind, FinalAnswers};
use mixdog_connections::server_feed::FinalAnswer;
use mixdog_core_api::call::{CallContext, CoreRequest};
use mixdog_core_api::ids::{Method, ThreadId};
use mixdog_core_api::{CoreError, Reply, ThreadDirectory};
use mixdog_core_session::session::SessionDirectory;
use mixdog_core_session::session::thread_list::ThreadListService;
use mixdog_protocol::ThreadSummary;
use mixdog_rt::{CancellationToken, JobDropped, LaneToken, MaintenanceIo, SubmitWaitError};
use serde_json::json;

use super::notify_producer::{CatalogSeed, ProducerTexts, RunOwners, ThreadSummaries, Wait};
use crate::compose_connections::UiLanguage;
use crate::held_requests::HeldHome;

/// `thread/finalAnswer/read` over the session directory: the answer of the turn that started at `started_at`, `None` while it is
/// pending.
pub struct DirectoryFinalAnswers {
    directory: Arc<SessionDirectory>,
}

impl DirectoryFinalAnswers {
    pub fn new(directory: Arc<SessionDirectory>) -> Self {
        Self { directory }
    }
}

/// The session store says the record is gone (deleted, never persisted): no later read can produce its answer.
fn session_missing(error: &CoreError) -> bool {
    matches!(error, CoreError::ThreadNotFound { .. }) || format!("{error:?}").to_lowercase().contains("is not available")
}

#[async_trait]
impl FinalAnswers for DirectoryFinalAnswers {
    async fn read(&self, session_id: &str, started_at: i64) -> Result<Option<FinalAnswer>, AnswerReadError> {
        let request = CoreRequest {
            method: Method("thread/finalAnswer/read"),
            params: json!({ "threadId": session_id, "startedAt": started_at }),
            op: None,
            ctx: CallContext::internal("turn-notification"),
        };
        match self.directory.request(request).await {
            Ok(Reply::Value(value)) => Ok(FinalAnswer::parse(&value)),
            Ok(_) => Err(AnswerReadError::Failed("the final answer read answered no value".to_owned())),
            Err(error) if session_missing(&error) => Err(AnswerReadError::SessionMissing),
            Err(error) => Err(AnswerReadError::Failed(format!("{error:?}"))),
        }
    }
}

/// One thread's catalog summary from [`ThreadListService::summary`], used on demand when a wait or
/// goal arrives before a live row change and when seeding persisted goal sessions.
pub struct ThreadListSummaries {
    list: Arc<ThreadListService>,
}

impl ThreadListSummaries {
    pub fn new(list: Arc<ThreadListService>) -> Self {
        Self { list }
    }
}

#[async_trait]
impl ThreadSummaries for ThreadListSummaries {
    async fn summary(&self, session_id: &str) -> Result<Option<ThreadSummary>, String> {
        self.list.summary(&ThreadId::from(session_id)).await.map_err(|error| error.to_string())
    }
}

#[derive(Default)]
struct GoalScan {
    ids: Vec<String>,
    entry_errors: Vec<String>,
}

/// Lists the session ids that have a stored Goal record (`<dataDir>/goals/<sessionId>.json`),
/// waiting for maintenance-lane capacity rather than dropping initial blocked-goal discovery.
async fn stored_goal_session_ids(goals_dir: PathBuf, lane: MaintenanceIo, cancel: &CancellationToken) -> Result<GoalScan, String> {
    if cancel.is_cancelled() {
        return Ok(GoalScan::default());
    }
    let submitted = match lane
        .submit_wait(cancel, move |lane| {
            let entries = match mixdog_fsio::read_dir(lane, &goals_dir) {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(GoalScan::default()),
                Err(error) => return Err(error),
            };
            let mut scan = GoalScan::default();
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => {
                        scan.entry_errors.push(error.to_string());
                        continue;
                    }
                };
                let name = entry.file_name().to_string_lossy().into_owned();
                let Some(id) = name.strip_suffix(".json") else { continue };
                if !mixdog_core_goal::goal::state::is_session_id(id) {
                    continue;
                }
                match entry.file_type(lane) {
                    Ok(kind) if !kind.is_file() => continue,
                    Ok(_) => {}
                    Err(error) => scan.entry_errors.push(format!("{name}: {error}")),
                }
                scan.ids.push(id.to_owned());
            }
            scan.ids.sort();
            Ok(scan)
        })
        .await
    {
        Ok(handle) => handle,
        Err(SubmitWaitError::Cancelled | SubmitWaitError::ShutDown(_)) => return Ok(GoalScan::default()),
        Err(error) => return Err(format!("goal directory scan refused: {error}")),
    };
    let result = tokio::select! {
        biased;
        () = cancel.cancelled() => return Ok(GoalScan::default()),
        result = submitted => result,
    };
    match result {
        Ok(result) => result.map_err(|error| error.to_string()),
        Err(JobDropped::Cancelled | JobDropped::ShutDown) => Ok(GoalScan::default()),
        Err(error) => Err(format!("goal directory scan dropped: {error:?}")),
    }
}

/// Seeds only persisted sessions that have a stored Goal file on disk: idle sessions without a goal
/// owe no initial notification, and live waits or goal changes resolve missing rows on demand.
pub async fn seed_notifier_goal_sessions(
    goals_dir: PathBuf,
    lane: MaintenanceIo,
    summaries: Arc<dyn ThreadSummaries>,
    seed: CatalogSeed,
    log: Arc<dyn Fn(&str) + Send + Sync>,
    cancel: CancellationToken,
) {
    let scan = match stored_goal_session_ids(goals_dir, lane, &cancel).await {
        Ok(scan) => scan,
        Err(error) => {
            if !cancel.is_cancelled() {
                log(&format!("[mixdog-turn-notification] initial catalog failed: {error}"));
            }
            return;
        }
    };
    for error in scan.entry_errors {
        log(&format!("[mixdog-turn-notification] initial catalog entry failed: {error}"));
    }
    for id in scan.ids {
        if cancel.is_cancelled() {
            break;
        }
        if seed.is_touched(&id) {
            continue;
        }
        let summary = tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            summary = summaries.summary(&id) => summary,
        };
        match summary {
            Ok(Some(summary)) => seed.row(summary),
            Ok(None) => {}
            Err(error) => log(&format!("[mixdog-turn-notification] initial row {id} failed: {error}")),
        }
    }
}

/// The agent that owns the unattended run of a session (the held-request home's `run_of`).
pub struct HeldRunOwners(pub Arc<dyn HeldHome>);

#[async_trait]
impl RunOwners for HeldRunOwners {
    async fn owner_of(&self, session_id: &str) -> Option<String> {
        self.0.run_of(&mixdog_protocol::ThreadId::from(session_id)).await.map(|run| run.agent_id)
    }
}

/// The fixed texts of a toast, in the desktop's language.
pub struct CatalogProducerTexts(pub UiLanguage);

impl ProducerTexts for CatalogProducerTexts {
    fn turn_failed(&self) -> String {
        self.0.translate("The turn stopped with an error.")
    }

    fn waiting(&self, wait: Wait) -> String {
        self.0.translate(match wait {
            Wait::Approval => "Waiting for your approval.",
            Wait::Question => "Waiting for your answer.",
        })
    }

    fn attachment_label(&self, kind: AttachmentKind) -> String {
        self.0.translate(match kind {
            AttachmentKind::Image => "Image",
            AttachmentKind::Video => "Video",
            AttachmentKind::File => "File",
        })
    }
}
