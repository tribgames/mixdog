//! The one `StatePublisher` and section registry (DS §2, SPEC R14).
//!
//! [`SectionFeedState`] owns the sections of one feed: per `(section, key)` a strictly increasing
//! revision and the latest value. A publication appends one notification frame to the feed and
//! swaps the feed's read model in the same call; the read model is the attach snapshot
//! (`app/snapshot`: the current value of every section). There is no timer and no debounce:
//! the owner calls `publish` after its state is durable.
//!
//! [`StateHub`] is the `StatePublisher` every domain receives. App sections go to the app feed;
//! sections of scoped feeds (thread, `git:<root>`, `lsp:<root>`, …) go to the publisher their
//! owner registered through [`ScopedRoutes`].

mod routes;
mod scoped;

pub use routes::RouteGuard;
pub use routes::ScopedRouteTable;
pub use routes::StateRuntime;
pub use scoped::ScopedSection;
pub use scoped::ScopedSections;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;

use bytes::Bytes;
use mixdog_core_api::feed::Feed;
use mixdog_core_api::feed::FeedFrame;
use mixdog_core_api::feed::FeedPosition;
use mixdog_core_api::feed::FeedView;
use mixdog_core_api::feed::Window;
use mixdog_core_api::ids::FeedEpoch;
use mixdog_core_api::ids::FeedId;
use mixdog_core_api::state::RowsChange;
use mixdog_core_api::state::SectionChange;
use mixdog_core_api::state::StatePublisher;
use mixdog_protocol::INLINE_MAX;
use mixdog_protocol::SectionFeed;
use mixdog_protocol::SectionName;
use mixdog_protocol::SectionPatch;
use mixdog_protocol::SectionUpdate;
use mixdog_rt::CpuInteractive;
use mixdog_rt::InLane;
use serde::Serialize;
use serde_json::Value;

/// A section value as published: inline when its encoding fits `INLINE_MAX`, else a stub the
/// client pages with the section's list method (`count` = items of the array or object).
pub fn change_of<T: Serialize>(value: &T) -> SectionChange {
    let encoded = serde_json::to_vec(value).expect("section values serialize");
    if encoded.len() <= INLINE_MAX {
        return SectionChange::Set(Bytes::from(encoded));
    }
    let count = match serde_json::to_value(value).expect("section values serialize") {
        Value::Array(items) => items.len(),
        Value::Object(fields) => fields.len(),
        _ => 1,
    };
    SectionChange::Stub { count: count as u64 }
}

type SectionKey = (SectionName, Option<String>);

/// Ceiling for a scoped feed's attach snapshot (matches the daemon's 3 MiB snapshot reservation).
const MAX_SCOPED_SNAPSHOT_BYTES: usize = 3 << 20;

#[derive(Clone)]
struct Entry {
    revision: u64,
    change: SectionChange,
    /// The feed position of its last update: a budgeted snapshot keeps the most recently updated.
    seq: u64,
    /// A finished job in the section-wide `media:jobs` feed: a budgeted snapshot keeps every job still
    /// running or queued before these.
    settled: bool,
}

fn is_terminal_media_job(change: &SectionChange) -> bool {
    let SectionChange::Set(bytes) = change else {
        return false;
    };
    serde_json::from_slice::<Value>(bytes).ok().and_then(|v| v.get("status")?.as_str().map(|s| matches!(s, "done" | "failed" | "canceled"))).unwrap_or(false)
}

type Entries = HashMap<SectionKey, Entry>;

pub struct SectionFeedState {
    feed: Arc<dyn Feed>,
    stamp: Stamp,
    /// A scoped feed's snapshot is the `feed/snapshot` of its sections, not the app's `app/snapshot`.
    scoped: bool,
    inner: Mutex<Inner>,
}

const MAX_REMOVED_REVISIONS: usize = 256;

struct Inner {
    seq: u64,
    entries: Arc<Entries>,
    removed: HashMap<SectionKey, u64>,
    removed_floor: u64,
}

/// `"feed":{"id","epoch"` of every frame; the `seq` is appended per frame.
#[derive(Clone)]
struct Stamp {
    prefix: String,
}

