use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_agents::agents::AgentEvidence;
use mixdog_core_api::CoreError;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_base::support::on_lane_wait;
use mixdog_js::js_trim;
use mixdog_js::js_trim_start;
use mixdog_services::bots::RoutineKind;
use mixdog_services::bots::RoutineRecords;
use mixdog_services::bots::ids::MIXY_AGENT_ID;
use mixdog_services::bots::ids::schedule_owner_agent_id;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::SessionDirectory;
use super::run::read_context;

const RUNTIME_MARKER: &str = "[mixdog-runtime]";
/// The creation greeting's opening (`CREATION_GREETING`: `(^|\n)` before it).
const CREATION_GREETING: &str = "[mixdog-runtime] The user just created you as ";

pub struct SessionAgentEvidence {
    directory: Arc<SessionDirectory>,
    routines: Arc<dyn RoutineRecords>,
    legacy_homes: Option<Arc<BTreeMap<String, HomeEvidence>>>,
}

pub struct HomeEvidence {
    greeted: bool,
    chatted: bool,
    route: Option<Value>,
}

impl HomeEvidence {
    /// Summarize the converter's winning source before home conversion starts.
    pub fn from_history(header: &mixdog_store::schema::record::Header, messages: &[Value]) -> Self {
        let (greeted, chatted) = home_evidence(messages);
        Self { greeted, chatted, route: route_of(header) }
    }
}

impl SessionAgentEvidence {
    /// `routines` is the routine runtime's records (`StoreRoutineRecords` over the schedule and
    /// webhook stores).
    pub fn new(directory: Arc<SessionDirectory>, routines: Arc<dyn RoutineRecords>) -> Self {
        Self { directory, routines, legacy_homes: None }
    }

    /// Only the definition cutover may use evidence from unconverted homes.
    pub fn with_legacy_homes(mut self, homes: Arc<BTreeMap<String, HomeEvidence>>) -> Self {
        self.legacy_homes = Some(homes);
        self
    }

    fn legacy_home(&self, agent_id: &str) -> Option<&HomeEvidence> {
        self.legacy_homes.as_ref()?.get(agent_id)
    }

    async fn home_history_chatted(&self, agent_id: &str) -> Result<bool, String> {
        if let Some(home) = self.legacy_home(agent_id) {
            return Ok(home.chatted);
        }
        let session = mixdog_store::agent_mode::agent_home_session_id(agent_id);
        if session.is_empty() {
            return Ok(false);
        }
        let thread = ThreadId::from(session.as_str());
        let deps = self.directory.deps();
        deps.store.unheld(&thread).await;
        let read = || {
            let (store, id) = (deps.store.clone(), thread.clone());
            async move {
                on_lane_wait(deps.lanes.io, &CancellationToken::new(), move |lane| store.any_user_message(lane, &id, &mut is_user_chat))
                    .await
                    .and_then(|res| res)
            }
        };
        let result = match read().await {
            Err(CoreError::CoreMigrating { kind, .. }) if &*kind == "sensitiveRewrite" => {
                // Once: a session is released or failed for good, so a second refusal is the answer.
                deps.store.rewritten(&thread).await;
                read().await
            }
            other => other,
        };
        match result {
            Ok(chatted) => Ok(chatted),
            Err(CoreError::ThreadNotFound { .. }) => Ok(false),
            Err(error) => Err(error.to_string()),
        }
    }

    async fn home_context_greeted(&self, agent_id: &str) -> bool {
        if let Some(home) = self.legacy_home(agent_id) {
            return home.greeted;
        }
        let session = mixdog_store::agent_mode::agent_home_session_id(agent_id);
        if session.is_empty() {
            return false;
        }
        let thread = ThreadId::from(session.as_str());
        let deps = self.directory.deps();
        let messages = read_context(&deps.store, &deps.lanes, &thread).await.unwrap_or_default();
        home_evidence(messages.iter().map(|(_, message)| message)).0
    }
}

fn route_of(header: &mixdog_store::schema::record::Header) -> Option<Value> {
    let text = |key: &str| header.get(key).and_then(Value::as_str).map(js_trim).unwrap_or_default();
    let (provider, model) = (text("provider"), text("model"));
    (!provider.is_empty() && !model.is_empty()).then(|| serde_json::json!({ "provider": provider, "model": model }))
}

