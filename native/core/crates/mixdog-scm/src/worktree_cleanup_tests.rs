//! The automatic cleanup over real repositories: what it takes, what it must never take, and the
//! checkout made again when the conversation goes on. Time passes by the pass's own `now`.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "tests build their fixture repositories on the test thread")]

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;
use crate::golden_tests::FIRST;
use crate::golden_tests::SECOND;
use crate::golden_tests::git;
use crate::golden_tests::link_dir;
use crate::golden_tests::managed_worktrees;
use crate::golden_tests::rev;
use crate::golden_tests::scm;
use crate::worktree::errors;
use crate::worktree::idle::FolderUsers;
use crate::worktree::maintenance::CleanupOptions;
use crate::worktree::maintenance::SessionActivity;
use crate::worktree::maintenance::SessionSource;
use crate::worktree::maintenance::ShellJob;
use crate::worktree::manager::CreateRequest;
use crate::worktree::manager::Worktrees;
use crate::worktree::now_ms;
use crate::worktree::ownership::Owner;
use crate::worktree::registry::WorktreeRecord;
use crate::worktree::restore::Checkout;
use crate::worktree::settings::WorktreeSettings;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
/// Over the size a reproducible folder must have.
const LARGE: u64 = 100_000_001;

type Entered = Box<dyn FnOnce(&Path) + Send>;

/// The session layer's answer to "who works in this folder".
#[derive(Default)]
struct Users {
    busy: AtomicBool,
    /// Runs as the folder is taken: what happens between the choice and the removal.
    entered: Mutex<Option<Entered>>,
}

#[async_trait::async_trait]
impl FolderUsers for Users {
    async fn hold(&self, folder: &Path) -> Result<Box<dyn Send>, ScmFailure> {
        if let Some(entered) = self.entered.lock().unwrap().take() {
            entered(folder);
        }
        if self.busy.load(Ordering::SeqCst) {
            return Err(errors::busy_with("folder-in-use", None, None, None));
        }
        Ok(Box::new(()))
    }
}

#[derive(Default)]
struct Known {
    stored: HashSet<String>,
    favorites: Option<HashSet<String>>,
    activity: HashMap<String, i64>,
    jobs: Vec<ShellJob>,
}

/// The stored sessions, all of them open in this process.
#[derive(Default)]
struct Sessions(Mutex<Known>);

#[async_trait::async_trait]
impl SessionSource for Sessions {
    async fn stored_session_ids(&self) -> Result<HashSet<String>, ScmFailure> {
        Ok(self.0.lock().unwrap().stored.clone())
    }
    async fn favorites(&self) -> Option<HashSet<String>> {
        self.0.lock().unwrap().favorites.clone()
    }
    async fn archived(&self) -> Option<HashSet<String>> {
        None
    }
    async fn activity(&self, ids: &[String]) -> HashMap<String, SessionActivity> {
        let known = self.0.lock().unwrap();
        ids.iter().filter_map(|id| known.activity.get(id).map(|at| (id.clone(), SessionActivity { last_active_at: Some(*at), title: None }))).collect()
    }
    async fn running_jobs(&self) -> Result<Vec<ShellJob>, ScmFailure> {
        Ok(self.0.lock().unwrap().jobs.clone())
    }
}

struct World {
    _guard: tempfile::TempDir,
    data: tempfile::TempDir,
    repo: PathBuf,
    worktrees: Worktrees,
    users: Arc<Users>,
    known: Arc<Sessions>,
    cancel: CancellationToken,
    began: i64,
}

fn owner(session: &str) -> Owner {
    Owner { session_id: session.into(), runtime_token: "this-run".into(), pid: Some(std::process::id()) }
}

