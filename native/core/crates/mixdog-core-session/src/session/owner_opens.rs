//! A visualize open the desktop drew in the panel of the conversation a sub-agent works for: that conversation keeps a card
//! of it, shown with the turn that launched the work as it shows its own cards, live and read back.
//!
//! The card is the thread's header entry (`visualOpens`, by key), which no rewind takes, and a display row of its own that
//! shows it. A rewind that takes the row but keeps the launching turn shows the row again; a copy of the conversation
//! (a fork, the copy a clear keeps) records the cards of the launches it carries; the export carries the header.

use std::collections::BTreeMap;

use mixdog_core_api::ids::ThreadId;
use mixdog_store::schema::record::Header;
use mixdog_store::schema::record::HeaderChange;
use mixdog_tools::desktop::visualize::OwnerOpen;
use mixdog_tools::desktop::visualize::OwnerOpens;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

use super::SessionDirectory;

/// The header key of a thread's cards of the opens sessions working for it made.
pub(crate) const VISUAL_OPENS_KEY: &str = "visualOpens";

/// An open as its owner records it: by the agent task that made it, the owner's turn that task (or the task it runs for)
/// was launched in, and the call that launched it.
pub(crate) struct OwnerOpenCard {
    open: OwnerOpen,
    task_id: String,
    owner_turn: Option<String>,
    launch_call: Option<String>,
}

impl OwnerOpenCard {
    /// The card's identity: one per opening session and call, so the same open told again is the card already kept.
    pub(crate) fn key(&self) -> String {
        let digest = Sha256::new().chain_update(self.open.thread.as_str()).chain_update([0u8]).chain_update(&self.open.call_id).finalize();
        let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        format!("visualize-open-{hex}")
    }

    /// The card's row at `now`: a finished visualize open as the owner's own would read, of what the desktop showed (the
    /// targets it resolved, so a click reopens the opener's files from any folder; inline content as given), with the reply
    /// naming the tab and version and who opened it. It carries no call id of the owner's: the opener's call is named in
    /// `openedBy`.
    pub(crate) fn row(&self, now: i64) -> Value {
        let mut args = self.open.args.clone();
        let resolved = self.open.tabs.as_array().filter(|tabs| tabs.len() == 1).and_then(|tabs| tabs[0].get("paths")).filter(|paths| paths.is_array());
        if let Some(input) = args.get_mut("input").and_then(Value::as_object_mut)
            && !input.contains_key("content")
            && let Some(paths) = resolved
        {
            input.insert("targets".into(), paths.clone());
        }
        let mut opened_by = json!({
            "taskId": self.task_id,
            "sessionId": self.open.thread.as_str(),
            "callId": self.open.call_id,
            "tabs": self.open.tabs,
        });
        if let Some(turn) = &self.owner_turn {
            opened_by["ownerTurnId"] = json!(turn);
        }
        if let Some(call) = &self.launch_call {
            opened_by["launchCallId"] = json!(call);
        }
        json!({
            "kind": "tool",
            "name": "visualize",
            "args": args,
            "result": self.open.text,
            "toolMeta": self.open.meta,
            "at": now,
            "startedAt": now,
            "completedAt": now,
            "completedCount": 1,
            "openedBy": opened_by,
        })
    }
}

/// The id of a card's `generation`th row: a row a rewind took is shown again under a new id.
pub(crate) fn row_id(key: &str, generation: u64) -> String {
    if generation == 0 { key.to_owned() } else { format!("{key}.{generation}") }
}

/// A card as the header keeps it.
pub(crate) struct Entry<'a> {
    pub row: &'a Value,
    /// The thread's acked end when the row was written: the row's ordinal is at least this.
    pub since: u64,
    pub generation: u64,
}

impl Entry<'_> {
    /// The owner's turn that launched the work.
    pub(crate) fn owner_turn(&self) -> Option<&str> {
        self.row.pointer("/openedBy/ownerTurnId").and_then(Value::as_str)
    }

    /// The owner's call that launched the work.
    pub(crate) fn launch_call(&self) -> Option<&str> {
        self.row.pointer("/openedBy/launchCallId").and_then(Value::as_str)
    }
}

