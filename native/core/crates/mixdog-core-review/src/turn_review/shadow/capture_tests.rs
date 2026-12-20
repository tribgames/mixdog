#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup: real directories and a real git")]

use std::collections::HashSet;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;

use super::super::disk::LaneDisk;
use super::super::ports::BlockingJob;
use super::super::ports::CurrentFile;
use super::super::ports::CurrentSymlink;
use super::super::ports::CurrentText;
use super::super::ports::FileStamp;
use super::super::ports::LinkStat;
use super::super::ports::ReadJob;
use super::super::ports::ReviewDisk;
use super::super::ports::ReviewGit;
use super::super::scm_ports::ScmGit;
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
    git(&ws, &["add", "."]);
    git(&ws, &["commit", "-q", "-m", "init"]);
    std::fs::write(ws.join("ign1.txt"), b"x\n").unwrap();
    std::fs::write(ws.join("ign2.txt"), b"x\n").unwrap();

    let tokens = mixdog_rt::testing::tokens();
    let processes = Arc::new(mixdog_spawn::LocalProcessManager::new(tokens.spawn_io, mixdog_spawn::ProcessConfig::default()));
    let scm = mixdog_scm::engine::Scm::new(processes.clone(), tokens.maintenance_io, dir.path().join("scm-scratch"));
    let disk = Arc::new(RaceDisk { inner: LaneDisk::new(tokens), swap: Mutex::new(None) });
    let git: Arc<dyn ReviewGit> = Arc::new(ScmGit::new(scm));
    let repos = ShadowRepos::new(dir.path().join("data"), git, disk.clone());
    let root_path = repos.repository_root(&ws.to_string_lossy()).await.unwrap();
    let root = repos.state_for_root(&root_path);
    root.ensure_state().await.unwrap();
    root.shadow_at(&root.git_dir.join("index"), &["add", "--force", "ign1.txt"], Vec::new(), false).await.unwrap();
    Rig { _dir: dir, _processes: processes, _repos: repos, disk, root }
}

fn git(cwd: &Path, args: &[&str]) {
    let out = mixdog_scm::git_launch::std_command().args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).current_dir(cwd).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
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
