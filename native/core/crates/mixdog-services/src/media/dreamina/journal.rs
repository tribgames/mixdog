//! The journal of charged Dreamina runs (`<data>/media/dreamina-runs.json`) a restart recovers from, and the
//! process-wide registries a run reaches its job through: the submission hooks `MediaJobs` registers and the
//! canvas cleanup each job's saved results release.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use super::{Dreamina, RUNS_FILE, bound_message, held, on_disk, redact_cli_text};
use crate::media::hold::LaneWait;
use crate::media::jobs::MediaFailure;

/// Persisted identity of a paid background-cutout rework run for one output of a transparent image generation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::media) struct CutoutSubmission {
    pub index: usize,
    pub submit_id: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failed: bool,
    /// See [`DreaminaSubmission::said`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub said_at: Option<i64>,
}

/// What a job's cutout stage handed over once any picture kept its background: final for the job, so a restart
/// downloads these same pictures again and never submits, follows or collects a cutout.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::media) struct Handover {
    /// Each picture in its place: where it was made and what it is saved with.
    pub pictures: Vec<HandedPicture>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits: Option<i64>,
    /// The job's warning: every picture that kept its background, and where removals Dreamina may still finish stay.
    #[serde(default)]
    pub warning: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::media) struct HandedPicture {
    pub project_id: String,
    pub resource: String,
    #[serde(default)]
    pub meta: Map<String, Value>,
}

/// Persisted identity of a paid Dreamina run so a restart can resume observing it or tell the user where it lives.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::media) struct DreaminaSubmission {
    /// `"node"`, `"rework"`, or `"promotion"`.
    pub kind: String,
    pub submit_id: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub canvas_url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cutouts: Vec<CutoutSubmission>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handover: Option<Handover>,
    /// A transparent picture the generation made itself (`--background`): no cutout follows it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background_made: bool,
    /// The error the submission was answered with, where that left open whether it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
    /// When it was answered so (epoch ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub said_at: Option<i64>,
    /// Each run of a `"batch"`: a source reworked, or a language a video is translated into.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<BatchItem>,
}

/// One run of a batch rework, journaled before the batch is submitted so a restart follows it by its own id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::media) struct BatchItem {
    /// Its place among the sources, or among the languages of a translation.
    pub index: usize,
    /// The place of the source it reworks.
    #[serde(default)]
    pub source: usize,
    pub submit_id: String,
    /// The node of the source it reworks.
    pub node_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub language: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_seconds: Option<f64>,
    /// Why it made nothing, once Dreamina said so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<String>,
    /// Why a result of it came without the subtitle asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsubtitled: Option<String>,
    /// Its result is saved in the gallery: a recovery leaves it be.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub collected: bool,
}

/// Whether a journaled run may still hold a charged result Mixdog has not saved. The journal keeps a run only while
/// it does, but a batch keeps runs that ended or were saved beside the ones still open.
pub(in crate::media) fn unresolved(sub: &DreaminaSubmission) -> bool {
    sub.kind != "batch" || sub.items.iter().any(|item| item.failed.is_none() && !item.collected)
}

impl BatchItem {
    /// How the user knows it: its language, else its place among the sources.
    pub(super) fn label(&self) -> String {
        if self.language.is_empty() { format!("source {}", self.index + 1) } else { self.language.clone() }
    }
}

