use std::collections::HashSet;

use mixdog_core_api::CoreError;
use mixdog_core_api::turn_review::ChangesRead;
use mixdog_core_api::turn_review::ReviewError;
use mixdog_core_base::support::failed;
use mixdog_core_base::support::on_lane_wait;
use mixdog_rt::CancellationToken;
use mixdog_store::schema::blob::Slot;
use mixdog_store::schema::record::ItemRecord;
use serde_json::Value;

use super::SessionHandle;
use super::actor::JobDone;
use super::actor::history_conflict;
use super::seams::StoredRewind;

#[derive(Clone, Debug)]
pub(crate) struct RewindCheckpoint {
    pub(crate) checkpoint_id: String,
    pub(crate) revision: f64,
    pub(crate) files: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct RewindChangePlan {
    pub(crate) checkpoints: Vec<RewindCheckpoint>,
}

pub(crate) struct RewindChangesHold {
    jobs: tokio::sync::mpsc::WeakUnboundedSender<JobDone>,
}

impl RewindChangesHold {
    pub(crate) fn new(jobs: tokio::sync::mpsc::WeakUnboundedSender<JobDone>) -> Self {
        Self { jobs }
    }
}

impl Drop for RewindChangesHold {
    fn drop(&mut self) {
        if let Some(jobs) = self.jobs.upgrade() {
            let _ = jobs.send(JobDone::RewindChangesSettled);
        }
    }
}

fn review_error(error: ReviewError) -> CoreError {
    failed("turnReview", error.message)
}

pub(crate) fn rewind_failure(original: CoreError, compensation: Result<(), CoreError>) -> CoreError {
    match compensation {
        Ok(()) => original,
        Err(error) => failed("turnReview", format!("{original}; compensation failed: {error}")),
    }
}

impl SessionHandle {
    pub(crate) async fn hold_rewind_changes(&self) -> Result<RewindChangesHold, CoreError> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.inbox.send(super::actor::Inbox::RewindChangesHold { tx }).await.map_err(|_| self.closing())?;
        rx.await.map_err(|_| self.closing())
    }

    pub(crate) async fn prepare_rewind_changes(&self, stored: &StoredRewind, cancel: &CancellationToken) -> Result<RewindChangePlan, CoreError> {
        let (store, thread) = (self.deps.store.clone(), self.id.clone());
        let (revision, rows) = on_lane_wait(self.deps.lanes.io, cancel, move |lane| store.history_rows_including_hidden(lane, &thread)).await??;
        if revision != stored.rev {
            return Err(history_conflict());
        }
        let start = rows.iter().position(|row| row.iid.as_str() == stored.target.iid).ok_or_else(history_conflict)?;
        let mut checkpoint_ids: Vec<(String, bool)> = Vec::new();
        let mut seen = HashSet::new();
        for row in &rows[start..] {
            let body = self.rewind_row_body(row, stored.rev).await?;
            let stamped = |id: Option<&Value>| id.and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_owned);
            let checkpoint = if body.get("kind").and_then(Value::as_str) == Some("turndone") {
                stamped(body.get("checkpointId")).map(|id| (id, true))
            } else if row.role.as_ref().is_some_and(|role| role.as_str() == "user")
                && (row.turn.is_some() || body.pointer("/meta/transcript/checkpointId").is_some())
            {
                Some(stamped(body.pointer("/meta/transcript/checkpointId")).map_or_else(|| (row.iid.as_str().to_owned(), false), |id| (id, true)))
            } else {
                None
            };
            if let Some((checkpoint, stamped)) = checkpoint
                && seen.insert(checkpoint.clone())
            {
                checkpoint_ids.push((checkpoint, stamped));
            }
        }

