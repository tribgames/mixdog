//! A session as the task-report watchers see it (`materializeSession` / `runtime.getState()` /
//! `runtime.subscribe` / `loadSession(id).messages`, `agent-task-sessions.mjs`): whether a turn
//! runs, the submissions queued behind it, a signal on every turn start and end, and the stored
//! messages of a send's turns.

use std::sync::Arc;

use mixdog_agent::agent_tool::flow::seams::{TurnListener, TurnOutcome, TurnSource, TurnStart};
use mixdog_core_api::CoreError;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::ids::ItemId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_base::support::on_lane_wait;
use mixdog_rt::CancellationToken;
use mixdog_services::task_reports::follow::RuntimeView;
use mixdog_services::task_reports::rows::{ChainRows, LogRead, StoredMessage, UnsavedMessage};
use mixdog_store::schema::blob::Slot;
use mixdog_store::sqlite::rewind::MessageSpan;
use serde_json::Value;
use tokio::sync::mpsc;

use super::SessionDirectory;
use super::SessionHandle;

/// The runtime view of a session, read from the handle it is loaded under now: an unload and a later load replace the one the
/// view was made over. A session not loaded runs nothing.
struct SessionRuntime {
    id: ThreadId,
    directory: Arc<SessionDirectory>,
}

impl SessionRuntime {
    fn handle(&self) -> Option<Arc<SessionHandle>> {
        self.directory.handle(&self.id)
    }
}

/// Forwards each turn start and end of the session to the subscriber.
struct Changes(mpsc::UnboundedSender<()>);

impl TurnListener for Changes {
    fn turn_started(&self, _: TurnStart) {
        let _ = self.0.send(());
    }

    fn turn_settled(&self, _: TurnOutcome) {
        let _ = self.0.send(());
    }
}

impl RuntimeView for SessionRuntime {
    /// `state.busy`: a turn runs.
    fn busy(&self) -> bool {
        self.handle().is_some_and(|handle| handle.cell.run.load().is_some())
    }

    /// `state.queued[].id`: the client submission ids of the entries queued behind the turn.
    fn queued_ids(&self) -> Vec<String> {
        let Some(handle) = self.handle() else { return Vec::new() };
        let queue = handle.cell.queue.load();
        queue.iter().filter_map(|queued| queued.entry.pointer("/options/clientSubmissionId").and_then(Value::as_str).map(str::to_owned)).collect()
    }

    /// `state.toolApproval.id` ([`super::room_approval::tool_approval`]'s id).
    fn tool_approval_id(&self) -> Option<String> {
        let shown = self.handle()?.cell.shown_approval.load_full()?;
        Some(mixdog_js::value_to_string(&super::room_approval::tool_approval(&shown)["id"]))
    }

    /// `runtime.subscribe`: a message when a turn starts or ends and when the approval the session
    /// shows changes; the observation ends once the receiver is dropped or the session unloads.
    fn subscribe(&self) -> mpsc::UnboundedReceiver<()> {
        let (tx, rx) = mpsc::unbounded_channel();
        let Some(handle) = self.handle() else { return rx };
        let (watched, approvals) = (tx.clone(), tx.clone());
        let mut shown = handle.cell.shown_changed.subscribe();
        let unobserve = self.directory.observe_session_turns(self.id.as_str(), Arc::new(Changes(tx)));
        drop(mixdog_rt::spawn("task-report-subscription", mixdog_rt::TaskClass::Work, async move {
            loop {
                tokio::select! {
                    () = watched.closed() => break,
                    changed = shown.changed() => {
                        if changed.is_err() || approvals.send(()).is_err() {
                            break;
                        }
                    }
                }
            }
            if let Some(unobserve) = unobserve {
                unobserve();
            }
        }));
        rx
    }
}

impl SessionDirectory {
    /// `service.materializeSession(id)` as a runtime view: the session opened here; `Err` when it
    /// cannot be opened.
    pub async fn report_runtime(self: &Arc<Self>, id: &ThreadId) -> Result<Arc<dyn RuntimeView>, CoreError> {
        self.open_handle(id, &CallContext::internal("task-report")).await?;
        Ok(Arc::new(SessionRuntime { id: id.clone(), directory: self.clone() }))
    }

    /// Brings `rows` up to date with the log of session `id`, which keeps every message whatever a compaction took out of the
    /// model context, without loading the session; `false` once the session is known to be gone, `Err` when it could not be read.
    pub async fn read_chain(&self, id: &ThreadId, rows: &mut ChainRows) -> Result<bool, CoreError> {
        if !self.try_stored_presence(id).await? {
            return Ok(false);
        }
        // Asked first: a message stored in between is read from the log.
        let unsaved = self.unsaved_rows(id).await?;
        let unsaved = unsaved.into_iter().map(|(iid, message, amends)| UnsavedMessage { iid, message, amends }).collect();
        let mut wanted = Some(rows.begin(unsaved));
        while let Some(span) = wanted {
            wanted = rows.take(span, self.own_messages(id, span).await?);
        }
        Ok(true)
    }

    /// The stored messages of session `id` from the one that took submission `run_id` on, whole, whatever a compaction took out
    /// of the model context; none when no turn took it.
    pub async fn messages_since_submission(&self, id: &ThreadId, run_id: &str) -> Result<Vec<Value>, CoreError> {
        let mut rows = ChainRows::new(run_id);
        self.read_chain(id, &mut rows).await?;
        let Some(from) = rows.named_at() else { return Ok(Vec::new()) };
        let read = self.own_messages(id, MessageSpan::Since(from)).await?;
        Ok(read.rows.into_iter().filter(|row| row.ordinal >= from).map(|row| row.message).collect())
    }

    async fn own_messages(&self, id: &ThreadId, span: MessageSpan) -> Result<LogRead, CoreError> {
        let deps = self.deps();
        deps.store.page_ready(id).await?;
        let (store, thread) = (deps.store.clone(), id.clone());
        let read = on_lane_wait(deps.lanes.io, &CancellationToken::new(), move |lane| store.own_messages(lane, &thread, span)).await??;
        let stored = read.rows.into_iter().filter_map(|(ordinal, record)| match record.body {
            Slot::Inline(message) => Some((ordinal, (ItemId::from(record.iid.as_str()), message))),
            Slot::Blob(_) => None,
        });
        let (ordinals, mut messages): (Vec<u64>, Vec<_>) = stored.unzip();
        // As the model context reads them: the process's own copy of a body the log keeps redacted.
        deps.sensitive.held(id, &mut messages);
        let rows = ordinals.into_iter().zip(messages).map(|(ordinal, (iid, message))| StoredMessage { ordinal, iid: iid.0, message });
        Ok(LogRead { history_rev: read.history_rev, tail_ordinal: read.tail_ordinal, rows: rows.collect() })
    }
}
