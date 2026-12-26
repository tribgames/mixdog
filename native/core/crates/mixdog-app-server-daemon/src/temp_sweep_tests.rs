#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "tests read and write their fixture files on the test thread")]

use std::collections::HashSet;

use mixdog_core_api::domain::mock::MockOwnership;
use mixdog_core_api::domain::ownership::FenceReason;

use super::*;

const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// `sess_*` are conversations, `agent_*` sub-agents, finished long ago and heard unless `standing` says otherwise.
#[derive(Default)]
struct Sessions {
    ids: Mutex<Vec<String>>,
    /// How often they were read.
    readings: AtomicU64,
    /// Sessions there are from the next question on.
    coming: Mutex<Vec<String>>,
    in_use: Mutex<HashSet<String>>,
    unreadable: Mutex<HashSet<String>>,
    standing: Mutex<HashMap<String, Standing>>,
    /// The questions asked, in order.
    asked: Mutex<Vec<&'static str>>,
    /// A command begins between the look at TEMP and the step that empties it.
    command_begins: AtomicBool,
    references_unknown: AtomicBool,
    /// Results a stored conversation references.
    referenced: Mutex<HashSet<PathBuf>>,
    pruned: Mutex<Vec<(String, bool)>>,
    /// Another core takes the data directory over once a session's standing was asked.
    lost_at_standing: Mutex<Option<Arc<MockOwnership>>>,
}

struct Watch(bool);

impl UnusedTemp for Watch {
    fn while_unused(&self, work: &mut dyn FnMut()) -> bool {
        if self.0 {
            work();
        }
        self.0
    }
}

#[async_trait]
impl TempSessions for Sessions {
    async fn known_ids(&self) -> Result<Vec<String>, String> {
        self.readings.fetch_add(1, Ordering::SeqCst);
        let known = lock(&self.ids).clone();
        lock(&self.ids).append(&mut lock(&self.coming));
        Ok(known)
    }
    async fn standing(&self, id: &str) -> Result<Standing, String> {
        lock(&self.asked).push("standing");
        if let Some(ownership) = lock(&self.lost_at_standing).take() {
            ownership.lose(FenceReason::LockLost);
        }
        if lock(&self.unreadable).contains(id) {
            return Err("unreadable".into());
        }
        let given = lock(&self.standing).get(id).copied();
        let finished = Standing::Agent { heard: true };
        Ok(given.unwrap_or(if id.starts_with("agent_") { finished } else { Standing::Conversation }))
    }
    async fn in_use(&self, id: &str) -> bool {
        lock(&self.asked).push("in_use");
        lock(&self.in_use).contains(id)
    }
    fn watch(&self, _: &str) -> Arc<dyn UnusedTemp> {
        lock(&self.asked).push("watch");
        Arc::new(Watch(!self.command_begins.load(Ordering::SeqCst)))
    }
    async fn prune_results(&self, own: &str, listed: bool, candidates: Vec<PathBuf>, _: &CancellationToken) -> bool {
        lock(&self.pruned).push((own.to_owned(), listed));
        if self.references_unknown.load(Ordering::SeqCst) {
            return false;
        }
        for path in candidates.iter().filter(|path| !lock(&self.referenced).contains(*path)) {
            std::fs::remove_file(path).unwrap();
        }
        true
    }
}

struct Rig {
    dir: tempfile::TempDir,
    sessions: Arc<Sessions>,
    ownership: Arc<MockOwnership>,
    migrated: Arc<AtomicBool>,
    sweeper: TempSweeper,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (sessions, ownership) = (Arc::new(Sessions::default()), Arc::new(MockOwnership::default()));
        let migrated = Arc::new(AtomicBool::new(true));
        let lane = mixdog_rt::testing::tokens().maintenance_io;
        let sweeper = TempSweeper::new(&dir.path().join("data"), lane, ownership.clone(), migrated.clone(), sessions.clone());
        let owner = ownership.clone();
        let rig = Self { dir, sessions, ownership, migrated, sweeper };
        std::fs::create_dir_all(rig.data()).unwrap();
        mixdog_statefile::own(&rig.data(), Arc::new(move || owner.revalidate().is_ok()));
        rig
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn folder(&self, id: &str) -> PathBuf {
        session_scratch_dir(&self.data(), id).unwrap()
    }

