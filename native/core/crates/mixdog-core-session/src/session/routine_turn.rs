//! A routine fire's turn in its owner bot's home thread (`routine-home-turn.mjs`, the
//! session half): the turn rides the thread's own queue as one `routine` entry (priority
//! `later`, never merged or steered into another turn), shows as a routine marker row, selects
//! skills from the routine's instructions only, and resolves when the turn settles. The
//! decisions around it (queue limit, executor, heartbeat cap, error texts) are
//! `mixdog_services::bots`.

use mixdog_app_protocol::v2::thread::TurnInput;
use mixdog_core_api::CoreError;
use mixdog_core_api::Reply;
use mixdog_core_api::ThreadHandle;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::OpId;
use mixdog_core_api::ids::ThreadId;
use mixdog_protocol::PromptContent;
use mixdog_protocol::PromptPriority;
use mixdog_protocol::SubmitOptions;
use mixdog_rt::CancellationToken;
use mixdog_services::bots::{RoutineTurn, TurnSettle};
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;

use std::sync::Arc;

use super::SessionDirectory;
use super::SessionHandle;
use super::control::RoutineStart;
use super::seams::RunOutcome;

/// The end of a sent turn as its `onSettled` detail reads (`turnStatus(detail)`, `detail.result.content || detail.error`):
/// `completed`, `failed` or `cancelled` (also a turn that never ran), and its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendSettle {
    pub status: &'static str,
    pub text: String,
}

impl SendSettle {
    fn of(outcome: Option<RunOutcome>) -> Self {
        match outcome {
            Some(RunOutcome::Completed(result)) => Self { status: "completed", text: result.content.clone() },
            Some(RunOutcome::Failed(error)) => Self { status: "failed", text: error.message },
            Some(RunOutcome::Interrupted) | None => Self { status: "cancelled", text: String::new() },
        }
    }
}

/// A prompt the queue entry shows: the content as parts when it is parts, else its text.
fn prompt_of(content: &Value) -> PromptContent {
    serde_json::from_value(content.clone()).unwrap_or_else(|_| {
        let text = match content {
            Value::Array(parts) => parts.iter().filter_map(|part| part.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n"),
            other => other.as_str().unwrap_or_default().to_owned(),
        };
        PromptContent::Text(text)
    })
}

/// A start of `content` that answers `done` when its turn ends and carries nothing else.
fn plain_start(content: Value, done: oneshot::Sender<RunOutcome>) -> RoutineStart {
    RoutineStart {
        content,
        trigger: None,
        hop: None,
        bot_chain: Vec::new(),
        room_row: None,
        sender: None,
        from_agent: None,
        skill_selection: None,
        meta: Map::new(),
        on_start: Box::new(|| {}),
        done,
    }
}
/// Registers `start` under the submission `id` and submits it as a `turn/start`: it runs at once
/// on an idle thread, else rides the queue. The queued entry's id (`None` when the turn started);
/// `Err` when the thread did not accept it.
async fn enqueue(
    handle: &Arc<SessionHandle>,
    id: &str,
    op: &OpId,
    start: RoutineStart,
    options: SubmitOptions,
    ctx: &CallContext,
) -> Result<Option<String>, CoreError> {
    let content = start.content.clone();
    handle.cell.routine_starts.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_owned(), start);
    let input = TurnInput { prompt: prompt_of(&content), options: Some(options) };
    let params = json!({ "threadId": handle.id, "opId": op, "input": input });
    let started = handle.request(CoreRequest { method: Method("turn/start"), params, op: Some(op.clone()), ctx: ctx.clone() }).await;
    match started {
        Ok(Reply::Value(value)) => Ok(value["queuedId"].as_str().map(str::to_owned)),
        refused => {
            handle.cell.routine_starts.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
            Err(refused.err().unwrap_or_else(|| mixdog_core_base::support::failed("session", "The turn was not accepted.")))
        }
    }
}

impl SessionDirectory {
    /// Starts one hidden turn of the thread with `prompt` (a task session's result, which the
    /// agent relays in one turn; `daemon.mjs` live surface `wake`). The receiver answers with
    /// the turn's end status (`done` when it finished); `None` when the turn was refused.
    pub async fn wake_turn(&self, thread: &ThreadId, prompt: &str, id: &str, hop: u32) -> Option<oneshot::Receiver<String>> {
        let ctx = CallContext::internal("wake-turn");
        let handle = self.open_handle(thread, &ctx).await.ok()?;
        let (done, outcome) = oneshot::channel();
        let start = RoutineStart { hop: (hop > 0).then_some(hop), ..plain_start(Value::String(prompt.to_owned()), done) };
        let options = SubmitOptions { client_submission_id: Some(id.to_owned()).filter(|id| !id.is_empty()), kickoff: Some(true), ..SubmitOptions::default() };
        let op = OpId::from(format!("wake-turn:{id}"));
        enqueue(&handle, id, &op, start, options, &ctx).await.ok()?;
        let (settled, status) = oneshot::channel();
        drop(mixdog_rt::spawn("wake-settle", mixdog_rt::TaskClass::Work, async move {
            let word = match outcome.await {
                Ok(RunOutcome::Completed(_)) => "done",
                Ok(RunOutcome::Failed(_)) => "failed",
                Ok(RunOutcome::Interrupted) => "cancelled",
                Err(_) => "rejected",
            };
            let _ = settled.send(word.to_owned());
        }));
        Some(status)
    }

    /// A room member's turn (`submitToSession` of `agent-rooms.ts`): `content` is the prompt (text
    /// or parts) submitted under `id` (empty for none) at bot-to-bot depth `hop`, with `room_row`
    /// (the newest user row it shows; empty for none) stamped on its input row. It runs at once on
    /// an idle thread, else rides the queue; false when the thread did not accept it. The turn's
    /// end is read from the session, not awaited.
    pub async fn submit_member_turn(&self, thread: &ThreadId, content: &Value, id: &str, hop: u32, room_row: &str) -> bool {
        self.submit_chained_turn(thread, content, id, hop, &[], &Map::new(), room_row).await.is_some()
    }

