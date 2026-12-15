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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::eventually_on;
    use crate::session::SessionDirectory;
    use crate::session::testing::Rig;
    use crate::session::tests::caught_up;
    use crate::session::tests::echo;
    use crate::session::tests::idle;
    use crate::session::tests::start_thread;
    use crate::session::tests::turn;

    #[tokio::test(start_paused = true)]
    async fn unload_separates_loaded_actor_teardown_and_pinned_cell_lifetimes() {
        let rig = Rig::new();
        rig.set_script(echo());
        let directory = SessionDirectory::new(rig.deps());
        assert_eq!(directory.residency_snapshot(), SessionResidencySnapshot::default());

        let handle = start_thread(&directory).await;
        let id = handle.id.clone();
        let before_turn = directory.residency_snapshot();
        assert_eq!((before_turn.loaded_sessions, before_turn.live_actors, before_turn.teardown_sessions, before_turn.live_cells), (1, 1, 0, 1));

        turn(&handle, "hello", "op-1").await;
        eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;
        caught_up(&handle).await;

        let after_turn = directory.residency_snapshot();
        assert_eq!(directory.loaded_count(), 1);
        assert!(
            after_turn.published_buffer_bytes > before_turn.published_buffer_bytes,
            "published view/tail buffers grow after a turn: {before_turn:?} -> {after_turn:?}"
        );

        *rig.closes.delay.lock().unwrap() = Duration::from_millis(250);
        directory.release(&id).await;
        eventually_on!(&[&handle.cell.stepped], || (directory.residency_snapshot().live_actors == 0).then_some(())).await;

        let mid = directory.residency_snapshot();
        assert_eq!(directory.loaded_count(), 0);
        assert_eq!(mid.loaded_sessions, 0, "slot vacated on logical unload");
        assert_eq!(mid.live_actors, 0, "actor already dropped");
        assert_eq!(mid.teardown_sessions, 1, "post-unload teardown still in progress");
        assert_eq!(mid.live_cells, 1, "external handle still pins ControlCell");
        assert_eq!(mid.published_buffer_bytes, 0, "no loaded sessions remain");

        directory.unload_settled(&id).await;
        let settled = directory.residency_snapshot();
        assert_eq!((settled.loaded_sessions, settled.live_actors, settled.teardown_sessions, settled.live_cells), (0, 0, 0, 1));

        drop(handle);
        assert_eq!(directory.residency_snapshot(), SessionResidencySnapshot::default());
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_returns_residency_counts_and_buffer_bytes_to_zero() {
        let rig = Rig::new();
        rig.set_script(echo());
        let directory = SessionDirectory::new(rig.deps());
        let handle = start_thread(&directory).await;
        turn(&handle, "hello", "op-1").await;
        eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;
        caught_up(&handle).await;
        drop(handle);

        directory.shutdown().await;
        assert_eq!(directory.residency_snapshot(), SessionResidencySnapshot::default());
    }

    #[tokio::test]
    async fn residency_snapshot_does_not_pin_cells_across_shard_boundaries() {
        let rig = Rig::new();
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        let handle = start_thread(&directory).await;
        let id = handle.id.clone();
        let target_shard = directory.shard_index_for(&id);
        drop(handle);

        let (passed_tx, passed_rx) = tokio::sync::oneshot::channel();
        let (resume_tx, resume_rx) = std::sync::mpsc::channel::<()>();
        let mut passed_tx = Some(passed_tx);
        let reader = Arc::clone(&directory);
        let snapshot_thread = std::thread::spawn(move || {
            reader.residency_snapshot_after_shard(move |shard| {
                if shard == target_shard {
                    if let Some(tx) = passed_tx.take() {
                        let _ = tx.send(());
                    }
                    resume_rx.recv().expect("resume residency snapshot");
                }
            })
        });

        passed_rx.await.expect("snapshot inspected target shard");
        directory.release(&id).await;
        directory.unload_settled(&id).await;

        assert_eq!(directory.residency_counts(), (0, 0, 0), "unloaded cell must drop immediately even while residency_snapshot is paused after its shard");

        resume_tx.send(()).expect("signal snapshot resume");
        let snapshot = snapshot_thread.join().expect("snapshot thread finished");
        assert_eq!(snapshot.loaded_sessions, 1, "thread was loaded when its shard was inspected");
        assert_eq!(
            (snapshot.live_actors, snapshot.teardown_sessions, snapshot.live_cells),
            (0, 0, 0),
            "snapshot must not pin and count already-unloaded cells when reading final residency counts"
        );
    }
}