fn entry_of(value: &Value) -> Option<Entry<'_>> {
    Some(Entry {
        row: value.get("row").filter(|row| row.is_object())?,
        since: value.get("since").and_then(Value::as_u64)?,
        generation: value.get("generation").and_then(Value::as_u64).unwrap_or(0),
    })
}

/// The cards `header` keeps, by key.
pub(crate) fn entries(header: &Header) -> impl Iterator<Item = (&str, Entry<'_>)> {
    header.get(VISUAL_OPENS_KEY).and_then(Value::as_object).into_iter().flatten().filter_map(|(key, value)| Some((key.as_str(), entry_of(value)?)))
}

/// The card `key` of `header`.
pub(crate) fn entry<'a>(header: &'a Header, key: &str) -> Option<Entry<'a>> {
    header.get(VISUAL_OPENS_KEY)?.get(key).and_then(entry_of)
}

fn change_of(inner: HeaderChange) -> HeaderChange {
    HeaderChange { patch: BTreeMap::from([(VISUAL_OPENS_KEY.to_owned(), inner)]), ..HeaderChange::default() }
}

/// The header change that keeps card `key` with its row, written when the thread's acked end was `since`.
pub(crate) fn kept(key: &str, row: &Value, since: u64, generation: u64) -> HeaderChange {
    let mut set = Map::new();
    set.insert(key.to_owned(), json!({ "row": row, "since": since, "generation": generation }));
    change_of(HeaderChange { set, ..HeaderChange::default() })
}

/// The header change that forgets the cards `keys`.
pub(crate) fn forgotten(keys: Vec<String>) -> HeaderChange {
    change_of(HeaderChange { unset: keys, ..HeaderChange::default() })
}

#[async_trait::async_trait]
impl OwnerOpens for SessionDirectory {
    /// The open is the owner's only when the turn that made it runs an agent task the owner launched, itself or through the
    /// tasks it runs for; an open that is not is no card, and no failure.
    async fn opened(&self, open: OwnerOpen) -> Result<(), String> {
        let Some(provenance) = self.provenance() else { return Ok(()) };
        let Some(task_id) = provenance.parent_task_for_turn(open.thread.as_str(), open.turn.as_str()) else { return Ok(()) };
        let Some(mut launch) = provenance.get(&task_id) else { return Ok(()) };
        while launch.origin_thread != open.owner {
            let Some(parent) = launch.parent_task_id.as_deref().and_then(|parent| provenance.get(parent)) else { return Ok(()) };
            launch = parent;
        }
        let owner = ThreadId::from(open.owner.as_str());
        let card = OwnerOpenCard { open, task_id, owner_turn: launch.turn_id, launch_call: launch.tool_call_id };
        let key = card.key();
        let row = card.row(self.deps().clock.now_ms());
        self.record_owner_open(&owner, key, row).await
    }
}

