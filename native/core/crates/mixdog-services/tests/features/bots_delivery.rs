//! The delivery of routine results and task reports into agent home threads: a queue file, a clock, a thread store, a live
//! surface that records wakes and can refuse them, and a retry timer the test fires by hand.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use mixdog_services::bots::delivery::env::{
    DeliveryConfig, HomeAgent, HomeDirectory, HomeThreads, LiveSlot, Presence, RetryTimer, RoomRelay, ThreadSnapshot, WakeFollow,
};
use mixdog_services::bots::delivery::home::{AgentHomeDelivery, TaskReport};
use mixdog_services::bots::delivery::queue::{Handoffs, QUEUE_CAPS, RoutineResultQueue};
use mixdog_services::bots::delivery::rows::message_id_of;
use mixdog_services::bots::live::{LiveSurface, WakeOptions, WakeTurn};
use mixdog_services::bots::state_json::StateJson;
use mixdog_services::bots::{DeliveryItem, RoutineKind};
use mixdog_services::scheduler::Clock;
use serde_json::{Value, json};
use tokio::sync::oneshot;

const T0: i64 = 1_800_000_000_000;
const CRITIC: &str = "sess_home_critic";
const LEAD: &str = "sess_home_lead";

struct FixedClock(Mutex<i64>);
impl Clock for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(*self.0.lock().unwrap()).unwrap()
    }
}

struct NoHandoffs;
impl Handoffs for NoHandoffs {
    fn note(&self, _: &Value) {}
    fn end(&self, _: &str) {}
}

#[derive(Default)]
struct Ctl {
    busy: bool,
    refuse: u64,
    presence: BTreeMap<String, Presence>,
    home_agents: BTreeMap<String, HomeAgent>,
    mixy_exists: bool,
    /// The user's bot handoff limit.
    round_cap: u32,
}

#[derive(Default)]
struct World {
    ctl: Mutex<Ctl>,
    /// Home thread id -> its messages; no entry is a thread that does not exist yet.
    threads: Mutex<BTreeMap<String, Vec<Value>>>,
    wakes: Mutex<Vec<Value>>,
    turns: Mutex<VecDeque<oneshot::Sender<String>>>,
    retries: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
    scheduled: Mutex<Vec<u64>>,
}

struct Threads(Arc<World>);
#[async_trait]
impl HomeThreads for Threads {
    async fn load(&self, id: &str) -> Result<Option<ThreadSnapshot>, String> {
        Ok(self.0.threads.lock().unwrap().get(id).map(|messages| ThreadSnapshot { closed: false, messages: messages.clone() }))
    }
    async fn append(&self, id: &str, rows: Vec<Value>, _: Option<i64>) -> Result<(), String> {
        self.0.threads.lock().unwrap().get_mut(id).ok_or("no thread")?.extend(rows);
        Ok(())
    }
    fn turn_in_flight(&self, _: &str) -> bool {
        self.0.ctl.lock().unwrap().busy
    }
    async fn session_deleted(&self, _: &str) -> bool {
        false
    }
}

struct Directory(Arc<World>);
#[async_trait]
impl HomeDirectory for Directory {
    async fn agent_presence(&self, agent_id: &str) -> Presence {
        self.0.ctl.lock().unwrap().presence.get(agent_id).copied().unwrap_or(Presence::Unknown)
    }
    async fn room_presence(&self, _: &str) -> Presence {
        Presence::Unknown
    }
    async fn home_agent(&self, agent_id: &str) -> HomeAgent {
        self.0.ctl.lock().unwrap().home_agents.get(agent_id).copied().unwrap_or(HomeAgent::Bot)
    }
    async fn mixy_exists(&self) -> bool {
        self.0.ctl.lock().unwrap().mixy_exists
    }
}

struct Live(Arc<World>);
#[async_trait]
impl LiveSurface for Live {
    fn busy(&self, _: &str) -> bool {
        false
    }
    async fn notice(&self, _: &str, _: Value) -> Result<bool, String> {
        Ok(true)
    }
    async fn wake(&self, session_id: &str, prompt: &str, options: WakeOptions) -> Result<Option<WakeTurn>, String> {
        self.0.wakes.lock().unwrap().push(json!({"session": session_id, "prompt": prompt, "id": options.id, "hop": options.hop, "run": options.run}));
        {
            let mut ctl = self.0.ctl.lock().unwrap();
            if ctl.refuse > 0 {
                ctl.refuse -= 1;
                return Ok(None);
            }
        }
        let (settle, settled) = oneshot::channel();
        self.0.turns.lock().unwrap().push_back(settle);
        Ok(Some(WakeTurn { settled }))
    }
}

