//! A model call cut in its tool calls and tried again: what every client shows of the cards of the cut attempt.
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering::SeqCst;

use mixdog_core_api::Reply;
use mixdog_core_api::ThreadHandle;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::ItemId;
use mixdog_core_api::ids::SubscriptionId;
use mixdog_core_api::mock::MockConnection;
use mixdog_core_api::mock::MockLimits;
use mixdog_core_api::thread::Stop;
use mixdog_protocol::ItemMeta;
use mixdog_protocol::MaybeBlob;
use mixdog_protocol::ThreadItem;
use mixdog_protocol::ToolRun;
use mixdog_rt::CancellationToken;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::sync::oneshot;

use crate::session::RunOutcome;
use crate::session::SessionDirectory;
use crate::session::SessionHandle;
use crate::session::run::CallMark;
use crate::session::run::Compaction;
use crate::session::run::ItemCommit;
use crate::session::run::RunPort;
use crate::session::run::Thought;
use crate::session::store::CoreThreadFeeds;
use crate::session::testing::Rig;
use crate::session::tests::caught_up;
use crate::session::tests::request;
use crate::session::tests::settled_idle;
use crate::session::tests::start_thread;
use crate::session::tests::turn;

fn is_text(item: &Value) -> bool {
    item["type"] == "agentMessage"
}

/// A row as a person sees it: a card by its item, its tool and its call; a text or a thought by what it says. `None` for one
/// not drawn.
fn row_of(item: &Value) -> Option<String> {
    let word = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    if is_text(item) {
        return Some(word(&item["text"]).trim().to_owned()).filter(|text| !text.is_empty());
    }
    if item["type"] == "reasoning" {
        return Some(format!("thinking {}", word(&item["content"][0])));
    }
    if item["type"] != "toolCall" {
        return None;
    }
    let call = if item["run"]["callId"].is_string() { &item["run"]["callId"] } else { &item["meta"]["ext"]["callId"] };
    let done = if item["run"]["result"].is_null() { "" } else { " done" };
    Some(format!("{} {} {}{done}", word(&item["id"]), word(&item["name"]), word(call)))
}

/// A subscribed client: the rows it holds, folded from the frames it is sent as the clients fold them. A card that left it and
/// comes back, or changes its place among the others, fails the test.
struct Client {
    name: String,
    conn: MockConnection,
    _feed: Arc<dyn mixdog_core_api::feed::FeedSource>,
    units: Vec<(String, Vec<Value>)>,
    loose: Vec<Value>,
    streaming: Option<Value>,
    gone: HashSet<String>,
    /// Every item told as started, as it was told.
    started: Vec<Value>,
}