impl SessionDirectory {
    /// The cards of `source` (its header) whose launching call the conversation `heir` now holds, recorded for `heir`: a
    /// copy of a conversation keeps the cards of the work it shows launched. One whose row the heir shows already (a fork over
    /// its source's stored rows) is not recorded again. Each is answered as [`Self::record_owner_open`].
    pub(crate) async fn carry_owner_opens(&self, source: &Header, heir: &ThreadId, messages: &[Value]) -> Result<(), String> {
        let launches: std::collections::HashSet<&str> = messages
            .iter()
            .filter_map(|message| message.get("toolCalls").and_then(Value::as_array))
            .flatten()
            .filter_map(|call| call.get("id").and_then(Value::as_str))
            .collect();
        for (key, entry) in entries(source) {
            if entry.launch_call().is_some_and(|call| launches.contains(call))
                && !matches!(self.history_row(heir, &row_id(key, entry.generation)).await, Ok(Some(_)))
            {
                self.record_owner_open(heir, key.to_owned(), entry.row.clone()).await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use mixdog_core_api::ThreadHandle;
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::work_provenance::LaunchProvenance;
    use mixdog_core_api::work_provenance::WorkKind;
    use mixdog_core_api::work_provenance::WorkProvenance;
    use mixdog_core_api::work_provenance::WorkState;
    use mixdog_protocol::ItemStatus;
    use mixdog_protocol::MaybeBlob;
    use mixdog_protocol::ThreadItem;
    use mixdog_protocol::TurnId;
    use mixdog_store::work_provenance::WorkProvenanceStore;

    use super::*;
    use crate::eventually_on;
    use crate::session::handle::SessionHandle;
    use crate::session::testing::Rig;
    use crate::session::tests::start_thread;

    fn directory(rig: &Rig) -> SessionDirectory {
        let mut deps = rig.deps_parts(rig.store.clone());
        deps.transcript = Arc::new(crate::session::testing::RecordTranscript::new());
        SessionDirectory::new(Arc::new(deps))
    }

    async fn launched(provenance: &WorkProvenanceStore, task: &str, origin: &str, turn: &str, parent: Option<&str>, worker: &str, worker_turn: &str) {
        launched_by(provenance, task, origin, turn, None, parent, worker, worker_turn).await;
    }

    #[allow(clippy::too_many_arguments)]
    async fn launched_by(
        provenance: &WorkProvenanceStore,
        task: &str,
        origin: &str,
        turn: &str,
        call: Option<&str>,
        parent: Option<&str>,
        worker: &str,
        worker_turn: &str,
    ) {
        // The record is what the test reads: its run's hold ends here.
        drop(
            provenance
                .admit(LaunchProvenance {
                    task_id: task.to_owned(),
                    kind: WorkKind::AgentTask,
                    origin_thread: origin.to_owned(),
                    turn_id: Some(turn.to_owned()),
                    tool_call_id: call.map(str::to_owned),
                    parent_task_id: parent.map(str::to_owned),
                    operation: Some("spawn".to_owned()),
                    label: Some("worker".to_owned()),
                    worker_session_id: Some(worker.to_owned()),
                    worker_turn_id: None,
                    queued_id: None,
                    owns_worker_session: true,
                    promoted: false,
                    has_survivors: false,
                    host_pid: 0,
                    runtime_id: "test-rt".to_owned(),
                    state: WorkState::Running,
                    admitted_at_ms: 1,
                    settled_at_ms: None,
                    completion_qid: None,
                })
                .await
                .expect("admit agent provenance"),
        );
        provenance.bind_live_turn(worker, worker_turn, task);
    }

    fn open(thread: &str, turn: &str, call: &str, owner: &str) -> OwnerOpen {
        OwnerOpen {
            thread: ThreadId::from(thread),
            turn: TurnId::from(turn),
            call_id: call.to_owned(),
            owner: owner.to_owned(),
            args: json!({ "action": "open", "input": { "targets": ["site/a.html"], "label": "A" } }),
            text: "Showing site/a.html as tab v2 (version 1).".to_owned(),
            meta: json!({ "code": "visualize_owner", "missing": [], "ownerSessionId": owner }),
            tabs: tabs(),
        }
    }

    fn tabs() -> Value {
        // As the desktop answers an open made for another session's work: the target as asked, the file as resolved.
        json!([{ "id": "v2", "kind": "html", "label": "A", "target": "site/a.html", "paths": ["/ws/site/a.html"] }])
    }

    /// The visualize card rows among `items`: the call, its reply and owner meta, its state and who opened it.
    fn cards<'a>(items: impl IntoIterator<Item = &'a ThreadItem>) -> Vec<Value> {
        items
            .into_iter()
            .filter_map(|item| match item {
                ThreadItem::ToolCall { name, input, run, meta, .. } if name == "visualize" => Some(json!({
                    "input": input,
                    "result": match &run.result { Some(MaybeBlob::Inline(text)) => text.as_str(), _ => "" },
                    "callId": run.call_id,
                    "toolMeta": run.tool_meta,
                    "done": meta.status == Some(ItemStatus::Completed) && run.completed_at.is_some(),
                    // What a reader times a stored card by.
                    "timed": meta.at.is_some(),
                    "openedBy": meta.ext.get("openedBy"),
                })),
                _ => None,
            })
            .collect()
    }

    fn live_cards(handle: &SessionHandle) -> Vec<Value> {
        cards(handle.cell.view.load_full().items.iter().map(|item| item.as_ref()))
    }

    /// The card a worker's open of `site/a.html` is: the file the desktop resolved, no call id of the lead's, the opener's
    /// call named by who opened it.
    fn card(call: &str, owner: &str, task: &str, opener: &str, owner_turn: &str) -> Value {
        json!({
            "input": { "action": "open", "input": { "targets": ["/ws/site/a.html"], "label": "A" } },
            "result": "Showing site/a.html as tab v2 (version 1).",
            "callId": null,
            "toolMeta": { "code": "visualize_owner", "missing": [], "ownerSessionId": owner },
            "done": true,
            "timed": true,
            "openedBy": { "taskId": task, "sessionId": opener, "callId": call, "tabs": tabs(), "ownerTurnId": owner_turn },
        })
    }

    async fn settled(handle: &SessionHandle) {
        eventually_on!(&[&handle.cell.stepped], || (handle.cell.unacked.load(std::sync::atomic::Ordering::SeqCst) == 0).then_some(())).await;
        crate::session::tests::caught_up(handle).await;
    }

    async fn append(handle: &SessionHandle, messages: Value) {
        let append = mixdog_core_api::call::CoreRequest {
            method: mixdog_core_api::ids::Method("thread/inheritedRows/append"),
            params: json!({ "messages": messages }),
            op: None,
            ctx: CallContext::internal("test"),
        };
        handle.request(append).await.expect("the conversation is appended");
    }

    /// A worker's open, and its own worker's, show in the lead's conversation as a finished visualize call it keeps: live and
    /// once the conversation is read back after a restart. The same open told again, before or after the restart, adds none.
    #[tokio::test(start_paused = true)]
    async fn a_workers_open_is_one_card_of_the_lead_live_and_read_back() {
        let rig = Rig::new();
        let directory = directory(&rig);
        let provenance = WorkProvenanceStore::in_memory();
        directory.set_provenance(provenance.clone());
        let lead = start_thread(&directory).await;
        let owner = lead.id.as_str().to_owned();
        launched(&provenance, "task_w1", &owner, "turn_lead", None, "sess_w1", "turn_w1").await;
        launched(&provenance, "task_w2", "sess_w1", "turn_w1", Some("task_w1"), "sess_w2", "turn_w2").await;

        directory.opened(open("sess_w1", "turn_w1", "call_1", &owner)).await.expect("stored");
        directory.opened(open("sess_w2", "turn_w2", "call_2", &owner)).await.expect("stored");
        directory.opened(open("sess_w1", "turn_w1", "call_1", &owner)).await.expect("kept already");
        let want = vec![card("call_1", &owner, "task_w1", "sess_w1", "turn_lead"), card("call_2", &owner, "task_w2", "sess_w2", "turn_lead")];
        settled(&lead).await;
        assert_eq!(live_cards(&lead), want);
        directory.shutdown().await;

        let reloaded = self::directory(&rig);
        let handle = reloaded.open_handle(&lead.id, &CallContext::internal("test")).await.expect("reopen");
        eventually_on!(&[&handle.cell.stepped], || handle.recovered().then_some(())).await;
        reloaded.set_provenance(provenance.clone());
        reloaded.opened(open("sess_w2", "turn_w2", "call_2", &owner)).await.expect("kept already");
        crate::session::tests::caught_up(&handle).await;
        assert_eq!(live_cards(&handle), want, "the reopened conversation shows the same cards");
        assert_eq!(cards(&reloaded.transcript_items(&lead.id).await.expect("stored transcript")), want, "and its stored transcript reads them");
        reloaded.shutdown().await;
    }

    /// An open is no card of a conversation that did not launch the work that made it, nor of one whose turn runs no agent
    /// task.
    #[tokio::test(start_paused = true)]
    async fn an_open_of_work_the_conversation_did_not_launch_is_no_card_of_it() {
        let rig = Rig::new();
        let directory = directory(&rig);
        let provenance = WorkProvenanceStore::in_memory();
        directory.set_provenance(provenance.clone());
        let lead = start_thread(&directory).await;
        let owner = lead.id.as_str().to_owned();
        launched(&provenance, "task_x", "sess_other", "turn_other", None, "sess_w1", "turn_w1").await;

        assert_eq!(directory.opened(open("sess_w1", "turn_w1", "call_1", &owner)).await, Ok(()));
        assert_eq!(directory.opened(open("sess_member", "turn_m", "call_2", &owner)).await, Ok(()));
        crate::session::tests::caught_up(&lead).await;
        assert_eq!(live_cards(&lead), Vec::<Value>::new());
        directory.shutdown().await;
    }

    /// A lead call that happens to carry the id the worker's call had (providers number calls per session) is its own row:
    /// its result reaches it, and the card stays as it was.
    #[tokio::test(start_paused = true)]
    async fn a_lead_call_with_the_workers_call_id_leaves_both_rows_whole() {
        let rig = Rig::new();
        let directory = directory(&rig);
        let provenance = WorkProvenanceStore::in_memory();
        directory.set_provenance(provenance.clone());
        let lead = start_thread(&directory).await;
        let owner = lead.id.as_str().to_owned();
        launched(&provenance, "task_w1", &owner, "turn_lead", None, "sess_w1", "turn_w1").await;
        directory.opened(open("sess_w1", "turn_w1", "call_0", &owner)).await.expect("stored");
        append(
            &lead,
            json!([
                { "role": "assistant", "content": "", "toolCalls": [{ "id": "call_0", "name": "shell", "arguments": "{}" }] },
                { "role": "tool", "toolCallId": "call_0", "content": "the lead's own output" },
            ]),
        )
        .await;
        settled(&lead).await;
        assert_eq!(live_cards(&lead), [card("call_0", &owner, "task_w1", "sess_w1", "turn_lead")]);
        let shell: Vec<Option<String>> = lead
            .cell
            .view
            .load_full()
            .items
            .iter()
            .filter_map(|item| match item.as_ref() {
                ThreadItem::ToolCall { name, run, .. } if name == "shell" => Some(match &run.result {
                    Some(MaybeBlob::Inline(text)) => Some(text.as_str().to_owned()),
                    _ => None,
                }),
                _ => None,
            })
            .collect();
        assert_eq!(shell, [Some("the lead's own output".to_owned())]);
        directory.shutdown().await;
    }

    /// The same open told twice at once is one card, and each telling is answered only once that card is stored: the stored
    /// transcript holds it when the second answer arrives.
    #[tokio::test(start_paused = true)]
    async fn an_open_told_twice_at_once_is_one_card_stored_before_either_answer() {
        let rig = Rig::new();
        let directory = Arc::new(directory(&rig));
        let provenance = WorkProvenanceStore::in_memory();
        directory.set_provenance(provenance.clone());
        let lead = start_thread(&directory).await;
        let owner = lead.id.as_str().to_owned();
        launched(&provenance, "task_w1", &owner, "turn_lead", None, "sess_w1", "turn_w1").await;
        let first = tokio::spawn({
            let (directory, open) = (directory.clone(), open("sess_w1", "turn_w1", "call_1", &owner));
            async move { directory.opened(open).await }
        });
        crate::session::tests::caught_up(&lead).await;
        directory.opened(open("sess_w1", "turn_w1", "call_1", &owner)).await.expect("the second telling");
        let stored = directory.transcript_items(&lead.id).await.expect("stored transcript");
        assert_eq!(cards(&stored), [card("call_1", &owner, "task_w1", "sess_w1", "turn_lead")]);
        first.await.expect("the first telling ran").expect("the first telling");
        settled(&lead).await;
        assert_eq!(live_cards(&lead), [card("call_1", &owner, "task_w1", "sess_w1", "turn_lead")]);
        directory.shutdown().await;
    }

    /// An open of work a conversation launched that the conversation cannot record is told so: its opener says so.
    #[tokio::test(start_paused = true)]
    async fn an_open_its_conversation_cannot_record_is_answered_with_why() {
        let rig = Rig::new();
        let directory = directory(&rig);
        let provenance = WorkProvenanceStore::in_memory();
        directory.set_provenance(provenance.clone());
        launched(&provenance, "task_w1", "sess_gone", "turn_lead", None, "sess_w1", "turn_w1").await;
        assert!(directory.opened(open("sess_w1", "turn_w1", "call_1", "sess_gone")).await.is_err());
        directory.shutdown().await;
    }

    /// A rewind of a later prompt takes the rows written after it, the card's included, but not the turn that launched the
    /// work: the card is still the lead's, live and read back.
    #[tokio::test(start_paused = true)]
    async fn a_rewind_of_a_later_prompt_keeps_the_card() {
        let rig = Rig::new();
        let directory = directory(&rig);
        let provenance = WorkProvenanceStore::in_memory();
        directory.set_provenance(provenance.clone());
        let lead = start_thread(&directory).await;
        let owner = lead.id.as_str().to_owned();
        launched(&provenance, "task_w1", &owner, "turn_lead", None, "sess_w1", "turn_w1").await;
        append(&lead, json!([{ "role": "user", "content": "launch" }, { "role": "assistant", "content": "launched" }])).await;
        append(&lead, json!([{ "role": "user", "content": "later" }])).await;
        settled(&lead).await;
        directory.opened(open("sess_w1", "turn_w1", "call_1", &owner)).await.expect("stored");
        let later = lead
            .cell
            .view
            .load_full()
            .items
            .iter()
            .filter_map(|item| match item.as_ref() {
                ThreadItem::UserMessage { id, .. } => Some(id.clone()),
                _ => None,
            })
            .last()
            .expect("the later prompt");
        lead.request(crate::session::tests::request("thread/rewind", json!({ "threadId": lead.id, "opId": "op-rewind", "itemId": later }), "op-rewind"))
            .await
            .expect("rewind");
        settled(&lead).await;
        let want = [card("call_1", &owner, "task_w1", "sess_w1", "turn_lead")];
        assert_eq!(live_cards(&lead), want);
        assert_eq!(cards(&directory.transcript_items(&lead.id).await.expect("stored transcript")), want);
        directory.shutdown().await;
    }

    /// A turn launches the work whose open is the lead's card, then a Stop hands the turn's prompt back before the model said
    /// anything (the rows in view then hold none of the turn's): the turn leaves the conversation, and the card of the work it
    /// launched goes with it, not shown again by a new row.
    #[tokio::test(start_paused = true)]
    async fn the_card_of_a_turn_a_stop_hands_back_goes_with_it() {
        let rig = Rig::new();
        rig.set_script(Arc::new(|run| {
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                run.cancel.cancelled().await;
                crate::session::seams::RunOutcome::Interrupted
            })
        }));
        let directory = directory(&rig);
        let provenance = WorkProvenanceStore::in_memory();
        directory.set_provenance(provenance.clone());
        let lead = start_thread(&directory).await;
        let owner = lead.id.as_str().to_owned();
        crate::session::tests::turn(&lead, "show me a page", "op-1").await;
        let running = eventually_on!(&[&lead.cell.stepped], || lead.cell.run.load_full()).await.turn.as_str().to_owned();
        launched(&provenance, "task_w1", &owner, &running, None, "sess_w1", "turn_w1").await;
        directory.opened(open("sess_w1", "turn_w1", "call_1", &owner)).await.expect("stored");
        eventually_on!(&[&lead.cell.stepped], || (live_cards(&lead).len() == 1).then_some(())).await;

        let stop = mixdog_core_api::thread::Stop { turn: None, restore_prompt: None, submission_id: None, ctx: crate::session::tests::connection() };
        let stopped = lead.stop(stop).await.expect("stop");
        assert_eq!(stopped["restoreText"], json!("show me a page"), "the prompt is handed back: {stopped}");
        eventually_on!(&[&lead.cell.stepped], || crate::session::tests::settled_idle(&lead).then_some(())).await;
        settled(&lead).await;
        assert_eq!(live_cards(&lead), Vec::<Value>::new(), "the card went with the turn that launched its work");
        assert!(entries(&lead.cell.header.load()).next().is_none(), "the header keeps no card of it");
        directory.shutdown().await;
    }

