#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "tests build real work trees and inspect bounded walks")]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use mixdog_core_api::domain::common::{AbsPath, EventSource};
use mixdog_core_api::domain::fs::{
    DirEntry, EntryKind, FileBytes, FileService, FileStat, FsError, LocatorStat, ReadRange, SearchClass, SearchMatch, SearchRequest, VersionedReader,
    WalkEntry, WalkRequest, WriteRequest,
};
use mixdog_core_api::domain::mock::MockFileService;
use mixdog_core_api::domain::tool::Tool;
use mixdog_rt::{DurabilityIo, InteractiveIo, MaintenanceIo};
use mixdog_workspace::localfs::LocalFileService;
use serde_json::json;
use tokio::sync::Barrier;

use super::read::ReadTool;
use super::tests::{context_seeded, context_seeded_local, small_dir, text_of};
use super::{FindTool, GlobTool, GrepTool};

#[derive(Default)]
struct SpyState {
    walk_requests: Mutex<Vec<WalkRequest>>,
    stat_paths: Mutex<Vec<AbsPath>>,
    stat_locator_paths: Mutex<Vec<AbsPath>>,
    lstat_locator_paths: Mutex<Vec<AbsPath>>,
    read_versioned_calls: Mutex<Vec<(AbsPath, u64)>>,
    open_read_versioned_calls: Mutex<Vec<AbsPath>>,
    search_text_requests: Mutex<Vec<SearchRequest>>,
    search_summary_requests: Mutex<Vec<SearchRequest>>,
    search_text_emitted: AtomicUsize,
    search_summary_emitted: AtomicUsize,
    stat_delay_ms: u64,
    strip_walk_mtime: bool,
    flood_list_dir: bool,
    search_barrier: Option<Arc<Barrier>>,
    newest_path: Option<AbsPath>,
    symlink_paths: Vec<AbsPath>,
    on_walk_close: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// Every text search is a [`StuckSearch`], set to true when it is dropped.
    stuck_search: Option<Arc<AtomicBool>>,
}

/// A search whose producer is stuck in a read: it never yields, and its close waits for that read to return.
struct StuckSearch {
    dropped: Arc<AtomicBool>,
}

#[async_trait]
impl EventSource<Result<SearchMatch, FsError>> for StuckSearch {
    async fn next(&mut self) -> Option<Result<SearchMatch, FsError>> {
        std::future::pending().await
    }

    async fn close(&mut self) {
        std::future::pending::<()>().await;
    }
}

impl Drop for StuckSearch {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

struct CloseHookSource<T> {
    inner: Box<dyn EventSource<T>>,
    on_close: Option<Box<dyn FnOnce() + Send>>,
}

#[async_trait]
impl<T: Send> EventSource<T> for CloseHookSource<T> {
    async fn next(&mut self) -> Option<T> {
        self.inner.next().await
    }

    async fn close(&mut self) {
        self.inner.close().await;
        if let Some(hook) = self.on_close.take() {
            hook();
        }
    }
}

struct BarrierSource {
    inner: Box<dyn EventSource<Result<SearchMatch, FsError>>>,
    barrier: Option<Arc<Barrier>>,
    state: Arc<SpyState>,
    summary: bool,
}

#[async_trait]
impl EventSource<Result<SearchMatch, FsError>> for BarrierSource {
    async fn next(&mut self) -> Option<Result<SearchMatch, FsError>> {
        if let Some(barrier) = self.barrier.take() {
            tokio::time::timeout(Duration::from_secs(3), barrier.wait()).await.expect("concurrent sections must reach the barrier together");
        }
        let item = self.inner.next().await?;
        if matches!(item, Ok(SearchMatch { line, count, .. }) if line > 0 || count > 0) {
            if self.summary {
                self.state.search_summary_emitted.fetch_add(1, Ordering::Relaxed);
            } else {
                self.state.search_text_emitted.fetch_add(1, Ordering::Relaxed);
            }
        }
        Some(item)
    }

    async fn close(&mut self) {
        self.inner.close().await;
    }
}

struct StampedSpySource {
    inner: Box<dyn EventSource<Result<WalkEntry, FsError>>>,
    state: Arc<SpyState>,
    on_close: Option<Box<dyn FnOnce() + Send>>,
}

#[async_trait]
impl EventSource<Result<WalkEntry, FsError>> for StampedSpySource {
    async fn next(&mut self) -> Option<Result<WalkEntry, FsError>> {
        let mut item = self.inner.next().await?;
        if let Ok(entry) = &mut item {
            if self.state.strip_walk_mtime {
                entry.modified = None;
            } else if entry.modified.is_some() {
                if self.state.newest_path.as_ref() == Some(&entry.path) {
                    entry.modified = Some(UNIX_EPOCH + Duration::from_secs(2_000_000_000));
                } else if self.state.newest_path.is_some() {
                    entry.modified = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000));
                }
            }
        }
        Some(item)
    }

    async fn close(&mut self) {
        self.inner.close().await;
        if let Some(hook) = self.on_close.take() {
            hook();
        }
    }
}

struct SpyFileService {
    inner: Arc<dyn FileService>,
    state: Arc<SpyState>,
}