/// One ready worktree of each `(session, name)`, every session stored, open here and holding its lease.
async fn world<const N: usize>(owners: [(&str, &str); N]) -> (World, [WorktreeRecord; N]) {
    let (guard, data, repo, worktrees, records, cancel) = managed_worktrees(owners).await;
    let users = Arc::new(Users::default());
    worktrees.set_folder_users(users.clone());
    for ((session, _), record) in owners.iter().zip(&records) {
        worktrees.claim_owner(&record.id, owner(session), &cancel).await.unwrap();
    }
    let stored = owners.iter().map(|(session, _)| (*session).to_owned()).collect();
    let known = Arc::new(Sessions(Mutex::new(Known { stored, favorites: Some(HashSet::new()), ..Known::default() })));
    (World { _guard: guard, data, repo, worktrees, users, known, cancel, began: now_ms() }, records)
}

impl World {
    fn know(&self, change: impl FnOnce(&mut Known)) {
        change(&mut self.known.0.lock().unwrap());
    }

    fn sessions(&self) -> Arc<dyn SessionSource> {
        self.known.clone()
    }

    fn at(&self, later: i64) -> CleanupOptions {
        let live = self.known.0.lock().unwrap().stored.clone();
        let open = live.clone();
        CleanupOptions {
            live,
            current_live: Arc::new(move || open.clone()),
            now: self.began + later,
            settings: Some(WorktreeSettings::default()),
            // A slow git status on a loaded machine is not what these tests are about.
            final_check_timeout: Some(std::time::Duration::from_secs(3600)),
            ..CleanupOptions::default()
        }
    }

    async fn pass(&self, later: i64) -> Value {
        self.worktrees.run_worktree_cleanup(&self.sessions(), &self.at(later), &self.cancel).await.unwrap()
    }

    async fn turn(&self, cwd: &Path, session: &str) -> Result<Checkout, ScmFailure> {
        self.worktrees.checkout_for_turn(cwd, &owner(session), &self.cancel).await
    }

    async fn record(&self, id: &str) -> Option<WorktreeRecord> {
        self.worktrees.record(&self.cancel, id).await.unwrap()
    }

    fn ignore(&self, patterns: &str) {
        std::fs::create_dir_all(self.repo.join(".git/info")).unwrap();
        std::fs::write(self.repo.join(".git/info/exclude"), patterns).unwrap();
    }

    fn registered(&self) -> usize {
        git(&self.repo, &["worktree", "list", "--porcelain"]).lines().filter(|line| line.starts_with("worktree ")).count()
    }
}

fn restored(checkout: Checkout) -> WorktreeRecord {
    match checkout {
        Checkout::Restored(record) => *record,
        other => panic!("not made again: {other:?}"),
    }
}

/// A file of `bytes` that takes no time to write.
fn sized(path: &Path, bytes: u64) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::File::create(path).unwrap().set_len(bytes).unwrap();
}

fn commit(at: &Path, message: &str) {
    git(at, &["add", "-A"]);
    git(at, &["commit", "-q", "--allow-empty", "-m", message]);
}

/// Rule 1 and 2: after a day the checkout of an open conversation goes, its branch stays, and the next turn finds it again.
#[tokio::test]
async fn an_idle_merged_worktree_of_an_open_conversation_goes_and_comes_back_on_its_next_turn() {
    let (world, [first]) = world([FIRST]).await;
    let path = PathBuf::from(&first.path);
    let (branch, head) = (first.branch.clone().unwrap(), rev(&path, "HEAD"));
    assert_eq!(world.pass(23 * HOUR).await["removed"], json!([]));
    assert_eq!(world.turn(&path, "s1").await.unwrap(), Checkout::Ready);

    let report = world.pass(25 * HOUR).await;
    assert_eq!(report["removed"], json!([first.id]), "{report}");
    assert!(!path.exists());
    assert!(world.record(&first.id).await.is_none());
    assert_eq!(rev(&world.repo, &format!("refs/heads/{branch}")), head, "the branch stays");
    assert_eq!(world.registered(), 1, "git knows only the project folder");

    // Its name and folder are not given to another conversation meanwhile.
    let request = CreateRequest {
        project_path: world.repo.clone(),
        session_id: "s9".into(),
        tx_id: "t-again".into(),
        name_hint: FIRST.1.into(),
        ..CreateRequest::default()
    };
    let other = world.worktrees.create(request, &world.cancel).await.unwrap();
    assert_ne!((&other.id, &other.path), (&first.id, &first.path));

    let made = restored(world.turn(&path, "s1").await.unwrap());
    assert_eq!((&made.id, &made.path, made.state.as_str()), (&first.id, &first.path, "ready"));
    assert_eq!((rev(&path, "HEAD"), git(&path, &["symbolic-ref", "--short", "HEAD"])), (head, branch));
    assert_eq!(git(&path, &["status", "--porcelain"]), "");
    assert_eq!(made.extra["setup"]["pending"], true, "its dependencies are prepared as a new worktree's");
    assert_eq!(world.record(&first.id).await.as_ref(), Some(&made));
    assert_eq!(world.turn(&path, "s1").await.unwrap(), Checkout::Ready);
}

