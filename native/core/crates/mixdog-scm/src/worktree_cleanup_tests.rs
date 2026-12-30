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
use crate::worktree::maintenance::SessionPlace;
use crate::worktree::maintenance::SessionSource;
use crate::worktree::maintenance::ShellJob;
use crate::worktree::manager::CreateRequest;
use crate::worktree::manager::Worktrees;
use crate::worktree::now_ms;
use crate::worktree::ownership::Owner;
use crate::worktree::registry::WorktreeRecord;
use crate::worktree::removal::Idle;
use crate::worktree::removal::RemoveRequest;
use crate::worktree::removal::RootCleanup;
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
    /// A terminal stands idle in the folder.
    terminal: AtomicBool,
    /// Runs as the folder is taken: what happens between the choice and the removal.
    entered: Mutex<Option<Entered>>,
    /// Runs as the terminals of the folder are closed.
    closing: Mutex<Option<Entered>>,
}

#[async_trait::async_trait]
impl RootCleanup for Users {
    fn name(&self) -> &str {
        "terminals"
    }
    async fn run(&self, root: &Path, _: &str) -> Result<(), String> {
        if let Some(closing) = self.closing.lock().unwrap().take() {
            closing(root);
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl FolderUsers for Users {
    async fn hold(&self, folder: &Path, by_user: bool) -> Result<Box<dyn Send>, ScmFailure> {
        if let Some(entered) = self.entered.lock().unwrap().take() {
            entered(folder);
        }
        if self.busy.load(Ordering::SeqCst) || self.terminal.load(Ordering::SeqCst) && !by_user {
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
    /// The worktree each session is bound to.
    bound: HashMap<String, String>,
    /// An agent's folder and when it last worked there.
    agent: Option<(String, i64)>,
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
    async fn places(&self) -> Result<Vec<SessionPlace>, ScmFailure> {
        let known = self.0.lock().unwrap();
        let place = |id: &String| SessionPlace {
            id: id.clone(),
            worktree_id: known.bound.get(id).cloned(),
            last_active_at: known.activity.get(id).copied().unwrap_or(0),
            ..SessionPlace::default()
        };
        let agent = known.agent.clone().map(|(cwd, at)| SessionPlace { id: "agent".into(), cwd: Some(cwd), last_active_at: at, ..SessionPlace::default() });
        Ok(known.stored.iter().map(place).chain(agent).collect())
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

/// One ready worktree of each `(session, name)`, every session stored, open here, bound to it and holding its lease.
async fn world<const N: usize>(owners: [(&str, &str); N]) -> (World, [WorktreeRecord; N]) {
    let (guard, data, repo, worktrees, records, cancel) = managed_worktrees(owners).await;
    let users = Arc::new(Users::default());
    let worktrees = worktrees.with_root_cleanup(users.clone());
    worktrees.set_folder_users(users.clone());
    for ((session, _), record) in owners.iter().zip(&records) {
        worktrees.claim_owner(&record.id, owner(session), &cancel).await.unwrap();
    }
    let stored = owners.iter().map(|(session, _)| (*session).to_owned()).collect();
    let bound = owners.iter().zip(&records).map(|((session, _), record)| ((*session).to_owned(), record.id.clone())).collect();
    let known = Arc::new(Sessions(Mutex::new(Known { stored, bound, favorites: Some(HashSet::new()), ..Known::default() })));
    let world = World { _guard: guard, data, repo, worktrees, users, known, cancel, began: now_ms() };
    // The notice before the first removal was given long ago.
    std::fs::create_dir_all(world.store()).unwrap();
    std::fs::write(world.store().join("first-cleanup.json"), r#"{"toldAt":0,"rule":2}"#).unwrap();
    (world, records)
}

impl World {
    fn know(&self, change: impl FnOnce(&mut Known)) {
        change(&mut self.known.0.lock().unwrap());
    }

    fn sessions(&self) -> Arc<dyn SessionSource> {
        self.known.clone()
    }

    fn store(&self) -> PathBuf {
        self.data.path().join("worktrees-v1")
    }

    /// Changes `retired.json` as another process would leave it.
    fn edit_retired(&self, change: impl FnOnce(&mut Vec<Value>)) {
        let file = self.store().join("retired.json");
        let mut document: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        change(document["entries"].as_array_mut().unwrap());
        std::fs::write(file, document.to_string()).unwrap();
    }

    /// What the trash of the only repository still holds.
    fn trash(&self) -> usize {
        let roots = std::fs::read_dir(self.store()).unwrap().flatten();
        roots.filter_map(|root| std::fs::read_dir(root.path().join(".trash")).ok()).map(Iterator::count).sum()
    }

    /// Another conversation got a checkout at `path`, its record in `state`: what 1.5.9 does, which knows no retired ones.
    async fn given_to_another(&self, path: &Path, record: &WorktreeRecord, state: &str) -> WorktreeRecord {
        git(&self.repo, &["worktree", "add", "-q", "-b", "theirs", path.to_str().unwrap()]);
        std::fs::write(path.join("mine.txt"), "mine").unwrap();
        let theirs = WorktreeRecord { owner_session_id: Some("s9".into()), state: state.into(), branch: Some("theirs".into()), ..record.clone() };
        self.worktrees.put_record(&self.cancel, theirs.clone()).await.unwrap();
        theirs
    }

    fn at(&self, later: i64) -> CleanupOptions {
        let live = self.known.0.lock().unwrap().stored.clone();
        let open = live.clone();
        CleanupOptions {
            live,
            current_live: Arc::new(move || open.clone()),
            now: self.began + later,
            settings: Some(a_day()),
            // A slow git status on a loaded machine is not what these tests are about.
            final_check_timeout: Some(std::time::Duration::from_secs(3600)),
            ..CleanupOptions::default()
        }
    }

    async fn pass(&self, later: i64) -> Value {
        self.worktrees.run_worktree_cleanup(&self.sessions(), &self.at(later), &self.cancel).await.unwrap()
    }

    /// What a person who cleans up gets.
    async fn clean_up_now(&self, later: i64) -> Value {
        let options = CleanupOptions { explicit: true, ..self.at(later) };
        self.worktrees.run_worktree_cleanup(&self.sessions(), &options, &self.cancel).await.unwrap()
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

    /// From now on the volume of the data folder has too little room, or plenty.
    fn volume(&self, low: bool) {
        volume(self.data.path(), low);
    }

    /// A folder an earlier removal of `record` left in the trash, with a file of `bytes`.
    fn left(&self, record: &WorktreeRecord, bytes: u64) -> PathBuf {
        let left = Path::new(&record.path).with_file_name(".trash").join(format!("{}-1-1790000000000-0", record.id));
        sized(&left.join("built"), bytes);
        left
    }
}

fn volume(data: &Path, low: bool) {
    let gib = mixdog_fsio::space::GIB;
    mixdog_fsio::space::testing::set_space(data, Some(mixdog_fsio::space::Space { free: if low { gib } else { 500 * gib }, total: 1000 * gib }));
}

fn restored(checkout: Checkout) -> WorktreeRecord {
    match checkout {
        Checkout::Restored(record) => *record,
        other => panic!("not made again: {other:?}"),
    }
}

/// The mark a tool leaves in a cache folder it can fill again.
fn tag_as_cache(folder: &Path) {
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(folder.join("CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55\n").unwrap();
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

/// A worktree of the stored conversation `s1`, made once the project has local files.
fn env_request(world: &World) -> CreateRequest {
    world.know(|known| {
        known.stored.insert("s1".into());
    });
    CreateRequest { project_path: world.repo.clone(), session_id: "s1".into(), tx_id: "t".into(), name_hint: "env".into(), ..CreateRequest::default() }
}

/// The shortest choice of the settings.
fn a_day() -> WorktreeSettings {
    WorktreeSettings { unused_days: 1, ..WorktreeSettings::default() }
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

/// Above the limit in all, a day without a use is what it takes, the longest idle goes first, and one with work in it neither goes
/// nor makes another go.
#[tokio::test]
async fn above_the_limit_the_longest_idle_clean_one_goes_after_a_day() {
    let (world, [first, second, third]) = world([FIRST, SECOND, ("s3", "third")]).await;
    std::fs::write(Path::new(&third.path).join("draft.txt"), "mine").unwrap();
    let began = world.began;
    world.know(|known| {
        known.activity = [("s1", 30), ("s2", 20), ("s3", 10)].map(|(id, at)| (id.to_owned(), began + at * MINUTE)).into();
    });
    let limited = async |limit: u64, later: i64| {
        let mut options = world.at(later);
        options.settings = Some(WorktreeSettings { max_worktrees: limit, ..WorktreeSettings::default() });
        world.worktrees.run_worktree_cleanup(&world.sessions(), &options, &world.cancel).await.unwrap()
    };
    assert_eq!(limited(1, 24 * HOUR).await["removed"], json!([]), "none has been idle for a day");
    assert_eq!(limited(2, 29 * DAY).await["removed"], json!([]), "two that count are not above two");
    let report = limited(1, 25 * HOUR).await;
    assert_eq!(report["removed"], json!([second.id]), "{report}");
    assert!([&first, &third].iter().all(|kept| Path::new(&kept.path).exists()));
    assert_eq!(limited(1, 29 * DAY).await["removed"], json!([]));
    assert_eq!(limited(1, 31 * DAY).await["removed"], json!([first.id]), "thirty days are what people have today");
}

/// A conversation that opened a worktree and works elsewhere neither keeps it by being open nor uses it by going on; an agent that
/// works in it does. The list, the preview and the plan of a cleanup name what the pass takes.
#[tokio::test]
async fn a_worktree_opened_for_others_goes_by_the_use_of_its_folder() {
    let (world, [first, second]) = world([FIRST, SECOND]).await;
    let (later, inside) = (25 * HOUR, Path::new(&second.path).join("src").to_string_lossy().into_owned());
    world.know(|known| {
        known.bound.clear();
        known.activity = [("s1".to_owned(), world.began + later), ("s2".to_owned(), world.began + later)].into();
        known.agent = Some((inside, world.began + 2 * HOUR));
    });
    let options = world.at(later);
    let row = async |record: &WorktreeRecord| {
        let rows = world.worktrees.list_with_retention(&world.sessions(), &options.live, false, options.now, &world.cancel).await.unwrap();
        rows.into_iter().find(|row| row["id"] == record.id.as_str()).unwrap()
    };
    // The list goes by the usual thirty days.
    assert_eq!((&row(&first).await["ownerLive"], &row(&first).await["removable"]), (&json!(false), &json!(false)));
    let month = CleanupOptions { now: world.began + 30 * DAY + HOUR, ..options.clone() };
    let rows = world.worktrees.list_with_retention(&world.sessions(), &month.live, true, month.now, &world.cancel).await.unwrap();
    let told =
        |record: &WorktreeRecord| rows.iter().find(|row| row["id"] == record.id.as_str()).map(|row| (row["removable"].clone(), row["cleanupReason"].clone()));
    assert_eq!(told(&first), Some((json!(true), json!("age"))));
    assert_eq!(told(&second), Some((json!(false), Value::Null)));

    let (ids, _) = world.worktrees.preview_worktree_cleanup(&world.sessions(), &options, &world.cancel).await.unwrap();
    assert_eq!(ids, [first.id.clone()]);
    assert_eq!(world.worktrees.plan_worktree_cleanup(&world.sessions(), &options, &world.cancel).await.unwrap(), HashSet::from([first.id.clone()]));
    assert_eq!(world.pass(later).await["removed"], json!([first.id]));
    assert_eq!(world.pass(27 * HOUR).await["removed"], json!([second.id]), "a day after the agent");
}

/// `git gc` writes the HEAD log of every worktree anew, which is no use of one; a commit in it is.
#[tokio::test]
async fn gits_own_upkeep_is_no_use_of_a_worktree_and_a_commit_is() {
    let (world, [first, second]) = world([FIRST, SECOND]).await;
    let at = |later: i64| std::time::UNIX_EPOCH + std::time::Duration::from_millis((world.began + later) as u64);
    let admin = |record: &WorktreeRecord| PathBuf::from(git(Path::new(&record.path), &["rev-parse", "--absolute-git-dir"]));
    let written = |file: &Path, later: i64| std::fs::File::options().write(true).open(file).unwrap().set_modified(at(later)).unwrap();
    let logs = [&first, &second].map(|record| admin(record).join("logs/HEAD"));
    logs.iter().for_each(|log| written(log, -DAY));
    git(&world.repo, &["reflog", "expire", "--all"]);
    assert!(logs.iter().all(|log| std::fs::metadata(log).unwrap().modified().unwrap() > at(-HOUR)), "git wrote them");

    // A day later, git having done so an hour ago; in the second one somebody had moved HEAD before that.
    let head = rev(Path::new(&second.path), "HEAD");
    let entry = format!("{head} {head} Fixture <fixture@example.invalid> {} +0900\treset: moving to HEAD\n", (world.began + 2 * HOUR) / 1000);
    std::io::Write::write_all(&mut std::fs::File::options().append(true).open(&logs[1]).unwrap(), entry.as_bytes()).unwrap();
    logs.iter().for_each(|log| written(log, 24 * HOUR));
    let report = world.pass(25 * HOUR).await;
    assert_eq!(report["removed"], json!([first.id]), "{report}");
    assert_eq!(world.pass(27 * HOUR).await["removed"], json!([second.id]));
}

/// An agent goes on only in the worktree it worked in: not where that is gone, and not in another one at the same place.
#[tokio::test]
async fn an_agent_goes_on_only_in_the_worktree_it_worked_in() {
    let (world, [first]) = world([FIRST]).await;
    let (path, worked) = (PathBuf::from(&first.path), world.began);
    let goes_on = async |cwd: &Path, since: i64| world.worktrees.checkout_for_agent(cwd, since, &world.cancel).await.map_err(|refused| refused.code());
    assert_eq!(goes_on(&path, worked).await, Ok(()));
    assert_eq!(goes_on(&world.repo.join("gone"), worked).await, Ok(()), "not a worktree of ours");
    let missing = Err(Some(errors::WORKTREE_MISSING));
    assert_eq!(goes_on(&path.join("gone"), worked).await, missing);
    assert_eq!(goes_on(&path, first.created_at - 1).await, missing, "made after the agent worked there");
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([first.id]));
    assert_eq!(goes_on(&path, worked).await, missing);
    assert!(!path.exists(), "nor does the agent make it again");
    restored(world.turn(&path, "s1").await.unwrap());
    assert_eq!(goes_on(&path, worked).await, Ok(()), "its conversation does");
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
    world.ignore("private/\n");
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

    // A repository inside an ignored folder does, however deep, and the list says so too.
    std::fs::create_dir_all(path.join("private/deep/repo")).unwrap();
    tag_as_cache(&path.join("private"));
    git(&path.join("private/deep/repo"), &["init", "-q"]);
    kept("a repository inside an ignored folder").await;
    let month = world.at(30 * DAY);
    let rows = world.worktrees.list_with_retention(&world.sessions(), &month.live, true, month.now + DAY, &world.cancel).await.unwrap();
    assert_eq!((&rows[0]["dirty"], &rows[0]["cleanupReason"]), (&json!(0), &Value::Null), "{rows:?}");
    std::fs::remove_dir_all(path.join("private/deep")).unwrap();
    let rows = world.worktrees.list_with_retention(&world.sessions(), &month.live, true, month.now + DAY, &world.cancel).await.unwrap();
    assert_eq!((&rows[0]["dirty"], &rows[0]["cleanupReason"]), (&json!(0), &json!("age")), "{rows:?}");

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
    off.settings = Some(WorktreeSettings { auto_cleanup: false, ..a_day() });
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

    // Git tells nothing of what is inside an ignored folder.
    std::fs::remove_file(path.join("src/new.mjs")).unwrap();
    world.ignore("private/\n");
    std::fs::create_dir_all(path.join("private/repo")).unwrap();
    tag_as_cache(&path.join("private"));
    *world.users.entered.lock().unwrap() = Some(Box::new(|folder| std::fs::create_dir(folder.join("private/repo/.git")).unwrap()));
    let report = world.pass(25 * HOUR).await;
    assert!(world.users.entered.lock().unwrap().is_none() && path.join("private/repo/.git").exists(), "{report}");
    assert_eq!(report["removed"], json!([]), "{report}");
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

/// A removal another run left between its two steps is finished, and the checkout comes back.
#[tokio::test]
async fn a_removal_that_stopped_half_way_ends_well() {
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
    assert_eq!(rev(&world.repo, &format!("refs/heads/{branch}")), head);
}

/// A requested removal cut off at any step leaves the whole worktree or a leftover, and the next start ends it: no record without a
/// folder, no registration, no files, the target of a junction untouched, and the commit nothing else reaches is kept.
#[tokio::test]
async fn a_requested_removal_cut_off_at_any_step_is_ended_by_the_next_start() {
    for step in ["decided", "moved away", "forgotten by git", "half of the files deleted"] {
        let (world, [first]) = world([FIRST]).await;
        let (path, shared) = (PathBuf::from(&first.path), world.data.path().join("shared"));
        world.ignore("node_modules\n");
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::write(shared.join("kept.txt"), "kept").unwrap();
        crate::worktree::include::make_link("directory", &shared, &path.join("node_modules")).unwrap();
        git(&path, &["checkout", "-q", "--detach"]);
        commit(&path, "on no branch");
        let head = rev(&path, "HEAD");
        let mut record = world.record(&first.id).await.unwrap();
        record.state = "deleting".into();
        record.extra.insert(
            "deleting".into(),
            json!({ "force": true, "safeOnly": false, "headCommit": head, "startedAt": now_ms(), "remaining": [],
            "held": { "files": {}, "madeAgain": [] } }),
        );
        if step != "half of the files deleted" {
            world.worktrees.put_record(&world.cancel, record).await.unwrap();
        } else {
            git(&world.repo, &["update-ref", "refs/heads/kept", &head]);
            world.worktrees.with_registry(&world.cancel, move |registry| registry.delete(&record.id)).await.unwrap();
        }
        let listed = async || {
            let (sessions, options) = (world.sessions(), world.at(0));
            let inspected = world.worktrees.inspected(None, false, &sessions, &options.live, &world.cancel).await.unwrap();
            (world.worktrees.list_with_retention(&sessions, &options.live, true, options.now, &world.cancel).await.unwrap().len(), inspected.len())
        };
        if step != "decided" {
            let trash = path.with_file_name(".trash").join(format!("{}-1-1790000000000-0", first.id));
            std::fs::create_dir_all(trash.parent().unwrap()).unwrap();
            std::fs::rename(&path, &trash).unwrap();
            if step != "moved away" {
                std::fs::remove_dir_all(world.repo.join(".git/worktrees").join(&first.id)).unwrap();
            }
            if step == "half of the files deleted" {
                std::fs::remove_file(trash.join("a.txt")).unwrap();
            }
            assert_eq!(listed().await, (0, 0), "{step}: no list shows one without a folder");
            let refused = world.worktrees.claim_owner(&first.id, owner("s1"), &world.cancel).await.unwrap_err();
            assert_eq!(refused.code(), Some(errors::WORKTREE_MISSING), "{step}: nor does anybody enter it");
        }

        let later = Worktrees::new(scm(), world.data.path().to_path_buf());
        later.set_folder_users(world.users.clone());
        let mut options = world.at(0);
        options.settings = Some(WorktreeSettings { auto_cleanup: false, ..a_day() });
        let report = later.run_worktree_cleanup(&world.sessions(), &options, &world.cancel).await.unwrap();
        later.deletions_end(&world.cancel).await.unwrap();
        assert!(!path.exists() && world.trash() == 0, "{step}: {report}");
        assert!(world.record(&first.id).await.is_none(), "{step}: {report}");
        assert_eq!(world.registered(), 1, "{step}");
        assert_eq!(std::fs::read_to_string(shared.join("kept.txt")).unwrap(), "kept", "{step}");
        assert_ne!(git(&world.repo, &["for-each-ref", "--contains", &head, "--format=%(refname)"]), "", "{step}");
    }
}

/// Files a full lane has no room for stay due, and keep the name from nobody meanwhile: a new worktree of that name is made at
/// once and is not touched as they go.
#[tokio::test]
async fn files_still_to_be_deleted_block_no_new_worktree_of_the_same_name() {
    let (world, [first]) = world([FIRST]).await;
    let path = PathBuf::from(&first.path);
    let link = std::fs::read(path.join(".git")).unwrap();
    assert_eq!(world.worktrees.remove(&first.id, false, Some("s1"), &world.cancel).await.unwrap()["removed"], true);
    let left = path.with_file_name(".trash").join(format!("{}-1-1790000000000-0", first.id));
    std::fs::create_dir_all(&left).unwrap();
    std::fs::write(left.join(".git"), link).unwrap();
    std::fs::write(left.join("a.txt"), "a").unwrap();
    {
        let full = mixdog_rt::testing::hold_full(mixdog_rt::LaneKind::MaintenanceIo);
        world.worktrees.dispose([left.clone()]);
        full.met_by_a_submit().await;
        let mut ended = std::pin::pin!(world.worktrees.deletions_end(&world.cancel));
        assert!(futures::poll!(&mut ended).is_pending() && left.exists(), "it is not told as done");
    }

    let request = CreateRequest {
        project_path: world.repo.clone(),
        session_id: "s1".into(),
        tx_id: "t-again".into(),
        name_hint: FIRST.1.into(),
        ..CreateRequest::default()
    };
    let again = world.worktrees.create(request, &world.cancel).await.unwrap();
    assert_eq!((&again.id, &again.path), (&first.id, &first.path));
    world.worktrees.deletions_end(&world.cancel).await.unwrap();
    assert!(!left.exists() && path.join("a.txt").exists());
    assert_eq!((world.registered(), git(&path, &["status", "--porcelain"])), (2, String::new()));
}

/// A restore that was interrupted or fails deletes nothing it did not make: not a person's folder, not another conversation's
/// checkout and record, not what arrives while it works. Its branch stays and it is made once the path is free.
#[tokio::test]
async fn a_restore_never_deletes_what_somebody_else_put_at_the_path() {
    let (world, [first]) = world([FIRST]).await;
    let path = PathBuf::from(&first.path);
    let head = rev(&path, "HEAD");
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([first.id]));
    world.edit_retired(|entries| {
        entries[0]["restoring"] = json!(true);
        entries[0]["attempt"] = json!("r0123456789");
    });
    let refused = async |why: &str| {
        let failure = world.turn(&path, "s1").await.expect_err(why);
        assert_eq!(failure.code(), Some(errors::WORKTREE_MISSING), "{why}: {failure}");
        assert_eq!(std::fs::read_to_string(path.join("mine.txt")).unwrap().trim(), "mine", "{why}");
    };
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("mine.txt"), "mine").unwrap();
    refused("a person's folder").await;
    std::fs::remove_dir_all(&path).unwrap();

    let theirs = world.given_to_another(&path, &first, "creating").await;
    refused("a creation of 1.5.9").await;
    assert_eq!(world.record(&first.id).await, Some(theirs));
    let id = first.id.clone();
    world.worktrees.with_registry(&world.cancel, move |registry| registry.delete(&id)).await.unwrap();
    git(&world.repo, &["worktree", "remove", "--force", path.to_str().unwrap()]);

    // Git runs this once the new checkout stands: somebody else is faster at the path itself.
    let hook = world.repo.join(".git/hooks/post-checkout");
    let target = path.to_string_lossy().replace('\\', "/");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, format!("#!/bin/sh\nmkdir -p '{target}' && echo mine > '{target}/mine.txt'\n")).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    refused("a folder that arrived meanwhile").await;
    std::fs::remove_file(&hook).unwrap();
    assert_eq!(world.registered(), 1, "what the attempt made is gone");
    std::fs::remove_dir_all(&path).unwrap();

    restored(world.turn(&path, "s1").await.unwrap());
    assert_eq!(rev(&path, "HEAD"), head);
}

/// The path of a retired checkout went to another conversation: the one that had it is refused, never let into the other's files.
#[tokio::test]
async fn a_conversation_never_runs_in_the_checkout_another_got_at_its_path() {
    let (world, [first]) = world([FIRST]).await;
    let path = PathBuf::from(&first.path);
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([first.id]));
    let theirs = world.given_to_another(&path, &first, "ready").await;
    let failure = world.turn(&path, "s1").await.unwrap_err();
    assert_eq!(failure.code(), Some(errors::WORKTREE_MISSING), "{failure}");
    assert!(world.turn(&path.join("src"), "s1").await.is_err(), "nor in a folder of it");
    assert_eq!(world.turn(&path, "s9").await.unwrap(), Checkout::Ready);
    assert_eq!(world.record(&first.id).await, Some(theirs));
    assert!(path.join("mine.txt").exists());
}

/// On a full volume the room comes back although nothing could be written before, and the trash keeps nothing.
#[tokio::test]
async fn a_volume_without_room_for_a_write_is_freed_first() {
    let reclaim = async |world: &World| world.worktrees.reclaim_idle_worktrees(&world.sessions(), &world.at(25 * HOUR), &world.cancel).await.unwrap();
    for ever in [false, true] {
        let (world, [first]) = world([FIRST]).await;
        world.volume(true);
        let path = PathBuf::from(&first.path);
        world.ignore("target/\n");
        sized(&path.join("target/app"), LARGE);
        std::fs::write(path.join("target/CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55\n").unwrap();
        let (folder, trash) = (path.clone(), path.with_file_name(".trash"));
        world.worktrees.registry().full_while(move || ever || folder.exists() || std::fs::read_dir(&trash).is_ok_and(|mut rows| rows.next().is_some()));
        assert!(reclaim(&world).await >= LARGE, "full for ever: {ever}");
        assert!(!path.exists());
        assert_eq!(world.trash(), 0, "full for ever: {ever}");
        if !ever {
            world.worktrees.registry().full_while(|| false);
            restored(world.turn(&path, "s1").await.unwrap());
        }
    }

    let (world, [first]) = world([FIRST]).await;
    let path = PathBuf::from(&first.path);
    world.ignore("node_modules/\n");
    std::fs::write(path.join("package.json"), "{}").unwrap();
    std::fs::write(path.join("package-lock.json"), "{}").unwrap();
    commit(&path, "work");
    sized(&path.join("node_modules/pkg/index.js"), LARGE);
    let (folder, trash) = (path.join("node_modules"), path.with_file_name(".trash"));
    let freed = world.worktrees.freed_bytes();
    world.worktrees.registry().full_while(move || folder.exists() || std::fs::read_dir(&trash).is_ok_and(|mut rows| rows.next().is_some()));
    world.clean_up_now(8 * DAY).await;
    assert!(world.worktrees.freed_bytes() - freed >= LARGE);
    assert!(!path.join("node_modules").exists() && path.join("package.json").exists());
    assert_eq!(world.record(&first.id).await.unwrap().extra["setup"]["reinstall"], json!(["node_modules"]), "its packages are installed again");
}

/// Rule 3: a worktree with work in it keeps everything but the large folders an install or a build brings back, and those too until a
/// person cleans up.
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

    assert_eq!(world.pass(8 * DAY).await["reproducible"], json!([]), "nobody asked");
    assert_eq!(world.clean_up_now(6 * DAY).await["reproducible"], json!([]));
    world.users.busy.store(true, Ordering::SeqCst);
    assert_eq!(world.clean_up_now(8 * DAY).await["reproducible"], json!([]), "something works in it");
    world.users.busy.store(false, Ordering::SeqCst);
    let nested = path.join("target/debug/.git");
    let made = nested.clone();
    *world.users.entered.lock().unwrap() = Some(Box::new(move |_| std::fs::create_dir(made).unwrap()));
    assert_eq!(world.clean_up_now(8 * DAY).await["reproducible"], json!([]), "a repository came into it meanwhile");
    std::fs::remove_dir(&nested).unwrap();

    let freed = world.worktrees.freed_bytes();
    let report = world.clean_up_now(8 * DAY).await;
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
    // The same for a removal somebody asked for: it says so, takes nothing apart, and is ended by a pass once it can be.
    let left = world.worktrees.remove(&first.id, false, Some("s1"), &world.cancel).await.unwrap();
    assert_eq!((&left["removed"], &left["retryable"], &left["remaining"][0]["kind"]), (&json!(false), &json!(true), &json!("directory")), "{left}");
    assert!(left["remaining"][0]["error"].as_str().unwrap().contains("open"), "{left}");
    assert!(path.join(".git").exists() && path.join("a.txt").exists() && path.join("src/b.mjs").exists(), "all of it is still there");
    held.lock().unwrap().take();
    assert_eq!(world.pass(0).await["removed"], json!([first.id]));
    world.worktrees.deletions_end(&world.cancel).await.unwrap();
    assert_eq!((path.exists(), world.trash(), world.registered()), (false, 0, 1));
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

/// A person's own worktree whose drive is away looks like one whose folder is gone. What git keeps of it (its HEAD, its staged files)
/// is dropped by no pass; what is left of Mixdog's own checkouts is.
#[tokio::test]
async fn a_persons_worktree_on_a_drive_that_is_away_is_not_forgotten() {
    let (world, [_first]) = world([FIRST]).await;
    let (theirs, away) = (world.repo.with_file_name("theirs"), world.repo.with_file_name("away"));
    let ours = world.store().join("left");
    for path in [&theirs, &ours] {
        git(&world.repo, &["worktree", "add", "-q", "--detach", path.to_str().unwrap()]);
    }
    std::fs::write(theirs.join("draft.txt"), "mine").unwrap();
    commit(&theirs, "on no branch");
    let tip = rev(&theirs, "HEAD");
    std::fs::rename(&theirs, &away).unwrap();
    std::fs::remove_dir_all(&ours).unwrap();

    let pruned = world.pass(HOUR).await["pruned"].clone();
    assert_eq!(pruned.as_array().map(Vec::len), Some(1), "{pruned}");
    std::fs::rename(&away, &theirs).unwrap();
    assert_eq!(rev(&theirs, "HEAD"), tip);
}

/// Rule 7: one idle day is enough, the answer is what the volume got back, and one with work in it stays whole.
#[tokio::test]
async fn a_full_volume_gets_back_what_one_idle_day_frees() {
    let (world, [first, second]) = world([FIRST, SECOND]).await;
    world.volume(true);
    let (clean, work) = (PathBuf::from(&first.path), PathBuf::from(&second.path));
    world.ignore("target/\n");
    std::fs::write(work.join("draft.txt"), "mine").unwrap();
    for target in [clean.join("target"), work.join("target")] {
        sized(&target.join("app"), LARGE);
        std::fs::write(target.join("CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55\n").unwrap();
    }
    let reclaim = async |later: i64| world.worktrees.reclaim_idle_worktrees(&world.sessions(), &world.at(later), &world.cancel).await.unwrap();
    assert_eq!(reclaim(23 * HOUR).await, 0);
    let freed = reclaim(25 * HOUR).await;
    assert!((LARGE..LARGE + 1_000_000).contains(&freed), "{freed}");
    assert!(!clean.exists() && work.join("draft.txt").exists() && work.join("target/app").exists());
}

/// What is being deleted already goes first, and only then as many worktrees as it still takes. Here the volume has room once
/// anything is deleted.
#[tokio::test]
async fn a_full_volume_gives_no_more_than_it_takes() {
    let (world, [first, second]) = world([FIRST, SECOND]).await;
    let left = world.left(&first, LARGE);
    let there = || [&first, &second].iter().filter(|record| Path::new(&record.path).exists()).count();
    let reclaim = async || world.worktrees.reclaim_idle_worktrees(&world.sessions(), &world.at(25 * HOUR), &world.cancel).await;
    world.volume(true);
    {
        let _refuses = mixdog_rt::testing::refuse_jobs_on_this_thread();
        assert!(matches!(reclaim().await, Err(ScmFailure::QueueFull { .. })), "not told as nothing to free");
        world.worktrees.dispose([left.clone()]);
        assert!(matches!(reclaim().await, Err(ScmFailure::QueueFull { .. })));
    }
    let data = world.data.path().to_path_buf();
    mixdog_statefile::own(
        world.data.path(),
        Arc::new(move || {
            volume(&data, false);
            true
        }),
    );
    world.worktrees.dispose([left.clone()]);
    assert!(reclaim().await.unwrap() >= LARGE);
    assert_eq!((left.exists(), there()), (false, 2), "that was enough");
    world.volume(true);
    assert!(reclaim().await.unwrap() > 0);
    assert_eq!((world.trash(), there()), (0, 1), "one was enough");
}

/// How many tests share the refused jobs, so that each stays well inside the time one test has on a busy machine.
const SHARES: usize = 4;

/// Whatever job of the pass finds no place in the lane, the pass does not say that there is nothing to free. Each pass takes most
/// of a second: every seventh job stands for the steps they are part of, and each share takes every `SHARES`th of those.
async fn refused_jobs_are_never_told_as_nothing_to_free(share: usize) {
    let (world, [first, second]) = world([FIRST, SECOND]).await;
    world.volume(true);
    world.ignore("out/\n");
    for record in [&first, &second] {
        sized(&Path::new(&record.path).join("out/app"), LARGE);
        tag_as_cache(&Path::new(&record.path).join("out"));
    }
    std::fs::write(Path::new(&second.path).join("draft.txt"), "mine").unwrap();
    let mut refused = 7 * share;
    let freed = loop {
        let _refuses = mixdog_rt::testing::refuse_nth_job_on_this_thread(refused);
        match world.worktrees.reclaim_idle_worktrees(&world.sessions(), &world.at(25 * HOUR), &world.cancel).await {
            Ok(freed) => break freed,
            Err(_) => refused += 7 * SHARES,
        }
    };
    assert!(freed >= LARGE && refused > 20, "{freed} once job {refused} was refused");
    assert!(!Path::new(&first.path).exists() && Path::new(&second.path).join("out/app").exists());
}

#[tokio::test]
async fn a_lane_that_takes_no_job_is_never_told_as_nothing_to_free_1() {
    refused_jobs_are_never_told_as_nothing_to_free(0).await;
}

#[tokio::test]
async fn a_lane_that_takes_no_job_is_never_told_as_nothing_to_free_2() {
    refused_jobs_are_never_told_as_nothing_to_free(1).await;
}

#[tokio::test]
async fn a_lane_that_takes_no_job_is_never_told_as_nothing_to_free_3() {
    refused_jobs_are_never_told_as_nothing_to_free(2).await;
}

#[tokio::test]
async fn a_lane_that_takes_no_job_is_never_told_as_nothing_to_free_4() {
    refused_jobs_are_never_told_as_nothing_to_free(3).await;
}

/// A check that runs out of time is not told as nothing to free either, and a lane that is only full is waited for.
#[tokio::test]
async fn a_check_out_of_time_is_told_and_a_full_lane_is_waited_for() {
    let (world, [second]) = world([SECOND]).await;
    world.volume(true);
    world.ignore("out/\n");
    sized(&Path::new(&second.path).join("out/app"), LARGE);
    tag_as_cache(&Path::new(&second.path).join("out"));
    let reclaim = async |options: CleanupOptions| world.worktrees.reclaim_idle_worktrees(&world.sessions(), &options, &world.cancel).await;
    let hurried = CleanupOptions { final_check_timeout: Some(std::time::Duration::ZERO), ..world.at(25 * HOUR) };
    assert!(reclaim(hurried).await.is_err(), "a check did not end");

    let left = world.left(&second, 10);
    let full = mixdog_rt::testing::hold_full(mixdog_rt::LaneKind::MaintenanceIo);
    let frees = async {
        full.met_by_a_submit().await;
        drop(full);
    };
    let (known, ()) = tokio::join!(world.worktrees.left_of(&second.id, &world.cancel), frees);
    assert_eq!(known.unwrap(), [left]);
    let full = mixdog_rt::testing::hold_full(mixdog_rt::LaneKind::MaintenanceIo);
    let frees = async {
        full.met_by_a_submit().await;
        drop(full);
    };
    let (freed, ()) = tokio::join!(reclaim(world.at(25 * HOUR)), frees);
    assert!(freed.unwrap() >= LARGE);
}

/// A removal that finds no room for its record waits for the deletions under way before it gives up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_removal_on_a_full_volume_waits_for_the_deletions_under_way() {
    let (world, [first, second]) = world([FIRST, SECOND]).await;
    let left = world.left(&first, 10);
    let trash = left.parent().unwrap().to_path_buf();
    let entries = |trash: &Path| std::fs::read_dir(trash).map_or(0, Iterator::count);
    let (asked, moved, checkout) = (Arc::new(AtomicBool::new(false)), trash.clone(), PathBuf::from(&second.path));
    let first_ask = asked.clone();
    mixdog_statefile::own(
        world.data.path(),
        Arc::new(move || {
            if !first_ask.swap(true, Ordering::SeqCst) {
                // The deletion of what was left goes on once the other checkout was moved away and deleted.
                while checkout.exists() {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                while entries(&moved) > 1 {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
            true
        }),
    );
    world.worktrees.dispose([left.clone()]);
    while !asked.load(Ordering::SeqCst) {
        tokio::task::yield_now().await;
    }
    world.worktrees.registry().full_while(move || entries(&trash) > 0);
    let removed = world.worktrees.remove(&second.id, false, Some(SECOND.0), &world.cancel).await.unwrap();
    assert_eq!((&removed["removed"], left.exists(), Path::new(&second.path).exists()), (&json!(true), false, false), "{removed}");
}

/// Ignored files of a deleted conversation's worktree that the project has too wait for the same idle day as any other's; one without any
/// goes at once.
#[tokio::test]
async fn ignored_files_of_a_deleted_conversation_have_their_idle_day() {
    let (world, [first, second]) = world([FIRST, SECOND]).await;
    world.ignore("out/\n");
    for name in ["out/app", "out/late"] {
        sized(&world.repo.join(name), 10);
    }
    sized(&Path::new(&first.path).join("out/app"), 10);
    orphan(&world, &first).await;
    orphan(&world, &second).await;
    let ids = |ids: &[&WorktreeRecord]| ids.iter().map(|record| record.id.clone()).collect::<HashSet<_>>();
    let plan = async |later: i64| world.worktrees.plan_worktree_cleanup(&world.sessions(), &world.at(later), &world.cancel).await.unwrap();
    assert_eq!((plan(23 * HOUR).await, plan(25 * HOUR).await), (ids(&[&second]), ids(&[&first, &second])));
    // One came as the folder is taken: it was not there when it was looked at.
    let late = Path::new(&second.path).join("out/late");
    let made = late.clone();
    *world.users.entered.lock().unwrap() = Some(Box::new(move |_| sized(&made, 10)));
    assert_eq!(world.pass(23 * HOUR).await["removed"], json!([]));
    assert!(late.exists());
    std::fs::remove_dir_all(late.parent().unwrap()).unwrap();
    let report = world.pass(23 * HOUR).await;
    assert_eq!(report["removed"], json!([second.id]), "{report}");
    assert!(Path::new(&first.path).join("out/app").exists());
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([first.id]));
}

/// A deleted conversation is not kept a checkout for: with branches kept, only the entry goes; with them deleted, commits no
/// other branch has are kept under a recovery ref.
#[tokio::test]
async fn a_deleted_conversation_is_not_kept_a_checkout_for() {
    let (world, [first, second]) = world([FIRST, SECOND]).await;
    let work = PathBuf::from(&second.path);
    std::fs::write(work.join("new.txt"), "new\n").unwrap();
    commit(&work, "work");
    let tip = rev(&work, "HEAD");
    commit(&world.repo, "later");
    git(&world.repo, &["merge", "-q", "--squash", second.branch.as_deref().unwrap()]);
    commit(&world.repo, "the work, squashed");

    let removed = world.pass(25 * HOUR).await["removed"].clone();
    assert_eq!(removed.as_array().map(Vec::len), Some(2), "{removed}");
    assert!(world.worktrees.retired_of_session("s1", &world.cancel).await.unwrap().is_some());
    world.know(|known| known.stored = ["s2".to_owned()].into());
    world.pass(26 * HOUR).await;
    assert!(world.worktrees.retired_of_session("s1", &world.cancel).await.unwrap().is_none());
    rev(&world.repo, &format!("refs/heads/{}", first.branch.unwrap()));

    world.know(|known| known.stored.clear());
    let mut deleting = world.at(26 * HOUR);
    deleting.settings = Some(WorktreeSettings { delete_branch: true, ..a_day() });
    world.worktrees.run_worktree_cleanup(&world.sessions(), &deleting, &world.cancel).await.unwrap();
    assert!(world.worktrees.retired_of_session("s2", &world.cancel).await.unwrap().is_none());
    assert_eq!(git(&world.repo, &["branch", "--list", second.branch.as_deref().unwrap()]), "");
    assert_eq!(rev(&world.repo, &format!("refs/mixdog/recovered/{}/{tip}", second.id)), tip);
}

/// Interrupted before the checkout stood, the attempt's own folder goes; interrupted after, the checkout and whatever came into it
/// since get their record.
#[tokio::test]
async fn an_interrupted_restore_is_ended_by_whoever_comes_next() {
    let (world, [first]) = world([FIRST]).await;
    let path = PathBuf::from(&first.path);
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([first.id]));
    let begun = path.with_file_name(".r0123456789");
    git(&world.repo, &["worktree", "add", "-q", begun.to_str().unwrap(), first.branch.as_deref().unwrap()]);
    let mut entry = Value::Null;
    world.edit_retired(|entries| {
        entries[0]["attempt"] = json!("r0123456789");
        entry = entries[0].clone();
    });
    let made = restored(world.turn(&path, "s1").await.unwrap());
    assert!(!begun.exists());
    assert_eq!(world.registered(), 2);

    // As if the core had stopped right before it wrote the record down.
    let id = first.id.clone();
    world.worktrees.with_registry(&world.cancel, move |registry| registry.delete(&id)).await.unwrap();
    world.edit_retired(|entries| entries.push(entry));
    let folder = PathBuf::from(git(&path, &["rev-parse", "--absolute-git-dir"]));
    std::fs::write(folder.join("mixdog-restored"), json!({ "attempt": "r0123456789", "record": made }).to_string()).unwrap();
    std::fs::write(path.join("since.txt"), "mine").unwrap();
    world.pass(2 * HOUR).await;
    assert_eq!(world.record(&first.id).await, Some(made));
    assert!(path.join("since.txt").exists());
    assert_eq!(world.turn(&path, "s1").await.unwrap(), Checkout::Ready);
}

/// Changes the base branch's history has at the same path, as they are, do not keep a checkout; a change of its own, the same
/// content somewhere else, staged content and a stash of its branch do. A list still counts them all as changes.
#[tokio::test]
async fn changes_the_base_branch_has_already_do_not_keep_a_checkout() {
    let (world, []) = world([]).await;
    let write = |at: &Path, name: &str, text: &str| std::fs::write(at.join(name), text).unwrap();
    write(&world.repo, "known.txt", "one");
    commit(&world.repo, "one");
    let entry = world.worktrees.create(env_request(&world), &world.cancel).await.unwrap();
    let path = PathBuf::from(&entry.path);
    for text in ["two", "three"] {
        write(&world.repo, "known.txt", text);
        write(&world.repo, "new.txt", &format!("new {text}"));
        commit(&world.repo, text);
    }
    let kept = async |why: &str| {
        let report = world.pass(25 * HOUR).await;
        assert_eq!(report["removed"], json!([]), "{why}: {report}");
    };
    write(&path, "known.txt", "two");
    git(&path, &["stash"]);
    write(&path, "known.txt", "two");
    write(&path, "new.txt", "new two");
    kept("stashed").await;
    git(&path, &["stash", "drop", "-q"]);
    write(&path, "new.txt", "mine");
    kept("its own").await;
    write(&path, "new.txt", "new two");
    write(&path, "copy.txt", "new two");
    kept("another path").await;
    std::fs::remove_file(path.join("copy.txt")).unwrap();
    git(&path, &["add", "new.txt"]);
    kept("staged").await;
    git(&path, &["reset", "-q"]);

    assert_eq!(world.pass(23 * HOUR).await["removed"], json!([]));
    let rows = world.worktrees.list_managed(&HashSet::new(), &HashSet::new(), true, false, &world.cancel).await.unwrap();
    assert_eq!(rows[0]["dirty"], 2);
    let report = world.pass(25 * HOUR).await;
    assert_eq!((&report["removed"], path.exists()), (&json!([entry.id]), false), "{report}");
}

/// What belongs to a conversation goes only when its worktree is given up.
#[derive(Default)]
struct Reviews(AtomicBool);

#[async_trait::async_trait]
impl RootCleanup for Reviews {
    fn name(&self) -> &str {
        "reviews"
    }
    fn only_when_given_up(&self) -> bool {
        true
    }
    async fn run(&self, _: &Path, _: &str) -> Result<(), String> {
        self.0.store(true, Ordering::SeqCst);
        Ok(())
    }
}

/// A checkout somebody deleted by hand is retired after a day like one the cleanup took, its branch and what its conversation keeps
/// stay. Staged content, which the registration alone holds, and recovery data keep it as it was, and so does a folder that comes back
/// meanwhile, which is not touched.
#[tokio::test]
async fn what_is_left_of_a_folder_deleted_by_hand_goes_alone() {
    let (world, [first, second, third]) = world([FIRST, SECOND, ("s3", "third")]).await;
    let reviews = Arc::new(Reviews::default());
    let world = World { worktrees: world.worktrees.with_root_cleanup(reviews.clone()), ..world };
    world.know(|known| known.bound.clear());
    let mut third = third;
    third.extra.insert("editorRecoveryStores".into(), json!([{ "root": third.path, "directory": world.data.path() }]));
    world.worktrees.put_record(&world.cancel, third.clone()).await.unwrap();
    std::fs::write(Path::new(&second.path).join("staged.txt"), "mine").unwrap();
    git(Path::new(&second.path), &["add", "staged.txt"]);
    let elsewhere = world.repo.with_file_name("theirs");
    git(&world.repo, &["worktree", "add", "-q", "-b", "theirs", elsewhere.to_str().unwrap()]);
    let (path, away) = (PathBuf::from(&first.path), world.data.path().join("recycled"));
    std::fs::write(path.join("draft.txt"), "mine").unwrap();
    std::fs::rename(&path, &away).unwrap();
    for gone in [Path::new(&second.path), Path::new(&third.path), &elsewhere] {
        std::fs::remove_dir_all(gone).unwrap();
    }
    assert_eq!((&world.pass(23 * HOUR).await["pruned"], world.registered()), (&json!([]), 5));

    let before = world.record(&first.id).await.unwrap();
    let idle = Idle { before: world.began + HOUR, sessions: world.sessions() };
    let entry = world.worktrees.leftover_of(&before, None, &idle, &world.cancel).await.unwrap().unwrap();
    std::fs::rename(&away, &path).unwrap();
    assert!(!world.worktrees.drop_leftover(entry, &world.cancel).await.unwrap());
    assert_eq!((world.record(&first.id).await.unwrap(), world.registered()), (before, 5));
    assert!(git(&world.repo, &["worktree", "list", "--porcelain"]).matches("locked mixdog session=").count() == 3);
    assert_eq!(world.pass(25 * HOUR).await["pruned"], json!([]));
    assert!(path.join("draft.txt").exists(), "an ordinary worktree with work in it");

    std::fs::remove_dir_all(&path).unwrap();
    let report = world.pass(25 * HOUR).await;
    assert_eq!((&report["pruned"], &report["missing"]), (&json!([first.path]), &json!([second.id, third.id])), "{report}");
    assert_eq!((&report["errors"], world.registered()), (&json!([]), 4));
    assert!(world.record(&first.id).await.is_none() && world.record(&second.id).await.is_some());
    assert_eq!(world.record(&third.id).await, Some(third));
    let retired = world.worktrees.retired_of_session("s1", &world.cancel).await.unwrap().unwrap();
    assert_eq!(Some(&retired.branch), first.branch.as_ref());
    assert_eq!(rev(&world.repo, &format!("refs/heads/{}", retired.branch)), retired.head);
    assert!(!reviews.0.load(Ordering::SeqCst));
}

/// An ignored file that is nowhere else keeps the checkout, by itself or in an ignored folder: one made here, a copy changed here and
/// one the project no longer holds as it is here. What the project has too and a marked cache do not.
/// As long as nothing changes, the project's file included, a pass does not look again.
#[tokio::test]
async fn the_last_copy_of_a_local_file_keeps_the_checkout() {
    let (world, []) = world([]).await;
    world.ignore(".env*\n*.sqlite\nnotes/\nout/\n");
    std::fs::write(world.repo.join(".env"), "KEY=one").unwrap();
    let entry = world.worktrees.create(env_request(&world), &world.cancel).await.unwrap();
    let path = PathBuf::from(&entry.path);
    let kept = async |why: &str| {
        let report = world.pass(25 * HOUR).await;
        assert_eq!(report["removed"], json!([]), "{why}: {report}");
    };
    tag_as_cache(&path.join("out"));
    for name in [".env.local", "app.sqlite", "notes/plan.txt"] {
        for at in [&path, &world.repo] {
            sized(&at.join(name), 4);
        }
        std::fs::write(path.join(name), "mine").unwrap();
        for looks in [true, false] {
            world.worktrees.looks.store(0, Ordering::SeqCst);
            kept(name).await;
            assert_eq!(world.worktrees.looks.load(Ordering::SeqCst) > 0, looks, "{name}");
        }
        std::fs::write(world.repo.join(name), "mine").unwrap();
    }
    let (made, late) = (world.repo.join("app.sqlite"), path.join("app.sqlite"));
    *world.users.entered.lock().unwrap() = Some(Box::new(move |_| std::fs::write(&late, "more").unwrap()));
    kept("one changed as the folder is taken").await;
    assert!(world.users.entered.lock().unwrap().is_none());
    std::fs::write(made, "more").unwrap();
    let copied = std::fs::metadata(path.join(".env")).unwrap().modified().unwrap();
    std::fs::write(path.join(".env"), "KEY=here").unwrap();
    kept("a copy changed here").await;
    std::fs::write(path.join(".env"), "KEY=one").unwrap();
    std::fs::File::options().write(true).open(path.join(".env")).unwrap().set_modified(copied).unwrap();
    std::fs::write(world.repo.join(".env"), "KEY=two").unwrap();
    kept("a copy whose original changed").await;
    std::fs::remove_file(world.repo.join(".env")).unwrap();
    kept("a copy whose original is gone").await;
    std::fs::write(world.repo.join(".env"), "KEY=one").unwrap();
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([entry.id]));
    restored(world.turn(&path, "s1").await.unwrap());
    assert_eq!(std::fs::read_to_string(path.join(".env")).unwrap(), "KEY=one");
}

/// An editor's save puts a file of its own in the place of an include link: it is this checkout's work like any other, also when it
/// comes as the folder is taken.
#[tokio::test]
async fn a_file_in_place_of_an_include_link_keeps_the_checkout() {
    let (world, []) = world([]).await;
    world.ignore(".env*\n");
    std::fs::write(world.repo.join(".env"), "KEY=one").unwrap();
    std::fs::write(world.repo.join(".worktreeinclude"), "link .env\n").unwrap();
    commit(&world.repo, "includes");
    let entry = world.worktrees.create(env_request(&world), &world.cancel).await.unwrap();
    let env = Path::new(&entry.path).join(".env");
    let link = |env: &Path| {
        let _ = std::fs::remove_file(env);
        std::fs::hard_link(world.repo.join(".env"), env).unwrap();
    };
    link(&env);
    // Where links need a privilege, Windows makes a hard one.
    let mut record = world.record(&entry.id).await.unwrap();
    record.extra["resources"]["includes"][0]["linkType"] = json!("hard");
    world.worktrees.put_record(&world.cancel, record).await.unwrap();
    let save = |env: &Path| {
        std::fs::write(env.with_extension("tmp"), "KEY=mine").unwrap();
        std::fs::rename(env.with_extension("tmp"), env).unwrap();
    };

    save(&env);
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([]));
    let row = world.worktrees.inspected(Some(&entry.id), false, &world.sessions(), &HashSet::new(), &world.cancel).await.unwrap().remove(0);
    assert_eq!((&row["dirty"], &row["ignored"]), (&json!(1), &json!(1)), "{row}");
    let refused = world.worktrees.remove(&entry.id, false, Some("s1"), &world.cancel).await.unwrap_err();
    assert_eq!(refused.code(), Some(errors::WORKTREE_DIRTY));
    link(&env);
    *world.users.entered.lock().unwrap() = Some(Box::new(move |folder| save(&folder.join(".env"))));
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([]));
    assert_eq!(std::fs::read_to_string(&env).unwrap(), "KEY=mine");
    link(&env);
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([entry.id]));
    assert_eq!(std::fs::read_to_string(world.repo.join(".env")).unwrap(), "KEY=one");
}

/// A copy the project no longer holds as it is here is the last one: the list counts it, and it goes only once its loss was agreed to.
#[tokio::test]
async fn the_last_copy_of_a_local_file_is_told_as_a_loss() {
    let (world, []) = world([]).await;
    world.ignore(".env\n");
    std::fs::write(world.repo.join(".env"), "KEY=one").unwrap();
    let entry = world.worktrees.create(env_request(&world), &world.cancel).await.unwrap();
    world.know(|known| known.stored.clear());
    world.worktrees.remove_owner_lease(&entry, &world.cancel).await.unwrap();
    let listed =
        async |chosen: bool| world.worktrees.inspected(Some(&entry.id), chosen, &world.sessions(), &HashSet::new(), &world.cancel).await.unwrap().remove(0);
    assert_eq!(listed(false).await["dirty"], 0);
    let copy = Path::new(&entry.path).join(".env");
    let live: Arc<dyn Fn() -> HashSet<String> + Send + Sync> = Arc::new(HashSet::new);
    let ours: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| true);
    let remove = async |agreed: Option<String>| world.worktrees.remove_chosen(&entry.id, agreed, &world.sessions(), &live, &ours, &world.cancel).await;
    std::fs::write(world.repo.join(".env"), "KEY=other").unwrap();
    for why in ["the original changed", "it is gone"] {
        assert_eq!((&listed(false).await["dirty"], &listed(true).await["dirty"]), (&json!(1), &json!(1)), "{why}");
        assert!(remove(None).await.is_err(), "{why}");
        let refused = world.worktrees.remove(&entry.id, false, Some("s1"), &world.cancel).await.unwrap_err();
        assert_eq!(refused.code(), Some(errors::WORKTREE_DIRTY), "{why}");
        assert!(copy.exists(), "{why}");
        let _ = std::fs::remove_file(world.repo.join(".env"));
    }
    let agreed = listed(true).await["work"].as_str().map(str::to_owned);
    assert_eq!(remove(agreed).await.unwrap()["removed"], true);
    assert!(!copy.exists());
}

/// The question before a deletion names what goes, five of each kind at most: the files, and apart from them the copies of the
/// project's local files that were edited here or are the last of their kind. The counts are of all.
#[tokio::test]
async fn the_question_names_the_files_and_the_copies_that_go() {
    let (world, []) = world([]).await;
    world.ignore(".env*\n*.sqlite\n");
    for name in [".env", ".env.local"] {
        std::fs::write(world.repo.join(name), "KEY=one").unwrap();
    }
    std::fs::write(world.repo.join(".worktreeinclude"), "copy .env\ncopy .env.local\n").unwrap();
    commit(&world.repo, "includes");
    let entry = world.worktrees.create(env_request(&world), &world.cancel).await.unwrap();
    let path = Path::new(&entry.path);
    let row =
        async |chosen: bool| world.worktrees.inspected(Some(&entry.id), chosen, &world.sessions(), &HashSet::new(), &world.cancel).await.unwrap().remove(0);
    std::fs::write(path.join(".env"), "KEY=edited here").unwrap();
    std::fs::remove_file(world.repo.join(".env.local")).unwrap();
    std::fs::create_dir_all(path.join("notes")).unwrap();
    for name in ["f.txt", "e.txt", "d.txt", "app.sqlite", "notes/b.txt", "a.txt"] {
        std::fs::write(path.join(name), "mine").unwrap();
    }
    let told = row(true).await;
    assert_eq!(told["files"], json!(["a.txt", "app.sqlite", "d.txt", "e.txt", "f.txt"]), "{told}");
    assert_eq!((&told["copies"], &told["dirty"]), (&json!([".env", ".env.local"]), &json!(8)), "{told}");
    assert!(row(false).await["files"].is_null());
}

/// In a copy of the data folder the entries still name the checkouts of the first one: none of its own folders goes by what those are
/// like.
#[tokio::test]
async fn a_copied_data_folder_loses_nothing_to_the_first_one() {
    let (world, [first]) = world([FIRST]).await;
    let path = PathBuf::from(&first.path);
    world.ignore("node_modules/\n");
    std::fs::write(path.join("package.json"), "{}").unwrap();
    std::fs::write(path.join("package-lock.json"), "{}").unwrap();
    commit(&path, "work");
    std::fs::write(path.join("draft.txt"), "mine").unwrap();
    let copied = crate::golden_tests::real_tempdir();
    crate::golden_tests::copy_tree(&world.store(), &copied.path().join("worktrees-v1"));
    let own = copied.path().join(path.strip_prefix(world.data.path()).unwrap()).join("node_modules/pkg/patched.js");
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    std::fs::write(&own, "mine").unwrap();
    sized(&path.join("node_modules/pkg/index.js"), LARGE);
    let copy = Worktrees::new(scm(), copied.path().to_path_buf());
    copy.set_folder_users(world.users.clone());
    let report = copy.run_worktree_cleanup(&world.sessions(), &world.at(8 * DAY), &world.cancel).await.unwrap();
    assert_eq!(report["reproducible"], json!([]), "{report}");
    assert!(own.exists() && path.join("node_modules/pkg/index.js").exists());
}

/// The list shows what stands and what was taken; one can be made again at once, and one the user keeps stays.
#[tokio::test]
async fn both_states_are_listed_and_one_can_be_made_again_or_kept() {
    let (world, [first, second]) = world([FIRST, SECOND]).await;
    world.worktrees.set_pinned(&second.id, true, &world.cancel).await.unwrap();
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([first.id]));
    let shown = async || {
        let rows = world.worktrees.list_with_retention(&world.sessions(), &HashSet::new(), true, now_ms(), &world.cancel).await.unwrap();
        let mut shown: Vec<_> =
            rows.iter().map(|row| (row["id"].as_str().unwrap().to_owned(), row["state"].as_str().unwrap().to_owned(), row["pinned"] == true)).collect();
        shown.sort();
        shown
    };
    let row = |record: &WorktreeRecord, state: &str, pinned: bool| (record.id.clone(), state.to_owned(), pinned);
    let mut both = vec![row(&first, "retired", false), row(&second, "ready", true)];
    both.sort();
    assert_eq!(shown().await, both);

    world.worktrees.set_pinned(&first.id, true, &world.cancel).await.unwrap();
    let made = world.worktrees.restore_worktree(&first.id, &world.cancel).await.unwrap();
    assert!(Path::new(&made.path).join("a.txt").exists());
    assert_eq!(world.pass(40 * DAY).await["removed"], json!([]), "both are kept");
    assert_eq!(world.worktrees.restore_worktree(&first.id, &world.cancel).await.unwrap_err().code(), Some(errors::WORKTREE_MISSING), "it stands");
    world.worktrees.set_pinned(&first.id, false, &world.cancel).await.unwrap();
    assert_eq!(world.pass(40 * DAY).await["removed"], json!([first.id]));
}

/// Chosen among others once its conversation is gone, the one the user keeps stays, its loss agreed to or not; the other goes. A deletion
/// decided before work came into the folder is not finished over it.
#[tokio::test]
async fn a_chosen_worktree_the_user_keeps_or_worked_in_stays() {
    let (world, [kept, other, worked]) = world([FIRST, SECOND, ("s3", "third")]).await;
    world.know(|known| known.stored.clear());
    for record in [&kept, &other, &worked] {
        world.worktrees.remove_owner_lease(record, &world.cancel).await.unwrap();
    }
    let live: Arc<dyn Fn() -> HashSet<String> + Send + Sync> = Arc::new(HashSet::new);
    let ours: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| true);
    let listed = async |id: &str| world.worktrees.inspected(Some(id), true, &world.sessions(), &HashSet::new(), &world.cancel).await.unwrap().remove(0);
    let remove = async |id: &str, agreed: Option<String>| world.worktrees.remove_chosen(id, agreed, &world.sessions(), &live, &ours, &world.cancel).await;
    let row = listed(&kept.id).await;
    assert_eq!((&row["removable"], &row["pinned"], &row["favorite"]), (&json!(true), &json!(false), &json!(false)));

    // Kept between the choice and the removal.
    world.worktrees.set_pinned(&kept.id, true, &world.cancel).await.unwrap();
    assert_eq!(listed(&kept.id).await["pinned"], true);
    for agreed in [None, row["work"].as_str().map(str::to_owned)] {
        let refused = remove(&kept.id, agreed).await.unwrap_err();
        assert!(matches!(refused.detail(), Some(mixdog_protocol::DomainErrorDetail::WorktreeBusyJobs { kept: Some(why), .. }) if why == "pinned"));
    }
    assert!(Path::new(&kept.path).join("a.txt").exists());

    let mut deciding = world.record(&worked.id).await.unwrap();
    deciding.state = "deleting".into();
    deciding.extra.insert("deleting".into(), json!({ "force": false, "remaining": [] }));
    world.worktrees.put_record(&world.cancel, deciding).await.unwrap();
    assert_eq!(listed(&worked.id).await["decided"], true);
    let draft = Path::new(&worked.path).join("draft.txt");
    std::fs::write(&draft, "mine").unwrap();
    assert_eq!(listed(&worked.id).await["decided"], false);
    assert_eq!(remove(&worked.id, None).await.unwrap_err().code(), Some(errors::WORKTREE_DIRTY));
    assert!(draft.exists());

    // The terminal that stands idle there keeps it from the cleanup, and goes with it when the user removes it.
    world.users.terminal.store(true, Ordering::SeqCst);
    let report = world.pass(40 * DAY).await;
    assert!(report["kept"].as_array().unwrap().iter().any(|row| row["id"] == other.id.as_str() && row["reason"] == "in-use"), "{report}");
    assert_eq!(remove(&other.id, None).await.unwrap()["removed"], true);
    assert!(!Path::new(&other.path).exists());
}

/// A chosen worktree goes with the very work the user agreed to lose and with no other: not with a file or commit that came later or
/// that is another by now though there are as many, a repository of its own, a merge under way or somebody at work in it. Its
/// commits stay in git.
#[tokio::test]
async fn a_chosen_worktree_goes_with_what_the_user_agreed_to_lose_and_no_more() {
    let (world, first, path) = chosen_with_work().await;
    stays(&world, &first, &None, errors::WORKTREE_DIRTY, "nothing was agreed to").await;
    let (agreed, counts) = told(&world, &first).await;
    assert_eq!(counts, [Some(2), Some(1)]);
    assert_eq!(told(&world, &first).await.0, agreed, "nothing changed");
    let changed = async |why: &str| {
        let (_, now) = told(&world, &first).await;
        assert_eq!(now, counts, "{why}: as many as before");
        stays(&world, &first, &agreed, errors::WORKTREE_BUSY_JOBS, why).await;
    };
    let written = std::fs::metadata(path.join("draft.txt")).unwrap().modified().unwrap();
    let write = |name: &str, text: &str| {
        std::fs::write(path.join(name), text).unwrap();
        std::fs::File::options().write(true).open(path.join(name)).unwrap().set_modified(written).unwrap();
    };
    write("draft.txt", "more");
    changed("a changed file was edited, its size and time as before").await;
    write("draft.txt", "mine");
    std::fs::write(path.join("app.sqlite"), "more of it").unwrap();
    changed("an ignored file was written to").await;
    std::fs::rename(path.join("app.sqlite"), path.join("other.sqlite")).unwrap();
    changed("one file is there for another").await;
    git(&path, &["commit", "-q", "--amend", "-m", "mine, said better"]);
    changed("the commit is another one").await;
}

#[tokio::test]
async fn a_chosen_worktree_stays_when_work_comes_as_it_is_removed() {
    let (world, first, path) = chosen_with_work().await;
    let (agreed, _) = told(&world, &first).await;
    *world.users.entered.lock().unwrap() = Some(Box::new(|folder| std::fs::write(folder.join("draft.txt"), "edited").unwrap()));
    stays(&world, &first, &agreed, errors::WORKTREE_BUSY_JOBS, "a changed file was edited as the folder was taken").await;
    let (agreed, _) = told(&world, &first).await;
    *world.users.entered.lock().unwrap() = Some(Box::new(|folder| std::fs::write(folder.join("later.txt"), "mine").unwrap()));
    stays(&world, &first, &agreed, errors::WORKTREE_BUSY_JOBS, "a file came as the folder was taken").await;
    std::fs::remove_file(path.join("later.txt")).unwrap();
    let (agreed, _) = told(&world, &first).await;
    *world.users.closing.lock().unwrap() = Some(Box::new(|folder| std::fs::write(folder.join("later.txt"), "mine").unwrap()));
    stays(&world, &first, &agreed, errors::WORKTREE_BUSY_JOBS, "a file came from its terminal as it was closed").await;
}

#[tokio::test]
async fn a_chosen_worktree_stays_while_blocked_and_goes_with_its_work_once_it_is_not() {
    let (world, first, path) = chosen_with_work().await;
    let head = rev(&path, "HEAD");
    let (agreed, _) = told(&world, &first).await;

    std::fs::create_dir_all(path.join("own")).unwrap();
    git(&path.join("own"), &["init", "-q"]);
    std::fs::write(path.join("own/kept.txt"), "mine").unwrap();
    stays(&world, &first, &told(&world, &first).await.0, errors::WORKTREE_DIRTY, "a repository of its own").await;
    std::fs::remove_dir_all(path.join("own")).unwrap();

    let merging = PathBuf::from(git(&path, &["rev-parse", "--absolute-git-dir"])).join("MERGE_HEAD");
    std::fs::write(&merging, format!("{head}\n")).unwrap();
    stays(&world, &first, &agreed, errors::WORKTREE_DIRTY, "a merge under way").await;
    std::fs::remove_file(&merging).unwrap();

    world.users.busy.store(true, Ordering::SeqCst);
    stays(&world, &first, &agreed, errors::WORKTREE_BUSY_JOBS, "somebody at work").await;
    world.users.busy.store(false, Ordering::SeqCst);

    let gone = remove_chosen(&world, &first, agreed).await.unwrap();
    assert!(gone["removed"] == true && !path.exists(), "{gone}");
    assert_eq!(rev(&world.repo, &format!("refs/heads/{}", first.branch.as_deref().unwrap())), head);
}

/// Its folder is gone, its commit is not merged.
#[tokio::test]
async fn a_chosen_worktree_whose_folder_is_gone_goes_once_its_commits_were_agreed_to() {
    let (world, second) = chosen(SECOND).await;
    let path = PathBuf::from(&second.path);
    std::fs::write(path.join("done.txt"), "done").unwrap();
    commit(&path, "mine");
    let head = rev(&path, "HEAD");
    std::fs::remove_dir_all(&path).unwrap();
    assert_eq!(remove_chosen(&world, &second, None).await.unwrap_err().code(), Some(errors::WORKTREE_UNMERGED));
    let (agreed, _) = told(&world, &second).await;
    assert_eq!(remove_chosen(&world, &second, agreed).await.unwrap()["removed"], true);
    assert_eq!(rev(&world.repo, &format!("refs/heads/{}", second.branch.as_deref().unwrap())), head);
}

/// A worktree nobody's conversation holds, for the user to choose; `*.sqlite` is ignored.
async fn chosen(owner: (&str, &str)) -> (World, WorktreeRecord) {
    let (world, [record]) = world([owner]).await;
    world.ignore("*.sqlite\n");
    orphan(&world, &record).await;
    (world, record)
}

/// [`chosen`] with a commit, an untracked file and an ignored one.
async fn chosen_with_work() -> (World, WorktreeRecord, PathBuf) {
    let (world, record) = chosen(FIRST).await;
    let path = PathBuf::from(&record.path);
    std::fs::write(path.join("done.txt"), "done").unwrap();
    commit(&path, "mine");
    std::fs::write(path.join("draft.txt"), "mine").unwrap();
    std::fs::write(path.join("app.sqlite"), "mine").unwrap();
    (world, record, path)
}

async fn remove_chosen(world: &World, record: &WorktreeRecord, agreed: Option<String>) -> Result<Value, ScmFailure> {
    let live: Arc<dyn Fn() -> HashSet<String> + Send + Sync> = Arc::new(HashSet::new);
    let ours: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| true);
    world.worktrees.remove_chosen(&record.id, agreed, &world.sessions(), &live, &ours, &world.cancel).await
}

/// The work the user is shown of `record`, and how many changed files and unmerged commits.
async fn told(world: &World, record: &WorktreeRecord) -> (Option<String>, [Option<u64>; 2]) {
    let row = world.worktrees.inspected(Some(&record.id), true, &world.sessions(), &HashSet::new(), &world.cancel).await.unwrap().remove(0);
    (Some(row["work"].as_str().unwrap().to_owned()), [row["dirty"].as_u64(), row["unmerged"].as_u64()])
}

async fn stays(world: &World, record: &WorktreeRecord, agreed: &Option<String>, code: &str, why: &str) {
    let kept = remove_chosen(world, record, agreed.clone()).await;
    assert_eq!(kept.expect_err(why).code(), Some(code), "{why}");
    assert!(Path::new(&record.path).join("draft.txt").exists() && world.record(&record.id).await.unwrap().state == "ready", "{why}");
}

/// Nothing goes before a day has passed over the notice of how many worktrees it is about: neither on a full volume, nor while no app
/// was there to show it, nor by the notice an earlier rule gave, which was about fewer.
#[tokio::test]
async fn the_first_cleanup_is_announced_and_waits_for_a_day() {
    let (world, [first, second]) = world([FIRST, SECOND]).await;
    std::fs::write(Path::new(&second.path).join("draft.txt"), "mine").unwrap();
    let marker = world.store().join("first-cleanup.json");
    std::fs::write(&marker, r#"{"toldAt":0}"#).unwrap();
    let (told, shown): (Arc<Mutex<Vec<usize>>>, Arc<AtomicBool>) = Default::default();
    let at = |later: i64| {
        let (sink, shown) = (told.clone(), shown.clone());
        let notice = move |going| {
            sink.lock().unwrap().push(going);
            shown.load(Ordering::SeqCst)
        };
        CleanupOptions { notice: Arc::new(notice), ..world.at(later) }
    };
    let pass = async |later: i64| {
        let report = world.worktrees.run_worktree_cleanup(&world.sessions(), &at(later), &world.cancel).await.unwrap();
        (report["removed"].clone(), std::mem::take(&mut *told.lock().unwrap()))
    };
    world.volume(true);
    let reclaim = async |later: i64| world.worktrees.reclaim_idle_worktrees(&world.sessions(), &at(later), &world.cancel).await.unwrap();
    assert_eq!(pass(HOUR).await, (json!([]), vec![]), "nothing goes, nothing is said");
    assert_eq!(pass(2 * DAY).await, (json!([]), vec![1]));
    assert_eq!(pass(4 * DAY).await, (json!([]), vec![1]), "no app had it");
    shown.store(true, Ordering::SeqCst);
    assert_eq!(reclaim(5 * DAY).await, 0);
    assert_eq!(std::mem::take(&mut *told.lock().unwrap()), [1]);
    assert_eq!(pass(3 * DAY).await, (json!([]), vec![]), "the clock was set back");
    assert_eq!(pass(6 * DAY - HOUR).await, (json!([]), vec![]));
    assert_eq!(reclaim(6 * DAY - HOUR).await, 0);
    assert_eq!(pass(6 * DAY).await, (json!([first.id]), vec![]));
}

/// Recovery deletes what earlier removals left in the trash of a store, and lists nothing through a link on the way there: what a
/// linked trash or store leads to is somebody's.
#[tokio::test]
async fn a_linked_trash_leads_no_recovery_to_the_files_behind_it() {
    let (world, [first]) = world([FIRST]).await;
    let mut options = world.at(0);
    options.settings = Some(WorktreeSettings { auto_cleanup: false, ..a_day() });
    let pass = async || world.worktrees.run_worktree_cleanup(&world.sessions(), &options, &world.cancel).await.unwrap();
    let store = Path::new(&first.path).parent().unwrap().to_path_buf();
    let theirs = tempfile::tempdir().unwrap();
    let file = |folder: &str| {
        let path = theirs.path().join(folder).join("photos").join("one.jpg");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "theirs").unwrap();
        path
    };
    let (behind_trash, behind_store) = (file("a"), file("b/.trash"));
    link_dir(&theirs.path().join("a"), &store.join(".trash"));
    link_dir(&theirs.path().join("b"), &world.store().join("0123456789abcdef"));
    pass().await;
    assert!(behind_trash.exists() && behind_store.exists());

    // Nor is a checkout moved into it.
    world.worktrees.set_pinned(&first.id, false, &world.cancel).await.unwrap();
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([]));
    assert!(Path::new(&first.path).join("a.txt").exists() && behind_trash.exists());

    std::fs::remove_dir(store.join(".trash")).or_else(|_| std::fs::remove_file(store.join(".trash"))).unwrap();
    // Of the trash itself only what a removal moved there goes: by the name it gives, which earlier versions gave without a record,
    // unless a record tells of another folder.
    let trash = store.join(".trash");
    let left = |name: &str, record: Option<Value>| {
        std::fs::create_dir_all(trash.join(name)).unwrap();
        std::fs::write(trash.join(name).join("a.txt"), "a").unwrap();
        if let Some(record) = record {
            std::fs::write(trash.join(format!("{name}.json")), record.to_string()).unwrap();
        }
        trash.join(name)
    };
    let of = |id: &str| Some(json!({ "folder": id }));
    let ours = [
        left("tidy-otter-12-1790000000000-0", of("tidy-otter")),
        left("tidy-otter-12-1790000000000-1", Some(json!({ "folder": Path::new("tidy-otter").join("target") }))),
        left("tidy-otter-12-1790000000000-2", None),
    ];
    let stays = [
        left("photos", None),
        left("album", of("album")),
        left("trip-2024-05-01", None),
        left("tidy-otter-12-1790000000000-3", of("another")),
        left("tidy-otter-12-1790000000000-4.old", None),
    ];
    pass().await;
    assert!(ours.iter().all(|folder| !folder.exists()) && stays.iter().all(|folder| folder.join("a.txt").exists()));
    assert!(ours.iter().all(|folder| !folder.with_file_name(format!("{}.json", folder.file_name().unwrap().display())).exists()), "nor their records");
}

/// Nobody's conversation, so any pass takes `record` once it is clean and merged.
async fn orphan(world: &World, record: &WorktreeRecord) {
    world.know(|known| known.stored.clear());
    world.worktrees.remove_owner_lease(record, &world.cancel).await.unwrap();
}

/// A checkout that cannot be looked at is neither clean nor deleted: nothing about it changes until it is back.
#[tokio::test]
async fn a_worktree_on_a_volume_that_is_away_stays_as_it_was() {
    let (world, [first]) = world([FIRST]).await;
    let draft = Path::new(&first.path).join("draft.txt");
    std::fs::write(&draft, "mine").unwrap();
    orphan(&world, &first).await;
    let before = world.record(&first.id).await;
    let root = Path::new(&first.path).parent().unwrap();
    let (volume, away) = (world.data.path().join("volume"), world.data.path().join("away"));
    std::fs::rename(root, &volume).unwrap();
    link_dir(&volume, root);
    assert!(draft.exists());
    std::fs::rename(&volume, &away).unwrap();

    let report = world.pass(25 * HOUR).await;
    assert_eq!((&report["removed"], &report["pruned"]), (&json!([]), &json!([])), "{report}");
    let request = RemoveRequest { entry_id: first.id.clone(), force: true, ..RemoveRequest::default() };
    assert!(world.worktrees.remove_managed(request, &world.cancel).await.is_err());
    assert_eq!(world.record(&first.id).await, before);
    assert!(world.worktrees.automatic_keep_paths(&first, false, &world.cancel).await.is_err(), "it is not known to be clean");
    std::fs::rename(&away, &volume).unwrap();
    assert!(draft.exists());
    assert_eq!(world.registered(), 2);
}

/// Commits with nothing written down to measure them against are not known to be merged.
#[tokio::test]
async fn commits_measured_against_nothing_keep_their_worktree() {
    let (world, [first]) = world([FIRST]).await;
    std::fs::write(Path::new(&first.path).join("new.txt"), "new\n").unwrap();
    commit(Path::new(&first.path), "work");
    let record = WorktreeRecord { merge_target: None, base_commit: None, ..world.record(&first.id).await.unwrap() };
    world.worktrees.put_record(&world.cancel, record).await.unwrap();
    orphan(&world, &first).await;
    let report = world.pass(25 * HOUR).await;
    assert_eq!(report["removed"], json!([]), "{report}");
    assert!(Path::new(&first.path).join("new.txt").exists());
}

/// The day an archived worktree is left alone counts from when it was archived, not from when it was made. What goes then comes back
/// with its conversation.
#[tokio::test]
async fn an_archived_worktree_has_its_day_from_the_archiving() {
    let (world, [first]) = world([FIRST]).await;
    let mut record = world.record(&first.id).await.unwrap();
    record.created_at -= 40 * DAY;
    world.worktrees.put_record(&world.cancel, record).await.unwrap();
    world.worktrees.remove_owner_lease(&first, &world.cancel).await.unwrap();
    world.worktrees.set_session_worktrees_disposable(&HashSet::from(["s1".to_owned()]), true, &world.cancel).await.unwrap();
    let removed = async |later: i64| {
        let options = CleanupOptions {
            live: HashSet::new(),
            current_live: Arc::new(HashSet::new),
            settings: Some(WorktreeSettings { max_worktrees: 0, unused_days: 0, cleanup_archived: true, ..WorktreeSettings::default() }),
            ..world.at(later)
        };
        world.worktrees.run_worktree_cleanup(&world.sessions(), &options, &world.cancel).await.unwrap()["removed"].clone()
    };
    assert_eq!(removed(23 * HOUR).await, json!([]));
    assert_eq!(removed(25 * HOUR).await, json!([first.id]));
    restored(world.turn(Path::new(&first.path), "s1").await.unwrap());
}

/// A link made for a folder comes back as one, whatever stands at its target by then.
#[tokio::test]
async fn a_restored_link_is_of_the_kind_it_was() {
    let (world, [first]) = world([FIRST]).await;
    world.ignore("shared\n");
    let (link, target) = (Path::new(&first.path).join("shared"), world.data.path().join("elsewhere"));
    std::fs::create_dir_all(&target).unwrap();
    link_dir(&target, &link);
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([first.id]));
    std::fs::remove_dir(&target).unwrap();
    std::fs::write(&target, "a file now").unwrap();
    restored(world.turn(Path::new(&first.path), "s1").await.unwrap());
    let meta = std::fs::symlink_metadata(&link).unwrap();
    assert!(meta.file_type().is_symlink());
    #[cfg(windows)]
    assert_ne!(std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x10, 0, "a folder's link");
}