#[async_trait]
impl FileService for SpyFileService {
    async fn stat(&self, lane: InteractiveIo, path: AbsPath) -> Result<FileStat, FsError> {
        self.state.stat_paths.lock().unwrap().push(path.clone());
        let mut stat = self.inner.stat(lane, path.clone()).await?;
        if self.state.newest_path.as_ref() == Some(&path) {
            stat.modified = Some(UNIX_EPOCH + Duration::from_secs(2_000_000_000));
        } else if self.state.newest_path.is_some() {
            stat.modified = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000));
        }
        Ok(stat)
    }

    async fn stat_for_locator(&self, lane: InteractiveIo, path: AbsPath) -> Result<LocatorStat, FsError> {
        self.state.stat_locator_paths.lock().unwrap().push(path.clone());
        if self.state.stat_delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(self.state.stat_delay_ms)).await;
        }
        let mut stat = self.inner.stat_for_locator(lane, path.clone()).await?;
        if self.state.newest_path.as_ref() == Some(&path) {
            stat.modified = Some(UNIX_EPOCH + Duration::from_secs(2_000_000_000));
        } else if self.state.newest_path.is_some() {
            stat.modified = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000));
        }
        Ok(stat)
    }

    async fn lstat_for_locator(&self, lane: InteractiveIo, path: AbsPath) -> Result<LocatorStat, FsError> {
        self.state.lstat_locator_paths.lock().unwrap().push(path.clone());
        if self.state.stat_delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(self.state.stat_delay_ms)).await;
        }
        let mut stat = self.inner.lstat_for_locator(lane, path.clone()).await?;
        if self.state.symlink_paths.contains(&path) {
            stat.kind = EntryKind::Symlink;
        } else if self.state.newest_path.as_ref() == Some(&path) {
            stat.modified = Some(UNIX_EPOCH + Duration::from_secs(2_000_000_000));
        } else if self.state.newest_path.is_some() {
            stat.modified = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000));
        }
        Ok(stat)
    }

    async fn read(&self, lane: InteractiveIo, path: AbsPath, range: ReadRange) -> Result<FileBytes, FsError> {
        self.inner.read(lane, path, range).await
    }

    async fn read_versioned(&self, lane: InteractiveIo, path: AbsPath, offset: u64, max_len: u64) -> Result<(FileStat, FileBytes), FsError> {
        self.state.read_versioned_calls.lock().unwrap().push((path.clone(), offset));
        self.inner.read_versioned(lane, path, offset, max_len).await
    }

    async fn open_read_versioned(&self, lane: InteractiveIo, path: AbsPath, allow_symlink: bool) -> Result<Option<Box<dyn VersionedReader>>, FsError> {
        self.state.open_read_versioned_calls.lock().unwrap().push(path.clone());
        self.inner.open_read_versioned(lane, path, allow_symlink).await
    }

    async fn list_dir(&self, lane: InteractiveIo, path: AbsPath) -> Result<Vec<DirEntry>, FsError> {
        if self.state.flood_list_dir {
            return Ok(vec![DirEntry { path: path.join("d0"), kind: EntryKind::Dir }, DirEntry { path: path.join("d1"), kind: EntryKind::Dir }]);
        }
        self.inner.list_dir(lane, path).await
    }

    async fn write(&self, lane: DurabilityIo, request: WriteRequest) -> Result<FileStat, FsError> {
        self.inner.write(lane, request).await
    }

    async fn write_batch(&self, lane: DurabilityIo, requests: Vec<WriteRequest>) -> Result<Vec<FileStat>, FsError> {
        self.inner.write_batch(lane, requests).await
    }

    async fn create_dir(&self, lane: DurabilityIo, path: AbsPath, recursive: bool) -> Result<(), FsError> {
        self.inner.create_dir(lane, path, recursive).await
    }

    async fn rename(&self, lane: DurabilityIo, from: AbsPath, to: AbsPath, overwrite: bool) -> Result<(), FsError> {
        self.inner.rename(lane, from, to, overwrite).await
    }

    async fn copy(&self, lane: DurabilityIo, from: AbsPath, to: AbsPath, overwrite: bool) -> Result<(), FsError> {
        self.inner.copy(lane, from, to, overwrite).await
    }

    async fn remove(&self, lane: DurabilityIo, path: AbsPath, recursive: bool) -> Result<(), FsError> {
        self.inner.remove(lane, path, recursive).await
    }

    fn walk(&self, lane: MaintenanceIo, request: WalkRequest) -> Box<dyn EventSource<Result<DirEntry, FsError>>> {
        self.state.walk_requests.lock().unwrap().push(request.clone());
        let inner = self.inner.walk(lane, request);
        match self.state.on_walk_close.lock().unwrap().take() {
            Some(on_close) => Box::new(CloseHookSource { inner, on_close: Some(on_close) }),
            None => inner,
        }
    }

    fn walk_stamped(&self, lane: MaintenanceIo, request: WalkRequest) -> Box<dyn EventSource<Result<WalkEntry, FsError>>> {
        self.state.walk_requests.lock().unwrap().push(request.clone());
        let inner = self.inner.walk_stamped(lane, request);
        let on_close = self.state.on_walk_close.lock().unwrap().take();
        Box::new(StampedSpySource { inner, state: self.state.clone(), on_close })
    }

    fn search_text(&self, lane: MaintenanceIo, request: SearchRequest) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
        if let Some(dropped) = &self.state.stuck_search {
            return Box::new(StuckSearch { dropped: dropped.clone() });
        }
        self.state.search_text_requests.lock().unwrap().push(request.clone());
        let barrier = (request.class == SearchClass::Interactive).then(|| self.state.search_barrier.clone()).flatten();
        Box::new(BarrierSource { inner: self.inner.search_text(lane, request), barrier, state: self.state.clone(), summary: false })
    }

    fn search_summary(&self, lane: MaintenanceIo, request: SearchRequest) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
        self.state.search_summary_requests.lock().unwrap().push(request.clone());
        let barrier = (request.class == SearchClass::Interactive).then(|| self.state.search_barrier.clone()).flatten();
        Box::new(BarrierSource { inner: self.inner.search_summary(lane, request), barrier, state: self.state.clone(), summary: true })
    }
}

#[tokio::test]
async fn find_exact_basename_ranks_by_relative_path_and_reports_omitted() {
    let (_dir, root) = small_dir();
    let seeds = vec![("core/index.ts".to_owned(), Vec::new()), ("core-utils/index.ts".to_owned(), Vec::new())];
    let ctx = context_seeded_local(&root, Arc::new(LocalFileService::new()), seeds);

    let out = FindTool::new().call(&ctx, json!({ "query": "index.ts", "limit": 1 })).await.unwrap();
    assert_eq!(out.meta.as_ref().unwrap()["complete"], json!(true));
    let (_, text) = text_of(Ok(out));
    assert_eq!(text, "core-utils/index.ts\n[top 1 of 2 matches; narrow query or raise limit]");
}

#[tokio::test]
async fn glob_starts_at_relative_fixed_prefix_and_handles_missing_and_negations() {
    let (_dir, root) = small_dir();
    let seeds =
        vec![("design/mockups/a.png".to_owned(), Vec::new()), ("design/mockups/sub/b.png".to_owned(), Vec::new()), ("other/big/c.png".to_owned(), Vec::new())];
    let state = Arc::new(SpyState::default());
    let service = Arc::new(SpyFileService { inner: Arc::new(LocalFileService::new()), state: state.clone() });
    let ctx = context_seeded_local(&root, service, seeds);

    let (failed, text) = text_of(GlobTool::new().call(&ctx, json!({ "pattern": "design/mockups/**/*", "limit": 0, "sort": "natural" })).await);
    assert!(!failed, "{text}");
    assert_eq!(text, "design/mockups/a.png\ndesign/mockups/sub/b.png");
    {
        let reqs = state.walk_requests.lock().unwrap();
        let bulk: Vec<_> = reqs.iter().filter(|r| r.server == Some(SearchClass::Bulk)).collect();
        assert_eq!(bulk.len(), 1);
        assert_eq!(bulk[0].root, root.join("design/mockups"));
    }

    state.walk_requests.lock().unwrap().clear();
    let (failed, text) = text_of(GlobTool::new().call(&ctx, json!({ "pattern": ["design/mockups/**/*", "!design/mockups/sub/**"], "sort": "natural" })).await);
    assert!(!failed, "{text}");
    assert_eq!(text, "design/mockups/a.png");
    {
        let reqs = state.walk_requests.lock().unwrap();
        let bulk: Vec<_> = reqs.iter().filter(|r| r.server == Some(SearchClass::Bulk)).collect();
        assert_eq!(bulk.len(), 1);
        assert_eq!(bulk[0].root, root.join("design/mockups"));
    }

    state.walk_requests.lock().unwrap().clear();
    let (failed, text) = text_of(GlobTool::new().call(&ctx, json!({ "pattern": "missing/dir/**/*.png" })).await);
    assert!(!failed, "{text}");
    assert!(text.starts_with("(no files found)"), "{text}");
    assert!(state.walk_requests.lock().unwrap().is_empty(), "missing relative prefix should not walk the workspace");
}

