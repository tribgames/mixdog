//! The core's stop against a turn that is about to start, a compaction that is due and the messages that wait in the queue,
//! through the directory's own shutdown and the sessions' close at the exit.

use std::sync::Arc;
use std::sync::Mutex;

use mixdog_agent::interrupt::AbortReason;
use mixdog_core_api::CoreError;
use mixdog_core_api::ThreadHandle;
use mixdog_core_goal::goal::hooks::GoalViewHooks;
use mixdog_protocol::ThreadId;
use mixdog_store::schema::blob::Slot;
use mixdog_store::schema::record::QueueAction;
use mixdog_store::schema::record::QueueRecord;
use mixdog_store::schema::record::Record;
use mixdog_store::schema::record::RunPhase;
use mixdog_tools::exec::TaskNotifier;
use serde_json::Value;
use serde_json::json;

use super::BusyHold;
use super::CoreWork;
use super::SessionDirectory;
use super::SessionHandle;
use super::close::SessionClose;
use super::control::Ctl;
use super::seams::RunOutcome;
use super::testing::Rig;
use super::testing::awaiting;
use super::testing::lock;
use super::tests::idle;
use super::tests::request;
use super::tests::start_thread;
use super::tests::turn;
use crate::eventually_on;

/// The stop of an exiting core.
const EXIT: &str = "no live session clients";

/// Each run's input and, for one that was aborted, why.
type Ran = Arc<Mutex<Vec<(String, Option<AbortReason>)>>>;

/// Runs that wait for their abort when `held` names their input, and complete at once otherwise.
fn script(rig: &Rig, held: &'static [&'static str]) -> Ran {
    let ran = Ran::default();
    let runs = ran.clone();
    rig.set_script(Arc::new(move |run| {
        let runs = runs.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let input = run
                .input_body
                .pointer("/meta/source")
                .and_then(Value::as_str)
                .map_or_else(|| serde_json::to_value(&run.input.prompt).expect("a prompt").as_str().unwrap_or_default().to_owned(), str::to_owned);
            let waits = held.contains(&input.as_str());
            if waits {
                run.cancel.cancelled().await;
            }
            lock(&runs).push((input, waits.then(|| run.signal.close_reason())));
            if waits { RunOutcome::Interrupted } else { RunOutcome::Completed(Default::default()) }
        })
    }));
    ran
}

fn close_of(directory: &Arc<SessionDirectory>) -> SessionClose {
    let providers = Arc::new(mixdog_ai::registry::providers::ProviderRegistry::new(Arc::new(super::testing::NoProviders)));
    SessionClose::new(directory.clone(), providers, Arc::new(super::testing::NoShells), Arc::new(mixdog_tools::fs::ReadState::new(None)))
}

/// The sessions' close at the exit, told apart from what the shutdown did before it.
struct Exiting {
    close: SessionClose,
    directory: std::sync::Weak<SessionDirectory>,
    entered: std::sync::mpsc::Sender<()>,
}

#[async_trait::async_trait]
impl super::directory::ExitClose for Exiting {
    async fn close_on_exit(&self, thread: &ThreadId, reason: &str) {
        // What an agent the teardown just ended reports to its Lead.
        if let Some(directory) = self.directory.upgrade() {
            let told = "<task-notification>\n<task-id>task-cut</task-id>\n<status>cancelled</status>\n</task-notification>";
            directory.finished(thread, "agent", "task-cut", "cancelled", told.to_owned()).await;
        }
        let _ = self.entered.send(());
        self.close.close_on_exit(thread, reason).await;
    }
}

/// The core's lifecycle at a confirmed stop: it aborts what the sessions have registered, before the shutdown.
#[derive(Clone, Default)]
struct Registered(Arc<Mutex<Vec<(Arc<()>, Box<dyn Fn() + Send + Sync>)>>>);

struct Registration(Registered, Arc<()>);

impl Registered {
    fn confirmed_stop(&self) {
        lock(&self.0).iter().for_each(|(_, abort)| abort());
    }
}

