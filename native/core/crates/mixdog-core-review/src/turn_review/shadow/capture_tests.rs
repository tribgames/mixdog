#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup: real directories and a real git")]

use std::collections::HashSet;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::turn_review::ReviewContent;

use super::super::disk::LaneDisk;
use super::super::ports::BlockingJob;
use super::super::ports::CurrentFile;
use super::super::ports::CurrentSymlink;
use super::super::ports::CurrentText;
use super::super::ports::FileStamp;
use super::super::ports::GitOptions;
use super::super::ports::GitRun;
use super::super::ports::LinkStat;
use super::super::ports::ReadJob;
use super::super::ports::ReviewDisk;
use super::super::ports::ReviewGit;
use super::super::ports::SnapshotReview;
use super::super::ports::WorktreeBase;
use super::super::scm_ports::ScmGit;
use super::super::snapshot::ShadowSnapshot;
use super::super::tests::commit_all;
use super::super::tests::copy_tree;
use super::super::tests::empty_git_repo_template;
use super::Root;
use super::ShadowRepos;

/// The real disk, except that the rename publishing a capture's index is followed at once by
/// another process's rename of `swap` over the same index.
struct RaceDisk {
    inner: LaneDisk,
    swap: Mutex<Option<PathBuf>>,
}

#[async_trait]
impl ReviewDisk for RaceDisk {
    async fn read(&self, path: &Path) -> std::io::Result<Option<Vec<u8>>> {
        self.inner.read(path).await
    }
    async fn stat(&self, path: &Path) -> std::io::Result<Option<FileStamp>> {
        self.inner.stat(path).await
    }
    async fn write_atomic(&self, path: &Path, bytes: Vec<u8>) -> std::io::Result<()> {
        self.inner.write_atomic(path, bytes).await
    }
    async fn remove(&self, path: &Path) -> std::io::Result<()> {
        self.inner.remove(path).await
    }
    async fn list(&self, dir: &Path) -> std::io::Result<Vec<(String, FileStamp)>> {
        self.inner.list(dir).await
    }
    async fn create_dir_all(&self, dir: &Path) -> std::io::Result<()> {
        self.inner.create_dir_all(dir).await
    }
    async fn lstat(&self, path: &Path) -> std::io::Result<Option<LinkStat>> {
        self.inner.lstat(path).await
    }
    async fn blocking_read(&self, job: ReadJob) -> std::io::Result<()> {
        self.inner.blocking_read(job).await
    }
    async fn blocking(&self, lock: Option<(&Path, Duration)>, job: BlockingJob) -> std::io::Result<()> {
        self.inner.blocking(lock, job).await
    }
    async fn current_file(&self, root: &str, path: &str) -> CurrentFile {
        self.inner.current_file(root, path).await
    }
    async fn current_symlink(&self, root: &str, path: &str) -> CurrentSymlink {
        self.inner.current_symlink(root, path).await
    }
    async fn read_bounded(&self, file: &Path, max_bytes: u64) -> Option<Vec<u8>> {
        self.inner.read_bounded(file, max_bytes).await
    }
    async fn file_digest(&self, file: &Path, max_bytes: u64) -> Option<String> {
        self.inner.file_digest(file, max_bytes).await
    }
    async fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        self.inner.rename(from, to).await?;
        let publishes = from.file_name().is_some_and(|n| n.to_string_lossy().starts_with("index.capture-"));
        let swap = if publishes { self.swap.lock().unwrap().take() } else { None };
        if let Some(swap) = swap {
            std::fs::rename(swap, to)?;
        }
        Ok(())
    }
    async fn copy_file(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        self.inner.copy_file(from, to).await
    }
    async fn hard_link(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        self.inner.hard_link(from, to).await
    }
    async fn remove_tree(&self, dir: &Path) -> std::io::Result<()> {
        self.inner.remove_tree(dir).await
    }
    async fn measure_shadow_tree(&self, store_dir: &Path, dir: &Path) -> std::io::Result<(bool, u64)> {
        self.inner.measure_shadow_tree(store_dir, dir).await
    }
    async fn remove_shadow_tree(&self, store_dir: &Path, dir: &Path) -> std::io::Result<(u64, Option<std::io::Error>)> {
        self.inner.remove_shadow_tree(store_dir, dir).await
    }
    async fn remove_shadow_tree_deferring(&self, store_dir: &Path, dir: &Path, last_file: &str) -> std::io::Result<(u64, Option<std::io::Error>)> {
        self.inner.remove_shadow_tree_deferring(store_dir, dir, last_file).await
    }
    async fn list_shadow_dirs(&self, store_dir: &Path) -> std::io::Result<Vec<String>> {
        self.inner.list_shadow_dirs(store_dir).await
    }
    async fn is_dir(&self, path: &Path) -> bool {
        self.inner.is_dir(path).await
    }
    async fn current_text(&self, root: &str, path: &str) -> CurrentText {
        self.inner.current_text(root, path).await
    }
    fn now_ms(&self) -> f64 {
        self.inner.now_ms()
    }
}