#[tokio::test]
async fn glob_relative_prefix_preserves_noise_gitignore_and_symlink_filters() {
    let (_dir, root) = small_dir();
    let seeds = vec![
        (".gitignore".to_owned(), b"dist/\n".to_vec()),
        ("node_modules/react/index.js".to_owned(), Vec::new()),
        (".git/HEAD".to_owned(), b"ref: refs/heads/main\n".to_vec()),
        ("dist/bundle.js".to_owned(), Vec::new()),
        ("link/sub/a.js".to_owned(), Vec::new()),
    ];
    let state = Arc::new(SpyState { symlink_paths: vec![root.join("link")], ..SpyState::default() });
    let service = Arc::new(SpyFileService { inner: Arc::new(LocalFileService::new()), state: state.clone() });
    let ctx = context_seeded_local(&root, service, seeds);
    let glob = GlobTool::new();

    for pattern in ["node_modules/react/**/*.js", ".git/**", "dist/**/*.js", "link/sub/**/*.js"] {
        let (failed, text) = text_of(glob.call(&ctx, json!({ "pattern": pattern })).await);
        assert!(!failed, "{pattern}: {text}");
        assert!(text.starts_with("(no files found)"), "{pattern} should be filtered out with include_noise:false: {text}");
    }

    for (pattern, expected) in [("node_modules/react/**/*.js", "node_modules/react/index.js"), (".git/**", ".git/HEAD"), ("dist/**/*.js", "dist/bundle.js")] {
        let (failed, text) = text_of(glob.call(&ctx, json!({ "pattern": pattern, "include_noise": true })).await);
        assert!(!failed, "{pattern}: {text}");
        assert_eq!(text, expected, "{pattern} with include_noise:true");
    }

    // Even with include_noise:true, an earlier symlink component in the prefix must not be followed.
    let (failed, text) = text_of(glob.call(&ctx, json!({ "pattern": "link/sub/**/*.js", "include_noise": true })).await);
    assert!(!failed, "{text}");
    assert!(text.starts_with("(no files found)"), "symlink prefix must not be followed: {text}");
}

#[tokio::test]
async fn glob_bounds_depth_for_patterns_without_globstar() {
    let (_dir, root) = small_dir();
    let seeds = vec![("cursor1.txt".to_owned(), Vec::new()), ("sub/cursor2.txt".to_owned(), Vec::new()), ("sub/deep/cursor3.txt".to_owned(), Vec::new())];
    let state = Arc::new(SpyState::default());
    let service = Arc::new(SpyFileService { inner: Arc::new(LocalFileService::new()), state: state.clone() });
    let ctx = context_seeded_local(&root, service, seeds);

    let abs_one_level = format!("{}/cursor*", root.as_path().to_string_lossy().replace('\\', "/"));
    let (failed, text) = text_of(GlobTool::new().call(&ctx, json!({ "pattern": abs_one_level, "sort": "natural" })).await);
    assert!(!failed, "{text}");
    assert_eq!(text, "cursor1.txt");
    {
        let reqs = state.walk_requests.lock().unwrap();
        let bulk: Vec<_> = reqs.iter().filter(|r| r.server == Some(SearchClass::Bulk)).collect();
        assert_eq!(bulk.len(), 1);
        assert_eq!(bulk[0].descent.max_depth, Some(1));
    }

    state.walk_requests.lock().unwrap().clear();
    let (failed, text) = text_of(GlobTool::new().call(&ctx, json!({ "pattern": "sub/*/*.txt", "sort": "natural" })).await);
    assert!(!failed, "{text}");
    assert_eq!(text, "sub/deep/cursor3.txt");
    {
        let reqs = state.walk_requests.lock().unwrap();
        let bulk: Vec<_> = reqs.iter().filter(|r| r.server == Some(SearchClass::Bulk)).collect();
        assert_eq!(bulk.len(), 1);
        assert_eq!(bulk[0].root, root.join("sub"));
        assert_eq!(bulk[0].descent.max_depth, Some(2));
    }

    state.walk_requests.lock().unwrap().clear();
    let (failed, text) = text_of(GlobTool::new().call(&ctx, json!({ "pattern": "sub/**/*.txt", "sort": "natural" })).await);
    assert!(!failed, "{text}");
    assert_eq!(text, "sub/cursor2.txt\nsub/deep/cursor3.txt");
    {
        let reqs = state.walk_requests.lock().unwrap();
        let bulk: Vec<_> = reqs.iter().filter(|r| r.server == Some(SearchClass::Bulk)).collect();
        assert_eq!(bulk.len(), 1);
        assert_eq!(bulk[0].descent.max_depth, None);
    }
}

/// On a paused clock: the search's budget runs on the runtime's clock, and no step of this scenario takes modelled
/// time, so how long 50 001 entries take on a busy machine is not part of what is asserted.
#[tokio::test(start_paused = true)]
async fn glob_bounded_mtime_and_natural_see_entries_past_accum_cap() {
    let root = AbsPath::new(std::env::temp_dir().join("mixdog-fs-past-accum-cap").join("ws")).unwrap();
    let mut seeds: Vec<(String, Vec<u8>)> = (0..50_000).map(|i| (format!("f/{i:05}.txt"), Vec::new())).collect();
    seeds.push(("zz/newest.txt".to_owned(), Vec::new()));
    let state = Arc::new(SpyState { newest_path: Some(root.join("zz/newest.txt")), ..SpyState::default() });
    let service = Arc::new(SpyFileService { inner: Arc::new(MockFileService::default()), state });
    let ctx = context_seeded(&root, service, seeds).await;

    let (failed, mtime_text) = text_of(GlobTool::new().call(&ctx, json!({ "pattern": "**/*.txt", "limit": 1 })).await);
    assert!(!failed, "{mtime_text}");
    assert_eq!(mtime_text, "zz/newest.txt\n[entries 1-1 of 50001; offset:1 for more]");

    let (failed, natural_text) = text_of(GlobTool::new().call(&ctx, json!({ "pattern": "**/*.txt", "sort": "natural", "offset": 50_000, "limit": 1 })).await);
    assert!(!failed, "{natural_text}");
    assert_eq!(natural_text, "zz/newest.txt");
}

/// A walked regular file is stamped from directory find data on Windows (zero stats) or through the stat that follows
/// no link when the walk carries no mtime, so what was admitted and what is read are the same object whatever replaces
/// the file after the walk.
#[tokio::test]
async fn glob_mtime_stamps_a_walked_regular_file_without_following_a_link() {
    let (_dir, root) = small_dir();
    let state = Arc::new(SpyState::default());
    let service = Arc::new(SpyFileService { inner: Arc::new(LocalFileService::new()), state: state.clone() });
    let ctx = context_seeded_local(&root, service, vec![("a.txt".to_owned(), b"a".to_vec()), ("sub/b.txt".to_owned(), b"b".to_vec())]);

    let (failed, text) = text_of(GlobTool::new().call(&ctx, json!({ "pattern": "**/*.txt" })).await);
    assert!(!failed, "{text}");
    let mut found: Vec<&str> = text.lines().collect();
    found.sort_unstable();
    assert_eq!(found, ["a.txt", "sub/b.txt"]);
    let (a, b) = (root.join("a.txt"), root.join("sub/b.txt"));
    let lstats = state.lstat_locator_paths.lock().unwrap();
    if cfg!(windows) {
        assert!(lstats.is_empty(), "Windows walker carries find-data mtime so regular files need no lstat: {lstats:?}");
    } else {
        assert!(lstats.contains(&a) && lstats.contains(&b), "{lstats:?}");
    }
    let stats = state.stat_locator_paths.lock().unwrap();
    assert!(!stats.contains(&a) && !stats.contains(&b), "a walked regular file reached the following stat: {stats:?}");

    // When the walker carries no mtime (Unix or fallback service), regular files use non-following lstat_for_locator.
    let state = Arc::new(SpyState { strip_walk_mtime: true, ..SpyState::default() });
    let service = Arc::new(SpyFileService { inner: Arc::new(LocalFileService::new()), state: state.clone() });
    let ctx = context_seeded(&root, service, Vec::new()).await;
    let (failed, text) = text_of(GlobTool::new().call(&ctx, json!({ "pattern": "**/*.txt" })).await);
    assert!(!failed, "{text}");
    let lstats = state.lstat_locator_paths.lock().unwrap();
    assert!(lstats.contains(&a) && lstats.contains(&b), "{lstats:?}");
    let stats = state.stat_locator_paths.lock().unwrap();
    assert!(!stats.contains(&a) && !stats.contains(&b), "fallback walked regular file reached following stat: {stats:?}");
}