/// The working folder, the links and the installed packages of the checkout come back with it; what a link names is not touched.
#[tokio::test]
async fn a_restored_checkout_has_its_folder_links_and_dependency_setup_again() {
    let (world, []) = world([]).await;
    std::fs::create_dir_all(world.repo.join("app")).unwrap();
    std::fs::write(world.repo.join("app/package.json"), "{}").unwrap();
    std::fs::write(world.repo.join("app/package-lock.json"), "{}").unwrap();
    commit(&world.repo, "app");
    world.ignore("node_modules/\nshared\n");
    let request = CreateRequest {
        project_path: world.repo.join("app"),
        session_id: "s1".into(),
        tx_id: "t-app".into(),
        name_hint: "app".into(),
        ..CreateRequest::default()
    };
    let entry = world.worktrees.create(request, &world.cancel).await.unwrap();
    world.know(|known| {
        known.stored.insert("s1".into());
    });
    let (path, cwd) = (PathBuf::from(&entry.path), PathBuf::from(&entry.path).join("app"));
    sized(&cwd.join("node_modules/pkg/index.js"), 10);
    let elsewhere = world.data.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("kept.txt"), "kept").unwrap();
    link_dir(&elsewhere, &path.join("shared"));

    let report = world.pass(25 * HOUR).await;
    assert_eq!(report["removed"], json!([entry.id]), "{report}");
    assert_eq!(std::fs::read_to_string(elsewhere.join("kept.txt")).unwrap(), "kept", "only the link went");

    let made = restored(world.turn(&cwd, "s1").await.unwrap());
    assert!(cwd.join("package.json").exists());
    assert_eq!(std::fs::read_to_string(path.join("shared/kept.txt")).unwrap(), "kept");
    assert_eq!((&made.extra["setup"]["pending"], &made.extra["setup"]["reinstall"]), (&json!(true), &json!(["node_modules"])));
}

/// Beyond three of a repository an hour is enough: the longest idle one goes, and only as many as there are too many.
#[tokio::test]
async fn the_longest_idle_of_more_than_three_goes_after_an_hour() {
    let (world, [first, second, third, fourth]) = world([FIRST, SECOND, ("s3", "third"), ("s4", "fourth")]).await;
    let began = world.began;
    world.know(|known| {
        known.activity = [("s1", 30), ("s2", 20), ("s3", 40), ("s4", 50)].map(|(id, at)| (id.to_owned(), began + at * MINUTE)).into();
    });
    assert_eq!(world.pass(75 * MINUTE).await["removed"], json!([]), "none has been idle for an hour");
    let report = world.pass(3 * HOUR).await;
    assert_eq!(report["removed"], json!([second.id]), "{report}");
    assert!([&first, &third, &fourth].iter().all(|kept| Path::new(&kept.path).exists()));
}