impl CoreWork for Registered {
    fn busy(&self, _: &ThreadId, _: &str) -> Box<dyn BusyHold> {
        Box::new(self.clone())
    }
}

impl BusyHold for Registered {
    fn run(&self, abort: Box<dyn Fn() + Send + Sync>) -> Box<dyn Send + Sync> {
        let key = Arc::new(());
        lock(&self.0).push((key.clone(), abort));
        Box::new(Registration(self.clone(), key))
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        lock(&self.0.0).retain(|(key, _)| !Arc::ptr_eq(key, &self.1));
    }
}

fn exiting(rig: &Rig) -> (Arc<SessionDirectory>, std::sync::mpsc::Receiver<()>) {
    exiting_counting(rig, Arc::new(super::NoCoreWork))
}

/// [`exiting`], with the sessions' work registered in `work`.
fn exiting_counting(rig: &Rig, work: Arc<dyn CoreWork>) -> (Arc<SessionDirectory>, std::sync::mpsc::Receiver<()>) {
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.core_work = work;
    let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
    let (entered, closing) = std::sync::mpsc::channel();
    let exit = Exiting { close: close_of(&directory), directory: Arc::downgrade(&directory), entered };
    directory.set_exit_close(Arc::new(exit)).map_err(|_| "bound").expect("bound once");
    (directory, closing)
}

/// The next start that reaches `fence` waits there until the shutdown is at the sessions' own close.
fn hold_start_at(handle: &SessionHandle, fence: &'static str, closing: std::sync::mpsc::Receiver<()>) -> Arc<tokio::sync::Notify> {
    let reached = Arc::new(tokio::sync::Notify::new());
    let (told, closing) = (reached.clone(), Mutex::new(Some(closing)));
    *lock(&handle.cell.start_fences) = Some(Arc::new(move |at| {
        if at == fence
            && let Some(closing) = lock(&closing).take()
        {
            told.notify_one();
            closing.recv_timeout(std::time::Duration::from_secs(30)).expect("the shutdown reaches the sessions' close");
        }
    }));
    reached
}

/// The confirmed stop lands on the next start, right before its start gate.
fn confirmed_stop_at_start(handle: &SessionHandle, work: Registered) -> Arc<tokio::sync::Notify> {
    let landed = Arc::new(tokio::sync::Notify::new());
    let told = landed.clone();
    *lock(&handle.cell.start_fences) = Some(Arc::new(move |at| {
        if at == "check" {
            work.confirmed_stop();
            told.notify_one();
        }
    }));
    landed
}

/// The queue the store holds: what a start after a crash here would find.
fn stored_queue(rig: &Rig, id: &ThreadId) -> Vec<(String, Value)> {
    let mut queue: Vec<(String, Value)> = Vec::new();
    for (_, record) in rig.store.records(id) {
        let Record::Queue(record) = record else { continue };
        let qid = record.qid.as_str().to_owned();
        match (record.action, record.entry) {
            (QueueAction::Enqueue, Some(Slot::Inline(entry))) => queue.push((qid, entry)),
            (QueueAction::Dequeue, _) => queue.retain(|(queued, _)| *queued != qid),
            (_, Some(Slot::Inline(entry))) => queue.iter_mut().filter(|(queued, _)| *queued == qid).for_each(|(_, held)| *held = entry.clone()),
            _ => {}
        }
    }
    queue
}

fn runs_begun(rig: &Rig, id: &ThreadId) -> usize {
    rig.store.records(id).iter().filter(|(_, record)| matches!(record, Record::Run(run) if run.phase == RunPhase::Started)).count()
}

async fn stop(directory: &SessionDirectory) {
    awaiting(|| "the core's stop".to_owned(), directory.shutdown_for(EXIT)).await;
}

/// The next start over the same records, its session resumed by a client.
async fn resumed(rig: &Rig, id: &ThreadId) -> (SessionDirectory, Arc<SessionHandle>) {
    let next = SessionDirectory::new(rig.deps());
    let handle = next.open_handle(id, &super::tests::connection()).await.expect("reopen");
    handle.request(request("thread/resume", json!({ "threadId": id, "window": { "lastItems": 10 } }), "op-resume")).await.expect("resume");
    (next, handle)
}

