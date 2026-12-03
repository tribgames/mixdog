//! The `mediaJobs` section (desktop-services.md §15 P9, SPEC R14): key = job id, value = the snapshot
//! `media/getMediaJob` answers, delivered on both the section-wide scoped feed `media:jobs` and the
//! per-job scoped feeds `media:<jobId>`, and kept out of the app snapshot. A job's changes are pushed
//! as they happen; a job that left the table (a start or a list swept it past its terminal TTL, where
//! `getMediaJob` answers null) has its key removed and its per-job route dropped, so the section
//! holds the jobs the table holds and no more.
//!
//! Progress arrives as often as a lane reports it; the task folds everything that queued up while
//! it ran into the latest state per job, so a burst is one push per job.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::sync::Arc;

use bytes::Bytes;
use mixdog_core_api::ids::FeedId;
use mixdog_core_api::state::SectionChange;
use mixdog_core_api::state::StatePublisher;
use mixdog_core_base::state::ScopedSection;
use mixdog_core_base::state::ScopedSections;
use mixdog_protocol::INLINE_MAX;
use mixdog_protocol::SectionName;
use mixdog_rt::CancellationToken;
use mixdog_rt::TaskClass;
use serde_json::{Map, Value, json};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;

use super::jobs::JobEvent;
use super::jobs::MediaJobs;

/// The scoped feed carrying every live entry of the `mediaJobs` section.
pub const MEDIA_JOBS_FEED_ID: &str = "media:jobs";

/// What a job's key holds after the events of one wake: its latest snapshot, or gone.
type Latest = BTreeMap<String, Option<Value>>;
/// The snapshot each key of the section holds.
type Held = HashMap<String, Value>;
/// The per-job scoped feeds (`media:<jobId>`) kept open alongside `media:jobs`.
type Open = HashMap<String, ScopedSection>;

fn inline_if_fits(value: &impl serde::Serialize) -> Option<SectionChange> {
    let encoded = serde_json::to_vec(value).expect("job snapshot serializes");
    (encoded.len() <= INLINE_MAX).then(|| SectionChange::Set(Bytes::from(encoded)))
}

/// Encodes a job snapshot so it always stays inline (`<= INLINE_MAX`) and never degrades into a
/// stub that scoped-feed watchers discard.
fn publishable_change(snapshot: &Value) -> SectionChange {
    if let Some(change) = inline_if_fits(snapshot) {
        return change;
    }
    let mut trimmed = snapshot.clone();
    if let Some(obj) = trimmed.as_object_mut() {
        for (field, max_chars) in [("revisedPrompt", 2048), ("prompt", 2048), ("error", 500), ("resetsAt", 256)] {
            if let Some(text) = obj.get(field).and_then(Value::as_str) {
                obj.insert(field.into(), json!(mixdog_js::slice_utf16(text, max_chars)));
            }
            if let Some(change) = inline_if_fits(&*obj) {
                return change;
            }
        }
        if obj.contains_key("options") {
            obj.insert("options".into(), json!({}));
            if let Some(change) = inline_if_fits(&*obj) {
                return change;
            }
        }
        if obj.shift_remove("imageRefusal").is_some()
            && let Some(change) = inline_if_fits(&*obj)
        {
            return change;
        }
        obj.shift_remove("revisedPrompt");
        if let Some(text) = obj.get("prompt").and_then(Value::as_str) {
            obj.insert("prompt".into(), json!(mixdog_js::slice_utf16(text, 256)));
        }
        if let Some(change) = inline_if_fits(&*obj) {
            return change;
        }
    }
    // Last-resort minimal snapshot preserving lifecycle and output identity within INLINE_MAX.
    let mut minimal = Map::new();
    for key in ["id", "status", "kind", "lane", "model", "boardId", "progress", "assetId", "errorCode", "startedAt", "endedAt", "edit"] {
        if let Some(value) = snapshot.get(key) {
            minimal.insert(key.into(), value.clone());
        }
    }
    if let Some(text) = snapshot.get("error").and_then(Value::as_str) {
        minimal.insert("error".into(), json!(mixdog_js::slice_utf16(text, 500)));
    }
    if let Some(ids) = snapshot.get("assetIds").and_then(Value::as_array) {
        minimal.insert("assetIds".into(), Value::Array(ids.clone()));
        if let Some(change) = inline_if_fits(&minimal) {
            return change;
        }
        minimal.shift_remove("assetIds");
    }
    SectionChange::Set(Bytes::from(serde_json::to_vec(&minimal).expect("minimal job snapshot serializes")))
}

