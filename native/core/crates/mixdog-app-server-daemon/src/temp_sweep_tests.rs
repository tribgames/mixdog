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
    /// When a sub-agent last worked, where not long ago.
    worked: Mutex<HashMap<String, SystemTime>>,
    /// What a session answered; an error for one whose answers cannot be read.
    answers: Mutex<HashMap<String, Result<Vec<String>, String>>>,
    /// The conversations above a sub-agent.
    above: Mutex<HashMap<String, Vec<String>>>,
    /// The portions read of them.
    portions: Mutex<Vec<(String, u64)>>,
    /// An answer the conversation above named gives once all it said was read.
    comes: Mutex<Option<(String, String)>>,
    /// The questions asked, in order.
    asked: Mutex<Vec<&'static str>>,
    /// A command begins between the look at TEMP and the step that empties it.
    command_begins: AtomicBool,
    /// A file that is written once the session is held.
    written_last: Mutex<Option<PathBuf>>,
    references_unknown: AtomicBool,
    /// Results a stored conversation references.
    referenced: Mutex<HashSet<PathBuf>>,
    pruned: Mutex<Vec<(String, bool)>>,
    /// Another core takes the data directory over once a session's standing was asked.
    lost_at_standing: Mutex<Option<Arc<MockOwnership>>>,
}

/// Whether nothing uses it, and a file someone writes just before what goes is looked at for the last time.
struct Watch(bool, Option<PathBuf>);

