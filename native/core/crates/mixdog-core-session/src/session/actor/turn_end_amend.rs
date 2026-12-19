//! Late changes to a settled turn's end row (its changed files), amended one at a time.

use super::*;

impl SessionActor {
    pub(super) fn update_turn_end_changes(&mut self, patch: TurnChangesPatch, tx: oneshot::Sender<Result<(), CoreError>>) {
        if let TurnChangesPatch::Checkpoint { checkpoint_id, changes } = &patch {
            let cp = checkpoint_id.trim();
            if cp.is_empty() {
                let _ = tx.send(Ok(()));
                return;
            }
            let active_matches = self.run.as_ref().is_some_and(|run| {
                run.transcript.get("checkpointId").and_then(Value::as_str).map(str::trim) == Some(cp)
                    || run.review.checkpoint().as_deref().map(str::trim) == Some(cp)
            });
            if active_matches {
                self.late_turn_changes.insert(cp.to_owned(), changes.clone());
                let _ = tx.send(Ok(()));
                return;
            }
        }
        self.turn_end_amends.push_back((patch, tx));
        self.next_turn_end_amend();
    }

    /// Starts the next waiting amend. One runs at a time and a checkpoint's value is read from the review when its
    /// turn comes, so a value captured before a later state change is never stored over it. A checkpoint whose
    /// record is gone keeps its stored end: that is the turn's history, the record only what can still be undone.
    pub(super) fn next_turn_end_amend(&mut self) {
        if self.turn_end_amending {
            return;
        }
        let Some((patch, tx)) = self.turn_end_amends.pop_front() else {
            return;
        };
        self.turn_end_amending = true;
        let (ltx, landed) = oneshot::channel();
        self.when_writes_landed(ltx);
        let (store, lanes, id, jobs) = (self.deps.store.clone(), self.deps.lanes, self.id.clone(), self.jobs_tx.clone());
        let review = self.deps.turn_review.clone();
        drop(mixdog_rt::spawn("turn-end-changes-lookup", TaskClass::Work, async move {
            let _ = landed.await;
            let patch = match patch {
                TurnChangesPatch::Checkpoint { checkpoint_id, .. } => {
                    match super::super::turn_snapshot::read_turn_changes_outcome(&review, id.as_str(), &checkpoint_id).await {
                        super::super::turn_snapshot::TurnChangesOutcome::Ready(changes) => Some(TurnChangesPatch::Checkpoint { checkpoint_id, changes }),
                        super::super::turn_snapshot::TurnChangesOutcome::Missing | super::super::turn_snapshot::TurnChangesOutcome::Unchanged => None,
                    }
                }
                TurnChangesPatch::ClearAll => Some(TurnChangesPatch::ClearAll),
            };
            let rows = if let Some(patch) = &patch {
                store.unheld(&id).await;
                let token = CancellationToken::new();
                let thread = id.clone();
                let checkpoint_id = match patch {
                    TurnChangesPatch::Checkpoint { checkpoint_id, .. } => Some(checkpoint_id.clone()),
                    TurnChangesPatch::ClearAll => None,
                };
                mixdog_core_base::support::on_lane_wait(lanes.io, &token, move |lane| store.turn_end_rows_for_amend(lane, &thread, checkpoint_id.as_deref()))
                    .await
                    .and_then(|read| read)
            } else {
                Ok(Vec::new())
            };
            let _ = jobs.send(JobDone::TurnEndRowsForAmend { rows, patch, tx });
        }));
    }

    pub(super) fn apply_turn_end_amends(&mut self, rows: Vec<ItemRecord>, patch: TurnChangesPatch, tx: oneshot::Sender<Result<(), CoreError>>) {
        let mut amends: Vec<(Record, Vec<Shown>)> = Vec::new();
        for record in rows {
            if record.form != Form::Display {
                continue;
            }
            let Slot::Inline(Value::Object(mut body)) = record.body.clone() else {
                continue;
            };
            if body.get("kind").and_then(Value::as_str) != Some("turndone") {
                continue;
            }
            let desired: Option<Value> = match &patch {
                TurnChangesPatch::Checkpoint { checkpoint_id, changes } => {
                    let row_cp = body.get("checkpointId").and_then(Value::as_str).map(str::trim);
                    if row_cp != Some(checkpoint_id.trim()) {
                        continue;
                    }
                    changes.as_ref().filter(|c| !c.files.is_empty()).and_then(|c| serde_json::to_value(c).ok())
                }
                TurnChangesPatch::ClearAll => {
                    if !body.contains_key("changes") {
                        continue;
                    }
                    None
                }
            };
            if body.get("changes") == desired.as_ref() {
                continue;
            }
            match desired {
                Some(val) => {
                    body.insert("changes".into(), val);
                }
                None => {
                    body.shift_remove("changes");
                }
            }
            let next = Value::Object(body);
            let updated_record = ItemRecord { body: Slot::Inline(next.clone()), ..record.clone() };
            let shown: Vec<Shown> = super::super::transcript::display_item(&updated_record, &next).map(Shown::Update).into_iter().collect();
            let amend = Record::Amend(AmendRecord { iid: record.iid, op: None, refs: record.refs, body: Slot::Inline(next) });
            amends.push((amend, shown));
        }
        if amends.is_empty() {
            let _ = tx.send(Ok(()));
            return;
        }
        let last = amends.len() - 1;
        let (ack_tx, ack_rx) = oneshot::channel();
        let mut ack_tx = Some(ack_tx);
        self.outbox.begin_unit(false);
        for (idx, (amend, shown)) in amends.into_iter().enumerate() {
            let effects = if idx == last { ack_tx.take().map(Effect::MarkAck).into_iter().collect() } else { Vec::new() };
            self.accept_record(amend, Class::Normal, Display::Items(shown), Vec::new(), effects);
        }
        self.outbox.end_unit();
        tokio::spawn(async move {
            let res = match ack_rx.await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(err)) => Err(CoreError::Internal { incident_id: format!("turn-end-amend: {err:?}").into() }),
                Err(_) => Err(CoreError::Internal { incident_id: "turn-end-amend ack dropped".into() }),
            };
            let _ = tx.send(res);
        });
    }
}