    /// [`Self::submit_member_turn`] for a send that also carries its bot chain and the sender's
    /// own transcript meta (`transcriptMeta: { sender: 'lead', fromAgent, hop, botChain }`,
    /// `daemon-session-control.mjs:186-195`, `sendTranscriptMeta`): the turn it starts, or the
    /// steering it joins, is in that chain (`bot-hops.mjs:52,70`). The receiver answers the turn's
    /// end as `onSettled` hands it; `None` when the thread did not accept it.
    #[allow(clippy::too_many_arguments)]
    pub async fn submit_chained_turn(
        &self,
        thread: &ThreadId,
        content: &Value,
        id: &str,
        hop: u32,
        bot_chain: &[String],
        meta: &Map<String, Value>,
        room_row: &str,
    ) -> Option<oneshot::Receiver<SendSettle>> {
        self.accept_chained_turn(thread, content, id, hop, bot_chain, meta, room_row).await.ok()
    }

    /// [`Self::submit_chained_turn`] with why the thread did not accept it.
    #[allow(clippy::too_many_arguments)]
    pub async fn accept_chained_turn(
        &self,
        thread: &ThreadId,
        content: &Value,
        id: &str,
        hop: u32,
        bot_chain: &[String],
        meta: &Map<String, Value>,
        room_row: &str,
    ) -> Result<oneshot::Receiver<SendSettle>, CoreError> {
        self.submit_message(thread, content, id, hop, bot_chain, meta, room_row, None).await
    }

    /// A `session` tool's send (`sendToSession`, `daemon-session-control.mjs`): `content` submitted under `id` with
    /// `transcriptMeta: { sender: 'lead', fromAgent?, hop?, botChain? }` (`from_agent`: the bot writing into another's chat).
    /// It runs at once on an idle thread, else rides the queue; false when the thread did not accept it.
    pub async fn submit_session_message(&self, thread: &ThreadId, content: &Value, id: &str, hop: u32, bot_chain: &[String], from_agent: Option<&str>) -> bool {
        self.submit_message(thread, content, id, hop, bot_chain, &Map::new(), "", Some(from_agent)).await.is_ok()
    }

    /// `sender`: `Some(from_agent)` stamps `sender: 'lead'` (and `fromAgent`); `None` stamps neither.
    #[allow(clippy::too_many_arguments)]
    async fn submit_message(
        &self,
        thread: &ThreadId,
        content: &Value,
        id: &str,
        hop: u32,
        bot_chain: &[String],
        meta: &Map<String, Value>,
        room_row: &str,
        sender: Option<Option<&str>>,
    ) -> Result<oneshot::Receiver<SendSettle>, CoreError> {
        let ctx = CallContext::internal("room-turn");
        let handle = self.open_handle(thread, &ctx).await?;
        let (done, outcome) = oneshot::channel();
        let start = RoutineStart {
            hop: (hop > 0).then_some(hop),
            bot_chain: bot_chain.to_vec(),
            room_row: Some(room_row.to_owned()).filter(|row| !row.is_empty()),
            sender: sender.map(|_| "lead"),
            from_agent: sender.flatten().map(str::to_owned),
            meta: meta.clone(),
            ..plain_start(content.clone(), done)
        };
        let options = SubmitOptions { client_submission_id: Some(id.to_owned()).filter(|id| !id.is_empty()), ..SubmitOptions::default() };
        let op = OpId::from(format!("room-turn:{}", uuid::Uuid::new_v4()));
        enqueue(&handle, id, &op, start, options, &ctx).await?;
        let (settled, settle) = oneshot::channel();
        drop(mixdog_rt::spawn("room-turn-settle", mixdog_rt::TaskClass::Work, async move {
            let _ = settled.send(SendSettle::of(outcome.await.ok()));
        }));
        Ok(settle)
    }

    /// `liveSessionBusy`: the thread is loaded here and runs a turn or holds queued input.
    pub fn thread_busy(&self, id: &ThreadId) -> bool {
        self.handle(id).is_some_and(|handle| handle.cell.run.load().is_some() || handle.cell.queue_holds_work.load(std::sync::atomic::Ordering::SeqCst))
    }

    /// `loadSession(id)` is a session and `closed !== true`.
    /// `Err` when the record read never ran: a thread whose record was not read is not a closed one.
    pub async fn home_thread_open(&self, id: &ThreadId) -> Result<bool, mixdog_core_api::CoreError> {
        Ok(self.try_stored_header(id).await?.is_some_and(|header| header.get("closed") != Some(&Value::Bool(true))))
    }

