//! In-memory cache of `data_dir/harness.json`, refreshed exclusively on an [`InteractiveIo`] lane
//! so synchronous dispatch and tool-set queries perform zero filesystem I/O.

use std::path::PathBuf;
use std::sync::PoisonError;
use std::sync::RwLock;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use mixdog_core_base::support::on_lane;
use mixdog_core_config::config::harness::HarnessMeta;
use mixdog_core_config::config::harness::read_harness_meta;
use mixdog_rt::CancellationToken;
use mixdog_rt::InteractiveIo;

#[derive(Default)]
struct Snapshot {
    seq: u64,
    meta: HarnessMeta,
}

/// Process-local cache for `data_dir/harness.json` with monotonic sequence guards so an older
/// overlapping lane read cannot overwrite a newer refresh.
pub struct HarnessMetaCache {
    lane: InteractiveIo,
    data_dir: PathBuf,
    next_seq: AtomicU64,
    snapshot: RwLock<Snapshot>,
}

impl HarnessMetaCache {
    pub fn new(lane: InteractiveIo, data_dir: PathBuf) -> Self {
        Self { lane, data_dir, next_seq: AtomicU64::new(0), snapshot: RwLock::new(Snapshot::default()) }
    }

    /// Returns the most recently cached [`HarnessMeta`] without touching the filesystem.
    pub fn get(&self) -> HarnessMeta {
        self.snapshot.read().unwrap_or_else(PoisonError::into_inner).meta.clone()
    }

    /// Reserves a monotonic ticket before submitting a lane job that reads `harness.json`.
    pub fn begin_refresh(&self) -> u64 {
        self.next_seq.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Stores `meta` unless a refresh with a newer ticket has already committed.
    pub fn store(&self, seq: u64, meta: HarnessMeta) {
        let mut guard = self.snapshot.write().unwrap_or_else(PoisonError::into_inner);
        if seq >= guard.seq {
            guard.seq = seq;
            guard.meta = meta;
        }
    }

    /// Reads `data_dir/harness.json` on the [`InteractiveIo`] lane and commits the snapshot.
    pub async fn refresh(&self) -> Result<HarnessMeta, String> {
        let seq = self.begin_refresh();
        let data_dir = self.data_dir.clone();
        let meta = on_lane(self.lane, &CancellationToken::new(), move |_| read_harness_meta(&data_dir))
            .await
            .map_err(|error| format!("could not read harness.json: {error:?}"))?;
        self.store(seq, meta.clone());
        Ok(meta)
    }
}