/// Rules 1 and 3: whatever may be work, and every use, keeps the checkout. Each case is undone again, and the checkout that was
/// kept through all of them goes at the end.
#[tokio::test]
async fn work_doubt_and_use_keep_an_idle_worktree() {
    let (world, [first]) = world([FIRST]).await;
    let path = PathBuf::from(&first.path);
    let kept = async |why: &str| {
        let report = world.pass(30 * DAY).await;
        assert_eq!(report["removed"], json!([]), "{why}: {report}");
        assert!(path.join("a.txt").exists() && path.join(".git").exists(), "{why}");
        assert_eq!(world.record(&first.id).await.unwrap().state, "ready", "{why}");
    };
    world.ignore("cache/\nprivate/\n");
    let tracked = std::fs::read(path.join("a.txt")).unwrap();

    std::fs::write(path.join("note.txt"), "mine").unwrap();
    kept("an untracked file").await;
    std::fs::remove_file(path.join("note.txt")).unwrap();

    std::fs::write(path.join("a.txt"), "edited\n").unwrap();
    kept("an uncommitted edit").await;
    for flag in ["assume-unchanged", "skip-worktree"] {
        git(&path, &["update-index", &format!("--{flag}"), "a.txt"]);
        assert_eq!(git(&path, &["status", "--porcelain"]), "", "git hides the edit");
        kept(flag).await;
        git(&path, &["update-index", &format!("--no-{flag}"), "a.txt"]);
    }
    std::fs::write(path.join("a.txt"), &tracked).unwrap();
    git(&path, &["update-index", "-q", "--refresh"]);

    std::fs::create_dir_all(path.join("private")).unwrap();
    std::fs::write(path.join("private/notes.txt"), "mine").unwrap();
    kept("an ignored folder of unknown content").await;
    std::fs::remove_dir_all(path.join("private")).unwrap();

    std::fs::create_dir_all(path.join("cache/nested")).unwrap();
    std::fs::write(path.join("cache/CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55\n").unwrap();
    git(&path.join("cache/nested"), &["init", "-q"]);
    kept("a repository inside a build cache").await;
    std::fs::remove_dir_all(path.join("cache/nested")).unwrap();

    git(&path, &["checkout", "-q", "--detach"]);
    kept("a detached checkout").await;
    git(&path, &["checkout", "-q", first.branch.as_deref().unwrap()]);

    let link = std::fs::read(path.join(".git")).unwrap();
    std::fs::write(path.join(".git"), "gitdir: /nowhere/at/all\n").unwrap();
    kept("a checkout git cannot read").await;
    std::fs::write(path.join(".git"), link).unwrap();

    world.users.busy.store(true, Ordering::SeqCst);
    kept("a turn, command or terminal in it").await;
    world.users.busy.store(false, Ordering::SeqCst);

    world.know(|known| known.jobs = vec![ShellJob { cwd: Some(path.join("src").to_string_lossy().into_owned()), owner_session_id: None }]);
    kept("a background job in it").await;
    world.know(|known| known.jobs.clear());

    world.know(|known| known.favorites = Some(["s1".to_owned()].into()));
    kept("a favorite").await;
    world.know(|known| known.favorites = None);
    kept("favorites nobody can tell").await;
    world.know(|known| known.favorites = Some(HashSet::new()));

    let used = world.began + 30 * DAY - 30 * MINUTE;
    world.know(|known| known.activity = [("s1".to_owned(), used)].into());
    kept("a turn half an hour ago").await;
    world.know(|known| known.activity.clear());

    let guest = Owner { session_id: "guest".into(), runtime_token: "rt".into(), pid: None };
    world.worktrees.claim_owner(&first.id, guest, &world.cancel).await.unwrap();
    kept("a checkout two conversations share").await;
    world.worktrees.forget_shared_worktree_session("guest", &world.cancel).await.unwrap();

    let mut off = world.at(30 * DAY);
    off.settings = Some(WorktreeSettings { auto_cleanup: false, ..WorktreeSettings::default() });
    let report = world.worktrees.run_worktree_cleanup(&world.sessions(), &off, &world.cancel).await.unwrap();
    assert_eq!(report["removed"], json!([]), "cleanup turned off");

    let before = rev(&path, "HEAD");
    std::fs::write(path.join("a.txt"), "work\n").unwrap();
    commit(&path, "work");
    kept("commits the target lacks").await;
    git(&path, &["reset", "-q", "--hard", &before]);

    // What another core of the same data directory runs in it keeps it too.
    let mut elsewhere = std::process::Command::new(if cfg!(windows) { "ping" } else { "sleep" })
        .args(if cfg!(windows) { &["-n", "600", "127.0.0.1"][..] } else { &["600"][..] })
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    world.worktrees.release_owner(&first.id, owner("s1"), false, &world.cancel).await.unwrap();
    let other_core = Owner { session_id: "s1".into(), runtime_token: "other-run".into(), pid: Some(elsewhere.id()) };
    world.worktrees.claim_owner(&first.id, other_core.clone(), &world.cancel).await.unwrap();
    kept("an owner in another core").await;
    elsewhere.kill().unwrap();
    elsewhere.wait().unwrap();

    let report = world.pass(30 * DAY).await;
    assert_eq!(report["removed"], json!([first.id]), "nothing keeps it any more: {report}");
}

/// Rule 6: the checkout is checked again once it is held, so what came between the choice and the removal keeps it.
#[tokio::test]
async fn work_that_arrives_as_the_folder_is_taken_keeps_it() {
    let (world, [first]) = world([FIRST]).await;
    let path = PathBuf::from(&first.path);
    *world.users.entered.lock().unwrap() = Some(Box::new(|folder| std::fs::write(folder.join("src/new.mjs"), "mine").unwrap()));
    let report = world.pass(25 * HOUR).await;
    assert!(world.users.entered.lock().unwrap().is_none(), "the removal got as far as taking the folder");
    assert_eq!(report["removed"], json!([]), "{report}");
    assert!(report["kept"].as_array().unwrap().iter().any(|kept| kept["reason"] == "dirty"), "{report}");
    assert_eq!(std::fs::read_to_string(path.join("src/new.mjs")).unwrap(), "mine");
    assert_eq!(world.record(&first.id).await.unwrap().state, "ready");
}

/// Rule 2: a checkout that would not be the one removed is refused, says why, and is not half made; the entry stays for a retry.
#[tokio::test]
async fn a_checkout_that_cannot_come_back_as_it_was_is_refused_and_none_is_made() {
    let (world, [first, second]) = world([FIRST, SECOND]).await;
    let path = PathBuf::from(&first.path);
    let (branch, head) = (first.branch.clone().unwrap(), rev(&path, "HEAD"));
    let refused = async |cwd: &Path, session: &str, why: &str| {
        let failure = world.turn(cwd, session).await.unwrap_err();
        assert_eq!(failure.code(), Some(errors::WORKTREE_MISSING), "{failure}");
        assert!(failure.message().unwrap_or("").contains(why), "{failure}");
        assert!(!cwd.exists());
    };
    // The user deleted this one's folder; only the other is Mixdog's own doing.
    std::fs::remove_dir_all(&second.path).unwrap();
    let report = world.pass(25 * HOUR).await;
    assert_eq!(report["removed"], json!([first.id]), "{report}");
    refused(Path::new(&second.path), "s2", "deleted outside Mixdog").await;

    git(&world.repo, &["branch", "-D", &branch]);
    refused(&path, "s1", "no longer exists").await;
    commit(&world.repo, "later");
    git(&world.repo, &["branch", &branch]);
    refused(&path, "s1", "moved to another commit").await;
    git(&world.repo, &["branch", "-f", &branch, &head]);
    let side = world.data.path().join("side");
    git(&world.repo, &["worktree", "add", "-q", side.to_str().unwrap(), &branch]);
    refused(&path, "s1", "checked out at").await;
    git(&world.repo, &["worktree", "remove", side.to_str().unwrap()]);
    let away = world.repo.with_file_name("away");
    std::fs::rename(&world.repo, &away).unwrap();
    refused(&path, "s1", "repository no longer exists").await;
    std::fs::rename(&away, &world.repo).unwrap();

    restored(world.turn(&path, "s1").await.unwrap());
    assert_eq!(rev(&path, "HEAD"), head);
}

/// An attempt that stopped half way is discarded, not mistaken for the checkout, and never costs the branch.
#[tokio::test]
async fn a_removal_or_restore_that_stopped_half_way_ends_well() {
    let (world, [first]) = world([FIRST]).await;
    let path = PathBuf::from(&first.path);
    let (branch, head) = (first.branch.clone().unwrap(), rev(&path, "HEAD"));
    // The folder went, the record did not.
    let mut record = world.record(&first.id).await.unwrap();
    record.state = "deleting".into();
    let retire = json!({ "branch": branch, "head": head, "installed": [], "links": [] });
    record.extra.insert("deleting".into(), json!({ "automatic": true, "preserveBranch": true, "headCommit": head, "remaining": [], "retire": retire }));
    world.worktrees.put_record(&world.cancel, record).await.unwrap();
    std::fs::rename(&path, world.data.path().join("moved-away")).unwrap();
    restored(world.turn(&path, "s1").await.unwrap());

    // The restore made a checkout and stopped before it was whole.
    assert_eq!(world.pass(2 * DAY).await["removed"], json!([first.id]));
    let mut half = world.worktrees.retired_of_session("s1", &world.cancel).await.unwrap().unwrap();
    half.restoring = true;
    world.worktrees.with_registry(&world.cancel, move |registry| registry.put_retired(half)).await.unwrap();
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("half.txt"), "half").unwrap();
    restored(world.turn(&path, "s1").await.unwrap());
    assert!(!path.join("half.txt").exists());
    assert_eq!(rev(&world.repo, &format!("refs/heads/{branch}")), head);
}

