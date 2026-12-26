//! Tracked local-model installations. Work is shared, not just a promise: every interested
//! caller observes the same installation, and the status survives the settings dialog closing
//! and reopening. A cancel pauses (the partial download is kept for resume), it does not fail.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use mixdog_protocol::tool_modules::LocalInstallErrorCode;

use super::assets::{AssetError, RuntimeUpdateError};
use super::change::ChangeSignal;
use crate::media::store::now_ms;

pub type Progress = Arc<dyn Fn(Map<String, Value>) + Send + Sync>;
/// `None` while running, then the operation's result.
pub type Completion = watch::Receiver<Option<Result<Value, String>>>;
/// Claims the commit point after the operation succeeds, unless Stop won.
pub(super) type BeginCommit = Box<dyn FnOnce() -> bool + Send>;

/// Maximum progress percentage reported while an installation is still in flight;
/// `100` is reserved for the terminal `"complete"` transition.
pub(super) const IN_PROGRESS_PERCENT_CAP: i64 = 99;

/// Clamps a finite in-flight percentage into `[0.0, IN_PROGRESS_PERCENT_CAP]`.
pub(super) fn clamp_in_progress_percent(percent: f64) -> Option<f64> {
    percent.is_finite().then(|| percent.clamp(0.0, IN_PROGRESS_PERCENT_CAP as f64))
}

/// Computes the rounded in-flight percentage for `received` of `total` bytes, capped below
/// `100%`, or `None` when `total <= 0`.
pub(super) fn progress_percent(received: i64, total: i64) -> Option<i64> {
    if total <= 0 {
        return None;
    }
    clamp_in_progress_percent(((received.max(0) as f64 / total as f64) * 100.0).round()).map(|p| p as i64)
}

/// Builds one in-flight `"runtime"` progress update map using the shared 99% cap.
pub(super) fn runtime_progress(stage: &str, received: Option<i64>, total: Option<i64>, percent: Option<i64>) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("phase".into(), json!("runtime"));
    m.insert("stage".into(), json!(stage));
    if let Some(received) = received {
        m.insert("receivedBytes".into(), json!(received));
    }
    if let Some(total) = total {
        m.insert("totalBytes".into(), json!(total));
    }
    m.insert("percent".into(), json!(percent.map(|p| p.clamp(0, IN_PROGRESS_PERCENT_CAP))));
    m
}

/// Why an installation failed, with what a disk too full to start it still has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallFailure {
    pub message: String,
    pub free_bytes: Option<u64>,
}

impl From<String> for InstallFailure {
    fn from(message: String) -> Self {
        Self { message, free_bytes: None }
    }
}

