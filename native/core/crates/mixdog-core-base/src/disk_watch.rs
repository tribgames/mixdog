//! The room on the drives Mixdog writes to: the data directory's and those of the projects in use. A drive that runs low is
//! first cleaned without a word ([`Reclaim`]); one still low then is told once ([`DiskNotices`]) until its room is back.
//! Nothing here deletes anything: what may go is each reclaimer's to know.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_fsio::space::Space;
use mixdog_fsio::space::Volume;
use mixdog_fsio::space::volume_of;
use mixdog_fsio::space::volume_space;
use mixdog_rt::CancellationToken;
use mixdog_rt::InLane;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
use mixdog_store::reserve::Reserve;

use crate::maintenance::Clock;

/// The wait between two checks while every drive has plenty.
pub const CHECK_EVERY: Duration = Duration::from_secs(5 * 60);
/// The wait while a drive is low, or within twice the room it is low at.
pub const CHECK_EVERY_NEAR: Duration = Duration::from_secs(60);
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const HOUR_MS: i64 = 60 * 60 * 1000;

/// Something that can free room by itself: called one after another when a drive they help is low, none while the last calls
/// freed nothing and nothing was done since ([`DiskWatch::may_reclaim`]).
#[async_trait]
pub trait Reclaim: Send + Sync {
    /// Frees what nobody needs, with nothing asked and nothing told; the bytes it freed.
    async fn reclaim_for_space(&self, cancel: &CancellationToken) -> u64;