// The swaps below need a link to a refused target: a symbolic link, which Windows grants only to a privileged account.
#[cfg(unix)]
fn symlink_dir_raw(target: &std::path::Path, link: &std::path::Path) {
    std::os::unix::fs::symlink(target, link).expect("symlink dir");
}

#[cfg(unix)]
#[tokio::test]
async fn glob_mtime_rechecks_a_walked_file_replaced_by_a_link_before_following_it() {
    let (_dir, root) = small_dir();
    let victim = root.join("victim.txt");
    let share_target = if cfg!(windows) { r"\\host\share\secret.txt" } else { "//host/share/secret.txt" };
    let victim_for_swap = victim.as_path().to_path_buf();
    let state = Arc::new(SpyState {
        on_walk_close: Mutex::new(Some(Box::new(move || {
            std::fs::remove_file(&victim_for_swap).unwrap();
            mixdog_testkit::symlink_file(share_target, &victim_for_swap);
        }))),
        ..SpyState::default()
    });
    let service = Arc::new(SpyFileService { inner: Arc::new(LocalFileService::new()), state: state.clone() });
    let ctx = context_seeded_local(&root, service, vec![("good.txt".to_owned(), b"ok".to_vec()), ("victim.txt".to_owned(), b"orig".to_vec())]);

    let (failed, text) = text_of(GlobTool::new().call(&ctx, json!({ "pattern": "*.txt" })).await);
    assert!(!failed, "{text}");
    assert_eq!(text, "good.txt");
    assert!(!state.stat_locator_paths.lock().unwrap().contains(&victim), "swapped link to refused share must never reach following stat_for_locator");
}

#[cfg(unix)]
#[tokio::test]
async fn glob_mtime_follows_a_walked_file_replaced_by_an_allowed_link_and_marks_cache_unsafe() {
    let (_dir, root) = small_dir();
    let outside = root.as_path().parent().unwrap().join("outside-target.txt");
    std::fs::write(&outside, b"newer").unwrap();
    let swapped = root.join("swapped.txt");
    let swapped_for_swap = swapped.as_path().to_path_buf();
    let outside_for_swap = outside.clone();
    let state = Arc::new(SpyState {
        newest_path: Some(swapped.clone()),
        on_walk_close: Mutex::new(Some(Box::new(move || {
            std::fs::remove_file(&swapped_for_swap).unwrap();
            mixdog_testkit::symlink_file(&outside_for_swap, &swapped_for_swap);
        }))),
        ..SpyState::default()
    });
    let service = Arc::new(SpyFileService { inner: Arc::new(LocalFileService::new()), state: state.clone() });
    let ctx = context_seeded_local(&root, service, vec![("old.txt".to_owned(), b"old".to_vec()), ("swapped.txt".to_owned(), b"orig".to_vec())]);

    let out = GlobTool::new().call(&ctx, json!({ "pattern": "*.txt", "limit": 1 })).await.unwrap();
    assert_eq!(out.meta.as_ref().unwrap()["cacheSafe"], json!(false));
    let (_, text) = text_of(Ok(out));
    assert_eq!(text, "swapped.txt\n[entries 1-1 of 2; offset:1 for more]");
    assert!(state.stat_locator_paths.lock().unwrap().contains(&swapped), "allowed swapped link must resolve target mtime via stat_for_locator");
}

#[cfg(unix)]
#[tokio::test]
async fn glob_mtime_rejects_entries_under_a_parent_directory_replaced_by_a_refused_link() {
    let (_dir, root) = small_dir();
    let sub = root.join("sub");
    let a = root.join("sub/a.txt");
    let b = root.join("sub/b.txt");
    let share_target = if cfg!(windows) { r"\\host\share" } else { "//host/share" };
    let sub_for_swap = sub.as_path().to_path_buf();
    let state = Arc::new(SpyState {
        on_walk_close: Mutex::new(Some(Box::new(move || {
            std::fs::remove_dir_all(&sub_for_swap).unwrap();
            symlink_dir_raw(std::path::Path::new(share_target), &sub_for_swap);
        }))),
        ..SpyState::default()
    });
    let service = Arc::new(SpyFileService { inner: Arc::new(LocalFileService::new()), state: state.clone() });
    let ctx = context_seeded_local(
        &root,
        service,
        vec![("good/keep.txt".to_owned(), b"ok".to_vec()), ("sub/a.txt".to_owned(), b"a".to_vec()), ("sub/b.txt".to_owned(), b"b".to_vec())],
    );

    let (failed, text) = text_of(GlobTool::new().call(&ctx, json!({ "pattern": "**/*.txt" })).await);
    assert!(!failed, "{text}");
    assert_eq!(text, "good/keep.txt");
    let lstats = state.lstat_locator_paths.lock().unwrap();
    let stats = state.stat_locator_paths.lock().unwrap();
    assert!(!lstats.contains(&a) && !lstats.contains(&b), "children of refused swapped parent must never be lstat'ed");
    assert!(!stats.contains(&a) && !stats.contains(&b), "children of refused swapped parent must never be stat'ed");
}

#[tokio::test]
async fn grep_missing_path_does_not_launch_whole_tree_glob() {
    let (_dir, root) = small_dir();
    let state = Arc::new(SpyState { flood_list_dir: true, ..SpyState::default() });
    let service = Arc::new(SpyFileService { inner: Arc::new(LocalFileService::new()), state: state.clone() });
    let ctx = context_seeded_local(&root, service, vec![("real/target.rs".to_owned(), b"needle\n".to_vec())]);

    let (failed, text) = text_of(GrepTool::new().call(&ctx, json!({ "pattern": "needle", "path": "missing/target.rs" })).await);
    assert!(!failed, "{text}");
    assert!(text.contains("Error: path does not exist:"), "{text}");
    assert!(text.contains("Locate with find on the basename before retrying."), "{text}");
    assert!(!text.contains("same-named indexed file"), "{text}");
    assert!(state.walk_requests.lock().unwrap().is_empty(), "missing-path grep must not launch a glob walk");
}