struct Rig {
    disk: Arc<RaceDisk>,
    root: Arc<Root>,
    _repos: ShadowRepos,
    _processes: Arc<mixdog_spawn::LocalProcessManager>,
    _dir: tempfile::TempDir,
}

/// A committed worktree with two ignored files of equal name length; the shadow index holds
/// `ign1.txt` (forced in, as a tool's write of an ignored file would be).
async fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    copy_tree(&empty_git_repo_template().join("repo"), &ws);
    std::fs::write(ws.join(".gitignore"), b"ign*.txt\n").unwrap();
    std::fs::write(ws.join("a.txt"), b"a\n").unwrap();
    commit_all(&ws);
    std::fs::write(ws.join("ign1.txt"), b"x\n").unwrap();
    std::fs::write(ws.join("ign2.txt"), b"x\n").unwrap();

    let tokens = mixdog_rt::testing::tokens();
    let processes = Arc::new(mixdog_spawn::LocalProcessManager::new(tokens.spawn_io, mixdog_spawn::ProcessConfig::default()));
    let scm = mixdog_scm::engine::Scm::new(processes.clone(), tokens.maintenance_io, dir.path().join("scm-scratch"));
    let disk = Arc::new(RaceDisk { inner: LaneDisk::new(tokens), swap: Mutex::new(None) });
    let git: Arc<dyn ReviewGit> = Arc::new(ScmGit::new(scm));
    let repos = ShadowRepos::new(dir.path().join("data"), git, disk.clone());
    let root_path = repos.repository_root(&ws.to_string_lossy()).await.unwrap();
    let root = repos.state_for_root(root_path.as_str());
    root.ensure_state().await.unwrap();
    root.shadow_at(&root.git_dir.join("index"), &["add", "--force", "ign1.txt"], Vec::new(), false).await.unwrap();
    Rig { _dir: dir, _processes: processes, _repos: repos, disk, root }
}

