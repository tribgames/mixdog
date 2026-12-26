#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "tests read and write their fixture files on the test thread")]

use mixdog_core_api::domain::mock::MockOwnership;
use mixdog_core_api::domain::ownership::FenceReason;
use mixdog_tools::exec::session_temp_dir;

use super::*;

/// `sess_*` are conversations, `agent_*` finished sub-agents.
#[derive(Default)]
struct Sessions {
    ids: Mutex<Vec<String>>,
    in_use: Mutex<HashSet<String>>,
    unreadable: Mutex<HashSet<String>>,
    /// A command begins between the look at TEMP and the step that empties it.
    command_begins: AtomicBool,
    references_unknown: AtomicBool,
    /// Results a stored conversation references.
    referenced: Mutex<HashSet<PathBuf>>,
    pruned: Mutex<Vec<(String, Vec<String>)>>,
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
        Ok(lock(&self.ids).clone())
    }
    async fn is_sub_agent(&self, id: &str) -> Result<bool, String> {
        if lock(&self.unreadable).contains(id) { Err("unreadable".into()) } else { Ok(id.starts_with("agent_")) }
    }
    async fn in_use(&self, id: &str) -> bool {
        lock(&self.in_use).contains(id)
    }
    fn watch(&self, _: &str) -> Arc<dyn UnusedTemp> {
        Arc::new(Watch(!self.command_begins.load(Ordering::SeqCst)))
    }
    async fn prune_results(&self, segment: &str, owners: &[String], candidates: Vec<PathBuf>, _: &CancellationToken) -> bool {
        lock(&self.pruned).push((segment.to_owned(), owners.to_vec()));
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
    rested: Arc<RestedSessions>,
    migrated: Arc<AtomicBool>,
    sweeper: TempSweeper,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (sessions, ownership) = (Arc::new(Sessions::default()), Arc::new(MockOwnership::default()));
        let (rested, migrated) = (Arc::new(RestedSessions::default()), Arc::new(AtomicBool::new(true)));
        let lane = mixdog_rt::testing::tokens().maintenance_io;
        let sweeper = TempSweeper::new(&dir.path().join("data"), lane, ownership.clone(), migrated.clone(), sessions.clone(), rested.clone());
        Self { dir, sessions, ownership, rested, migrated, sweeper }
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
        write(&session_temp_dir(&self.data(), id).unwrap().join(name), bytes)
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
        let freed = Arc::new(AtomicU64::new(0));
        self.sweeper.sweep_temps(limits, &CancellationToken::new(), &freed).await;
        freed.load(Ordering::Relaxed)
    }

    async fn sweep_owed(&self) {
        self.sweeper.sweep_owed(&CancellationToken::new(), &Arc::default()).await;
    }
}

fn write(path: &Path, bytes: usize) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, vec![b'x'; bytes]).unwrap();
    path.to_path_buf()
}