#[tokio::test]
async fn grep_runs_multi_pattern_and_multi_path_sections_concurrently() {
    let (_dir, root) = small_dir();
    let seeds = vec![
        ("a/x.txt".to_owned(), b"alpha\nbeta\ngamma\n".to_vec()),
        ("b/x.txt".to_owned(), b"alpha\n".to_vec()),
        ("c/x.txt".to_owned(), b"alpha\n".to_vec()),
    ];

    // Multi-pattern content grep with multiline:true (falls back from combined_patterns to per-pattern scans).
    let state = Arc::new(SpyState { search_barrier: Some(Arc::new(Barrier::new(3))), ..SpyState::default() });
    let service = Arc::new(SpyFileService { inner: Arc::new(LocalFileService::new()), state });
    let ctx = context_seeded_local(&root, service, seeds.clone());
    let (failed, text) = text_of(GrepTool::new().call(&ctx, json!({ "pattern": ["alpha", "beta", "gamma"], "path": "a", "multiline": true })).await);
    assert!(!failed, "{text}");
    assert!(text.contains("# grep pattern:\"alpha\"") && text.contains("# grep pattern:\"beta\"") && text.contains("# grep pattern:\"gamma\""), "{text}");

    // Multi-path combined_collect (content mode, single pattern).
    let state = Arc::new(SpyState { search_barrier: Some(Arc::new(Barrier::new(3))), ..SpyState::default() });
    let service = Arc::new(SpyFileService { inner: Arc::new(LocalFileService::new()), state });
    let ctx = context_seeded_local(&root, service, seeds.clone());
    let (failed, text) = text_of(GrepTool::new().call(&ctx, json!({ "pattern": "alpha", "path": ["a", "b", "c"], "context": 0 })).await);
    assert!(!failed, "{text}");
    assert!(text.contains("# grep a") && text.contains("# grep b") && text.contains("# grep c"), "{text}");

    // Multi-path fallback (count mode declines combined_collect and fans out in GrepTool::answer).
    let state = Arc::new(SpyState { search_barrier: Some(Arc::new(Barrier::new(3))), ..SpyState::default() });
    let service = Arc::new(SpyFileService { inner: Arc::new(LocalFileService::new()), state });
    let ctx = context_seeded_local(&root, service, seeds);
    let (failed, text) = text_of(GrepTool::new().call(&ctx, json!({ "pattern": "alpha", "path": ["a", "b", "c"], "mode": "count" })).await);
    assert!(!failed, "{text}");
    assert!(text.contains("# grep a") && text.contains("# grep b") && text.contains("# grep c"), "{text}");
}

#[tokio::test]
async fn audit_f1_multi_pattern_skips_redundant_prefilter_and_bounds_fallback_prefilter() {
    let (_dir, root) = small_dir();
    let seeds: Vec<(String, Vec<u8>)> = (0..250).map(|i| (format!("d{:02}/f{i:03}.txt", i % 10), b"alpha\nbeta\n".to_vec())).collect();
    let state = Arc::new(SpyState::default());
    let service = Arc::new(SpyFileService { inner: Arc::new(LocalFileService::new()), state: state.clone() });
    let ctx = context_seeded_local(&root, service, seeds);

    // 500 hits exceed combined_patterns cap (400): matches are already known to exist, so no Files prefilter scan runs.
    let (failed, text) = text_of(GrepTool::new().call(&ctx, json!({ "pattern": ["alpha", "beta"], "limit": 5, "context": 0 })).await);
    assert!(!failed, "{text}");
    assert!(text.contains("# grep pattern:\"alpha\"") && text.contains("# grep pattern:\"beta\""), "{text}");
    assert!(
        state.search_summary_requests.lock().unwrap().is_empty(),
        "combined_patterns already observed matches; must not run Files prefilter via search_summary: {:?}",
        state.search_summary_requests.lock().unwrap()
    );
    assert!(
        !state.search_text_requests.lock().unwrap().iter().any(|r| r.first_per_file),
        "combined_patterns already observed matches; must not run Files prefilter via search_text"
    );

    // multiline:true declines combined_patterns before scanning: prefilter runs, but must stop at 1 match (limit: Some(1)).
    state.search_text_requests.lock().unwrap().clear();
    state.search_summary_requests.lock().unwrap().clear();
    state.search_text_emitted.store(0, Ordering::Relaxed);
    state.search_summary_emitted.store(0, Ordering::Relaxed);
    let (failed, text) = text_of(GrepTool::new().call(&ctx, json!({ "pattern": ["alpha", "beta"], "multiline": true, "limit": 5, "context": 0 })).await);
    assert!(!failed, "{text}");
    assert!(text.contains("# grep pattern:\"alpha\"") && text.contains("# grep pattern:\"beta\""), "{text}");
    let prefilter_reqs: Vec<SearchRequest> = state
        .search_text_requests
        .lock()
        .unwrap()
        .iter()
        .chain(state.search_summary_requests.lock().unwrap().iter())
        .filter(|r| r.first_per_file)
        .cloned()
        .collect();
    assert_eq!(prefilter_reqs.len(), 1, "expected one prefilter request: {prefilter_reqs:?}");
    assert_eq!(prefilter_reqs[0].limit, Some(1), "prefilter must send limit: Some(1)");
    assert_eq!(state.search_summary_emitted.load(Ordering::Relaxed), 0, "bounded prefilter must not stream unlimited summary hits");
}

#[tokio::test]
async fn audit_f2_read_glob_survey_uses_non_following_lstat_and_survives_tight_budget() {
    let (_dir, root) = small_dir();
    let seeds: Vec<(String, Vec<u8>)> = (0..120).map(|i| (format!("d{:02}/f{i:03}.txt", i % 6), format!("row {i}\n").into_bytes())).collect();
    let newest = root.join("d05/f119.txt");
    let state = Arc::new(SpyState { newest_path: Some(newest.clone()), ..SpyState::default() });
    let service = Arc::new(SpyFileService { inner: Arc::new(LocalFileService::new()), state: state.clone() });
    let ctx = context_seeded_local(&root, service, seeds.clone());

    let (failed, text) = text_of(ReadTool::new(None, None).call(&ctx, json!({ "file_path": "**/*.txt" })).await);
    assert!(!failed, "{text}");
    assert!(text.contains("row 119"), "{text}");
    assert!(text.contains("glob expansion capped at 10 files"), "{text}");
    let txt_stats: Vec<_> = state
        .stat_paths
        .lock()
        .unwrap()
        .iter()
        .filter(|p| p.as_path().extension().is_some_and(|e| e == "txt") && !p.as_path().to_string_lossy().contains('*'))
        .cloned()
        .collect();
    assert!(txt_stats.len() <= 10, "read glob survey must not run following stat per match (expected <=10 for delivered reads, got {})", txt_stats.len());
    let txt_lstats: Vec<_> =
        state.lstat_locator_paths.lock().unwrap().iter().filter(|p| p.as_path().extension().is_some_and(|e| e == "txt")).cloned().collect();
    if cfg!(windows) {
        assert!(txt_lstats.is_empty(), "Windows walker carries find-data mtime so regular files need no per-file lstat (got {})", txt_lstats.len());
    } else {
        assert_eq!(txt_lstats.len(), 120, "expected non-following lstat_for_locator for each matched regular file");
    }
    assert!(state.stat_locator_paths.lock().unwrap().is_empty(), "regular files must not hit following stat_for_locator");

    // Unstamped walk fallback: regular files use non-following lstat_for_locator, still zero following stats for matches.
    let state = Arc::new(SpyState { newest_path: Some(newest.clone()), strip_walk_mtime: true, ..SpyState::default() });
    let service = Arc::new(SpyFileService { inner: Arc::new(LocalFileService::new()), state: state.clone() });
    let ctx = context_seeded(&root, service, Vec::new()).await;
    let (failed, text) = text_of(ReadTool::new(None, None).call(&ctx, json!({ "file_path": "**/*.txt" })).await);
    assert!(!failed, "{text}");
    assert!(text.contains("row 119"), "{text}");
    let txt_lstats: Vec<_> =
        state.lstat_locator_paths.lock().unwrap().iter().filter(|p| p.as_path().extension().is_some_and(|e| e == "txt")).cloned().collect();
    assert_eq!(txt_lstats.len(), 120, "expected non-following lstat_for_locator for each matched regular file");
    assert!(state.stat_locator_paths.lock().unwrap().is_empty(), "regular files must not hit following stat_for_locator");
}