/// A prompt whose turn had not started when the core stopped never starts there, and its sender hears so.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_prompt_about_to_start_as_the_core_stops_is_refused() {
    let rig = Rig::new();
    let ran = script(&rig, &["hi"]);
    let (directory, closing) = exiting(&rig);
    let handle = start_thread(&directory).await;
    let reached = hold_start_at(&handle, "read", closing);
    let (sender, id) = (handle.clone(), handle.id.clone());
    let asked = tokio::spawn(async move {
        sender.request(request("turn/start", json!({ "threadId": sender.id, "opId": "op-1", "input": { "prompt": "hi" } }), "op-1")).await
    });
    awaiting(|| "the start".to_owned(), reached.notified()).await;
    stop(&directory).await;
    let answer = awaiting(|| "the sender's answer".to_owned(), asked).await.expect("joined");
    assert!(matches!(answer, Err(CoreError::ThreadClosing { .. })), "{:?}", answer.err());
    assert_eq!((lock(&ran).len(), runs_begun(&rig, &id)), (0, 0));
}

/// A message on its way from the queue to its turn when the core stops is still queued, once, and the next start runs it once:
/// whether the shutdown finds it there, or the confirmed stop before it, when the session has no run to abort.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_queued_message_about_to_start_as_the_core_stops_waits_for_the_next_start() {
    for confirmed in [false, true] {
        let rig = Rig::new();
        let ran = script(&rig, &["first"]);
        let work = Registered::default();
        let (directory, closing) = exiting_counting(&rig, Arc::new(work.clone()));
        let handle = start_thread(&directory).await;
        turn(&handle, "first", "op-1").await;
        eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
        turn(&handle, "second", "op-2").await;
        let waiting = stored_queue(&rig, &handle.id);
        assert_eq!(waiting.len(), 1);
        let reached = if confirmed { confirmed_stop_at_start(&handle, work) } else { hold_start_at(&handle, "read", closing) };
        // The turn ahead of it ends as a turn that failed does: the queue goes on.
        let run = handle.cell.run.load_full().expect("a run");
        let gave_up = mixdog_agent::cancel::Abort::close_session(handle.id.as_str(), "watchdog");
        handle.cell.abort(&run.turn, &gave_up).expect("aborted");
        awaiting(|| format!("the second start, confirmed: {confirmed}"), reached.notified()).await;
        stop(&directory).await;
        assert_eq!(stored_queue(&rig, &handle.id), waiting, "confirmed: {confirmed}: neither lost, nor changed, nor joined by the exit's own notices");
        assert_eq!(runs_begun(&rig, &handle.id), 1, "confirmed: {confirmed}");

        let (next, reopened) = resumed(&rig, &handle.id).await;
        eventually_on!(&[&reopened.cell.stepped], || (lock(&ran).len() == 2 && !reopened.cell.busy.load(std::sync::atomic::Ordering::SeqCst)).then_some(()))
            .await;
        stop(&next).await;
        assert_eq!(lock(&ran).iter().map(|(input, _)| input.as_str()).collect::<Vec<_>>(), ["first", "second"]);
        assert!(stored_queue(&rig, &handle.id).is_empty());
    }
}

/// A Goal's turn that is about to start as the core stops does not start; one that had passed the start gate ends as the core's
/// stop ends a turn. Either way the Goal stays active.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_goal_turn_about_to_start_as_the_core_stops_leaves_the_goal_active() {
    for (fence, ends) in [("read", vec![]), ("gate", vec![("goal-continuation".to_owned(), Some(AbortReason::CoreStop))])] {
        let rig = Rig::new();
        let ran = script(&rig, &["goal-continuation"]);
        let (directory, closing) = exiting(&rig);
        let handle = start_thread(&directory).await;
        let reached = hold_start_at(&handle, fence, closing);
        rig.goals.goal_control(&handle.id, json!({ "action": "create", "objective": "Ship it" })).await.expect("a goal");
        awaiting(|| format!("the Goal's start at {fence}"), reached.notified()).await;
        stop(&directory).await;
        assert_eq!(*lock(&ran), ends, "{fence}");
        let goal = rig.goals.goal_status(&handle.id).await.expect("read").expect("a goal");
        assert_eq!(goal.get("status"), Some(&json!("active")), "{fence}: {goal:?}");
        assert!(stored_queue(&rig, &handle.id).is_empty(), "{fence}: the next start decides the continuation");
    }
}