/// Rule 3: a worktree with work in it keeps everything but the large folders an install or a build brings back.
#[tokio::test]
async fn a_week_idle_worktree_with_work_loses_only_its_large_reproducible_folders() {
    let (world, [first]) = world([FIRST]).await;
    let path = PathBuf::from(&first.path);
    world.ignore("node_modules/\ntarget/\ndata/\n");
    for dir in ["", "small", "edited"] {
        std::fs::create_dir_all(path.join(dir)).unwrap();
        std::fs::write(path.join(dir).join("package.json"), "{}").unwrap();
        std::fs::write(path.join(dir).join("package-lock.json"), "{}").unwrap();
    }
    commit(&path, "work");
    std::fs::write(path.join("edited/package-lock.json"), "{ }").unwrap();
    std::fs::write(path.join("draft.txt"), "mine").unwrap();
    sized(&path.join("node_modules/pkg/index.js"), LARGE);
    sized(&path.join("small/node_modules/pkg/index.js"), 10);
    sized(&path.join("edited/node_modules/pkg/index.js"), LARGE);
    sized(&path.join("target/debug/app"), LARGE);
    std::fs::write(path.join("target/CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55\n").unwrap();
    sized(&path.join("data/model.bin"), LARGE);

    assert_eq!(world.pass(6 * DAY).await["reproducible"], json!([]));
    world.users.busy.store(true, Ordering::SeqCst);
    assert_eq!(world.pass(8 * DAY).await["reproducible"], json!([]), "something works in it");
    world.users.busy.store(false, Ordering::SeqCst);

    let freed = world.worktrees.freed_bytes();
    let report = world.pass(8 * DAY).await;
    assert_eq!(report["removed"], json!([]), "{report}");
    assert_eq!(report["reproducible"], json!([{ "id": first.id, "folders": ["node_modules", "target"] }]), "{report}");
    assert!(world.worktrees.freed_bytes() - freed >= 2 * LARGE);
    assert!(!path.join("node_modules").exists() && !path.join("target").exists());
    for stays in ["small/node_modules/pkg/index.js", "edited/node_modules/pkg/index.js", "data/model.bin", "draft.txt", "a.txt"] {
        assert!(path.join(stays).exists(), "{stays}");
    }
    let record = world.record(&first.id).await.unwrap();
    assert_eq!(
        (record.state.as_str(), &record.extra["setup"]["pending"], &record.extra["setup"]["reinstall"]),
        ("ready", &json!(true), &json!(["node_modules"]))
    );
}

/// Rule 4: what blocks a removal is named, the checkout stays usable, and a later pass finishes it.
#[cfg(windows)]
#[tokio::test]
async fn a_blocked_removal_names_the_blocker_and_is_finished_later() {
    use std::os::windows::fs::OpenOptionsExt;
    let (world, [first]) = world([FIRST]).await;
    let path = PathBuf::from(&first.path);
    // Another program reads a file of it, without letting it be renamed or deleted.
    let held = Arc::new(Mutex::new(None));
    let keeps = held.clone();
    *world.users.entered.lock().unwrap() =
        Some(Box::new(move |folder| *keeps.lock().unwrap() = Some(std::fs::File::options().read(true).share_mode(1).open(folder.join("src/b.mjs")).unwrap())));
    let report = world.pass(25 * HOUR).await;
    assert!(held.lock().unwrap().is_some());
    let kept = &report["kept"][0];
    assert_eq!((&report["removed"], &kept["reason"]), (&json!([]), &json!("incomplete")), "{report}");
    assert!(!kept["remaining"][0]["error"].as_str().unwrap().is_empty(), "{report}");
    assert_eq!(world.record(&first.id).await.unwrap().state, "ready");
    assert!(path.join("a.txt").exists() && path.join("src/b.mjs").exists(), "all of it is still there");
    held.lock().unwrap().take();
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([first.id]));
}