    /// A conversation with a launch and the card of an open of its work.
    async fn launched_conversation(directory: &SessionDirectory, provenance: &WorkProvenanceStore, id: &str) -> Arc<SessionHandle> {
        let ctx = CallContext::internal("test");
        let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" });
        directory.create_with_id(ThreadId::from(id), header.as_object().cloned().expect("header"), json!({})).await.expect("create the lead");
        let lead = directory.open_handle(&ThreadId::from(id), &ctx).await.expect("open the lead");
        append(
            &lead,
            json!([
                { "role": "user", "content": "show me a page" },
                { "role": "assistant", "content": "", "toolCalls": [{ "id": "call_launch", "name": "agent", "arguments": "{}" }] },
                { "role": "tool", "toolCallId": "call_launch", "content": "task_w1 started" },
                { "role": "assistant", "content": "a worker is on it" },
            ]),
        )
        .await;
        launched_by(provenance, "task_w1", id, "turn_lead", Some("call_launch"), None, "sess_w1", "turn_w1").await;
        directory.opened(open("sess_w1", "turn_w1", "call_1", id)).await.expect("stored");
        settled(&lead).await;
        lead
    }

    /// The card as a copy of the conversation shows it: the same open, naming the launch it belongs to.
    fn carried(owner: &str) -> Value {
        let mut card = card("call_1", owner, "task_w1", "sess_w1", "turn_lead");
        card["openedBy"]["launchCallId"] = json!("call_launch");
        card
    }