/// A copy of the shadow index holding `ign2.txt` in place of `ign1.txt`, and its tree.
async fn other_index(root: &Root) -> (PathBuf, String) {
    let other = root.git_dir.join("other-index");
    std::fs::copy(root.git_dir.join("index"), &other).unwrap();
    root.shadow_at(&other, &["rm", "--cached", "-q", "ign1.txt"], Vec::new(), false).await.unwrap();
    root.shadow_at(&other, &["add", "--force", "ign2.txt"], Vec::new(), false).await.unwrap();
    let out = root.shadow_at(&other, &["write-tree"], Vec::new(), false).await.unwrap();
    (other, String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// The index rewritten in place with other entries of the same length and its old modification
/// time: the capture is that index's tree, not the one the earlier bytes wrote.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_index_rewritten_in_place_to_the_same_size_and_time_is_captured_afresh() {
    let rig = rig().await;
    let root = &rig.root;
    let _lock = root.lock().await;
    let none = HashSet::new();
    let first = root.capture_tree(&none, None).await.unwrap();
    assert_eq!(root.capture_tree(&none, None).await.unwrap(), first);

    let (other, other_tree) = other_index(root).await;
    assert_ne!(other_tree, first);
    let store = root.git_dir.join("index");
    let bytes = std::fs::read(&other).unwrap();
    assert_eq!(bytes.len() as u64, std::fs::metadata(&store).unwrap().len(), "the rewrite keeps the size");
    let modified = std::fs::metadata(&store).unwrap().modified().unwrap();
    let mut file = std::fs::OpenOptions::new().write(true).truncate(true).open(&store).unwrap();
    file.write_all(&bytes).unwrap();
    file.set_modified(modified).unwrap();
    drop(file);

    assert_eq!(root.capture_tree(&none, None).await.unwrap(), other_tree);
}

/// Another process publishes its index right after this capture published its own: the next
/// capture is that index's tree, not the one this capture wrote.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_index_another_process_publishes_right_after_a_capture_is_captured_afresh() {
    let rig = rig().await;
    let root = &rig.root;
    let _lock = root.lock().await;
    let none = HashSet::new();
    let (other, other_tree) = other_index(root).await;
    *rig.disk.swap.lock().unwrap() = Some(other);
    let first = root.capture_tree(&none, None).await.unwrap();
    assert_ne!(other_tree, first);
    assert!(rig.disk.swap.lock().unwrap().is_none(), "the other index was published");

    assert_eq!(root.capture_tree(&none, None).await.unwrap(), other_tree);
}

struct SeenGit {
    inner: ScmGit,
    calls: Mutex<Vec<String>>,
    /// The output a tree listing may give before it fails, in place of the real limit.
    listing_limit: Option<u64>,
}

#[async_trait]
impl ReviewGit for SeenGit {
    async fn run_with(&self, cwd: &str, args: &[String], input: Vec<u8>, options: &GitOptions) -> Result<GitRun, String> {
        self.calls.lock().unwrap().push(args.join(" "));
        let mut options = options.clone();
        if args.iter().any(|arg| arg == "ls-tree") {
            options.max_bytes = self.listing_limit.or(options.max_bytes);
        }
        self.inner.run_with(cwd, args, input, &options).await
    }
}

fn seen_repos(dir: &Path, listing_limit: Option<u64>) -> (Arc<SeenGit>, ShadowRepos, Arc<mixdog_spawn::LocalProcessManager>) {
    let tokens = mixdog_rt::testing::tokens();
    let processes = Arc::new(mixdog_spawn::LocalProcessManager::new(tokens.spawn_io, mixdog_spawn::ProcessConfig::default()));
    let scm = mixdog_scm::engine::Scm::new(processes.clone(), tokens.maintenance_io, dir.join("scm-scratch"));
    let git = Arc::new(SeenGit { inner: ScmGit::new(scm), calls: Mutex::default(), listing_limit });
    let repos = ShadowRepos::new(dir.join("data"), git.clone(), Arc::new(LaneDisk::new(tokens)));
    (git, repos, processes)
}

/// Files that are not there, more than one command line can name.
fn absent_files() -> Vec<String> {
    (0..900).map(|n| format!("native/core/crates/some-crate/src/removed/file-{n:04}.rs")).collect()
}