fn fold(latest: &mut Latest, event: JobEvent) {
    match event {
        JobEvent::Changed(snapshot) => {
            let id = snapshot["id"].as_str().expect("a job snapshot has an id").to_owned();
            latest.insert(id, Some(snapshot));
        }
        JobEvent::Swept(id) => {
            latest.insert(id, None);
        }
    }
}

/// Publishes `latest` to both the per-job `media:<jobId>` feed and the section-wide `media:jobs`
/// feed; `held` is the snapshot each key holds, so an unchanged one is not pushed again (a lane
/// reports the same progress twice) and a removal is only sent for a key held.
fn push(latest: Latest, held: &mut Held, open: &mut Open, scoped: &ScopedSections, publisher: &dyn StatePublisher, all_jobs: &ScopedSection) {
    for (id, snapshot) in latest {
        match snapshot {
            Some(snapshot) => {
                if held.get(&id) != Some(&snapshot) {
                    if !open.contains_key(&id) {
                        open.insert(id.clone(), scoped.open(FeedId::from(format!("media:{id}")), SectionName::MediaJobs, &id));
                    }
                    let change = publishable_change(&snapshot);
                    publisher.publish(SectionName::MediaJobs, Some(id.clone()), change.clone());
                    all_jobs.publish(SectionName::MediaJobs, Some(id.clone()), change);
                    held.insert(id, snapshot);
                }
            }
            None => {
                if held.remove(&id).is_some() {
                    publisher.publish(SectionName::MediaJobs, Some(id.clone()), SectionChange::Removed);
                    all_jobs.publish(SectionName::MediaJobs, Some(id.clone()), SectionChange::Removed);
                    open.remove(&id);
                }
            }
        }
    }
}
enum Wake {
    Events(Latest),
    /// The receiver fell behind and lost events.
    Lagged,
    Closed,
}

/// One wake: `first` and everything queued behind it.
fn wake(events: &mut broadcast::Receiver<JobEvent>, first: Result<JobEvent, RecvError>) -> Wake {
    let mut latest = Latest::new();
    match first {
        Ok(event) => fold(&mut latest, event),
        Err(RecvError::Closed) => return Wake::Closed,
        Err(RecvError::Lagged(_)) => return Wake::Lagged,
    }
    loop {
        match events.try_recv() {
            Ok(event) => fold(&mut latest, event),
            Err(broadcast::error::TryRecvError::Lagged(_)) => return Wake::Lagged,
            Err(_) => return Wake::Events(latest),
        }
    }
}

/// After a lag the section is rebuilt from the table: its jobs are set and every other key held is removed.
/// The receiver is replaced first, so an event after the listing is delivered rather than lost.
fn rebuild(events: &mut broadcast::Receiver<JobEvent>, jobs: &MediaJobs, held: &Held) -> Latest {
    *events = events.resubscribe();
    let mut latest: Latest = held.keys().map(|id| (id.clone(), None)).collect();
    for snapshot in jobs.list() {
        fold(&mut latest, JobEvent::Changed(snapshot));
    }
    latest
}

