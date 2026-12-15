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

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use mixdog_connections::server_feed::FinalAnswerStatus;
    use mixdog_core_api::host::{HostCapability, HostChannel, HostError};
    use mixdog_core_domains::notify::decision::{DevicePreferences, PreferencesView};
    use mixdog_core_domains::notify::engine::{Audience, NotificationEngine, PairedDevice, PushRequest, ToastStyle};
    use mixdog_core_domains::notify::service::{AudienceSource, PushSink};
    use mixdog_core_session::session::delegation::AgentNames;
    use serde_json::{Value, json};

    use super::*;
    use crate::domain_seams::notify_producer::{ProducerEnv, SessionNotifier};

    #[test]
    fn a_read_answer_is_the_recorded_turn_answer() {
        let done = FinalAnswer::parse(&json!({ "id": "t1", "at": 2000, "status": "done", "text": "Checked." })).unwrap();
        assert_eq!((done.at, done.status, done.text.as_str(), done.reacted), (2000, FinalAnswerStatus::Done, "Checked.", false));
        let reacted = FinalAnswer::parse(&json!({ "id": "t1", "at": 2000.0, "status": "done", "text": "", "reacted": true })).unwrap();
        assert!(reacted.reacted && reacted.at == 2000);
        let failed = FinalAnswer::parse(&json!({ "id": "t1", "at": 3, "status": "failed", "text": "" })).unwrap();
        assert_eq!(failed.status, FinalAnswerStatus::Failed);
    }

    #[test]
    fn a_pending_answer_is_none_and_an_unknown_status_is_not_an_answer() {
        assert!(FinalAnswer::parse(&Value::Null).is_none());
        assert!(FinalAnswer::parse(&json!({ "at": 1, "status": "running" })).is_none());
        assert!(FinalAnswer::parse(&json!({ "status": "done" })).is_none(), "no time: not an answer");
    }

    #[test]
    fn a_session_whose_record_is_gone_is_missing_and_any_other_failure_is_not() {
        let gone = CoreError::ThreadNotFound { thread_id: mixdog_protocol::ThreadId::from("s1") };
        assert!(session_missing(&gone));
        assert!(!session_missing(&CoreError::ConnectionClosed));
    }

    struct StubSummaries {
        rows: Mutex<HashMap<String, Result<Option<ThreadSummary>, String>>>,
        looked_up: Mutex<Vec<String>>,
        gate: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
    }

    #[async_trait]
    impl ThreadSummaries for StubSummaries {
        async fn summary(&self, session_id: &str) -> Result<Option<ThreadSummary>, String> {
            self.looked_up.lock().unwrap().push(session_id.to_owned());
            if let Some((entered, release)) = &self.gate {
                entered.notify_one();
                release.notified().await;
            }
            self.rows.lock().unwrap().get(session_id).cloned().unwrap_or(Ok(None))
        }
    }

    fn summary(id: &str, title: &str) -> ThreadSummary {
        serde_json::from_value(json!({
            "id": id,
            "preview": "",
            "title": title,
            "updatedAt": 0,
            "messageCount": 0,
            "cwd": "",
            "classification": null,
            "projectPath": null,
            "working": false,
        }))
        .unwrap()
    }

    struct NullHost;
    #[async_trait]
    impl HostChannel for NullHost {
        async fn request(&self, _: HostCapability, _: Method, _: Value) -> Result<Value, HostError> {
            Err(HostError::Core(CoreError::ConnectionClosed))
        }
        fn notify(&self, _: HostCapability, _: Method, _: Value) -> Result<(), CoreError> {
            Ok(())
        }
    }

    struct PhoneAudience;
    #[async_trait]
    impl AudienceSource for PhoneAudience {
        async fn audience(&self, _: &str) -> Audience {
            Audience {
                pc: PreferencesView { preferences: DevicePreferences::default(), overrides: Vec::new() },
                hosts: Vec::new(),
                devices: vec![PairedDevice {
                    device_id: "phone".into(),
                    view: PreferencesView { preferences: DevicePreferences::default(), overrides: Vec::new() },
                    foreground_thread: None,
                }],
                desktop_active: false,
            }
        }
        async fn settings(&self) -> Value {
            Value::Null
        }
    }

    #[derive(Default)]
    struct CapturePush(Mutex<Vec<PushRequest>>);
    #[async_trait]
    impl PushSink for CapturePush {
        async fn push(&self, request: &PushRequest) -> Result<(), String> {
            self.0.lock().unwrap().push(request.clone());
            Ok(())
        }
        fn connected(&self) -> bool {
            true
        }
    }

    struct NullAnswers;
    #[async_trait]
    impl FinalAnswers for NullAnswers {
        async fn read(&self, _: &str, _: i64) -> Result<Option<FinalAnswer>, AnswerReadError> {
            Ok(None)
        }
    }

    struct NullNames;
    #[async_trait]
    impl AgentNames for NullNames {
        async fn name(&self, _: &str) -> String {
            String::new()
        }
    }

    struct NullOwners;
    #[async_trait]
    impl RunOwners for NullOwners {
        async fn owner_of(&self, _: &str) -> Option<String> {
            None
        }
    }

    struct NullTexts;
    impl ProducerTexts for NullTexts {
        fn turn_failed(&self) -> String {
            String::new()
        }
        fn waiting(&self, _: Wait) -> String {
            String::new()
        }
        fn attachment_label(&self, _: AttachmentKind) -> String {
            String::new()
        }
    }

    #[tokio::test]
    async fn stored_goal_session_ids_ignores_missing_dir_subdirs_and_non_session_files() {
        let dir = tempfile::tempdir().unwrap();
        let lane = mixdog_rt::testing::tokens().maintenance_io;
        let cancel = CancellationToken::new();
        let missing = dir.path().join("goals");
        let empty = stored_goal_session_ids(missing.clone(), lane, &cancel).await.unwrap();
        assert!(empty.ids.is_empty() && empty.entry_errors.is_empty());

        mixdog_fsio::create_dir_all(&mixdog_fsio::Unlaned, missing.join("history")).unwrap();
        mixdog_fsio::write(&mixdog_fsio::Unlaned, missing.join("sess_b.json"), b"{}").unwrap();
        mixdog_fsio::write(&mixdog_fsio::Unlaned, missing.join("sess_a.json"), b"{}").unwrap();
        mixdog_fsio::write(&mixdog_fsio::Unlaned, missing.join("sess_a.json.bak"), b"{}").unwrap();
        mixdog_fsio::write(&mixdog_fsio::Unlaned, missing.join("bad name.json"), b"{}").unwrap();
        mixdog_fsio::write(&mixdog_fsio::Unlaned, missing.join("notes.txt"), b"x").unwrap();

        let scan = stored_goal_session_ids(missing, lane, &cancel).await.unwrap();
        assert_eq!(scan.ids, vec!["sess_a".to_owned(), "sess_b".to_owned()]);
        assert!(scan.entry_errors.is_empty());
    }

    #[tokio::test]
    async fn goal_seed_skips_touched_and_unlisted_logs_row_errors_and_notifies_blocked_goal() {
        use mixdog_core_goal::goal::{GoalConfig, GoalEnv, GoalRuntime};

        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let goals = Arc::new(GoalRuntime::new(GoalConfig::new(dir.path().to_string_lossy().into_owned()), GoalEnv::system(tokens.durability_io)));
        goals.tool_create("blocked_ok", "Finish".into(), None).await.unwrap();
        goals.tool_settle("blocked_ok", "block", Some("Need key".into())).await.unwrap();
        goals.tool_create("touched", "Skip".into(), None).await.unwrap();
        goals.tool_settle("touched", "block", Some("Stale".into())).await.unwrap();
        goals.tool_create("broken", "Err".into(), None).await.unwrap();
        goals.tool_create("unlisted", "Gone".into(), None).await.unwrap();

        let pushes = Arc::new(CapturePush::default());
        let logs = Arc::new(Mutex::new(Vec::<String>::new()));
        let mut notifier = SessionNotifier::start(ProducerEnv {
            engine: Arc::new(NotificationEngine::new(Arc::new(|| ToastStyle::for_volume(100)))),
            audience: Arc::new(PhoneAudience),
            host: Arc::new(NullHost),
            push: pushes.clone(),
            answers: Arc::new(NullAnswers),
            names: Arc::new(NullNames),
            owners: Arc::new(NullOwners),
            texts: Arc::new(NullTexts),
            enabled: Arc::new(|| true),
            now_ms: Arc::new(|| 1_000),
            log: Arc::new({
                let logs = logs.clone();
                move |line| logs.lock().unwrap().push(line.to_owned())
            }),
        });
        notifier.follow_goals(goals.clone());

        let seed = notifier.input().begin_seed();
        notifier.input().row_gone("touched");

        let mut rows = HashMap::new();
        rows.insert("blocked_ok".to_owned(), Ok(Some(summary("blocked_ok", "Goal Chat"))));
        rows.insert("broken".to_owned(), Err("repair failed".to_owned()));
        rows.insert("unlisted".to_owned(), Ok(None));
        let summaries = Arc::new(StubSummaries { rows: Mutex::new(rows), looked_up: Mutex::default(), gate: None });

        seed_notifier_goal_sessions(
            mixdog_core_goal::goal::storage::goals_root(&dir.path().to_string_lossy()),
            tokens.maintenance_io,
            summaries.clone(),
            seed,
            Arc::new({
                let logs = logs.clone();
                move |line| logs.lock().unwrap().push(line.to_owned())
            }),
            CancellationToken::new(),
        )
        .await;

        mixdog_rt::time::timeout(std::time::Duration::from_secs(10), async {
            while pushes.0.lock().unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();

        let pushed = pushes.0.lock().unwrap().clone();
        assert_eq!(pushed.len(), 1);
        assert_eq!((pushed[0].thread_id.as_str(), pushed[0].title.as_str()), ("blocked_ok", "Goal Chat"));
        assert!(!summaries.looked_up.lock().unwrap().iter().any(|id| id == "touched"), "touched session skipped before lookup");
        assert!(logs.lock().unwrap().iter().any(|line| line.contains("initial row broken failed: repair failed")));
        drop(notifier);
        goals.close().await;
    }

    #[tokio::test]
    async fn goal_seed_stops_promptly_when_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let goals_dir = dir.path().join("goals");
        mixdog_fsio::create_dir_all(&mixdog_fsio::Unlaned, &goals_dir).unwrap();
        mixdog_fsio::write(&mixdog_fsio::Unlaned, goals_dir.join("s1.json"), b"{}").unwrap();
        mixdog_fsio::write(&mixdog_fsio::Unlaned, goals_dir.join("s2.json"), b"{}").unwrap();

        let tokens = mixdog_rt::testing::tokens();
        let notifier = SessionNotifier::start(ProducerEnv {
            engine: Arc::new(NotificationEngine::new(Arc::new(|| ToastStyle::for_volume(100)))),
            audience: Arc::new(PhoneAudience),
            host: Arc::new(NullHost),
            push: Arc::new(CapturePush::default()),
            answers: Arc::new(NullAnswers),
            names: Arc::new(NullNames),
            owners: Arc::new(NullOwners),
            texts: Arc::new(NullTexts),
            enabled: Arc::new(|| true),
            now_ms: Arc::new(|| 1_000),
            log: Arc::new(|_| {}),
        });
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let summaries = Arc::new(StubSummaries { rows: Mutex::default(), looked_up: Mutex::default(), gate: Some((entered.clone(), release)) });
        let cancel = CancellationToken::new();
        let task = tokio::spawn(seed_notifier_goal_sessions(
            goals_dir,
            tokens.maintenance_io,
            summaries.clone(),
            notifier.input().begin_seed(),
            Arc::new(|_| {}),
            cancel.clone(),
        ));
        entered.notified().await;
        cancel.cancel();
        mixdog_rt::time::timeout(std::time::Duration::from_secs(5), task).await.unwrap().unwrap();
        assert_eq!(summaries.looked_up.lock().unwrap().as_slice(), ["s1"]);
    }
}