impl Client {
    async fn attach(directory: &SessionDirectory, handle: &SessionHandle, number: u64, positioned: bool) -> Self {
        let name = format!("client-{number}");
        let conn = MockConnection::new(ConnectionId(100 + number), MockLimits::default());
        let params = json!({ "threadId": handle.id, "window": { "lastItems": 32 }, "positionedWindow": positioned });
        let opened = directory.open_handle(&handle.id, &CallContext::internal("test")).await.expect("open");
        let Reply::Subscribe(reply) = opened.request(request("thread/resume", params, &name)).await.expect("thread/resume") else {
            panic!("thread/resume subscribes");
        };
        let sub = SubscriptionId::from(name.clone());
        let attached = mixdog_core_api::feed::subscribe(&reply.feed, sub, reply.window, reply.resume_from, &conn).expect("attach");
        mixdog_core_api::sink::ConnectionSink::send_control_release(&conn, bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
        Self { name, conn, _feed: reply.feed, units: Vec::new(), loose: Vec::new(), streaming: None, gone: HashSet::new(), started: Vec::new() }
    }

    fn items(&self) -> impl Iterator<Item = &Value> {
        self.units.iter().flat_map(|(_, items)| items).chain(&self.loose)
    }

    fn rows(&self) -> Vec<String> {
        self.items().filter_map(row_of).collect()
    }

    fn cards(&self) -> Vec<String> {
        self.items().filter(|item| item["type"] == "toolCall").map(|item| item["id"].as_str().unwrap_or_default().to_owned()).collect()
    }

    fn inputs(&self) -> Vec<Value> {
        self.items().filter(|item| item["type"] == "toolCall").map(|item| item["input"].clone()).collect()
    }

    fn read(&mut self) {
        for frame in self.conn.drain_text() {
            let Some((_, frame)) = frame.split_once(':').filter(|(lane, _)| *lane != "control") else { continue };
            let frame: Value = serde_json::from_str(frame).expect("a lane frame is JSON");
            let before = self.cards();
            self.fold(&frame);
            let after = self.cards();
            let name = &self.name;
            let stayed: Vec<_> = before.iter().filter(|card| after.contains(card)).collect();
            let kept: Vec<_> = after.iter().filter(|card| before.contains(card)).collect();
            assert_eq!(stayed, kept, "{name}: a card changed its place with {frame}");
            assert!(after.iter().all(|card| !self.gone.contains(card)), "{name}: a card came back with {frame}");
            self.gone.extend(before.into_iter().filter(|card| !after.contains(card)));
        }
    }

    fn fold(&mut self, frame: &Value) {
        let params = &frame["params"];
        let unit_of =
            |unit: &Value| (unit["position"].as_str().expect("a unit's position").to_owned(), unit["items"].as_array().cloned().expect("a unit's items"));
        match frame["method"].as_str().unwrap_or_default() {
            "thread/snapshot" => {
                let added = params["window"]["added"].as_array().into_iter().flatten();
                self.units = added.flat_map(|range| range["units"].as_array().into_iter().flatten()).map(unit_of).collect();
                self.loose = params["items"].as_array().cloned().unwrap_or_default();
                self.streaming = self.loose.iter().find(|item| is_text(item) && item["meta"]["status"] == "inProgress").map(|item| item["id"].clone());
            }
            method @ ("item/started" | "item/completed") => {
                let (item, started) = (&params["item"], method == "item/started");
                let withdrawn = item["meta"]["ext"]["withdrawn"] == true;
                if started {
                    self.started.push(item.clone());
                }
                if is_text(item) {
                    self.streaming = started.then(|| item["id"].clone());
                }
                if withdrawn || (is_text(item) && started) {
                    self.loose.retain(|held| held["id"] != item["id"]);
                }
                if withdrawn || self.units.iter().any(|(_, items)| items.iter().any(|held| held["id"] == item["id"])) {
                    return;
                }
                match self.loose.iter_mut().find(|held| held["id"] == item["id"]) {
                    Some(held) => *held = item.clone(),
                    None => self.loose.push(item.clone()),
                }
            }
            "item/agentMessage/delta" => {
                let live = self.loose.iter_mut().find(|held| held["id"] == params["itemId"]).expect("the text a delta grows");
                live["text"] = json!(format!("{}{}", live["text"].as_str().unwrap_or_default(), params["delta"].as_str().unwrap_or_default()));
            }
            "item/reasoning/textDelta" => {
                let live = self.loose.iter_mut().find(|held| held["id"] == params["itemId"]).expect("the thought a delta grows");
                live["content"] = json!([format!("{}{}", live["content"][0].as_str().unwrap_or_default(), params["delta"].as_str().unwrap_or_default())]);
            }
            "thread/transcript/changed" if !params["change"].is_null() => {
                let change = &params["change"];
                assert_ne!(change["op"], "remove", "no record of these turns is removed");
                let (position, items) = unit_of(&change["unit"]);
                self.loose.retain(|held| !items.iter().any(|item| item["id"] == held["id"]));
                match self.units.iter_mut().find(|(held, _)| *held == position) {
                    Some((_, held)) => *held = items,
                    None => self.units.push((position, items)),
                }
            }
            "turn/started" | "turn/completed" => {
                let streaming = self.streaming.take();
                self.loose.retain(|held| held["meta"]["ext"]["provisional"] != true && Some(&held["id"]) != streaming.as_ref());
            }
            _ => {}
        }
    }
}

/// A thread whose turns the test plays, watched by clients: one that holds a positioned window, and one of the older kind.
struct Stage {
    rig: Rig,
    directory: SessionDirectory,
    handle: Arc<SessionHandle>,
    runs: mpsc::UnboundedReceiver<(RunPort, oneshot::Sender<RunOutcome>)>,
    run: Option<(RunPort, oneshot::Sender<RunOutcome>)>,
    clients: Vec<Client>,
    text: Option<(ItemId, String)>,
    ids: u64,
    /// The attempts so far: the run names no card as one of an attempt before.
    attempt: u64,
    _data: Option<tempfile::TempDir>,
}

impl Stage {
    /// A thread watched by both clients, in its first turn.
    async fn new() -> Self {
        let data = tempfile::tempdir().expect("data dir");
        let store = crate::session::tests::real_store(data.path()).await;
        Self::over(Rig::new(), store, Some(data)).await
    }

    async fn over(rig: Rig, store: Arc<dyn crate::session::ThreadStore>, data: Option<tempfile::TempDir>) -> Self {
        rig.clock.0.store(10_000, SeqCst);
        let (runs_tx, runs) = mpsc::unbounded_channel();
        rig.set_script(Arc::new(move |run| {
            let runs = runs_tx.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let (end, ended) = oneshot::channel();
                let _ = runs.send((run.port.clone(), end));
                tokio::select! {
                    outcome = ended => outcome.unwrap_or(RunOutcome::Interrupted),
                    () = run.cancel.cancelled() => RunOutcome::Interrupted,
                }
            })
        }));
        let mut deps = rig.deps_parts(store);
        deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
        deps.feeds = Arc::new(CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;
        let mut stage = Self { rig, directory, handle, runs, run: None, clients: Vec::new(), text: None, ids: 0, attempt: 0, _data: data };
        stage.attach(true).await;
        stage.attach(false).await;
        stage.turn().await;
        stage
    }