impl From<&str> for InstallFailure {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

impl From<AssetError> for InstallFailure {
    fn from(error: AssetError) -> Self {
        let free_bytes = if let AssetError::DiskCritical(free) = error { Some(free) } else { None };
        Self { message: error.to_string(), free_bytes }
    }
}

impl From<RuntimeUpdateError> for InstallFailure {
    fn from(error: RuntimeUpdateError) -> Self {
        Self { message: error.to_string(), free_bytes: error.free_bytes }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum InstallError {
    #[error("jobId is required.")]
    JobIdRequired,
    #[error("[local-provider] installation job not found; refresh status before cancelling")]
    NotFound,
    #[error("[local-provider] stop the installation before discarding it")]
    StillRunning,
    #[error("[local-provider] cannot forget an active model job")]
    ActiveModelJob,
}

struct Entry {
    status: Map<String, Value>,
    running: bool,
    committing: bool,
    kind: &'static str,
    cancel: CancellationToken,
    /// This installation's one result channel. A waiter subscribes (and the operation settles it)
    /// under the `entries` lock, so a waiter is bound to exactly the installation it joined and
    /// can neither miss its result nor receive another installation's.
    done: watch::Sender<Option<Result<Value, String>>>,
}

#[derive(Default)]
pub struct Installations {
    signal: ChangeSignal,
    entries: Mutex<HashMap<String, Entry>>,
}

fn key(phase: &str, model_id: Option<&str>) -> String {
    format!("{phase}:{}", model_id.unwrap_or(""))
}

impl Installations {
    pub fn status(&self) -> Vec<Value> {
        self.entries.lock().unwrap().values().map(|e| Value::Object(e.status.clone())).collect()
    }

    /// An installation tracker that ticks `signal` on every status change.
    pub fn with_signal(signal: ChangeSignal) -> Self {
        Self { signal, ..Self::default() }
    }

    fn publish(&self, key: &str, update: Map<String, Value>) {
        if let Some(entry) = self.entries.lock().unwrap().get_mut(key) {
            entry.status.extend(update);
            entry.status.insert("updatedAt".into(), json!(now_ms()));
        }
        self.signal.notify();
    }

    /// Starts the installation, or joins the running one for `(phase, model_id)`. Returns the
    /// current status and the completion to await.
    pub fn track<F, Fut>(self: &Arc<Self>, phase: &str, model_id: Option<&str>, operation: F) -> (Value, Completion)
    where
        F: FnOnce(Progress, CancellationToken) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Value, InstallFailure>> + Send + 'static,
    {
        self.track_with_commit(phase, model_id, |progress, cancel, _| operation(progress, cancel))
    }

    pub(super) fn active_job(&self, phase: &str, model_id: Option<&str>) -> Option<(Value, &'static str, Completion)> {
        let key = key(phase, model_id);
        self.entries.lock().unwrap().get(&key).filter(|e| e.running).map(|e| (Value::Object(e.status.clone()), e.kind, e.done.subscribe()))
    }

    pub(super) fn cancelling_job(&self, phase: &str, model_id: Option<&str>) -> Option<Completion> {
        let key = key(phase, model_id);
        self.entries.lock().unwrap().get(&key).filter(|e| e.running && e.cancel.is_cancelled()).map(|e| e.done.subscribe())
    }

    pub(super) fn active_job_id_of_kind(&self, phase: &str, model_id: Option<&str>, kind: &str) -> Option<String> {
        let key = key(phase, model_id);
        self.entries
            .lock()
            .unwrap()
            .get(&key)
            .filter(|e| e.running && e.kind == kind)
            .and_then(|e| e.status.get("jobId").and_then(Value::as_str).map(str::to_owned))
    }

    pub(super) fn paused_kind(&self, phase: &str, model_id: Option<&str>) -> Option<&'static str> {
        let key = key(phase, model_id);
        self.entries
            .lock()
            .unwrap()
            .get(&key)
            .filter(|e| !e.running && e.status.get("state").and_then(Value::as_str) == Some("paused") && !e.kind.is_empty())
            .map(|e| e.kind)
    }

    pub(super) fn track_with_commit<F, Fut>(self: &Arc<Self>, phase: &str, model_id: Option<&str>, operation: F) -> (Value, Completion)
    where
        F: FnOnce(Progress, CancellationToken, BeginCommit) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Value, InstallFailure>> + Send + 'static,
    {
        self.track_kind_with_commit(phase, model_id, "", false, operation).expect("reject_other_kind is false")
    }

    /// Starts or joins the tracked job for `(phase, model_id)`. When `reject_other_kind` is true
    /// and a running job with a different `kind` already occupies the slot, returns
    /// `Err((existing_snapshot, existing_kind, existing_completion))` instead of joining it.
    pub(super) fn track_kind_with_commit<F, Fut>(
        self: &Arc<Self>,
        phase: &str,
        model_id: Option<&str>,
        kind: &'static str,
        reject_other_kind: bool,
        operation: F,
    ) -> Result<(Value, Completion), (Value, &'static str, Completion)>
    where
        F: FnOnce(Progress, CancellationToken, BeginCommit) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Value, InstallFailure>> + Send + 'static,
    {
        let key = key(phase, model_id);
        let (tx, rx) = watch::channel(None);
        let (cancel, snapshot) = {
            let mut entries = self.entries.lock().unwrap();
            if let Some(existing) = entries.get(&key).filter(|e| e.running) {
                if reject_other_kind && (existing.kind != kind || existing.cancel.is_cancelled()) {
                    return Err((Value::Object(existing.status.clone()), existing.kind, existing.done.subscribe()));
                }
                // Share the running work: the joiner waits on that installation's own channel.
                return Ok((Value::Object(existing.status.clone()), existing.done.subscribe()));
            }
            let cancel = CancellationToken::new();
            let mut status = Map::from_iter([
                ("jobId".to_owned(), json!(uuid::Uuid::new_v4().to_string())),
                ("phase".into(), json!(phase)),
                ("modelId".into(), json!(model_id)),
                ("state".into(), json!("running")),
                ("stage".into(), json!("preparing")),
                ("percent".into(), Value::Null),
            ]);
            if !kind.is_empty() {
                status.insert("kind".into(), json!(kind));
            }
            let snapshot = Value::Object(status.clone());
            entries.insert(key.clone(), Entry { status, running: true, committing: false, kind, cancel: cancel.clone(), done: tx });
            (cancel, snapshot)
        };
        self.signal.notify();
        let this = self.clone();
        let progress: Progress = {
            let (this, key) = (this.clone(), key.clone());
            Arc::new(move |mut update| {
                let percent = update.get("percent").and_then(Value::as_f64).and_then(clamp_in_progress_percent);
                update.insert("percent".into(), json!(percent));
                this.publish(&key, update);
            })
        };
        let begin_commit: BeginCommit = {
            let (this, key) = (this.clone(), key.clone());
            Box::new(move || {
                let mut entries = this.entries.lock().unwrap();
                let Some(entry) = entries.get_mut(&key).filter(|entry| !entry.cancel.is_cancelled()) else {
                    return false;
                };
                entry.committing = true;
                true
            })
        };
        tokio::spawn(async move {
            let result = operation(progress, cancel, begin_commit).await;
            // The final status, the end of "running" and the result are one step, so no joiner
            // can see a finished installation as running or a new one as the old.
            if let Some(entry) = this.entries.lock().unwrap().get_mut(&key) {
                let (result, update) = if entry.cancel.is_cancelled() {
                    (
                        Err("aborted".to_owned()),
                        Map::from_iter([("state".into(), json!("paused")), ("stage".into(), json!("paused")), ("error".into(), Value::Null)]),
                    )
                } else {
                    let update = match &result {
                        Ok(_) => Map::from_iter([("state".into(), json!("complete")), ("stage".into(), json!("complete")), ("percent".into(), json!(100))]),
                        Err(failure) => {
                            let mut update = Map::from_iter([("state".into(), json!("failed")), ("error".into(), json!(failure.message))]);
                            if let Some(free) = failure.free_bytes {
                                update.insert("errorCode".into(), json!(LocalInstallErrorCode::LocalProviderDiskCritical));
                                update.insert("freeBytes".into(), json!(free));
                            }
                            update
                        }
                    };
                    (result.map_err(|failure| failure.message), update)
                };
                entry.status.extend(update);
                entry.status.insert("updatedAt".into(), json!(now_ms()));
                entry.running = false;
                entry.done.send_replace(Some(result));
            }
            this.signal.notify();
        });
        Ok((snapshot, rx))
    }

    /// Pauses a running installation; the status then reads `cancelling` until it settles.
    pub fn cancel(&self, job_id: &str) -> Result<Value, InstallError> {
        if mixdog_js::js_trim(job_id).is_empty() {
            return Err(InstallError::JobIdRequired);
        }
        let mut entries = self.entries.lock().unwrap();
        let entry = entries.values_mut().find(|e| e.status.get("jobId").and_then(Value::as_str) == Some(job_id)).ok_or(InstallError::NotFound)?;
        if entry.running && !entry.committing && !entry.cancel.is_cancelled() {
            entry.status.insert("state".into(), json!("cancelling"));
            entry.status.insert("updatedAt".into(), json!(now_ms()));
            entry.cancel.cancel();
            self.signal.notify();
        }
        Ok(Value::Object(entry.status.clone()))
    }

    pub fn forget(&self, phase: &str, model_id: Option<&str>) -> Result<(), InstallError> {
        let key = key(phase, model_id);
        let mut entries = self.entries.lock().unwrap();
        if entries.get(&key).is_some_and(|e| e.running) {
            return Err(InstallError::StillRunning);
        }
        entries.remove(&key);
        self.signal.notify();
        Ok(())
    }

    pub fn forget_model(&self, model_id: &str) -> Result<(), InstallError> {
        let mut entries = self.entries.lock().unwrap();
        let of_model = |e: &Entry| e.status.get("modelId").and_then(Value::as_str) == Some(model_id);
        if entries.values().any(|e| of_model(e) && e.running) {
            return Err(InstallError::ActiveModelJob);
        }
        entries.retain(|_, e| !of_model(e));
        self.signal.notify();
        Ok(())
    }
}

/// Waits for the installation's outcome.
pub async fn wait(mut completion: Completion) -> Result<Value, String> {
    loop {
        if let Some(result) = completion.borrow_and_update().clone() {
            return result;
        }
        if completion.changed().await.is_err() {
            return Err("installation ended without a result".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn callers_share_one_running_installation_and_see_progress_capped_below_100() {
        let installs = Arc::new(Installations::default());
        let release = CancellationToken::new();
        let (first, rx1) = installs.track("model", Some("m"), {
            let release = release.clone();
            move |progress, _| async move {
                progress(Map::from_iter([("stage".into(), json!("downloading")), ("percent".into(), json!(150))]));
                release.cancelled().await;
                Ok(json!("done"))
            }
        });
        let (second, rx2) = installs.track("model", Some("m"), |_, _| async { Err("must not start".into()) });
        assert_eq!(first["jobId"], second["jobId"]);
        tokio::task::yield_now().await;
        assert_eq!(installs.status()[0]["percent"], 99.0);
        release.cancel();
        assert_eq!(wait(rx1).await, Ok(json!("done")));
        assert_eq!(wait(rx2).await, Ok(json!("done")));
        let status = installs.status();
        assert_eq!((status[0]["state"].clone(), status[0]["percent"].clone()), (json!("complete"), json!(100)));
    }

    /// A progress tick is sent only once the row holds the progress, so a subscriber reading after the tick never reads
    /// the row as it was before it. The test holds the rows while the progress is published: no tick may come meanwhile.
    #[allow(clippy::await_holding_lock, reason = "the held rows are what the publisher must wait for")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_progress_tick_never_comes_before_the_row_holds_the_progress() {
        let installs = Arc::new(Installations::default());
        let release = CancellationToken::new();
        let (_, done) = installs.track("model", Some("m"), {
            let release = release.clone();
            move |_, _| async move {
                release.cancelled().await;
                Ok(Value::Null)
            }
        });
        let mut ticks = installs.signal.subscribe();
        let rows = installs.entries.lock().unwrap();
        let publisher = {
            let installs = installs.clone();
            std::thread::spawn(move || installs.publish("model:m", Map::from_iter([("stage".into(), json!("downloading"))])))
        };
        let early = tokio::time::timeout(std::time::Duration::from_millis(200), ticks.changed()).await.is_ok();
        assert!(!early, "a tick announced progress the row did not hold yet: {:?}", rows["model:m"].status.get("stage"));
        drop(rows);
        publisher.join().unwrap();
        ticks.changed().await.unwrap();
        assert_eq!(installs.status()[0]["stage"], "downloading");
        release.cancel();
        assert_eq!(wait(done).await, Ok(Value::Null));
    }

    #[tokio::test]
    async fn cancel_pauses_instead_of_failing_and_discard_needs_it_stopped() {
        let installs = Arc::new(Installations::default());
        let (status, rx) = installs.track("model", Some("m"), |_, cancel| async move {
            cancel.cancelled().await;
            Err("aborted".into())
        });
        let job = status["jobId"].as_str().unwrap().to_owned();
        assert_eq!(installs.forget("model", Some("m")), Err(InstallError::StillRunning));
        assert_eq!(installs.forget_model("m"), Err(InstallError::ActiveModelJob));
        assert_eq!(installs.cancel(&job).unwrap()["state"], "cancelling");
        assert!(wait(rx).await.is_err());
        let status = installs.status();
        assert_eq!((status[0]["state"].clone(), status[0]["error"].clone()), (json!("paused"), Value::Null));
        assert_eq!(installs.cancel("").unwrap_err(), InstallError::JobIdRequired);
        assert_eq!(installs.cancel("nope").unwrap_err(), InstallError::NotFound);
        installs.forget("model", Some("m")).unwrap();
        assert!(installs.status().is_empty());
    }

    #[tokio::test]
    async fn a_stopped_runtime_job_cannot_commit_a_successful_late_download() {
        let installs = Arc::new(Installations::default());
        let (release, wait_for_download) = tokio::sync::oneshot::channel();
        let (status, done) = installs.track_with_commit("runtime", None, |_, _, begin_commit| async move {
            wait_for_download.await.unwrap();
            assert!(!begin_commit(), "Stop won before runtime activation");
            Ok(Value::Null)
        });
        assert_eq!(installs.cancel(status["jobId"].as_str().unwrap()).unwrap()["state"], "cancelling");
        release.send(()).unwrap();
        assert!(wait(done).await.is_err());
        assert_eq!(installs.status()[0]["state"], "paused");
    }

    /// Callers racing installs that finish at once: each must resolve, and with the result of the
    /// installation it joined (the operation answers its own job id), never a later or earlier one.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_waiter_always_gets_the_result_of_the_installation_it_joined() {
        let installs = Arc::new(Installations::default());
        for _ in 0..300 {
            let callers: Vec<_> = (0..4)
                .map(|_| {
                    let installs = installs.clone();
                    tokio::spawn(async move {
                        let seen = installs.clone();
                        let (status, rx) = installs.track("model", Some("m"), move |_, _| async move {
                            tokio::task::yield_now().await;
                            Ok(seen.status()[0]["jobId"].clone())
                        });
                        let result = wait(rx).await;
                        (status["jobId"].clone(), result)
                    })
                })
                .collect();
            for caller in callers {
                let (job, result) = caller.await.unwrap();
                assert_eq!(result, Ok(job));
            }
        }
    }

    #[tokio::test]
    async fn a_disk_too_full_is_told_by_its_code_and_free_bytes_beside_the_sentence() {
        let installs = Arc::new(Installations::default());
        let asset = AssetError::DiskCritical(5);
        let update = RuntimeUpdateError { free_bytes: Some(5), ..RuntimeUpdateError::download_failed(asset.to_string()) };
        for failure in [InstallFailure::from(asset), InstallFailure::from(update)] {
            let sentence = failure.message.clone();
            let (_, done) = installs.track("model", Some("m"), move |_, _| async move { Err(failure) });
            assert_eq!(wait(done).await, Err(sentence.clone()));
            let job = installs.status()[0].clone();
            assert_eq!((&job["errorCode"], &job["freeBytes"]), (&json!("LOCAL_PROVIDER_DISK_CRITICAL"), &json!(5)));
            assert!(sentence.ends_with("The disk is almost full (5 B free). Free up space, then try again.") && job["error"] == sentence, "{job}");
        }
    }

    #[tokio::test]
    async fn a_failure_is_reported_and_a_new_attempt_starts_a_new_job() {
        let installs = Arc::new(Installations::default());
        let (first, rx) = installs.track("model", Some("m"), |_, _| async { Err("disk full".into()) });
        assert_eq!(wait(rx).await, Err("disk full".to_owned()));
        let failed = installs.status()[0].clone();
        assert_eq!((&failed["state"], failed.get("errorCode")), (&json!("failed"), None));
        let (second, rx) = installs.track("model", Some("m"), |_, _| async { Ok(json!(1)) });
        assert_ne!(first["jobId"], second["jobId"]);
        assert_eq!(wait(rx).await, Ok(json!(1)));
    }
}