struct NoRooms;
#[async_trait]
impl RoomRelay for NoRooms {
    async fn relay(&self, session_id: &str, _: &str, _: WakeOptions, _: WakeFollow) -> Result<Option<WakeTurn>, String> {
        panic!("no room member here: {session_id}")
    }
}

struct Retries(Arc<World>);
impl RetryTimer for Retries {
    fn arm(&self, delay: Duration, fire: Box<dyn FnOnce() + Send>) {
        self.0.scheduled.lock().unwrap().push(delay.as_millis() as u64);
        self.0.retries.lock().unwrap().push(fire);
    }
}

struct Rig {
    world: Arc<World>,
    clock: Arc<FixedClock>,
    dir: tempfile::TempDir,
    delivery: Arc<AgentHomeDelivery>,
    queue: Arc<RoutineResultQueue>,
}

fn build(world: &Arc<World>, clock: &Arc<FixedClock>, dir: &std::path::Path, with_live: bool) -> (Arc<AgentHomeDelivery>, Arc<RoutineResultQueue>) {
    let state = StateJson::new(dir.join("routine-results.json"), mixdog_rt::testing::tokens().durability_io);
    let queue = Arc::new(RoutineResultQueue::new(state, 200, QUEUE_CAPS, clock.clone(), Arc::new(NoHandoffs)));
    let live = LiveSlot::new();
    if with_live {
        live.set(Some(Arc::new(Live(world.clone()))));
    }
    let delivery = AgentHomeDelivery::new(
        Arc::new(Threads(world.clone())),
        Arc::new(Directory(world.clone())),
        live,
        Arc::new(NoRooms),
        queue.clone(),
        clock.clone(),
        Arc::new(Retries(world.clone())),
        DeliveryConfig::node({
            let world = world.clone();
            Arc::new(move || world.ctl.lock().unwrap().round_cap)
        }),
    );
    (delivery, queue)
}

fn rig() -> Rig {
    let world = Arc::new(World::default());
    {
        let mut ctl = world.ctl.lock().unwrap();
        (ctl.mixy_exists, ctl.round_cap) = (true, 2);
    }
    world.threads.lock().unwrap().insert(CRITIC.to_owned(), Vec::new());
    world.threads.lock().unwrap().insert(LEAD.to_owned(), Vec::new());
    let clock = Arc::new(FixedClock(Mutex::new(T0)));
    let dir = tempfile::tempdir().unwrap();
    let (delivery, queue) = build(&world, &clock, dir.path(), true);
    Rig { world, clock, dir, delivery, queue }
}

fn result(run_id: &str) -> DeliveryItem {
    DeliveryItem {
        run_id: run_id.to_owned(),
        kind: RoutineKind::Schedule,
        ok: true,
        text: format!("output of {run_id}"),
        run_session_id: None,
        reason: None,
        paused: None,
    }
}

fn report(run_id: &str, status: &str) -> TaskReport {
    TaskReport {
        run_id: run_id.to_owned(),
        task_session_id: "sess_task_1".to_owned(),
        title: "Task".to_owned(),
        status: status.to_owned(),
        text: "all done".to_owned(),
        ..TaskReport::default()
    }
}

impl Rig {
    /// Lets every pass the delivery started (and the ones those started) end.
    async fn quiesce(&self, home: &str) {
        for _ in 0..3 {
            for h in [CRITIC, LEAD] {
                self.delivery.drain(h).wait().await;
            }
            for _ in 0..64 {
                tokio::task::yield_now().await;
            }
        }
        let _ = home;
    }

    /// Lets what is already running finish, without starting another pass (a drain started here would retry before its timer).
    async fn let_run(&self) {
        for _ in 0..256 {
            tokio::task::yield_now().await;
        }
    }

    fn posted(&self, home: &str) -> Vec<String> {
        self.world
            .threads
            .lock()
            .unwrap()
            .get(home)
            .map(|m| m.iter().filter_map(|m| m.pointer("/meta/transcript/messageId").and_then(Value::as_str).map(str::to_owned)).collect())
            .unwrap_or_default()
    }