/// A snapshot goes with the turn that made it, its conversation being open or not.
#[tokio::test]
async fn a_snapshot_of_an_ended_turn_goes_although_its_conversation_is_open() {
    let (world, []) = world([]).await;
    let holder = owner("s1");
    world.know(|known| {
        known.stored.insert("s1".into());
    });
    let made = world.worktrees.create_turn_snapshot(&holder, &world.repo, "HEAD", "tx-1", false, &world.cancel).await.unwrap();
    let path = PathBuf::from(made["path"].as_str().unwrap());
    world.pass(DAY).await;
    assert!(path.exists(), "its turn still runs");
    // Nobody remembers the turn: the core that ran it is a later one now.
    let later = Worktrees::new(scm(), world.data.path().to_path_buf());
    later.set_folder_users(world.users.clone());
    let report = later.run_worktree_cleanup(&world.sessions(), &world.at(DAY), &world.cancel).await.unwrap();
    assert_eq!(report["removed"], json!([made["id"]]), "{report}");
    assert!(!path.exists());
}

/// Rule 7: one idle hour is enough for both, and the answer is what the volume got back.
#[tokio::test]
async fn a_full_volume_gets_back_what_one_idle_hour_frees() {
    let (world, [first, second]) = world([FIRST, SECOND]).await;
    let (clean, work) = (PathBuf::from(&first.path), PathBuf::from(&second.path));
    world.ignore("target/\n");
    std::fs::write(work.join("draft.txt"), "mine").unwrap();
    for target in [clean.join("target"), work.join("target")] {
        sized(&target.join("app"), LARGE);
        std::fs::write(target.join("CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55\n").unwrap();
    }
    let reclaim = async |later: i64| world.worktrees.reclaim_idle_worktrees(&world.sessions(), &world.at(later), &world.cancel).await.unwrap();
    assert_eq!(reclaim(50 * MINUTE).await, 0);
    let freed = reclaim(2 * HOUR).await;
    assert!((2 * LARGE..2 * LARGE + 1_000_000).contains(&freed), "{freed}");
    assert!(!clean.exists() && work.join("draft.txt").exists() && !work.join("target").exists());
}

/// A deleted conversation is not kept a checkout for: with branches kept, only the entry goes.
#[tokio::test]
async fn a_deleted_conversation_is_not_kept_a_checkout_for() {
    let (world, [first]) = world([FIRST]).await;
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([first.id]));
    assert!(world.worktrees.retired_of_session("s1", &world.cancel).await.unwrap().is_some());
    world.know(|known| known.stored.clear());
    world.pass(26 * HOUR).await;
    assert!(world.worktrees.retired_of_session("s1", &world.cancel).await.unwrap().is_none());
}