    /// Lists session `id`, and writes `bytes` bytes to `name` in its TEMP.
    fn temp_file(&self, id: &str, name: &str, bytes: usize) -> PathBuf {
        let mut ids = lock(&self.sessions.ids);
        if !ids.iter().any(|known| known == id) {
            ids.push(id.to_owned());
        }
        drop(ids);
        write(&self.temp(id).join(name), bytes)
    }

    /// The session's TEMP as a command of it makes it.
    fn temp(&self, id: &str) -> PathBuf {
        CommandTemp::ensure(&mixdog_fsio::Unlaned, &self.folder(id)).unwrap().dir()
    }

    fn set_in_use(&self, id: &str, in_use: bool) {
        let mut used = lock(&self.sessions.in_use);
        if in_use {
            used.insert(id.to_owned())
        } else {
            used.remove(id)
        };
    }

    async fn sweep(&self, limits: Limits) -> u64 {
        self.sweep_after(limits, Duration::ZERO).await
    }

    /// A sweep `later` than now.
    async fn sweep_after(&self, limits: Limits, later: Duration) -> u64 {
        let pass = after(limits, later);
        self.sweeper.sweep(false, &pass).await;
        pass.freed()
    }

    /// Every session owed is due.
    async fn sweep_owed_after(&self, later: Duration) {
        lock(&self.sweeper.owed).values_mut().for_each(|at| *at = tokio::time::Instant::now());
        self.sweeper.sweep_owed(&after(STANDING, later)).await;
    }
}

fn after(limits: Limits, later: Duration) -> Pass {
    let mut pass = Pass::new(limits, &CancellationToken::new());
    pass.now += later;
    pass
}

fn write(path: &Path, bytes: usize) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, vec![b'x'; bytes]).unwrap();
    path.to_path_buf()
}