impl Stamp {
    fn new(id: &FeedId, epoch: &FeedEpoch) -> Self {
        Self { prefix: format!(r#""feed":{{"id":{},"epoch":{},"seq":"#, id.to_json_string(), epoch.to_json_string()) }
    }

    fn close(&self, out: &mut Vec<u8>, seq: u64) {
        out.extend_from_slice(self.prefix.as_bytes());
        out.extend_from_slice(seq.to_string().as_bytes());
        out.extend_from_slice(b"}}");
    }
}

/// `{"section","key","revision", value|stub|removed}`, the `params` of a section notification
/// and an element of the snapshot.
fn update_json(out: &mut Vec<u8>, section: SectionName, key: &Option<String>, entry: &Entry) {
    out.extend_from_slice(br#"{"section":"#);
    out.extend_from_slice(section.wire().to_json_string().as_bytes());
    out.extend_from_slice(br#","key":"#);
    out.extend_from_slice(key.to_json_string().as_bytes());
    out.extend_from_slice(format!(r#","revision":{}"#, entry.revision).as_bytes());
    match &entry.change {
        SectionChange::Set(value) => {
            out.extend_from_slice(br#","value":"#);
            out.extend_from_slice(value);
        }
        SectionChange::Stub { count } => {
            out.extend_from_slice(format!(r#","stub":{{"count":{count},"stub":true}}"#).as_bytes());
        }
        SectionChange::Removed => out.extend_from_slice(br#","removed":true"#),
    }
    out.push(b'}');
}

trait ToJsonString {
    fn to_json_string(&self) -> String;
}

impl<T: Serialize + ?Sized> ToJsonString for T {
    fn to_json_string(&self) -> String {
        serde_json::to_string(self).expect("plain values serialize")
    }
}

impl SectionFeedState {
    /// Sections of `feed`, whose only producer this is. Starts empty at the feed's position.
    pub fn new(feed: Arc<dyn Feed>) -> Self {
        Self::on(feed, false)
    }

    /// Sections of a scoped feed (`media:<jobId>`, …), created with [`scoped_empty_view`].
    pub fn scoped(feed: Arc<dyn Feed>) -> Self {
        Self::on(feed, true)
    }

    fn on(feed: Arc<dyn Feed>, scoped: bool) -> Self {
        let at = feed.position();
        let stamp = Stamp::new(&feed.feed_id(), &at.epoch);
        Self { feed, stamp, scoped, inner: Mutex::new(Inner { seq: at.seq, entries: Arc::new(Entries::new()), removed: HashMap::new(), removed_floor: 0 }) }
    }

    /// The latest `(revision, change)` of a section, `None` when it was never set or was removed.
    pub fn current(&self, section: SectionName, key: Option<&str>) -> Option<(u64, SectionChange)> {
        let inner = lock(&self.inner);
        let entry = inner.entries.get(&(section, key.map(str::to_owned)))?;
        Some((entry.revision, entry.change.clone()))
    }

    #[cfg(test)]
    pub(crate) fn entry_counts(&self) -> (usize, usize) {
        let inner = lock(&self.inner);
        (inner.entries.len(), inner.removed.len())
    }
}

impl SectionFeedState {
    /// Appends a notification that is not a section (`core/drain`) to the feed as its next frame.
    /// The snapshot is unchanged: the notification is an event, not state. This state is the
    /// feed's only producer, so the frame takes the next seq here.
    pub fn notify<P: Serialize>(&self, method: &str, params: &P) {
        let mut inner = lock(&self.inner);
        let seq = inner.seq + 1;
        let mut bytes = Vec::with_capacity(160);
        bytes.extend_from_slice(br#"{"method":"#);
        bytes.extend_from_slice(method.to_json_string().as_bytes());
        bytes.extend_from_slice(br#","params":"#);
        bytes.extend_from_slice(params.to_json_string().as_bytes());
        bytes.push(b',');
        self.stamp.close(&mut bytes, seq);
        let frame = FeedFrame::new(seq, Bytes::from(bytes));
        if self.feed.publish(&[frame], None).is_ok() {
            inner.seq = seq;
        }
    }
}

impl SectionFeedState {
    /// The section notification `params` as the feed's frame `seq`.
    fn frame(&self, section: SectionName, seq: u64, params: impl FnOnce(&mut Vec<u8>)) -> Bytes {
        let mut bytes = Vec::with_capacity(160);
        bytes.extend_from_slice(br#"{"method":"#);
        bytes.extend_from_slice(section.notification_method().to_json_string().as_bytes());
        bytes.extend_from_slice(br#","params":"#);
        params(&mut bytes);
        bytes.push(b',');
        self.stamp.close(&mut bytes, seq);
        Bytes::from(bytes)
    }

    fn put(&self, section: SectionName, key: Option<String>, change: SectionChange, rows: Option<RowsChange>) {
        let mut inner = lock(&self.inner);
        let slot = (section, key);
        let held = inner.entries.get(&slot);
        let prev = held.map(|e| e.revision).or_else(|| inner.removed.get(&slot).copied()).unwrap_or(inner.removed_floor);
        let revision = prev + 1;
        let seq = inner.seq + 1;
        let patch = rows.filter(|rows| matches!(held, Some(Entry { change: SectionChange::Set(value), .. }) if *value == rows.from)).map(|rows| {
            let patch = Some(SectionPatch { base: prev, ..rows.patch });
            let update = SectionUpdate { section, key: slot.1.clone(), revision, value: None, removed: None, stub: None, patch };
            self.frame(section, seq, |out| out.extend_from_slice(update.to_json_string().as_bytes()))
        });
        let removed = change == SectionChange::Removed;
        let settled = self.scoped && self.feed.feed_id().as_str() == "media:jobs" && section == SectionName::MediaJobs && is_terminal_media_job(&change);
        let entry = Entry { revision, change, seq, settled };
        let bytes = self.frame(section, seq, |out| update_json(out, section, &slot.1, &entry));
        let mut entries = (*inner.entries).clone();
        if removed {
            entries.remove(&slot);
        } else {
            entries.insert(slot.clone(), entry);
        }
        let entries = Arc::new(entries);
        let view: Arc<dyn FeedView> = if self.scoped {
            let budget = self.feed.frame_budget().min(MAX_SCOPED_SNAPSHOT_BYTES);
            Arc::new(ScopedSectionsView { id: self.feed.feed_id(), entries: entries.clone(), budget })
        } else {
            Arc::new(SectionsView { stamp: self.stamp.clone(), entries: entries.clone() })
        };
        let frame = FeedFrame::patched(seq, bytes, patch);
        // This state is the feed's only producer, so the seq cannot gap.
        if self.feed.publish(&[frame], Some(view)).is_ok() {
            inner.seq = seq;
            inner.entries = entries;
            if removed {
                if inner.removed.len() >= MAX_REMOVED_REVISIONS && !inner.removed.contains_key(&slot) {
                    let floor = inner.removed_floor;
                    inner.removed_floor = inner.removed.drain().fold(floor, |acc, (_, r)| acc.max(r));
                }
                inner.removed.insert(slot, revision);
            } else {
                inner.removed.remove(&slot);
            }
        }
    }
}

impl StatePublisher for SectionFeedState {
    fn publish(&self, section: SectionName, key: Option<String>, change: SectionChange) {
        self.put(section, key, change, None);
    }

    fn publish_rows(&self, section: SectionName, key: Option<String>, value: Bytes, rows: RowsChange) {
        self.put(section, key, SectionChange::Set(value), Some(rows));
    }
}

/// The attach snapshot: every section's current value at the position the attach registered.
struct SectionsView {
    stamp: Stamp,
    entries: Arc<Entries>,
}

impl FeedView for SectionsView {
    fn encode_snapshot(&self, _lane: &InLane<CpuInteractive>, at: FeedPosition, _window: &Window) -> Bytes {
        let mut live: Vec<(&SectionKey, &Entry)> = self.entries.iter().collect();
        live.sort_by(|a, b| (a.0.0.wire(), &a.0.1).cmp(&(b.0.0.wire(), &b.0.1)));
        let mut out = Vec::with_capacity(256);
        out.extend_from_slice(br#"{"method":"app/snapshot","params":{"sections":["#);
        for (i, ((section, key), entry)) in live.into_iter().enumerate() {
            if i > 0 {
                out.push(b',');
            }
            update_json(&mut out, *section, key, entry);
        }
        out.extend_from_slice(b"]},");
        self.stamp.close(&mut out, at.seq);
        Bytes::from(out)
    }
}

/// The snapshot of a scoped feed: `feed/snapshot` whose state holds the feed's sections, each in
/// the shape of a section notification's params, bounded by the feed's snapshot reservation.
struct ScopedSectionsView {
    id: FeedId,
    entries: Arc<Entries>,
    budget: usize,
}

impl FeedView for ScopedSectionsView {
    fn encode_snapshot(&self, _lane: &InLane<CpuInteractive>, at: FeedPosition, _window: &Window) -> Bytes {
        let mut live: Vec<(&SectionKey, &Entry)> = self.entries.iter().collect();
        let mut prefix = Vec::with_capacity(96);
        prefix.extend_from_slice(br#"{"method":"feed/snapshot","params":{"feedId":"#);
        prefix.extend_from_slice(self.id.to_json_string().as_bytes());
        prefix.extend_from_slice(br#","state":{"sections":["#);
        let mut suffix = Vec::with_capacity(96);
        suffix.extend_from_slice(b"]}},");
        Stamp::new(&self.id, &at.epoch).close(&mut suffix, at.seq);
        // Keep what fits inside the snapshot reservation: jobs still running or queued first, then the most
        // recently updated.
        live.sort_by(|a, b| a.1.settled.cmp(&b.1.settled).then_with(|| b.1.seq.cmp(&a.1.seq)));
        let mut kept: Vec<(&SectionKey, Vec<u8>)> = Vec::with_capacity(live.len());
        let mut used = prefix.len() + suffix.len();
        let mut scratch = Vec::new();
        for (key, entry) in live {
            scratch.clear();
            update_json(&mut scratch, key.0, &key.1, entry);
            let sep = usize::from(!kept.is_empty());
            if used.saturating_add(sep).saturating_add(scratch.len()) <= self.budget {
                used += sep + scratch.len();
                kept.push((key, std::mem::take(&mut scratch)));
            }
        }
        kept.sort_by(|a, b| (a.0.0.wire(), &a.0.1).cmp(&(b.0.0.wire(), &b.0.1)));
        let mut out = Vec::with_capacity(used);
        out.extend_from_slice(&prefix);
        for (i, (_, encoded)) in kept.into_iter().enumerate() {
            if i > 0 {
                out.push(b',');
            }
            out.extend_from_slice(&encoded);
        }
        out.extend_from_slice(&suffix);
        Bytes::from(out)
    }
}

/// The initial read model of a scoped feed that carries sections: no section yet.
pub fn scoped_empty_view(id: &FeedId) -> Arc<dyn FeedView> {
    Arc::new(ScopedSectionsView { id: id.clone(), entries: Arc::new(Entries::new()), budget: MAX_SCOPED_SNAPSHOT_BYTES })
}

/// The read model of a feed that has published nothing yet: a snapshot with no sections. The
/// composition root gives it to `CoreFeed::new` before the first `SectionFeedState` publication.
pub fn empty_view(id: &FeedId, epoch: &FeedEpoch) -> Arc<dyn FeedView> {
    Arc::new(SectionsView { stamp: Stamp::new(id, epoch), entries: Arc::new(Entries::new()) })
}

/// Where the sections of scoped feeds go. The owner of a scoped feed (thread actor, `git:<root>`
/// inspector, …) answers for its own keys; no route means no subscriber exists.
pub trait ScopedRoutes: Send + Sync {
    fn route(&self, section: SectionName, key: Option<&str>) -> Option<Arc<dyn StatePublisher>>;
}

/// The `StatePublisher` of the core.
pub struct StateHub {
    app: Arc<SectionFeedState>,
    scoped: Arc<dyn ScopedRoutes>,
}

impl StateHub {
    pub fn new(app: Arc<SectionFeedState>, scoped: Arc<dyn ScopedRoutes>) -> Self {
        Self { app, scoped }
    }

    pub fn app(&self) -> &Arc<SectionFeedState> {
        &self.app
    }
}

impl StateHub {
    /// The publisher of a section's feed; `None` for a scoped one nobody follows.
    fn target(&self, section: SectionName, key: Option<&str>) -> Option<Arc<dyn StatePublisher>> {
        match section.feed() {
            SectionFeed::App => Some(self.app.clone()),
            _ => self.scoped.route(section, key),
        }
    }
}

impl StatePublisher for StateHub {
    fn publish(&self, section: SectionName, key: Option<String>, change: SectionChange) {
        if let Some(target) = self.target(section, key.as_deref()) {
            target.publish(section, key, change);
        }
    }

    fn publish_rows(&self, section: SectionName, key: Option<String>, value: Bytes, rows: RowsChange) {
        if let Some(target) = self.target(section, key.as_deref()) {
            target.publish_rows(section, key, value, rows);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test setup")]
mod tests;