fn lock_state_file(file: &Path) -> std::io::Result<mixdog_statefile::LockHold> {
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

pub(in crate::media) fn submissions_path(media_dir: &Path) -> PathBuf {
    media_dir.join(RUNS_FILE)
}

/// A journaled run whose record does not read as one: why, and where its result may be.
#[derive(Clone, Debug)]
pub(in crate::media) struct Unreadable {
    pub why: String,
    pub location: String,
}

/// The charged runs journaled by job. A record that does not read as a run is kept as [`Unreadable`], and a journal
/// that cannot be read is an error, so neither passes for a run that was never charged.
pub(in crate::media) fn read_journal(media_dir: &Path) -> Result<HashMap<String, Result<DreaminaSubmission, Unreadable>>, String> {
    let path = submissions_path(media_dir);
    match crate::media::store::read_state_kept(&path, Value::is_object) {
        Ok(Some(Value::Object(map))) => Ok(map
            .into_iter()
            .map(|(job, value)| {
                let run = serde_json::from_value::<DreaminaSubmission>(value.clone()).map_err(|error| Unreadable {
                    why: format!("the record of job {job}'s charged Dreamina run could not be read ({error})"),
                    location: unread_location(&value),
                });
                (job, run)
            })
            .collect()),
        Ok(None) => Ok(HashMap::new()),
        Ok(Some(_)) => Err("dreamina submission journal is not a JSON object".to_owned()),
        Err(error) => Err(error.to_string()),
    }
}

/// Where the result of a run whose record could not be read may be, from what of the record names it.
fn unread_location(record: &Value) -> String {
    let named: Vec<String> = [("canvasUrl", ""), ("projectId", "project "), ("outputNodeId", "node "), ("submitId", "submission ")]
        .iter()
        .filter_map(|(key, label)| record[*key].as_str().map(str::trim).filter(|text| !text.is_empty()).map(|text| format!("{label}{}", redact_cli_text(text))))
        .collect();
    if named.is_empty() { "your Dreamina canvas".to_owned() } else { format!("your Dreamina canvas ({})", named.join(", ")) }
}

#[cfg(test)]
pub(in crate::media) fn read_submissions(media_dir: &Path) -> HashMap<String, DreaminaSubmission> {
    read_journal(media_dir).unwrap_or_default().into_iter().filter_map(|(job, run)| run.ok().map(|sub| (job, sub))).collect()
}

/// Wakes a CLI update waiting for the journal to empty, whichever Dreamina or start-up cleanup changed it.
pub(super) static JOURNAL_CHANGED: tokio::sync::Notify = tokio::sync::Notify::const_new();

pub(in crate::media) fn mutate_submissions(media_dir: &Path, change: impl FnOnce(&mut Map<String, Value>) -> bool) -> std::io::Result<()> {
    let path = submissions_path(media_dir);
    let hold = lock_state_file(&path)?;
    let mut map = match crate::media::store::read_state_kept(&path, Value::is_object) {
        Ok(Some(Value::Object(map))) => map,
        Ok(_) => Map::new(),
        Err(error) => return Err(std::io::Error::other(error.to_string())),
    };
    if !change(&mut map) {
        return Ok(());
    }
    let bytes = serde_json::to_vec(&Value::Object(map)).map_err(std::io::Error::other)?;
    let written = crate::media::store::write_atomic(&path, &bytes, true);
    drop(hold);
    JOURNAL_CHANGED.notify_waiters();
    written
}

/// Atomic submission/cancel coordinator registered by `MediaJobs` for one Dreamina run.
pub(in crate::media) trait SubmissionHook: Send + Sync {
    /// Atomically marks the job submitted under the jobs lock if not already cancelled; returns `false` if cancelled.
    fn try_mark_submitted(&self) -> bool;
    /// Clears the submitted mark when the CLI refuses the run before spending credits.
    fn clear_submitted(&self);
    /// Whether the job goes on without its lane's slot: its run is then followed at a low rate.
    fn released(&self) -> bool {
        false
    }
    /// When its run is asked about for the last time: [`RUN_RETENTION`] after the job first started.
    fn follow_until(&self) -> Option<mixdog_rt::time::Instant> {
        None
    }
    /// When its job ends as timed out unless its run has a result by then or has [`moved`](Self::moved).
    fn overdue_at(&self) -> Option<mixdog_rt::time::Instant> {
        None
    }
    /// Dreamina says the run gets on, or a run of the job has ended: the job is given its time again.
    fn moved(&self) {}
    /// The run is no longer waited for: its job ends, and it is asked about late.
    fn timed_out(&self) {}
    /// Asking on about the runs a batch left open beside its results brings nothing: their failures are
    /// [`definite`](MediaFailure::definite).
    fn settled(&self) {}
    /// Whether the job has ended as timed out and its run is asked about once, without a word on the job.
    fn asked_late(&self) -> bool {
        false
    }
    /// Says on the job why it waits for the user to sign in to Dreamina, or, with `None`, that it no longer does.
    fn waits_for_sign_in(&self, _reason: Option<&str>) {}
    /// Dreamina's risk control refused the submission the job just made: its lane sends nothing more for a while.
    fn refused(&self, _reason: &str) {}
    /// [`refused`](Self::refused) for a submission made before this start, found out now.
    fn refused_before(&self, _reason: &str) {}
    /// The submission the job just made was answered with an error that is no such refusal and may have run.
    fn unclear(&self) {}
    /// Dreamina took the job's submission.
    fn taken(&self) {}
    /// What the job waits for before it may submit; `None` once it may, which is then its turn.
    fn lane_wait(&self) -> Option<LaneWait> {
        None
    }
}

pub(super) static SUBMITTED_HOOKS: LazyLock<Mutex<HashMap<String, Arc<dyn SubmissionHook>>>> = LazyLock::new(Mutex::default);

/// Keeps a `MediaJobs` submission observer registered for the lifetime of one Dreamina run.
pub(in crate::media) struct SubmittedHookGuard {
    key: String,
}

impl Drop for SubmittedHookGuard {
    fn drop(&mut self) {
        held(&SUBMITTED_HOOKS).remove(&self.key);
    }
}

pub(in crate::media) fn register_submitted_hook(job_id: &str, hook: Arc<dyn SubmissionHook>) -> SubmittedHookGuard {
    let key = job_id.to_owned();
    held(&SUBMITTED_HOOKS).insert(key.clone(), hook);
    SubmittedHookGuard { key }
}

pub(super) fn try_mark_submitted(key: &str, cancel: &CancellationToken) -> bool {
    let hook = held(&SUBMITTED_HOOKS).get(key).cloned();
    match hook {
        Some(hook) => hook.try_mark_submitted(),
        None => !cancel.is_cancelled(),
    }
}

pub(super) fn clear_submitted(key: &str) {
    let hook = held(&SUBMITTED_HOOKS).get(key).cloned();
    if let Some(hook) = hook {
        hook.clear_submitted();
    }
}

/// Tells the job of `key`, when one is known, how its submission was answered.
pub(super) fn tell_job(key: &str, tell: impl FnOnce(&dyn SubmissionHook)) {
    let hook = held(&SUBMITTED_HOOKS).get(key).cloned();
    if let Some(hook) = hook {
        tell(&*hook);
    }
}

#[cfg(test)]
pub(in crate::media) fn try_mark_submitted_for_test(key: &str) -> bool {
    let hook = held(&SUBMITTED_HOOKS).get(key).cloned();
    match hook {
        Some(hook) => hook.try_mark_submitted(),
        None => true,
    }
}

pub(super) struct PendingCleanup {
    dreamina: Arc<Dreamina>,
    nodes: Vec<(String, String)>,
    /// The journal entry to keep once the results are saved, for runs still open; none clears it.
    after: Option<DreaminaSubmission>,
}

pub(super) static PENDING_CLEANUPS: LazyLock<Mutex<HashMap<String, PendingCleanup>>> = LazyLock::new(Mutex::default);

pub(super) fn register_cleanup_keeping(job_id: &str, dreamina: Arc<Dreamina>, nodes: Vec<(String, String)>, after: Option<DreaminaSubmission>) {
    held(&PENDING_CLEANUPS).insert(job_id.to_owned(), PendingCleanup { dreamina, nodes, after });
}

/// Clears the persisted submission record once all local outputs are durably saved; a batch with runs still open keeps
/// them journaled instead. Whether the job's work is all resolved. Its nodes come off the canvas in [`discard_saved`].
pub(in crate::media) async fn finalize_saved(job_id: &str) -> bool {
    let pending = held(&PENDING_CLEANUPS).get_mut(job_id).map(|pending| (pending.dreamina.clone(), pending.after.take()));
    let Some((dreamina, after)) = pending else { return true };
    match after {
        Some(open) => {
            // Unwritten, the entry before keeps every run of the batch open: a recovery saves none twice.
            let _ = dreamina.record_submission(job_id, &open).await;
            !unresolved(&open)
        }
        None => {
            dreamina.forget_submission(job_id).await;
            true
        }
    }
}

/// Takes the nodes of a job whose results are saved off the canvas: after the job has settled, so a deletion that is
/// slow or refused keeps nothing waiting. A node left there holds nothing Mixdog needs.
pub(in crate::media) async fn discard_saved(job_id: &str) {
    let Some(PendingCleanup { dreamina, nodes, .. }) = held(&PENDING_CLEANUPS).remove(job_id) else { return };
    for (project, node) in nodes {
        if !project.is_empty() && !node.is_empty() {
            dreamina.discard(&project, &node).await;
        }
    }
}

/// Drops an in-memory post-save cleanup handle without touching remote canvas nodes or recovery records.
pub(in crate::media) fn drop_pending_cleanup(job_id: &str) {
    held(&PENDING_CLEANUPS).remove(job_id);
}

pub(super) fn cleanup_nodes_for(sub: &DreaminaSubmission, keep_draft_node: bool) -> Vec<(String, String)> {
    let mut nodes = Vec::new();
    for cutout in &sub.cutouts {
        if !cutout.node_id.is_empty() {
            nodes.push((cutout.project_id.clone(), cutout.node_id.clone()));
        }
        if let Some(output) = cutout.output_node_id.as_deref().filter(|id| !id.is_empty()) {
            nodes.push((cutout.project_id.clone(), output.to_owned()));
        }
    }
    match sub.kind.as_str() {
        "node" => {
            if !keep_draft_node && !sub.node_id.is_empty() {
                nodes.push((sub.project_id.clone(), sub.node_id.clone()));
            }
        }
        "rework" => {
            if !sub.node_id.is_empty() {
                nodes.push((sub.project_id.clone(), sub.node_id.clone()));
            }
            if let Some(output) = sub.output_node_id.as_deref().filter(|id| !id.is_empty()) {
                nodes.push((sub.project_id.clone(), output.to_owned()));
            }
        }
        "promotion" => {
            if let Some(output) = sub.output_node_id.as_deref().filter(|id| !id.is_empty()) {
                nodes.push((sub.project_id.clone(), output.to_owned()));
            }
        }
        "batch" => {
            for item in &sub.items {
                let source = (sub.project_id.clone(), item.node_id.clone());
                if !item.node_id.is_empty() && !nodes.contains(&source) {
                    nodes.push(source);
                }
            }
            for output in sub.items.iter().filter_map(|item| item.output_node_id.as_deref().filter(|id| !id.is_empty())) {
                nodes.push((sub.project_id.clone(), output.to_owned()));
            }
        }
        _ => {}
    }
    nodes
}

/// The nodes of a batch nothing open needs any more: the results of its settled runs, and each source whose runs
/// are all settled.
pub(super) fn settled_nodes(sub: &DreaminaSubmission) -> Vec<(String, String)> {
    let settled = |item: &BatchItem| item.collected || item.failed.is_some();
    let mut nodes: Vec<(String, String)> = Vec::new();
    for item in sub.items.iter().filter(|item| settled(item)) {
        let source = (sub.project_id.clone(), item.node_id.clone());
        let needed = sub.items.iter().any(|other| other.node_id == item.node_id && !settled(other));
        if !item.node_id.is_empty() && !needed && !nodes.contains(&source) {
            nodes.push(source);
        }
        if let Some(output) = item.output_node_id.as_deref().filter(|id| !id.is_empty()) {
            nodes.push((sub.project_id.clone(), output.to_owned()));
        }
    }
    nodes
}

impl Dreamina {
    pub(super) async fn record_submission(&self, key: &str, submission: &DreaminaSubmission) -> Result<(), MediaFailure> {
        let (dir, key) = (self.media_dir(), key.to_owned());
        let value = serde_json::to_value(submission)
            .map_err(|error| MediaFailure::new(bound_message(format!("Could not record Dreamina recovery state: {error}")), "MEDIA_STORAGE_ERROR"))?;
        let batch = submission.kind == "batch";
        on_disk(self.io, move |_| {
            if batch {
                crate::media::jobs::hide_batch_job(&dir, &key)?;
            }
            mutate_submissions(&dir, |map| {
                map.insert(key, value);
                true
            })
        })
        .await
        .map_err(|error| MediaFailure::new(bound_message(format!("Could not save Dreamina recovery state before running: {error}")), "MEDIA_STORAGE_ERROR"))
    }

    pub(super) async fn forget_submission(&self, key: &str) {
        let (dir, key) = (self.media_dir(), key.to_owned());
        let _ = on_disk(self.io, move |_| mutate_submissions(&dir, |map| map.shift_remove(&key).is_some())).await;
    }

    #[cfg(test)]
    pub(in crate::media) async fn pending_submissions(&self) -> HashMap<String, DreaminaSubmission> {
        let dir = self.media_dir();
        on_disk(self.io, move |_| Ok(read_submissions(&dir))).await.unwrap_or_default()
    }
}