/// A directory link: a junction on Windows, which needs no privilege, a symlink elsewhere.
pub(crate) fn link_dir(target: &Path, link: &Path) {
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
        assert!(made.status.success(), "mklink: {made:?}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_sub_agents_temp_goes_and_what_it_kept_stays() {
    let rig = Rig::new();
    let nested = rig.temp_file("agent_a", "build/deep/object.o", 10);
    let own = rig.temp_file("sess_open", "fresh.txt", 10);
    let download = write(&rig.folder("agent_a").join("page.pdf"), 5);
    assert_eq!(rig.sweep(STANDING).await, 10);
    assert!(!nested.exists());
    assert!(download.exists(), "a kept download stays");
    assert!(own.exists(), "a conversation's fresh entry stays");

    // Resumed, it finds TEMP empty; what it writes stays while it works, and goes when it rests again.
    assert_eq!(std::fs::read_dir(rig.temp("agent_a")).unwrap().count(), 0);
    let again = rig.temp_file("agent_a", "again.txt", 10);
    rig.set_in_use("agent_a", true);
    rig.sweep(STANDING).await;
    rig.sweep_owed_after(Duration::ZERO).await;
    assert!(again.exists(), "a process of it is alive");
    rig.set_in_use("agent_a", false);
    rig.sweep_owed_after(Duration::ZERO).await;
    assert!(!again.exists(), "it was owed");
    assert!(download.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sub_agents_temp_waits_for_its_parent() {
    let rig = Rig::new();
    let file = rig.temp_file("agent_a", "result.txt", 10);
    let stands = |heard: bool| lock(&rig.sessions.standing).insert("agent_a".into(), Standing::Agent { heard });
    stands(false);
    rig.sweep_after(STANDING, DAY).await;
    assert!(file.exists(), "its parent has not ended a turn since the report");
    stands(true);
    rig.sweep_owed_after(Duration::ZERO).await;
    assert!(!file.exists(), "it was read: nothing waits for it");
}

/// What a command, a turn or a terminal does between an answer and the removal is only seen by a watch that began before it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_is_watched_before_anything_is_asked_of_it_and_asked_again_before_the_removal() {
    let rig = Rig::new();
    rig.temp_file("agent_a", "a", 10);
    assert_eq!(rig.sweep(STANDING).await, 10);
    assert_eq!(*lock(&rig.sessions.asked), ["watch", "in_use", "standing", "in_use"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_that_begins_during_a_sweep_keeps_temp() {
    let rig = Rig::new();
    let file = rig.temp_file("agent_a", "a.txt", 10);
    rig.sessions.command_begins.store(true, Ordering::SeqCst);
    assert_eq!(rig.sweep(STANDING).await, 0);
    assert!(file.exists());
    rig.sessions.command_begins.store(false, Ordering::SeqCst);
    rig.sweep_owed_after(Duration::ZERO).await;
    assert!(!file.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_link_in_temp_goes_and_its_target_is_not_touched() {
    let rig = Rig::new();
    let outside = rig.dir.path().join("project");
    let source = write(&outside.join("src").join("main.rs"), 7);
    let beside = rig.temp_file("agent_a", "node_modules/left/index.js", 10);
    let temp = rig.temp("agent_a");
    let (direct, deep) = (temp.join("link"), temp.join("node_modules").join("linked"));
    link_dir(&outside, &direct);
    link_dir(&outside, &deep);
    // Another session's TEMP is itself a link.
    let foreign = rig.temp("agent_b");
    std::fs::remove_dir(&foreign).unwrap();
    link_dir(&outside, &foreign);
    lock(&rig.sessions.ids).push("agent_b".into());
    assert_eq!(rig.sweep(STANDING).await, 10);
    assert!(!beside.exists());
    assert!([&direct, &deep].iter().all(|link| std::fs::symlink_metadata(link).is_err()), "the links are gone");
    assert_eq!(std::fs::read(&source).unwrap().len(), 7);
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mixed_folder_of_an_earlier_version_is_left_whole() {
    let rig = Rig::new();
    lock(&rig.sessions.ids).push("agent_old".into());
    let folder = rig.folder("agent_old");
    let (temp, kept) = (write(&folder.join("tmp1234").join("a.o"), 9), write(&folder.join("report.docx"), 9));
    assert_eq!(rig.sweep_after(STANDING, 30 * DAY).await, 0);
    assert_eq!(rig.sweeper.reclaim_for_space(&CancellationToken::new()).await, 0);
    assert!(temp.exists() && kept.exists());
}

/// A folder that has the name of a TEMP, and was not made as one, is somebody's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn folders_named_as_temp_that_were_there_before_are_never_touched() {
    let rig = Rig::new();
    let folder = rig.folder("agent_a");
    let there = ["cmd-temp", "cmd-temp.gone", "t0a1b", "t0a1bx"].map(|name| write(&folder.join(name).join("mine.txt"), 9));
    let temp = rig.temp_file("agent_a", "a.o", 10);
    assert_eq!(rig.sweep_after(STANDING, 30 * DAY).await, 10);
    assert_eq!(rig.sweeper.reclaim_for_space(&CancellationToken::new()).await, 0);
    assert!(!temp.exists() && there.iter().all(|file| file.exists()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn over_the_limits_the_oldest_entries_go_first_and_none_of_a_session_in_use() {
    let rig = Rig::new();
    let mut files = Vec::new();
    for (id, name) in [("sess_busy", "0"), ("sess_a", "1"), ("sess_b", "2"), ("sess_a", "3"), ("sess_a", "4"), ("sess_b", "5")] {
        files.push(rig.temp_file(id, name, 100));
        // Past the coarsest file time of the systems.
        mixdog_rt::time::sleep(Duration::from_millis(30)).await;
    }
    rig.set_in_use("sess_busy", true);
    let there = || files.iter().map(|file| file.exists()).collect::<Vec<_>>();
    assert_eq!(rig.sweep(STANDING).await, 0);
    // What changed in the last two hours is not taken for a limit.
    assert_eq!(rig.sweep_after(Limits { session_bytes: 0, total_bytes: 0, ..STANDING }, HOUR).await, 0);
    // `sess_a` holds 300 of its 200.
    assert_eq!(rig.sweep_after(Limits { session_bytes: 200, ..STANDING }, 3 * HOUR).await, 100);
    assert_eq!(there(), [true, false, true, true, true, true]);
    // The four at rest hold 400; the busy session's 100 push none of them out.
    assert_eq!(rig.sweep_after(Limits { total_bytes: 400, ..STANDING }, 3 * HOUR).await, 0);
    assert_eq!(rig.sweep_after(Limits { total_bytes: 250, ..STANDING }, 3 * HOUR).await, 200);
    assert_eq!(there(), [true, false, false, false, true, true]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_entry_untouched_for_a_day_goes_and_a_younger_one_stays() {
    let rig = Rig::new();
    let file = rig.temp_file("sess_a", "old/a", 10);
    assert_eq!(rig.sweep(STANDING).await, 0);
    assert_eq!(rig.sweep_after(STANDING, DAY - HOUR).await, 0);
    assert!(file.exists());
    assert_eq!(rig.sweep_after(STANDING, DAY + HOUR).await, 10);
    assert!(!file.exists());
}

/// The times of `path` as they were `days` ago, but for the one the file system notes itself.
#[cfg(windows)]
fn age(path: &Path, days: u64) {
    use std::os::windows::fs::FileTimesExt;
    use std::os::windows::fs::OpenOptionsExt;
    let then = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
    let file = std::fs::OpenOptions::new().access_mode(0x0000_0100).custom_flags(0x0220_0000).open(path).unwrap();
    file.set_times(std::fs::FileTimes::new().set_created(then).set_modified(then)).unwrap();
}

/// A file moved or linked into TEMP brings its old times; it counts from when it came.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_moved_or_linked_into_temp_counts_from_its_arrival() {
    let rig = Rig::new();
    let temp = rig.temp("sess_a");
    std::fs::create_dir(temp.join("used")).unwrap();
    age(&temp.join("used"), 9);
    let outside = |name: &str| {
        let file = write(&rig.dir.path().join(name), 10);
        age(&file, 9);
        file
    };
    let came = ["moved", "linked", "used/moved"].map(|name| temp.join(name));
    std::fs::rename(outside("a"), &came[0]).unwrap();
    std::fs::hard_link(outside("b"), &came[1]).unwrap();
    std::fs::rename(outside("c"), &came[2]).unwrap();
    lock(&rig.sessions.ids).push("sess_a".into());
    // Without the time a sweep first saw it, the file system's own is what tells.
    let lane = mixdog_rt::testing::tokens().maintenance_io;
    for path in ["moved", "linked", "used"].map(|name| temp.join(name)) {
        let (_, touched) = on_lane(lane, &CancellationToken::new(), move |lane| measure(lane, path)).await.unwrap().unwrap();
        assert!(SystemTime::now().duration_since(touched).unwrap_or_default() < HOUR);
    }
    rig.sweep(STANDING).await;
    assert!(came.iter().all(|file| file.exists()));
    rig.sweep_after(STANDING, DAY + HOUR).await;
    assert!(!came.iter().any(|file| file.exists()));
}

/// Paths past Windows' 260 characters are measured and removed as others are.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_path_past_the_limit_is_measured_and_removed() {
    let rig = Rig::new();
    let temp = std::fs::canonicalize(rig.temp("sess_a")).unwrap();
    lock(&rig.sessions.ids).push("sess_a".into());
    let deep = (0..8).fold(temp.join("deep"), |path, _| path.join("d".repeat(60)));
    let file = write(&deep.join("file.o"), 10);
    assert!(file.as_os_str().len() > 500);
    assert_eq!(rig.sweep(STANDING).await, 0);
    assert_eq!(rig.sweep_after(Limits { session_bytes: 9, ..STANDING }, 3 * HOUR).await, 10);
    assert!(!temp.join("deep").exists());
}

/// What cannot be measured may be in use or huge: it stays, and is not taken for empty.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_entry_that_cannot_be_measured_stays() {
    let rig = Rig::new();
    let file = rig.temp_file("sess_a", "closed/in/a", 10);
    let closed = file.parent().unwrap();
    let icacls = |args: &[&str]| {
        let done = std::process::Command::new("icacls").arg(closed).args(args).output().unwrap();
        assert!(done.status.success(), "{done:?}");
    };
    icacls(&["/deny", "*S-1-1-0:(RD)"]);
    let (data, folder) = (rig.data(), rig.folder("sess_a"));
    let looked = move |lane: &InLane<MaintenanceIo>| held(lane, &data, &folder, true, SystemTime::now());
    let looked = on_lane(mixdog_rt::testing::tokens().maintenance_io, &CancellationToken::new(), looked).await.unwrap();
    let freed = rig.sweep_after(STANDING, 2 * DAY).await;
    let there = closed.exists();
    icacls(&["/remove:d", "*S-1-1-0"]);
    assert_eq!((looked.unmeasured, looked.entries.len(), freed, there), (1, 0, 0, true));
    assert_eq!(rig.sweep_after(STANDING, 2 * DAY).await, 10);
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_open_file_stays_and_goes_at_a_later_sweep() {
    use std::os::windows::fs::OpenOptionsExt;
    let rig = Rig::new();
    let (held, free) = (rig.temp_file("agent_a", "held/log.txt", 10), rig.temp_file("agent_a", "free.txt", 10));
    let open = std::fs::OpenOptions::new().read(true).share_mode(1).open(&held).unwrap();
    assert_eq!(rig.sweep(STANDING).await, 10);
    assert!(held.exists() && !free.exists());
    drop(open);
    assert_eq!(rig.sweep(STANDING).await, 10);
    assert!(!held.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_core_that_lost_the_data_directory_and_an_unreadable_record_delete_nothing() {
    let rig = Rig::new();
    let unread = rig.temp_file("agent_unread", "a", 10);
    lock(&rig.sessions.unreadable).insert("agent_unread".into());
    assert_eq!(rig.sweeper.reclaim_for_space(&CancellationToken::new()).await, 0);
    assert!(unread.exists());

    let (file, result) = (rig.temp_file("agent_a", "a", 10), write(&rig.data().join("tool-results/sess_gone/1.txt"), 10));
    rig.ownership.lose(FenceReason::LockLost);
    assert_eq!(rig.sweeper.reclaim_for_space(&CancellationToken::new()).await, 0);
    assert!(file.exists() && result.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reclaim_for_space_frees_what_the_sweeps_would_and_answers_the_bytes() {
    let rig = Rig::new();
    let (agent, own, busy) = (rig.temp_file("agent_a", "a", 100), rig.temp_file("sess_a", "a", 20), rig.temp_file("sess_busy", "a", 1000));
    rig.set_in_use("sess_busy", true);
    let results = rig.data().join("tool-results");
    let (stray, named) = (write(&results.join("sess_a").join("1.txt"), 3), write(&results.join("sess_a").join("2.txt"), 5));
    lock(&rig.sessions.referenced).insert(named.clone());
    let kept = [
        write(&rig.folder("sess_a").join("capture.png"), 50),
        write(&rig.data().join("prompt-attachments").join("sha256").join("ab"), 50),
        write(&results.join("sess_a").join("notes.md"), 50),
        write(&rig.data().join("scratch").join("jobs").join("task-1.stdout.log"), 50),
        named,
        busy,
    ];
    assert_eq!(rig.sweeper.reclaim_for_space(&CancellationToken::new()).await, 103);
    assert_eq!(rig.sessions.readings.load(Ordering::SeqCst), 1, "both sweeps go by one reading of the sessions");
    assert!(own.exists(), "a conversation finds its files there for a day, however low the disk");
    assert!(!agent.exists() && !stray.exists());
    assert!(kept.iter().all(|path| path.exists()));

    let more = rig.temp_file("agent_a", "b", 10);
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert_eq!(rig.sweeper.reclaim_for_space(&cancelled).await, 0);
    assert!(more.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_low_disk_before_the_core_serves_waits_for_the_sweeper() {
    use mixdog_core_base::disk_watch::Reclaim;
    let rig = Rig::new();
    let own = rig.temp_file("agent_a", "a", 20);
    let bound = tokio::sync::watch::Sender::new(None);
    let late = LateTemps(bound.subscribe(), crate::storage::Work::new(&CancellationToken::new()));
    let stopped = CancellationToken::new();
    stopped.cancel();
    assert_eq!(late.reclaim_for_space(&stopped).await, 0, "a stopping core is not kept waiting");
    let asked = tokio::spawn(async move { late.reclaim_for_space(&CancellationToken::new()).await });
    tokio::task::yield_now().await;
    bound.send_replace(Some(Arc::new(rig.sweeper)));
    assert_eq!(asked.await.unwrap(), 20);
    assert!(!own.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn results_are_judged_by_folder_only_when_the_references_can_be_known() {
    let rig = Rig::new();
    let results = rig.data().join("tool-results");
    lock(&rig.sessions.ids).push("sess_a".into());
    let (own, gone) = (write(&results.join("sess_a").join("1.txt"), 3), write(&results.join("sess_gone").join("1.txt"), 4));
    let outside = rig.dir.path().join("elsewhere");
    let foreign = write(&outside.join("1.txt"), 5);
    link_dir(&outside, &results.join("sess_linked"));

    rig.migrated.store(false, Ordering::SeqCst);
    let pass = after(STANDING, Duration::ZERO);
    rig.sweeper.sweep(true, &pass).await;
    assert!(lock(&rig.sessions.pruned).is_empty());

    rig.migrated.store(true, Ordering::SeqCst);
    rig.sessions.references_unknown.store(true, Ordering::SeqCst);
    rig.sweeper.sweep(true, &pass).await;
    assert_eq!(std::mem::take(&mut *lock(&rig.sessions.pruned)).len(), 1, "the pass stops");
    assert!(own.exists() && gone.exists());

    rig.sessions.references_unknown.store(false, Ordering::SeqCst);
    rig.sweeper.sweep(true, &pass).await;
    let mut pruned = lock(&rig.sessions.pruned).clone();
    pruned.sort();
    assert_eq!(pruned, [("sess_a".to_owned(), true), ("sess_gone".to_owned(), false)]);
    assert_eq!(pass.freed(), 7);
    assert!(foreign.exists());
}

/// The running core's watch: anything written to the session's log and anything its terminal printed since it began refuses the
/// removal, though neither runs any more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_or_a_terminal_that_came_and_went_during_the_look_keeps_temp() {
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::ids::ConnectionId;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::mock::MockLimits;
    use mixdog_core_api::mock::MockScopedFeeds;
    use mixdog_core_api::mock::MockStatePublisher;
    use mixdog_core_api::service::DomainService as _;
    use mixdog_spawn::LocalProcessManager;
    use mixdog_spawn::ProcessConfig;
    use mixdog_spawn::service::ProcessFeeds;
    use mixdog_spawn::service::TerminalService;
    use mixdog_spawn::service::TerminalServiceConfig;

    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let rig = mixdog_core_session::session::testing::Rig::new();
    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let manager = LocalProcessManager::new(tokens.spawn_io, ProcessConfig::default());
    let feeds = ProcessFeeds::new(manager.clone(), Arc::new(MockScopedFeeds::new(MockLimits::default())));
    let terminal = TerminalService::new(manager.clone(), feeds, Arc::new(MockStatePublisher::default()), TerminalServiceConfig::default());
    let (exec, _events) = crate::exec::build_exec(
        &tokens,
        dir.path(),
        dir.path().join("launchers"),
        "sh".into(),
        Arc::default(),
        mixdog_tools::exec::SkillRuntime { platform: "win32".into(), interpreter: "node".into(), entry: "skill-entry.mjs".into(), electron: false },
        crate::exec::ExecHosts { ext_pool: Arc::new(mixdog_core_api::domain::mock::MockExtPool::new(1)), processes: manager },
    );
    let id = ThreadId::from("sess_look");
    let watch = || CoreTemp::watch(&exec.runtime, &terminal, &directory, id.clone());
    let unused = |watch: &CoreTemp| watch.while_unused(&mut || ());

    let quiet = watch();
    assert!(unused(&quiet));
    drop(mixdog_store::log_epoch::writing(id.as_str()));
    assert!(!unused(&quiet), "a turn wrote");
    drop(quiet);

    let without = watch();
    let params = serde_json::json!({ "opId": "op-ensure", "tabId": "session-terminal:sess_look", "options": { "cwd": dir.path().to_string_lossy() } });
    let ctx = CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, CancellationToken::new());
    terminal.call(CoreRequest { method: Method("terminal/ensure"), params, op: None, ctx }).await.unwrap();
    assert_eq!(terminal.tabs().session_tabs("sess_look").len(), 1);
    assert!(!unused(&without), "a terminal opened");
    terminal.tabs().dispose_all();
}

// ---- What is chosen by hand -----------------------------------------------------------------------------------------------

impl Rig {
    async fn part(&self, id: &str, part: ScratchPart) -> Scratch {
        let folder = self.folder(id).file_name().unwrap().to_string_lossy().into_owned();
        let parts = self.sweeper.scratch(&CancellationToken::new()).await.unwrap();
        parts.into_iter().find(|found| found.folder == folder && found.part == part).unwrap_or_else(|| panic!("no {part:?} of {id}"))
    }

    async fn clear(&self, scratch: &Scratch) -> (Result<(), ClearRefusal>, u64) {
        let freed = Arc::new(AtomicU64::new(0));
        let same = |found: &Scratch| found == scratch;
        let cleared = self.sweeper.clear(&scratch.folder, scratch.part, same, &CancellationToken::new(), &freed).await;
        (cleared, freed.load(Ordering::Relaxed))
    }
}

/// TEMP and what lies beside it are two parts: clearing one leaves the other, and a link in it goes without what it leads to.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chosen_part_goes_alone_and_follows_no_link() {
    let rig = Rig::new();
    let (temp, kept) = (rig.temp_file("sess_a", "build", 10), write(&rig.folder("sess_a").join("report.pdf"), 7));
    let outside = write(&rig.dir.path().join("outside").join("theirs.txt"), 5);
    link_dir(outside.parent().unwrap(), &rig.folder("sess_a").join("linked"));
    let part = rig.part("sess_a", ScratchPart::Temp).await;
    assert_eq!(rig.sweeper.judge(&part).await, Ok(false), "changed moments ago: not for a sweep, yet a person may choose it");
    assert_eq!(rig.clear(&part).await, (Ok(()), 10));
    assert!(!temp.exists() && kept.exists());
    assert_eq!(rig.clear(&part).await, (Ok(()), 0), "what is gone is cleared");
    let aside = rig.part("sess_a", ScratchPart::SetAside).await;
    assert_eq!(rig.clear(&aside).await, (Ok(()), 7));
    assert!(!kept.exists() && outside.exists());
}

/// Nothing goes of a session at work, of an agent whose report is unread, or of a part that is not what was listed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chosen_part_in_use_or_changed_stays() {
    let rig = Rig::new();
    let file = rig.temp_file("sess_a", "build", 10);
    let part = rig.part("sess_a", ScratchPart::Temp).await;
    rig.set_in_use("sess_a", true);
    assert_eq!(rig.clear(&part).await, (Err(ClearRefusal::Running), 0));
    rig.set_in_use("sess_a", false);
    rig.sessions.command_begins.store(true, Ordering::SeqCst);
    assert_eq!(rig.clear(&part).await, (Err(ClearRefusal::Running), 0), "a command began after the look");
    rig.sessions.command_begins.store(false, Ordering::SeqCst);
    let unread = Standing::Agent { heard: false };
    lock(&rig.sessions.standing).insert("sess_a".into(), unread);
    assert_eq!(rig.clear(&part).await, (Err(ClearRefusal::Unread), 0));
    lock(&rig.sessions.standing).clear();
    rig.temp_file("sess_a", "second", 3);
    assert_eq!(rig.clear(&part).await, (Err(ClearRefusal::Changed), 0));
    assert!(file.exists());
}

/// A clearing that did not run, for another core owns the data directory by then, is not told as a session at work.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_clearing_that_did_not_run_is_not_told_as_in_use() {
    for part in [ScratchPart::Temp, ScratchPart::SetAside] {
        let rig = Rig::new();
        let files = [rig.temp_file("sess_a", "build", 10), write(&rig.folder("sess_a").join("report.pdf"), 7)];
        let chosen = rig.part("sess_a", part).await;
        *lock(&rig.sessions.lost_at_standing) = Some(rig.ownership.clone());
        assert_eq!(rig.clear(&chosen).await, (Err(ClearRefusal::Unknown), 0), "{part:?}");
        assert!(files.iter().all(|file| file.exists()));
    }
}

/// A file written to three folders down since the part was listed keeps the whole of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_deep_in_a_chosen_part_keeps_it() {
    let rig = Rig::new();
    rig.temp_file("sess_a", "build", 1);
    let deep = rig.temp("sess_a").join("one").join("two").join("three").join("notes.txt");
    let gone = rig.folder("sess_gone").join("one").join("two").join("notes.txt");
    for file in [&deep, &gone] {
        write(file, 10);
    }
    let (part, orphan) = (rig.part("sess_a", ScratchPart::Temp).await, rig.part("sess_gone", ScratchPart::Orphan).await);
    assert_eq!(rig.part("sess_a", ScratchPart::Temp).await, part, "nothing changed yet");
    for file in [&deep, &gone] {
        write(file, 11);
    }
    assert_eq!(rig.clear(&part).await, (Err(ClearRefusal::Changed), 0));
    assert_eq!(rig.clear(&orphan).await, (Err(ClearRefusal::Changed), 0));
    assert!(deep.exists() && gone.exists());
}

/// The folder of a session that is gone is one part; one that a session took up again since it was listed stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chosen_orphan_goes_whole_unless_its_session_is_back() {
    let rig = Rig::new();
    write(&rig.folder("sess_gone").join("deep").join("note.txt"), 4);
    let part = rig.part("sess_gone", ScratchPart::Orphan).await;
    assert_eq!(rig.sweeper.judge(&part).await, Ok(true), "no session there is has it, however fresh");
    lock(&rig.sessions.ids).push("sess_gone".into());
    assert_eq!(rig.clear(&part).await, (Err(ClearRefusal::Changed), 0));
    lock(&rig.sessions.ids).clear();
    let modules = write(&rig.dir.path().join("node_modules").join("pkg").join("index.js"), 5);
    link_dir(&rig.dir.path().join("node_modules"), &rig.folder("sess_gone").join("deep").join("node_modules"));
    let part = rig.part("sess_gone", ScratchPart::Orphan).await;
    lock(&rig.sessions.coming).push("sess_gone".into());
    assert_eq!(rig.clear(&part).await, (Err(ClearRefusal::Changed), 0), "it came back after the look");
    lock(&rig.sessions.ids).clear();
    assert_eq!(rig.clear(&part).await, (Ok(()), 4));
    assert!(!rig.folder("sess_gone").exists());
    assert!(modules.exists(), "a linked folder is unlinked, never walked into");
}