    /// A fork of the conversation, and the copy a clear keeps, show the card of the work they show launched; the export of
    /// the conversation carries it.
    #[tokio::test(start_paused = true)]
    async fn a_fork_the_copy_a_clear_keeps_and_the_export_carry_the_card() {
        let rig = Rig::new();
        let directory = directory(&rig);
        let provenance = WorkProvenanceStore::in_memory();
        directory.set_provenance(provenance.clone());
        let id = "sess_lead_carry";
        let lead = launched_conversation(&directory, &provenance, id).await;
        assert_eq!(live_cards(&lead), [carried(id)]);

        let header = rig.store.stored_header(&ThreadId::from(id)).expect("the lead's header");
        let export = super::super::transcript_export::render("log", id, &header, &[]);
        assert!(export.contains("/ws/site/a.html") && export.contains("visualOpens"), "{export}");

        let ctx = CallContext::internal("test");
        let reply =
            lead.request(crate::session::tests::request("thread/fork", json!({ "threadId": id, "opId": "op-fork" }), "op-fork")).await.expect("thread/fork");
        let mixdog_core_api::call::Reply::Value(value) = reply else { panic!("thread/fork answers a value") };
        let heir = directory.open_handle(&ThreadId::from(value["thread"]["id"].as_str().expect("heir id")), &ctx).await.expect("open the heir");
        settled(&heir).await;
        assert_eq!(live_cards(&heir), [carried(id)], "the fork");

        let ids = || -> std::collections::BTreeSet<String> { rig.store.log_ids().iter().map(|id| id.as_str().to_owned()).collect() };
        let before = ids();
        lead.request(crate::session::tests::request("thread/clear", json!({ "threadId": id, "opId": "op-clear" }), "op-clear")).await.expect("thread/clear");
        let copies: Vec<String> = ids().difference(&before).cloned().collect();
        let [copy] = copies.as_slice() else { panic!("one copy of the cleared conversation: {copies:?}") };
        let kept = directory.transcript_items(&ThreadId::from(copy.as_str())).await.expect("the copy's transcript");
        assert_eq!(cards(&kept), [carried(id)], "the copy a clear keeps");
        settled(&lead).await;
        assert_eq!(live_cards(&lead), Vec::<Value>::new(), "the cleared conversation shows none");
        directory.shutdown().await;
    }
}