    fn id(&mut self) -> u64 {
        self.ids += 1;
        self.ids
    }

    async fn attach(&mut self, positioned: bool) {
        let number = self.id();
        self.clients.push(Client::attach(&self.directory, &self.handle, number, positioned).await);
    }

    async fn turn(&mut self) {
        let number = self.id();
        turn(&self.handle, &format!("prompt {number}"), &format!("op-turn-{number}")).await;
        let begun = crate::session::testing::awaiting(|| "the run to start".to_owned(), self.runs.recv()).await;
        self.run = begun;
    }

    fn port(&self) -> &RunPort {
        &self.run.as_ref().expect("a turn runs").0
    }

    /// The name the run gives the card of `call` in this attempt.
    fn card(&self, call: &str) -> ItemId {
        match self.attempt {
            0 => ItemId::from(format!("call:{call}")),
            attempt => ItemId::from(format!("call:{call}:{attempt}")),
        }
    }

    /// The model streams `text`, in the segment open now or in a new one.
    async fn says(&mut self, text: &str) {
        if self.text.is_none() {
            let id = ItemId::from(format!("itm_{:032x}", self.id()));
            let item =
                ThreadItem::AgentMessage { id: id.clone(), text: MaybeBlob::Inline(String::new()), imported_tool_runs: Vec::new(), meta: ItemMeta::default() };
            self.port().item_started(item).await.expect("text started");
            self.text = Some((id, String::new()));
        }
        let (id, said) = self.text.as_mut().expect("the text open");
        said.push_str(text);
        let id = id.clone();
        self.port().delta(id, text.to_owned()).await.expect("text");
    }

    /// The text open now is final.
    async fn settles(&mut self) -> Option<(ItemId, String)> {
        let open = self.text.take();
        if let Some((id, _)) = &open {
            self.port().text_settled(id.clone()).await.expect("text settled");
        }
        open
    }

    /// The model thinks `text`, not finished yet.
    async fn thinks(&mut self, text: &str) -> Thought {
        let id = ItemId::from(format!("itm_{:032x}", self.id()));
        let item = ThreadItem::Reasoning { id: id.clone(), summary: Vec::new(), content: Vec::new(), meta: ItemMeta::default() };
        self.port().item_started(item).await.expect("a thought");
        self.port().reasoning_delta(id.clone(), text.to_owned()).await.expect("its words");
        Thought { id, text: text.to_owned(), started_at: 10_000, at: 12_000, redacted: false }
    }

    /// The model starts to stream the call `call` of `tool`; the text before it settles.
    async fn starts(&self, call: &str, tool: &str) {
        if let Some((id, _)) = &self.text {
            self.port().text_settled(id.clone()).await.expect("text settled");
        }
        self.tells(call, tool, json!({}), true).await;
    }

    async fn completes(&self, call: &str, tool: &str) {
        self.tells(call, tool, json!({ "file_path": format!("{call}.rs") }), false).await;
    }

    async fn tells(&self, call: &str, tool: &str, input: Value, streaming: bool) {
        let mut meta = ItemMeta::default();
        if streaming {
            meta.ext.insert("inputStreaming".into(), json!(true));
        }
        let run = Box::new(ToolRun { call_id: Some(call.to_owned()), count: Some(1), completed_count: Some(0), live: Some(true), ..Default::default() });
        let id = self.card(call);
        self.port().item_started(ThreadItem::ToolCall { id, name: tool.to_owned(), input, output: None, run, meta }).await.expect("a call");
    }

    /// The attempt is cut, as the run host reports it: a text it said is kept as a message of its own.
    async fn cut(&mut self) {
        let shown = match self.text.take() {
            Some((id, said)) if !said.trim().is_empty() => {
                self.port().call_mark(CallMark::AttemptCallsCut).await.expect("the cut");
                self.message(id, &said, &[]).await;
                Vec::new()
            }
            text => text.into_iter().collect(),
        };
        let shown = shown.into_iter().map(|(id, said)| crate::session::run::ShownPart::Text(id, said)).collect();
        self.port().queue_display_settled(shown).await.expect("the attempt settles");
        self.attempt += 1;
    }

    /// The run goes on with another model.
    async fn falls_back(&self) {
        let route = mixdog_app_protocol::v2::thread::ThreadRoute { session_model: Some("other".into()), ..Default::default() };
        self.port().section(mixdog_core_ports::ports::threads::Section::Route(route)).await.expect("the route");
    }

    async fn message(&self, iid: ItemId, text: &str, calls: &[(&str, &str)]) {
        let calls: Vec<Value> =
            calls.iter().map(|(call, tool)| json!({ "id": call, "name": tool, "arguments": { "file_path": format!("{call}.rs") } })).collect();
        let mut body = json!({ "role": "assistant", "content": text });
        if !calls.is_empty() {
            body["toolCalls"] = json!(calls);
        }
        self.port().commit_item(ItemCommit { iid, role: Some("assistant".into()), model: true, visible: true, body, prompt: None }).await.expect("a message");
    }

