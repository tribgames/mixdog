use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use async_trait::async_trait;
use mixdog_connections::notifier::{ANSWER_POLL_MS, AnswerReadError, LEAD_FINISHED_MS, READ_FAILURE_LIMIT, READ_RETRY_MAX_MS, STABILIZE_MS};
use mixdog_connections::server_feed::{FinalAnswer, FinalAnswerStatus};
use mixdog_core_api::CoreError;
use mixdog_core_api::host::HostError;
use mixdog_core_domains::notify::decision::{
    ConversationOverride, DevicePreferences, OverrideSetting, PreferencesView, QuietDays, QuietHours, Scope, TargetKind,
};
use mixdog_core_domains::notify::engine::{HostConnection, PairedDevice, ToastStyle};
use mixdog_services::bots::routine::ROUTINE_QUIET;
use serde_json::json;

use super::*;

#[derive(Default)]
struct Host {
    shown: Mutex<Vec<Value>>,
    /// The waits whose toast was closed.
    closed: Mutex<Vec<Value>>,
}

#[async_trait]
impl HostChannel for Host {
    async fn request(&self, _: HostCapability, _: Method, _: Value) -> Result<Value, HostError> {
        Err(HostError::Core(CoreError::ConnectionClosed))
    }
    fn notify(&self, _: HostCapability, method: Method, params: Value) -> Result<(), CoreError> {
        match method.as_str() {
            "host/notification/show" => self.shown.lock().unwrap().push(params),
            "host/notification/close" => self.closed.lock().unwrap().push(params["waitId"].clone()),
            other => panic!("no notification method: {other}"),
        }
        Ok(())
    }
}

/// Who listens: this PC's preferences, what its window shows, the paired phones.
struct Listeners {
    pc: Mutex<PreferencesView>,
    on_screen: Mutex<HashSet<String>>,
    /// The host can show toasts.
    supported: AtomicBool,
    desktop_active: AtomicBool,
    devices: Mutex<Vec<PairedDevice>>,
    audience_gate: Mutex<Option<Arc<AsyncGate>>>,
}

#[async_trait]
impl AudienceSource for Listeners {
    async fn audience(&self, thread_id: &str) -> Audience {
        let gate = self.audience_gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            gate.wait().await;
        }
        let hosts = if self.supported.load(Ordering::SeqCst) {
            let shown = self.on_screen.lock().unwrap().contains(thread_id);
            vec![HostConnection { connection_id: "host".into(), foreground_thread: shown.then(|| thread_id.to_owned()) }]
        } else {
            Vec::new()
        };
        Audience {
            pc: self.pc.lock().unwrap().clone(),
            hosts,
            devices: self.devices.lock().unwrap().clone(),
            desktop_active: self.desktop_active.load(Ordering::SeqCst),
        }
    }
    async fn settings(&self) -> Value {
        Value::Null
    }
}

#[derive(Default)]
struct Relay {
    pushed: Mutex<Vec<PushRequest>>,
}

#[async_trait]
impl PushSink for Relay {
    async fn push(&self, request: &PushRequest) -> Result<(), String> {
        self.pushed.lock().unwrap().push(request.clone());
        Ok(())
    }
    fn connected(&self) -> bool {
        true
    }
}

/// One answer per session, `None` while pending; counts the reads.
#[derive(Default)]
struct Answers {
    by_session: Mutex<HashMap<String, Result<Option<FinalAnswer>, AnswerReadError>>>,
    reads: Mutex<Vec<String>>,
}

#[async_trait]
impl FinalAnswers for Answers {
    async fn read(&self, session_id: &str, _started_at: i64) -> Result<Option<FinalAnswer>, AnswerReadError> {
        self.reads.lock().unwrap().push(session_id.to_owned());
        self.by_session.lock().unwrap().get(session_id).cloned().unwrap_or(Ok(None))
    }
}

struct Names;

#[async_trait]
impl AgentNames for Names {
    async fn name(&self, agent_id: &str) -> String {
        match agent_id {
            "secretary" => "비서".to_owned(),
            "lead" => "Mixy".to_owned(),
            _ => String::new(),
        }
    }
}

struct NoOwners;

#[async_trait]
impl RunOwners for NoOwners {
    async fn owner_of(&self, _: &str) -> Option<String> {
        None
    }
}

struct Texts;

impl ProducerTexts for Texts {
    fn turn_failed(&self) -> String {
        "오류로 멈췄습니다.".into()
    }
    fn waiting(&self, wait: Wait) -> String {
        match wait {
            Wait::Approval => "승인을 기다리고 있습니다.".into(),
            Wait::Question => "답변을 기다리고 있습니다.".into(),
        }
    }
    fn attachment_label(&self, kind: AttachmentKind) -> String {
        match kind {
            AttachmentKind::Image => "이미지".into(),
            AttachmentKind::Video => "영상".into(),
            AttachmentKind::File => "파일".into(),
        }
    }
}

fn done(text: &str) -> FinalAnswer {
    FinalAnswer { id: json!("turn"), at: i64::MAX, status: FinalAnswerStatus::Done, text: text.into(), reacted: false, requester: Requester::User }
}

struct Rig {
    host: Arc<Host>,
    relay: Arc<Relay>,
    listeners: Arc<Listeners>,
    answers: Arc<Answers>,
    engine: Arc<NotificationEngine>,
    enabled: Arc<AtomicBool>,
    log: Arc<Mutex<Vec<String>>>,
    input: NotifierInput,
    _notifier: SessionNotifier,
}

fn rig() -> Rig {
    rig_reading(None)
}

fn rig_reading(reader: Option<Arc<dyn FinalAnswers>>) -> Rig {
    let host = Arc::new(Host::default());
    let relay = Arc::new(Relay::default());
    let listeners = Arc::new(Listeners {
        pc: Mutex::new(PreferencesView { preferences: DevicePreferences::default(), overrides: Vec::new() }),
        on_screen: Mutex::new(HashSet::new()),
        supported: AtomicBool::new(true),
        desktop_active: AtomicBool::new(false),
        devices: Mutex::new(Vec::new()),
        audience_gate: Mutex::default(),
    });
    let answers = Arc::new(Answers::default());
    let engine = Arc::new(NotificationEngine::new(Arc::new(|| ToastStyle::for_volume(100))));
    let enabled = Arc::new(AtomicBool::new(true));
    let log = Arc::new(Mutex::new(Vec::new()));
    let clock = Arc::new(AtomicI64::new(1_000));
    let notifier = SessionNotifier::start(ProducerEnv {
        engine: engine.clone(),
        audience: listeners.clone(),
        host: host.clone(),
        push: relay.clone(),
        answers: reader.unwrap_or_else(|| answers.clone()),
        names: Arc::new(Names),
        owners: Arc::new(NoOwners),
        texts: Arc::new(Texts),
        enabled: Arc::new({
            let enabled = enabled.clone();
            move || enabled.load(Ordering::SeqCst)
        }),
        now_ms: Arc::new(move || clock.load(Ordering::SeqCst)),
        log: Arc::new({
            let log = log.clone();
            move |line| log.lock().unwrap().push(line.to_owned())
        }),
    });
    Rig { host, relay, listeners, answers, engine, enabled, log, input: notifier.input(), _notifier: notifier }
}

impl Rig {
    fn toasts(&self) -> Vec<Value> {
        self.host.shown.lock().unwrap().clone()
    }
    fn titles(&self) -> Vec<String> {
        let mut titles: Vec<String> = self.toasts().iter().map(|toast| toast["title"].as_str().unwrap().to_owned()).collect();
        titles.sort();
        titles
    }
    fn pushes(&self) -> Vec<PushRequest> {
        self.relay.pushed.lock().unwrap().clone()
    }
    fn answer(&self, session: &str, answer: Result<Option<FinalAnswer>, AnswerReadError>) {
        self.answers.by_session.lock().unwrap().insert(session.to_owned(), answer);
    }
    fn preferences(&self, edit: impl FnOnce(&mut PreferencesView)) {
        edit(&mut self.listeners.pc.lock().unwrap());
    }
    fn phone(&self, id: &str, preferences: DevicePreferences) {
        self.listeners.devices.lock().unwrap().push(PairedDevice {
            device_id: id.into(),
            view: PreferencesView { preferences, overrides: Vec::new() },
            foreground_thread: None,
        });
    }
    fn pending_toast_threads(&self) -> Vec<String> {
        let mut threads: Vec<String> = self._notifier.ctx.pending_toasts.lock().unwrap().keys().cloned().collect();
        threads.sort();
        threads
    }
}

fn row_with(id: &str, title: &str, working: bool, extra: Value) -> ThreadSummary {
    let mut fields = json!({
        "id": id, "preview": "", "title": title, "updatedAt": 0, "messageCount": 0, "cwd": "", "classification": null,
        "projectPath": null, "working": working
    });
    fields.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    serde_json::from_value(fields).unwrap()
}

fn row(id: &str, title: &str, working: bool) -> ThreadSummary {
    row_with(id, title, working, json!({}))
}

async fn settle() {
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
}

/// The turn of `id` runs and ends.
async fn finish(rig: &Rig, id: &str, title: &str) {
    rig.input.row(row(id, title, true));
    settle().await;
    rig.input.row(row(id, title, false));
    settle().await;
}

/// A baseline of rows, then each one's turn ends in one roster push each.
async fn finish_all(rig: &Rig, rows: Vec<ThreadSummary>) {
    for summary in &rows {
        let mut busy = serde_json::to_value(summary).unwrap();
        busy["working"] = json!(true);
        rig.input.row(serde_json::from_value(busy).unwrap());
    }
    settle().await;
    for summary in rows {
        rig.input.row(summary);
    }
    settle().await;
}