    async fn queued(&self, home: &str) -> usize {
        self.queue.items(home).await.unwrap().len()
    }

    async fn owes_wake(&self, home: &str) -> bool {
        self.queue.wakes(home).await.unwrap().owes_wake()
    }

    /// Fires every armed retry timer; how many there were.
    fn fire_retries(&self) -> usize {
        let due: Vec<_> = std::mem::take(&mut *self.world.retries.lock().unwrap());
        let n = due.len();
        for fire in due {
            fire();
        }
        n
    }

    async fn settle_turn(&self, status: &str) {
        let turn = self.world.turns.lock().unwrap().pop_front().expect("a wake turn is running");
        turn.send(status.to_owned()).unwrap();
        self.quiesce(CRITIC).await;
    }

    fn wakes(&self) -> Vec<Value> {
        self.world.wakes.lock().unwrap().clone()
    }

    fn scheduled(&self) -> Vec<u64> {
        self.world.scheduled.lock().unwrap().clone()
    }
}

#[tokio::test(start_paused = true)]
async fn results_post_in_the_order_they_were_queued_and_a_replayed_run_is_never_posted_twice() {
    let r = rig();
    assert_eq!(r.delivery.enqueue("critic", "nightly", &result("r1")).await.unwrap(), CRITIC);
    r.delivery.enqueue("critic", "nightly", &result("r2")).await.unwrap();
    r.quiesce(CRITIC).await;
    assert_eq!(r.posted(CRITIC), vec![message_id_of("r1"), message_id_of("r2")]);
    assert_eq!(r.queued(CRITIC).await, 0, "a posted result leaves the queue");
    r.delivery.enqueue("critic", "nightly", &result("r1")).await.unwrap();
    r.quiesce(CRITIC).await;
    assert_eq!(r.posted(CRITIC).len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_busy_thread_keeps_its_results_and_one_retry_waits_a_second_for_all_of_them() {
    let r = rig();
    r.world.ctl.lock().unwrap().busy = true;
    r.delivery.enqueue("critic", "nightly", &result("r1")).await.unwrap();
    r.delivery.enqueue("critic", "nightly", &result("r2")).await.unwrap();
    r.quiesce(CRITIC).await;
    assert!(r.posted(CRITIC).is_empty());
    assert_eq!(r.queued(CRITIC).await, 2);
    assert_eq!(r.scheduled(), vec![1_000], "one timer per home, not one per result");
    r.world.ctl.lock().unwrap().busy = false;
    assert_eq!(r.fire_retries(), 1);
    r.quiesce(CRITIC).await;
    assert_eq!(r.posted(CRITIC), vec![message_id_of("r1"), message_id_of("r2")]);
}

#[tokio::test(start_paused = true)]
async fn the_results_of_an_agent_that_can_never_have_a_chat_are_dropped_not_retried() {
    let r = rig();
    r.world.threads.lock().unwrap().remove(CRITIC);
    r.world.ctl.lock().unwrap().home_agents.insert("critic".into(), HomeAgent::None);
    r.delivery.enqueue("critic", "nightly", &result("r1")).await.unwrap();
    r.quiesce(CRITIC).await;
    assert_eq!((r.queued(CRITIC).await, r.scheduled()), (0, vec![]));
}

#[tokio::test(start_paused = true)]
async fn an_agent_whose_kind_cannot_be_read_keeps_its_results() {
    let r = rig();
    r.world.threads.lock().unwrap().remove(CRITIC);
    r.world.ctl.lock().unwrap().home_agents.insert("critic".into(), HomeAgent::Unknown);
    r.delivery.enqueue("critic", "nightly", &result("r1")).await.unwrap();
    r.quiesce(CRITIC).await;
    assert_eq!((r.queued(CRITIC).await, r.scheduled()), (1, vec![60_000]));
}

#[tokio::test(start_paused = true)]
async fn the_results_of_a_deleted_agent_go_to_mixys_home() {
    let r = rig();
    r.world.ctl.lock().unwrap().presence.insert("critic".into(), Presence::Deleted);
    r.delivery.enqueue("critic", "nightly", &result("r1")).await.unwrap();
    r.quiesce(CRITIC).await;
    assert_eq!((r.posted(CRITIC).len(), r.posted(LEAD)), (0, vec![message_id_of("r1")]));
    assert_eq!((r.queued(CRITIC).await, r.queued(LEAD).await), (0, 0));
}

#[tokio::test(start_paused = true)]
async fn a_finished_task_report_posts_and_wakes_the_agent_once() {
    let r = rig();
    assert_eq!(r.delivery.enqueue_task("critic", &report("t1", "done")).await.unwrap(), (CRITIC.to_owned(), true));
    r.quiesce(CRITIC).await;
    assert_eq!(r.posted(CRITIC), vec![message_id_of("t1")]);
    let wakes = r.wakes();
    assert_eq!(wakes.len(), 1);
    assert_eq!((wakes[0]["session"].as_str(), wakes[0]["hop"].as_u64()), (Some(CRITIC), Some(0)));
    assert!(wakes[0]["prompt"].as_str().is_some_and(|p| !p.is_empty()) && wakes[0]["id"].as_str().is_some_and(|id| !id.is_empty()));
    r.settle_turn("done").await;
    r.delivery.drain(CRITIC).wait().await;
    assert_eq!(r.wakes().len(), 1, "a wake that ended done is not made again");
    assert!(!r.owes_wake(CRITIC).await);
}

#[tokio::test(start_paused = true)]
async fn a_refused_wake_is_tried_again_a_minute_later_and_still_owed() {
    let r = rig();
    r.world.ctl.lock().unwrap().refuse = 1;
    r.delivery.enqueue_task("critic", &report("t1", "done")).await.unwrap();
    r.let_run().await;
    assert_eq!((r.wakes().len(), r.scheduled()), (1, vec![60_000]));
    assert!(r.owes_wake(CRITIC).await, "the wake is still owed");
    r.fire_retries();
    r.let_run().await;
    assert_eq!(r.wakes().len(), 2);
    r.settle_turn("done").await;
    assert!(!r.owes_wake(CRITIC).await);
}

#[tokio::test(start_paused = true)]
async fn a_wake_refused_ten_times_is_given_up_with_a_note_in_the_thread() {
    let r = rig();
    r.world.ctl.lock().unwrap().refuse = 1_000;
    r.delivery.enqueue_task("critic", &report("t1", "done")).await.unwrap();
    r.let_run().await;
    while r.fire_retries() > 0 {
        r.let_run().await;
    }
    assert_eq!(r.wakes().len(), 10);
    assert_eq!(r.scheduled(), vec![60_000; 9]);
    assert_eq!(r.posted(CRITIC).len(), 2, "the report and the note that the agent could not be woken");
}

#[tokio::test(start_paused = true)]
async fn a_relay_turn_that_does_not_finish_is_owed_again_after_30_s_2_min_and_10_min_and_then_given_up() {
    let r = rig();
    r.delivery.enqueue_task("critic", &report("t1", "done")).await.unwrap();
    r.quiesce(CRITIC).await;
    assert_eq!(r.wakes().len(), 1);
    for (attempt, delay) in [30_000u64, 120_000, 600_000].into_iter().enumerate() {
        r.settle_turn("failed").await;
        assert_eq!(r.scheduled().last(), Some(&delay), "try {}", attempt + 1);
        assert_eq!(r.wakes().len(), attempt + 1, "nothing is woken before its time");
        *r.clock.0.lock().unwrap() += delay as i64;
        r.fire_retries();
        r.quiesce(CRITIC).await;
        assert_eq!(r.wakes().len(), attempt + 2);
    }
    r.settle_turn("failed").await;
    assert_eq!(r.wakes().len(), 4, "no fifth wake");
    assert_eq!(r.scheduled(), vec![30_000, 120_000, 600_000]);
    assert_eq!(r.posted(CRITIC).len(), 2, "the report and the note that its relay did not finish");
}

/// The home's own resume ran the wake to its end before the relay's submit reached it: the sender hears that nothing ran, and the
/// conversation shows it did.
#[tokio::test(start_paused = true)]
async fn a_wake_the_conversation_shows_completed_is_not_made_again() {
    let r = rig();
    r.delivery.enqueue_task("critic", &report("t1", "done")).await.unwrap();
    r.quiesce(CRITIC).await;
    let id = r.wakes()[0]["id"].clone();
    r.world.threads.lock().unwrap().get_mut(CRITIC).unwrap().extend([
        json!({"role": "user", "content": "relay", "meta": {"transcript": {"submissionIds": [id]}}}),
        json!({"role": "assistant", "content": "told", "meta": {"transcript": {"completion": {"status": "done"}}}}),
    ]);
    r.settle_turn("cancelled").await;
    assert!(!r.owes_wake(CRITIC).await);
    assert_eq!((r.wakes().len(), r.scheduled()), (1, vec![]));
}

#[tokio::test(start_paused = true)]
async fn what_an_earlier_process_left_queued_is_drained_when_the_next_one_recovers() {
    let r = rig();
    r.world.ctl.lock().unwrap().busy = true;
    r.delivery.enqueue("critic", "nightly", &result("r1")).await.unwrap();
    r.quiesce(CRITIC).await;
    assert_eq!(r.queued(CRITIC).await, 1);
    // A restart: a new delivery over the same queue file, and a thread that is idle now.
    r.world.ctl.lock().unwrap().busy = false;
    let (next, _) = build(&r.world, &r.clock, r.dir.path(), true);
    assert_eq!(next.recover().await.unwrap(), vec![CRITIC.to_owned()]);
    next.drain(CRITIC).wait().await;
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
    assert_eq!(r.posted(CRITIC), vec![message_id_of("r1")]);
}

/// What 1.5.8 left behind: a progress row it had posted but not dequeued, one still queued, and the watch of their send. Each row is in the chat once
/// and wakes nobody, and the send's end follows once.
#[tokio::test(start_paused = true)]
async fn the_progress_rows_an_earlier_version_left_are_posted_once_and_the_sends_end_follows() {
    let r = rig();
    let progress = |run_id: &str| {
        json!({
            "runId": run_id, "kind": "agent-task", "taskSessionId": "sess_task_1", "title": "Task", "status": "working", "summary": "all done",
            "text": "all done", "roundTrip": false, "at": T0,
        })
    };
    let (posted, queued, end) = ("sess_task_1_progress_a1", "sess_task_1_progress_a2", "sess_task_1_a2_end");
    let left = json!({
        "homes": { CRITIC: [progress(posted), progress(queued)] },
        "watches": { "w1": { "runId": "w1", "agentId": "critic", "homeSessionId": CRITIC, "taskSessionId": "sess_task_1", "title": "Task", "progressed": "a2" } },
    });
    std::fs::write(r.dir.path().join("routine-results.json"), left.to_string()).unwrap();
    let row = json!({"role": "user", "content": "all done", "meta": {"transcript": {"messageId": message_id_of(posted)}}});
    r.world.threads.lock().unwrap().insert(CRITIC.to_owned(), vec![row]);
    assert_eq!(r.delivery.recover().await.unwrap(), vec![CRITIC.to_owned()]);
    r.quiesce(CRITIC).await;
    assert_eq!(r.posted(CRITIC), vec![message_id_of(posted), message_id_of(queued)]);
    assert!(r.wakes().is_empty());

    let ending = TaskReport { watch_id: "w1".to_owned(), ..report(end, "completed") };
    assert!(r.delivery.enqueue_task("critic", &ending).await.unwrap().1);
    assert!(!r.delivery.enqueue_task("critic", &ending).await.unwrap().1);
    r.quiesce(CRITIC).await;
    assert_eq!(r.posted(CRITIC), vec![message_id_of(posted), message_id_of(queued), message_id_of(end)]);
    assert_eq!((r.queued(CRITIC).await, r.wakes().len()), (0, 1));
}

#[tokio::test(start_paused = true)]
async fn a_round_trip_end_counts_per_target_and_a_send_outside_a_bot_turn_counts_none() {
    let r = rig();
    for (run_id, hop) in [("t1", 2), ("t2", 2), ("t3", 0)] {
        let item = json!({"kind": "agent-task", "runId": run_id, "roundTrip": true, "taskSessionId": "sess_a", "hop": hop});
        r.queue.add("home", item, Vec::new()).await.unwrap();
    }
    let rounds: Vec<f64> = r.queue.items("home").await.unwrap().iter().map(|row| row["round"].as_f64().unwrap()).collect();
    assert_eq!(rounds, [1.0, 2.0, 0.0]);
}

#[tokio::test(start_paused = true)]
async fn the_users_own_message_in_a_home_starts_its_round_trips_over() {
    let r = rig();
    let trip = |run_id: &str| json!({"kind": "agent-task", "runId": run_id, "roundTrip": true, "taskSessionId": "sess_a", "hop": 2});
    r.queue.add("home", trip("t1"), Vec::new()).await.unwrap();
    r.queue.add("home", trip("t2"), Vec::new()).await.unwrap();
    r.delivery.reset_rounds("home").await.unwrap();
    r.queue.add("home", trip("t3"), Vec::new()).await.unwrap();
    let rounds: Vec<f64> = r.queue.items("home").await.unwrap().iter().map(|row| row["round"].as_f64().unwrap()).collect();
    assert_eq!(rounds, [1.0, 2.0, 1.0]);
}

/// A person's message in a room, whose log is no member's session, starts the round trips of every member there over, and of no
/// one else's.
#[tokio::test(start_paused = true)]
async fn a_persons_message_in_a_room_starts_its_members_round_trips_over() {
    use mixdog_core_base::rooms::ids::{room_member_session_id, room_session_id};
    let r = rig();
    let member = |room: &str| room_member_session_id(room, "ann").unwrap();
    let homes = [member("abc123"), member("def456"), CRITIC.to_owned()];
    let trip = |run_id: &str| json!({"kind": "agent-task", "runId": run_id, "roundTrip": true, "taskSessionId": "sess_a", "hop": 2});
    for home in &homes {
        r.queue.add(home, trip("t1"), Vec::new()).await.unwrap();
    }
    r.delivery.reset_rounds(&room_session_id("abc123").unwrap()).await.unwrap();
    let mut rounds = Vec::new();
    for home in &homes {
        r.queue.add(home, trip("t2"), Vec::new()).await.unwrap();
        rounds.push(r.queue.items(home).await.unwrap().last().unwrap()["round"].as_f64().unwrap());
    }
    assert_eq!(rounds, [1.0, 2.0, 2.0]);
}

/// The reports of a routine's work wake the bot as that routine, one step deeper each, past any count of round trips and over a
/// restart: the send at the handoff limit is what ends them. Many handed out at once all report.
#[tokio::test(start_paused = true)]
async fn a_routines_reports_wake_its_bot_as_the_routine_at_the_depth_of_its_sends() {
    let mut r = rig();
    let run = json!({"kind": "schedule", "name": "nightly"});
    let of_run = |run_id: &str, target: Option<&str>, hop: f64| TaskReport {
        run: serde_json::from_value(run.clone()).unwrap(),
        target: target.map(str::to_owned),
        hop,
        ..report(run_id, "completed")
    };
    for n in 1..=4 {
        let target = (n % 2 == 0).then_some("session");
        r.delivery.enqueue_task("critic", &of_run(&format!("t{n}"), target, n as f64)).await.unwrap();
        r.quiesce(CRITIC).await;
        let wakes = r.wakes();
        assert_eq!((wakes.len(), &wakes[n - 1]["hop"], &wakes[n - 1]["run"]), (n, &json!(n), &run));
        r.settle_turn("done").await;
        (r.delivery, r.queue) = build(&r.world, &r.clock, r.dir.path(), true);
    }
    assert!(!format!("{:?}", r.world.threads.lock().unwrap()[CRITIC]).contains("check with the user"));

    for n in 0..20 {
        r.delivery.enqueue_task("critic", &TaskReport { task_session_id: format!("sess_{n}"), ..of_run(&format!("many{n}"), None, 1.0) }).await.unwrap();
    }
    r.quiesce(CRITIC).await;
    while !r.world.turns.lock().unwrap().is_empty() {
        r.settle_turn("done").await;
    }
    assert_eq!(r.posted(CRITIC).len(), 24);
    assert!(r.wakes()[4..].iter().all(|wake| (&wake["hop"], &wake["run"]) == (&json!(1), &run)));
    assert!(!r.owes_wake(CRITIC).await);

    r.delivery.enqueue_task("critic", &report("person", "completed")).await.unwrap();
    r.quiesce(CRITIC).await;
    assert_eq!(r.wakes().last().unwrap()["run"], Value::Null);
}

/// A routine's report the wake cap folded into the count still makes the wake the routine's, at its depth, also when that wake is
/// tried again.
#[tokio::test(start_paused = true)]
async fn a_routines_report_past_the_wake_cap_still_makes_the_wake_the_routines() {
    let r = rig();
    let run = json!({"kind": "schedule", "name": "nightly"});
    r.world.ctl.lock().unwrap().busy = true;
    let first = TaskReport { run: serde_json::from_value(run.clone()).unwrap(), hop: 3.0, ..report("routine", "completed") };
    r.delivery.enqueue_task("critic", &first).await.unwrap();
    for n in 0..110 {
        r.delivery.enqueue_task("critic", &report(&format!("person{n}"), "completed")).await.unwrap();
    }
    r.world.ctl.lock().unwrap().busy = false;
    r.quiesce(CRITIC).await;
    r.settle_turn("failed").await;
    *r.clock.0.lock().unwrap() += 30_000;
    r.fire_retries();
    r.quiesce(CRITIC).await;
    let wakes = r.wakes();
    assert_eq!(wakes.len(), 2);
    for wake in &wakes {
        assert_eq!((&wake["hop"], &wake["run"]), (&json!(3), &run));
    }
}

/// The same limit holds for a bot-descended chain with another bot's chat.
#[tokio::test(start_paused = true)]
async fn a_bot_descended_report_wakes_up_to_the_handoff_limit() {
    let r = rig();
    r.world.ctl.lock().unwrap().round_cap = 4;
    for n in 1..=5 {
        let back = TaskReport { task_session_id: LEAD.to_owned(), target: Some("session".to_owned()), hop: 2.0, ..report(&format!("t{n}"), "completed") };
        r.delivery.enqueue_task("critic", &back).await.unwrap();
        r.quiesce(CRITIC).await;
        if n <= 4 {
            assert_eq!(r.wakes().len(), n);
            r.settle_turn("done").await;
        }
    }
    assert_eq!((r.wakes().len(), r.posted(CRITIC).len()), (4, 5));
}

#[tokio::test(start_paused = true)]
async fn an_add_drops_only_the_named_watches_in_the_same_write() {
    let r = rig();
    for run_id in ["w1", "w2"] {
        let watch = json!({"runId": run_id, "agentId": "critic", "homeSessionId": "home", "taskSessionId": "sess_a", "title": "Task"});
        r.queue.watch(watch, Vec::new()).await.unwrap();
    }
    let item = json!({"kind": "agent-message", "runId": "x", "text": "hi"});
    r.queue.add("home", item, vec!["w2".to_owned()]).await.unwrap();
    let watches = r.queue.watches().await.unwrap();
    assert_eq!(watches.len(), 1);
    assert_eq!(watches[0]["runId"], "w1");
}

/// A report that ends a send is queued only while that send's watch is stored, and consumes it in the same write: of two
/// deliveries racing for one watch (the session's own report and its turn's end) exactly one is queued, and nothing after.
#[tokio::test(start_paused = true)]
async fn a_final_report_is_queued_once_while_its_watch_is_stored() {
    let r = rig();
    let watch = json!({"runId": "w1", "agentId": "critic", "homeSessionId": CRITIC, "taskSessionId": "sess_task_1", "title": "Task"});
    r.queue.watch(watch, Vec::new()).await.unwrap();
    let ending = |run_id: &str| TaskReport { watch_id: "w1".to_owned(), ..report(run_id, "completed") };
    let (explicit, automatic) = (ending("sess_task_1_explicit_end"), ending("sess_task_1_turn_end"));
    let (first, second) = tokio::join!(r.delivery.enqueue_task("critic", &explicit), r.delivery.enqueue_task("critic", &automatic));
    let queued = [first.unwrap().1, second.unwrap().1];
    assert_eq!(queued.iter().filter(|queued| **queued).count(), 1, "{queued:?}");
    assert!(r.queue.watches().await.unwrap().is_empty(), "the queued one consumed the watch");
    assert_eq!(r.delivery.enqueue_task("critic", &ending("sess_task_1_late_end")).await.unwrap(), (CRITIC.to_owned(), false));
    assert_eq!(
        r.delivery.enqueue_task("critic", &report("started", "started")).await.unwrap(),
        (CRITIC.to_owned(), true),
        "a report ending no send claims nothing"
    );
}