    /// Queues `turn` behind the thread's own work and resolves when it settles. `on_start`
    /// runs the moment the turn starts (`onCommitted`). When `cancel` fires the queued entry
    /// is dropped or the running turn aborted, and the turn settles cancelled.
    pub async fn run_routine_turn(&self, turn: RoutineTurn, on_start: Box<dyn FnOnce() + Send>, cancel: CancellationToken) -> TurnSettle {
        let thread = ThreadId::from(turn.session_id.as_str());
        let ctx = CallContext::internal("routine-turn");
        let Ok(handle) = self.open_handle(&thread, &ctx).await else {
            return TurnSettle::Rejected;
        };
        let (done, outcome) = oneshot::channel();
        let trigger = serde_json::to_value(&turn.trigger).expect("a trigger serializes");
        let start =
            RoutineStart { trigger: Some(trigger), skill_selection: Some(turn.skill_selection.clone()), on_start, ..plain_start(turn.content.clone(), done) };
        // Runs after the thread's current turn, never steered into it.
        let options = SubmitOptions { client_submission_id: Some(turn.id.clone()), priority: Some(PromptPriority::Later), ..SubmitOptions::default() };
        let op = OpId::from(format!("routine-turn:{}", turn.id));
        let Ok(queued) = enqueue(&handle, &turn.id, &op, start, options, &ctx).await else {
            return TurnSettle::NotAccepted;
        };
        tokio::select! {
            ended = outcome => match ended {
                Ok(RunOutcome::Completed(result)) => TurnSettle::Done { result: result.content.clone() },
                Ok(RunOutcome::Failed(error)) => TurnSettle::Failed(error.message),
                Ok(RunOutcome::Interrupted) => TurnSettle::Cancelled,
                // The thread closed before the entry ran.
                Err(_) => TurnSettle::Rejected,
            },
            () = cancel.cancelled() => {
                self.withdraw_routine_turn(&handle, &turn.id, queued, &op, ctx).await;
                TurnSettle::Cancelled
            }
        }
    }