fn waiting(session: &str, approval: Value) -> SessionWait {
    SessionWait { session_id: session.into(), approval: Some(approval), blocked_goal: None, replay: false }
}

fn cleared(session: &str) -> SessionWait {
    SessionWait { session_id: session.into(), ..Default::default() }
}

fn shell() -> Value {
    json!({ "id": "a1", "kind": "approval", "name": "shell", "args": { "command": "npm test" } })
}

fn question() -> Value {
    json!({ "id": "q1", "kind": "question" })
}

/// The roster the waiting tests start from.
fn rig_with_chats() -> Rig {
    let rig = rig();
    rig.input.row(row("code", "Fix the bug", false));
    rig.input.row(row_with("home", "", false, json!({ "agentHome": "secretary" })));
    rig.input.row(row("task", "Release notes", false));
    rig
}

/// PN `pendingInputKey`: a blocked goal's identity is its id, `blocked` and its blocker; any other goal waits for nothing.
#[test]
fn a_blocked_goal_is_identified_by_its_id_and_blocker() {
    assert_eq!(blocked_goal_key(Some(&json!({ "id": "g1", "status": "blocked", "blocker": "needs a key" }))).as_deref(), Some("g1:blocked:needs a key"));
    assert_eq!(blocked_goal_key(Some(&json!({ "status": "blocked" }))).as_deref(), Some("goal:blocked:"));
    assert_eq!(blocked_goal_key(Some(&json!({ "id": 7, "status": "blocked", "blocker": null }))).as_deref(), Some("7:blocked:"));
    assert_eq!(blocked_goal_key(Some(&json!({ "id": "g1", "status": "active" }))), None);
    assert_eq!(blocked_goal_key(Some(&Value::Null)), None);
    assert_eq!(blocked_goal_key(None), None);
}

