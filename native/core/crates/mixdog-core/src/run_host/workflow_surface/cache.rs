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

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test setup writes temporary harness.json")]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn harness_cache_reads_only_via_lane_and_rejects_stale_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().to_path_buf();
        let lane = mixdog_rt::testing::tokens().interactive_io;
        let cache = Arc::new(HarnessMetaCache::new(lane, data.clone()));

        std::fs::write(data.join("harness.json"), r#"{"disabledTools":["grep"]}"#).unwrap();
        // `get()` never touches the filesystem before an async refresh.
        assert!(cache.get().disabled_tools.is_empty());

        // `refresh()` runs strictly on the interactive-io lane.
        {
            let _refused = mixdog_rt::testing::refuse_jobs_on_this_thread();
            assert!(cache.refresh().await.is_err());
            assert!(cache.get().disabled_tools.is_empty());
        }

        let refreshed = cache.refresh().await.unwrap();
        assert_eq!(refreshed.disabled_tools, ["grep"]);
        assert_eq!(cache.get().disabled_tools, ["grep"]);

        // Removing/editing `harness.json` without refreshing leaves the cached snapshot unchanged.
        std::fs::remove_file(data.join("harness.json")).unwrap();
        assert_eq!(cache.get().disabled_tools, ["grep"]);

        // An older overlapping refresh ticket cannot overwrite a newer commit.
        let older = cache.begin_refresh();
        let newer = cache.begin_refresh();
        cache.store(newer, HarnessMeta { disabled_tools: vec!["shell".into()], ..Default::default() });
        cache.store(older, HarnessMeta { disabled_tools: vec!["stale".into()], ..Default::default() });
        assert_eq!(cache.get().disabled_tools, ["shell"]);

        // `SettingGates` backed by `HarnessMetaCache` mirrors the cached snapshot with zero I/O.
        struct CachedGates(Arc<HarnessMetaCache>);
        impl crate::run_host::mcp_seams::SettingGates for CachedGates {
            fn setting_denied(&self) -> Vec<String> {
                Vec::new()
            }
            fn harness_disabled(&self, class: mixdog_tools::policy::surface::SessionClass) -> Vec<String> {
                self.0.get().disabled_tools_for(class).to_vec()
            }
        }
        let gates: Arc<dyn crate::run_host::mcp_seams::SettingGates> = Arc::new(CachedGates(cache.clone()));
        let lead = mixdog_tools::policy::surface::SessionClass::Lead;
        assert_eq!(gates.harness_disabled(lead), ["shell"]);
        let surface = mixdog_tools::policy::SessionSurface {
            live_harness_disabled: Some(gates.harness_disabled(lead)),
            ..mixdog_tools::policy::SessionSurface::default()
        };
        assert!(surface.refusal("shell", None).is_some());
        assert!(surface.refusal("read", None).is_none());
    }
}