    /// The attempt ends whole: its message, with `calls`.
    async fn commits(&mut self, calls: &[(&str, &str)]) {
        let id = self.id();
        let (iid, text) = self.text.take().unwrap_or_else(|| (ItemId::from(format!("itm_{id:032x}")), String::new()));
        self.message(iid, &text, calls).await;
        self.attempt += 1;
    }

    async fn answers(&mut self, call: &str) {
        let iid = ItemId::from(format!("itm_{:032x}", self.id()));
        let body = json!({ "role": "tool", "toolCallId": call, "content": format!("result of {call}") });
        self.port().commit_item(ItemCommit { iid, role: Some("tool".into()), model: true, visible: true, body, prompt: None }).await.expect("a result");
    }

    async fn ends(&mut self, outcome: RunOutcome) {
        let (_, end) = self.run.take().expect("a turn runs");
        let _ = end.send(outcome);
        self.text = None;
        self.attempt += 1;
        let handle = &self.handle;
        crate::eventually_on!(&[&handle.cell.stepped], || settled_idle(handle).then_some(())).await;
    }

    /// The rows of the thread once all it accepted is out, the same to every client.
    async fn rows(&mut self) -> Vec<String> {
        caught_up(&self.handle).await;
        self.handle.current_view().await;
        let (handle, clients) = (&self.handle, std::sync::Mutex::new(&mut self.clients));
        let core = || -> Vec<String> {
            let view = handle.cell.view.load_full();
            view.items.iter().filter_map(|item| row_of(&serde_json::to_value(&**item).expect("an item is JSON"))).collect()
        };
        let differ = || {
            let held: Vec<_> = clients.lock().unwrap().iter().map(|client| (client.name.clone(), client.rows())).collect();
            format!("every client to hold {:?}, held {held:?}", core())
        };
        crate::session::testing::eventually_on_awaiting(differ, &[&handle.cell.stepped], || {
            let core = core();
            let mut clients = clients.lock().unwrap();
            clients.iter_mut().for_each(Client::read);
            (handle.cell.unacked.load(SeqCst) == 0 && clients.iter().all(|client| client.rows() == core)).then_some(core)
        })
        .await
    }

    /// Waits until the cards show `inputs` to every client.
    async fn shows_inputs(&mut self, inputs: &[Value]) {
        let (handle, clients) = (&self.handle, std::sync::Mutex::new(&mut self.clients));
        let held = || clients.lock().unwrap().iter().map(Client::inputs).collect::<Vec<_>>();
        let differ = || format!("every client to show {inputs:?}, showed {:?}", held());
        crate::session::testing::eventually_on_awaiting(differ, &[&handle.cell.stepped], || {
            clients.lock().unwrap().iter_mut().for_each(Client::read);
            held().iter().all(|held| held == inputs).then_some(())
        })
        .await;
    }
}

