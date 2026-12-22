//! Section publication (DS §2.1–2.2, SPEC R14). One publisher for every domain; no domain owns
//! an event bus or a publication timer.

use bytes::Bytes;
use mixdog_protocol::SectionName;
use mixdog_protocol::SectionPatch;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SectionChange {
    /// The encoded JSON value (≤ `INLINE_MAX`).
    Set(Bytes),
    /// The value exceeds `INLINE_MAX`; clients page it with the section's list method.
    Stub {
        count: u64,
    },
    Removed,
}

/// Told when the session catalog is published to clients (a `thread/list` page, a `thread/summary/updated` row): Node's
/// `onSessions` to the download service (`remote-relay.ts:450`, `retainSessions`). A session counts as seen once it was in one.
pub trait CatalogObserver: Send + Sync {
    fn published(&self, session_ids: &[&str]);
}

pub trait StatePublisher: Send + Sync {
    /// Bumps the `(section, key)` revision and appends the section's notification to the feed
    /// named by `section.feed()` (the app feed, or the thread/scoped feed of `key`). Called by
    /// the owning actor after the state is durable; never waits.
    fn publish(&self, section: SectionName, key: Option<String>, change: SectionChange);

    /// [`Self::publish`] of the whole inline `value` of a list, with the same change as rows for the subscribers that fold them.
    /// The rows are told only while the section still holds `rows.from`. A publisher that tells no rows publishes the value.
    fn publish_rows(&self, section: SectionName, key: Option<String>, value: Bytes, rows: RowsChange) {
        let _ = rows;
        self.publish(section, key, SectionChange::Set(value));
    }
}

/// A list section's change as its rows.
#[derive(Clone, Debug, PartialEq)]
pub struct RowsChange {
    /// The encoded value the patch was made of.
    pub from: Bytes,
    /// Its `base` is set by the section's state, which numbers the values.
    pub patch: SectionPatch,
}
