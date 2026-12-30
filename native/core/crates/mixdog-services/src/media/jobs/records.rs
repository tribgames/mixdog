use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::super::dreamina;
use super::super::store::MediaStore;
use super::{MediaFailure, MediaJobs};

const JOBS_FILE: &str = "jobs.json";
const PENDING_DIR: &str = "pending";

/// Persisted metadata for an in-flight Dreamina job so a paid submission can be picked up after restart.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PersistedJob {
    #[serde(alias = "batchJobId")]
    pub(super) id: String,
    pub(super) kind: String,
    pub(super) lane: String,
    pub(super) model: String,
    #[serde(default)]
    pub(super) max_references: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) request_model: Option<String>,
    #[serde(default)]
    pub(super) controls: Value,
    pub(super) prompt: String,
    pub(super) options: Value,
    #[serde(default)]
    pub(super) board_id: String,
    #[serde(default)]
    pub(super) account: String,
    /// Who pays for it, bound at its submission; empty in a record written before it was kept.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) payer: String,
    #[serde(default)]
    pub(super) session_id: String,
    #[serde(default)]
    pub(super) source_type: String,
    #[serde(default)]
    pub(super) edit_meta: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) edit_name: Option<String>,
    #[serde(default)]
    pub(super) reference_count: usize,
    #[serde(default)]
    pub(super) clip_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) expected_count: Option<usize>,
    /// A job persisted before the field existed does not say who started it: it records nothing.
    #[serde(default)]
    pub(super) record_last_used: bool,
    pub(super) started_at: i64,
}

impl PersistedJob {
    /// The job as it is read again from its record, its charged run still to collect.
    pub(super) fn snapshot(&self, status: &str) -> Value {
        let mut snapshot = json!({
            "id": self.id, "status": status, "kind": self.kind, "lane": self.lane, "model": self.model,
            "prompt": self.prompt, "options": self.options, "boardId": self.board_id, "progress": 0,
            "assetId": null, "error": null, "errorCode": null, "startedAt": self.started_at, "endedAt": null,
            "recovered": true, "submitted": true,
        });
        if let Some(edit_name) = &self.edit_name {
            snapshot["edit"] = json!(edit_name);
        }
        snapshot
    }
}

pub(super) fn media_dir_of(store: &MediaStore) -> PathBuf {
    store.renditions_dir().parent().unwrap_or(Path::new(".")).to_path_buf()
}

fn jobs_file(media_dir: &Path) -> PathBuf {
    media_dir.join(JOBS_FILE)
}

