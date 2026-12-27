//! The notifier over fakes: the feed's streams are channels the test sends on, the toast sink records what it is given.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use mixdog_core_domains::notify::decision::DevicePreferences;
use mixdog_protocol::ThreadSummary;
use serde_json::{Value, json};

use super::*;
use crate::link_machine::ModelLogin;

#[derive(Default)]
struct Sink {
    shown: Mutex<Vec<HostNotificationShowParams>>,
    closed: Mutex<Vec<String>>,
}

impl NotifySink for Sink {
    fn supported(&self) -> bool {
        true
    }
    fn show(&self, params: HostNotificationShowParams) -> Result<(), String> {
        self.shown.lock().unwrap().push(params);
        Ok(())
    }
    fn close(&self, connection_id: &str) {
        self.closed.lock().unwrap().push(connection_id.to_owned());
    }
}

struct Prefs {
    view: Mutex<PreferencesView>,
    /// While set, the preferences cannot be read.
    unreadable: AtomicBool,
    reads: Mutex<u32>,
}

impl NotifyPrefs for Prefs {
    fn view(&self) -> Result<PreferencesView, String> {
        *self.reads.lock().unwrap() += 1;
        if self.unreadable.load(Ordering::SeqCst) {
            return Err("the settings file is locked".into());
        }
        Ok(self.view.lock().unwrap().clone())
    }
}

#[derive(Default)]
struct Focus {
    window: AtomicBool,
    session: Mutex<Option<String>>,
}

impl WindowFocusSource for Focus {
    fn is_foreground(&self, _connection_id: &str) -> bool {
        self.window.load(Ordering::SeqCst)
    }
    fn session_on_screen(&self, _connection_id: &str, session_id: &str) -> bool {
        self.window.load(Ordering::SeqCst) && self.session.lock().unwrap().as_deref() == Some(session_id)
    }
}

struct Texts;

impl NotifyTexts for Texts {
    fn approval_waiting(&self) -> String {
        "Waiting for your approval.".into()
    }
    fn turn_failed(&self) -> String {
        "The turn stopped with an error.".into()
    }
    fn lost_title(&self) -> String {
        "{{name}} disconnected".into()
    }
    fn lost_reconnecting(&self) -> String {
        "Reconnecting.".into()
    }
    fn lost_stopped(&self) -> String {
        "Stopped.".into()
    }
    fn restored_title(&self) -> String {
        "{{name}} is back".into()
    }
    fn restored_body(&self) -> String {
        "Connected again.".into()
    }
    fn attachment_label(&self, kind: AttachmentKind) -> String {
        match kind {
            AttachmentKind::Image => "Bild".into(),
            AttachmentKind::Video => "Video".into(),
            AttachmentKind::File => "Datei".into(),
        }
    }
}

/// The server's answers: one per session, `None` while pending; counts the reads.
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

fn done(text: &str) -> FinalAnswer {
    FinalAnswer { id: json!("turn"), at: i64::MAX, status: FinalAnswerStatus::Done, text: text.into(), reacted: false, requester: Requester::User }
}

struct Rig {
    sink: Arc<Sink>,
    prefs: Arc<Prefs>,
    focus: Arc<Focus>,
    answers: Arc<Answers>,
    sessions: watch::Sender<Vec<SessionSummaryLite>>,
    agent_pool: watch::Sender<Vec<AgentRowLite>>,
    approvals: watch::Sender<Vec<PendingApproval>>,
    view: watch::Sender<LinkViewState>,
    _notifier: ServerNotifier,
}

fn rig_named(name: &str) -> Rig {
    rig_holding(name, Vec::new())
}

fn rig_holding(name: &str, held: Vec<PendingApproval>) -> Rig {
    let sink = Arc::new(Sink::default());
    let prefs = Arc::new(Prefs {
        view: Mutex::new(PreferencesView { preferences: DevicePreferences::default(), overrides: Vec::new() }),
        unreadable: AtomicBool::new(false),
        reads: Mutex::new(0),
    });
    let focus = Arc::new(Focus::default());
    let answers = Arc::new(Answers::default());
    let (sessions, sessions_rx) = watch::channel(Vec::new());
    let (agent_pool, pool_rx) = watch::channel(Vec::new());
    let (approvals, approvals_rx) = watch::channel(held);
    let (view, view_rx) = watch::channel(link(LinkState::Connected));
    let env = NotifierEnv {
        connection_id: "srv".into(),
        server_name: name.into(),
        sink: sink.clone(),
        prefs: prefs.clone(),
        focus: focus.clone(),
        texts: Arc::new(Texts),
    };
    let notifier = ServerNotifier::start(
        env,
        NotifierSources { sessions: sessions_rx, agent_pool: pool_rx, approvals: approvals_rx, view: view_rx, answers: answers.clone() },
    );
    Rig { sink, prefs, focus, answers, sessions, agent_pool, approvals, view, _notifier: notifier }
}

fn rig() -> Rig {
    rig_named("Build box")
}

impl Rig {
    fn shown(&self) -> Vec<HostNotificationShowParams> {
        self.sink.shown.lock().unwrap().clone()
    }
}

fn link(state: LinkState) -> LinkViewState {
    LinkViewState { connection_id: "srv".into(), state, rtt_ms: None, terminals_available: true, model_login: ModelLogin::Pc }
}

