//! The channel admin surface, the runtime lifecycle and the `channel/` service over the real
//! durable stores (one `state/core.sqlite` in a temp dir) and a scripted session host.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono_tz::Tz;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::ids::{Method, OpId};
use mixdog_core_api::{CoreError, CoreRequest, DomainService, Reply};
use mixdog_protocol::{DomainErrorDetail, ScheduleCronInvalidReason};
use mixdog_rt::testing::tokens;
use mixdog_store::blobs::BlobStore;
use mixdog_store::state::CoreState;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::admin::{AdminDeps, AdminError, ChannelAdmin};
use super::bridge::BridgeCalls;
use super::call::CallDispatch;
use super::ports::{
    AgentRuntime, AutomationServices, ChannelSettings, ProbeError, ProbeResponse, PublicBase, WebhookAutomation, WebhookListener, WebhookPatch, WebhookProbe,
    WebhookSettings,
};
use super::running::RunningWork;
use super::runtime::ChannelRuntime;
use super::service::ChannelService;
use super::stored_files::StoredFiles;
use super::tools::{ACTIVATE_TOOL, ChannelLifecycle, ToolDispatch};
use crate::bots::tests::{FakeHost, sched};
use crate::bots::{HomeScheduleRunner, HomeWebhookDispatch, OwnerProblem, RoutineKind, RoutineRuntime, StoreRoutineRecords, TurnSettle};
use crate::scheduler::{Clock, Schedule, ScheduleError, ScheduleRecords, ScheduleStatus, ScheduleStore, Scheduler, StateScheduleStore, SystemClock};
use crate::webhooks::lifecycle::{TunnelStarter, WebhookServer};
use crate::webhooks::relay::{RelayTunnelStarter, hook_public_base};
use crate::webhooks::signature::{Headers, hmac_hex};
use crate::webhooks::{EndpointRecord, EndpointRecords, StateWebhookStore, WebhookConfig, WebhookService, WebhookStore};

/// The recordings' receiver is enabled (stored); the core's default is the automatic rule (`None`).
struct FakeSettings {
    webhook: Mutex<WebhookSettings>,
}

impl Default for FakeSettings {
    fn default() -> Self {
        Self { webhook: Mutex::new(WebhookSettings { enabled: Some(true), ..WebhookSettings::default() }) }
    }
}

#[async_trait]
impl ChannelSettings for FakeSettings {
    async fn webhook(&self) -> Result<WebhookSettings, String> {
        Ok(self.webhook.lock().unwrap().clone())
    }
    async fn update_webhook(&self, patch: &WebhookPatch) -> Result<WebhookSettings, String> {
        let mut current = self.webhook.lock().unwrap();
        *current = patch.apply(current.clone());
        Ok(current.clone())
    }
    async fn webhook_config(&self) -> Result<WebhookConfig, String> {
        Ok(WebhookConfig::default())
    }
}

#[derive(Default)]
pub(super) struct FakeServices {
    log: Mutex<Vec<String>>,
    /// A reload's sync fails with this cause (a receiver that did not come back).
    pub(super) reload_fails: Mutex<Option<String>>,
    /// The sync waits for a permit of this semaphore (a listener that has not bound yet).
    sync_gate: Mutex<Option<Arc<tokio::sync::Semaphore>>>,
    /// Notified when a sync has been entered.
    entered: tokio::sync::Notify,
}

#[async_trait]
impl AutomationServices for FakeServices {
    async fn sync(&self, reload: bool) -> Result<(), String> {
        self.log.lock().unwrap().push(format!("sync:{reload}"));
        self.entered.notify_one();
        if let Some(cause) = self.reload_fails.lock().unwrap().clone().filter(|_| reload) {
            return Err(cause);
        }
        let gate = self.sync_gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            gate.acquire().await.expect("the gate stays open").forget();
        }
        Ok(())
    }
    async fn stop(&self) {
        self.log.lock().unwrap().push("stop".into());
    }
}

#[derive(Default)]
struct FakeAgent {
    inits: AtomicUsize,
    /// Provider inits that ran to their end (not dropped while held).
    init_finished: AtomicUsize,
    /// The provider init waits for a permit of this semaphore (a start stuck in it).
    init_gate: Mutex<Option<Arc<tokio::sync::Semaphore>>>,
    /// Notified when a provider init has been entered.
    entered: tokio::sync::Notify,
}

#[async_trait]
impl AgentRuntime for FakeAgent {
    async fn init_providers(&self) -> Result<(), String> {
        self.inits.fetch_add(1, Ordering::SeqCst);
        self.entered.notify_one();
        let gate = self.init_gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            gate.acquire().await.expect("the gate stays open").forget();
        }
        self.init_finished.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[derive(Default)]
struct FakeBase(Mutex<Option<String>>);

#[async_trait]
impl PublicBase for FakeBase {
    async fn hook_public_base(&self) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().clone())
    }
}

type Sent = (String, Vec<(String, String)>, String);

#[derive(Default)]
struct FakeProbe {
    reply: Mutex<Option<Result<ProbeResponse, ProbeError>>>,
    sent: Mutex<Vec<Sent>>,
}

#[async_trait]
impl WebhookProbe for FakeProbe {
    async fn post(&self, url: &str, headers: &[(String, String)], body: String, _timeout: Duration) -> Result<ProbeResponse, ProbeError> {
        self.sent.lock().unwrap().push((url.to_string(), headers.to_vec(), body));
        self.reply.lock().unwrap().clone().expect("a scripted reply")
    }
}

pub(super) struct Env {
    host: Arc<FakeHost>,
    admin: Arc<ChannelAdmin>,
    pub(super) runtime: Arc<ChannelRuntime>,
    pub(super) routines: Arc<RoutineRuntime>,
    schedules: Arc<StateScheduleStore>,
    webhooks: Arc<StateWebhookStore>,
    settings: Arc<FakeSettings>,
    pub(super) services: Arc<FakeServices>,
    agent: Arc<FakeAgent>,
    probe: Arc<FakeProbe>,
    base: Arc<FakeBase>,
    work: RunningWork,
    owned: Arc<super::routines_db::OwnedRoutines>,
    /// The state both stores keep their rows in.
    state: CoreState,
    /// `isCloseRequested()` of the admin.
    closing: CancellationToken,
    /// How often the admin told the clients the routines changed.
    told: Arc<std::sync::atomic::AtomicUsize>,
    _dir: tempfile::TempDir,
}

pub(super) async fn env() -> Env {
    env_with(false, Arc::new(SystemClock)).await
}

async fn env_with(channel_start_disabled: bool, clock: Arc<dyn Clock>) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let (state, _) = CoreState::open(tokens().sqlite_writer_thread, tokens().interactive_io, &dir.path().join("core.sqlite")).unwrap();
    let schedules = Arc::new(StateScheduleStore::new(state.clone(), Arc::new(SystemClock)));
    let webhooks = Arc::new(StateWebhookStore::new(state.clone(), Arc::new(SystemClock)));
    let owned = Arc::new(super::routines_db::OwnedRoutines::new(state.clone()));
    let host = Arc::new(FakeHost::default());
    let records = Arc::new(StoreRoutineRecords::new(schedules.clone(), webhooks.clone()));
    let routines = RoutineRuntime::new(host.clone(), records, Arc::new(SystemClock), Tz::UTC);
    let work = RunningWork::new();
    let scheduler =
        Scheduler::new(schedules.clone(), Arc::new(HomeScheduleRunner::new(routines.clone())), Arc::new(SystemClock), work.clone(), Tz::UTC, Vec::new());
    let (settings, services, agent, base, probe) = (
        Arc::new(FakeSettings::default()),
        Arc::new(FakeServices::default()),
        Arc::new(FakeAgent::default()),
        Arc::new(FakeBase::default()),
        Arc::new(FakeProbe::default()),
    );
    let runtime = ChannelRuntime::new(scheduler, schedules.clone(), services.clone(), agent.clone());
    let closing = CancellationToken::new();
    let told = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let admin = ChannelAdmin::new(AdminDeps {
        schedules: schedules.clone(),
        webhooks: webhooks.clone(),
        owned: owned.clone(),
        routines: routines.clone(),
        runtime: runtime.clone(),
        settings: settings.clone(),
        base: base.clone(),
        probe: probe.clone(),
        clock,
        interactive: mixdog_rt::testing::tokens().interactive_io,
        local_tz: Tz::UTC,
        channel_start_disabled,
        close_requested: closing.clone(),
        routines_changed: Arc::new({
            let told = told.clone();
            move || {
                told.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }),
    });
    Env { host, admin, runtime, routines, schedules, webhooks, owned, state, settings, services, agent, probe, base, work, closing, told, _dir: dir }
}

fn recurring(name: &str) -> Value {
    json!({"name": name, "time": "0 9 * * *", "instructions": "Report."})
}