impl UnusedTemp for Watch {
    fn while_unused(&self, work: &mut dyn FnMut()) -> bool {
        if self.0 {
            work();
        }
        self.0
    }
    fn while_closed(&self, look: &mut dyn FnMut() -> bool, work: &mut dyn FnMut()) -> bool {
        if let Some(path) = &self.1 {
            std::fs::File::options().write(true).open(path).unwrap().set_modified(SystemTime::now() + 2 * DAY).unwrap();
        }
        look() && self.while_unused(work)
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
    async fn last_worked(&self, id: &str) -> Result<SystemTime, String> {
        Ok(lock(&self.worked).get(id).copied().unwrap_or(SystemTime::UNIX_EPOCH + DAY))
    }
    async fn above(&self, id: &str) -> Result<(Vec<String>, SystemTime), String> {
        Ok((lock(&self.above).get(id).cloned().unwrap_or_default(), SystemTime::now()))
    }
    async fn began(&self, _: &str, _: SystemTime) -> Result<u64, String> {
        Ok(0)
    }
    async fn said(&self, id: &str, from: u64) -> Result<Said, String> {
        let told = lock(&self.answers).get(id).cloned().unwrap_or_else(|| Ok(Vec::new()))?;
        lock(&self.portions).push((id.to_owned(), from));
        let texts: Vec<Arc<str>> = told.iter().skip(from as usize).take(2).map(|text| Arc::from(text.as_str())).collect();
        if let Some((_, answer)) = lock(&self.comes).take_if(|(from, _)| from == id && texts.len() < 2) {
            lock(&self.answers).get_mut(id).unwrap().as_mut().unwrap().push(answer);
        }
        Ok(Said { log: "log".into(), next: from + texts.len() as u64, whole: texts.len() < 2, texts })
    }
    async fn in_use(&self, id: &str) -> bool {
        lock(&self.asked).push("in_use");
        lock(&self.in_use).contains(id)
    }
    fn watch(&self, _: &str) -> Arc<dyn UnusedTemp> {
        lock(&self.asked).push("watch");
        Arc::new(Watch(!self.command_begins.load(Ordering::SeqCst), lock(&self.written_last).clone()))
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
    assert_eq!(rig.sweeper.reclaim_for_space(&CancellationToken::new()).await, Some(0));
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
    assert_eq!(rig.sweeper.reclaim_for_space(&CancellationToken::new()).await, Some(0));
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
    assert_eq!(rig.sweeper.reclaim_for_space(&CancellationToken::new()).await, Some(0));
    assert!(unread.exists());

    let (file, result) = (rig.temp_file("agent_a", "a", 10), write(&rig.data().join("tool-results/sess_gone/1.txt"), 10));
    rig.ownership.lose(FenceReason::LockLost);
    assert_eq!(rig.sweeper.reclaim_for_space(&CancellationToken::new()).await, Some(0));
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
    assert_eq!(rig.sweeper.reclaim_for_space(&CancellationToken::new()).await, Some(103));
    assert_eq!(rig.sessions.readings.load(Ordering::SeqCst), 1, "both sweeps go by one reading of the sessions");
    assert!(own.exists(), "a conversation finds its files there for a day, however low the disk");
    assert!(!agent.exists() && !stray.exists());
    assert!(kept.iter().all(|path| path.exists()));

    let more = rig.temp_file("agent_a", "b", 10);
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert_eq!(rig.sweeper.reclaim_for_space(&cancelled).await, Some(0));
    assert!(more.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn results_are_judged_by_folder_only_when_the_references_can_be_known() {
    let rig = Rig::new();
    let results = rig.data().join("tool-results");
    lock(&rig.sessions.ids).extend(["sess_a".into(), "sess_new".into()]);
    let (own, gone) = (write(&results.join("sess_a").join("1.txt"), 3), write(&results.join("sess_gone").join("1.txt"), 4));
    for empty in ["sess_left", "sess_new"] {
        std::fs::create_dir(results.join(empty)).unwrap();
    }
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
    let stays = ["sess_a", "sess_gone", "sess_left", "sess_new"].map(|session| results.join(session).exists());
    assert_eq!(stays, [true, false, false, true], "the empty folder of a session that is gone goes too");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn previews_go_after_a_week_or_the_oldest_over_their_limit() {
    let rig = Rig::new();
    let preview = |session: &str| write(&rig.data().join("previews").join(session).join("deck.pptx.mixdog-preview.pdf"), 100);
    let (first, second) = (preview("office_a"), preview("office_b"));
    // Files written one after the other may bear the same time.
    std::fs::File::options().write(true).open(&second).unwrap().set_modified(SystemTime::now() + Duration::from_secs(60)).unwrap();
    assert_eq!(rig.sweep_after(STANDING, 6 * DAY).await, 0, "within the limit they stay for a week");
    let tight = Limits { previews_bytes: 100, ..STANDING };
    assert_eq!(rig.sweep_after(tight, HOUR).await, 0, "a render under way keeps its files");
    assert_eq!(rig.sweep_after(tight, 3 * HOUR).await, 100);
    assert!(!first.exists() && second.exists());
    assert_eq!(rig.sweep_after(STANDING, 8 * DAY).await, 100);
    assert!(!rig.data().join("previews/office_b").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_earlier_versions_left_goes_a_step_at_a_time() {
    let rig = Rig::new();
    for at in 0..25 {
        write(&rig.data().join(format!("shell-output/shell_{at}.stdout")), 2);
    }
    let left = || std::fs::read_dir(rig.data().join("shell-output")).map_or(0, Iterator::count);
    let pass = after(STANDING, Duration::ZERO);
    assert!(!rig.sweeper.retire(10, &pass).await);
    assert_eq!(left(), 15);
    rig.ownership.lose(FenceReason::LockLost);
    rig.sweeper.retire(10, &pass).await;
    assert_eq!(left(), 15, "another core owns the folder");

    let rig = Rig::new();
    for at in 0..25 {
        write(&rig.data().join(format!("shell-output/shell_{at}.stdout")), 2);
    }
    write(&rig.data().join("shell-output/nested/a.json"), 3);
    let kept = write(&rig.data().join("shell-jobs/a.log"), 5);
    let outside = write(&rig.dir.path().join("elsewhere/a"), 5);
    link_dir(outside.parent().unwrap(), &rig.data().join("read-range-index"));
    let pass = after(STANDING, Duration::ZERO);
    let mut steps = 0;
    while !rig.sweeper.retire(10, &pass).await {
        steps += 1;
    }
    assert_eq!((steps, pass.freed()), (2, 53));
    assert!(!rig.data().join("shell-output").exists() && kept.exists() && outside.exists());
}

/// A pass over the results reads every conversation: one a day, however often the app starts. One that could not judge them all
/// is not the day's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_of_the_app_does_not_bring_the_next_pass_over_the_results_forward() {
    let rig = Rig::new();
    let results = rig.data().join("tool-results");
    for (later, known, swept) in [(Duration::ZERO, false, false), (HOUR, true, true), (DAY / 2, true, false), (DAY + HOUR, true, true)] {
        rig.sessions.references_unknown.store(!known, Ordering::SeqCst);
        let started = TempSweeper::new(&rig.data(), rig.sweeper.lane, rig.ownership.clone(), rig.migrated.clone(), rig.sessions.clone());
        let stray = write(&results.join("sess_gone").join("1.txt"), 1);
        started.sweep_standing(&after(STANDING, later)).await;
        assert_eq!(!stray.exists(), swept, "{later:?}");
    }
}

/// What of the running core tells who uses a session's files, over a directory of stored sessions in memory.
struct Core {
    dir: tempfile::TempDir,
    _rig: mixdog_core_session::session::testing::Rig,
    directory: Arc<SessionDirectory>,
    exec: Arc<ExecRuntime>,
    terminal: Arc<mixdog_spawn::service::TerminalService>,
}

fn core() -> Core {
    use mixdog_core_api::mock::MockLimits;
    use mixdog_core_api::mock::MockScopedFeeds;
    use mixdog_core_api::mock::MockStatePublisher;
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
    Core { dir, _rig: rig, directory, exec: exec.runtime.clone(), terminal }
}

/// While the files of a closed session are moved out it cannot be opened, so no turn of it begins; an open one keeps them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_turn_begins_while_a_sessions_files_are_moved_out() {
    use mixdog_core_api::call::CallContext;
    let core = core();
    let id = ThreadId::from("agent_a");
    core.directory.create_with_id(id.clone(), Default::default(), serde_json::json!({})).await.unwrap();
    let watch = || CoreTemp::watch(&core.exec, &core.terminal, &core.directory, id.clone());
    assert!(!watch().while_closed(&mut || true, &mut || panic!("it is open")));
    core.directory.release(&id).await;
    tokio::time::timeout(Duration::from_secs(30), async {
        while core.directory.handle(&id).is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let mut opening = None;
    let moved = tokio::task::block_in_place(|| {
        watch().while_closed(&mut || true, &mut || {
            let (directory, id) = (core.directory.clone(), id.clone());
            let open = tokio::spawn(async move { directory.open_handle(&id, &CallContext::internal("resume")).await.is_ok() });
            std::thread::sleep(Duration::from_millis(200));
            assert!(!open.is_finished(), "the resume waits");
            opening = Some(open);
        })
    });
    assert!(moved && opening.unwrap().await.unwrap(), "it goes on after");
    assert!(!watch().while_closed(&mut || true, &mut || panic!("it is open again")));
}

/// Only an agent all conversations above which are known and ended a turn after what was reported to them is judged; one whose
/// queue holds input, or cannot be read, is in use.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_is_judged_only_once_all_above_it_read_what_was_reported() {
    let core = core();
    let made = async |id: &str, header: serde_json::Value| {
        core.directory.create_with_id(ThreadId::from(id), header.as_object().cloned().unwrap(), serde_json::json!({})).await.unwrap();
    };
    let agent = |parent: Option<&str>, last: u64, ended: u64| {
        let mut header = serde_json::json!({ "agent": "worker", "visibility": "agent-only", "createdAt": 1, "lastUsedAt": last, "newsEndedAt": ended });
        if let Some(parent) = parent {
            header["ownerSessionId"] = parent.into();
        }
        header
    };
    made("sess_lead", serde_json::json!({ "agent": "lead", "newsEndedAt": 50 })).await;
    made("sess_middle", agent(Some("sess_lead"), 40, 40)).await;
    made("sess_ahead", agent(Some("sess_lead"), 60, 60)).await;
    made("sess_read", agent(Some("sess_middle"), 30, 30)).await;
    made("sess_unread", agent(Some("sess_middle"), 45, 45)).await;
    made("sess_unread_above", agent(Some("sess_ahead"), 30, 30)).await;
    made("sess_nobodys", agent(None, 30, 30)).await;
    made("sess_orphan", agent(Some("sess_gone"), 30, 30)).await;
    let (index, tokens) = (core.dir.path().join("index"), mixdog_rt::testing::tokens());
    let open = move |lane: &InLane<MaintenanceIo>| SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &index);
    let sessions = CoreTempSessions {
        lane: tokens.maintenance_io,
        index: Arc::new(on_lane(tokens.maintenance_io, &CancellationToken::new(), open).await.unwrap().unwrap()),
        held: Arc::new(Vec::new),
        directory: core.directory.clone(),
        exec: core.exec.clone(),
        terminal: core.terminal.clone(),
        ownership: Arc::new(MockOwnership::default()),
        earlier: Mutex::new(Some(Vec::new())),
    };
    assert_eq!(sessions.above("sess_read").await.unwrap().0, ["sess_middle", "sess_lead"]);
    for kept in ["sess_unread", "sess_unread_above", "sess_nobodys", "sess_orphan"] {
        assert!(sessions.above(kept).await.is_err(), "{kept}");
    }
    let top = async |id: &str| core.directory.top_conversation(&ThreadId::from(id)).await.map(|top| top.as_str().to_owned());
    for id in ["sess_read", "sess_middle", "sess_lead"] {
        assert_eq!(top(id).await.as_deref(), Some("sess_lead"), "{id}");
    }
    assert_eq!((top("sess_nobodys").await, top("sess_orphan").await), (None, None));
    assert!(!sessions.in_use("sess_read").await);
    // What an earlier core left running in its folder, whoever began it.
    let within = session_scratch_dir(core.dir.path(), "sess_read").unwrap().join("copy").display().to_string();
    *lock(&sessions.earlier) = Some(vec![(ThreadId::from("sess_lead"), std::process::id(), within)]);
    assert!(sessions.in_use("sess_read").await);
    assert!(sessions.in_use("sess_never_stored").await, "what waits in its queue is not known");
}

/// The running core's watch: anything written to the session's log and anything its terminal printed since it began refuses the
/// removal, though neither runs any more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_or_a_terminal_that_came_and_went_during_the_look_keeps_temp() {
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::ids::ConnectionId;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::service::DomainService as _;

    let Core { dir, _rig, directory, exec, terminal } = core();
    let id = ThreadId::from("sess_look");
    let watch = || CoreTemp::watch(&exec, &terminal, &directory, id.clone());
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

// ---- What lies beside TEMP of a finished sub-agent ------------------------------------------------------------------------

impl Rig {
    /// Lists session `id` and writes `names` beside its TEMP.
    fn beside(&self, id: &str, names: &[&str]) -> Vec<PathBuf> {
        lock(&self.sessions.ids).push(id.to_owned());
        names.iter().map(|name| write(&self.folder(id).join(name), 10)).collect()
    }

    fn answered(&self, id: &str, answer: &str) {
        lock(&self.sessions.answers).insert(id.to_owned(), Ok(vec!["Working on it.".into(), answer.to_owned()]));
    }

    /// The whole sweep a day and an hour from now; the bytes that went.
    async fn sweep_idle(&self) -> u64 {
        let pass = after(STANDING, DAY + HOUR);
        self.sweeper.sweep(false, &pass).await;
        self.sweeper.sweep_aside(false, &pass).await;
        pass.freed()
    }

    fn left(&self, id: &str) -> Vec<String> {
        fn files(dir: &Path, base: &Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    files(&path, base, found);
                } else if !path.ends_with(mixdog_tools::exec::TEMP_RECORD) {
                    found.push(path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"));
                }
            }
        }
        let mut found = Vec::new();
        files(&self.folder(id), &self.folder(id), &mut found);
        found.sort();
        found
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_a_finished_sub_agent_left_goes_after_a_day_of_rest() {
    let rig = Rig::new();
    rig.beside("agent_old", &["copy/src/main.rs", "data.json", "run.log"]);
    // Told apart from TEMP, and in use a moment ago.
    rig.temp_file("agent_new", "build", 0);
    write(&rig.folder("agent_new").join("copy/deep/lib.rs"), 10);
    let pass = after(STANDING, DAY - HOUR);
    rig.sweeper.sweep(false, &pass).await;
    rig.sweeper.sweep_aside(false, &pass).await;
    assert_eq!(pass.freed(), 0, "an hour short of a day");
    assert_eq!(rig.sweep_idle().await, 40);
    assert!(rig.left("agent_old").is_empty() && rig.left("agent_new").is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_or_an_entry_used_within_the_day_keeps_it() {
    let rig = Rig::new();
    rig.beside("agent_worked", &["copy/main.rs"]);
    lock(&rig.sessions.worked).insert("agent_worked".into(), SystemTime::now() + 2 * HOUR);
    let entries = rig.beside("agent_a", &["touched/deep/a.bin", "touched/b.bin", "idle/c.bin"]);
    std::fs::File::options().write(true).open(&entries[0]).unwrap().set_modified(SystemTime::now() + 2 * HOUR).unwrap();
    assert_eq!(rig.sweep_idle().await, 10);
    assert_eq!(rig.left("agent_worked"), ["copy/main.rs"]);
    assert_eq!(rig.left("agent_a"), ["touched/b.bin", "touched/deep/a.bin"], "the entry stays whole");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_entry_written_just_before_it_goes_stays() {
    let rig = Rig::new();
    let entries = rig.beside("agent_a", &["copy/deep/a.bin", "copy/b.bin", "idle.bin"]);
    lock(&rig.sessions.written_last).replace(entries[0].clone());
    assert_eq!(rig.sweep_idle().await, 10);
    assert_eq!(rig.left("agent_a"), ["copy/b.bin", "copy/deep/a.bin"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_an_answer_names_by_a_path_stays() {
    let rig = Rig::new();
    let names = [
        "shots/one.png",
        "shots/two.png",
        "deep/build/out.bin",
        "deep/build/obj.o",
        "phone/chat.png",
        "table.json",
        "table.json.bak",
        "src/kept.rs",
        "src/gone.rs",
        "캡처/화면 1.png",
        "캡처/화면 2.png",
        "glob/x_1.png",
        "word/a.bin",
        "quoted/b.bin",
        "encoded name/c.bin",
        "var/d.bin",
        "var/e.bin",
    ];
    rig.beside("agent_a", &names);
    let folder = rig.folder("agent_a");
    let (native, slashed) = (folder.display().to_string(), folder.display().to_string().replace('\\', "/"));
    rig.answered(
        "agent_a",
        &format!(
            "The shots are in `{native}{sep}shots{sep}`, the binary is {slashed}/DEEP/build/out.bin. Beside it `chat.png`; see `phone/chat.png`, table.json에 표. \
             {escaped}\\\\캡처\\\\화면 1.png and {slashed}/glob/x_*.png; src/kept.rs changed, other/src/gone.rs too, a word on word, `quoted`, \
             file:///{slashed}/encoded%20name/c.bin and $MIXDOG_SCRATCH/var/d.bin",
            sep = std::path::MAIN_SEPARATOR,
            escaped = native.replace('\\', "\\\\"),
        ),
    );
    rig.sweep_idle().await;
    let mut stay = vec![
        "shots/one.png",
        "shots/two.png",
        "deep/build/out.bin",
        "phone/chat.png",
        "table.json",
        "src/kept.rs",
        "캡처/화면 1.png",
        "glob/x_1.png",
        "quoted/b.bin",
        "encoded name/c.bin",
        "var/d.bin",
    ];
    stay.sort_unstable();
    assert_eq!(rig.left("agent_a"), stay);

    rig.beside("agent_all", &["a.bin", "b/c.bin"]);
    rig.answered("agent_all", &format!("All of it is in {}.", rig.folder("agent_all").display()));
    rig.beside("agent_temp", &["a.bin"]);
    rig.answered("agent_temp", &format!("It was in {}/t12ab/x.", rig.folder("agent_temp").display()));
    rig.sweep_idle().await;
    assert_eq!(rig.left("agent_all"), ["a.bin", "b/c.bin"], "the folder itself is named");
    assert!(rig.left("agent_temp").is_empty(), "a path to what is gone names nothing");
}

/// The user reads the answers of the conversations above, not the agent's own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_an_answer_above_names_by_a_path_stays() {
    let rig = Rig::new();
    let above = |id: &str, above: &[&str]| lock(&rig.sessions.above).insert(id.into(), above.iter().map(|&id| id.to_owned()).collect());
    let say = |id: &str, answers: Vec<String>| lock(&rig.sessions.answers).insert(id.into(), Ok(answers));
    for id in ["agent_a", "agent_b", "agent_mute", "agent_late"] {
        rig.beside(id, &["shots/one.png", "shots/two.png", "far.bin", "gone.bin"]);
    }
    above("agent_a", &["agent_lead", "sess_lead"]);
    above("agent_b", &["sess_lead"]);
    above("agent_mute", &["sess_mute"]);
    say("agent_lead", vec!["`shots/two.png` shows it.".into()]);
    let mut said = vec!["Nothing yet.".to_owned(); 5];
    said.insert(3, format!("See {}.", rig.folder("agent_a").join("shots").join("one.png").display()));
    said.push(format!("And {}/far.bin", rig.folder("agent_b").display().to_string().replace('\\', "/")));
    say("sess_lead", said);
    lock(&rig.sessions.answers).insert("sess_mute".into(), Err("unreadable".into()));
    say("sess_late", Vec::new());
    // Named after the look, before anything went, by one of two above it and by each kind of path.
    say("sess_first", vec!["One.".into()]);
    above("agent_late", &["sess_first", "sess_late"]);
    lock(&rig.sessions.ids).retain(|id| id == "agent_late");
    lock(&rig.sessions.comes).replace(("sess_first".into(), format!("Look at {}.", rig.folder("agent_late").join("gone.bin").display())));
    rig.sweep_idle().await;
    assert_eq!(rig.left("agent_late"), ["gone.bin"]);
    for (id, path) in [("agent_relative", "`shots/one.png`"), ("agent_var", "$MIXDOG_SCRATCH/shots/one.png")] {
        lock(&rig.sessions.ids).clear();
        rig.beside(id, &["shots/one.png", "shots/two.png"]);
        above(id, &["sess_first", "sess_late"]);
        lock(&rig.sessions.comes).replace(("sess_first".into(), format!("Look at {path}.")));
        rig.sweep_idle().await;
        assert_eq!(rig.left(id), ["shots/one.png"], "{path}");
    }
    *lock(&rig.sessions.ids) = ["agent_a", "agent_b", "agent_mute"].map(String::from).into();
    lock(&rig.sessions.portions).clear();
    rig.sweep_idle().await;
    assert_eq!(rig.left("agent_a"), ["shots/one.png", "shots/two.png"]);
    assert_eq!(rig.left("agent_b"), ["far.bin"]);
    assert_eq!(rig.left("agent_mute").len(), 4, "what cannot be read keeps all");
    let of_lead: Vec<u64> = lock(&rig.sessions.portions).iter().filter(|(id, _)| id == "sess_lead").map(|(_, from)| *from).collect();
    assert_eq!(of_lead[..4], [0, 2, 4, 6]);
    assert!(of_lead[4..].iter().all(|from| *from == 7), "read once for all below it: {of_lead:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn documents_stay_with_what_they_show_and_dumps_go() {
    let rig = Rig::new();
    rig.beside(
        "agent_a",
        &[
            "out/report.PDF",
            "out/plan.docx",
            "out/sheet.xlsx",
            "out/deck.pptx",
            "out/한글.hwpx",
            "dump/rows.csv",
            "dump/rows.json",
            "dump/run.log",
            "dump/all.txt",
        ],
    );
    rig.beside("agent_a", &["web/style/page.css", "web/pic.png", "web/other.png", "shared.png", "notes.md"]);
    std::fs::write(rig.folder("agent_a").join("web/index.html"), r#"<link href="style/page.css?v=2"><img src='./pic.png'><img src=../shared.png>"#).unwrap();
    rig.sweep_idle().await;
    let mut stay = vec![
        "out/report.PDF",
        "out/plan.docx",
        "out/sheet.xlsx",
        "out/deck.pptx",
        "out/한글.hwpx",
        "web/index.html",
        "web/style/page.css",
        "web/pic.png",
        "shared.png",
        "notes.md",
    ];
    stay.sort_unstable();
    assert_eq!(rig.left("agent_a"), stay);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_finished_agent_whose_report_was_read_and_whose_answers_can_be_is_cleared() {
    let rig = Rig::new();
    // `sess_*` stands for a main conversation, a task session, a bot and a group room: none is a sub-agent by its record.
    let ids = ["sess_main", "agent_unheard", "agent_busy", "agent_unreadable", "agent_mute", "agent_begins"];
    for id in ids {
        rig.beside(id, &["copy/a.bin"]);
    }
    lock(&rig.sessions.standing).insert("agent_unheard".into(), Standing::Agent { heard: false });
    rig.set_in_use("agent_busy", true);
    lock(&rig.sessions.unreadable).insert("agent_unreadable".into());
    lock(&rig.sessions.answers).insert("agent_mute".into(), Err("unreadable".into()));
    rig.sessions.command_begins.store(true, Ordering::SeqCst);
    assert_eq!(rig.sweep_idle().await, 0, "a command began after the look");
    rig.sessions.command_begins.store(false, Ordering::SeqCst);
    assert_eq!(rig.sweep_idle().await, 10);
    for id in ids {
        assert_eq!(rig.left(id).len(), usize::from(id != "agent_begins"), "{id}");
    }
    rig.set_in_use("agent_busy", false);
    rig.ownership.lose(FenceReason::LockLost);
    assert_eq!(rig.sweep_idle().await, 0, "another core owns the data folder");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_link_beside_temp_goes_and_what_it_leads_to_stays() {
    let rig = Rig::new();
    rig.beside("agent_a", &["copy/a.bin"]);
    let outside = write(&rig.dir.path().join("outside/theirs.txt"), 5);
    link_dir(outside.parent().unwrap(), &rig.folder("agent_a").join("copy").join("linked"));
    link_dir(outside.parent().unwrap(), &rig.folder("agent_a").join("linked"));
    // Nor is a link opened that is named as a page.
    link_dir(outside.parent().unwrap(), &rig.folder("agent_a").join("page.html"));
    // The scratch folder of an agent may itself be a link: nothing in it is looked at.
    lock(&rig.sessions.ids).push("agent_linked".into());
    link_dir(outside.parent().unwrap(), &rig.folder("agent_linked"));
    assert_eq!(rig.sweep_idle().await, 10);
    assert!(!rig.folder("agent_a").join("copy").exists() && !rig.folder("agent_a").join("linked").exists() && outside.exists());
    assert!(rig.folder("agent_a").join("page.html").symlink_metadata().is_ok());
}

/// A stop ends a look at once: nothing is judged by half of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_look_that_is_stopped_takes_nothing() {
    let rig = Rig::new();
    rig.beside("agent_a", &["a.bin"]);
    let (data, folder) = (rig.data(), rig.folder("agent_a"));
    let looked = move |lane: &InLane<MaintenanceIo>| {
        let stop = CancellationToken::new();
        let look = |stop: &CancellationToken| aside::plan(lane, &data, &folder, &[], SystemTime::now() + 2 * DAY, stop);
        let whole = look(&stop).is_some_and(|plan| plan.going.len() == 1);
        stop.cancel();
        (whole, look(&stop).is_none())
    };
    assert_eq!(on_lane(rig.sweeper.lane, &CancellationToken::new(), looked).await.unwrap(), (true, true));
}

/// A clearing stops when its minute's work is done and goes on with the next.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_was_left_of_a_clearing_goes_first() {
    let rig = Rig::new();
    rig.beside("agent_a", &["a.bin"]);
    let taken = write(&CommandTemp::ensure(&mixdog_fsio::Unlaned, &rig.folder("agent_a")).unwrap().taken_out().join("ab/b.bin"), 7);
    lock(&rig.sessions.worked).insert("agent_a".into(), SystemTime::now() + 2 * HOUR);
    let pass = after(STANDING, DAY + HOUR);
    rig.sweeper.aside_is_due(&["agent_a".into()]);
    rig.sweeper.sweep_aside(true, &pass).await;
    assert_eq!(pass.freed(), 7, "though the agent worked again");
    assert!(!taken.exists());
    assert_eq!(rig.left("agent_a"), ["a.bin"]);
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