/// `rows` without their texts.
fn cards(rows: Vec<String>) -> Vec<String> {
    rows.into_iter().filter(|row| row.starts_with("call:")).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_calls_of_a_retry_take_the_cards_of_the_cut_attempt_in_their_order() {
    let mut stage = Stage::new().await;
    stage.starts("a", "read").await;
    stage.completes("a", "read").await;
    stage.starts("b", "grep").await;
    assert_eq!(stage.rows().await, ["call:a read a", "call:b grep b"]);
    stage.cut().await;
    assert_eq!(stage.rows().await, ["call:a read a", "call:b grep b"], "the cards wait for the retry");
    stage.attach(true).await;
    stage.attach(false).await;
    assert_eq!(stage.rows().await, ["call:a read a", "call:b grep b"], "a client that comes in between holds them too");

    stage.rig.clock.0.store(20_000, SeqCst);
    stage.starts("c", "shell").await;
    assert_eq!(stage.rows().await, ["call:a shell c", "call:b grep b"]);
    let taken = stage.clients[0].loose.iter().find(|item| item["id"] == "call:a").cloned().expect("the card taken");
    assert_eq!(taken["input"], json!({}), "nothing of the call before shows under the new title");
    assert_eq!(taken["run"]["startedAt"], 20_000);
    stage.starts("d", "read").await;
    stage.starts("e", "read").await;
    stage.completes("c", "shell").await;
    assert_eq!(stage.rows().await, ["call:a shell c", "call:b read d", "call:e:1 read e"]);
    stage.commits(&[("c", "shell"), ("d", "read"), ("e", "read")]).await;
    assert_eq!(stage.rows().await, ["call:a shell c", "call:b read d", "call:e:1 read e"]);
    for call in ["d", "c", "e"] {
        stage.answers(call).await;
    }
    assert_eq!(stage.rows().await, ["call:a shell c done", "call:b read d done", "call:e:1 read e done"]);
    stage.ends(RunOutcome::Completed(Default::default())).await;
    let stored = stage.directory.history_items(&stage.handle.id).await.expect("history");
    let stored: Vec<String> = stored.iter().filter_map(|item| row_of(&serde_json::to_value(item).expect("an item is JSON"))).collect();
    assert_eq!(stored, ["call:a shell c", "call:b read d", "call:e:1 read e"], "the history names the cards the same");
}

/// A thought between two texts of one response stands between them for every client, one that comes in before the response is
/// stored among them, and in the history.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thought_between_two_texts_keeps_its_place_for_every_client() {
    let mut stage = Stage::new().await;
    stage.says("Reading.").await;
    let (first, _) = stage.settles().await.expect("the first text");
    let thought = stage.thinks("weighing").await;
    assert_eq!(stage.rows().await, ["Reading.", "thinking weighing"]);
    stage.port().thought_settled(thought.clone()).await.expect("the thought settles");
    stage.says("Done.").await;
    let expected = ["Reading.", "thinking weighing", "Done."];
    assert_eq!(stage.rows().await, expected);
    stage.attach(true).await;
    stage.attach(false).await;
    assert_eq!(stage.rows().await, expected);
    let (last, _) = stage.settles().await.expect("the last text");
    let segments = json!([
        { "id": first.as_str(), "len": "Reading.".len(), "after": 0 },
        { "id": thought.id.as_str(), "len": 0, "after": 0, "thought": thought.row() },
        { "id": last.as_str(), "len": "Done.".len(), "after": 0 },
    ]);
    let body = json!({ "role": "assistant", "content": "Reading.Done.", "meta": { "segments": segments } });
    let reply = ItemCommit { iid: first, role: Some("assistant".into()), model: true, visible: true, body, prompt: None };
    stage.port().commit_item(reply).await.expect("the reply");
    assert_eq!(stage.rows().await, expected);
    stage.ends(RunOutcome::Completed(Default::default())).await;
    let stored = stage.directory.history_items(&stage.handle.id).await.expect("history");
    let stored: Vec<Value> = stored.iter().map(|item| serde_json::to_value(item).expect("an item is JSON")).collect();
    assert_eq!(stored.iter().filter_map(row_of).collect::<Vec<_>>(), expected);
    let told = stored.iter().find(|item| item["type"] == "reasoning").expect("the thought");
    assert_eq!((&told["meta"]["at"], &told["meta"]["ext"]["startedAt"]), (&json!(12_000), &json!(10_000)), "{told}");
}

/// What a reply thinks and says after some of its calls stands below them for every client, one that comes in at any point of
/// the reply among them, before its message is stored, after it, and in the history.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_follows_the_calls_of_a_reply_stands_below_them_for_every_client() {
    let mut stage = Stage::new().await;
    stage.starts("a", "read").await;
    stage.starts("b", "grep").await;
    let thought = stage.thinks("weighing").await;
    stage.port().thought_settled(thought.clone()).await.expect("the thought settles");
    let mut expected = vec!["call:a read a", "call:b grep b", "thinking weighing"];
    for step in ["c", "Done.", "d"] {
        stage.attach(true).await;
        stage.attach(false).await;
        assert_eq!(stage.rows().await, expected);
        match step {
            "c" => {
                stage.starts("c", "read").await;
                stage.completes("a", "read").await;
                expected.push("call:c read c");
            }
            "d" => {
                stage.starts("d", "read").await;
                expected.push("call:d read d");
            }
            text => {
                stage.says(text).await;
                expected.push(text);
            }
        }
        assert_eq!(stage.rows().await, expected);
    }
    stage.attach(true).await;
    stage.attach(false).await;
    assert_eq!(stage.rows().await, expected);
    let (text, _) = stage.text.take().expect("the text");
    let calls: Vec<Value> =
        [("a", "read"), ("b", "grep"), ("c", "read"), ("d", "read")].map(|(id, name)| json!({ "id": id, "name": name, "arguments": {} })).into();
    let segments = json!([
        { "id": thought.id.as_str(), "len": 0, "after": 2, "thought": thought.row() },
        { "id": text.as_str(), "len": "Done.".len(), "after": 3 },
    ]);
    let body = json!({ "role": "assistant", "content": "Done.", "toolCalls": calls, "meta": { "segments": segments } });
    stage
        .port()
        .commit_item(ItemCommit { iid: text, role: Some("assistant".into()), model: true, visible: true, body, prompt: None })
        .await
        .expect("the reply");
    assert_eq!(stage.rows().await, expected);
    stage.ends(RunOutcome::Completed(Default::default())).await;
    let stored = stage.directory.history_items(&stage.handle.id).await.expect("history");
    let stored: Vec<String> = stored.iter().filter_map(|item| row_of(&serde_json::to_value(item).expect("an item is JSON"))).collect();
    assert_eq!(stored, expected);
}