/// A session's scope past any command line (Windows starts none over 32,767 characters): its review lists what it changed, no
/// other session's file, with no Git process per path; read again over the same trees it is not diffed again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_session_that_owns_thousands_of_paths_is_reviewed_at_the_cost_of_what_changed() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    copy_tree(&empty_git_repo_template().join("repo"), &ws);
    std::fs::write(ws.join("a.txt"), b"a\n").unwrap();
    std::fs::write(ws.join("other.txt"), b"other\n").unwrap();
    commit_all(&ws);
    let (git, repos, _processes) = seen_repos(dir.path(), None);
    let worktree = ws.to_string_lossy().into_owned();
    let turn = ShadowSnapshot::create(&repos, &worktree).await.unwrap();
    let start = turn.baseline_tree();

    std::fs::write(ws.join("a.txt"), b"b\n").unwrap();
    std::fs::write(ws.join("other.txt"), b"another session\n").unwrap();
    std::fs::create_dir(ws.join("vendor")).unwrap();
    std::fs::write(ws.join("vendor/new.txt"), b"new\n").unwrap();
    let gone = absent_files();
    let mut owned = gone.clone();
    owned.extend(["a.txt", "vendor/new.txt"].map(str::to_owned));
    let first_states: Vec<serde_json::Value> = gone[..40].iter().map(|path| serde_json::json!({"path": path, "oid": null})).collect();

    git.calls.lock().unwrap().clear();
    let review = ShadowSnapshot::resume(&repos, &worktree, &start, &owned, &first_states).await.expect("the review of a wide scope").review();
    let paths = |review: &SnapshotReview| {
        let mut paths: Vec<String> = review.files.iter().map(|file| file["path"].as_str().unwrap().to_owned()).collect();
        paths.sort();
        paths
    };
    assert_eq!(paths(&review), ["a.txt", "vendor/new.txt"]);
    assert!(review.patch.contains("+b") && review.patch.contains("+new") && !review.patch.contains("another session"));
    let calls = std::mem::take(&mut *git.calls.lock().unwrap());
    assert!(calls.iter().all(|call| call.len() < 32_767), "a command line Windows refuses");
    let count = |calls: &[String], words: &str| calls.iter().filter(|call| call.contains(words)).count();
    assert_eq!(count(&calls, " update-index "), 2, "the first states, and the scope: {calls:#?}");

    let again = ShadowSnapshot::resume(&repos, &worktree, &start, &owned, &first_states).await.unwrap().review();
    assert_eq!(paths(&again), paths(&review));
    assert_eq!(again.patch, review.patch);
    let calls = std::mem::take(&mut *git.calls.lock().unwrap());
    assert_eq!((count(&calls, " diff "), count(&calls, " diff-tree ")), (0, 0), "{calls:#?}");

    // A turn that first touched as many paths folds their first states in.
    for path in &gone {
        turn.record_file_change(&ws.join(path).to_string_lossy(), &ReviewContent::Absent);
    }
    git.calls.lock().unwrap().clear();
    turn.refresh(false).await;
    assert_eq!(turn.last_capture_error(), None);
    assert_eq!(paths(&turn.review()), ["a.txt", "other.txt", "vendor/new.txt"]);
    assert!(git.calls.lock().unwrap().iter().all(|call| call.len() < 32_767));
}

/// The first states of more paths than one command line takes are folded in whatever the repository holds beside them: here what
/// Git may answer is less than a listing of the whole tree.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn first_states_are_folded_in_however_large_the_repository_is() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    copy_tree(&empty_git_repo_template().join("repo"), &ws);
    std::fs::write(ws.join("a.txt"), b"a\n").unwrap();
    let beside = ws.join("files/of/the/repository/no/turn/touches");
    std::fs::create_dir_all(&beside).unwrap();
    for n in 0..400 {
        std::fs::write(beside.join(format!("file-{n:04}.txt")), b"x\n").unwrap();
    }
    commit_all(&ws);
    let (git, repos, _processes) = seen_repos(dir.path(), Some(16 * 1024));
    let turn = ShadowSnapshot::create(&repos, &ws.to_string_lossy()).await.unwrap();
    let gone = absent_files();
    for path in &gone {
        turn.record_file_change(&ws.join(path).to_string_lossy(), &ReviewContent::Absent);
    }
    turn.record_file_change(&ws.join("a.txt").to_string_lossy(), &ReviewContent::bytes(b"a\n".to_vec()));
    git.calls.lock().unwrap().clear();
    turn.refresh(false).await;
    let mut folded: Vec<String> = turn.baseline_files().iter().map(|file| file["path"].as_str().unwrap().to_owned()).collect();
    folded.sort();
    assert_eq!(folded, gone, "every first state but the one the tree holds");
    assert!(git.calls.lock().unwrap().iter().all(|call| call.len() < 32_767));
}