#[tokio::test]
async fn audit_f3_grep_files_mode_uses_non_following_lstat_without_following_stat() {
    let (_dir, root) = small_dir();
    let seeds: Vec<(String, Vec<u8>)> = (0..300).map(|i| (format!("d{:02}/f{i:03}.txt", i % 15), b"needle\n".to_vec())).collect();
    let newest = root.join("d14/f299.txt");
    let state = Arc::new(SpyState { newest_path: Some(newest.clone()), ..SpyState::default() });
    let service = Arc::new(SpyFileService { inner: Arc::new(LocalFileService::new()), state: state.clone() });
    let ctx = context_seeded_local(&root, service, seeds);

    let (failed, text) = text_of(GrepTool::new().call(&ctx, json!({ "pattern": "needle", "mode": "files", "limit": 250 })).await);
    assert!(!failed, "{text}");
    assert!(text.starts_with("./d14/f299.txt\n") || text.starts_with("d14/f299.txt\n"), "newest file must rank first: {}", &text[..text.len().min(120)]);
    assert!(text.contains("[250 of 300 shown; offset:250 for the rest]"), "{text}");
    let txt_stats: Vec<_> = state.stat_paths.lock().unwrap().iter().filter(|p| p.as_path().extension().is_some_and(|e| e == "txt")).cloned().collect();
    assert!(txt_stats.is_empty(), "grep files mode must not run following stat per file, got {}", txt_stats.len());
    let txt_lstats: Vec<_> =
        state.lstat_locator_paths.lock().unwrap().iter().filter(|p| p.as_path().extension().is_some_and(|e| e == "txt")).cloned().collect();
    assert_eq!(txt_lstats.len(), 300, "expected non-following lstat_for_locator for each matching file");
    assert!(state.stat_locator_paths.lock().unwrap().is_empty(), "regular files must not hit following stat_for_locator");
}

#[tokio::test]
async fn audit_f4_grep_context_binds_multi_chunk_reads_to_one_handle() {
    let (_dir, root) = small_dir();
    let mut body = String::with_capacity(1_200_000);
    for i in 0..16_000 {
        body.push_str(&format!("filler line {i:05} padding_to_exceed_one_megabyte_easily_0123456789\n"));
    }
    body.push_str("context_before_line\nneedle_at_very_end\ncontext_after_line\n");
    let state = Arc::new(SpyState::default());
    let service = Arc::new(SpyFileService { inner: Arc::new(LocalFileService::new()), state: state.clone() });
    let ctx = context_seeded_local(&root, service, vec![("big.txt".to_owned(), body.into_bytes())]);

    let (failed, text) = text_of(GrepTool::new().call(&ctx, json!({ "pattern": "needle_at_very_end", "path": "big.txt" })).await);
    assert!(!failed, "{text}");
    assert!(text.contains("context_before_line") && text.contains("needle_at_very_end") && text.contains("context_after_line"), "{text}");
    let reads = state.read_versioned_calls.lock().unwrap();
    let opens = state.open_read_versioned_calls.lock().unwrap();
    assert_eq!(opens.len(), 1, "multi-chunk context must open one admitted handle (got {} opens)", opens.len());
    assert!(
        reads.is_empty(),
        "multi-chunk context must read from the single open handle rather than calling read_versioned per 64 KiB chunk (got {} calls)",
        reads.len()
    );
}

#[tokio::test]
async fn audit_f5_find_skips_dropped_display_allocations_and_keeps_filters() {
    let (_dir, root) = small_dir();
    let prefix = "seg000000000000000000/seg010000000000000000/seg020000000000000000/seg030000000000000000/seg040000000000000000/seg050000000000000000";
    let mut seeds = Vec::with_capacity(1_012);
    for i in 0..10 {
        seeds.push((format!("{prefix}/a{i}_needle.txt"), Vec::new()));
    }
    for i in 0..1_000 {
        seeds.push((format!("{prefix}/z{i:04}_n_e_e_d_l_e.txt"), Vec::new()));
    }
    seeds.push((format!("{prefix}/.hidden/needle.txt"), Vec::new()));
    seeds.push((format!("{prefix}/node_modules/pkg/needle.txt"), Vec::new()));
    let ctx = context_seeded_local(&root, Arc::new(LocalFileService::new()), seeds);

    // Warm up one-time lazy initializers before measuring allocations.
    let _ = FindTool::new().call(&ctx, json!({ "query": "a0_needle", "path": prefix, "limit": 5, "hidden": false })).await;

    let before_one = super::grep_context::thread_alloc_count();
    let (failed_one, _) = text_of(FindTool::new().call(&ctx, json!({ "query": "a0_needle", "path": prefix, "limit": 5, "hidden": false })).await);
    let allocs_one = super::grep_context::thread_alloc_count() - before_one;
    assert!(!failed_one);

    let before_many = super::grep_context::thread_alloc_count();
    let (failed, text) = text_of(FindTool::new().call(&ctx, json!({ "query": "needle", "path": prefix, "limit": 5, "hidden": false })).await);
    let allocs_many = super::grep_context::thread_alloc_count() - before_many;
    let extra_allocs = allocs_many.saturating_sub(allocs_one);
    eprintln!("audit_f5 find allocs_one={allocs_one} allocs_many={allocs_many} extra_allocs_for_1005_dropped={extra_allocs}");
    assert!(!failed, "{text}");
    assert!(!text.contains(".hidden") && !text.contains("node_modules"), "{text}");
    assert!(text.contains("[top 5 of 1010 matches;"), "{text}");
    assert!(
        extra_allocs <= 50,
        "1005 dropped matches must not allocate a display string per match (allocs_one={allocs_one}, allocs_many={allocs_many}, extra_allocs={extra_allocs})"
    );
}

#[cfg(windows)]
fn seed_refused_entry(dir: &std::path::Path, stem: &str) -> AbsPath {
    // A trailing dot followed by a zero-width space is valid on NTFS while `has_unsafe_win32_component` refuses it.
    let path = dir.join(format!("{stem}.\u{200b}"));
    std::fs::write(&path, b"secret\n").unwrap();
    AbsPath::new(path).unwrap()
}

#[cfg(unix)]
fn seed_refused_entry(dir: &std::path::Path, stem: &str) -> AbsPath {
    let path = dir.join(format!("{stem}.txt"));
    std::os::unix::fs::symlink("/dev/zero", &path).unwrap();
    AbsPath::new(path).unwrap()
}