/// The compaction the model scheduled for its turn's end does not start behind the core's stop, nor in a closed session.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_due_compaction_starts_neither_as_the_core_stops_nor_in_a_closed_session() {
    for closed in [false, true] {
        let rig = Rig::new();
        script(&rig, &["work"]);
        let (directory, _closing) = exiting(&rig);
        let handle = start_thread(&directory).await;
        turn(&handle, "work", "op-1").await;
        eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
        handle.request(request("thread/compact/schedule", json!({ "threadId": handle.id, "opId": "op-c" }), "op-c")).await.expect("scheduled");
        if closed {
            let (taken, took) = tokio::sync::oneshot::channel();
            handle.cell.deliver(Ctl::Closed(taken));
            let run = handle.cell.run.load_full().expect("a run");
            handle.cell.abort(&run.turn, &mixdog_agent::cancel::Abort::close_session(handle.id.as_str(), "switch")).expect("aborted");
            let _ = awaiting(|| "the close".to_owned(), took).await;
        }
        stop(&directory).await;
        assert!(lock(&rig.compaction.calls).is_empty(), "closed: {closed}: {:?}", lock(&rig.compaction.calls));
    }
}

/// Only the core's exit leaves the queue: the session left for another one, and the closed one, drop what waits as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_session_closed_or_left_drops_what_waits() {
    for tombstone in [false, true] {
        let rig = Rig::new();
        script(&rig, &["work"]);
        let (directory, _closing) = exiting(&rig);
        let handle = start_thread(&directory).await;
        turn(&handle, "work", "op-1").await;
        eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
        turn(&handle, "after", "op-2").await;
        assert_eq!(stored_queue(&rig, &handle.id).len(), 1);
        let close = close_of(&directory);
        assert!(if tombstone { close.close(handle.id.as_str(), "manual").await } else { close.detach(handle.id.as_str(), "switch", false).await });
        assert!(stored_queue(&rig, &handle.id).is_empty(), "tombstone: {tombstone}");
        stop(&directory).await;
    }
}

/// A session with nothing but a message that waits is no empty scratch session: the exit keeps both, and tombstones the empty one.
/// The message was left by an earlier core and nobody opened its session since.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_exit_tombstones_a_scratch_session_only_when_no_message_waits_in_it() {
    for waits in [true, false] {
        let rig = Rig::new();
        let earlier = SessionDirectory::new(rig.deps());
        let id = start_thread(&earlier).await.id.clone();
        stop(&earlier).await;
        if waits {
            let entry = Some(Slot::Inline(json!({ "message": "wait for me", "priority": "next", "enqueuedAt": 1 })));
            let qid = mixdog_store::schema::bounded::Text::try_from("queued_1").expect("short");
            rig.store.append_record(&id, Record::Queue(QueueRecord { qid, action: QueueAction::Enqueue, reason: None, op: None, entry }));
        }
        let waiting = stored_queue(&rig, &id);
        let (directory, _closing) = exiting(&rig);
        directory.open_handle(&id, &super::tests::connection()).await.expect("reopen");
        stop(&directory).await;
        let closed = rig.store.records(&id).iter().any(|(_, record)| {
            matches!(record, Record::Meta(meta) if matches!(&meta.change, Slot::Inline(change) if change.set.get("closed") == Some(&json!(true))))
        });
        assert_eq!((closed, stored_queue(&rig, &id)), (!waits, waiting), "waits: {waits}");
    }
}