/// A directory link: a junction on Windows, which needs no privilege, a symlink elsewhere.
fn link_dir(target: &Path, link: &Path) {
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
        assert!(made.status.success(), "mklink: {made:?}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rested_sub_agents_temp_goes_at_once_and_what_it_kept_stays() {
    let rig = Rig::new();
    let cancel = CancellationToken::new();
    let nested = rig.temp_file("agent_a", "build/deep/object.o", 10);
    let own = rig.temp_file("sess_open", "fresh.txt", 10);
    let download = write(&rig.folder("agent_a").join("page.pdf"), 5);
    rig.rested.note("agent_a");
    rig.rested.note("sess_open");
    rig.sweeper.sweep_rested(&cancel).await;
    assert!(!nested.exists() && !rig.folder("agent_a").join(TAKEN_OUT).exists());
    assert!(download.exists(), "a kept download stays");
    assert!(own.exists(), "a conversation's fresh entry stays");

    // Resumed, it finds TEMP empty; what it writes stays while it works, and goes when it rests again.
    assert_eq!(std::fs::read_dir(session_temp_dir(&rig.data(), "agent_a").unwrap()).unwrap().count(), 0);
    let again = rig.temp_file("agent_a", "again.txt", 10);
    rig.set_in_use("agent_a", true);
    rig.rested.note("agent_a");
    rig.sweeper.sweep_rested(&cancel).await;
    rig.sweep_owed().await;
    assert!(again.exists(), "a process of it is alive");
    rig.set_in_use("agent_a", false);
    rig.sweep_owed().await;
    assert!(!again.exists(), "it was owed");
    assert!(download.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_that_begins_during_a_sweep_keeps_temp() {
    let rig = Rig::new();
    let file = rig.temp_file("agent_a", "a.txt", 10);
    rig.sessions.command_begins.store(true, Ordering::SeqCst);
    assert_eq!(rig.sweep(FOR_SPACE).await, 0);
    assert!(file.exists());
    rig.sessions.command_begins.store(false, Ordering::SeqCst);
    rig.sweep_owed().await;
    assert!(!file.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_link_in_temp_goes_and_its_target_is_not_touched() {
    let rig = Rig::new();
    let outside = rig.dir.path().join("project");
    let source = write(&outside.join("src").join("main.rs"), 7);
    let beside = rig.temp_file("agent_a", "node_modules/left/index.js", 10);
    let temp = session_temp_dir(&rig.data(), "agent_a").unwrap();
    let (direct, deep) = (temp.join("link"), temp.join("node_modules").join("linked"));
    link_dir(&outside, &direct);
    link_dir(&outside, &deep);
    // Another session's TEMP is itself a link.
    let foreign = rig.folder("agent_b");
    std::fs::create_dir_all(&foreign).unwrap();
    link_dir(&outside, &foreign.join(COMMAND_TEMP));
    lock(&rig.sessions.ids).push("agent_b".into());
    assert_eq!(rig.sweep(FOR_SPACE).await, 10);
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
    rig.rested.note("agent_old");
    rig.sweeper.sweep_rested(&CancellationToken::new()).await;
    assert_eq!(rig.sweeper.reclaim_for_space(&CancellationToken::new()).await, 0);
    assert!(temp.exists() && kept.exists());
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
    // `sess_a` holds 300 of its 200.
    assert_eq!(rig.sweep(Limits { session_bytes: 200, ..STANDING }).await, 100);
    assert_eq!(there(), [true, false, true, true, true, true]);
    // 500 of 350 in all: the two oldest a sweep may take, whichever session's.
    assert_eq!(rig.sweep(Limits { total_bytes: 350, ..STANDING }).await, 200);
    assert_eq!(there(), [true, false, false, false, true, true]);
}

#[test]
fn an_entry_untouched_for_a_day_goes_and_a_younger_one_stays() {
    let now = SystemTime::now();
    let entry = |name: &str, hours: u64| Entry { name: name.into(), bytes: 1, touched: now - Duration::from_secs(hours * 60 * 60) };
    let (going, staying) = due(vec![entry("young", 23), entry("old", 24)], STANDING, now);
    let names = |entries: Vec<Entry>| entries.into_iter().map(|entry| entry.name).collect::<Vec<_>>();
    assert_eq!((names(going), names(staying)), (vec!["old".into()], vec!["young".into()]));
}

/// The times of `path` as they were `days` ago.
#[cfg(windows)]
fn age(path: &Path, days: u64) {
    use std::os::windows::fs::FileTimesExt;
    use std::os::windows::fs::OpenOptionsExt;
    let then = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
    let file = std::fs::OpenOptions::new().access_mode(0x0000_0100).custom_flags(0x0200_0000).open(path).unwrap();
    file.set_times(std::fs::FileTimes::new().set_created(then).set_modified(then)).unwrap();
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_folder_with_one_fresh_file_is_not_old() {
    let rig = Rig::new();
    let (old, used) = (rig.temp_file("sess_a", "old/a", 10), rig.temp_file("sess_a", "used/a", 10));
    let temp = session_temp_dir(&rig.data(), "sess_a").unwrap();
    for path in [&old, &temp.join("old"), &temp.join("used")] {
        age(path, 2);
    }
    assert_eq!(rig.sweep(STANDING).await, 10);
    assert!(!old.exists() && used.exists());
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
async fn reclaim_for_space_frees_all_that_is_disposable_and_answers_the_bytes() {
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
    assert_eq!(rig.sweeper.reclaim_for_space(&CancellationToken::new()).await, 123);
    assert!(!agent.exists() && !own.exists() && !stray.exists());
    assert!(kept.iter().all(|path| path.exists()));

    let more = rig.temp_file("sess_a", "b", 10);
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert_eq!(rig.sweeper.reclaim_for_space(&cancelled).await, 0);
    assert!(more.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn results_are_judged_by_folder_only_when_the_references_can_be_known() {
    let rig = Rig::new();
    let (cancel, freed) = (CancellationToken::new(), Arc::new(AtomicU64::new(0)));
    let results = rig.data().join("tool-results");
    lock(&rig.sessions.ids).push("sess_a".into());
    let (own, gone) = (write(&results.join("sess_a").join("1.txt"), 3), write(&results.join("sess_gone").join("1.txt"), 4));
    let outside = rig.dir.path().join("elsewhere");
    let foreign = write(&outside.join("1.txt"), 5);
    link_dir(&outside, &results.join("sess_linked"));

    // A week has not passed.
    rig.sweeper.sweep_results(STANDING, &cancel, &freed).await;
    rig.migrated.store(false, Ordering::SeqCst);
    rig.sweeper.sweep_results(FOR_SPACE, &cancel, &freed).await;
    assert!(lock(&rig.sessions.pruned).is_empty());

    rig.migrated.store(true, Ordering::SeqCst);
    rig.sessions.references_unknown.store(true, Ordering::SeqCst);
    rig.sweeper.sweep_results(FOR_SPACE, &cancel, &freed).await;
    assert_eq!(std::mem::take(&mut *lock(&rig.sessions.pruned)).len(), 1, "the pass stops");
    assert!(own.exists() && gone.exists());

    rig.sessions.references_unknown.store(false, Ordering::SeqCst);
    rig.sweeper.sweep_results(FOR_SPACE, &cancel, &freed).await;
    let mut pruned = lock(&rig.sessions.pruned).clone();
    pruned.sort();
    assert_eq!(pruned, [("sess_a".to_owned(), vec!["sess_a".to_owned()]), ("sess_gone".to_owned(), Vec::new())]);
    assert_eq!(freed.load(Ordering::Relaxed), 7);
    assert!(foreign.exists());
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_result_a_week_old_goes_and_a_younger_one_stays() {
    let rig = Rig::new();
    let results = rig.data().join("tool-results").join("sess_gone");
    let (old, young) = (write(&results.join("1.txt"), 3), write(&results.join("2.txt"), 4));
    age(&old, 8);
    age(&young, 6);
    let freed = Arc::new(AtomicU64::new(0));
    rig.sweeper.sweep_results(STANDING, &CancellationToken::new(), &freed).await;
    assert!(!old.exists() && young.exists());
    assert_eq!(freed.load(Ordering::Relaxed), 3);
}