#[tokio::test]
async fn reg1_read_glob_survey_lists_and_counts_refused_matches_without_following_stat() {
    let (_dir, root) = small_dir();
    let mixed = root.join("mixed");
    let only_refused = root.join("only_refused");
    let cap_dir = root.join("cap_dir");
    for d in [&mixed, &only_refused, &cap_dir] {
        std::fs::create_dir_all(d.as_path()).unwrap();
    }
    std::fs::write(mixed.join("good.txt").as_path(), b"good content\n").unwrap();
    let mixed_refused = seed_refused_entry(mixed.as_path(), "bad");
    let _only_a = seed_refused_entry(only_refused.as_path(), "refused_a");
    let _only_b = seed_refused_entry(only_refused.as_path(), "refused_b");
    for i in 0..10 {
        std::fs::write(cap_dir.join(format!("ok_{i:02}.txt")).as_path(), format!("ok {i}\n")).unwrap();
    }
    let _cap_refused = seed_refused_entry(cap_dir.as_path(), "z_refused");

    let state = Arc::new(SpyState::default());
    let service = Arc::new(SpyFileService { inner: Arc::new(LocalFileService::new()), state: state.clone() });
    let ctx = context_seeded(&root, service, Vec::new()).await;

    // 1. Mixed folder shows both the good file and the refused entry's refusal, with zero following stats on the refused entry.
    let (failed, text) = text_of(ReadTool::new(None, None).call(&ctx, json!({ "file_path": "mixed/*" })).await);
    assert!(!failed, "{text}");
    assert!(text.contains("good content"), "{text}");
    assert!(text.contains("cannot read"), "mixed survey must include refused entry's refusal: {text}");
    assert!(!state.stat_paths.lock().unwrap().contains(&mixed_refused), "refused entry must not be statted");
    assert!(!state.stat_locator_paths.lock().unwrap().contains(&mixed_refused), "refused entry must not hit stat_for_locator");

    // 2. All-refused folder must not fall back to the single-read literal-glob missing-file answer.
    let (_, text) = text_of(ReadTool::new(None, None).call(&ctx, json!({ "file_path": "only_refused/*" })).await);
    assert!(text.contains("cannot read"), "all-refused survey must show refusal instead of literal-glob fallback: {text}");

    // 3. Refused entries count toward `capped` (10 ok + 1 refused = 11 > GLOB_SURVEY_FILES).
    let (failed, text) = text_of(ReadTool::new(None, None).call(&ctx, json!({ "file_path": "cap_dir/*" })).await);
    assert!(!failed, "{text}");
    assert!(text.contains("glob expansion capped at 10 files"), "refused match must count toward capped total: {text}");
}

#[tokio::test]
async fn reg3_glob_and_read_survey_exclude_noise_entry_names_such_as_git_file_and_node_modules_link() {
    let (_dir, root) = small_dir();
    let nm_target = _dir.path().join("external_nm");
    std::fs::create_dir_all(&nm_target).unwrap();
    std::fs::write(nm_target.join("dep.js"), b"export default 1;\n").unwrap();

    let seeds = vec![("src/app.txt".to_owned(), b"app_body\n".to_vec()), ("worktree/.git".to_owned(), b"gitdir: ../real.git\n".to_vec())];
    let ctx = context_seeded_local(&root, Arc::new(LocalFileService::new()), seeds);
    let nm_link = root.join("node_modules");
    #[cfg(windows)]
    let linked =
        std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(nm_link.as_path()).arg(&nm_target).output().is_ok_and(|o| o.status.success());
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&nm_target, nm_link.as_path()).is_ok();
    assert!(linked, "creating node_modules link/junction must succeed");

    let (failed, text) = text_of(GlobTool::new().call(&ctx, json!({ "pattern": "**/*" })).await);
    assert!(!failed, "{text}");
    assert!(text.contains("src/app.txt"), "{text}");
    assert!(!text.contains(".git"), "glob with include_noise:false must exclude .git file: {text}");
    assert!(!text.contains("node_modules"), "glob with include_noise:false must exclude node_modules link/junction: {text}");

    let (failed, text) = text_of(ReadTool::new(None, None).call(&ctx, json!({ "file_path": "**/*" })).await);
    assert!(!failed, "{text}");
    assert!(text.contains("app_body"), "{text}");
    assert!(!text.contains("gitdir:"), "read glob survey must exclude .git file: {text}");
    assert!(!text.contains("node_modules"), "read glob survey must exclude node_modules link/junction: {text}");

    let (failed, text) = text_of(GlobTool::new().call(&ctx, json!({ "pattern": "**/*", "include_noise": true })).await);
    assert!(!failed, "{text}");
    assert!(text.contains("node_modules"), "the pattern reaches the link once noise is asked for: {text}");
}

#[tokio::test]
async fn reg4_find_hidden_false_excludes_gitignore_whitelisted_dot_entries_over_localfs() {
    let (_dir, root) = small_dir();
    std::fs::create_dir_all(root.join(".git").as_path()).unwrap();
    let seeds = vec![
        (".gitignore".to_owned(), b".env*\n!.env.example\n".to_vec()),
        (".env".to_owned(), b"SECRET=1\n".to_vec()),
        (".env.example".to_owned(), b"SECRET=\n".to_vec()),
        ("env_visible.txt".to_owned(), b"ok\n".to_vec()),
    ];
    let ctx = context_seeded_local(&root, Arc::new(LocalFileService::new()), seeds);

    let (failed, text) = text_of(FindTool::new().call(&ctx, json!({ "query": "env", "hidden": false })).await);
    assert!(!failed, "{text}");
    assert!(text.contains("env_visible.txt"), "{text}");
    assert!(!text.contains(".env.example"), "find with hidden:false must exclude gitignore-whitelisted dot files: {text}");
    assert!(!text.contains(".env\n"), "{text}");

    let (failed, text) = text_of(FindTool::new().call(&ctx, json!({ "query": "env", "hidden": true })).await);
    assert!(!failed, "{text}");
    assert!(text.contains(".env.example"), "find with hidden:true must still include whitelisted dot files: {text}");
}