fn message(error: AdminError) -> String {
    match error {
        AdminError::Message(m) => m,
        other => panic!("not a plain message: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saving_a_recurring_schedule_stores_it_and_lists_the_same_row() {
    let e = env().await;
    let entry = json!({
        "name": "weekday report", "time": "0 9 * * *", "days": "weekday", "timezone": "Asia/Seoul",
        "instructions": " Report. ", "description": " daily "
    });
    let saved = e.admin.save_schedule(&entry).await.unwrap();
    assert_eq!(
        (saved["time"].as_str(), saved["whenCron"].as_str(), saved["timezone"].as_str(), saved["instructions"].as_str()),
        (Some("0 9 * * 1-5"), Some("0 9 * * 1-5"), Some("Asia/Seoul"), Some("Report."))
    );
    assert_eq!((saved["owner"].as_str(), saved["enabled"].clone(), saved["description"].as_str()), (Some("lead"), json!(true), Some("daily")));
    assert!(saved.get("whenAt").is_none() && saved["executorAgentId"].is_null());
    let row = e.schedules.get("weekday report").await.unwrap().unwrap();
    assert_eq!((row.delivery.as_deref(), row.owner_agent_id.as_str(), row.status), (Some("app"), "lead", ScheduleStatus::Active));
    assert_eq!(e.admin.list_schedules().await.unwrap(), vec![saved]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_change_of_a_routine_is_told_to_the_clients_and_a_refused_one_is_not() {
    let e = env().await;
    let told = || e.told.swap(0, std::sync::atomic::Ordering::SeqCst);
    e.admin.save_schedule(&recurring("a")).await.unwrap();
    assert_eq!(told(), 1, "created");
    let rename = json!({"name": "a", "newName": "b", "time": "0 9 * * *", "instructions": "Report.", "overwrite": true});
    e.admin.save_schedule(&rename).await.unwrap();
    assert_eq!(told(), 1, "renamed");
    e.admin.set_schedule_enabled("b", false).await.unwrap();
    assert_eq!(told(), 1, "paused");
    e.admin.save_schedule(&json!({"name": "a/b", "instructions": "x"})).await.unwrap_err();
    assert_eq!(told(), 0, "refused");
    e.admin.delete_schedule("b").await.unwrap();
    assert_eq!(told(), 1, "deleted");
    e.admin.save_webhook(&json!({"name": "gh", "instructions": "x"})).await.unwrap();
    assert_eq!(told(), 1, "webhook created");
    e.admin.set_webhook_enabled("gh", false).await.unwrap();
    assert_eq!(told(), 1, "webhook paused");
    e.admin.delete_webhook("gh").await.unwrap();
    assert_eq!(told(), 1, "webhook deleted");
    e.admin.delete_owned_routines("gh-bot").await.unwrap();
    assert_eq!(told(), 0, "a bot with no routines leaves none to read again");
    e.schedules.upsert(&Schedule { owner_agent_id: "gh-bot".into(), ..sched("theirs") }).await.unwrap();
    e.admin.delete_owned_routines("gh-bot").await.unwrap();
    assert_eq!(told(), 1, "a bot's routines deleted with it");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_edit_of_a_schedule_renamed_meanwhile_is_refused_and_makes_no_second_one() {
    let e = env().await;
    let opened = e.admin.save_schedule(&recurring("a")).await.unwrap();
    let rename = json!({"name": "a", "newName": "b", "time": "0 9 * * *", "instructions": "Report.", "overwrite": true});
    let renamed = e.admin.save_schedule(&rename).await.unwrap();
    assert_eq!(renamed["createdAt"], opened["createdAt"]);
    let mut edit = json!({"name": "a", "time": "0 9 * * *", "instructions": "Mine.", "overwrite": true, "createdAt": opened["createdAt"]});
    assert_eq!(message(e.admin.save_schedule(&edit).await.unwrap_err()), "schedule \"a\" does not exist");
    assert_eq!(e.admin.list_schedules().await.unwrap(), vec![renamed]);
    edit["name"] = json!("b");
    assert_eq!(e.admin.save_schedule(&edit).await.unwrap()["instructions"], "Mine.");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rename_the_running_scheduler_refuses_is_not_told_to_the_clients() {
    let e = env().await;
    e.schedules.upsert(&sched("a")).await.unwrap();
    e.schedules.upsert(&sched("b")).await.unwrap();
    e.runtime.start_automation().await.unwrap();
    e.admin.rename_schedule_row("a", &sched("b"), false).await.unwrap_err();
    assert_eq!(e.told.load(Ordering::SeqCst), 0);
    e.runtime.stop_owned_runtime("test").await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_one_shot_takes_an_instant_and_a_cron_needs_a_valid_zone() {
    let e = env().await;
    let saved = e.admin.save_schedule(&json!({"name": "once", "at": "2031-05-06T07:08:09Z", "instructions": "Do it."})).await.unwrap();
    assert_eq!(saved["time"], "at 2031-05-06T07:08:09.000Z");
    assert_eq!(saved["nextFireAt"], "2031-05-06T07:08:09.000Z");
    assert!(saved["timezone"].is_null() || saved.get("timezone").is_none());
    let local = e.admin.save_schedule(&json!({"name": "local", "at": "2031-05-06 07:08", "instructions": "x"})).await.unwrap();
    assert_eq!(local["whenAt"], "2031-05-06T07:08:00.000Z");
    let dated = e.admin.save_schedule(&json!({"name": "dated", "at": "2031-05-06", "instructions": "x"})).await.unwrap();
    assert_eq!(dated["whenAt"], "2031-05-06T00:00:00.000Z");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_interval_is_saved_listed_renamed_and_resumed_in_its_rhythm() {
    let e = env().await;
    let first = "2031-05-06T15:00:00.000Z";
    let entry = json!({"name": "limit", "everyMinutes": 305, "firstAt": first, "instructions": "Hi."});
    let saved = e.admin.save_schedule(&entry).await.unwrap();
    assert_eq!(
        (saved["everyMinutes"].as_u64(), saved["firstAt"].as_str(), saved["nextFireAt"].as_str(), saved["time"].as_str()),
        (Some(305), Some(first), Some(first), Some("every 5h 5m"))
    );
    assert!(saved.get("whenCron").is_none() && saved.get("whenAt").is_none());
    assert_eq!(e.admin.list_schedules().await.unwrap(), vec![saved]);
    // It ran later than its slot; an edit of the text, a rename and a pause leave the rhythm.
    let ran: chrono::DateTime<chrono::Utc> = "2031-05-07T03:00:00Z".parse().unwrap();
    assert!(e.schedules.claim_run("limit", ran, ran, None).await.unwrap());
    let next = "2031-05-07T08:05:00.000Z";
    let edit = json!({"name": "limit", "everyMinutes": 305, "instructions": "Hello.", "overwrite": true});
    assert_eq!(e.admin.save_schedule(&edit).await.unwrap()["nextFireAt"], next);
    let rename = json!({"name": "limit", "newName": "five", "everyMinutes": 305, "firstAt": first, "instructions": "Hello.", "overwrite": true});
    assert_eq!(e.admin.save_schedule(&rename).await.unwrap()["nextFireAt"], next);
    e.admin.set_schedule_enabled("five", false).await.unwrap();
    e.admin.set_schedule_enabled("five", true).await.unwrap();
    assert_eq!(e.admin.list_schedules().await.unwrap()[0]["nextFireAt"], next);
    let retimed = json!({"name": "five", "everyMinutes": 60, "firstAt": first, "instructions": "Hello.", "overwrite": true});
    assert_eq!(e.admin.save_schedule(&retimed).await.unwrap()["nextFireAt"], first);
}

struct FineClock;
impl Clock for FineClock {
    fn now(&self) -> chrono::DateTime<chrono::Utc> {
        "2031-05-06T15:00:00.123456700Z".parse().unwrap()
    }
}

/// An interval saved without a first run, then run late and put off: its row, and an edit that sends back what is shown.
async fn put_off_interval(e: &Env) -> (Schedule, Value) {
    let shown = e.admin.save_schedule(&json!({"name": "limit", "everyMinutes": 305, "instructions": "Hi."})).await.unwrap();
    // A row an earlier build stored holds the clock's finer digits.
    let mut stored = e.schedules.get("limit").await.unwrap().unwrap();
    stored.first_at = Some(FineClock.now() + chrono::Duration::minutes(305));
    e.schedules.upsert(&stored).await.unwrap();
    let ran: chrono::DateTime<chrono::Utc> = "2031-05-07T03:00:00Z".parse().unwrap();
    assert!(e.schedules.claim_run("limit", ran, ran, None).await.unwrap());
    e.schedules.set_deferred("limit", Some(ran + chrono::Duration::hours(1))).await.unwrap();
    e.schedules.set_skipped_until("limit", Some(ran + chrono::Duration::hours(2))).await.unwrap();
    let row = e.schedules.get("limit").await.unwrap().unwrap();
    let edit = json!({"name": "limit", "everyMinutes": 305, "firstAt": shown["firstAt"], "instructions": "Hello.", "overwrite": true});
    (row, edit)
}

fn marks(row: &Schedule) -> [Option<chrono::DateTime<chrono::Utc>>; 5] {
    [row.interval_due(), row.last_scheduled_at, row.last_fired_at, row.deferred_until, row.skipped_until]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_text_edit_with_the_shown_first_run_keeps_the_interval_and_its_marks() {
    let e = env_with(false, Arc::new(FineClock)).await;
    let (before, edit) = put_off_interval(&e).await;
    assert_eq!(e.admin.save_schedule(&edit).await.unwrap()["nextFireAt"], "2031-05-07T08:05:00.000Z");
    let after = e.schedules.get("limit").await.unwrap().unwrap();
    assert_eq!((after.prompt.as_str(), marks(&after)), ("Hello.", marks(&before)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rename_with_the_shown_first_run_keeps_the_interval_and_its_marks() {
    let e = env_with(false, Arc::new(FineClock)).await;
    let (before, mut edit) = put_off_interval(&e).await;
    edit["newName"] = json!("five");
    assert_eq!(e.admin.save_schedule(&edit).await.unwrap()["nextFireAt"], "2031-05-07T08:05:00.000Z");
    assert_eq!(marks(&e.schedules.get("five").await.unwrap().unwrap()), marks(&before));
    // A first run moved by a minute is another timing.
    let moved = json!({"name": "five", "everyMinutes": 305, "firstAt": "2031-05-06T20:06:00.123Z", "instructions": "Hello.", "overwrite": true});
    assert_eq!(e.admin.save_schedule(&moved).await.unwrap()["nextFireAt"], "2031-05-06T20:06:00.123Z");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bad_save_is_refused_with_the_reason() {
    let e = env().await;
    let refuse = |entry: Value| {
        let admin = e.admin.clone();
        async move { message(admin.save_schedule(&entry).await.unwrap_err()) }
    };
    assert!(refuse(json!({})).await.contains("schedule name is required"));
    let bad_char = refuse(json!({"name": "a/b", "instructions": "x"})).await;
    assert!(bad_char.contains("\"/\"") && bad_char.contains("middle dots (·)"), "{bad_char}");
    assert_eq!(refuse(json!({"name": "a"})).await, "schedule instructions are required");
    assert_eq!(
        refuse(json!({"name": "a", "instructions": "x"})).await,
        "one of `time` (recurring cron), `at` (one-shot datetime) or `everyMinutes` (fixed interval) is required"
    );
    assert_eq!(refuse(json!({"name": "a", "instructions": "x", "everyMinutes": 0})).await, "everyMinutes \"0\" is not a whole number of 1 or more");
    assert_eq!(refuse(json!({"name": "a", "instructions": "x", "time": "0 9 * * *", "firstAt": "2031-01-01"})).await, "`firstAt` belongs to `everyMinutes`");
    assert_eq!(
        refuse(json!({"name": "a", "instructions": "x", "time": "0 9 * * *", "at": "2031-01-01"})).await,
        "provide only one of `time` (recurring), `at` (one-shot) and `everyMinutes` (fixed interval)"
    );
    let refuse_cron = |time: &'static str| {
        let admin = e.admin.clone();
        async move {
            match admin.save_schedule(&json!({"name": "a", "instructions": "x", "time": time})).await.unwrap_err() {
                AdminError::Schedule(error) => error.to_string(),
                other => panic!("not a schedule error: {other:?}"),
            }
        }
    };
    assert_eq!(refuse_cron("0 9 *").await, "invalid cron expression \"0 9 *\": expected 5 or 6 fields");
    assert_eq!(refuse_cron("61 9 * * *").await, "invalid cron expression \"61 9 * * *\"");
    assert_eq!(
        refuse(json!({"name": "a", "instructions": "x", "time": "0 9 * * *", "timezone": "Mars/Base"})).await,
        "invalid schedule timezone \"Mars/Base\""
    );
    assert_eq!(
        refuse(json!({"name": "a", "instructions": "x", "time": "0 9 * * *", "days": "someday"})).await,
        "days \"someday\" is not a recognizable day selector"
    );
    assert_eq!(refuse(json!({"name": "a", "instructions": "x", "at": "soon"})).await, "at \"soon\" is not a valid datetime");
    assert_eq!(
        refuse(json!({"name": "a", "instructions": "x", "time": "0 9 * * *", "owner": "Bad Id"})).await,
        "schedule owner \"Bad Id\" is not a valid agent id"
    );
    assert!(refuse(json!({"name": "a", "instructions": "x", "time": "0 9 * * *", "executorAgentId": "ghost"})).await.contains("is not an available sub-agent"));
    *e.host.owner_problem.lock().unwrap() = Some(OwnerProblem::NoMixy);
    assert_eq!(refuse(recurring("a")).await, "Create the representative bot first.");
    assert!(e.schedules.list().await.unwrap().is_empty(), "nothing was stored");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn schedule_name_allows_middle_dot_and_names_invalid_character_and_rule() {
    let e = env().await;
    let saved = e.admin.save_schedule(&recurring("지원사업·정책자금")).await.unwrap();
    assert_eq!(saved["name"], "지원사업·정책자금");
    let bad = message(e.admin.save_schedule(&recurring("a/b")).await.unwrap_err());
    assert!(bad.contains("\"/\"") && bad.contains("1-64 letters") && bad.contains("·"), "{bad}");
    let leading = message(e.admin.save_schedule(&recurring("-bad")).await.unwrap_err());
    assert!(leading.contains("\"-\"") && leading.contains("starting with a letter or digit"), "{leading}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saving_over_a_name_needs_overwrite_and_a_redefinition_clears_runtime_state() {
    let e = env().await;
    e.admin.save_schedule(&recurring("a")).await.unwrap();
    e.schedules.mark_failure("a", chrono::Utc::now()).await.unwrap();
    let taken = e.admin.save_schedule(&recurring("a")).await.unwrap_err();
    assert_eq!(taken, AdminError::Schedule(ScheduleError::NameTaken { name: "a".into() }));
    let mut again = recurring("a");
    again["overwrite"] = json!(true);
    let saved = e.admin.save_schedule(&again).await.unwrap();
    assert_eq!(saved["consecutiveFailures"], 0);
    assert_eq!(e.schedules.get("a").await.unwrap().unwrap().last_failed_at, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rename_moves_the_row_keeps_history_and_rearms_only_when_timing_changed() {
    let e = env().await;
    e.admin.save_schedule(&recurring("a")).await.unwrap();
    let at = chrono::Utc::now();
    e.schedules.mark_success("a", at).await.unwrap();
    e.schedules.mark_fired("a", at).await.unwrap();

    let mut rename = recurring("a");
    rename["newName"] = json!("b");
    rename["overwrite"] = json!(true);
    let saved = e.admin.save_schedule(&rename).await.unwrap();
    assert_eq!(saved["name"], "b");
    assert!(e.schedules.get("a").await.unwrap().is_none());
    let moved = e.schedules.get("b").await.unwrap().unwrap();
    assert_eq!((moved.last_success_at, moved.last_fired_at), (Some(at), Some(at)), "same timing keeps the history");

    let mut retimed = json!({"name": "b", "newName": "c", "time": "30 10 * * *", "instructions": "Report.", "overwrite": true});
    let saved = e.admin.save_schedule(&retimed).await.unwrap();
    assert_eq!(saved["whenCron"], "30 10 * * *");
    let row = e.schedules.get("c").await.unwrap().unwrap();
    assert_eq!((row.last_fired_at, row.last_success_at), (None, Some(at)), "new timing re-arms, history stays");

    e.admin.save_schedule(&recurring("d")).await.unwrap();
    retimed["name"] = json!("c");
    retimed["newName"] = json!("d");
    assert_eq!(e.admin.save_schedule(&retimed).await.unwrap_err(), AdminError::Schedule(ScheduleError::NameTaken { name: "d".into() }));
    retimed["name"] = json!("zz");
    retimed["newName"] = json!("zzz");
    assert_eq!(message(e.admin.save_schedule(&retimed).await.unwrap_err()), "schedule \"zz\" does not exist");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rename_is_refused_while_a_run_holds_the_name_and_goes_through_the_scheduler_when_up() {
    let e = env().await;
    e.admin.save_schedule(&recurring("a")).await.unwrap();
    let rename = json!({"name": "a", "newName": "b", "time": "0 9 * * *", "instructions": "Report.", "overwrite": true});
    let held = e.routines.runs().begin(RoutineKind::Schedule, "a").unwrap();
    assert_eq!(e.admin.save_schedule(&rename).await.unwrap_err(), AdminError::Schedule(ScheduleError::RenameRunning { name: "a".into() }));
    drop(held);

    e.runtime.start_automation().await.unwrap();
    assert!(e.runtime.automation_running());
    e.services.log.lock().unwrap().clear();
    let saved = e.admin.save_schedule(&rename).await.unwrap();
    assert_eq!(saved["name"], "b");
    assert!(e.schedules.get("a").await.unwrap().is_none() && e.schedules.get("b").await.unwrap().is_some());
    assert!(e.services.log.lock().unwrap().contains(&"sync:true".to_string()), "the scheduler was reloaded from the renamed row");
    e.runtime.stop_owned_runtime("test").await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switching_and_deleting_schedules() {
    let e = env().await;
    e.admin.save_schedule(&recurring("a")).await.unwrap();
    assert_eq!(e.admin.set_schedule_enabled("a", false).await.unwrap(), json!({"name": "a", "enabled": false}));
    assert!(!e.schedules.get("a").await.unwrap().unwrap().enabled);
    assert_eq!(message(e.admin.set_schedule_enabled("zz", true).await.unwrap_err()), "schedule \"zz\" does not exist");
    assert_eq!(e.admin.delete_schedule("a").await.unwrap(), json!({"name": "a", "deleted": true}));
    assert_eq!(e.admin.delete_schedule("a").await.unwrap(), json!({"name": "a", "deleted": true}), "deleting a missing name is not an error");
    assert!(e.schedules.get("a").await.unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_webhook_save_mints_keeps_and_rotates_its_secret_and_never_lists_it() {
    let e = env().await;
    let entry = json!({"name": "gh", "instructions": "Summarise.", "parser": " GitHub "});
    let saved = e.admin.save_webhook(&entry).await.unwrap();
    let minted = saved["secret"].as_str().unwrap().to_string();
    assert_eq!(minted.len(), 48);
    assert!(minted.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!((saved["parser"].as_str(), saved["owner"].as_str(), saved["name"].as_str()), (Some("github"), Some("lead"), Some("gh")));

    let listed = e.admin.list_webhooks().await.unwrap();
    assert_eq!((listed[0]["secretSet"].clone(), listed[0].get("secret").is_none()), (json!(true), true));
    assert_eq!(listed[0]["hasLastPayload"], false);

    assert_eq!(message(e.admin.save_webhook(&entry).await.unwrap_err()), "webhook \"gh\" already exists");
    let mut overwrite = entry.clone();
    overwrite["overwrite"] = json!(true);
    assert_eq!(e.admin.save_webhook(&overwrite).await.unwrap()["secret"], minted.as_str(), "an empty secret keeps the stored one");
    overwrite["secret"] = json!(" fresh ");
    assert_eq!(e.admin.save_webhook(&overwrite).await.unwrap()["secret"], "fresh");
    assert_eq!(e.webhooks.read_secret("gh").await.unwrap().as_deref(), Some("fresh"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bad_webhook_save_is_refused_and_switching_and_deleting_work() {
    let e = env().await;
    let refuse = |entry: Value| {
        let admin = e.admin.clone();
        async move { message(admin.save_webhook(&entry).await.unwrap_err()) }
    };
    assert_eq!(refuse(json!({"name": "Bad Name", "instructions": "x"})).await, "webhook name must match /^[a-z0-9][a-z0-9-]{0,63}$/");
    assert_eq!(refuse(json!({"name": "gh", "instructions": "x", "parser": "slack"})).await, "parser must be github, generic, stripe, sentry, or telegram");
    assert_eq!(refuse(json!({"name": "gh"})).await, "webhook instructions are required");
    e.admin.save_webhook(&json!({"name": "gh", "instructions": "x", "enabled": false})).await.unwrap();
    assert!(!e.webhooks.load("gh").await.unwrap().unwrap().enabled);
    assert_eq!(e.admin.set_webhook_enabled("gh", true).await.unwrap(), json!({"name": "gh", "enabled": true}));
    assert_eq!(message(e.admin.set_webhook_enabled("zz", true).await.unwrap_err()), "webhook \"zz\" does not exist");
    assert_eq!(e.admin.delete_webhook("gh").await.unwrap(), json!({"name": "gh", "deleted": true}));
    assert!(e.webhooks.load("gh").await.unwrap().is_none());
}

fn probe_headers(sent: &Sent) -> Headers {
    sent.1.iter().cloned().collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_test_request_is_signed_the_way_the_receiver_verifies_it() {
    let e = env().await;
    *e.base.0.lock().unwrap() = Some("https://hooks.example/".into());
    e.admin.save_webhook(&json!({"name": "gh", "instructions": "x", "secret": "s3cret"})).await.unwrap();
    *e.probe.reply.lock().unwrap() = Some(Ok(ProbeResponse { status: 200, body: json!({"status": "verified"}).to_string() }));
    let result = e.admin.test_webhook("gh").await.unwrap();
    assert_eq!(result, json!({"name": "gh", "ok": true, "status": 200, "url": "https://hooks.example/webhook/gh"}));

    let sent = e.probe.sent.lock().unwrap()[0].clone();
    assert_eq!(sent.0, "https://hooks.example/webhook/gh");
    let headers = probe_headers(&sent);
    assert_eq!(headers["x-mixdog-webhook-test"], "1");
    assert_eq!(headers["x-github-event"], "ping");
    assert_eq!(headers["x-hub-signature-256"], format!("sha256={}", hmac_hex("s3cret", sent.2.as_bytes())));
    let body: Value = serde_json::from_str(&sent.2).unwrap();
    assert_eq!((body["mixdogWebhookTest"].clone(), body["webhook"].as_str()), (json!(true), Some("gh")));

    // The real receiver accepts exactly this request, answers `verified` and runs nothing.
    let dispatch = Arc::new(HomeWebhookDispatch::new(e.routines.clone(), e.webhooks.clone(), None, e.work.clone()));
    let service =
        WebhookService::new(e.webhooks.clone(), dispatch, WebhookConfig::default(), e.work.clone(), Arc::new(|| chrono::Utc::now().timestamp_millis()));
    let reply = service.handle_post("/webhook/gh", &headers, sent.2.as_bytes()).await;
    assert_eq!((reply.status, reply.body), (200, json!({"status": "verified", "test": true})));
    assert!(e.host.turns().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_parser_signs_in_its_own_format_and_failures_carry_a_code() {
    let e = env().await;
    *e.base.0.lock().unwrap() = Some("https://hooks.example".into());
    let ok = || Some(Ok(ProbeResponse { status: 200, body: json!({"status": "verified"}).to_string() }));
    let send = |name: &'static str, parser: &'static str| {
        let e = (&e.admin, &e.probe);
        async move {
            e.0.save_webhook(&json!({"name": name, "instructions": "x", "parser": parser, "secret": "k"})).await.unwrap();
            e.0.test_webhook(name).await.unwrap();
            e.1.sent.lock().unwrap().last().cloned().unwrap()
        }
    };
    *e.probe.reply.lock().unwrap() = ok();
    let sent = send("st", "stripe").await;
    let header = probe_headers(&sent)["stripe-signature"].clone();
    let (t, v1) = header.strip_prefix("t=").unwrap().split_once(",v1=").unwrap();
    assert_eq!(v1, hmac_hex("k", format!("{t}.{}", sent.2).as_bytes()));
    let sent = send("se", "sentry").await;
    assert_eq!(probe_headers(&sent)["sentry-hook-signature"], hmac_hex("k", sent.2.as_bytes()));
    let sent = send("ge", "generic").await;
    assert_eq!(probe_headers(&sent)["x-signature-256"], format!("sha256={}", hmac_hex("k", sent.2.as_bytes())));
    let sent = send("tg", "telegram").await;
    assert_eq!(probe_headers(&sent)["x-telegram-bot-api-secret-token"], "k");
}

async fn env_with_generic_hook() -> Env {
    let e = env().await;
    *e.base.0.lock().unwrap() = Some("https://hooks.example".into());
    e.admin.save_webhook(&json!({"name": "ge", "instructions": "x", "parser": "generic", "secret": "k"})).await.unwrap();
    e
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_test_request_carries_a_code_and_the_english_detail() {
    let e = env_with_generic_hook().await;
    *e.probe.reply.lock().unwrap() = Some(Ok(ProbeResponse { status: 403, body: json!({"error": "invalid signature"}).to_string() }));
    assert_eq!(
        e.admin.test_webhook("ge").await.unwrap(),
        json!({"name": "ge", "ok": false, "status": 403, "url": "https://hooks.example/webhook/ge", "code": "rejected", "error": "invalid signature"})
    );
    *e.probe.reply.lock().unwrap() = Some(Ok(ProbeResponse { status: 502, body: "<html>".into() }));
    assert_eq!(e.admin.test_webhook("ge").await.unwrap()["error"], "Unexpected response (HTTP 502)");
    *e.probe.reply.lock().unwrap() = Some(Err(ProbeError::TimedOut));
    let timed_out = e.admin.test_webhook("ge").await.unwrap();
    assert_eq!(
        (timed_out["code"].as_str(), timed_out["error"].as_str(), timed_out["status"].clone()),
        (Some("timeout"), Some("Request timed out after 15 seconds."), json!(0))
    );
    *e.probe.reply.lock().unwrap() = Some(Err(ProbeError::Network("connection refused".into())));
    let refused = e.admin.test_webhook("ge").await.unwrap();
    assert_eq!((refused["code"].as_str(), refused["error"].as_str()), (Some("network"), Some("connection refused")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_test_request_without_a_public_url_sends_nothing_and_an_unknown_endpoint_is_refused() {
    let e = env_with_generic_hook().await;
    let calls = e.probe.sent.lock().unwrap().len();
    *e.base.0.lock().unwrap() = None;
    let none = e.admin.test_webhook("ge").await.unwrap();
    assert_eq!((none["code"].as_str(), none["url"].as_str()), (Some("relay-unavailable"), Some("")));
    assert_eq!(e.probe.sent.lock().unwrap().len(), calls, "no request without a public URL");
    assert_eq!(message(e.admin.test_webhook("nope").await.unwrap_err()), "webhook \"nope\" does not exist");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_schedule_now_runs_in_the_owners_thread_and_stamps_the_outcome() {
    let e = env().await;
    e.schedules.upsert(&sched("a")).await.unwrap();
    let ran = e.admin.run_schedule_now(" a ").await.unwrap();
    assert_eq!(ran, json!({"name": "a", "ok": true, "sessionId": "sess_home_gh-bot", "result": "ok"}));
    assert!(e.schedules.get("a").await.unwrap().unwrap().last_success_at.is_some());

    e.host.settles.lock().unwrap().push_back(TurnSettle::Failed("provider down".into()));
    assert_eq!(message(e.admin.run_schedule_now("a").await.unwrap_err()), "provider down");
    assert_eq!(e.schedules.get("a").await.unwrap().unwrap().consecutive_failures, 1);
    // A person's run ignores the backoff the failure started.
    assert!(e.admin.run_schedule_now("a").await.is_ok());

    let held = e.routines.runs().begin(RoutineKind::Schedule, "a").unwrap();
    assert_eq!(message(e.admin.run_schedule_now("a").await.unwrap_err()), "\"a\" is still running; this run was skipped");
    assert!(e.schedules.get("a").await.unwrap().unwrap().last_skipped_at.is_some());
    drop(held);

    *e.host.owner_problem.lock().unwrap() = Some(OwnerProblem::OwnerDeleted);
    assert_eq!(message(e.admin.run_schedule_now("a").await.unwrap_err()), format!("\"a\" is paused: {}", OwnerProblem::OwnerDeleted.message()));
    assert_eq!(message(e.admin.run_schedule_now("zz").await.unwrap_err()), "schedule \"zz\" does not exist");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_webhook_now_replays_the_latest_payload_behind_the_fence() {
    let e = env().await;
    assert_eq!(message(e.admin.run_webhook_now("gh").await.unwrap_err()), "webhook \"gh\" does not exist");
    e.admin.save_webhook(&json!({"name": "gh", "instructions": "Summarise.", "owner": "gh-bot"})).await.unwrap();
    assert_eq!(message(e.admin.run_webhook_now("gh").await.unwrap_err()), "webhook \"gh\" has not received a payload yet");
    e.webhooks.record_event("gh", json!({"body": {"action": "opened"}, "headers": {"x-github-event": "issues"}}), chrono::Utc::now()).await.unwrap();
    let ran = e.admin.run_webhook_now("gh").await.unwrap();
    assert_eq!(ran, json!({"name": "gh", "ok": true, "sessionId": "sess_home_gh-bot", "result": "ok"}));
    let turn = &e.host.turns()[0];
    assert_eq!((turn.skill_selection.as_str(), turn.trigger.event.as_deref()), ("Summarise.", Some("issues · opened")));
    let text = turn.content.as_str().unwrap();
    assert!(text.contains("x-github-event: issues") && text.contains("\"action\": \"opened\""));
    assert!(e.webhooks.load("gh").await.unwrap().unwrap().last_success_at.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_bridge_tools_start_and_stop_the_runtime_and_count_as_running_work() {
    let e = env().await;
    e.schedules.upsert(&sched("a")).await.unwrap();
    let done = Schedule { status: ScheduleStatus::Done, ..sched("finished") };
    e.schedules.upsert(&done).await.unwrap();
    e.schedules.mark_done("finished").await.unwrap();
    let tools = ToolDispatch::new(e.runtime.clone(), e.work.clone(), Box::new(|| false));

    assert!(e.work.is_idle());
    let on = tools.handle_tool_call(ACTIVATE_TOOL, &json!({"active": true})).await;
    assert_eq!(on["content"][0]["text"], "channel bridge activated");
    assert!(e.runtime.status().running && !e.work.is_idle());
    assert!(e.agent.inits.load(Ordering::SeqCst) >= 1, "providers are registered before the first fire");
    assert_eq!(e.services.log.lock().unwrap().clone(), vec!["sync:false".to_string()]);
    assert_eq!(e.runtime.scheduler().status().iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["a"], "a finished one-shot is never armed");

    let off = tools.handle_tool_call(ACTIVATE_TOOL, &json!({"active": false})).await;
    assert_eq!(off["content"][0]["text"], "channel bridge deactivated");
    assert!(!e.runtime.status().running && e.work.is_idle());
    assert!(e.services.log.lock().unwrap().contains(&"stop".to_string()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_webhook_settings_patch_is_normalized_and_stored() {
    let e = env().await;
    let patched = e.admin.set_webhook_config(&json!({"enabled": false, "port": "4000", "domain": " d.example "})).await.unwrap();
    assert_eq!(patched, json!({"webhook": {"enabled": false, "port": 4000, "domain": "d.example"}}));
    assert_eq!(*e.settings.webhook.lock().unwrap(), WebhookSettings { enabled: Some(false), port: json!(4000), domain: Some("d.example".into()) });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_setup_view_shows_the_webhook_settings_and_the_public_url() {
    let e = env().await;
    *e.base.0.lock().unwrap() = Some("https://hooks.example".into());
    *e.settings.webhook.lock().unwrap() = WebhookSettings { enabled: Some(false), port: json!(4000), domain: Some("d.example".into()) };
    let setup = e.admin.get_channel_setup().await.unwrap();
    assert_eq!(setup["webhook"], json!({"enabled": false, "port": 4000, "domain": "d.example", "publicUrl": "https://hooks.example"}));
    assert_eq!((setup["schedules"].clone(), setup["webhooks"].clone()), (json!([]), json!([])));
    assert_eq!(e.admin.get_channel_settings(&json!({"includeStatus": false})), json!({}));
    assert_eq!(e.admin.get_channel_settings(&Value::Null)["status"]["mode"], "core");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automation_is_present_while_something_enabled_exists() {
    let e = env().await;
    assert!(!e.admin.has_active_automation().await);
    e.admin.save_webhook(&json!({"name": "gh", "instructions": "x", "enabled": false})).await.unwrap();
    assert!(!e.admin.has_active_automation().await);
    e.admin.set_webhook_enabled("gh", true).await.unwrap();
    assert!(e.admin.has_active_automation().await);
}

/// A finished one-shot keeps its switch on and is never armed again, so the worker's start decision does not count it, as
/// the worker's arming does not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_one_shot_is_not_active_automation() {
    let e = env().await;
    e.schedules.upsert(&sched("once")).await.unwrap();
    assert!(e.admin.active_automation().await.unwrap(), "a schedule still to run is active");
    e.schedules.mark_done("once").await.unwrap();
    assert!(e.schedules.get("once").await.unwrap().unwrap().enabled, "finishing leaves the switch on");
    assert!(!e.admin.active_automation().await.unwrap());
}

/// All or nothing (routines-db.mjs: one statement): a purge that fails partway leaves every
/// routine of the bot, its webhook's delivery log included; names come back sorted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_purge_that_fails_partway_deletes_nothing() {
    use crate::webhooks::records::{DELIVERY_PREFIX, ENDPOINT_PREFIX};
    let e = env().await;
    for name in ["zeta", "alpha"] {
        e.schedules.upsert(&sched(name)).await.unwrap();
    }
    e.webhooks.upsert(&EndpointRecord { name: "hook".into(), owner_agent_id: "gh-bot".into(), ..Default::default() }).await.unwrap();
    let delivery = format!("{DELIVERY_PREFIX}hook:d1");
    let bad = format!("{ENDPOINT_PREFIX}broken");
    let (put_delivery, put_bad) = (delivery.clone(), bad.clone());
    e.state
        .write(move |tx| {
            tx.put_meta(&put_delivery, "{}")?;
            tx.put_meta(&put_bad, "not json")
        })
        .await
        .unwrap();
    assert!(e.admin.delete_owned_routines("gh-bot").await.is_err(), "an unreadable row fails the purge");
    assert_eq!(e.schedules.list().await.unwrap().len(), 2, "the schedules read before the failure are kept");
    assert!(e.webhooks.load("hook").await.unwrap().is_some());
    assert!(e.state.meta(&delivery).await.unwrap().is_some(), "the delivery log is kept");
    let restore = bad.clone();
    e.state.write(move |tx| tx.delete_meta(&restore)).await.unwrap();
    assert_eq!(
        e.owned.delete_owned_by("gh-bot").await.unwrap(),
        super::routines_db::Removed { schedules: vec!["alpha".into(), "zeta".into()], webhooks: vec!["hook".into()] }
    );
    assert!(e.state.meta(&delivery).await.unwrap().is_none(), "the delivery log goes with its endpoint");
}

fn request(method: &'static str, params: Value, op: Option<&str>) -> CoreRequest {
    CoreRequest { method: Method(method), params, op: op.map(OpId::from), ctx: CallContext::internal("test") }
}

pub(super) fn service(e: &Env) -> ChannelService {
    let tools = ToolDispatch::new(e.runtime.clone(), e.work.clone(), Box::new(|| false));
    let calls = CallDispatch::new(Arc::new(BridgeCalls::new(tools)), e.work.clone());
    calls.hear_bridge(&e.runtime);
    let files = StoredFiles::new(BlobStore::new(e._dir.path()), &tokens());
    ChannelService::new(e.admin.clone(), calls, files)
}

pub(super) async fn ask(service: &ChannelService, method: &'static str, params: Value) -> Result<Value, CoreError> {
    match service.call(request(method, params, Some("op-1"))).await? {
        Reply::Value(value) => Ok(value),
        Reply::Subscribe(_) => panic!("channel methods never subscribe"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_service_answers_admin_methods_and_maps_refusals_to_domain_errors() {
    let e = env().await;
    let svc = service(&e);
    let status = ask(&svc, "channel/getChannelWorkerStatus", json!({})).await.unwrap();
    assert_eq!((status["mode"].as_str(), status["running"].clone()), (Some("core"), json!(false)));

    let saved = ask(&svc, "channel/saveSchedule", json!({"entry": recurring("a"), "opId": "o1"})).await.unwrap();
    assert_eq!(saved["name"], "a");
    let taken = ask(&svc, "channel/saveSchedule", json!({"entry": recurring("a")})).await.unwrap_err();
    let CoreError::DomainError { domain, code, message, detail } = taken else { panic!("a coded error") };
    assert_eq!((&*domain, code.as_deref()), ("channel", Some("SCHEDULE_NAME_TAKEN")));
    assert!(message.is_some_and(|m| !m.is_empty()), "Node's message travels with the typed detail");
    assert_eq!(detail.as_deref(), Some(&DomainErrorDetail::ScheduleNameTaken { name: "a".into() }));

    let bad_cron = ask(&svc, "channel/saveSchedule", json!({"entry": {"name": "b", "instructions": "x", "time": "61 9 * * *"}})).await.unwrap_err();
    let CoreError::DomainError { domain, code, message, detail } = bad_cron else { panic!("a coded cron error") };
    assert_eq!((&*domain, code.as_deref()), ("channel", Some("SCHEDULE_CRON_INVALID")));
    assert_eq!(message.as_deref(), Some("invalid cron expression \"61 9 * * *\""));
    assert_eq!(detail.as_deref(), Some(&DomainErrorDetail::ScheduleCronInvalid { expression: "61 9 * * *".into(), reason: None }));

    let bad_fields = ask(&svc, "channel/saveSchedule", json!({"entry": {"name": "b", "instructions": "x", "time": "0 9 *"}})).await.unwrap_err();
    let CoreError::DomainError { domain, code, message, detail } = bad_fields else { panic!("a coded cron field-count error") };
    assert_eq!((&*domain, code.as_deref()), ("channel", Some("SCHEDULE_CRON_INVALID")));
    assert_eq!(message.as_deref(), Some("invalid cron expression \"0 9 *\": expected 5 or 6 fields"));
    assert_eq!(
        detail.as_deref(),
        Some(&DomainErrorDetail::ScheduleCronInvalid { expression: "0 9 *".into(), reason: Some(ScheduleCronInvalidReason::FieldCount) })
    );

    let refused = ask(&svc, "channel/saveSchedule", json!({"entry": {"name": "b"}})).await.unwrap_err();
    assert_eq!(
        refused,
        CoreError::DomainError {
            domain: "channel".into(),
            code: Some("CHANNEL_FAILED".into()),
            message: Some("schedule instructions are required".into()),
            detail: None,
        }
    );
    assert_eq!(ask(&svc, "channel/setScheduleEnabled", json!({"name": "a", "enabled": false})).await.unwrap(), json!({"name": "a", "enabled": false}));
    assert_eq!(ask(&svc, "channel/deleteSchedule", json!({"name": "a"})).await.unwrap(), json!({"name": "a", "deleted": true}));
    let patched = ask(&svc, "channel/setWebhookConfig", json!({"patch": {"port": 4100}})).await.unwrap();
    assert_eq!(patched["webhook"]["port"], 4100);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_service_rejects_malformed_params_and_unknown_methods() {
    let e = env().await;
    let svc = service(&e);
    let invalid = |path: &str, expected: &str| CoreError::InvalidParams { path: path.into(), expected: expected.into() };
    assert_eq!(ask(&svc, "channel/deleteSchedule", json!({})).await.unwrap_err(), invalid("name", "string"));
    assert_eq!(ask(&svc, "channel/setWebhookEnabled", json!({"name": "gh", "enabled": "yes"})).await.unwrap_err(), invalid("enabled", "boolean"));
    assert_eq!(ask(&svc, "channel/saveWebhook", json!({"entry": "x"})).await.unwrap_err(), invalid("entry", "object"));
    assert_eq!(ask(&svc, "channel/call", json!({"name": "reload_config", "args": 5})).await.unwrap_err(), invalid("args", "object"));
    assert_eq!(ask(&svc, "channel/nope", json!({})).await.unwrap_err(), invalid("method", "channel/*"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bridge_call_runs_once_per_op_and_a_reused_op_with_another_payload_conflicts() {
    let e = env().await;
    let svc = service(&e);
    let first = ask(&svc, "channel/call", json!({"name": "reload_config", "args": {}})).await.unwrap();
    let retried = ask(&svc, "channel/call", json!({"name": "reload_config", "args": {}})).await.unwrap();
    assert_eq!(first, retried);
    assert_eq!(first["content"][0]["text"], "config reloaded — schedules, webhooks, events re-registered");
    let conflict = ask(&svc, "channel/call", json!({"name": "reload_config", "args": {"x": 1}})).await.unwrap_err();
    assert_eq!(
        conflict,
        CoreError::DomainError {
            domain: "channel".into(),
            code: Some("ECALLIDCONFLICT".into()),
            message: Some("callId 'op-1' was reused with a different payload".into()),
            detail: None
        }
    );
    // A tool the core does not host answers as the worker's dispatch does for any unknown name.
    let reply = svc.call(request("channel/call", json!({"name": "reply", "args": {}}), Some("op-2"))).await.unwrap();
    let Reply::Value(unknown) = reply else { panic!("not a value") };
    assert_eq!(unknown, json!({"content": [{"type": "text", "text": "unknown tool: reply"}], "isError": true}));
}

/// Node's boot check (`scheduleAutomationAutostart`, `channel-start.test.mjs` / `prewarm.channels.test.mjs`):
/// enabled automation starts the runtime on its own, nothing enabled starts nothing, and
/// `MIXDOG_DISABLE_CHANNEL_START` or a close in progress starts nothing either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_boot_check_starts_the_runtime_for_enabled_automation_without_an_admin_call() {
    let e = env().await;
    e.admin.schedule_automation_start();
    e.runtime.scheduled_start_settled().await;
    assert!(!e.runtime.automation_running(), "nothing is enabled");

    e.schedules.upsert(&Schedule { enabled: false, ..sched("off") }).await.unwrap();
    e.admin.schedule_automation_start();
    e.runtime.scheduled_start_settled().await;
    assert!(!e.runtime.automation_running(), "a disabled schedule is not automation");

    e.schedules.upsert(&sched("on")).await.unwrap();
    e.admin.schedule_automation_start();
    e.runtime.scheduled_start_settled().await;
    assert!(e.runtime.automation_running());
    assert_eq!(e.services.log.lock().unwrap().clone(), vec!["sync:false".to_string()]);
    assert_eq!(e.runtime.scheduler().status().iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["on"]);
    e.runtime.stop_owned_runtime("test").await.unwrap();

    let closed = env().await;
    closed.schedules.upsert(&sched("on")).await.unwrap();
    closed.closing.cancel();
    closed.admin.schedule_automation_start();
    closed.runtime.scheduled_start_settled().await;
    assert!(!closed.runtime.automation_running(), "a close in progress starts nothing");

    let hook = env().await;
    hook.webhooks.upsert(&EndpointRecord { name: "hook".into(), owner_agent_id: "lead".into(), enabled: true, ..Default::default() }).await.unwrap();
    hook.admin.schedule_automation_start();
    hook.runtime.scheduled_start_settled().await;
    assert!(hook.runtime.automation_running(), "an enabled webhook starts it too");
    hook.runtime.stop_owned_runtime("test").await.unwrap();

    let disabled = env_with(true, Arc::new(SystemClock)).await;
    disabled.schedules.upsert(&sched("on")).await.unwrap();
    disabled.admin.schedule_automation_start();
    disabled.runtime.scheduled_start_settled().await;
    assert!(!disabled.runtime.automation_running(), "MIXDOG_DISABLE_CHANNEL_START");
    disabled.admin.save_schedule(&recurring("saved")).await.unwrap();
    disabled.runtime.scheduled_start_settled().await;
    assert!(!disabled.runtime.automation_running(), "a save does not start it either");
}

/// `ensureAutomationRuntime` → `scheduleChannelStart(0)`: the enabling call returns before the
/// start, which then runs on its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enabling_a_webhook_returns_before_the_start_and_the_start_follows() {
    let e = env().await;
    e.admin.save_webhook(&json!({"name": "gh", "instructions": "x", "enabled": false})).await.unwrap();
    e.runtime.scheduled_start_settled().await;
    assert!(!e.runtime.automation_running(), "a disabled webhook starts nothing");
    let init = Arc::new(tokio::sync::Semaphore::new(0));
    *e.agent.init_gate.lock().unwrap() = Some(init.clone());
    e.admin.set_webhook_enabled("gh", true).await.unwrap();
    assert!(!e.runtime.automation_running(), "the call returned while the start waits in the provider init");
    init.add_permits(1);
    e.runtime.scheduled_start_settled().await;
    assert!(e.runtime.automation_running());
    e.runtime.stop_owned_runtime("test").await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_schedule_says_its_next_run_before_the_scheduler_has_armed_it() {
    let e = env().await;
    let init = Arc::new(tokio::sync::Semaphore::new(0));
    *e.agent.init_gate.lock().unwrap() = Some(init.clone());
    let next_at = |row: &Value, clock: &str| {
        let next = row["nextFireAt"].as_str().unwrap_or_else(|| panic!("no next run: {row}")).to_owned();
        let ahead = next.parse::<chrono::DateTime<chrono::Utc>>().unwrap() - chrono::Utc::now();
        assert!(next.ends_with(clock) && ahead > chrono::Duration::zero() && ahead <= chrono::Duration::days(1), "{next}");
    };

    let cron = e.admin.save_schedule(&recurring("cron")).await.unwrap();
    next_at(&cron, "T09:00:00.000Z");
    let once = e.admin.save_schedule(&json!({"name": "once", "at": "2031-05-06T07:08:09Z", "instructions": "x"})).await.unwrap();
    assert_eq!(once["nextFireAt"], "2031-05-06T07:08:09.000Z");
    next_at(&e.admin.list_schedules().await.unwrap()[0], "T09:00:00.000Z");

    let retimed = json!({"name": "cron", "time": "30 10 * * *", "instructions": "x", "overwrite": true});
    next_at(&e.admin.save_schedule(&retimed).await.unwrap(), "T10:30:00.000Z");

    // Paused past its stored slot, then resumed: the passed slot is not its next run.
    e.admin.set_schedule_enabled("cron", false).await.unwrap();
    e.schedules.set_next_fire("cron", Some("2025-01-02T10:30:00Z".parse().unwrap())).await.unwrap();
    e.admin.set_schedule_enabled("cron", true).await.unwrap();
    next_at(&e.admin.list_schedules().await.unwrap()[0], "T10:30:00.000Z");

    assert!(!e.runtime.automation_running(), "the scheduler has armed nothing");
    init.add_permits(1);
    e.runtime.scheduled_start_settled().await;
    e.runtime.stop_owned_runtime("test").await.unwrap();
}
/// What the daemon wires around the webhook server: a loopback listener (ephemeral port) that
/// starts the relay tunnel once it is bound.
struct LoopbackServer {
    service: Arc<WebhookService>,
    tunnels: Arc<dyn TunnelStarter>,
    server: tokio::sync::Mutex<Option<WebhookServer>>,
}

impl LoopbackServer {
    fn new(service: Arc<WebhookService>, tunnels: Arc<dyn TunnelStarter>) -> Self {
        Self { service, tunnels, server: tokio::sync::Mutex::new(None) }
    }

    async fn listening(&self) -> bool {
        self.server.lock().await.is_some()
    }
}

#[async_trait]
impl WebhookListener for LoopbackServer {
    async fn start(&self, _: &WebhookSettings) -> Result<(), String> {
        let mut server = WebhookServer::new(self.service.clone(), self.tunnels.clone(), 0);
        server.start().await?;
        let replaced = self.server.lock().await.replace(server);
        if let Some(mut old) = replaced {
            old.stop().await;
        }
        Ok(())
    }
    async fn stop(&self) -> Result<(), String> {
        let server = self.server.lock().await.take();
        if let Some(mut server) = server {
            server.stop().await;
        }
        Ok(())
    }
}

/// `readHookPublicBase()`: the base of the identity file, `None` until a tunnel wrote one.
struct IdentityFileBase {
    data_dir: std::path::PathBuf,
    relay: String,
}

#[async_trait]
impl PublicBase for IdentityFileBase {
    async fn hook_public_base(&self) -> Result<Option<String>, String> {
        let Ok(bytes) = tokio::fs::read(self.data_dir.join("relay-hook-device.json")).await else { return Ok(None) };
        let identity: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        hook_public_base(&self.relay, identity["deviceId"].as_str().unwrap_or_default()).map(Some)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saving_a_webhook_leaves_the_hook_identity_and_the_setup_shows_the_public_url() {
    let e = env().await;
    let data = tempfile::tempdir().unwrap();
    let relay = "ws://127.0.0.1:9";
    let service = Arc::new(WebhookService::new(
        e.webhooks.clone(),
        Arc::new(HomeWebhookDispatch::new(e.routines.clone(), e.webhooks.clone(), None, e.work.clone())),
        WebhookConfig::default(),
        e.work.clone(),
        Arc::new(|| 0),
    ));
    let tunnels = Arc::new(RelayTunnelStarter::new(tokens().durability_io, data.path().to_path_buf(), Some(relay.into())));
    let listener = Arc::new(LoopbackServer::new(service.clone(), tunnels));
    let automation = Arc::new(WebhookAutomation::new(e.settings.clone(), service, listener));
    let scheduler =
        Scheduler::new(e.schedules.clone(), Arc::new(HomeScheduleRunner::new(e.routines.clone())), Arc::new(SystemClock), e.work.clone(), Tz::UTC, Vec::new());
    let runtime = ChannelRuntime::new(scheduler, e.schedules.clone(), automation, e.agent.clone());
    let admin = ChannelAdmin::new(AdminDeps {
        schedules: e.schedules.clone(),
        webhooks: e.webhooks.clone(),
        owned: e.owned.clone(),
        routines: e.routines.clone(),
        runtime: runtime.clone(),
        settings: e.settings.clone(),
        base: Arc::new(IdentityFileBase { data_dir: data.path().to_path_buf(), relay: relay.into() }),
        probe: e.probe.clone(),
        clock: Arc::new(SystemClock),
        interactive: mixdog_rt::testing::tokens().interactive_io,
        local_tz: Tz::UTC,
        channel_start_disabled: false,
        close_requested: CancellationToken::new(),
        routines_changed: Arc::new(|| {}),
    });

    assert_eq!(admin.get_channel_setup().await.unwrap()["webhook"]["publicUrl"], Value::Null, "a read creates no identity");
    let init = Arc::new(tokio::sync::Semaphore::new(0));
    *e.agent.init_gate.lock().unwrap() = Some(init.clone());
    admin.save_webhook(&json!({"name": "gh", "instructions": "x"})).await.unwrap();
    assert!(!data.path().join("relay-hook-device.json").exists(), "the save created no identity before it replied");
    init.add_permits(1);
    runtime.scheduled_start_settled().await;
    let stored: Value = serde_json::from_slice(&tokio::fs::read(data.path().join("relay-hook-device.json")).await.unwrap()).unwrap();
    let id = stored["deviceId"].as_str().unwrap();
    assert_eq!(admin.get_channel_setup().await.unwrap()["webhook"]["publicUrl"], format!("http://127.0.0.1:9/hook/{id}"));
    runtime.stop_owned_runtime("test").await.unwrap();
}

/// The receiver's automatic rule: with nothing stored it listens while an endpoint that is not switched off is
/// registered and stops when the last one goes; a stored value wins either way. Real receiver and table, no relay.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_receiver_follows_what_is_registered_unless_the_settings_say_otherwise() {
    let e = env().await;
    let data = tempfile::tempdir().unwrap();
    let service = Arc::new(WebhookService::new(
        e.webhooks.clone(),
        Arc::new(HomeWebhookDispatch::new(e.routines.clone(), e.webhooks.clone(), None, e.work.clone())),
        WebhookConfig::default(),
        e.work.clone(),
        Arc::new(|| 0),
    ));
    let tunnels = Arc::new(RelayTunnelStarter::new(tokens().durability_io, data.path().to_path_buf(), Some("off".into())));
    let listener = Arc::new(LoopbackServer::new(service.clone(), tunnels));
    let automation = WebhookAutomation::new(e.settings.clone(), service, listener.clone());
    *e.settings.webhook.lock().unwrap() = WebhookSettings::default();

    automation.sync(false).await.unwrap();
    assert!(!listener.listening().await, "nothing registered: no port is open");
    e.webhooks.upsert(&EndpointRecord { name: "gh".into(), instructions: "x".into(), ..Default::default() }).await.unwrap();
    automation.sync(true).await.unwrap();
    assert!(listener.listening().await, "the first registered endpoint turns the receiver on");
    e.webhooks.set_enabled("gh", false).await.unwrap();
    automation.sync(true).await.unwrap();
    assert!(!listener.listening().await, "the last one switched off turns it off again");

    e.webhooks.set_enabled("gh", true).await.unwrap();
    e.settings.webhook.lock().unwrap().enabled = Some(false);
    automation.sync(true).await.unwrap();
    assert!(!listener.listening().await, "a stored false wins over a registered endpoint");
    e.webhooks.set_enabled("gh", false).await.unwrap();
    e.settings.webhook.lock().unwrap().enabled = Some(true);
    automation.sync(true).await.unwrap();
    assert!(listener.listening().await, "a stored true wins over nothing being registered");
    automation.stop().await;
}

/// Waits for a signal a test double gives; the bound only turns a missing signal into a failure.
async fn signal(notify: &tokio::sync::Notify, what: &str) {
    mixdog_rt::time::timeout(Duration::from_secs(15), notify.notified()).await.unwrap_or_else(|_| panic!("never signalled: {what}"));
}
/// `config-reload.mjs`: a reload is gated only until its load completed. A second edit arriving while the first
/// reload's service sync is still running re-arms the scheduler with its rows at once and syncs, not after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_edit_during_a_reloads_service_sync_applies_without_waiting_for_it() {
    let e = env().await;
    e.runtime.start_automation().await.unwrap();
    let held = Arc::new(tokio::sync::Semaphore::new(0));
    *e.services.sync_gate.lock().unwrap() = Some(held.clone());
    e.schedules.upsert(&sched("first")).await.unwrap();
    // The start's sync left its notification stored: take it.
    let _ = tokio::time::timeout(Duration::ZERO, e.services.entered.notified()).await;
    let entered = e.services.entered.notified();
    let first = tokio::spawn({
        let runtime = e.runtime.clone();
        async move { runtime.reload_runtime().await }
    });
    signal_from(entered, "the first reload syncs").await;
    e.schedules.upsert(&sched("second")).await.unwrap();
    let entered = e.services.entered.notified();
    let second = tokio::spawn({
        let runtime = e.runtime.clone();
        async move { runtime.reload_runtime().await }
    });
    signal_from(entered, "the second edit's reload syncs while the first sync is still running").await;
    let mut armed: Vec<String> = e.runtime.scheduler().status().into_iter().map(|r| r.name).collect();
    armed.sort();
    assert_eq!(armed, ["first", "second"], "the second edit's rows are armed while the first sync runs");
    assert!(!first.is_finished(), "the first reload is still in its service sync");
    held.add_permits(2);
    first.await.unwrap().unwrap();
    second.await.unwrap().unwrap();
    e.runtime.stop_owned_runtime("test").await.unwrap();
}
/// Waits for a notification registered before the action that gives it.
async fn signal_from(notified: tokio::sync::futures::Notified<'_>, what: &str) {
    tokio::time::timeout(Duration::from_secs(15), notified).await.unwrap_or_else(|_| panic!("never signalled: {what}"));
}
/// `onChannelStartTimer` asks `hasActiveAutomation` when the deferred callback runs, not when
/// the save scheduled it: a row disabled in between starts nothing. Reverting to an answer
/// taken at save time (or no question) starts the service here.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_active_automation_check_runs_when_the_deferred_start_runs() {
    let e = env().await;
    // The probe lists schedules first and waits on the owner check of this disabled row; the
    // webhooks it lists afterwards are read once it is released.
    e.schedules.upsert(&Schedule { enabled: false, ..sched("off") }).await.unwrap();
    let listing = Arc::new(tokio::sync::Semaphore::new(0));
    *e.host.listing_gate.lock().unwrap() = Some(listing.clone());
    e.admin.save_webhook(&json!({"name": "gh", "instructions": "x"})).await.unwrap();
    signal(&e.host.listing_entered, "the active check is inside the listing").await;
    e.admin.set_webhook_enabled("gh", false).await.unwrap();
    listing.add_permits(8);
    e.runtime.scheduled_start_settled().await;
    assert!(!e.runtime.automation_running(), "nothing was enabled when the deferred start asked");
    assert!(!e.services.log.lock().unwrap().contains(&"sync:false".to_string()));
    assert_eq!(e.agent.inits.load(Ordering::SeqCst), 0, "no provider init for a start that is not made");
}
/// A shutdown while the deferred start waits on `hasActiveAutomation` (a stuck read) ends it and
/// waits for it: the start is neither left running nor made after the teardown.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shutdown_ends_a_deferred_start_waiting_on_the_active_automation_check() {
    let e = env().await;
    e.schedules.upsert(&sched("on")).await.unwrap();
    *e.host.listing_gate.lock().unwrap() = Some(Arc::new(tokio::sync::Semaphore::new(0)));
    e.admin.schedule_automation_start();
    signal(&e.host.listing_entered, "the active check is inside the listing").await;
    mixdog_rt::time::timeout(Duration::from_secs(10), e.runtime.shutdown_scheduled_start()).await.expect("the shutdown joins the stuck start");
    assert!(!e.runtime.automation_running());
    assert!(e.services.log.lock().unwrap().is_empty());
    assert_eq!(e.agent.inits.load(Ordering::SeqCst), 0);
    e.admin.schedule_automation_start();
    e.runtime.scheduled_start_settled().await;
    assert_eq!(e.agent.inits.load(Ordering::SeqCst), 0, "nothing is scheduled after the shutdown");
}
/// The same for a start stuck in the provider init, which `stop_owned_runtime` alone would leave
/// (nothing is running yet, so it returns early): the shutdown cancels and joins it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shutdown_ends_a_deferred_start_stuck_in_the_provider_init() {
    let e = env().await;
    e.schedules.upsert(&sched("on")).await.unwrap();
    *e.agent.init_gate.lock().unwrap() = Some(Arc::new(tokio::sync::Semaphore::new(0)));
    e.admin.schedule_automation_start();
    signal(&e.agent.entered, "the start is inside the provider init").await;
    mixdog_rt::time::timeout(Duration::from_secs(10), e.runtime.shutdown_scheduled_start()).await.expect("the shutdown joins the stuck start");
    e.runtime.stop_owned_runtime("test").await.unwrap();
    assert!(!e.runtime.automation_running());
    assert!(e.services.log.lock().unwrap().is_empty(), "nothing synced after the shutdown");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_busy_runtime_parks_the_saved_schedules_start_until_it_is_woken_idle() {
    let e = env().await;
    let busy = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let asked = Arc::new(tokio::sync::Notify::new());
    e.admin.bind_busy({
        let (busy, asked) = (busy.clone(), asked.clone());
        Arc::new(move || {
            asked.notify_one();
            busy.load(Ordering::SeqCst).then_some("turn-active")
        })
    });
    e.admin.save_schedule(&recurring("a")).await.unwrap();
    signal(&asked, "the start asks whether a turn runs").await;
    assert_eq!(e.agent.inits.load(Ordering::SeqCst), 0, "parked while a turn runs");
    e.admin.wake_deferred_start();
    signal(&asked, "the woken start asks again").await;
    assert_eq!(e.agent.inits.load(Ordering::SeqCst), 0, "a wake while still busy parks it again");
    busy.store(false, Ordering::SeqCst);
    e.admin.wake_deferred_start();
    e.runtime.scheduled_start_settled().await;
    assert_eq!(e.agent.inits.load(Ordering::SeqCst), 1, "started once idle");
    assert!(e.runtime.automation_running());
    e.runtime.stop_owned_runtime("test").await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_in_flight_in_the_session_runtime_parks_the_saved_schedules_start() {
    let live = crate::task_reports::runtime_state::RuntimeLiveness::new();
    let real = env().await;
    let real_asked = Arc::new(tokio::sync::Notify::new());
    real.admin.bind_busy({
        let (live, asked) = (live.clone(), real_asked.clone());
        Arc::new(move || {
            asked.notify_one();
            (!live.in_flight_session_activity().working.is_empty()).then_some("turn-active")
        })
    });
    let turn = live.dispatched("lead-session");
    real.admin.save_schedule(&recurring("a")).await.unwrap();
    signal(&real_asked, "the start asks whether a turn runs").await;
    assert_eq!(real.agent.inits.load(Ordering::SeqCst), 0, "a running turn parks the save's start");
    drop(turn);
    real.admin.wake_deferred_start();
    real.runtime.scheduled_start_settled().await;
    assert_eq!(real.agent.inits.load(Ordering::SeqCst), 1, "the turn ended: the start ran");
    real.runtime.stop_owned_runtime("test").await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_boot_autostart_ignores_the_busy_state() {
    let autostart = env().await;
    autostart.admin.bind_busy(Arc::new(|| Some("session-create")));
    autostart.schedules.upsert(&sched("a")).await.unwrap();
    autostart.admin.schedule_automation_autostart();
    autostart.runtime.scheduled_start_settled().await;
    assert_eq!(autostart.agent.inits.load(Ordering::SeqCst), 1, "the boot autostart ignores the busy state");
    autostart.runtime.stop_owned_runtime("test").await.unwrap();
}
/// `automation-start.mjs:30-42`: the runtime counts as running as soon as the webhook sync is launched
/// (Node's `syncWebhookAndEventRuntime()` is synchronous), not when the listener has bound.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_runtime_is_running_as_soon_as_the_sync_is_launched() {
    let e = env().await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *e.services.sync_gate.lock().unwrap() = Some(gate.clone());
    let runtime = e.runtime.clone();
    let start = tokio::spawn(async move { runtime.start_automation().await });
    signal(&e.services.entered, "the sync is entered").await;
    assert!(e.runtime.automation_running() && e.runtime.status().running, "running while the sync is pending");
    assert!(!start.is_finished());
    gate.add_permits(1);
    start.await.unwrap().unwrap();
    e.runtime.stop_owned_runtime("test").await.unwrap();
}

/// The event rules as the pipeline holds them: a stored change reaches it only through `reload_events`.
struct RuleSettings {
    stored_rule_enabled: std::sync::atomic::AtomicBool,
    pipeline_rule_enabled: std::sync::atomic::AtomicBool,
}

#[async_trait]
impl ChannelSettings for RuleSettings {
    async fn webhook(&self) -> Result<WebhookSettings, String> {
        Ok(WebhookSettings { enabled: Some(false), ..WebhookSettings::default() })
    }
    async fn update_webhook(&self, _: &WebhookPatch) -> Result<WebhookSettings, String> {
        unreachable!("the lifecycle never writes the webhook settings")
    }
    async fn webhook_config(&self) -> Result<WebhookConfig, String> {
        Ok(WebhookConfig::default())
    }
    async fn reload_events(&self) {
        self.pipeline_rule_enabled.store(self.stored_rule_enabled.load(Ordering::SeqCst), Ordering::SeqCst);
    }
}

struct NoListener;

#[async_trait]
impl WebhookListener for NoListener {
    async fn start(&self, _: &WebhookSettings) -> Result<(), String> {
        Ok(())
    }
    async fn stop(&self) -> Result<(), String> {
        Ok(())
    }
}

/// A rule disabled while the automation is stopped is not live after the next activation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn event_rules_changed_while_stopped_are_loaded_on_activation() {
    let e = env().await;
    let settings = Arc::new(RuleSettings { stored_rule_enabled: true.into(), pipeline_rule_enabled: true.into() });
    let service = Arc::new(WebhookService::new(
        e.webhooks.clone(),
        Arc::new(HomeWebhookDispatch::new(e.routines.clone(), e.webhooks.clone(), None, e.work.clone())),
        WebhookConfig::default(),
        e.work.clone(),
        Arc::new(|| 0),
    ));
    let automation = Arc::new(WebhookAutomation::new(settings.clone(), service, Arc::new(NoListener)));
    let scheduler =
        Scheduler::new(e.schedules.clone(), Arc::new(HomeScheduleRunner::new(e.routines.clone())), Arc::new(SystemClock), e.work.clone(), Tz::UTC, Vec::new());
    let runtime = ChannelRuntime::new(scheduler, e.schedules.clone(), automation, e.agent.clone());
    let tools = ToolDispatch::new(runtime.clone(), e.work.clone(), Box::new(|| false));

    tools.handle_tool_call(ACTIVATE_TOOL, &json!({"active": true})).await;
    tools.handle_tool_call(ACTIVATE_TOOL, &json!({"active": false})).await;
    settings.stored_rule_enabled.store(false, Ordering::SeqCst);
    assert!(settings.pipeline_rule_enabled.load(Ordering::SeqCst), "nothing runs while stopped");
    tools.handle_tool_call(ACTIVATE_TOOL, &json!({"active": true})).await;
    assert!(!settings.pipeline_rule_enabled.load(Ordering::SeqCst), "the activation loads the stored rules");
    runtime.stop_owned_runtime("test").await.unwrap();
}