    /// Whether what it frees is on `drive`: the data directory's, unless it says otherwise.
    fn helps(&self, drive: &Drive) -> bool {
        drive.data
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drive {
    pub volume: Volume,
    pub space: Space,
    /// It holds the data directory.
    pub data: bool,
}

/// The drives to watch, each volume once. One that cannot be read is left out: it counts as fine.
#[async_trait]
pub trait DriveProbe: Send + Sync {
    async fn drives(&self) -> Vec<Drive>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LowDrive {
    /// The volume's id, the same whichever path led to it.
    pub volume: String,
    /// `C:`, `/`, `/mnt/data`.
    pub drive: String,
    pub free: u64,
}

pub trait DiskNotices: Send + Sync {
    fn low(&self, drive: &LowDrive);
    /// The notice of `volume` goes: it has room again, or the user put it away.
    fn withdrawn(&self, volume: &str);
}

/// The drives of the data directory and of `folders` as they are now.
pub struct DrivesInUse {
    pub data_dir: PathBuf,
    pub folders: Arc<dyn Fn() -> Vec<PathBuf> + Send + Sync>,
    pub lane: MaintenanceIo,
}

#[async_trait]
impl DriveProbe for DrivesInUse {
    async fn drives(&self) -> Vec<Drive> {
        let mut paths = vec![self.data_dir.clone()];
        paths.extend((self.folders)());
        let job = self.lane.submit(&CancellationToken::new(), move |lane| {
            let mut drives: Vec<Drive> = Vec::new();
            for (at, path) in paths.into_iter().enumerate() {
                let Some(volume) = volume_of(lane, &path) else { continue };
                if drives.iter().all(|drive| drive.volume.id != volume.id)
                    && let Some(space) = volume_space(lane, &path)
                {
                    drives.push(Drive { volume, space, data: at == 0 });
                }
            }
            drives
        });
        match job {
            Ok(job) => job.await.unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }
}

pub struct DiskWatchDeps {
    pub probe: Arc<dyn DriveProbe>,
    pub reclaimers: Vec<Arc<dyn Reclaim>>,
    pub notices: Arc<dyn DiskNotices>,
    /// The last notice the user put away, on whichever device.
    pub dismissed: Arc<dyn Fn() -> Option<Dismissal> + Send + Sync>,
    /// A number that is another one once some session worked.
    pub worked: Arc<dyn Fn() -> u64 + Send + Sync>,
    pub now: Clock,
    /// The log's reserve, given to the clean-up of a full drive and made again by the check that finds ample room for it.
    pub reserve: Option<(Arc<Reserve>, MaintenanceIo)>,
}

/// A notice put away: `volume`'s, or of an earlier version's client every one there was, at `at` (epoch ms).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dismissal {
    pub volume: Option<String>,
    pub at: i64,
}

/// The reclaimers of a drive freed nothing: at which level, and when.
struct Spent {
    critical: bool,
    at: i64,
}

pub struct DiskWatch {
    deps: DiskWatchDeps,
    low: Vec<Drive>,
    /// The volumes with a notice standing.
    told: BTreeSet<String>,
    /// By volume.
    spent: BTreeMap<String, Spent>,
    /// The last [`DiskWatchDeps::worked`], and when it was first seen.
    worked: (u64, i64),
    dismissed: Option<Dismissal>,
    /// When the notice of a volume was put away.
    away: BTreeMap<String, i64>,
}

fn drive_name(root: &Path) -> String {
    let name = root.to_string_lossy();
    if cfg!(windows) { name.trim_end_matches('\\').to_owned() } else { name.into_owned() }
}

impl DiskWatch {
    pub fn new(deps: DiskWatchDeps) -> Self {
        let worked = ((deps.worked)(), (deps.now)());
        Self { deps, low: Vec::new(), told: BTreeSet::new(), spent: BTreeMap::new(), worked, dismissed: None, away: BTreeMap::new() }
    }

    /// Checks now and from then on until `cancel`. `changes` moves with the settings, the dismissal's among them: the notice
    /// follows it at once, with no drive read.
    pub async fn run(mut self, mut changes: tokio::sync::watch::Receiver<u64>, cancel: CancellationToken) {
        loop {
            let wait = self.check(&cancel).await;
            let due = mixdog_rt::time::sleep(wait);
            tokio::pin!(due);
            loop {
                tokio::select! {
                    () = cancel.cancelled() => return,
                    () = &mut due => break,
                    Ok(()) = changes.changed() => self.tell(),
                }
            }
        }
    }

    /// One check: the drives read, cleaned when low, and told when still low. The wait until the next.
    pub async fn check(&mut self, cancel: &CancellationToken) -> Duration {
        let mut drives = self.read().await;
        let worked = (self.deps.worked)();
        if worked != self.worked.0 {
            self.worked = (worked, (self.deps.now)());
        }
        for drive in self.low.clone() {
            let helpers: Vec<_> = self.deps.reclaimers.iter().filter(|reclaimer| reclaimer.helps(&drive)).cloned().collect();
            if helpers.is_empty() || !self.may_reclaim(&drive) {
                continue;
            }
            if drive.data {
                self.with_reserve(|reserve, lane| {
                    reserve.make_room(lane);
                    Ok(())
                })
                .await;
            }
            let mut freed = 0u64;
            for reclaimer in helpers {
                if cancel.is_cancelled() {
                    break;
                }
                freed = freed.saturating_add(reclaimer.reclaim_for_space(cancel).await);
            }
            if freed == 0 {
                self.spent.insert(drive.volume.id, Spent { critical: drive.space.critical(), at: (self.deps.now)() });
            } else {
                drives = self.read().await;
            }
        }
        self.tell();
        self.with_reserve(|reserve, lane| reserve.keep(lane)).await;
        let near = |drive: &Drive| drive.space.free < drive.space.low_mark().saturating_mul(2);
        if drives.iter().any(near) { CHECK_EVERY_NEAR } else { CHECK_EVERY }
    }

    async fn read(&mut self) -> Vec<Drive> {
        let drives = self.deps.probe.drives().await;
        let low_now = |id: &str, low: &[Drive]| low.iter().any(|low| low.volume.id == id);
        let low = drives.iter().filter(|drive| drive.space.low(low_now(&drive.volume.id, &self.low))).cloned().collect();
        self.low = low;
        self.spent.retain(|id, _| low_now(id, &self.low));
        drives
    }

    /// Once the reclaimers freed nothing on a drive they are not asked for it again while that stands: until it had its room
    /// back, it turned critical, or an hour passed over work they saw too fresh or not at all. An hour of rest is the
    /// least they ask of work on a low drive; what takes longer goes with their own passes.
    fn may_reclaim(&self, drive: &Drive) -> bool {
        let Some(spent) = self.spent.get(&drive.volume.id) else { return true };
        let waited = !(0..HOUR_MS).contains(&(self.deps.now)().saturating_sub(spent.at));
        (drive.space.critical() && !spent.critical) || (waited && self.worked.1.saturating_add(HOUR_MS) > spent.at)
    }

    fn tell(&mut self) {
        let dismissed = (self.deps.dismissed)();
        if dismissed != self.dismissed {
            match dismissed.as_ref().map(|away| (away.volume.clone(), away.at)) {
                Some((Some(volume), at)) => _ = self.away.insert(volume, at),
                Some((None, at)) => self.away.extend(self.low.iter().map(|drive| (drive.volume.id.clone(), at))),
                None => {}
            }
            self.dismissed = dismissed;
        }
        // Either side of now: the device that wrote it may run ahead of this one.
        let now = (self.deps.now)();
        self.away.retain(|_, at| now.abs_diff(*at) < DAY_MS as u64);
        let low: Vec<&Drive> = self.low.iter().filter(|drive| !self.away.contains_key(&drive.volume.id)).collect();
        self.told.retain(|told| {
            let stands = low.iter().any(|drive| drive.volume.id == *told);
            if !stands {
                self.deps.notices.withdrawn(told);
            }
            stands
        });
        for drive in low {
            if !self.told.insert(drive.volume.id.clone()) {
                continue;
            }
            let told = LowDrive { volume: drive.volume.id.clone(), drive: drive_name(&drive.volume.root), free: drive.space.free };
            self.deps.notices.low(&told);
        }
    }

    async fn with_reserve(&self, job: impl FnOnce(&Reserve, &InLane<MaintenanceIo>) -> std::io::Result<()> + Send + 'static) {
        let Some((reserve, lane)) = self.deps.reserve.clone() else { return };
        let Ok(job) = lane.submit(&CancellationToken::new(), move |lane| job(&reserve, lane)) else { return };
        if let Ok(Err(error)) = job.await {
            mixdog_rt::node_stderr!("[disk-watch] the disk reserve was not made: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::AtomicI64;
    use std::sync::atomic::AtomicU64;
    use std::sync::atomic::Ordering::SeqCst;

    use mixdog_fsio::space::GIB;

    use super::*;

    const TOTAL: u64 = 1000 * GIB;

    /// Drives with the free space a test gives them, `None` for one that cannot be read.
    #[derive(Default)]
    struct Disks(Mutex<Vec<(&'static str, Option<u64>)>>);

    impl Disks {
        fn set(&self, root: &'static str, free: Option<u64>) {
            let mut disks = self.0.lock().unwrap();
            disks.retain(|(of, _)| *of != root);
            disks.push((root, free));
        }
    }

    #[async_trait]
    impl DriveProbe for Disks {
        async fn drives(&self) -> Vec<Drive> {
            let disks = self.0.lock().unwrap();
            let drive = |root: &str, free| Drive {
                volume: Volume { id: root.to_owned(), root: PathBuf::from(root) },
                space: Space { free, total: TOTAL },
                data: root == "D:",
            };
            disks.iter().filter_map(|(root, free)| Some(drive(root, (*free)?))).collect()
        }
    }

    /// What was told, in order: `low D: 14` (drive, free GB) and `gone D:`.
    #[derive(Default)]
    struct Told(Mutex<Vec<String>>);

    impl Told {
        fn take(&self) -> Vec<String> {
            std::mem::take(&mut *self.0.lock().unwrap())
        }
    }

    impl DiskNotices for Told {
        fn low(&self, low: &LowDrive) {
            self.0.lock().unwrap().push(format!("low {} {}", low.drive, low.free / GIB));
        }
        fn withdrawn(&self, drive: &str) {
            self.0.lock().unwrap().push(format!("gone {drive}"));
        }
    }

    /// Frees `frees` bytes of drive `D:` at each call.
    struct Frees {
        name: &'static str,
        frees: AtomicU64,
        disks: Arc<Disks>,
        calls: Arc<Mutex<Vec<&'static str>>>,
    }

    #[async_trait]
    impl Reclaim for Frees {
        async fn reclaim_for_space(&self, _cancel: &CancellationToken) -> u64 {
            self.calls.lock().unwrap().push(self.name);
            let freed = self.frees.load(SeqCst);
            for (root, free) in self.disks.0.lock().unwrap().iter_mut() {
                if *root == "D:" {
                    *free = free.map(|free| free + freed);
                }
            }
            freed
        }
    }

    struct Fixture {
        disks: Arc<Disks>,
        told: Arc<Told>,
        now: Arc<AtomicI64>,
        dismissed: Arc<Mutex<Option<Dismissal>>>,
        worked: Arc<AtomicU64>,
        calls: Arc<Mutex<Vec<&'static str>>>,
        reclaimers: Vec<Arc<Frees>>,
        watch: DiskWatch,
    }

    fn fixture(frees: &[(&'static str, u64)]) -> Fixture {
        let (disks, told, now): (Arc<Disks>, Arc<Told>, Arc<AtomicI64>) = (Arc::default(), Arc::default(), Arc::new(AtomicI64::new(HOUR_MS)));
        let (dismissed, calls): (Arc<Mutex<Option<Dismissal>>>, Arc<Mutex<Vec<&'static str>>>) = Default::default();
        let worked: Arc<AtomicU64> = Arc::default();
        let reclaimers: Vec<Arc<Frees>> =
            frees.iter().map(|&(name, frees)| Arc::new(Frees { name, frees: frees.into(), disks: disks.clone(), calls: calls.clone() })).collect();
        let watch = DiskWatch::new(DiskWatchDeps {
            probe: disks.clone(),
            reclaimers: reclaimers.iter().map(|r| r.clone() as Arc<dyn Reclaim>).collect(),
            notices: told.clone(),
            dismissed: {
                let dismissed = dismissed.clone();
                Arc::new(move || dismissed.lock().unwrap().clone())
            },
            worked: {
                let worked = worked.clone();
                Arc::new(move || worked.load(SeqCst))
            },
            now: {
                let now = now.clone();
                Arc::new(move || now.load(SeqCst))
            },
            reserve: None,
        });
        Fixture { disks, told, now, dismissed, worked, calls, reclaimers, watch }
    }

    impl Fixture {
        async fn check(&mut self) -> Duration {
            self.watch.check(&CancellationToken::new()).await
        }
        fn called(&self) -> Vec<&'static str> {
            std::mem::take(&mut *self.calls.lock().unwrap())
        }
    }

    #[tokio::test]
    async fn a_low_drive_is_told_once_until_it_is_well_over_the_mark() {
        let mut f = fixture(&[]);
        f.disks.set("C:", Some(100 * GIB));
        f.disks.set("D:", Some(14 * GIB));
        f.check().await;
        f.disks.set("D:", Some(16 * GIB));
        f.check().await;
        assert_eq!(f.told.take(), ["low D: 14"], "16 GB is above the mark and below 1.25 times it");
        f.disks.set("D:", Some(19 * GIB));
        f.check().await;
        assert_eq!(f.told.take(), ["gone D:"]);
        f.disks.set("D:", Some(14 * GIB));
        f.check().await;
        assert_eq!(f.told.take(), ["low D: 14"], "a new episode is told again");
    }

    #[tokio::test]
    async fn a_drive_that_cannot_be_read_counts_as_fine() {
        let mut f = fixture(&[("a", 0)]);
        f.disks.set("D:", None);
        assert_eq!(f.check().await, CHECK_EVERY);
        assert!(f.told.take().is_empty() && f.called().is_empty());
        f.disks.set("D:", Some(GIB));
        f.check().await;
        f.disks.set("D:", None);
        f.check().await;
        assert_eq!(f.told.take(), ["low D: 1", "gone D:"]);
    }

    #[tokio::test]
    async fn a_drive_near_the_mark_is_checked_more_often() {
        let mut f = fixture(&[]);
        for (free, wait) in [(100, CHECK_EVERY), (29, CHECK_EVERY_NEAR), (1, CHECK_EVERY_NEAR)] {
            f.disks.set("D:", Some(free * GIB));
            assert_eq!(f.check().await, wait, "{free} GB");
        }
    }

    #[tokio::test]
    async fn a_low_drive_is_cleaned_in_order_and_told_only_when_that_was_not_enough() {
        let mut f = fixture(&[("scratch", 3 * GIB), ("worktrees", 3 * GIB), ("other", 0)]);
        f.disks.set("D:", Some(14 * GIB));
        f.check().await;
        assert_eq!(f.called(), ["scratch", "worktrees", "other"]);
        assert!(f.told.take().is_empty(), "20 GB free: nothing to tell");
        f.disks.set("D:", Some(4 * GIB));
        f.check().await;
        assert_eq!(f.told.take(), ["low D: 10"], "what is free after the cleaning");
    }

    #[tokio::test]
    async fn the_cleaners_are_not_asked_again_while_they_have_nothing_to_free() {
        let mut f = fixture(&[("a", 0)]);
        f.disks.set("D:", Some(10 * GIB));
        f.check().await;
        f.check().await;
        assert_eq!(f.called(), ["a"]);
        f.disks.set("D:", Some(2 * GIB));
        f.check().await;
        f.check().await;
        assert_eq!(f.called(), ["a"], "once more when it turns critical");
        f.now.fetch_add(48 * HOUR_MS, SeqCst);
        f.check().await;
        assert_eq!(f.called(), ["a"], "it had looked at work of that very hour");
        f.now.fetch_add(48 * HOUR_MS, SeqCst);
        f.check().await;
        assert!(f.called().is_empty(), "nothing was done since: nothing is more to take");
        f.worked.fetch_add(1, SeqCst);
        f.reclaimers[0].frees.store(GIB, SeqCst);
        f.check().await;
        f.check().await;
        assert_eq!(f.called(), ["a", "a"], "somebody worked, and again while it frees something");
        f.reclaimers[0].frees.store(0, SeqCst);
        f.check().await;
        f.disks.set("D:", Some(100 * GIB));
        f.check().await;
        f.disks.set("D:", Some(10 * GIB));
        f.called();
        f.check().await;
        assert_eq!(f.called(), ["a"], "a new episode");
    }

    /// A project's drive is told with no cleaner asked: what they free is the data directory's.
    #[tokio::test]
    async fn the_cleaners_are_the_data_drives_alone() {
        let mut f = fixture(&[("a", 0)]);
        f.disks.set("C:", Some(10 * GIB));
        f.check().await;
        assert_eq!((f.called(), f.told.take()), (vec![], vec!["low C: 10".to_owned()]));
        f.disks.set("D:", Some(12 * GIB));
        f.check().await;
        assert_eq!((f.called(), f.told.take()), (vec!["a"], vec!["low D: 12".to_owned()]));
        // Another drive turning critical asks nothing again, and the data drive's next episode does while C: stays low.
        f.disks.set("C:", Some(GIB));
        f.check().await;
        assert!(f.called().is_empty());
        f.disks.set("D:", Some(100 * GIB));
        f.check().await;
        f.disks.set("D:", Some(12 * GIB));
        f.check().await;
        assert_eq!(f.called(), ["a"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_dismissal_takes_the_notice_away_at_once_and_holds_for_a_day() {
        let Fixture { disks, told, now, dismissed, watch, .. } = fixture(&[]);
        disks.set("D:", Some(10 * GIB));
        let (settings, changes) = tokio::sync::watch::channel(0u64);
        let cancel = CancellationToken::new();
        let running = tokio::spawn(watch.run(changes, cancel.clone()));
        let next = |settle: Duration| async move { tokio::time::sleep(settle).await };
        next(Duration::from_secs(1)).await;
        assert_eq!(told.take(), ["low D: 10"]);
        let put_away = |at: i64| *dismissed.lock().unwrap() = Some(Dismissal { volume: Some("D:".into()), at });
        put_away(now.load(SeqCst));
        settings.send_modify(|n| *n += 1);
        next(Duration::from_secs(1)).await;
        assert_eq!(told.take(), ["gone D:"], "without waiting for the next check");
        now.fetch_add(23 * HOUR_MS, SeqCst);
        next(CHECK_EVERY).await;
        assert!(told.take().is_empty());
        now.fetch_add(HOUR_MS, SeqCst);
        next(CHECK_EVERY).await;
        assert_eq!(told.take(), ["low D: 10"]);
        put_away(now.load(SeqCst) + HOUR_MS);
        settings.send_modify(|n| *n += 1);
        next(Duration::from_secs(1)).await;
        assert_eq!(told.take(), ["gone D:"], "put away on a device an hour ahead");
        cancel.cancel();
        running.await.unwrap();
    }

    /// The notice of one volume put away leaves the others'; the time alone, as an earlier client writes it, puts away those there
    /// are, and none that comes later.
    #[tokio::test]
    async fn a_notice_put_away_is_that_volumes_alone() {
        let mut f = fixture(&[]);
        f.disks.set("C:", Some(10 * GIB));
        f.disks.set("D:", Some(11 * GIB));
        f.check().await;
        assert_eq!(f.told.take(), ["low C: 10", "low D: 11"]);
        *f.dismissed.lock().unwrap() = Some(Dismissal { volume: Some("C:".into()), at: HOUR_MS });
        f.check().await;
        assert_eq!(f.told.take(), ["gone C:"]);
        f.now.fetch_add(2 * HOUR_MS, SeqCst);
        *f.dismissed.lock().unwrap() = Some(Dismissal { volume: Some("D:".into()), at: 3 * HOUR_MS });
        f.check().await;
        assert_eq!(f.told.take(), ["gone D:"], "C: is still away");
        f.now.fetch_add(22 * HOUR_MS, SeqCst);
        f.check().await;
        assert_eq!(f.told.take(), ["low C: 10"], "a day over");
        *f.dismissed.lock().unwrap() = Some(Dismissal { volume: None, at: 25 * HOUR_MS });
        f.disks.set("E:", Some(9 * GIB));
        f.check().await;
        f.disks.set("F:", Some(8 * GIB));
        f.check().await;
        assert_eq!(f.told.take(), ["gone C:", "low F: 8"]);
    }

    /// The real probe reads each volume once, however many folders of it are in use, and a check makes the reserve there.
    #[tokio::test]
    async fn the_folders_in_use_are_read_as_their_drives_and_a_check_makes_the_reserve() {
        let dir = tempfile::tempdir().unwrap();
        mixdog_fsio::space::testing::set_space(dir.path(), Some(Space { free: 100 * GIB, total: TOTAL }));
        let lane = mixdog_rt::testing::tokens().maintenance_io;
        let folders = vec![dir.path().join("project"), dir.path().join("other")];
        let probe = DrivesInUse { data_dir: dir.path().to_path_buf(), folders: Arc::new(move || folders.clone()), lane };
        assert_eq!(probe.drives().await.iter().map(|drive| drive.space.free).collect::<Vec<_>>(), [100 * GIB]);
        let mut watch = DiskWatch::new(DiskWatchDeps {
            probe: Arc::new(probe),
            reclaimers: Vec::new(),
            notices: Arc::new(Told::default()),
            dismissed: Arc::new(|| None),
            worked: Arc::new(|| 0),
            now: Arc::new(|| 0),
            reserve: Some((Arc::new(Reserve::new(dir.path())), lane)),
        });
        watch.check(&CancellationToken::new()).await;
        assert!(dir.path().join(mixdog_store::reserve::RESERVE_FILE).exists());
    }

    /// On a full drive the reclaimers find the room the reserve held.
    #[tokio::test]
    async fn a_full_drive_gives_the_reserve_to_the_reclaimers() {
        struct Sees(PathBuf, Mutex<Vec<bool>>);
        #[async_trait]
        impl Reclaim for Sees {
            async fn reclaim_for_space(&self, _cancel: &CancellationToken) -> u64 {
                self.1.lock().unwrap().push(self.0.exists());
                0
            }
        }
        for (free, there) in [(GIB, true), (0, false)] {
            let dir = tempfile::tempdir().unwrap();
            let lane = mixdog_rt::testing::tokens().maintenance_io;
            let reserve = Arc::new(Reserve::new(dir.path()));
            mixdog_fsio::space::testing::set_space(dir.path(), None);
            reserve.keep(&mixdog_fsio::Unlaned).unwrap();
            mixdog_fsio::space::testing::set_space(dir.path(), Some(Space { free, total: TOTAL }));
            let sees = Arc::new(Sees(dir.path().join(mixdog_store::reserve::RESERVE_FILE), Mutex::default()));
            let mut watch = DiskWatch::new(DiskWatchDeps {
                probe: Arc::new(DrivesInUse { data_dir: dir.path().to_path_buf(), folders: Arc::new(Vec::new), lane }),
                reclaimers: vec![sees.clone()],
                notices: Arc::new(Told::default()),
                dismissed: Arc::new(|| None),
                worked: Arc::new(|| 0),
                now: Arc::new(|| 0),
                reserve: Some((reserve, lane)),
            });
            watch.check(&CancellationToken::new()).await;
            assert_eq!(*sees.1.lock().unwrap(), [there], "{free} free");
        }
    }

    /// One volume met by two paths is one drive, the data directory's marked as the one the cleaners help.
    #[tokio::test]
    async fn a_volume_reached_by_two_paths_is_one_drive() {
        use mixdog_fsio::space::testing::set_volume;
        let dir = tempfile::tempdir().unwrap();
        mixdog_fsio::space::testing::set_space(dir.path(), Some(Space { free: 100 * GIB, total: TOTAL }));
        let at = |name: &str, id: &str| {
            let folder = dir.path().join(name);
            set_volume(&folder, Volume { id: id.into(), root: folder.clone() });
            folder
        };
        let (data, bound, other) = (at("data", "8"), at("bound", "8"), at("other", "9"));
        let folders = vec![other.clone(), bound];
        let probe = DrivesInUse { data_dir: data.clone(), folders: Arc::new(move || folders.clone()), lane: mixdog_rt::testing::tokens().maintenance_io };
        let drives: Vec<_> = probe.drives().await.into_iter().map(|drive| (drive.volume.id, drive.volume.root, drive.data)).collect();
        assert_eq!(drives, [("8".into(), data, true), ("9".into(), other, false)]);
    }
}