/// The scratch index of a review that ended midway, and its lock, are gone once the next start uses the repository; the
/// process they belong to keeps them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_scratch_index_left_midway_does_not_outlive_the_next_start() {
    let rig = rig().await;
    let root = &rig.root;
    let left = ["index.scope-4242-7", "index.scope-4242-7.lock"].map(|name| root.git_dir.join(name));
    for path in &left {
        std::fs::write(path, b"left").unwrap();
    }
    {
        let _lock = root.lock().await;
        root.ensure_state().await.unwrap();
        root.capture_tree(&HashSet::new(), None).await.unwrap();
    }
    assert!(left.iter().all(|path| path.exists()), "no later use of the same process takes them away");

    let restarted = ShadowRepos::new(root.repos.store.clone(), root.repos.git.clone(), root.repos.disk.clone());
    let next = restarted.state_for_root(&root.root);
    let _lock = next.lock().await;
    next.ensure_state().await.unwrap();
    assert_eq!(left.map(|path| path.exists()), [false, false]);
}

/// A committed worktree of `[id]/page.tsx` and `i/page.tsx`, a name the first matches as a pattern, and a turn that begins there
/// and in which both change.
async fn turn_beside_a_look_alike(dir: &Path) -> (ShadowRepos, Arc<ShadowSnapshot>, Arc<mixdog_spawn::LocalProcessManager>) {
    let ws = dir.join("ws");
    copy_tree(&empty_git_repo_template().join("repo"), &ws);
    let files = ["[id]/page.tsx", "i/page.tsx"].map(|path| ws.join(path));
    for file in &files {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, b"a\n").unwrap();
    }
    commit_all(&ws);
    let (_git, repos, processes) = seen_repos(dir, None);
    let turn = ShadowSnapshot::create(&repos, &ws.to_string_lossy()).await.unwrap();
    for file in &files {
        std::fs::write(file, b"b\n").unwrap();
    }
    turn.refresh(true).await;
    (repos, turn, processes)
}

/// The review of a session that owns `[id]/page.tsx` shows no file its name matches as a pattern.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_review_shows_no_file_an_owned_path_matches_as_a_pattern() {
    let dir = tempfile::tempdir().unwrap();
    let (repos, turn, _processes) = turn_beside_a_look_alike(dir.path()).await;
    let owned = ["[id]/page.tsx".to_owned()];
    let review = ShadowSnapshot::resume(&repos, &turn.root(), &turn.baseline_tree(), &owned, &[]).await.expect("the review").review();
    let files: Vec<&str> = review.files.iter().map(|file| file["path"].as_str().unwrap()).collect();
    assert_eq!(files, ["[id]/page.tsx"]);
    assert_eq!(review.patch.matches("diff --git").count(), 1, "{}", review.patch);
}

/// A leading `:` is part of the name, in a session's scope and in the first states a turn records.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_path_with_a_leading_colon_fails_no_review() {
    let dir = tempfile::tempdir().unwrap();
    let (repos, turn, _processes) = turn_beside_a_look_alike(dir.path()).await;
    let root = repos.state_for_root(&turn.root());
    let owned = ["i/page.tsx", ":(odd)/page.tsx"].map(str::to_owned);
    let scoped = root.diff_trees(&turn.baseline_tree(), &turn.current_tree(), Some(&owned)).await.map(|review| review.files.len());

    let file = |path: &str| Path::new(&turn.root()).join(path).to_string_lossy().into_owned();
    turn.record_file_change(&file(&owned[1]), &ReviewContent::Absent);
    turn.record_file_change(&file(":(odd)/found.tsx"), &ReviewContent::bytes(b"a\n".to_vec()));
    turn.refresh(false).await;
    let recorded: Vec<String> = turn.baseline_files().iter().map(|file| file["path"].as_str().unwrap().to_owned()).collect();
    assert_eq!((scoped, recorded), (Ok(1), vec![owned[1].clone()]));
}