/// A turn that ends in the middle of a thought, stopped or failed (a watchdog's stop), and one whose response never came to be
/// stored: every client keeps what was said and thought, in its order.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_thoughts_of_a_turn_cut_short_stay_below_the_work_before_them() {
    for stopped in [true, false] {
        let mut stage = Stage::new().await;
        stage.starts("a", "read").await;
        stage.commits(&[("a", "read")]).await;
        stage.answers("a").await;
        stage.says("Reading.").await;
        stage.settles().await;
        let first = stage.thinks("first").await;
        stage.port().thought_settled(first).await.expect("the thought settles");
        stage.says("Hm.").await;
        stage.settles().await;
        stage.thinks("second").await;
        let expected = ["call:a read a done", "Reading.", "thinking first", "Hm.", "thinking second"];
        assert_eq!(stage.rows().await, expected);
        let failed = mixdog_protocol::TurnError { message: "stalled".into(), data: json!({}), provider_error: None };
        stage.ends(if stopped { RunOutcome::Interrupted } else { RunOutcome::Failed(failed) }).await;
        assert_eq!(stage.rows().await, expected, "stopped: {stopped}");
        let stored = stage.directory.history_items(&stage.handle.id).await.expect("history");
        let stored: Vec<String> = stored.iter().filter_map(|item| row_of(&serde_json::to_value(item).expect("an item is JSON"))).collect();
        assert_eq!(stored, ["call:a read a", "Reading.", "thinking first", "Hm.", "thinking second"], "stopped: {stopped}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retry_that_says_something_first_shows_its_call_below_the_text() {
    let mut stage = Stage::new().await;
    stage.starts("a", "read").await;
    stage.cut().await;
    stage.says("\n").await;
    assert_eq!(stage.rows().await, ["call:a read a"], "a line break says nothing");
    stage.says("Now the file.").await;
    assert_eq!(stage.rows().await, ["Now the file."]);
    stage.starts("b", "read").await;
    assert_eq!(stage.rows().await, ["Now the file.", "call:b:1 read b"]);
    stage.commits(&[("b", "read")]).await;
    assert_eq!(stage.rows().await, ["Now the file.", "call:b:1 read b"]);
    stage.ends(RunOutcome::Completed(Default::default())).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retry_that_thinks_first_shows_its_call_below_the_thought() {
    let mut stage = Stage::new().await;
    stage.starts("a", "read").await;
    stage.cut().await;
    let thought = stage.thinks("once more").await;
    assert_eq!(stage.rows().await, ["thinking once more"]);
    stage.port().reasoning_completed(thought.id, thought.text).await.expect("the thought ends");
    stage.starts("b", "read").await;
    stage.attach(true).await;
    stage.attach(false).await;
    assert_eq!(stage.rows().await, ["thinking once more", "call:b:1 read b"]);
    stage.commits(&[("b", "read")]).await;
    assert_eq!(stage.rows().await, ["thinking once more", "call:b:1 read b"]);
    stage.ends(RunOutcome::Completed(Default::default())).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_kept_text_of_a_cut_attempt_leaves_the_cards_after_it_where_they_are() {
    let mut stage = Stage::new().await;
    stage.says("I read it.").await;
    stage.starts("a", "read").await;
    stage.cut().await;
    assert_eq!(stage.rows().await, ["I read it.", "call:a read a"]);
    stage.starts("b", "read").await;
    assert_eq!(stage.rows().await, ["I read it.", "call:a read b"]);
    stage.cut().await;
    stage.starts("c", "read").await;
    stage.commits(&[("c", "read")]).await;
    assert_eq!(stage.rows().await, ["I read it.", "call:a read c"], "cut twice, one row");
    stage.starts("d", "read").await;
    stage.cut().await;
    stage.commits(&[]).await;
    assert_eq!(stage.rows().await, ["I read it.", "call:a read c"], "a message without a call takes none");
    stage.ends(RunOutcome::Completed(Default::default())).await;
}

/// The calls of a retry come after all the cut attempt said: a card above that text is taken by none, and goes at the cut.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_card_above_a_text_of_the_cut_attempt_goes_with_the_cut() {
    let mut stage = Stage::new().await;
    stage.starts("a", "read").await;
    stage.says("And the other one.").await;
    stage.starts("b", "read").await;
    stage.cut().await;
    assert_eq!(stage.rows().await, ["And the other one.", "call:b read b"]);
    stage.starts("c", "read").await;
    stage.starts("d", "read").await;
    assert_eq!(stage.rows().await, ["And the other one.", "call:b read c", "call:d:1 read d"]);
    stage.commits(&[("c", "read"), ("d", "read")]).await;
    assert_eq!(stage.rows().await, ["And the other one.", "call:b read c", "call:d:1 read d"]);
    stage.ends(RunOutcome::Completed(Default::default())).await;
}

/// The same ids in another order: each call stands where the retry says it, and what one call is told goes to no card left.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retry_that_repeats_the_ids_names_its_own_cards_only() {
    let mut stage = Stage::new().await;
    stage.starts("a", "read").await;
    stage.starts("b", "grep").await;
    stage.cut().await;
    let early = |call: &str| json!({ "role": "tool", "toolCallId": call, "content": "early" });
    stage.starts("b", "grep").await;
    stage.port().tool_args(stage.card("b"), json!({ "pattern": "x" })).await.expect("a preview");
    stage.shows_inputs(&[json!({ "pattern": "x" }), json!({})]).await;
    assert_eq!(stage.rows().await, ["call:a grep b", "call:b grep b"]);
    stage.completes("b", "grep").await;
    stage.port().early_result(early("b")).await.expect("an early result");
    assert_eq!(stage.rows().await, ["call:a grep b done", "call:b grep b"]);
    stage.commits(&[("b", "grep")]).await;
    assert_eq!(stage.rows().await, ["call:a grep b done"], "the card no call took is gone, and the result it was not told stays");
    stage.answers("b").await;
    stage.starts("a", "read").await;
    assert_eq!(stage.rows().await, ["call:a grep b done", "call:a:2 read a"], "a call whose id another's card has in its name stands on its own");
    stage.commits(&[("a", "read")]).await;
    assert_eq!(stage.rows().await, ["call:a grep b done", "call:a:2 read a"]);
    stage.ends(RunOutcome::Completed(Default::default())).await;
}

/// Whatever ends the wait for a retry other than its calls takes the cards along, told before the cut or after it, and the next
/// turn finds none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_card_of_a_cut_attempt_outlasts_what_ends_the_wait() {
    let after = ["completed", "failed", "stop", "compaction", "fallback", "route", "steer"].map(|end| (end, true));
    let before = ["compaction", "fallback", "route", "steer"].map(|end| (end, false));
    for (end, cut_told) in after.into_iter().chain(before) {
        let mut stage = Stage::new().await;
        if !cut_told {
            // The attempt whose text is kept is told cut only once the wait is over.
            stage.says("I read it.").await;
        }
        stage.starts("a", "read").await;
        stage.starts("b", "read").await;
        if cut_told {
            stage.cut().await;
        }
        assert_eq!(cards(stage.rows().await), ["call:a read a", "call:b read b"], "{end}");
        match end {
            "completed" => stage.ends(RunOutcome::Completed(Default::default())).await,
            "failed" => stage.ends(RunOutcome::Failed(crate::session::testing::quota_error(5_000))).await,
            "stop" => {
                let ctx = CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, CancellationToken::new());
                let stopped = stage.handle.stop(Stop { turn: None, restore_prompt: None, submission_id: None, ctx }).await.expect("stop");
                assert_eq!(stopped["aborted"], true);
                stage.ends(RunOutcome::Interrupted).await;
            }
            "compaction" => {
                let summary = (ItemId::from("itm_000000000000000000000000000000ff"), json!({ "role": "user", "content": "a summary" }));
                stage.port().compacted(Compaction { replacement: vec![summary], at: 10_000, dropped_count: 1, dropped: None }).await.expect("compacted");
            }
            "fallback" => stage.falls_back().await,
            "route" => {
                let set = json!({ "threadId": stage.handle.id, "set": { "model": "another" } });
                let patch = mixdog_core_api::call::CoreRequest {
                    method: mixdog_core_api::ids::Method("thread/header/patch"),
                    params: set,
                    op: None,
                    ctx: CallContext::internal("test"),
                };
                stage.handle.request(patch).await.expect("the route");
            }
            _ => {
                let iid = ItemId::from("itm_000000000000000000000000000000fe");
                let body = json!({ "role": "user", "content": "and this" });
                stage.port().commit_item(ItemCommit { iid, role: Some("user".into()), model: true, visible: true, body, prompt: None }).await.expect("a steer");
            }
        }
        if !cut_told {
            stage.cut().await;
        }
        assert_eq!(cards(stage.rows().await), Vec::<String>::new(), "{end}, the cut told first: {cut_told}");
        stage.attach(true).await;
        if stage.run.is_none() {
            stage.turn().await;
        }
        stage.starts("c", "read").await;
        let card = format!("{} read c", stage.card("c"));
        assert_eq!(cards(stage.rows().await), [card.clone()], "{end}");
        stage.commits(&[("c", "read")]).await;
        assert_eq!(cards(stage.rows().await), [card], "{end}");
        stage.ends(RunOutcome::Completed(Default::default())).await;
    }
}