        let mut checkpoints = Vec::new();
        for (checkpoint_id, stamped) in checkpoint_ids.into_iter().rev() {
            let read = ChangesRead { checkpoint_id: checkpoint_id.clone(), patch: false, file: None };
            let reply = Value::Object(self.deps.turn_review.turn_changes(self.id.as_str(), read).await.map_err(review_error)?);
            // Wake inputs are never stamped; a wake blocked before its review opened has no record.
            if !stamped && reply.get("status").and_then(Value::as_str) == Some("missing") {
                continue;
            }
            if let Some(checkpoint) = rewind_checkpoint(checkpoint_id, &reply)? {
                checkpoints.push(checkpoint);
            }
        }
        checkpoints.reverse();
        Ok(RewindChangePlan { checkpoints })
    }

    async fn rewind_row_body(&self, row: &ItemRecord, expected_revision: u64) -> Result<Value, CoreError> {
        if let Slot::Inline(body) = &row.body {
            return Ok(body.clone());
        }
        let directory = self.directory.upgrade().ok_or_else(|| self.closing())?;
        let found = super::SessionDirectory::over(directory).history_row(&self.id, row.iid.as_str()).await?;
        match found {
            Some((revision, row)) if revision == expected_revision => match row.body {
                Slot::Inline(body) => Ok(body),
                Slot::Blob(_) => Err(history_conflict()),
            },
            _ => Err(history_conflict()),
        }
    }

    pub(crate) async fn revert_rewind_changes(&self, plan: &RewindChangePlan, completed: &mut Vec<RewindCheckpoint>) -> Result<(), CoreError> {
        for checkpoint in plan.checkpoints.iter().rev() {
            self.deps.turn_review.revert_turn_changes(self.id.as_str(), &checkpoint.checkpoint_id, None, checkpoint.revision).await.map_err(review_error)?;
            completed.push(checkpoint.clone());
        }
        Ok(())
    }

    pub(crate) async fn compensate_rewind_changes(&self, completed: &[RewindCheckpoint]) -> Result<(), CoreError> {
        let mut errors = Vec::new();
        for checkpoint in completed.iter().rev() {
            for file in &checkpoint.files {
                let read = ChangesRead { checkpoint_id: checkpoint.checkpoint_id.clone(), patch: false, file: None };
                let reply = match self.deps.turn_review.turn_changes(self.id.as_str(), read).await {
                    Ok(reply) => Value::Object(reply),
                    Err(error) => {
                        errors.push(format!("{}: {error}", checkpoint.checkpoint_id));
                        continue;
                    }
                };
                let reverted = reply.get("files").and_then(Value::as_array).is_some_and(|files| {
                    files
                        .iter()
                        .any(|entry| entry.get("path").and_then(Value::as_str) == Some(file) && entry.get("state").and_then(Value::as_str) == Some("reverted"))
                });
                if !reverted {
                    continue;
                }
                let revision = match reply.get("revision").and_then(Value::as_f64) {
                    Some(revision) => revision,
                    None => {
                        errors.push(format!("{}: revision is unavailable", checkpoint.checkpoint_id));
                        continue;
                    }
                };
                if let Err(error) = self.deps.turn_review.reapply_turn_changes(self.id.as_str(), &checkpoint.checkpoint_id, Some(file), revision).await {
                    errors.push(format!("{file}: {error}"));
                }
            }
        }
        if errors.is_empty() { Ok(()) } else { Err(failed("turnReview", errors.join("; "))) }
    }
}

fn rewind_checkpoint(checkpoint_id: String, reply: &Value) -> Result<Option<RewindCheckpoint>, CoreError> {
    match reply.get("status").and_then(Value::as_str) {
        Some("none") => Ok(None),
        Some("pending") => Err(failed("turnReview", "That turn is still finishing.")),
        Some("missing") => Err(failed("turnReview", "Changes for this message are no longer available.")),
        Some("ready") => {
            let files = reply.get("files").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
            if let Some(outside) = files
                .iter()
                .find(|file| file.get("outside").and_then(Value::as_bool) == Some(true) && file.get("state").and_then(Value::as_str) == Some("applied"))
            {
                let path = outside.get("path").and_then(Value::as_str).unwrap_or("file");
                return Err(failed("turnReview", format!("{path} is outside the workspace and cannot be undone.")));
            }
            let applied: Vec<&Value> = files.iter().filter(|file| file.get("state").and_then(Value::as_str) == Some("applied")).collect();
            if applied.is_empty() {
                if files.iter().all(|file| file.get("state").and_then(Value::as_str) == Some("reverted")) {
                    return Ok(None);
                }
                return Err(failed("turnReview", "Changes for this message are not revertable."));
            }
            if let Some(blocked) = applied.iter().find(|file| file.get("revertable").and_then(Value::as_bool) != Some(true)) {
                let path = blocked.get("path").and_then(Value::as_str).unwrap_or("file");
                let reason = blocked.get("reason").and_then(Value::as_str).unwrap_or("changes are no longer revertable");
                return Err(failed("turnReview", format!("{path} cannot be undone: {reason}")));
            }
            let revision = reply.get("revision").and_then(Value::as_f64).ok_or_else(|| failed("turnReview", "Turn changes have no revision."))?;
            let files: Option<Vec<String>> = applied.into_iter().map(|file| file.get("path").and_then(Value::as_str).map(str::to_owned)).collect();
            let files = files.ok_or_else(|| failed("turnReview", "A changed file has no path."))?;
            Ok(Some(RewindCheckpoint { checkpoint_id, revision, files }))
        }
        _ => Err(failed("turnReview", "Changes for this message are unavailable.")),
    }
}