/// Starts the task that keeps the `mediaJobs` section pushed on [`MEDIA_JOBS_FEED_ID`] and on each
/// job's `media:<jobId>` feed. `publisher` is the core's one `StatePublisher`: it routes each job's
/// key to its per-job scoped feed while `all_jobs` mirrors every key onto `media:jobs`.
pub fn spawn_media_section(jobs: &Arc<MediaJobs>, publisher: Arc<dyn StatePublisher>, scoped: ScopedSections, cancel: CancellationToken) {
    let mut events = jobs.subscribe();
    let all_jobs = scoped.open_section(FeedId::from(MEDIA_JOBS_FEED_ID), SectionName::MediaJobs);
    let mut held = Held::new();
    let mut open = Open::new();
    let mut initial = Latest::new();
    for snapshot in jobs.list() {
        fold(&mut initial, JobEvent::Changed(snapshot));
    }
    push(initial, &mut held, &mut open, &scoped, &*publisher, &all_jobs);
    let jobs = jobs.clone();
    mixdog_rt::spawn("media-jobs-section", TaskClass::Work, async move {
        loop {
            let first = tokio::select! {
                () = cancel.cancelled() => return,
                first = events.recv() => first,
            };
            let latest = match wake(&mut events, first) {
                Wake::Events(latest) => latest,
                Wake::Lagged => rebuild(&mut events, &jobs, &held),
                Wake::Closed => return,
            };
            push(latest, &mut held, &mut open, &scoped, &*publisher, &all_jobs);
        }
    });
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use async_trait::async_trait;
    use bytes::Bytes;
    use mixdog_core_api::feed::FeedSource;
    use mixdog_core_api::feed::Window;
    use mixdog_core_api::feed::subscribe;
    use mixdog_core_api::ids::ConnectionId;
    use mixdog_core_api::ids::FeedEpoch;
    use mixdog_core_api::ids::SubscriptionId;
    use mixdog_core_api::mock::EchoView;
    use mixdog_core_api::mock::MockConnection;
    use mixdog_core_api::mock::MockFeed;
    use mixdog_core_api::mock::MockLimits;
    use mixdog_core_api::mock::MockScopedFeeds;
    use mixdog_core_api::sink::ConnectionSink;
    use mixdog_core_base::state::StateRuntime;
    use serde_json::json;

    use super::*;
    use crate::media::jobs::{GeneratedMedia, GenerationRequest, MediaFailure, MediaGenerator, ResolvedMedia};
    use crate::media::store::MediaStore;

    /// Holds every run until `release` is cancelled; a run that starts waiting after that finishes at once.
    struct HeldGenerator {
        release: CancellationToken,
    }

    #[async_trait]
    impl MediaGenerator for HeldGenerator {
        async fn resolve(&self, lane: &str, kind: &str, model: &str) -> Result<ResolvedMedia, MediaFailure> {
            Ok(ResolvedMedia {
                kind: kind.to_owned(),
                lane: lane.to_owned(),
                model: model.to_owned(),
                max_references: 0,
                request_model: None,
                controls: json!({}),
            })
        }

        async fn generate(&self, request: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
            (request.progress)(35.0);
            tokio::select! {
                () = request.cancel.cancelled() => Err(MediaFailure::new("canceled", "MEDIA_CANCELED")),
                () = self.release.cancelled() => Ok(GeneratedMedia::single(vec![1, 2, 3], "image/png", None, None, None)),
            }
        }

        async fn lanes(&self) -> Value {
            json!([])
        }
    }

    fn drain_frames(conn: &MockConnection) -> Vec<Value> {
        conn.drain_text().into_iter().filter_map(|text| text.split_once(':').and_then(|(_, frame)| serde_json::from_str(frame).ok())).collect()
    }

    #[tokio::test]
    async fn media_jobs_feed_delivers_existing_and_new_jobs_to_any_subscriber() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io));
        let release = CancellationToken::new();
        let jobs = MediaJobs::new(store, Arc::new(HeldGenerator { release: release.clone() }), Some(4));

        // Start a job before the section task starts to confirm startup seeding.
        let first = jobs.start(&json!({ "lane": "test", "kind": "image", "model": "m", "prompt": "first" })).await.unwrap();
        let first_id = first["id"].as_str().unwrap().to_owned();

        let limits = MockLimits::default();
        let app_feed = Arc::new(MockFeed::new(FeedId::from("app"), FeedEpoch::from("e"), Arc::new(EchoView), limits));
        let state = StateRuntime::new(app_feed);
        let feeds = Arc::new(MockScopedFeeds::new(limits));
        let cancel = CancellationToken::new();
        spawn_media_section(&jobs, state.publisher.clone(), state.scoped_sections(feeds.clone()), cancel.clone());

        let feed = feeds.find(&FeedId::from(MEDIA_JOBS_FEED_ID)).expect("media:jobs feed is open at startup");
        let source: Arc<dyn FeedSource> = feed;
        let conn = MockConnection::new(ConnectionId(1), limits);
        let attached = subscribe(&source, SubscriptionId::from("sub"), Window::Fixed, None, &conn).unwrap();
        conn.send_control_release(Bytes::from_static(b"{}"), attached.release).unwrap();

        let frames = drain_frames(&conn);
        let snapshot = frames.iter().find(|f| f["method"] == "feed/snapshot").expect("initial feed/snapshot");
        assert_eq!(snapshot["params"]["feedId"], MEDIA_JOBS_FEED_ID);
        let sections = snapshot["params"]["state"]["sections"].as_array().unwrap();
        assert!(sections.iter().any(|entry| entry["section"] == "mediaJobs" && entry["key"] == first_id));

        // A job started after subscribing arrives live on the same media:jobs feed.
        let second = jobs.start(&json!({ "lane": "test", "kind": "image", "model": "m", "prompt": "second" })).await.unwrap();
        let second_id = second["id"].as_str().unwrap().to_owned();
        let mut saw_second = false;
        for _ in 0..40 {
            if drain_frames(&conn).iter().any(|f| f["method"] == "media/job/updated" && f["params"]["key"] == second_id) {
                saw_second = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(saw_second, "new job arrives live on media:jobs");

        // Legacy per-job `media:<jobId>` feeds remain open alongside `media:jobs` for older renderers.
        let per_job_feed = feeds.find(&FeedId::from(format!("media:{second_id}"))).expect("per-job media:<jobId> feed stays open for backward compatibility");
        let per_job_source: Arc<dyn FeedSource> = per_job_feed;
        let per_job_conn = MockConnection::new(ConnectionId(2), limits);
        let per_job_attached = subscribe(&per_job_source, SubscriptionId::from("sub-job"), Window::Fixed, None, &per_job_conn).unwrap();
        per_job_conn.send_control_release(Bytes::from_static(b"{}"), per_job_attached.release).unwrap();
        let per_job_frames = drain_frames(&per_job_conn);
        let per_job_snapshot = per_job_frames.iter().find(|f| f["method"] == "feed/snapshot").expect("per-job feed/snapshot");
        assert_eq!(per_job_snapshot["params"]["feedId"], format!("media:{second_id}"));
        let per_job_sections = per_job_snapshot["params"]["state"]["sections"].as_array().unwrap();
        assert_eq!(per_job_sections.len(), 1);
        assert_eq!(per_job_sections[0]["key"], second_id);

        // Completing the job delivers `done` on both `media:jobs` and `media:<jobId>`.
        release.cancel();
        let (mut all_done, mut per_job_done) = (false, false);
        for _ in 0..40 {
            if drain_frames(&conn)
                .iter()
                .any(|f| f["method"] == "media/job/updated" && f["params"]["key"] == second_id && f["params"]["value"]["status"] == "done")
            {
                all_done = true;
            }
            if drain_frames(&per_job_conn)
                .iter()
                .any(|f| f["method"] == "media/job/updated" && f["params"]["key"] == second_id && f["params"]["value"]["status"] == "done")
            {
                per_job_done = true;
            }
            if all_done && per_job_done {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(all_done && per_job_done, "completion must reach both media:jobs ({all_done}) and media:<jobId> ({per_job_done})");

        cancel.cancel();
    }

    #[test]
    fn oversized_job_snapshot_publishes_inline_instead_of_a_discarded_stub() {
        let huge = json!({
            "id": "job-big",
            "status": "done",
            "kind": "image",
            "lane": "dreamina",
            "model": "seedream_4.5",
            "prompt": "p".repeat(120_000),
            "revisedPrompt": "r".repeat(200_000),
            "options": { "blob": "o".repeat(100_000) },
            "progress": 100,
            "assetId": "asset-1",
            "assetIds": ["asset-1", "asset-2"],
            "error": null,
            "errorCode": null,
            "startedAt": 1000,
            "endedAt": 2000,
        });
        assert!(serde_json::to_vec(&huge).unwrap().len() > INLINE_MAX);
        let change = publishable_change(&huge);
        let SectionChange::Set(bytes) = change else {
            panic!("oversized job snapshot must not degrade into a stub: {change:?}");
        };
        assert!(bytes.len() <= INLINE_MAX, "inline snapshot must fit INLINE_MAX (got {})", bytes.len());
        let parsed: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed["id"], "job-big");
        assert_eq!(parsed["status"], "done");
        assert_eq!(parsed["assetId"], "asset-1");
        assert_eq!(parsed["assetIds"], json!(["asset-1", "asset-2"]));
    }
}