#[derive(Default)]
struct AsyncGate {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

impl AsyncGate {
    async fn wait(&self) {
        self.entered.notify_one();
        self.release.notified().await;
    }
}

struct InitialGoal {
    value: Option<Value>,
    gate: Option<Arc<AsyncGate>>,
}

#[async_trait]
impl GoalSnapshots for InitialGoal {
    async fn snapshot(&self, _: &str) -> Result<Option<Value>, String> {
        if let Some(gate) = &self.gate {
            gate.wait().await;
        }
        Ok(self.value.clone())
    }
}

fn attach_initial_goal(rig: &Rig, gate: Option<Arc<AsyncGate>>) -> Arc<GoalFollower> {
    let follower = Arc::new(GoalFollower {
        source: Arc::new(InitialGoal { value: Some(json!({ "id": "g1", "status": "blocked", "blocker": "key" })), gate }),
        sender: rig.input.0.clone(),
        revisions: Mutex::default(),
        stopped: CancellationToken::new(),
        log: Arc::new(|_| {}),
    });
    rig.input.1.lock().unwrap().follower = Some(follower.clone());
    follower
}

async fn advance(ms: u64) {
    settle().await;
    tokio::time::advance(Duration::from_millis(ms)).await;
    settle().await;
}
// ---- the turn's final answer

/// DTN "a restored background completion produces one native notification with plain text and opens its session" (the click is
/// the host's: `thread_id` is what it opens) and "disposal cancels pending completions".
#[tokio::test(start_paused = true)]
async fn a_finished_turn_is_one_toast_with_plain_text_for_its_session() {
    let rig = rig();
    rig.answer("a", Ok(Some(done("**검사 완료**: `file.ts`"))));
    finish(&rig, "a", "Task").await;
    advance(LEAD_FINISHED_MS - 1).await;
    assert!(rig.toasts().is_empty(), "the short delay lets the transcript land");
    advance(2).await;
    let shown = rig.toasts();
    assert_eq!(shown.len(), 1);
    assert_eq!((shown[0]["title"].as_str(), shown[0]["body"].as_str()), (Some("Task"), Some("검사 완료: file.ts")));
    assert_eq!(shown[0]["threadId"], "a");
    assert_eq!(shown[0]["sound"], "soft-rise", "every toast carries this PC's sound and volume");
    assert_eq!(shown[0]["volume"], 100.0);
    rig.input.row(row("a", "Task", false));
    advance(STABILIZE_MS * 2).await;
    assert_eq!(rig.toasts().len(), 1, "a repeated idle roster does not announce the same finish twice");
}
/// PTE "the first roster only establishes a baseline", "a session that never started working is not announced".
#[tokio::test(start_paused = true)]
async fn a_session_never_seen_working_is_not_announced() {
    let rig = rig();
    rig.input.row(row("a", "Idle", false));
    rig.input.row(row("a", "Idle", false));
    advance(STABILIZE_MS * 2).await;
    assert!(rig.toasts().is_empty());
    assert!(rig.answers.reads.lock().unwrap().is_empty());
}
/// DTN "a session titled by attachments alone is notified with its kind in this PC's language" and "without labels an
/// attachment-only title is notified in English" (a phone has no UI language: English).
#[tokio::test(start_paused = true)]
async fn an_attachment_only_title_is_its_kind_in_this_pcs_language_and_english_for_a_phone() {
    let rig = rig();
    rig.phone("phone", DevicePreferences::default());
    rig.answer("a", Ok(Some(done("Done."))));
    finish(&rig, "a", "[Image]").await;
    advance(LEAD_FINISHED_MS + 50).await;
    assert_eq!(rig.titles(), vec!["이미지".to_owned()]);
    assert_eq!(rig.pushes()[0].title, "Image");
}
/// DTN "a bot's home chat is notified under the bot's name, a rename included; a room under its room name" and
/// "Mixy's home chat is notified as ...".
#[tokio::test(start_paused = true)]
async fn a_bots_home_chat_is_told_under_the_bots_name_and_a_room_under_its_name() {
    let rig = rig();
    let roster = vec![
        row_with("bot-a", "", false, json!({ "agentHome": "secretary" })),
        row_with("room-a", "", false, json!({ "agentRoom": { "id": "r1", "name": "기획 회의" } })),
        row("code-a", "Fix the bug", false),
        row_with("lead-home", "", false, json!({ "agentHome": "lead" })),
    ];
    for id in ["bot-a", "room-a", "code-a", "lead-home"] {
        rig.answer(id, Ok(Some(done("Done."))));
    }
    finish_all(&rig, roster).await;
    advance(LEAD_FINISHED_MS + 50).await;
    let mut want = vec!["Fix the bug", "Mixy", "기획 회의", "비서"].into_iter().map(str::to_owned).collect::<Vec<_>>();
    want.sort();
    assert_eq!(rig.titles(), want);
}
#[tokio::test(start_paused = true)]
async fn what_the_window_shows_is_checked_when_the_toast_is_made() {
    let rig = rig();
    rig.listeners.on_screen.lock().unwrap().extend(["left".to_owned(), "right".to_owned()]);
    for id in ["left", "right", "tab"] {
        rig.answer(id, Ok(Some(done("Done."))));
    }
    finish_all(&rig, vec![row("left", "L", false), row("right", "R", false), row("tab", "T", false)]).await;
    advance(LEAD_FINISHED_MS + 50).await;
    assert_eq!(rig.titles(), vec!["T".to_owned()]);
    assert_eq!(rig.toasts()[0]["threadId"], "tab");

    let late = self::rig();
    late.answer("a", Ok(Some(done("Done."))));
    finish(&late, "a", "Late").await;
    late.listeners.on_screen.lock().unwrap().insert("a".into());
    advance(LEAD_FINISHED_MS + 50).await;
    assert!(late.toasts().is_empty(), "the user came back during the quiet period");
}
/// DTN "a restored background completion produces one native notification ..." diagnostics: every step of a notification is a
/// `turn-notification-<step>` line, and a refusal names its reason.
#[tokio::test(start_paused = true)]
async fn a_suppressed_toast_says_why_in_the_log() {
    let rig = rig();
    rig.listeners.on_screen.lock().unwrap().insert("a".into());
    rig.answer("a", Ok(Some(done("Done."))));
    finish(&rig, "a", "Seen").await;
    advance(LEAD_FINISHED_MS + 50).await;
    assert!(rig.toasts().is_empty());
    let log = rig.log.lock().unwrap().join("\n");
    assert!(log.contains("turn-notification-detected"), "{log}");
    assert!(log.contains("turn-notification-suppressed") && log.contains("\"reason\":\"foreground-visible\""), "{log}");
}
/// DTN "a schedule run still notifies on screen" / "a webhook run still notifies on screen".
#[tokio::test(start_paused = true)]
async fn an_automatic_run_still_notifies_on_screen() {
    for source in ["schedule", "webhook"] {
        let rig = rig();
        rig.listeners.on_screen.lock().unwrap().insert("a".into());
        rig.answer("a", Ok(Some(done("Done."))));
        rig.input.row(row_with("a", "Run", true, json!({ "sourceType": source })));
        settle().await;
        rig.input.row(row_with("a", "Run", false, json!({ "sourceType": source })));
        advance(LEAD_FINISHED_MS + 50).await;
        assert_eq!(rig.toasts().len(), 1, "{source}");
    }
}

/// #675: a turn another session asked for (a bot's `session create`) is that session's to relay: its own chat tells this PC and
/// the phones nothing, while the bot's chat that relays it and a schedule's run are told. The user's own prompt in that chat is
/// told again, and a wait it raises still needs the user.
#[tokio::test(start_paused = true)]
async fn a_turn_another_session_asked_for_is_left_to_it_to_relay() {
    let rig = rig();
    rig.phone("phone", DevicePreferences::default());
    let task = |working: bool| row_with("task", "Bot task", working, json!({ "taskAgent": "secretary" }));
    let asked = FinalAnswer { requester: Requester::Session, ..done("Done.") };
    for id in ["task", "home", "run"] {
        rig.answer(id, Ok(Some(asked.clone())));
    }
    let roster =
        vec![task(false), row_with("home", "", false, json!({ "agentHome": "secretary" })), row_with("run", "Run", false, json!({ "sourceType": "schedule" }))];
    finish_all(&rig, roster).await;
    advance(LEAD_FINISHED_MS + 50).await;
    assert_eq!(rig.titles(), vec!["Run".to_owned(), "비서".to_owned()]);
    let mut pushed: Vec<String> = rig.pushes().iter().map(|push| push.thread_id.clone()).collect();
    pushed.sort();
    assert_eq!(pushed, ["home", "run"]);
    let log = rig.log.lock().unwrap().join("\n");
    assert!(log.contains("\"reason\":\"requested-by-session\""), "{log}");

    rig.answer("task", Ok(Some(done("Typed."))));
    rig.input.row(task(true));
    settle().await;
    rig.input.row(task(false));
    advance(LEAD_FINISHED_MS + 50).await;
    assert!(rig.titles().contains(&"Bot task".to_owned()), "the user's own prompt there is told");

    rig.input.session_state(waiting("task", shell()));
    advance(0).await;
    assert!(rig.titles().contains(&"Bot task · 승인을 기다리고 있습니다.".to_owned()), "{:?}", rig.titles());
}
/// DTN "scope produces an explicit suppression", "this PC's preferences decide at delivery: bot chats only, a muted bot, quiet
/// hours", "an 'always' conversation notifies even with this PC's notifications off".
#[tokio::test(start_paused = true)]
async fn this_pcs_preferences_decide_when_the_toast_is_made() {
    let rig = rig();
    rig.preferences(|view| {
        view.preferences.scope = Scope::Bots;
        view.overrides = vec![ConversationOverride { kind: TargetKind::Agent, id: "rel".into(), setting: OverrideSetting::Muted { until: None } }];
    });
    let roster = vec![
        row("code", "Task", false),
        row_with("home", "Home", false, json!({ "agentHome": "gh" })),
        row_with("muted-home", "Rel", false, json!({ "agentHome": "rel" })),
    ];
    for id in ["code", "home", "muted-home"] {
        rig.answer(id, Ok(Some(done("Done."))));
    }
    finish_all(&rig, roster).await;
    advance(LEAD_FINISHED_MS + 50).await;
    assert_eq!(rig.titles(), vec!["Home".to_owned()]);

    let off = self::rig();
    off.preferences(|view| {
        view.preferences.scope = Scope::Off;
        view.overrides = vec![ConversationOverride { kind: TargetKind::Session, id: "a".into(), setting: OverrideSetting::Always }];
    });
    off.answer("a", Ok(Some(done("Done."))));
    finish(&off, "a", "Always").await;
    advance(LEAD_FINISHED_MS + 50).await;
    assert_eq!(off.toasts().len(), 1);

    let scoped = self::rig();
    scoped.preferences(|view| view.preferences.scope = Scope::Off);
    scoped.answer("a", Ok(Some(done("Done."))));
    finish(&scoped, "a", "Off").await;
    advance(LEAD_FINISHED_MS + 50).await;
    assert!(scoped.toasts().is_empty());
}
/// DTN "a failed turn notifies only with errors on, in this PC's words" (the phone's words are English: PN `deliver` with
/// `TURN_FAILED_TEXT`).
#[tokio::test(start_paused = true)]
async fn a_failed_turn_notifies_only_with_errors_on_in_this_pcs_words() {
    let rig = rig();
    rig.phone(
        "phone",
        DevicePreferences {
            events: mixdog_core_domains::notify::decision::EventToggles { error: true, ..DevicePreferences::default().events },
            ..Default::default()
        },
    );
    let mut failed = done("");
    failed.status = FinalAnswerStatus::Failed;
    rig.answer("a", Ok(Some(failed.clone())));
    finish(&rig, "a", "Broken").await;
    advance(LEAD_FINISHED_MS + 50).await;
    assert!(rig.toasts().is_empty(), "errors are off by default");
    let pushed = rig.pushes();
    assert_eq!(pushed.len(), 1, "the phone that turned errors on is told");
    assert_eq!((pushed[0].event, pushed[0].body.as_str()), (Event::Error, "The turn stopped with an error."));

    rig.preferences(|view| view.preferences.events.error = true);
    finish(&rig, "a", "Broken").await;
    advance(LEAD_FINISHED_MS + 50).await;
    let shown = rig.toasts();
    assert_eq!((shown[0]["title"].as_str(), shown[0]["body"].as_str()), (Some("Broken"), Some("오류로 멈췄습니다.")));
}
/// FAW "a late read from a previous turn cannot notify after another turn starts and finishes", "a turn that resumes within
/// the quiet period is not delivered"; DTN "a held completion is dropped when its session starts another turn".
#[tokio::test(start_paused = true)]
async fn a_session_that_resumes_before_the_answer_is_read_tells_nothing() {
    let rig = rig();
    rig.answer("a", Ok(Some(done("Done."))));
    finish(&rig, "a", "Back again").await;
    rig.input.row(row("a", "Back again", true));
    advance(STABILIZE_MS).await;
    assert!(rig.toasts().is_empty());
}
/// FAW "a turn answered by a reaction alone raises no notification", "a routine 'nothing new' answer raises no notification",
/// "a failed turn is an error notification with no answer text; a cancelled one is silent".
#[tokio::test(start_paused = true)]
async fn a_cancelled_turn_a_reaction_and_a_quiet_reply_tell_nothing() {
    for (name, answer) in [
        ("cancelled", FinalAnswer { status: FinalAnswerStatus::Cancelled, ..done("") }),
        ("reaction", FinalAnswer { reacted: true, ..done("") }),
        ("quiet", done(ROUTINE_QUIET)),
    ] {
        let rig = rig();
        rig.answer("a", Ok(Some(answer)));
        finish(&rig, "a", name).await;
        advance(LEAD_FINISHED_MS + 50).await;
        advance(STABILIZE_MS).await;
        assert!(rig.toasts().is_empty(), "{name}");
        assert_eq!(rig.answers.reads.lock().unwrap().len(), 1, "{name}: no more polling once decided");
    }
}
/// FAW "an answer arriving after idle is awaited instead of replaced by a preview or generic notice", "a mid-turn flicker
/// with no new answer keeps polling"; DTN "a late answer is retried, but its pending diagnostic is not spammed".
#[tokio::test(start_paused = true)]
async fn a_pending_answer_is_polled_until_it_lands() {
    let rig = rig();
    finish(&rig, "a", "Slow").await;
    advance(LEAD_FINISHED_MS + 50).await;
    advance(ANSWER_POLL_MS).await;
    assert!(rig.toasts().is_empty());
    assert!(rig.answers.reads.lock().unwrap().len() >= 2);
    // An answer from an earlier turn is not this turn's.
    rig.answer("a", Ok(Some(FinalAnswer { at: 0, ..done("Old.") })));
    advance(ANSWER_POLL_MS).await;
    assert!(rig.toasts().is_empty());
    rig.answer("a", Ok(Some(done("Now."))));
    advance(ANSWER_POLL_MS).await;
    assert_eq!(rig.toasts().len(), 1);
}
#[tokio::test(start_paused = true)]
async fn a_lead_waiting_on_its_agents_has_not_answered() {
    let rig = rig();
    rig.answer("lead", Ok(Some(done("Done."))));
    let agent = |status: &str| json!({ "tag": "t", "sessionId": "worker", "ownerSessionId": "lead", "status": status });
    rig.input.agent_pool(vec![agent("running")]);
    settle().await;
    finish(&rig, "lead", "Lead").await;
    advance(LEAD_FINISHED_MS + 50).await;
    assert!(rig.toasts().is_empty());
    rig.input.agent_pool(vec![agent("done")]);
    advance(STABILIZE_MS + 50).await;
    assert_eq!(rig.toasts().len(), 1, "the Lead's last answer was the final one");

    let shell_job = self::rig();
    shell_job.answer("lead", Ok(Some(done("Done."))));
    shell_job.input.agent_pool(vec![json!({ "tag": "sh", "sessionId": "lead", "ownerSessionId": "lead", "status": "running" })]);
    settle().await;
    finish(&shell_job, "lead", "Lead").await;
    advance(LEAD_FINISHED_MS + 50).await;
    assert_eq!(shell_job.toasts().len(), 1, "the Lead's own row never holds its finished turn");
}
/// PTE "an archived session stays silent", "a sub-agent session stays silent while its Lead is still announced", "a deleted
/// session leaves no state behind and re-baselines if it returns".
#[tokio::test(start_paused = true)]
async fn archived_and_sub_agent_sessions_are_silent_and_a_deleted_one_is_forgotten() {
    let rig = rig();
    rig.answer("arch", Ok(Some(done("Done."))));
    rig.answer("sub", Ok(Some(done("Done."))));
    rig.answer("gone", Ok(Some(done("Done."))));
    rig.input.row(row("arch", "Archived", true));
    rig.input.row(row("sub", "Sub", true));
    rig.input.row(row("gone", "Gone", true));
    settle().await;
    rig.input.row(row_with("arch", "Archived", false, json!({ "archived": true })));
    rig.input.row(row_with("sub", "Sub", false, json!({ "agentSession": true })));
    rig.input.row_gone("gone");
    rig.input.row(row("gone", "Gone", false));
    advance(LEAD_FINISHED_MS + 50).await;
    advance(STABILIZE_MS).await;
    assert!(rig.toasts().is_empty());
    assert!(rig.answers.reads.lock().unwrap().is_empty());
}
/// FAW "a read failure is reported and the exact answer can arrive later", "transient read failures back off and are abandoned
/// after a bounded number of tries".
#[tokio::test(start_paused = true)]
async fn read_failures_back_off_and_end() {
    let rig = rig();
    rig.answer("a", Err(AnswerReadError::Failed("boom".into())));
    finish(&rig, "a", "Flaky").await;
    advance(LEAD_FINISHED_MS + 50).await;
    assert_eq!(rig.answers.reads.lock().unwrap().len(), 1);
    assert!(rig.log.lock().unwrap().iter().any(|line| line.contains("turn-notification-read-failed") && line.contains("boom")));
    advance(STABILIZE_MS).await;
    assert_eq!(rig.answers.reads.lock().unwrap().len(), 2);
    advance(STABILIZE_MS * 2).await;
    assert_eq!(rig.answers.reads.lock().unwrap().len(), 3, "the retry delay doubles");
    for _ in 0..8 {
        advance(READ_RETRY_MAX_MS).await;
    }
    assert_eq!(rig.answers.reads.lock().unwrap().len(), READ_FAILURE_LIMIT as usize, "abandoned after the limit");
    assert!(rig.toasts().is_empty());

    let late = self::rig();
    late.answer("a", Err(AnswerReadError::Failed("boom".into())));
    finish(&late, "a", "Recovers").await;
    advance(LEAD_FINISHED_MS + 50).await;
    late.answer("a", Ok(Some(done("Done."))));
    advance(STABILIZE_MS + 50).await;
    assert_eq!(late.toasts().len(), 1, "the exact answer can arrive later");
}
/// FAW "a session whose record is gone is cancelled after one read instead of re-read forever", "a session reported missing
/// by error code is terminal whatever the message says".
#[tokio::test(start_paused = true)]
async fn a_missing_session_is_not_read_again() {
    let rig = rig();
    rig.answer("a", Err(AnswerReadError::SessionMissing));
    finish(&rig, "a", "Deleted").await;
    advance(LEAD_FINISHED_MS + 50).await;
    advance(STABILIZE_MS * 4).await;
    assert_eq!(rig.answers.reads.lock().unwrap().len(), 1);
    assert!(rig.toasts().is_empty());
}
/// FAW "only one answer read is in flight at a time across sessions".
#[tokio::test(start_paused = true)]
async fn answers_are_read_one_at_a_time() {
    struct Slow {
        active: AtomicI64,
        most: AtomicI64,
    }
    #[async_trait]
    impl FinalAnswers for Slow {
        async fn read(&self, _: &str, _: i64) -> Result<Option<FinalAnswer>, AnswerReadError> {
            let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.most.fetch_max(now, Ordering::SeqCst);
            mixdog_rt::time::sleep(Duration::from_millis(100)).await;
            self.active.fetch_sub(1, Ordering::SeqCst);
            Ok(Some(done("Done.")))
        }
    }
    let slow = Arc::new(Slow { active: AtomicI64::new(0), most: AtomicI64::new(0) });
    let rig = rig_reading(Some(slow.clone()));
    for id in ["a", "b", "c"] {
        rig.input.row(row(id, id, true));
    }
    settle().await;
    for id in ["a", "b", "c"] {
        rig.input.row(row(id, id, false));
    }
    for _ in 0..8 {
        advance(LEAD_FINISHED_MS + 100).await;
    }
    assert_eq!(slow.most.load(Ordering::SeqCst), 1);
    assert_eq!(rig.toasts().len(), 3);
}
// ---- waits

/// DTN "an unfocused session's approval and question notify in this PC's words, and a click opens that session", "without
/// words of its own a wait notification speaks English" (the words are the host catalog's: `CatalogProducerTexts`).
#[tokio::test(start_paused = true)]
async fn an_approval_and_a_question_are_told_in_this_pcs_words_for_their_session() {
    let rig = rig_with_chats();
    rig.input.session_state(waiting("code", shell()));
    rig.input.session_state(waiting("home", question()));
    advance(0).await;
    assert_eq!(rig.titles(), vec!["Fix the bug · 승인을 기다리고 있습니다.".to_owned(), "비서 · 답변을 기다리고 있습니다.".to_owned()]);
    for toast in rig.toasts() {
        assert_eq!(toast["body"], "");
    }
    let mut opened: Vec<String> = rig.toasts().iter().map(|toast| toast["threadId"].as_str().unwrap().to_owned()).collect();
    opened.sort();
    assert_eq!(opened, ["code", "home"]);
}
/// DTN "a waiting approval is not notified when muted / quiet-hours / foreground-visible / event".
#[tokio::test(start_paused = true)]
async fn a_wait_is_not_told_when_muted_in_quiet_hours_on_screen_or_switched_off() {
    for mode in ["muted", "quiet-hours", "foreground-visible", "event"] {
        let rig = rig_with_chats();
        match mode {
            "muted" => rig.preferences(|view| {
                view.overrides = vec![ConversationOverride { kind: TargetKind::Session, id: "code".into(), setting: OverrideSetting::Muted { until: None } }];
            }),
            "quiet-hours" => rig.preferences(|view| {
                view.preferences.quiet_hours =
                    QuietHours { enabled: true, start: "00:00".into(), end: "23:59".into(), days: QuietDays::Every, allow_waiting: false };
            }),
            "foreground-visible" => {
                rig.listeners.on_screen.lock().unwrap().insert("code".into());
            }
            _ => rig.preferences(|view| view.preferences.events.approval = false),
        }
        rig.input.session_state(waiting("code", shell()));
        advance(0).await;
        assert!(rig.toasts().is_empty(), "{mode}");
    }
}
/// DTN "an approval docked in every chat a hand-off reaches is one notification, not one per copy".
#[tokio::test(start_paused = true)]
async fn an_approval_docked_in_every_chat_a_hand_off_reaches_is_one_notification() {
    let rig = rig_with_chats();
    let ask = json!({ "id": "a1", "kind": "approval", "name": "shell", "sessionId": "task" });
    let copy = |chat: &str| json!({ "id": "a1", "kind": "approval", "name": "shell", "sessionId": "task", "surfaceSessionId": chat });
    rig.input.session_state(waiting("task", ask.clone()));
    rig.input.session_state(waiting("home", copy("home")));
    rig.input.session_state(waiting("code", copy("code")));
    rig.input.session_state(waiting("task", ask.clone()));
    rig.input.session_state(SessionWait { replay: true, ..waiting("home", copy("home")) });
    advance(0).await;
    assert_eq!(rig.toasts().len(), 1);
    assert_eq!(rig.toasts()[0]["waitId"], "a1");
    // Settled everywhere: its toast goes with the last chat that showed it, and the next approval of that session is a new wait.
    rig.input.session_state(cleared("task"));
    rig.input.session_state(cleared("home"));
    advance(0).await;
    assert!(rig.host.closed.lock().unwrap().is_empty());
    rig.input.session_state(cleared("code"));
    advance(0).await;
    assert_eq!(*rig.host.closed.lock().unwrap(), [json!("a1")]);
    rig.input.session_state(waiting("task", json!({ "id": "a2", "kind": "approval", "name": "shell" })));
    advance(0).await;
    assert_eq!(rig.toasts().len(), 2);
}
/// DTN "a sub-agent's approval is told as, and opens, the chat it shows in".
#[tokio::test(start_paused = true)]
async fn a_sub_agents_approval_is_told_as_the_chat_it_shows_in() {
    let rig = rig_with_chats();
    rig.input.session_state(waiting("sub", json!({ "id": "a1", "kind": "approval", "surfaceSessionId": "code", "chain": ["Lead", "Worker"] })));
    advance(0).await;
    let shown = rig.toasts();
    assert_eq!(shown[0]["title"], "Fix the bug · 승인을 기다리고 있습니다.");
    assert_eq!(shown[0]["threadId"], "code");
}
/// A command's question is told once, beside an approval of the same chat, and not at all once it is answered.
#[tokio::test(start_paused = true)]
async fn a_commands_question_is_told_once_and_one_that_ended_first_is_not() {
    let rig = rig_with_chats();
    rig.phone("phone", DevicePreferences::default());
    let prompt = |id: &str| CommandPrompt { id: id.into(), thread: "code".into() };
    rig.input.approval_state("code", Some(shell()), false);
    rig.input.command_prompts(vec![prompt("task-c1:1")]);
    advance(0).await;
    rig.input.command_prompts(vec![prompt("task-c1:1")]);
    advance(0).await;
    assert_eq!((rig.toasts().len(), rig.pushes().len()), (2, 2));
    assert_eq!(rig.toasts()[1]["title"], "Fix the bug · 답변을 기다리고 있습니다.");
    rig.input.command_prompts(vec![prompt("task-c1:2")]);
    rig.input.command_prompts(Vec::new());
    advance(0).await;
    assert_eq!((rig.toasts().len(), rig.pushes().len()), (2, 2));
    assert_eq!(rig.host.closed.lock().unwrap().first(), Some(&json!("task-c1:1")), "the approval beside it stays told");
    assert!(!rig.host.closed.lock().unwrap().contains(&rig.toasts()[0]["waitId"]));
}
/// The takeover a person's own answer to a secret card opened is no second notification; any other takeover is told.
#[tokio::test(start_paused = true)]
async fn a_takeover_the_persons_own_answer_opened_is_not_told_again() {
    let rig = rig_with_chats();
    rig.phone("phone", DevicePreferences::default());
    rig.input.approval_state("code", Some(json!({ "id": "s1", "kind": "secret" })), false);
    advance(0).await;
    assert_eq!((rig.toasts().len(), rig.pushes().len()), (1, 1));
    rig.input.approval_state("code", None, false);
    rig.input.approval_state("code", Some(json!({ "id": "t1", "kind": "takeover", "takeover": { "opened": true, "suppressNotify": true } })), false);
    advance(0).await;
    assert_eq!((rig.toasts().len(), rig.pushes().len()), (1, 1));
    rig.input.approval_state("code", None, false);
    rig.input.approval_state("code", Some(json!({ "id": "t2", "kind": "takeover", "takeover": {} })), false);
    advance(0).await;
    assert_eq!((rig.toasts().len(), rig.pushes().len()), (2, 2));
}
/// DTN "a replayed wait is not a new one".
#[tokio::test(start_paused = true)]
async fn a_replayed_wait_is_not_a_new_one() {
    let rig = rig_with_chats();
    rig.input.session_state(SessionWait { replay: true, ..waiting("code", shell()) });
    rig.input.session_state(waiting("code", shell()));
    advance(0).await;
    assert!(rig.toasts().is_empty());
}
/// DTN "an unreadable approval settled before preferences recover is forgotten, not told later" (this PC's preferences cannot
/// fail to read in the core, so the held-and-offered-again path of the TypeScript decider does not exist): an approval answered
/// while its bot's name is read is not told.
#[tokio::test(start_paused = true)]
async fn an_approval_answered_before_it_is_shown_is_forgotten_not_told_later() {
    let rig = rig_with_chats();
    rig.input.session_state(waiting("code", shell()));
    rig.input.session_state(cleared("code"));
    advance(0).await;
    assert!(rig.toasts().is_empty());
    rig.input.session_state(waiting("code", shell()));
    advance(0).await;
    assert_eq!(rig.toasts().len(), 1, "the same id asked again is a new wait");
}
// ---- the phones (push-notifier.ts)

/// PN `deliver`: each paired device decides for itself; a device that holds while this PC is in use hears it after the hold if
/// the turn is still unread, and not when it was read meanwhile.
#[tokio::test(start_paused = true)]
async fn a_phone_that_holds_while_this_pc_is_in_use_hears_an_unread_turn_after_the_hold() {
    let rig = rig();
    rig.phone("phone", DevicePreferences::default());
    rig.phone("off", DevicePreferences { scope: Scope::Off, ..Default::default() });
    rig.listeners.desktop_active.store(true, Ordering::SeqCst);
    rig.answer("a", Ok(Some(done("Done."))));
    rig.input.row(row_with("a", "Task", true, json!({ "messageCount": 4, "readMessageCount": 4 })));
    settle().await;
    rig.input.row(row_with("a", "Task", false, json!({ "messageCount": 6, "readMessageCount": 4 })));
    advance(LEAD_FINISHED_MS + 50).await;
    assert!(rig.pushes().is_empty(), "held");
    rig.listeners.desktop_active.store(false, Ordering::SeqCst);
    advance(DESKTOP_HOLD_MS).await;
    let pushed = rig.pushes();
    assert_eq!(pushed.len(), 1);
    assert_eq!((pushed[0].device_id.as_str(), pushed[0].thread_id.as_str(), pushed[0].event), ("phone", "a", Event::Finished));
    assert_eq!(pushed[0].schedule, PushSchedule::Now);

    let read = self::rig();
    read.phone("phone", DevicePreferences::default());
    read.listeners.desktop_active.store(true, Ordering::SeqCst);
    read.answer("a", Ok(Some(done("Done."))));
    read.input.row(row_with("a", "Task", true, json!({ "messageCount": 4, "readMessageCount": 4 })));
    settle().await;
    read.input.row(row_with("a", "Task", false, json!({ "messageCount": 6, "readMessageCount": 4 })));
    advance(LEAD_FINISHED_MS + 50).await;
    read.input.row(row_with("a", "Task", false, json!({ "messageCount": 6, "readMessageCount": 6 })));
    advance(DESKTOP_HOLD_MS).await;
    assert!(read.pushes().is_empty(), "seen on the desktop");
}
/// PN `deliver` while this PC is idle: a turn that finishes is one push of the finished kind to the registered device at once, in the
/// session's own title and the answer's words, and the same roster row again tells nothing more.
#[tokio::test(start_paused = true)]
async fn a_finished_turn_is_exactly_one_push_of_its_kind_to_a_registered_phone() {
    let rig = rig();
    rig.phone("phone", DevicePreferences::default());
    rig.answer("a", Ok(Some(done("All **done**."))));
    finish(&rig, "a", "Task").await;
    advance(LEAD_FINISHED_MS + 50).await;
    let pushed = rig.pushes();
    assert_eq!(pushed.len(), 1);
    assert_eq!((pushed[0].device_id.as_str(), pushed[0].thread_id.as_str(), pushed[0].event), ("phone", "a", Event::Finished));
    assert_eq!((pushed[0].title.as_str(), pushed[0].body.as_str(), pushed[0].schedule), ("Task", "All done.", PushSchedule::Now));
    rig.input.row(row("a", "Task", false));
    advance(DESKTOP_HOLD_MS).await;
    assert_eq!(rig.pushes().len(), 1, "one turn, one push");
}
/// PN `onSessionState`: an approval's push carries its id and whether Allow is offered; a question has none and says so in its
/// own words; a wait answered during the hold is not pushed; one push per approval.
#[tokio::test(start_paused = true)]
async fn a_waits_push_carries_the_approval_and_a_wait_answered_during_the_hold_is_not_pushed() {
    let rig = rig_with_chats();
    rig.phone("phone", DevicePreferences::default());
    rig.input.session_state(waiting("code", shell()));
    rig.input.session_state(waiting("code", shell()));
    rig.input.session_state(waiting("task", question()));
    advance(0).await;
    let pushed = rig.pushes();
    assert_eq!(pushed.len(), 2);
    let approval = pushed.iter().find(|push| push.event == Event::Approval).unwrap();
    assert_eq!(approval.approval, Some(PushApproval { id: "a1".into(), allow_once: true }));
    assert_eq!((approval.title.as_str(), approval.body.as_str()), ("Fix the bug", ""));
    let asked = pushed.iter().find(|push| push.event == Event::Question).unwrap();
    assert_eq!((asked.approval.clone(), asked.body.as_str()), (None, "에이전트가 질문했습니다"));

    let held = self::rig_with_chats();
    held.phone("phone", DevicePreferences::default());
    held.listeners.desktop_active.store(true, Ordering::SeqCst);
    held.input.session_state(waiting("code", shell()));
    advance(0).await;
    held.input.session_state(cleared("code"));
    advance(DESKTOP_HOLD_MS).await;
    assert!(held.pushes().is_empty(), "answered on this PC meanwhile");

    let pointer = self::rig_with_chats();
    pointer.phone("phone", DevicePreferences::default());
    pointer.input.session_state(waiting("code", json!({ "id": "p1", "kind": "outbound", "outbound": { "category": "payment" } })));
    advance(0).await;
    assert_eq!(pointer.pushes()[0].approval, Some(PushApproval { id: "p1".into(), allow_once: false }), "a payment is allowed by a click only");
}
#[tokio::test(start_paused = true)]
async fn only_a_regular_approval_can_produce_an_actionable_phone_push() {
    let rig = rig_with_chats();
    rig.phone("phone", DevicePreferences::default());
    for (kind, id, session) in [(ApprovalKind::Browser, "browser", "task"), (ApprovalKind::Tool, "tool", "code")] {
        let req = PendingServerRequest {
            id: mixdog_core_api::ids::ServerRequestId(id.to_owned()),
            method: kind.method(),
            thread: session.into(),
            surface: session.into(),
            order: 1,
            frame: bytes::Bytes::from(json!({ "params": { "card": { "id": id, "kind": "approval" } } }).to_string()),
        };
        if let Some(card) = notification_card(&req) {
            rig.input.approval_state(session, Some(card), false);
        }
    }
    advance(0).await;
    let pushes = rig.pushes();
    assert_eq!(pushes.len(), 1);
    assert_eq!(pushes[0].approval, Some(PushApproval { id: "tool".into(), allow_once: true }));
}

/// PN `onSessionState`: a phone is told a wait once per session that shows it, under that session's own title and thread (a
/// hand-off's copies and a sub-agent's docked request each push), while this PC's toast is once per approval.
#[tokio::test(start_paused = true)]
async fn a_phone_is_told_a_wait_once_per_session_that_shows_it() {
    let rig = rig_with_chats();
    rig.phone("phone", DevicePreferences::default());
    let copy = json!({ "id": "a1", "kind": "approval", "name": "shell", "surfaceSessionId": "code" });
    rig.input.session_state(waiting("task", copy.clone()));
    rig.input.session_state(waiting("code", copy.clone()));
    rig.input.session_state(waiting("task", copy));
    advance(0).await;
    assert_eq!(rig.toasts().len(), 1, "this PC's toast is once per approval");
    let mut pushed: Vec<(String, String)> = rig.pushes().iter().map(|push| (push.thread_id.clone(), push.title.clone())).collect();
    pushed.sort();
    assert_eq!(
        pushed,
        [("code".to_owned(), "Fix the bug".to_owned()), ("task".to_owned(), "Release notes".to_owned())],
        "one push per session, under that session",
    );
}
/// PN `pendingInputKey`: a blocked goal is told once, to a phone only, until it clears.
#[tokio::test(start_paused = true)]
async fn a_blocked_goal_is_pushed_once_until_it_clears() {
    let rig = rig_with_chats();
    rig.phone("phone", DevicePreferences::default());
    let blocked = |key: Option<&str>| SessionWait { session_id: "code".into(), blocked_goal: key.map(str::to_owned), ..Default::default() };
    rig.input.session_state(blocked(Some("g1:blocked:need a key")));
    rig.input.session_state(blocked(Some("g1:blocked:need a key")));
    advance(0).await;
    assert_eq!(rig.pushes().len(), 1);
    assert_eq!(rig.pushes()[0].event, Event::Question);
    assert!(rig.toasts().is_empty(), "this PC's window shows the goal itself");
    rig.input.session_state(blocked(None));
    rig.input.session_state(blocked(Some("g1:blocked:need a key")));
    advance(0).await;
    assert_eq!(rig.pushes().len(), 2);
}
// ---- hosts and shutdown

/// The engine keeps a toast the PC wanted while no host could show it, once, until a host attaches or the thread is read
/// (DTN "unsupported produces an explicit suppression": the toast is not shown now).
#[tokio::test(start_paused = true)]
async fn a_toast_without_a_host_is_shown_once_when_one_attaches_and_not_when_the_thread_was_read() {
    let rig = rig();
    rig.listeners.supported.store(false, Ordering::SeqCst);
    rig.answer("a", Ok(Some(done("Done."))));
    rig.answer("b", Ok(Some(done("Done."))));
    finish_all(&rig, vec![row("a", "A", false), row("b", "B", false)]).await;
    advance(LEAD_FINISHED_MS + 50).await;
    assert!(rig.toasts().is_empty());
    rig.input.row(row_with("b", "B", false, json!({ "messageCount": 2, "readMessageCount": 2 })));
    settle().await;
    rig.listeners.supported.store(true, Ordering::SeqCst);
    rig.input.host_attached();
    advance(0).await;
    assert_eq!(rig.titles(), vec!["A".to_owned()]);
    rig.input.host_attached();
    advance(0).await;
    assert_eq!(rig.toasts().len(), 1, "exactly once");
    assert_eq!(rig.engine.host_attached().len(), 0);
}
/// DTN "disposal cancels pending completions": a host that is closing is told nothing, and a dropped producer stops.
#[tokio::test(start_paused = true)]
async fn nothing_is_told_once_the_host_is_closing() {
    let rig = rig();
    rig.phone("phone", DevicePreferences::default());
    rig.answer("a", Ok(Some(done("Done."))));
    finish(&rig, "a", "Task").await;
    rig.enabled.store(false, Ordering::SeqCst);
    advance(LEAD_FINISHED_MS + 50).await;
    assert!(rig.toasts().is_empty());
    assert!(rig.pushes().is_empty());

    let rig = self::rig();
    rig.answer("a", Ok(Some(done("Done."))));
    let input = rig.input.clone();
    drop(rig);
    input.row(row("a", "Task", true));
    settle().await;
}
#[tokio::test(start_paused = true)]
async fn independent_approval_and_goal_updates_preserve_each_other_and_deduplicate() {
    let rig = rig_with_chats();
    rig.phone("phone", DevicePreferences::default());
    let key = Some("g1:blocked:key".to_owned());
    rig.input.approval_state("code", Some(shell()), false);
    rig.input.goal_state("code", key.clone());
    advance(0).await;
    assert_eq!(rig.pushes().len(), 2);
    rig.input.approval_state("code", Some(shell()), false);
    rig.input.goal_state("code", key.clone());
    advance(0).await;
    assert_eq!(rig.pushes().len(), 2, "neither source resets the other's identity");
    rig.input.goal_state("code", None);
    rig.input.approval_state("code", Some(shell()), false);
    advance(0).await;
    assert_eq!(rig.pushes().len(), 2, "clearing a goal preserves the approval");
    rig.input.goal_state("code", key.clone());
    advance(0).await;
    assert_eq!(rig.pushes().len(), 3, "a goal that blocks again is new");
    rig.input.approval_state("code", None, false);
    rig.input.goal_state("code", key);
    advance(0).await;
    assert_eq!(rig.pushes().len(), 3, "clearing approval preserves the blocked goal");
    rig.input.approval_state("code", Some(shell()), false);
    advance(0).await;
    assert_eq!(rig.pushes().len(), 4);
    assert_eq!(rig.pushes().iter().filter(|push| push.event == Event::Approval).count(), 2);
}
#[tokio::test(start_paused = true)]
async fn clearing_one_wait_during_the_hold_keeps_the_other_due() {
    for clear_approval in [true, false] {
        let rig = rig_with_chats();
        rig.phone("phone", DevicePreferences::default());
        rig.listeners.desktop_active.store(true, Ordering::SeqCst);
        rig.input.goal_state("code", Some("g1:blocked:key".to_owned()));
        rig.input.approval_state("code", Some(shell()), false);
        advance(0).await;
        assert!(rig.pushes().is_empty());
        if clear_approval {
            rig.input.approval_state("code", None, false);
        } else {
            rig.input.goal_state("code", None);
        }
        advance(DESKTOP_HOLD_MS).await;
        assert_eq!(rig.pushes().len(), 1);
        assert_eq!(rig.pushes()[0].event, if clear_approval { Event::Question } else { Event::Approval });
    }
}
#[tokio::test(start_paused = true)]
async fn removing_a_session_cancels_both_held_waits() {
    let rig = rig_with_chats();
    rig.phone("phone", DevicePreferences::default());
    rig.listeners.desktop_active.store(true, Ordering::SeqCst);
    rig.input.approval_state("code", Some(shell()), false);
    rig.input.goal_state("code", Some("g1:blocked:key".to_owned()));
    advance(0).await;
    rig.input.row_gone("code");
    advance(DESKTOP_HOLD_MS).await;
    assert!(rig.pushes().is_empty());
}
#[tokio::test(start_paused = true)]
async fn reused_wait_identity_gets_a_new_hold_deadline() {
    for approval in [true, false] {
        let rig = rig_with_chats();
        rig.phone("phone", DevicePreferences::default());
        rig.listeners.desktop_active.store(true, Ordering::SeqCst);
        let update = |active: bool| {
            if approval {
                rig.input.approval_state("code", active.then(shell), false);
            } else {
                rig.input.goal_state("code", active.then(|| "g1:blocked:key".to_owned()));
            }
        };
        update(true);
        advance(DESKTOP_HOLD_MS / 2).await;
        update(false);
        update(true);
        advance(DESKTOP_HOLD_MS / 2).await;
        assert!(rig.pushes().is_empty(), "the first occurrence's timer cannot deliver the second");
        advance(DESKTOP_HOLD_MS / 2).await;
        assert_eq!(rig.pushes().len(), 1);
        advance(DESKTOP_HOLD_MS).await;
        assert_eq!(rig.pushes().len(), 1);
    }
}
#[tokio::test(start_paused = true)]
async fn a_deleted_completed_thread_does_not_push_at_its_hold_deadline() {
    let rig = rig();
    rig.phone("phone", DevicePreferences::default());
    rig.listeners.desktop_active.store(true, Ordering::SeqCst);
    rig.answer("a", Ok(Some(done("Done."))));
    rig.input.row(row_with("a", "Task", true, json!({ "messageCount": 4, "readMessageCount": 4 })));
    settle().await;
    rig.input.row(row_with("a", "Task", false, json!({ "messageCount": 6, "readMessageCount": 4 })));
    advance(LEAD_FINISHED_MS + 50).await;
    rig.input.row_gone("a");
    advance(DESKTOP_HOLD_MS).await;
    assert!(rig.pushes().is_empty());
}
#[tokio::test(start_paused = true)]
async fn deletion_while_audience_is_pending_cannot_send_or_queue_a_stale_toast() {
    for supported in [true, false] {
        let rig = rig_with_chats();
        rig.phone("phone", DevicePreferences::default());
        rig.listeners.supported.store(supported, Ordering::SeqCst);
        let gate = Arc::new(AsyncGate::default());
        *rig.listeners.audience_gate.lock().unwrap() = Some(gate.clone());
        rig.input.approval_state("code", Some(shell()), false);
        gate.entered.notified().await;
        rig.input.row_gone("code");
        settle().await;
        gate.release.notify_one();
        advance(0).await;
        *rig.listeners.audience_gate.lock().unwrap() = None;
        rig.listeners.supported.store(true, Ordering::SeqCst);
        rig.input.host_attached();
        advance(DESKTOP_HOLD_MS).await;
        assert!(rig.toasts().is_empty());
        assert!(rig.pushes().is_empty());
    }
}
#[tokio::test(start_paused = true)]
async fn clearing_an_approval_also_cancels_a_toast_already_waiting_for_a_host() {
    for (origin, remove_origin) in [("sub", true), ("sub", false), ("code", false)] {
        let rig = rig_with_chats();
        rig.listeners.supported.store(false, Ordering::SeqCst);
        if origin != "code" {
            rig.input.row(row(origin, "Sub", false));
        }
        let ask = if origin == "code" { shell() } else { json!({ "id": "a1", "kind": "approval", "surfaceSessionId": "code" }) };
        rig.input.approval_state(origin, Some(ask), false);
        advance(0).await;
        assert_eq!(rig.pending_toast_threads(), ["code"]);
        if remove_origin {
            rig.input.row_gone(origin);
        } else {
            rig.input.approval_state(origin, None, false);
        }
        settle().await;
        assert!(rig.pending_toast_threads().is_empty(), "origin={origin} remove_origin={remove_origin}");
        assert!(rig.engine.host_attached().is_empty(), "origin={origin} remove_origin={remove_origin}");
        rig.listeners.supported.store(true, Ordering::SeqCst);
        rig.input.host_attached();
        advance(0).await;
        assert!(rig.toasts().is_empty());
    }

    for remove_origin in [false, true] {
        let rig = rig_with_chats();
        rig.listeners.supported.store(false, Ordering::SeqCst);
        rig.input.row(row("sub", "Sub", false));
        rig.input.approval_state("sub", Some(json!({ "id": "a1", "kind": "approval", "surfaceSessionId": "code" })), false);
        advance(0).await;
        rig.input.approval_state("code", Some(question()), false);
        advance(0).await;
        if remove_origin {
            rig.input.row_gone("sub");
        } else {
            rig.input.approval_state("sub", None, false);
        }
        settle().await;
        assert_eq!(rig.pending_toast_threads(), ["code"], "remove_origin={remove_origin}");
        rig.listeners.supported.store(true, Ordering::SeqCst);
        rig.input.host_attached();
        advance(0).await;
        assert_eq!(rig.titles(), vec!["Fix the bug · 답변을 기다리고 있습니다.".to_owned()]);
        assert!(rig.pending_toast_threads().is_empty());
    }
}
#[tokio::test(start_paused = true)]
async fn a_skipped_question_does_not_reassign_an_older_approvals_queued_toast() {
    for cancel_approval in [true, false] {
        let rig = rig_with_chats();
        rig.listeners.supported.store(false, Ordering::SeqCst);
        rig.preferences(|view| view.preferences.events.question = false);
        rig.input.approval_state("code", Some(shell()), false);
        advance(0).await;
        if cancel_approval {
            rig.input.approval_state("code", None, false);
        }
        rig.input.approval_state("sub", Some(json!({ "id": "q-after-approval", "kind": "question", "surfaceSessionId": "code" })), false);
        advance(0).await;
        rig.listeners.supported.store(true, Ordering::SeqCst);
        rig.input.host_attached();
        advance(0).await;
        assert_eq!(rig.toasts().len(), usize::from(!cancel_approval), "a skipped question must preserve the original toast's cancellation");
    }
}
#[tokio::test(start_paused = true)]
async fn read_archived_and_working_transitions_clear_pending_hostless_deliveries() {
    let rig = rig();
    rig.phone("phone", DevicePreferences::default());
    rig.listeners.supported.store(false, Ordering::SeqCst);
    rig.listeners.desktop_active.store(true, Ordering::SeqCst);
    for id in ["read", "arch", "work", "keep"] {
        rig.answer(id, Ok(Some(done("Done."))));
    }
    rig.input.row(row_with("wait", "Wait", false, json!({ "messageCount": 2, "readMessageCount": 0 })));
    for (id, title) in [("read", "Read"), ("arch", "Archived"), ("work", "Working"), ("keep", "Keep")] {
        rig.input.row(row_with(id, title, true, json!({ "messageCount": 0, "readMessageCount": 0 })));
    }
    settle().await;
    for (id, title) in [("read", "Read"), ("arch", "Archived"), ("work", "Working"), ("keep", "Keep")] {
        rig.input.row(row_with(id, title, false, json!({ "messageCount": 2, "readMessageCount": 0 })));
    }
    rig.input.approval_state("wait", Some(shell()), false);
    advance(LEAD_FINISHED_MS + 50).await;

    assert!(rig.toasts().is_empty());
    assert!(rig.pushes().is_empty());
    assert_eq!(rig.pending_toast_threads(), ["arch", "keep", "read", "wait", "work"]);

    rig.input.row(row_with("read", "Read", false, json!({ "messageCount": 2, "readMessageCount": 2 })));
    rig.input.row(row_with("arch", "Archived", false, json!({ "messageCount": 2, "readMessageCount": 0, "archived": true })));
    rig.input.row(row_with("work", "Working", true, json!({ "messageCount": 2, "readMessageCount": 0 })));
    rig.input.row(row_with("wait", "Wait", false, json!({ "messageCount": 2, "readMessageCount": 2 })));
    settle().await;

    assert_eq!(rig.pending_toast_threads(), ["keep"], "read, archived, and working transitions drop stale pending deliveries");

    rig.listeners.supported.store(true, Ordering::SeqCst);
    rig.input.host_attached();
    advance(0).await;
    assert_eq!(rig.titles(), vec!["Keep".to_owned()]);
    assert!(rig.pending_toast_threads().is_empty(), "attaching a host leaves no stale pending deliveries behind");
    assert!(rig.engine.host_attached().is_empty());

    advance(DESKTOP_HOLD_MS).await;
    let mut pushed: Vec<(String, Event)> = rig.pushes().into_iter().map(|push| (push.thread_id, push.event)).collect();
    pushed.sort_by(|left, right| left.0.cmp(&right.0));
    assert_eq!(pushed, vec![("keep".to_owned(), Event::Finished), ("wait".to_owned(), Event::Approval)]);
}
#[tokio::test(start_paused = true)]
async fn first_catalog_observation_seeds_an_existing_blocked_goal_once() {
    let rig = rig();
    rig.phone("phone", DevicePreferences::default());
    let _follower = attach_initial_goal(&rig, None);
    rig.input.row(row("code", "Task", false));
    rig.input.row(row("code", "Task", false));
    advance(0).await;
    assert_eq!(rig.pushes().len(), 1);
    assert_eq!(rig.pushes()[0].event, Event::Question);
}
#[tokio::test(start_paused = true)]
async fn an_initial_goal_snapshot_cannot_overwrite_a_newer_change_or_deletion() {
    for deleted in [true, false] {
        let rig = rig();
        rig.phone("phone", DevicePreferences::default());
        let gate = Arc::new(AsyncGate::default());
        let follower = attach_initial_goal(&rig, Some(gate.clone()));
        rig.input.row(row("code", "Task", false));
        gate.entered.notified().await;
        if deleted {
            rig.input.row_gone("code");
        } else {
            follower.changed("code", None);
        }
        settle().await;
        gate.release.notify_one();
        advance(DESKTOP_HOLD_MS).await;
        assert!(rig.pushes().is_empty());
    }
}
#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "Test-only explicit Tokio watchdog or fixture clock; keep it independent of the product replay-time adapter.")]
async fn a_real_goal_subscription_seeds_existing_state_and_remains_live_after_binding() {
    use mixdog_core_goal::goal::{GoalConfig, GoalEnv, GoalRuntime};
    let dir = tempfile::tempdir().unwrap();
    let goals =
        Arc::new(GoalRuntime::new(GoalConfig::new(dir.path().to_string_lossy().into_owned()), GoalEnv::system(mixdog_rt::testing::tokens().durability_io)));
    goals.tool_create("code", "Finish the task".into(), None).await.unwrap();
    goals.tool_settle("code", "block", Some("Need a key".into())).await.unwrap();
    let mut rig = rig();
    rig.phone("phone", DevicePreferences::default());
    rig._notifier.follow_goals(goals.clone());
    rig.input.row(row("code", "Task", false));
    tokio::time::timeout(Duration::from_secs(10), async {
        while rig.pushes().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(rig.pushes().len(), 1, "no mutation was needed to discover the saved blocked goal");
    goals.tool_settle("code", "block", Some("Need another key".into())).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while rig.pushes().len() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(rig.pushes().len(), 2, "the binding retained its subscription");
    drop(rig);
    goals.close().await;
}

#[tokio::test(start_paused = true)]
async fn goal_follower_removes_revisions_for_gone_sessions() {
    let rig = rig();
    rig.phone("phone", DevicePreferences::default());
    let gate = Arc::new(AsyncGate::default());
    let follower = attach_initial_goal(&rig, Some(gate.clone()));

    rig.input.row(row("s1", "First", false));
    gate.entered.notified().await;
    rig.input.row(row("s2", "Second", false));
    assert_eq!(follower.revisions_held(), 2);

    rig.input.row_gone("s1");
    assert_eq!(follower.revisions_held(), 1, "deleted session leaves GoalFollower::revisions");
    follower.changed("s1", None);
    assert_eq!(follower.revisions_held(), 1, "cleared goal event does not re-insert a gone session");

    gate.release.notify_one();
    settle().await;
    assert_eq!(follower.revisions_held(), 1, "stale snapshot from before removal does not re-insert");

    rig.input.row_gone("s2");
    assert_eq!(follower.revisions_held(), 0, "all gone sessions removed from GoalFollower::revisions");
}

#[derive(Default)]
struct FakeSummaries {
    rows: Mutex<HashMap<String, Result<Option<ThreadSummary>, String>>>,
    reads: Mutex<Vec<String>>,
    gate: Mutex<Option<Arc<AsyncGate>>>,
}

#[async_trait]
impl ThreadSummaries for FakeSummaries {
    async fn summary(&self, session_id: &str) -> Result<Option<ThreadSummary>, String> {
        self.reads.lock().unwrap().push(session_id.to_owned());
        let gate = self.gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            gate.wait().await;
        }
        self.rows.lock().unwrap().get(session_id).cloned().unwrap_or(Ok(None))
    }
}

#[tokio::test(start_paused = true)]
async fn live_updates_win_over_a_late_seed_without_triggering_false_finish_or_cancelling_toasts() {
    let rig = rig();
    rig.phone("phone", DevicePreferences::default());
    rig.listeners.supported.store(false, Ordering::SeqCst);
    rig.listeners.desktop_active.store(true, Ordering::SeqCst);
    rig.answer("a", Ok(Some(done("Finished."))));
    let seed = rig.input.begin_seed();

    // Live turn starts and finishes unread before the late seed arrives.
    rig.input.row(row_with("a", "Live Title", true, json!({ "messageCount": 4, "readMessageCount": 4 })));
    settle().await;
    rig.input.row(row_with("a", "Live Title", false, json!({ "messageCount": 6, "readMessageCount": 4 })));
    advance(LEAD_FINISHED_MS + 50).await;

    // A stale seed claiming read == messageCount and an older title must neither cancel the queued toast nor drop the held push.
    seed.row(row_with("a", "Stale Title", false, json!({ "messageCount": 4, "readMessageCount": 4 })));
    // A late seed for an actively working session must never trigger an early completion.
    rig.answer("b", Ok(Some(done("Not done."))));
    rig.input.row(row("b", "Running", true));
    settle().await;
    seed.row(row("b", "Stale Idle", false));
    advance(LEAD_FINISHED_MS + 50).await;
    assert!(rig.answers.reads.lock().unwrap().iter().all(|id| id != "b"), "late idle seed must not end a live turn");

    // Reconnecting desktop receives the queued toast under the live title, and held phone push still fires.
    rig.listeners.supported.store(true, Ordering::SeqCst);
    rig.input.host_attached();
    advance(DESKTOP_HOLD_MS).await;
    assert_eq!(rig.titles(), vec!["Live Title".to_owned()]);
    assert_eq!(rig.pushes().len(), 1);
    assert_eq!(rig.pushes()[0].title, "Live Title");

    assert_eq!(rig.input.seed_touched_held(), 2);
    drop(seed);
    assert_eq!(rig.input.seed_touched_held(), 0, "dropping the seed releases temporary live-tracking state");
}

#[tokio::test(start_paused = true)]
async fn live_deletion_wins_over_a_late_seed_and_prevents_resurrection() {
    let rig = rig();
    rig.phone("phone", DevicePreferences::default());
    let follower = attach_initial_goal(&rig, None);
    let seed = rig.input.begin_seed();

    rig.input.row_gone("gone");
    seed.row(row("gone", "Deleted", false));
    advance(DESKTOP_HOLD_MS).await;

    assert!(rig.pushes().is_empty(), "deleted session must not trigger a goal push from a late seed");
    assert_eq!(follower.revisions_held(), 0, "deleted session must not re-enter GoalFollower");
    drop(seed);
    assert_eq!(rig.input.seed_touched_held(), 0);
}

#[tokio::test(start_paused = true)]
async fn a_seed_row_carrying_working_true_stays_quiet_and_never_triggers_a_spurious_finish() {
    let rig = rig();
    rig.answer("quiet", Ok(Some(done("Old."))));
    let seed = rig.input.begin_seed();
    seed.row(row("quiet", "Quiet", true));
    settle().await;
    rig.input.row(row("quiet", "Quiet", false));
    advance(STABILIZE_MS * 2).await;
    assert!(rig.toasts().is_empty());
    assert!(rig.answers.reads.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn immediate_wait_and_live_goal_resolve_unseeded_session_metadata_on_demand() {
    let rig = rig();
    rig.listeners.devices.lock().unwrap().push(PairedDevice {
        device_id: "phone".into(),
        view: PreferencesView {
            preferences: DevicePreferences::default(),
            overrides: vec![ConversationOverride { kind: TargetKind::Agent, id: "muted-bot".into(), setting: OverrideSetting::Muted { until: None } }],
        },
        foreground_thread: None,
    });
    rig.preferences(|view| {
        view.preferences.scope = Scope::Bots;
        view.overrides = vec![ConversationOverride { kind: TargetKind::Agent, id: "muted-bot".into(), setting: OverrideSetting::Muted { until: None } }];
    });
    let summaries = Arc::new(FakeSummaries::default());
    summaries.rows.lock().unwrap().insert("home".into(), Ok(Some(row_with("home", "", false, json!({ "agentHome": "secretary" })))));
    summaries.rows.lock().unwrap().insert("muted".into(), Ok(Some(row_with("muted", "", false, json!({ "agentHome": "muted-bot" })))));
    summaries
        .rows
        .lock()
        .unwrap()
        .insert("room".into(), Ok(Some(row_with("room", "기획 회의", false, json!({ "agentRoom": { "id": "r1", "name": "기획 회의" } })))));
    summaries.rows.lock().unwrap().insert("broken".into(), Err("store busy".into()));
    rig._notifier.set_summaries(summaries.clone());

    // A session already observed live needs no on-demand lookup.
    rig.input.row(row("cached", "Cached", false));
    rig.input.approval_state("cached", Some(json!({ "id": "a-cached", "kind": "approval" })), false);
    // Immediate approval on unseeded bot home chat resolves bot name and passes Scope::Bots.
    rig.input.approval_state("home", Some(shell()), false);
    // Immediate approval on unseeded muted bot is suppressed by its Agent override on both PC and phone.
    rig.input.approval_state("muted", Some(json!({ "id": "a-muted", "kind": "approval" })), false);
    // Immediate sub-agent question docked into unseeded room resolves room name and passes Scope::Bots.
    rig.input.approval_state("sub", Some(json!({ "id": "a-room", "kind": "question", "surfaceSessionId": "room" })), false);
    // Immediate live blocked goal on unseeded session resolves its title and fields.
    rig.input.goal_state("room", Some("g1:blocked:input".into()));
    // Lookup failure degrades cleanly to default title instead of dropping the wait notification.
    rig.input.approval_state("broken", Some(json!({ "id": "a-broken", "kind": "approval" })), false);
    advance(0).await;

    assert_eq!(rig.titles(), vec!["기획 회의 · 답변을 기다리고 있습니다.".to_owned(), "비서 · 승인을 기다리고 있습니다.".to_owned()]);
    assert!(rig.pushes().iter().any(|push| push.thread_id == "room" && push.title == "기획 회의" && push.event == Event::Question));
    assert!(rig.pushes().iter().any(|push| push.thread_id == "broken" && push.title == DEFAULT_TITLE && push.event == Event::Approval));
    assert!(!rig.pushes().iter().any(|push| push.thread_id == "muted"), "muted bot wait stays silent");
    assert!(rig.log.lock().unwrap().iter().any(|line| line.contains("row broken lookup failed: store busy")));
    let reads = summaries.reads.lock().unwrap();
    assert!(!reads.iter().any(|id| id == "cached"), "cached live row should not trigger on-demand lookup");
    assert_eq!(reads.iter().filter(|id| id.as_str() == "home").count(), 1, "origin == target shares one lookup");
}

#[tokio::test(start_paused = true)]
async fn clearing_or_deleting_while_on_demand_summary_lookup_is_in_flight_cancels_delivery() {
    for deleted in [false, true] {
        let rig = rig();
        rig.phone("phone", DevicePreferences::default());
        let gate = Arc::new(AsyncGate::default());
        let summaries = Arc::new(FakeSummaries::default());
        summaries.rows.lock().unwrap().insert("code".into(), Ok(Some(row("code", "Fix", false))));
        *summaries.gate.lock().unwrap() = Some(gate.clone());
        rig._notifier.set_summaries(summaries);

        rig.input.approval_state("code", Some(shell()), false);
        gate.entered.notified().await;
        if deleted {
            rig.input.row_gone("code");
        } else {
            rig.input.approval_state("code", None, false);
        }
        settle().await;
        gate.release.notify_one();
        advance(DESKTOP_HOLD_MS).await;

        assert!(rig.toasts().is_empty());
        assert!(rig.pushes().is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn uncached_session_child_work_starting_and_settling_before_row_arrival_still_notifies() {
    let rig = rig();
    rig.answer("lead", Ok(Some(done("Done."))));
    rig.answer("arch", Ok(Some(done("Done."))));
    let summaries = Arc::new(FakeSummaries::default());
    summaries.rows.lock().unwrap().insert("lead".into(), Ok(Some(row("lead", "Background Lead", false))));
    summaries.rows.lock().unwrap().insert("arch".into(), Ok(Some(row_with("arch", "Archived Lead", false, json!({ "archived": true })))));
    rig._notifier.set_summaries(summaries);

    let worker = |owner: &str, status: &str| json!({ "tag": "t", "sessionId": format!("w-{owner}"), "ownerSessionId": owner, "status": status });
    rig.input.agent_pool(vec![worker("lead", "running"), worker("arch", "running")]);
    settle().await;
    rig.input.agent_pool(vec![worker("lead", "done"), worker("arch", "done")]);
    advance(STABILIZE_MS + 50).await;

    assert_eq!(rig.titles(), vec!["Background Lead".to_owned()]);
    assert!(rig.answers.reads.lock().unwrap().iter().all(|id| id != "arch"), "archived uncached owner stays silent");
}

#[tokio::test(start_paused = true)]
async fn uncached_pool_settlement_recovers_on_next_idle_row_after_transient_lookup_error_and_clears_on_delete() {
    let rig = rig();
    rig.answer("recover", Ok(Some(done("Done."))));
    rig.answer("deleted", Ok(Some(done("Done."))));
    let summaries = Arc::new(FakeSummaries::default());
    summaries.rows.lock().unwrap().insert("recover".into(), Err("busy".into()));
    summaries.rows.lock().unwrap().insert("deleted".into(), Err("busy".into()));
    rig._notifier.set_summaries(summaries);

    let worker = |owner: &str, status: &str| json!({ "tag": "t", "sessionId": format!("w-{owner}"), "ownerSessionId": owner, "status": status });
    rig.input.agent_pool(vec![worker("recover", "running"), worker("deleted", "running")]);
    settle().await;
    rig.input.agent_pool(vec![worker("recover", "done"), worker("deleted", "done")]);
    settle().await;

    rig.input.row(row("recover", "Recovered", false));
    rig.input.row_gone("deleted");
    rig.input.row(row("deleted", "Recreated", false));
    advance(STABILIZE_MS + 50).await;

    assert_eq!(rig.titles(), vec!["Recovered".to_owned()]);
    assert!(rig.answers.reads.lock().unwrap().iter().all(|id| id != "deleted"), "deletion clears deferred pool settlement");
}
