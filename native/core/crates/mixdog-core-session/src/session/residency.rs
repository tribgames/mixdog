//! Directory-scoped RAII session residency counters and O(1) published buffer size snapshot.

use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use mixdog_protocol::ThreadItem;

use super::control::ControlCell;
use super::reads::StoredUnit;
use super::state::Queued;
use super::transcript::LiveRow;

/// Point-in-time residency counts and O(1) shallow published-buffer byte estimate across one `SessionDirectory`.
///
/// `published_buffer_bytes` sums only the contiguous backing buffers directly readable in O(1) on each loaded
/// `ControlCell` without traversing contents (`view.items`, `view.tail.units`, `queue`, and `turn_messages`).
/// It excludes pointed-to element/string/JSON heap payloads, actor-private state, feed rings, SQLite caches,
/// and OS private/RSS memory reclamation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SessionResidencySnapshot {
    pub loaded_sessions: u64,
    pub live_actors: u64,
    pub teardown_sessions: u64,
    pub live_cells: u64,
    pub published_buffer_bytes: u64,
}

#[derive(Default)]
pub(crate) struct ResidencyCounters {
    live_actors: AtomicU64,
    teardown_sessions: AtomicU64,
    live_cells: AtomicU64,
}

impl ResidencyCounters {
    pub(crate) fn counts(&self) -> (u64, u64, u64) {
        (self.live_actors.load(Ordering::Acquire), self.teardown_sessions.load(Ordering::Acquire), self.live_cells.load(Ordering::Acquire))
    }

    pub(crate) fn track_actor(self: &Arc<Self>) -> ActorLifetimeGuard {
        self.live_actors.fetch_add(1, Ordering::AcqRel);
        ActorLifetimeGuard { counters: Arc::clone(self) }
    }

    pub(crate) fn track_cell(self: &Arc<Self>) -> CellLifetimeGuard {
        self.live_cells.fetch_add(1, Ordering::AcqRel);
        CellLifetimeGuard { counters: Arc::clone(self) }
    }

    pub(crate) fn track_teardown(self: &Arc<Self>) -> TeardownGuard {
        self.teardown_sessions.fetch_add(1, Ordering::AcqRel);
        TeardownGuard { counters: Arc::clone(self) }
    }
}

fn dec_saturating(counter: &AtomicU64) {
    let _ = counter.try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1));
}

/// Decrements `live_actors` when `SessionActor` finishes dropping its own state.
pub(crate) struct ActorLifetimeGuard {
    counters: Arc<ResidencyCounters>,
}

impl Drop for ActorLifetimeGuard {
    fn drop(&mut self) {
        dec_saturating(&self.counters.live_actors);
    }
}

/// Decrements `live_cells` when the final `Arc<ControlCell>` drops.
pub(crate) struct CellLifetimeGuard {
    counters: Arc<ResidencyCounters>,
}

impl Drop for CellLifetimeGuard {
    fn drop(&mut self) {
        dec_saturating(&self.counters.live_cells);
    }
}

/// Decrements `teardown_sessions` when post-unload teardown finishes or unwinds.
pub(crate) struct TeardownGuard {
    counters: Arc<ResidencyCounters>,
}

impl Drop for TeardownGuard {
    fn drop(&mut self) {
        dec_saturating(&self.counters.teardown_sessions);
    }
}

/// O(1) shallow byte estimate of contiguous published buffers on `cell` (`view.items`, `view.tail.units`,
/// `queue`, `turn_messages`), using only their already available lengths/capacities with zero content traversal.
pub(crate) fn published_buffer_bytes(cell: &ControlCell) -> u64 {
    let view = cell.view.load();
    let view_items = view.items.len().saturating_mul(std::mem::size_of::<Arc<ThreadItem>>());
    let tail_units = view.tail.units.len().saturating_mul(std::mem::size_of::<Arc<StoredUnit>>());
    let queue = cell.queue.load().capacity().saturating_mul(std::mem::size_of::<Queued>());
    let turn_messages = cell.turn_messages.borrow().capacity().saturating_mul(std::mem::size_of::<LiveRow>());
    let total = view_items.saturating_add(tail_units).saturating_add(queue).saturating_add(turn_messages);
    u64::try_from(total).unwrap_or(u64::MAX)
}