    async fn withdraw_routine_turn(&self, handle: &Arc<SessionHandle>, turn_id: &str, queued: Option<String>, op: &OpId, ctx: CallContext) {
        let waiting = handle.cell.routine_starts.lock().unwrap_or_else(|p| p.into_inner()).remove(turn_id).is_some();
        if !waiting {
            self.abort_session_turn(&handle.id, "routine-abort");
            return;
        }
        let Some(queued) = queued else { return };
        let unqueue = OpId::from(format!("{op}:unqueue"));
        let params = json!({ "threadId": handle.id, "opId": unqueue, "queuedId": queued, "restore": false });
        if let Err(error) = handle.request(CoreRequest { method: Method("thread/queue/delete"), params, op: Some(unqueue), ctx }).await {
            tracing::warn!("routine {turn_id}: its queued turn was not taken off the queue: {error:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering::SeqCst;

    use mixdog_agent::agent_tool::flow::seams::TurnResult;
    use mixdog_services::bots::{RoutineKind, RoutineTrigger};

    use super::*;
    use crate::eventually_on;
    use crate::session::testing::Rig;
    use crate::session::tests::{idle, start_thread, turn};

    fn routine(id: &str, thread: &ThreadId) -> RoutineTurn {
        RoutineTurn {
            id: id.into(),
            session_id: thread.as_str().into(),
            agent_id: "lead".into(),
            kind: RoutineKind::Schedule,
            name: "daily".into(),
            content: json!("Header\n\nCheck the build"),
            skill_selection: "Check the build".into(),
            trigger: RoutineTrigger { kind: RoutineKind::Schedule, name: "daily".into(), event: None },
        }
    }

    /// An idle thread runs the fire at once: the input row carries the content, the submission and
    /// the marker row's trigger, the run is handed the skill text, `on_start` ran before the run,
    /// and the turn's final reply is the settle.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_idle_thread_runs_the_fire_with_its_marker_and_skill_text() {
        let rig = Rig::new();
        let started = Arc::new(AtomicBool::new(false));
        let seen: Arc<Mutex<Vec<(Option<String>, bool, Value)>>> = Arc::default();
        let (record, flag) = (seen.clone(), started.clone());
        rig.set_script(Arc::new(move |run| {
            let (record, flag) = (record.clone(), flag.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                record.lock().unwrap().push((run.skill_selection.clone(), flag.load(SeqCst), run.input_body.clone()));
                crate::session::RunOutcome::Completed(Box::new(TurnResult { content: "all green".into(), iterations: 1, ..Default::default() }))
            })
        }));
        let directory = SessionDirectory::new(rig.deps());
        let handle = start_thread(&directory).await;
        let flag = started.clone();
        let settle = directory.run_routine_turn(routine("routine_1", &handle.id), Box::new(move || flag.store(true, SeqCst)), CancellationToken::new()).await;
        assert_eq!(settle, TurnSettle::Done { result: "all green".into() });
        let (skill, was_started, body) = seen.lock().unwrap()[0].clone();
        assert_eq!((skill.as_deref(), was_started), (Some("Check the build"), true));
        assert_eq!(body["content"], json!("Header\n\nCheck the build"));
        assert_eq!(body["meta"]["transcript"]["submissionIds"], json!(["routine_1"]));
        assert_eq!(body["meta"]["transcript"]["routineTrigger"], json!({ "kind": "schedule", "name": "daily" }));
        assert!(directory.home_thread_open(&handle.id).await.unwrap());
        assert!(!directory.home_thread_open(&ThreadId::from("sess_none")).await.unwrap());
    }

    /// A person's send and a routine's fire give the model their files as the intake placed them, and the row holds none of
    /// their bytes.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_file_reaches_the_model_placed_whichever_way_it_was_sent() {
        let rig = Rig::new();
        let seen: Arc<Mutex<Vec<Value>>> = Arc::default();
        let record = seen.clone();
        rig.set_script(Arc::new(move |run| {
            let record = record.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                record.lock().unwrap().push(run.input_body["content"].clone());
                crate::session::RunOutcome::Completed(Box::default())
            })
        }));
        let mut deps = rig.deps_parts(rig.store.clone());
        deps.prompt_intake = Arc::new(crate::session::testing::PlacesFiles);
        deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
        let handle = start_thread(&directory).await;
        let content =
            json!([{ "type": "text", "text": "read it" }, { "type": "file", "data": "JVBERi0xLjQ=", "mimeType": "application/pdf", "filename": "a.pdf" }]);

        let params = json!({ "threadId": handle.id, "opId": "op-file", "input": { "prompt": content } });
        handle
            .request(CoreRequest { method: Method("turn/start"), params, op: Some(OpId::from("op-file")), ctx: CallContext::internal("test") })
            .await
            .expect("sent");
        eventually_on!(&[&handle.cell.stepped], || (seen.lock().unwrap().len() == 1 && idle(&handle)).then_some(())).await;
        directory.run_routine_turn(RoutineTurn { content, ..routine("routine_1", &handle.id) }, Box::new(|| {}), CancellationToken::new()).await;
        let sent = seen.lock().unwrap().clone();
        assert_eq!(sent.len(), 2);
        for content in &sent {
            assert_eq!((&content[1]["reference"], content[1].get("data")), (&json!("[kept on disk]"), None), "{content}");
        }
    }

    /// A wake is one turn with the prompt as its input row, the submission id and the hop in its
    /// transcript meta (no marker row); its receiver answers with the end status.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_wake_runs_one_turn_and_answers_its_end_status() {
        let rig = Rig::new();
        let seen: Arc<Mutex<Vec<Value>>> = Arc::default();
        let record = seen.clone();
        rig.set_script(Arc::new(move |run| {
            let record = record.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                record.lock().unwrap().push(run.input_body.clone());
                crate::session::RunOutcome::Completed(Box::default())
            })
        }));
        let directory = SessionDirectory::new(rig.deps());
        let handle = start_thread(&directory).await;
        let status = directory.wake_turn(&handle.id, "A task reported back", "wake_1", 2).await.expect("accepted");
        assert_eq!(status.await.unwrap(), "done");
        let body = seen.lock().unwrap()[0].clone();
        assert_eq!(body["content"], json!("A task reported back"));
        assert_eq!(body["meta"]["transcript"]["submissionIds"], json!(["wake_1"]));
        assert_eq!(body["meta"]["transcript"]["hop"], json!(2));
        assert!(body["meta"]["transcript"].get("routineTrigger").is_none());
        assert!(directory.wake_turn(&ThreadId::from("sess_none"), "x", "wake_2", 0).await.is_none());
    }

    /// The `session` tool's send: the message is the input row, stamped as the tool's send is (`sender: 'lead'`, the bot that
    /// wrote into another bot's chat as `fromAgent`, its hop and chain); a thread there is none of does not take it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_session_tool_send_is_stamped_with_its_sender_and_chain() {
        let rig = Rig::new();
        let seen: Arc<Mutex<Vec<Value>>> = Arc::default();
        let record = seen.clone();
        rig.set_script(Arc::new(move |run| {
            let record = record.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                record.lock().unwrap().push(run.input_body.clone());
                crate::session::RunOutcome::Completed(Box::default())
            })
        }));
        let directory = SessionDirectory::new(rig.deps());
        let handle = start_thread(&directory).await;
        let chain = ["bob".to_owned(), "ann".to_owned()];
        assert!(directory.submit_session_message(&handle.id, &json!("From a bot"), "atask_1", 2, &chain, Some("ann")).await);
        eventually_on!(&[&handle.cell.stepped], || (seen.lock().unwrap().len() == 1).then_some(())).await;
        let body = seen.lock().unwrap()[0].clone();
        assert_eq!(body["content"], json!("From a bot"));
        assert_eq!(body["meta"]["transcript"]["submissionIds"], json!(["atask_1"]));
        assert_eq!(
            (
                &body["meta"]["transcript"]["sender"],
                &body["meta"]["transcript"]["fromAgent"],
                &body["meta"]["transcript"]["hop"],
                &body["meta"]["transcript"]["botChain"]
            ),
            (&json!("lead"), &json!("ann"), &json!(2), &json!(["bob", "ann"]))
        );
        assert!(!directory.submit_session_message(&ThreadId::from("sess_none"), &json!("x"), "send_2", 0, &[], None).await);
    }

    /// A turn that takes what is queued for it at each boundary the test opens (`open`), and ends at one where nothing is;
    /// `took` is told when the input is durable and after each boundary.
    fn take_at_each_boundary(rig: &Rig) -> (Arc<tokio::sync::Semaphore>, Arc<tokio::sync::Notify>) {
        use crate::session::run::{DrainRequest, DrainStage, Priority};
        let (open, took) = (Arc::new(tokio::sync::Semaphore::new(0)), Arc::new(tokio::sync::Notify::new()));
        let (gate, said) = (open.clone(), took.clone());
        rig.set_script(Arc::new(move |run| {
            let (gate, said) = (gate.clone(), said.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                said.notify_one();
                loop {
                    gate.acquire().await.expect("the gate stays open").forget();
                    let steers = run.port.take_steers(DrainRequest { stage: DrainStage::Terminal, max_priority: Priority::Next }).await.expect("take");
                    said.notify_one();
                    if steers.is_empty() {
                        return crate::session::RunOutcome::Completed(Box::default());
                    }
                }
            })
        }));
        (open, took)
    }

    /// Whether a send from this turn to `target`'s home is refused as a hand-back, as `session send` checks it.
    fn hand_back_refused(handle: &crate::session::handle::SessionHandle, target: &str) -> bool {
        mixdog_agent::agent_tool::flow::spawn::assert_bot_chain_target(target, &handle.cell.turn_chain.bots(), "me", "session").is_err()
    }

    /// Bob's send starts the turn and cid's message joins it at a boundary, no person in between: the turn's hop rises to cid's
    /// and its chain holds both, so neither bot is handed the work back.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_bots_message_joining_a_turn_a_bot_started_keeps_both_bots_from_a_hand_back() {
        let rig = Rig::new();
        let (open, took) = take_at_each_boundary(&rig);
        let directory = SessionDirectory::new(rig.deps());
        let handle = start_thread(&directory).await;
        assert!(directory.submit_session_message(&handle.id, &json!("From bob"), "send_1", 1, &["bob".to_owned()], Some("bob")).await);
        took.notified().await;
        assert_eq!((handle.cell.turn_chain.hop(), hand_back_refused(&handle, "bob")), (1, true), "bob → me → bob");
        assert!(directory.submit_session_message(&handle.id, &json!("From cid"), "send_2", 2, &["cid".to_owned()], Some("cid")).await);
        eventually_on!(&[&handle.cell.stepped], || (!handle.cell.queued.load().is_empty() && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
        open.add_permits(1);
        took.notified().await;
        assert_eq!((handle.cell.turn_chain.hop(), handle.cell.turn_chain.bots()), (2, vec!["bob".to_owned(), "cid".to_owned()]));
        assert!(hand_back_refused(&handle, "bob") && hand_back_refused(&handle, "cid"));
        open.add_permits(1);
        eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    }

    /// Bob's send starts the turn and the person types new work into it: the person is back between the bots, so the turn goes on
    /// at no hop and no chain and may hand the person's work to bob. Then cid's message joins: bob is still no hand-back at all,
    /// while cid, whose message came after the person's, is.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_bots_message_after_a_persons_reset_keeps_only_that_bot_from_a_hand_back() {
        let rig = Rig::new();
        let (open, took) = take_at_each_boundary(&rig);
        let directory = SessionDirectory::new(rig.deps());
        let handle = start_thread(&directory).await;
        assert!(directory.submit_session_message(&handle.id, &json!("From bob"), "send_1", 1, &["bob".to_owned()], Some("bob")).await);
        took.notified().await;
        assert!(hand_back_refused(&handle, "bob"));
        assert_eq!(turn(&handle, "Give bob the new report to write", "op-2").await["kind"], "queued");
        eventually_on!(&[&handle.cell.stepped], || (!handle.cell.queued.load().is_empty() && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
        open.add_permits(1);
        took.notified().await;
        assert_eq!((handle.cell.turn_chain.hop(), handle.cell.turn_chain.bots()), (0, Vec::<String>::new()));
        assert!(!hand_back_refused(&handle, "bob"), "the person's work may go to bob");
        assert!(directory.submit_session_message(&handle.id, &json!("From cid"), "send_3", 2, &["cid".to_owned()], Some("cid")).await);
        eventually_on!(&[&handle.cell.stepped], || (!handle.cell.queued.load().is_empty() && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
        open.add_permits(1);
        took.notified().await;
        assert_eq!((handle.cell.turn_chain.hop(), handle.cell.turn_chain.bots()), (2, vec!["cid".to_owned()]));
        assert!(!hand_back_refused(&handle, "bob") && hand_back_refused(&handle, "cid"));
        open.add_permits(1);
        eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    }

    /// How a turn takes in the message queued for it at a boundary.
    #[derive(Clone, Copy)]
    enum Steer {
        /// Claimed, dequeued and stored in one write (`consume_steers`).
        Consumed,
        /// Reserved, sent to the model, then dequeued and stored (`reserve_steers` settled `Flushed`).
        Flushed,
    }

    /// The first turn waits for `go`, takes in what is queued for it as `how` does, reports the outcome to `took` and ends once
    /// `end` opens; every later turn ends at once.
    #[allow(clippy::type_complexity)]
    fn steer_once(
        rig: &Rig,
        how: Steer,
    ) -> (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>, Arc<Mutex<Option<Result<usize, crate::session::RunError>>>>) {
        use crate::session::run::{DeliveryOutcome, DrainRequest, DrainStage, Priority};
        let (go, took, end, first) =
            (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()), Arc::new(AtomicBool::new(true)));
        let outcome: Arc<Mutex<Option<Result<usize, crate::session::RunError>>>> = Arc::default();
        let (gate, said, done, record) = (go.clone(), took.clone(), end.clone(), outcome.clone());
        rig.set_script(Arc::new(move |run| {
            let (gate, said, done, record, first) = (gate.clone(), said.clone(), done.clone(), record.clone(), first.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                if first.swap(false, SeqCst) {
                    gate.notified().await;
                    let presend = DrainRequest { stage: DrainStage::PreSend, max_priority: Priority::Next };
                    let result = match how {
                        Steer::Consumed => {
                            let qids = run.port.peek_steers(presend).await.expect("peek").into_iter().flat_map(|steer| steer.queued_ids).collect();
                            run.port.consume_steers(presend, qids, 1_000).await.map(|steers| steers.len())
                        }
                        Steer::Flushed => {
                            let permit =
                                run.port.reserve_steers(presend, None, 1_000, None, run.cancel.child_token()).await.expect("reserve").expect("a permit");
                            let armed = permit.try_arm(vec![run.cancel.clone()]).expect("armed");
                            armed.journal_intent().await.expect("the intent is stored");
                            armed.mark_exposed();
                            armed.finish(DeliveryOutcome::Flushed).await.expect("settled").map(|steers| steers.len())
                        }
                    };
                    *record.lock().unwrap() = Some(result);
                    said.notify_one();
                    done.notified().await;
                }
                crate::session::RunOutcome::Completed(Box::default())
            })
        }));
        (go, took, end, outcome)
    }

    /// Bob's send starts the turn and the person types into it, but the write that stores the person's message fails: the message
    /// is not part of the turn, so neither is the reset of the chain it would make. The turn keeps bob's hop and chain, in memory
    /// and in the header, and still refuses to hand bob's work back to bob.
    async fn a_persons_message_that_was_not_stored_leaves_the_bots_chain(how: Steer) {
        use mixdog_store::schema::blob::Slot;
        use mixdog_store::schema::record::Record;
        let rig = Rig::new();
        let (go, took, end, outcome) = steer_once(&rig, how);
        let directory = SessionDirectory::new(rig.deps());
        let handle = start_thread(&directory).await;
        assert!(directory.submit_session_message(&handle.id, &json!("From bob"), "send_1", 1, &["bob".to_owned()], Some("bob")).await);
        eventually_on!(&[&handle.cell.stepped], || (handle.turn_busy() && hand_back_refused(&handle, "bob")).then_some(())).await;
        assert_eq!(turn(&handle, "Give bob the new report to write", "op-2").await["kind"], "queued");
        eventually_on!(&[&handle.cell.stepped], || (!handle.cell.queued.load().is_empty() && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
        let header_chain = || handle.cell.header.load().get("turnBotChain").cloned();
        let before = header_chain();

        let typed = |record: &Record| matches!(record, Record::Item(item) if matches!(&item.body, Slot::Inline(body) if body.to_string().contains("Give bob")));
        *crate::session::testing::lock(&rig.store.fail_when) = Some((Box::new(typed), false));
        go.notify_one();
        took.notified().await;
        assert_eq!(outcome.lock().unwrap().take(), Some(Err(crate::session::RunError::NotApplied)), "the message was not stored");
        assert_eq!((handle.cell.turn_chain.hop(), handle.cell.turn_chain.bots()), (1, vec!["bob".to_owned()]), "the turn is still bob's");
        assert!(hand_back_refused(&handle, "bob"));
        eventually_on!(&[&handle.cell.stepped], || (handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
        assert_eq!(header_chain(), before, "the header keeps the chain the stored conversation has");
        assert!(!handle.cell.queued.load().is_empty(), "the message waits in the queue");
        end.notify_one();
        eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_persons_message_whose_consume_was_not_stored_leaves_the_bots_chain() {
        a_persons_message_that_was_not_stored_leaves_the_bots_chain(Steer::Consumed).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_persons_message_whose_flushed_steer_was_not_stored_leaves_the_bots_chain() {
        a_persons_message_that_was_not_stored_leaves_the_bots_chain(Steer::Flushed).await;
    }

    /// A fire behind a running turn waits in the queue (never steered into it); cancelled there it
    /// leaves the queue and never runs. Every wait below is on a signal (the script's own, or a step
    /// of the thread's actor), never on the clock, so a loaded machine cannot change the outcome.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_fire_behind_a_running_turn_waits_and_a_cancel_drops_it_unrun() {
        let rig = Rig::new();
        let hold = Arc::new(tokio::sync::Notify::new());
        let runs: Arc<Mutex<Vec<String>>> = Arc::default();
        let ran = Arc::new(tokio::sync::Notify::new());
        let (gate, record, said) = (hold.clone(), runs.clone(), ran.clone());
        rig.set_script(Arc::new(move |run| {
            let (gate, record, said) = (gate.clone(), record.clone(), said.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                record.lock().unwrap().push(run.input_body["content"].to_string());
                said.notify_waiters();
                gate.notified().await;
                crate::session::RunOutcome::Completed(Box::default())
            })
        }));
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        let handle = start_thread(&directory).await;
        turn(&handle, "user work", "op-1").await;
        eventually_on!(&[&ran, &handle.cell.stepped], || (runs.lock().unwrap().len() == 1).then_some(())).await;
        let cancel = CancellationToken::new();
        let waiting = {
            let (directory, cancel, thread) = (directory.clone(), cancel.clone(), handle.id.clone());
            tokio::spawn(async move { directory.run_routine_turn(routine("routine_2", &thread), Box::new(|| {}), cancel).await })
        };
        eventually_on!(&[&handle.cell.stepped], || (handle.cell.queued.load().len() == 1).then_some(())).await;
        assert!(handle.cell.queued.load().len() == 1, "the fire rides the thread's queue");
        // A removal the store refuses leaves the fire queued, still waited on, with its start.
        let removal = |record: &mixdog_store::schema::record::Record| matches!(record, mixdog_store::schema::record::Record::Queue(queue) if queue.action == mixdog_store::schema::record::QueueAction::Dequeue);
        *crate::session::testing::lock(&rig.store.fail_when) = Some((Box::new(removal), false));
        let params = json!({ "threadId": handle.id, "opId": "cancel-lost", "queuedId": handle.cell.queue.load()[0].qid, "restore": false });
        let request = CoreRequest { method: Method("thread/queue/delete"), params, op: Some(OpId::from("cancel-lost")), ctx: CallContext::internal("test") };
        assert!(matches!(handle.request(request).await, Err(CoreError::BarrierFailed { .. })), "the removal was not saved");
        eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 1).then_some(())).await;
        assert!(!waiting.is_finished() && handle.cell.routine_starts.lock().unwrap().len() == 1);
        cancel.cancel();
        assert_eq!(waiting.await.unwrap(), TurnSettle::Cancelled);
        assert!(handle.cell.routine_starts.lock().unwrap().is_empty());
        eventually_on!(&[&handle.cell.stepped], || (handle.cell.queued.load().is_empty()).then_some(())).await;
        hold.notify_one();
        eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
        assert_eq!(runs.lock().unwrap().len(), 1, "the dropped fire never ran");
    }

    /// A waiting fire is published as its routine, never as its header; "Send now" leaves it a turn of its own, no hand-back
    /// returns its prompt, and taking it off the queue settles it. A room's queued prompt is not published.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_waiting_fire_is_named_stays_its_own_turn_and_settles_when_taken_off() {
        use crate::session::run::{DrainRequest, DrainStage, Priority};
        let rig = Rig::new();
        let hold = Arc::new(tokio::sync::Notify::new());
        let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
        let steered: Arc<Mutex<Vec<Value>>> = Arc::default();
        let (gate, record, took) = (hold.clone(), bodies.clone(), steered.clone());
        rig.set_script(Arc::new(move |run| {
            let (gate, record, took) = (gate.clone(), record.clone(), took.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let first = {
                    let mut bodies = record.lock().unwrap();
                    bodies.push(run.input_body.clone());
                    bodies.len() == 1
                };
                if first {
                    gate.notified().await;
                    let steers = run.port.take_steers(DrainRequest { stage: DrainStage::PreSend, max_priority: Priority::Next }).await.expect("take");
                    took.lock().unwrap().extend(steers.into_iter().map(|steer| steer.content));
                }
                crate::session::RunOutcome::Completed(Box::default())
            })
        }));
        let mut deps = rig.deps_parts(rig.store.clone());
        deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
        let handle = start_thread(&directory).await;
        turn(&handle, "user work", "op-1").await;
        let running = eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load_full()).await.turn.clone();
        let fire = |id: &str| {
            let (directory, thread) = (directory.clone(), handle.id.clone());
            let turn = RoutineTurn { content: json!("[Routine trigger] Your schedule fired.\n\nCheck the build"), ..routine(id, &thread) };
            tokio::spawn(async move { directory.run_routine_turn(turn, Box::new(|| {}), CancellationToken::new()).await })
        };
        let published = || handle.cell.view.load_full().state.queued.clone().unwrap_or_default();
        let first = fire("routine_1");
        eventually_on!(&[&handle.cell.stepped], || (published().len() == 1).then_some(())).await;
        let second = fire("routine_2");
        eventually_on!(&[&handle.cell.stepped], || (published().len() == 2).then_some(())).await;
        assert!(directory.submit_member_turn(&handle.id, &json!("[mixdog-runtime] Group room \"x\"."), "rsub_1", 1, "").await);
        eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 3 && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
        assert_eq!(published().len(), 2, "the room's prompt is not published");
        let row = published()[1].clone();
        assert_eq!((row["text"].clone(), row["routineTrigger"]["name"].clone()), (json!("Check the build"), json!("daily")));

        let delete = |id: Value, op: &'static str| {
            let handle = handle.clone();
            async move {
                let mut params = json!({ "threadId": handle.id, "opId": op, "restore": true });
                if !id.is_null() {
                    params["queuedId"] = id;
                }
                let request = CoreRequest { method: Method("thread/queue/delete"), params, op: Some(OpId::from(op)), ctx: CallContext::internal("test") };
                let Ok(Reply::Value(value)) = handle.request(request).await else { panic!("the queue answers") };
                value
            }
        };
        assert_eq!(delete(Value::Null, "restore-all").await["count"], json!(0), "no fire goes back to a composer");
        let cancelled = delete(row["id"].clone(), "cancel-2").await;
        assert_eq!((cancelled["count"].clone(), cancelled["text"].clone()), (json!(1), json!("")));
        assert_eq!(second.await.unwrap(), TurnSettle::Cancelled);

        let qid = published()[0]["id"].as_str().expect("queued id").to_owned();
        // A take-over of a fire (a 1.5.10 client's "Send now" on its bubble) is only refused; "Send now" itself moves it up.
        let params = json!({ "threadId": handle.id, "opId": "take-1", "turnId": running, "queuedId": qid });
        let request = CoreRequest { method: Method("turn/takeover"), params, op: Some(OpId::from("take-1")), ctx: CallContext::internal("test") };
        let Ok(Reply::Value(receipt)) = handle.request(request).await else { panic!("a receipt") };
        assert_eq!(receipt["kind"], "refused", "{receipt}");
        assert_eq!(published()[0]["priority"], "later", "the refusal moves nothing");
        handle.cell.steer(Some(&running), qid.into()).expect("sent now");
        eventually_on!(&[&handle.cell.stepped], || (published().first().is_some_and(|row| row["priority"] == "now")).then_some(())).await;
        assert!(!handle.cell.run.load_full().expect("still running").cancel.is_aborted());
        hold.notify_one();
        assert!(matches!(first.await.unwrap(), TurnSettle::Done { .. }));
        assert!(!format!("{:?}", steered.lock().unwrap()).contains("Check the build"), "never steered into the running turn");
        assert_eq!(bodies.lock().unwrap()[1]["meta"]["transcript"]["routineTrigger"], json!({ "kind": "schedule", "name": "daily" }));
    }

    /// A fire that lost its start record before it ran (the core restarted) still runs unattended, with the selection its
    /// entry keeps; one stored without its marker, with none. Neither goes back to a composer, nor does a wake.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_queued_fire_without_its_start_record_runs_unattended_from_its_entry() {
        let rig = Rig::new();
        let hold = Arc::new(tokio::sync::Notify::new());
        /// A run's `unattended`, skill selection and restored routine name.
        type Ran = (bool, Option<String>, Option<String>);
        let runs: Arc<Mutex<Vec<Ran>>> = Arc::default();
        let (gate, record) = (hold.clone(), runs.clone());
        rig.set_script(Arc::new(move |run| {
            let (gate, record) = (gate.clone(), record.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let first = {
                    let mut runs = record.lock().unwrap();
                    runs.push((run.unattended, run.skill_selection.clone(), run.restored_routine.as_ref().map(|routine| routine.name.clone())));
                    runs.len() == 1
                };
                if first {
                    gate.notified().await;
                }
                crate::session::RunOutcome::Completed(Box::default())
            })
        }));
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        let handle = start_thread(&directory).await;
        turn(&handle, "user work", "op-1").await;
        eventually_on!(&[&handle.cell.stepped], || (runs.lock().unwrap().len() == 1).then_some(())).await;
        let fire = {
            let (directory, thread) = (directory.clone(), handle.id.clone());
            tokio::spawn(async move { directory.run_routine_turn(routine("routine_1", &thread), Box::new(|| {}), CancellationToken::new()).await })
        };
        eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 1).then_some(())).await;
        handle.cell.routine_starts.lock().unwrap().clear();
        // As 1.5.10 stored a fire: sent inside the core, with no marker.
        let params = json!({ "threadId": handle.id, "opId": "op-2", "input": { "prompt": "[Routine trigger] Your webhook fired.\n\nuse a skill" } });
        let request = CoreRequest { method: Method("turn/start"), params, op: Some(OpId::from("op-2")), ctx: CallContext::internal("test") };
        let Ok(Reply::Value(queued)) = handle.request(request).await else { panic!("queued") };
        assert_eq!(queued["kind"], "queued");
        assert!(directory.wake_turn(&handle.id, "A task reported back", "wake_1", 0).await.is_some());
        // A send inside the core that is of no known kind is the app's too: not taken over with, not handed back.
        let params = json!({ "threadId": handle.id, "opId": "op-3", "input": { "prompt": "a bot's note" } });
        let request = CoreRequest { method: Method("turn/start"), params, op: Some(OpId::from("op-3")), ctx: CallContext::internal("test") };
        let Ok(Reply::Value(note)) = handle.request(request).await else { panic!("queued") };
        let running = handle.cell.run.load_full().expect("still running").turn.clone();
        let params = json!({ "threadId": handle.id, "opId": "take-note", "turnId": running, "queuedId": note["queuedId"] });
        let request = CoreRequest { method: Method("turn/takeover"), params, op: Some(OpId::from("take-note")), ctx: CallContext::internal("test") };
        let Ok(Reply::Value(receipt)) = handle.request(request).await else { panic!("a receipt") };
        assert_eq!(receipt["kind"], "refused", "{receipt}");
        let params = json!({ "threadId": handle.id, "opId": "restore-all", "restore": true });
        let request = CoreRequest { method: Method("thread/queue/delete"), params, op: Some(OpId::from("restore-all")), ctx: CallContext::internal("test") };
        let Ok(Reply::Value(restored)) = handle.request(request).await else { panic!("the queue answers") };
        assert_eq!((restored["count"].clone(), handle.cell.queue.load().len()), (json!(0), 4));
        hold.notify_one();
        eventually_on!(&[&handle.cell.stepped], || (runs.lock().unwrap().len() == 5 && idle(&handle)).then_some(())).await;
        let _ = fire.await;
        let runs = runs.lock().unwrap();
        let restored: Vec<_> = runs.iter().filter(|run| run.2.is_some()).cloned().collect();
        assert_eq!(restored, [(true, Some(String::new()), Some(String::new())), (true, Some("Check the build".to_owned()), Some("daily".to_owned()))]);
    }

    /// A record read that the lane refuses is an error: not a closed or missing thread.
    #[tokio::test]
    async fn a_home_thread_record_that_was_not_read_is_an_error_not_a_closed_thread() {
        let rig = Rig::new();
        let directory = SessionDirectory::new(rig.deps());
        let id = ThreadId::from("sess_none");
        assert!(!directory.home_thread_open(&id).await.unwrap());
        let _refused = mixdog_rt::testing::refuse_jobs_on_this_thread();
        assert!(directory.home_thread_open(&id).await.is_err());
        assert!(directory.try_stored_header(&id).await.is_err());
        // The lossy view for read-only callers still reads as unknown.
        assert!(directory.stored_header(&id).await.is_none());
    }

    /// A bot's home chat (`sess_home_*`) is woken by a background completion the way a Lead session is: the completion is a new
    /// turn's input, after a person's turn and after a routine turn alike.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_background_completion_wakes_a_bots_home_chat_after_a_persons_turn_and_after_a_routine_turn() {
        use mixdog_tools::exec::TaskNotifier;
        let rig = Rig::new();
        let inputs: Arc<Mutex<Vec<Value>>> = Arc::default();
        let seen = inputs.clone();
        rig.set_script(Arc::new(move |run| {
            let seen = seen.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                seen.lock().unwrap().push(run.input_body.clone());
                crate::session::RunOutcome::Completed(Box::default())
            })
        }));
        let directory = SessionDirectory::new(rig.deps());
        let id = ThreadId::from("sess_home_my_bot");
        let header = json!({ "agent": "my.bot", "provider": crate::session::tests::ROUTE_PROVIDER, "model": crate::session::tests::ROUTE_MODEL });
        directory.create_with_id(id.clone(), header.as_object().cloned().unwrap(), json!({})).await.expect("the home chat");
        let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("opened");
        let ran = |count: usize| {
            let (inputs, handle) = (inputs.clone(), handle.clone());
            async move {
                eventually_on!(&[&handle.cell.stepped], || (inputs.lock().unwrap().len() == count && idle(&handle)).then_some(())).await;
                inputs.lock().unwrap()[count - 1].clone()
            }
        };

        turn(&handle, "start the build", "op-1").await;
        assert_eq!(ran(1).await["content"], json!("start the build"));
        directory.finished(&id, "shell", "job-1", "completed", "job-1 finished.".into()).await;
        let woken = ran(2).await;
        assert_eq!((woken["content"].clone(), woken["meta"]["source"].clone()), (json!("job-1 finished."), json!("task-notification")));
        assert_eq!(rig.wakes.user_prompts(&id), 1, "the person's prompt restarts the check-in waits; a completion's wake does not");

        let settle = directory.run_routine_turn(routine("routine_1", &id), Box::new(|| {}), CancellationToken::new()).await;
        assert!(matches!(settle, TurnSettle::Done { .. }), "{settle:?}");
        assert_eq!(ran(3).await["meta"]["transcript"]["submissionIds"], json!(["routine_1"]));
        directory.finished(&id, "agent", "task-2", "completed", "task-2 finished.".into()).await;
        let woken = ran(4).await;
        assert_eq!((woken["content"].clone(), woken["meta"]["source"].clone()), (json!("task-2 finished."), json!("task-notification")));
    }
}