fn pending_mask_path(media_dir: &Path, id: &str) -> PathBuf {
    media_dir.join(PENDING_DIR).join(format!("{id}.png"))
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn read_pending_mask_file(media_dir: &Path, id: &str) -> Option<Vec<u8>> {
    std::fs::read(pending_mask_path(media_dir, id)).ok().filter(|bytes| !bytes.is_empty())
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
pub(super) fn remove_pending_mask_file(media_dir: &Path, id: &str) {
    let _ = std::fs::remove_file(pending_mask_path(media_dir, id));
}

fn lock_jobs_file(file: &Path) -> std::io::Result<mixdog_statefile::LockHold> {
    let (sent, taken) = std::sync::mpsc::channel();
    let hold = mixdog_statefile::hold_lock_one_deadline(&mixdog_statefile::lock_path(file), &mixdog_statefile::LockOpts::default(), move |outcome| {
        let _ = sent.send(outcome);
    });
    match taken.recv() {
        Ok(Ok(())) => Ok(hold),
        Ok(Err(mixdog_statefile::LockError::Io(error))) => Err(error),
        Ok(Err(busy)) => Err(std::io::Error::new(std::io::ErrorKind::TimedOut, busy.to_string())),
        Err(_) => Err(std::io::Error::other("the lock thread ended without an answer")),
    }
}

pub(super) fn read_persisted_jobs(media_dir: &Path) -> Vec<PersistedJob> {
    let path = jobs_file(media_dir);
    let Ok(Some(Value::Object(map))) = super::super::store::read_state(&path, Value::is_object) else {
        return Vec::new();
    };
    map.into_values().filter_map(|value| serde_json::from_value::<PersistedJob>(value).ok()).collect()
}

/// Moves the id of job `id`'s record under `batchJobId`, before its batch is first journaled and so before any run of it
/// is charged. Releases before batches require `id` and pass over a record without it, leaving it and its journal entry
/// alone: they would otherwise follow only the batch's first run and drop the records of the others.
pub(in crate::media) fn hide_batch_job(media_dir: &Path, id: &str) -> std::io::Result<()> {
    mutate_persisted_jobs(media_dir, |map| {
        let Some(Value::Object(entry)) = map.get_mut(id) else { return false };
        let Some(job_id) = entry.shift_remove("id") else { return false };
        entry.insert("batchJobId".into(), job_id);
        true
    })
}

pub(super) fn mutate_persisted_jobs(media_dir: &Path, change: impl FnOnce(&mut Map<String, Value>) -> bool) -> std::io::Result<()> {
    let path = jobs_file(media_dir);
    let _hold = lock_jobs_file(&path)?;
    let mut map = match super::super::store::read_state(&path, Value::is_object) {
        Ok(Some(Value::Object(map))) => map,
        Ok(_) => Map::new(),
        Err(error) => return Err(std::io::Error::other(error.to_string())),
    };
    if !change(&mut map) {
        return Ok(());
    }
    let bytes = serde_json::to_vec(&Value::Object(map)).map_err(std::io::Error::other)?;
    super::super::store::write_atomic(&path, &bytes, true)
}

/// Removes every entry of `ids` from `map`; whether any was there.
pub(super) fn remove_each(map: &mut Map<String, Value>, ids: &[String]) -> bool {
    ids.iter().fold(false, |changed, id| map.shift_remove(id).is_some() | changed)
}

impl MediaJobs {
    pub(super) async fn persist_area_mask(&self, id: &str, mask: Vec<u8>) -> Result<(), MediaFailure> {
        let id = id.to_owned();
        self.store
            .run(move |store| {
                let path = pending_mask_path(&media_dir_of(store), &id);
                super::super::store::write_atomic(&path, &mask, false)
            })
            .await
            .map_err(|e| MediaFailure::new(format!("Could not save area edit mask before running: {e}"), e.code()))?
            .map_err(|e| MediaFailure::new(format!("Could not save area edit mask before running: {e}"), "MEDIA_STORAGE_ERROR"))
    }

    pub(super) async fn remove_pending_mask(&self, id: &str) {
        let id = id.to_owned();
        let _ = self.store.run(move |store| remove_pending_mask_file(&media_dir_of(store), &id)).await;
    }

    pub(super) async fn read_pending_mask(&self, id: &str) -> Option<Vec<u8>> {
        let id = id.to_owned();
        self.store.run(move |store| read_pending_mask_file(&media_dir_of(store), &id)).await.ok().flatten()
    }

    pub(super) async fn persist_job(&self, record: PersistedJob) -> Result<(), MediaFailure> {
        self.store
            .run(move |store| {
                let dir = media_dir_of(store);
                let id = record.id.clone();
                let value = serde_json::to_value(&record).map_err(|e| std::io::Error::other(e.to_string()))?;
                mutate_persisted_jobs(&dir, |map| {
                    map.insert(id, value);
                    true
                })
            })
            .await
            .map_err(|e| MediaFailure::new(format!("Could not save job recovery state before running: {e}"), e.code()))?
            .map_err(|e| MediaFailure::new(format!("Could not save job recovery state before running: {e}"), "MEDIA_STORAGE_ERROR"))
    }

    pub(super) async fn update_persisted_expected_count(&self, id: &str, expected: usize) -> Result<(), MediaFailure> {
        let id = id.to_owned();
        self.store
            .run(move |store| {
                let dir = media_dir_of(store);
                mutate_persisted_jobs(&dir, |map| {
                    let Some(Value::Object(entry)) = map.get_mut(&id) else {
                        return false;
                    };
                    if entry.get("expectedCount").and_then(Value::as_u64) == Some(expected as u64) {
                        return false;
                    }
                    entry.insert("expectedCount".into(), json!(expected));
                    true
                })
            })
            .await
            .map_err(|e| MediaFailure::new(format!("Could not update job recovery count before saving: {e}"), e.code()))?
            .map_err(|e| MediaFailure::new(format!("Could not update job recovery count before saving: {e}"), "MEDIA_STORAGE_ERROR"))
    }

    /// A job's record and its journaled run while the run is still to collect; `None` once it is saved or let go of.
    pub(super) async fn read_open_run(&self, id: &str) -> Result<Option<(PersistedJob, dreamina::DreaminaSubmission)>, String> {
        let Some(submission) = self.read_submission(id).await? else { return Ok(None) };
        let id = id.to_owned();
        let record = self
            .store
            .run(move |store| read_persisted_jobs(&media_dir_of(store)).into_iter().find(|record| record.id == id))
            .await
            .map_err(|e| e.to_string())?;
        Ok(record.map(|record| (record, submission)))
    }

    /// The job's journaled run, `None` when it has none; an error when its record or the journal cannot be read.
    pub(super) async fn read_submission(&self, id: &str) -> Result<Option<dreamina::DreaminaSubmission>, String> {
        let id = id.to_owned();
        self.store
            .run(move |store| dreamina::read_journal(&media_dir_of(store)).and_then(|mut map| map.remove(&id).transpose().map_err(|unreadable| unreadable.why)))
            .await
            .map_err(|e| e.to_string())?
    }

    pub(super) async fn clear_persisted_job(&self, id: &str) {
        let id = id.to_owned();
        let _ = self
            .store
            .run(move |store| {
                let dir = media_dir_of(store);
                let _ = mutate_persisted_jobs(&dir, |map| map.shift_remove(&id).is_some());
                let _ = dreamina::mutate_submissions(&dir, |map| map.shift_remove(&id).is_some());
                remove_pending_mask_file(&dir, &id);
            })
            .await;
    }

    pub(super) async fn clear_persisted_job_record(&self, id: &str) {
        let id = id.to_owned();
        let _ = self
            .store
            .run(move |store| {
                let dir = media_dir_of(store);
                let _ = mutate_persisted_jobs(&dir, |map| map.shift_remove(&id).is_some());
                remove_pending_mask_file(&dir, &id);
            })
            .await;
    }
}