/// The retry's call and its arguments wait with the cut behind a row still being encoded: they are never told on the card as the
/// call before left it.
#[tokio::test(start_paused = true)]
async fn a_retried_calls_arguments_are_not_told_under_the_tool_of_the_cut_call() {
    let rig = Rig::new();
    let store = rig.store.clone();
    let mut stage = Stage::over(rig, store, None).await;
    stage.starts("a", "read").await;
    assert_eq!(stage.rows().await, ["call:a read a"]);
    let cpu = mixdog_rt::testing::hold_full(mixdog_rt::LaneKind::CpuInteractive);
    let row = ItemCommit {
        iid: ItemId::from("itm_000000000000000000000000000000fd"),
        role: Some("system".into()),
        model: false,
        visible: false,
        body: json!({ "role": "system", "content": "a note" }),
        prompt: None,
    };
    let queued = stage.port().queue_item(row).await.expect("the row before");
    cpu.met_by_a_submit().await;
    stage.cut().await;
    stage.starts("a", "grep").await;
    stage.port().tool_args(stage.card("a"), json!({ "pattern": "x" })).await.expect("its arguments");
    caught_up(&stage.handle).await;
    tokio::time::sleep(crate::session::phone_frame::FRAME * 2).await;
    caught_up(&stage.handle).await;
    drop(cpu);
    stage.port().saved(queued).await.expect("the row before is saved");
    stage.shows_inputs(&[json!({ "pattern": "x" })]).await;
    assert_eq!(stage.rows().await, ["call:a grep a"]);
    for client in &stage.clients {
        let told: Vec<(&Value, &Value)> = client.started.iter().filter(|item| item["input"] != json!({})).map(|item| (&item["name"], &item["input"])).collect();
        assert!(told.iter().all(|told| *told == (&json!("grep"), &json!({ "pattern": "x" }))), "{}: {told:?}", client.name);
    }
    stage.ends(RunOutcome::Completed(Default::default())).await;
}
struct Dice(u64);