fn lost(terminal: bool) -> LinkState {
    LinkState::Lost { terminal, code: "c".into(), message: "m".into(), settings_required: false }
}

fn reconnecting() -> LinkState {
    LinkState::Reconnecting { attempt: 1, next_retry_at_ms: None, countdown_ms: None }
}

fn row_with(id: &str, title: &str, working: bool, extra: Value) -> SessionSummaryLite {
    let mut fields = json!({
        "id": id, "preview": "", "title": title, "updatedAt": 0, "messageCount": 0, "cwd": "", "classification": null,
        "projectPath": null, "working": working
    });
    fields.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    let summary: ThreadSummary = serde_json::from_value(fields).unwrap();
    SessionSummaryLite {
        id: id.into(),
        title: title.into(),
        preview: summary.preview.clone(),
        running: working,
        updated_at: 0,
        activity_at: 0,
        message_count: 0,
        archived: false,
        agent_session: false,
        awaiting_approval: false,
        awaiting_question: false,
        agent_home: None,
        summary,
    }
}

fn row(id: &str, title: &str, working: bool) -> SessionSummaryLite {
    row_with(id, title, working, json!({}))
}

fn approval(session: &str, key: &str, kind: ApprovalKind, order: u64) -> PendingApproval {
    PendingApproval { request_id: RequestId::String(key.into()), session_id: session.into(), kind, requested_at: 0, order, replay: false }
}

async fn settle() {
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
}

/// A baseline roster, then the turn of `id` ends.
async fn finish_turn(rig: &Rig, id: &str, title: &str) {
    rig.sessions.send(vec![row(id, title, true)]).unwrap();
    settle().await;
    rig.sessions.send(vec![row(id, title, false)]).unwrap();
    settle().await;
}

#[tokio::test(start_paused = true)]
async fn approval_start_only() {
    let rig = rig();
    rig.sessions.send(vec![row("a", "Deploy", true)]).unwrap();
    settle().await;
    rig.approvals.send(vec![approval("a", "ap1", ApprovalKind::Tool, 1)]).unwrap();
    settle().await;
    let shown = rig.shown();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].title, "Build box · Deploy");
    assert_eq!(shown[0].body, "Waiting for your approval.");
    assert_eq!(shown[0].thread_id.as_ref().map(|id| id.as_str()), Some("a"));
    // A second request queued behind the one shown waits its turn; it is told when it is the one shown.
    rig.approvals.send(vec![approval("a", "ap1", ApprovalKind::Tool, 1), approval("a", "ap2", ApprovalKind::Question, 2)]).unwrap();
    settle().await;
    assert_eq!(rig.shown().len(), 1);
    rig.approvals.send(vec![approval("a", "ap2", ApprovalKind::Question, 2)]).unwrap();
    settle().await;
    assert_eq!(rig.shown().len(), 2);
    // The link drops (the held list empties) and the server holds the same request again, marked a replay: told once.
    rig.approvals.send(Vec::new()).unwrap();
    settle().await;
    rig.approvals.send(vec![PendingApproval { replay: true, ..approval("a", "ap2", ApprovalKind::Question, 2) }]).unwrap();
    settle().await;
    assert_eq!(rig.shown().len(), 2);
    // Browser and computer requests are told by their own dialogs.
    rig.approvals.send(vec![approval("b", "br1", ApprovalKind::Browser, 1), approval("c", "pc1", ApprovalKind::Computer, 1)]).unwrap();
    settle().await;
    assert_eq!(rig.shown().len(), 2);
}

async fn advance(ms: u64) {
    settle().await;
    tokio::time::advance(Duration::from_millis(ms)).await;
    settle().await;
}
#[tokio::test(start_paused = true)]
async fn final_answer_once() {
    let rig = rig();
    rig.answers.by_session.lock().unwrap().insert("a".into(), Ok(Some(done("**Done** with the fix."))));
    finish_turn(&rig, "a", "Fix the build").await;
    advance(LEAD_FINISHED_MS + 50).await;
    let shown = rig.shown();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].title, "Build box · Fix the build");
    assert_eq!(shown[0].body, "Done with the fix.");
    assert_eq!(shown[0].thread_id.as_ref().map(|id| id.as_str()), Some("a"));
    assert_eq!(shown[0].connection_id.as_deref(), Some("srv"));
    assert_eq!(shown[0].label.as_deref(), Some("Build box"));
    // The same roster again, and a later idle one, tell nothing more.
    rig.sessions.send(vec![row("a", "Fix the build", false)]).unwrap();
    advance(STABILIZE_MS * 2).await;
    assert_eq!(rig.shown().len(), 1);
    assert_eq!(rig.answers.reads.lock().unwrap().len(), 1);
}
#[tokio::test(start_paused = true)]
async fn a_failed_turn_is_an_error_notification_when_errors_are_on() {
    let rig = rig();
    {
        let mut view = rig.prefs.view.lock().unwrap();
        view.preferences.events.error = true;
    }
    let mut failed = done("");
    failed.status = FinalAnswerStatus::Failed;
    rig.answers.by_session.lock().unwrap().insert("a".into(), Ok(Some(failed)));
    finish_turn(&rig, "a", "Broken").await;
    advance(LEAD_FINISHED_MS + 50).await;
    let shown = rig.shown();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].body, "The turn stopped with an error.");
    assert_eq!(shown[0].sound.as_deref(), Some(ToastStyle::SOUND));
}