#[tokio::test]
async fn audit_synthetic_large_tree_metrics() {
    let (_dir, root) = small_dir();
    let mut seeds: Vec<(String, Vec<u8>)> =
        (0..1_000).map(|i| (format!("pkg{:02}/mod{:02}/file_{i:04}.txt", i / 100, (i / 10) % 10), b"alpha\nbeta\n".to_vec())).collect();
    let mut big = String::with_capacity(1_600_000);
    for i in 0..22_000 {
        big.push_str(&format!("filler line {i:05} padding_for_large_context_file_benchmark_0123456789\n"));
    }
    big.push_str("ctx_before\nneedle_bench_target\nctx_after\n");
    seeds.push(("big_context.txt".to_owned(), big.into_bytes()));

    let state = Arc::new(SpyState { newest_path: Some(root.join("pkg09/mod09/file_0999.txt")), ..SpyState::default() });
    let service = Arc::new(SpyFileService { inner: Arc::new(LocalFileService::new()), state: state.clone() });
    let ctx = context_seeded_local(&root, service, seeds);

    let reset = |state: &SpyState| {
        state.stat_paths.lock().unwrap().clear();
        state.stat_locator_paths.lock().unwrap().clear();
        state.lstat_locator_paths.lock().unwrap().clear();
        state.read_versioned_calls.lock().unwrap().clear();
        state.open_read_versioned_calls.lock().unwrap().clear();
        state.search_text_requests.lock().unwrap().clear();
        state.search_summary_requests.lock().unwrap().clear();
        state.search_text_emitted.store(0, Ordering::Relaxed);
        state.search_summary_emitted.store(0, Ordering::Relaxed);
    };

    // 1a. Multi-pattern grep (combined hits cap)
    reset(&state);
    let t0 = std::time::Instant::now();
    let (failed, _) = text_of(GrepTool::new().call(&ctx, json!({ "pattern": ["alpha", "beta"], "limit": 5, "context": 0 })).await);
    assert!(!failed);
    let f1a_summary_reqs = state.search_summary_requests.lock().unwrap().len();
    let f1a_summary_emitted = state.search_summary_emitted.load(Ordering::Relaxed);
    let f1a_text_reqs = state.search_text_requests.lock().unwrap().len();
    let f1a_text_emitted = state.search_text_emitted.load(Ordering::Relaxed);
    eprintln!(
        "METRIC f1_combined_cap: wall={:?} summary_reqs={f1a_summary_reqs} summary_emitted={f1a_summary_emitted} text_reqs={f1a_text_reqs} text_emitted={f1a_text_emitted}",
        t0.elapsed(),
    );
    assert_eq!(f1a_summary_reqs, 0);
    assert_eq!(f1a_summary_emitted, 0);
    assert_eq!(f1a_text_reqs, 3);

    // 1b. Multi-pattern grep (multiline prefilter)
    reset(&state);
    let t0 = std::time::Instant::now();
    let (failed, _) = text_of(GrepTool::new().call(&ctx, json!({ "pattern": ["alpha", "beta"], "multiline": true, "limit": 5, "context": 0 })).await);
    assert!(!failed);
    let f1b_summary_reqs = state.search_summary_requests.lock().unwrap().len();
    let f1b_summary_emitted = state.search_summary_emitted.load(Ordering::Relaxed);
    let f1b_text_reqs = state.search_text_requests.lock().unwrap().len();
    let f1b_text_emitted = state.search_text_emitted.load(Ordering::Relaxed);
    eprintln!(
        "METRIC f1_multiline_prefilter: wall={:?} summary_reqs={f1b_summary_reqs} summary_emitted={f1b_summary_emitted} text_reqs={f1b_text_reqs} text_emitted={f1b_text_emitted}",
        t0.elapsed(),
    );
    assert_eq!(f1b_summary_reqs, 0);
    assert_eq!(f1b_summary_emitted, 0);
    assert_eq!(f1b_text_reqs, 3);
    assert!(f1b_text_emitted <= 20, "bounded prefilter + limit-5 fanout should emit <=20 hits, got {f1b_text_emitted}");

    // 2. Read glob survey
    reset(&state);
    let t0 = std::time::Instant::now();
    let (failed, _) = text_of(ReadTool::new(None, None).call(&ctx, json!({ "file_path": "pkg*/**/*.txt" })).await);
    assert!(!failed);
    let f2_stat = state.stat_paths.lock().unwrap().len();
    let f2_stat_locator = state.stat_locator_paths.lock().unwrap().len();
    let f2_lstat_locator = state.lstat_locator_paths.lock().unwrap().len();
    eprintln!("METRIC f2_read_glob_survey: wall={:?} stat={f2_stat} stat_locator={f2_stat_locator} lstat_locator={f2_lstat_locator}", t0.elapsed(),);
    assert!(f2_stat <= 11, "read glob survey must stat only the glob probe + <=10 delivered files, got {f2_stat}");
    assert_eq!(f2_stat_locator, 0);
    if cfg!(windows) {
        assert_eq!(f2_lstat_locator, 0);
    } else {
        assert_eq!(f2_lstat_locator, 1_000);
    }

    // 3. Grep files mode
    reset(&state);
    let t0 = std::time::Instant::now();
    let (failed, _) = text_of(GrepTool::new().call(&ctx, json!({ "pattern": "alpha", "mode": "files", "limit": 250 })).await);
    assert!(!failed);
    let f3_stat = state.stat_paths.lock().unwrap().len();
    let f3_stat_locator = state.stat_locator_paths.lock().unwrap().len();
    let f3_lstat_locator = state.lstat_locator_paths.lock().unwrap().len();
    eprintln!("METRIC f3_grep_files: wall={:?} stat={f3_stat} stat_locator={f3_stat_locator} lstat_locator={f3_lstat_locator}", t0.elapsed(),);
    assert!(f3_stat <= 1, "grep files mode must not call following stat per match, got {f3_stat}");
    assert_eq!(f3_stat_locator, 0);
    assert_eq!(f3_lstat_locator, 1_000);

    // 4. Grep context on 1.6 MiB file
    reset(&state);
    let t0 = std::time::Instant::now();
    let (failed, _) = text_of(GrepTool::new().call(&ctx, json!({ "pattern": "needle_bench_target", "path": "big_context.txt" })).await);
    assert!(!failed);
    let f4_opens = state.open_read_versioned_calls.lock().unwrap().len();
    let f4_reads = state.read_versioned_calls.lock().unwrap().len();
    eprintln!("METRIC f4_grep_context: wall={:?} open_read_versioned_calls={f4_opens} read_versioned_calls={f4_reads}", t0.elapsed(),);
    assert_eq!(f4_opens, 1);
    assert_eq!(f4_reads, 0);

    // 5. Fuzzy find on 1000 files
    reset(&state);
    let _ = FindTool::new().call(&ctx, json!({ "query": "file_0000", "limit": 10 })).await;
    let allocs_before_one = super::grep_context::thread_alloc_count();
    let (failed_one, _) = text_of(FindTool::new().call(&ctx, json!({ "query": "file_0000", "limit": 10 })).await);
    let allocs_one = super::grep_context::thread_alloc_count() - allocs_before_one;
    assert!(!failed_one);
    let allocs_before_many = super::grep_context::thread_alloc_count();
    let t0 = std::time::Instant::now();
    let (failed, _) = text_of(FindTool::new().call(&ctx, json!({ "query": "file", "limit": 10 })).await);
    let allocs_many = super::grep_context::thread_alloc_count() - allocs_before_many;
    assert!(!failed);
    let extra_allocs = allocs_many.saturating_sub(allocs_one);
    eprintln!("METRIC f5_fuzzy_find: wall={:?} allocs_one={allocs_one} allocs_many={allocs_many} extra_allocs={extra_allocs}", t0.elapsed());
    assert!(extra_allocs <= 60, "990 dropped fuzzy matches must not allocate per dropped match (extra_allocs={extra_allocs})");
}

/// A search past its hard deadline is answered at that deadline, not after its close: the close of a producer stuck in a
/// read lasts up to the search's cancel grace, more than the margin the hard deadline leaves before the call's own, and
/// waiting for it turned the search's timeout into the call's "no result returned". The search is let go of by its drop.
#[tokio::test]
async fn grep_answers_its_hard_deadline_without_waiting_for_a_stuck_close() {
    let (_dir, root) = small_dir();
    let dropped = Arc::new(AtomicBool::new(false));
    let state = Arc::new(SpyState { stuck_search: Some(dropped.clone()), ..SpyState::default() });
    let service = Arc::new(SpyFileService { inner: Arc::new(LocalFileService::new()), state });
    let mut ctx = context_seeded_local(&root, service, vec![("validator.js".to_owned(), b"SUPPLY_RULE\n".to_vec())]);
    ctx.deadline = Some(std::time::Instant::now() + Duration::from_secs(60));
    // The hard deadline passes at once; the call's own is a minute away.
    let grep = GrepTool::with_timer(Arc::new(|_| Box::pin(std::future::ready(()))));

    let call = grep.call(&ctx, json!({ "pattern": "SUPPLY_RULE|REWARD_ROLL", "path": "validator.js", "context": 5 }));
    let outcome = tokio::time::timeout(Duration::from_secs(10), call).await.expect("the grep waited on the stuck search's close");
    let (failed, text) = text_of(outcome);
    assert!(failed, "{text}");
    assert_eq!(text, "Error: native content search exceeded its 17500ms total deadline.");
    assert!(dropped.load(Ordering::SeqCst), "the timed-out search must be let go of");
}