fn is_user_chat(message: &Value) -> bool {
    if message.get("role").and_then(Value::as_str) != Some("user") {
        return false;
    }
    let text = message_text(message.get("content"));
    !text.lines().any(|line| line.starts_with(CREATION_GREETING)) && !js_trim(&text).is_empty() && !js_trim_start(&text).starts_with(RUNTIME_MARKER)
}

fn home_evidence<'a>(messages: impl IntoIterator<Item = &'a Value>) -> (bool, bool) {
    let (mut greeted, mut chatted) = (false, false);
    for message in messages {
        if message.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        let text = message_text(message.get("content"));
        if text.lines().any(|line| line.starts_with(CREATION_GREETING)) {
            greeted = true;
        } else if !js_trim(&text).is_empty() && !js_trim_start(&text).starts_with(RUNTIME_MARKER) {
            chatted = true;
        }
    }
    (greeted, chatted)
}

/// `messageText(content)`: a string, or the array's string parts and part texts joined by lines.
fn message_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .map(|part| match part {
                Value::String(text) => text.as_str(),
                _ => part.get("text").and_then(Value::as_str).unwrap_or(""),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

#[async_trait]
impl AgentEvidence for SessionAgentEvidence {
    async fn home_greeted(&self, agent_id: &str) -> bool {
        self.home_context_greeted(agent_id).await
    }

    async fn home_chatted(&self, agent_id: &str) -> Result<bool, String> {
        self.home_history_chatted(agent_id).await
    }

    async fn home_thread_route(&self, agent_id: &str) -> Option<Value> {
        if let Some(home) = self.legacy_home(agent_id) {
            return home.route.clone();
        }
        let session = mixdog_store::agent_mode::agent_home_session_id(agent_id);
        if session.is_empty() {
            return None;
        }
        route_of(&self.directory.stored_header(&ThreadId::from(session.as_str())).await?)
    }

    async fn mixy_owns_routines(&self) -> Result<bool, String> {
        // Both lists are read before deciding: either failing fails the answer (`Promise.all`).
        let schedules = self.routines.list(RoutineKind::Schedule).await?;
        let webhooks = self.routines.list(RoutineKind::Webhook).await?;
        Ok(schedules.iter().chain(&webhooks).any(|row| schedule_owner_agent_id(Some(&row.owner_agent_id)) == MIXY_AGENT_ID))
    }
}

#[cfg(test)]
mod cutover_tests {
    use super::*;

    #[test]
    fn creation_greeting_is_classification_evidence_without_a_converted_home() {
        let messages = [serde_json::json!({"role":"user","content":"[mixdog-runtime] The user just created you as Buddy"})];
        let evidence = HomeEvidence::from_history(&Default::default(), &messages);
        assert!(evidence.greeted);
        assert!(!evidence.chatted);
    }
}

#[cfg(test)]
mod home_history_tests {
    use std::path::Path;

    use mixdog_core_api::CallContext;
    use mixdog_core_api::ids::ItemId;
    use mixdog_services::bots::StoreRoutineRecords;
    use mixdog_services::scheduler::MemoryScheduleStore;
    use mixdog_services::scheduler::SystemClock;
    use mixdog_services::webhooks::StateWebhookStore;
    use mixdog_store::schema::record::Header;
    use serde_json::json;

    use super::*;
    use crate::eventually_on;
    use crate::session::run::Compaction;
    use crate::session::seams::RunOutcome;
    use crate::session::testing::Rig;
    use crate::session::testing::Script;
    use crate::session::tests::real_store;
    use crate::session::tests::settled_idle;
    use crate::session::tests::turn;

    fn empty_routines(dir: &Path) -> Arc<dyn RoutineRecords> {
        let tokens = mixdog_rt::testing::tokens();
        let (state, _) =
            mixdog_store::state::CoreState::open(tokens.sqlite_writer_thread, tokens.interactive_io, &dir.join("routines.sqlite")).expect("core state");
        let schedules = Arc::new(MemoryScheduleStore::default());
        let webhooks = Arc::new(StateWebhookStore::new(state, Arc::new(SystemClock)));
        Arc::new(StoreRoutineRecords::new(schedules, webhooks))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn user_message_before_compaction_still_reports_chatted() {
        let data = tempfile::tempdir().expect("data dir");
        let store = real_store(data.path()).await;
        let rig = Rig::new();
        let compacting: Script = Arc::new(|run| {
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let summary = json!({ "role": "user", "content": "[mixdog-runtime] Compacted earlier conversation" });
                run.port
                    .compacted(Compaction { replacement: vec![(ItemId::from("sum-1"), summary)], at: 5, dropped_count: 1, dropped: None })
                    .await
                    .expect("compaction");
                RunOutcome::Completed(Default::default())
            })
        });
        rig.set_script(compacting);
        let directory = Arc::new(SessionDirectory::new(rig.deps_on(store)));
        let home = ThreadId::from(mixdog_store::agent_mode::agent_home_session_id(MIXY_AGENT_ID));
        directory.create_with_id(home.clone(), Header::default(), json!({})).await.expect("create home");
        let handle = directory.open_handle(&home, &CallContext::internal("test")).await.expect("open home");
        turn(&handle, "hello mixy", "op-1").await;
        eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;

        let deps = directory.deps();
        let context = read_context(&deps.store, &deps.lanes, &home).await.expect("context");
        assert!(!home_evidence(context.iter().map(|(_, message)| message)).1, "compaction dropped the user message from model context");

        let evidence = SessionAgentEvidence::new(directory, empty_routines(data.path()));
        assert_eq!(evidence.home_chatted(MIXY_AGENT_ID).await, Ok(true));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unreadable_home_history_reports_an_error_instead_of_false() {
        let data = tempfile::tempdir().expect("data dir");
        let store = real_store(data.path()).await;
        let rig = Rig::new();
        let directory = Arc::new(SessionDirectory::new(rig.deps_on(store)));
        let evidence = SessionAgentEvidence::new(directory, empty_routines(data.path()));
        assert_eq!(evidence.home_chatted(MIXY_AGENT_ID).await, Ok(false), "absent home thread is not chatted");

        let home = mixdog_store::agent_mode::agent_home_session_id(MIXY_AGENT_ID);
        let log_dir = data.path().join("sessions").join(&home);
        std::fs::create_dir_all(&log_dir).expect("create home session dir");
        std::fs::write(log_dir.join("log.000000"), b"corrupt-log-header").expect("corrupt home log");

        assert!(evidence.home_chatted(MIXY_AGENT_ID).await.is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn home_chatted_stops_at_first_qualifying_user_message() {
        let data = tempfile::tempdir().expect("data dir");
        let store = real_store(data.path()).await;
        let rig = Rig::new();
        let directory = Arc::new(SessionDirectory::new(rig.deps_on(store)));
        let home = ThreadId::from(mixdog_store::agent_mode::agent_home_session_id(MIXY_AGENT_ID));
        directory.create_with_id(home.clone(), Header::default(), json!({})).await.expect("create home");
        let handle = directory.open_handle(&home, &CallContext::internal("test")).await.expect("open home");
        for i in 1..=6 {
            turn(&handle, &format!("user message {i}"), &format!("op-{i}")).await;
            eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
        }

        let evidence = SessionAgentEvidence::new(directory, empty_routines(data.path()));
        let _ = mixdog_store::read_count::take(home.as_str());
        assert_eq!(evidence.home_chatted(MIXY_AGENT_ID).await, Ok(true));
        let reads = mixdog_store::read_count::take(home.as_str());
        assert_eq!(reads, 2, "expected 1 candidate index row + 1 log frame read, got {reads}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn blob_only_user_message_still_reports_chatted() {
        let data = tempfile::tempdir().expect("data dir");
        let store = real_store(data.path()).await;
        let rig = Rig::new();
        let directory = Arc::new(SessionDirectory::new(rig.deps_on(store)));
        let home = ThreadId::from(mixdog_store::agent_mode::agent_home_session_id(MIXY_AGENT_ID));
        directory.create_with_id(home.clone(), Header::default(), json!({})).await.expect("create home");
        let handle = directory.open_handle(&home, &CallContext::internal("test")).await.expect("open home");
        let large = "x".repeat(mixdog_protocol::INLINE_MAX + 1024);
        turn(&handle, &large, "op-blob").await;
        eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;

        assert!(data.path().join("blobs").exists(), "message over INLINE_MAX moved to a blob");
        let evidence = SessionAgentEvidence::new(directory, empty_routines(data.path()));
        assert_eq!(evidence.home_chatted(MIXY_AGENT_ID).await, Ok(true));
    }
}