impl Dice {
    fn below(&mut self, sides: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % sides
    }
}

/// Random turns: steps of one to three attempts, each with or without a text and with up to three calls, whose ids are new or
/// those of any call no message holds; another model taken up before a cut is told or after it; clients that come at any point;
/// turns that fail or are stopped in the wait.
async fn plays(seed: u64) {
    const TOOLS: [&str; 3] = ["read", "grep", "shell"];
    let mut dice = Dice(seed);
    let mut stage = Stage::new().await;
    let mut calls_made = 0;
    let mut left: Vec<String> = Vec::new();
    for step in 0..6 {
        if stage.run.is_none() {
            stage.turn().await;
        }
        for attempt in 0..3 {
            if dice.below(3) == 0 {
                stage.says(["\n", "\nLet me look.", "Reading. "][dice.below(3) as usize]).await;
                stage.rows().await;
            }
            let mut calls: Vec<(String, &str)> = Vec::new();
            for _ in 0..dice.below(4) {
                let repeated = (dice.below(2) == 0 && !left.is_empty()).then(|| left.remove(dice.below(left.len() as u64) as usize));
                let call = repeated.unwrap_or_else(|| {
                    calls_made += 1;
                    format!("s{seed}c{calls_made}")
                });
                let tool = TOOLS[dice.below(3) as usize];
                stage.starts(&call, tool).await;
                if dice.below(2) == 0 {
                    stage.completes(&call, tool).await;
                }
                calls.push((call, tool));
                stage.rows().await;
                if dice.below(8) == 0 {
                    stage.attach(dice.below(2) == 0).await;
                }
            }
            if attempt < 2 && dice.below(2) == 0 {
                let mut held = cards(stage.rows().await);
                let falls_back = dice.below(6);
                if falls_back == 0 {
                    stage.falls_back().await;
                }
                stage.cut().await;
                if falls_back == 1 {
                    stage.falls_back().await;
                }
                if falls_back < 2 {
                    held.retain(|row| row.ends_with(" done"));
                }
                assert_eq!(cards(stage.rows().await), held, "seed {seed}, step {step}: a cut moves no card, another model takes none");
                left.extend(calls.into_iter().map(|(call, _)| call));
                if dice.below(6) == 0 {
                    stage.attach(dice.below(2) == 0).await;
                }
                match dice.below(8) {
                    0 => stage.ends(RunOutcome::Failed(crate::session::testing::quota_error(5_000))).await,
                    1 => stage.ends(RunOutcome::Completed(Default::default())).await,
                    _ => continue,
                }
                stage.rows().await;
                break;
            }
            let calls: Vec<(&str, &str)> = calls.iter().map(|(call, tool)| (call.as_str(), *tool)).collect();
            stage.commits(&calls).await;
            let rows = cards(stage.rows().await);
            let shown: Vec<&str> = rows[rows.len() - calls.len()..].iter().filter_map(|row| row.split(' ').nth(2)).collect();
            assert_eq!(shown, calls.iter().map(|(call, _)| *call).collect::<Vec<_>>(), "seed {seed}, step {step}");
            for (call, _) in &calls {
                stage.answers(call).await;
            }
            assert!(cards(stage.rows().await).iter().all(|row| row.ends_with(" done")), "seed {seed}, step {step}: no card is left without its call");
            break;
        }
        if stage.run.is_some() && dice.below(4) == 0 {
            stage.ends(RunOutcome::Completed(Default::default())).await;
            stage.rows().await;
        }
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn random_cuts_and_retries_read_the_same_to_every_client() {
    for seed in 1..=12 {
        plays(seed).await;
    }
}