/// Work is what all of it was: when the file that made a folder work goes, what stays beside it does not stand for it.
#[tokio::test]
async fn work_that_went_is_not_vouched_for_by_what_stayed_beside_it() {
    let (world, [first]) = world([FIRST]).await;
    let folder = Path::new(&first.path).join(".mixdog");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("project.id"), "an-id").unwrap();
    std::fs::write(folder.join("the user's.txt"), "mine").unwrap();
    let pass = async |later: i64| {
        let report = world.pass(later).await;
        (report["removed"].clone(), world.worktrees.looks.swap(0, Ordering::SeqCst))
    };
    assert_eq!(pass(25 * HOUR).await, (json!([]), 1));
    assert_eq!(pass(26 * HOUR).await, (json!([]), 0), "nothing changed");
    std::fs::remove_file(folder.join("the user's.txt")).unwrap();
    assert_eq!(pass(27 * HOUR).await, (json!([first.id]), 1));
}

/// A deletion that was cut short is finished only over what was there when it was decided, by what each file was like and not by when
/// it was written: ignored files count, what the deletion already took does not, and where nothing tells what was there it stays.
#[tokio::test]
async fn an_agreed_deletion_is_not_finished_over_later_work() {
    let (world, [half, edited, ignored, untold]) = world([FIRST, SECOND, ("s3", "third"), ("s4", "fourth")]).await;
    world.ignore("*.sqlite\ntarget/\n");
    let at = |record: &WorktreeRecord, name: &str| Path::new(&record.path).join(name);
    for record in [&half, &edited, &ignored, &untold] {
        std::fs::write(at(record, "draft.txt"), "mine").unwrap();
        std::fs::write(at(record, "app.sqlite"), "mine").unwrap();
        std::fs::create_dir_all(at(record, "target")).unwrap();
        std::fs::write(at(record, "target/CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55\n").unwrap();
        std::fs::write(at(record, "target/app"), "built").unwrap();
        let local = world.worktrees.automatic_keep_paths(record, false, &world.cancel).await.unwrap();
        let files = world.worktrees.files_now(record, local.work(), false, &world.cancel).await.unwrap();
        assert_eq!((files.len(), local.made_again.len()), (2, 1));
        let mut deciding = world.record(&record.id).await.unwrap();
        deciding.state = "deleting".into();
        let head = rev(Path::new(&record.path), "HEAD");
        let mut deleting = json!({ "force": true, "headCommit": head, "startedAt": now_ms() + DAY, "remaining": [],
            "held": { "files": files, "madeAgain": local.made_again } });
        if record.id == untold.id {
            deleting.as_object_mut().unwrap().remove("held");
        }
        deciding.extra.insert("deleting".into(), deleting);
        world.worktrees.put_record(&world.cancel, deciding).await.unwrap();
    }
    for taken in ["a.txt", "draft.txt", "target/CACHEDIR.TAG"] {
        std::fs::remove_file(at(&half, taken)).unwrap();
    }
    std::fs::write(at(&edited, "draft.txt"), "more").unwrap();
    std::fs::write(at(&ignored, "app.sqlite"), "more").unwrap();
    let report = world.pass(0).await;
    assert_eq!(report["removed"], json!([half.id]), "{report}");
    for (kept, file) in [(&edited, "draft.txt"), (&ignored, "app.sqlite"), (&untold, "draft.txt")] {
        assert!(at(kept, file).exists() && world.record(&kept.id).await.unwrap().state == "ready", "{}", kept.id);
    }
}
