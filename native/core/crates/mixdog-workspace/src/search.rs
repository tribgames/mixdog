//! Sessioned fuzzy file search. The tree is walked once per root and kept while a session is open; the watcher marks it
//! stale. A new `update` supersedes the running one, which stops without publishing.

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use mixdog_core_api::feed::ScopedFeeds;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::error::WsError;
use crate::error::WsResult;
use crate::feedpub::Publisher;
use crate::lanes::Lanes;
use crate::lanes::run;
use crate::pathguard::comparable;
use crate::rank::FileMatch;
use crate::rank::compare;
use crate::rank::match_file;
use crate::rank::normalize_query;
use crate::walk::INDEX_MAX_ENTRIES;
use crate::walk::Pending;
use crate::walk::index_paths;
use crate::walk::matches_beyond;
use crate::watcher::FolderWatcher;

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 500;
/// Time the walk past the scan cap may take.
const BEYOND_BUDGET: std::time::Duration = std::time::Duration::from_millis(400);

#[derive(Clone, Debug)]
pub struct SessionConfig {
    pub roots: Vec<PathBuf>,
    pub limit: Option<usize>,
    pub include_ignored: bool,
    pub include_directories: bool,
    pub consumer: Option<String>,
    /// Entries the index scan visits before leaving folders to the per-query walk.
    pub scan_cap: Option<usize>,
    /// Time the walk past the scan cap may take (Node's `beyondBudgetMs`, default 400 ms).
    pub beyond_budget: Option<std::time::Duration>,
}

struct Index {
    files: Vec<String>,
    /// Folders the scan cap left unvisited (empty when the whole tree was walked).
    pending: Vec<Pending>,
    /// Every path beyond the index containing the needle, from a walk that finished: any query
    /// containing the needle is answered from it without walking again.
    beyond: Mutex<Option<(String, Vec<String>)>>,
}

type IndexKey = (PathBuf, bool, usize);

fn index_key(root: &Path, config: &SessionConfig) -> IndexKey {
    (comparable(root), config.include_ignored, config.scan_cap.unwrap_or(INDEX_MAX_ENTRIES).max(1))
}

struct IndexSlot {
    building: tokio::sync::Semaphore,
    current: Mutex<Option<(Arc<()>, Arc<Index>)>>,
}

impl Default for IndexSlot {
    fn default() -> Self {
        Self { building: tokio::sync::Semaphore::new(1), current: Mutex::default() }
    }
}

struct Session {
    id: String,
    instance: u64,
    owner: Option<String>,
    config: SessionConfig,
    generation: Arc<AtomicU64>,
    cancel: CancellationToken,
    publisher: Arc<Publisher>,
}

pub struct SearchSessions {
    lanes: Lanes,
    feeds: Arc<dyn ScopedFeeds>,
    watcher: Arc<FolderWatcher>,
    next_instance: AtomicU64,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    indexes: Mutex<HashMap<IndexKey, Arc<IndexSlot>>>,
}

/// The watch id a session uses to learn that a root changed.
pub fn index_watch_id(session: &str, root: usize) -> String {
    format!("idx:{session}:{root}")
}

fn remove_sessions(sessions: &mut HashMap<String, Arc<Session>>, matches: impl Fn(&Session) -> bool) -> Vec<Arc<Session>> {
    let ids: Vec<String> = sessions.values().filter(|s| matches(s)).map(|s| s.id.clone()).collect();
    let removed: Vec<Arc<Session>> = ids.into_iter().filter_map(|id| sessions.remove(&id)).collect();
    for session in &removed {
        session.generation.fetch_add(1, Ordering::SeqCst);
        session.cancel.cancel();
    }
    removed
}

impl SearchSessions {
    pub fn new(lanes: Lanes, feeds: Arc<dyn ScopedFeeds>, watcher: Arc<FolderWatcher>) -> Arc<Self> {
        Arc::new(Self { lanes, feeds, watcher, next_instance: AtomicU64::new(1), sessions: Mutex::default(), indexes: Mutex::default() })
    }

    pub fn start(self: &Arc<Self>, session_id: &str, config: SessionConfig) -> WsResult<Arc<Publisher>> {
        self.start_owned(session_id, None, config)
    }

    pub fn start_owned(self: &Arc<Self>, session_id: &str, owner: Option<String>, config: SessionConfig) -> WsResult<Arc<Publisher>> {
        let (publisher, superseded) = {
            let mut sessions = self.sessions.lock().expect("search sessions");
            if sessions.contains_key(session_id) {
                return Err(WsError::invalid("Search session id is already in use."));
            }
            for (i, root) in config.roots.iter().enumerate() {
                if let Err(error) = self.watcher.watch_coverage(&index_watch_id(session_id, i), root) {
                    for prior in 0..i {
                        self.watcher.unwatch(&index_watch_id(session_id, prior));
                    }
                    return Err(error);
                }
            }
            let superseded = match &config.consumer {
                Some(consumer) => remove_sessions(&mut sessions, |s| s.config.consumer.as_ref() == Some(consumer)),
                None => Vec::new(),
            };
            let instance = self.next_instance.fetch_add(1, Ordering::Relaxed);
            let weak = Arc::downgrade(self);
            let owned_id = session_id.to_owned();
            let publisher = Arc::new(Publisher::create_watching_detach(
                self.feeds.as_ref(),
                &format!("search:{session_id}"),
                json!({ "query": "", "files": [] }),
                Arc::new(move || {
                    if let Some(this) = weak.upgrade() {
                        this.stop_instance(&owned_id, instance);
                    }
                }),
            ));
            sessions.insert(
                session_id.to_owned(),
                Arc::new(Session {
                    id: session_id.to_owned(),
                    instance,
                    owner,
                    config,
                    generation: Arc::new(AtomicU64::new(0)),
                    cancel: CancellationToken::new(),
                    publisher: publisher.clone(),
                }),
            );
            if !superseded.is_empty() {
                self.prune_unused_indexes(&sessions);
            }
            (publisher, superseded)
        };
        self.teardown_sessions(superseded);
        Ok(publisher)
    }

    /// `lone`: the query held an unpaired surrogate escape on the wire (now U+FFFD). Node's needle keeps the lone unit, which no
    /// path read from disk holds (shared/file-match.ts:34-55): the query matches nothing, where U+FFFD would match real ones.
    pub fn update(self: &Arc<Self>, session_id: &str, query: String, lone: bool) -> WsResult<()> {
        let session = self.sessions.lock().expect("search sessions").get(session_id).cloned().ok_or_else(|| WsError::invalid("Search session is not open."))?;
        let generation = session.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let this = self.clone();
        tokio::spawn(async move {
            let _ = this.search(&session, generation, query, lone).await;
        });
        Ok(())
    }

    pub fn stop(&self, session_id: &str) {
        self.stop_if(session_id, None);
    }

    fn stop_instance(&self, session_id: &str, instance: u64) {
        self.stop_if(session_id, Some(instance));
    }

    fn prune_unused_indexes(&self, sessions: &HashMap<String, Arc<Session>>) {
        let live: HashSet<_> = sessions.values().flat_map(|s| s.config.roots.iter().map(|r| index_key(r, &s.config))).collect();
        self.indexes.lock().expect("search indexes").retain(|key, _| live.contains(key));
    }

    fn teardown_sessions(&self, sessions: impl IntoIterator<Item = Arc<Session>>) {
        for session in sessions {
            for idx in 0..session.config.roots.len() {
                self.watcher.unwatch(&index_watch_id(&session.id, idx));
            }
            session.publisher.close();
        }
    }

    fn stop_if(&self, session_id: &str, expected_instance: Option<u64>) {
        let session = {
            let mut sessions = self.sessions.lock().expect("search sessions");
            if let Some(expected) = expected_instance
                && sessions.get(session_id).is_none_or(|s| s.instance != expected)
            {
                return;
            }
            let Some(session) = sessions.remove(session_id) else { return };
            session.generation.fetch_add(1, Ordering::SeqCst);
            session.cancel.cancel();
            self.prune_unused_indexes(&sessions);
            session
        };
        self.teardown_sessions(std::iter::once(session));
    }

    pub fn stop_owned_by(&self, owner: &str) {
        let owned = {
            let mut sessions = self.sessions.lock().expect("search sessions");
            let owned = remove_sessions(&mut sessions, |s| s.owner.as_deref() == Some(owner));
            if owned.is_empty() {
                return;
            }
            self.prune_unused_indexes(&sessions);
            owned
        };
        self.teardown_sessions(owned);
    }

    /// Stops every search session watching a root at or under any path in `roots` (or owning a watch id in `watched_ids`).
    pub fn stop_under(&self, roots: &[PathBuf], watched_ids: &HashSet<String>) {
        let matches_root = |path: &Path| {
            roots.iter().any(|root| crate::pathguard::is_within(root, path)) || {
                let real = crate::pathguard::resolved(path);
                roots.iter().any(|root| crate::pathguard::is_within(root, &real))
            }
        };
        let stopped = {
            let mut sessions = self.sessions.lock().expect("search sessions");
            let stopped = remove_sessions(&mut sessions, |s| {
                s.config.roots.iter().enumerate().any(|(i, root)| watched_ids.contains(&index_watch_id(&s.id, i)) || matches_root(root))
            });
            if stopped.is_empty() {
                return;
            }
            self.prune_unused_indexes(&sessions);
            stopped
        };
        self.teardown_sessions(stopped);
    }

    /// Index slots for watched roots (freed when the last matching session stops).
    pub fn index_count(&self) -> usize {
        self.indexes.lock().expect("search indexes").len()
    }

    async fn index_for(&self, session: &Session, generation: u64, root_no: usize, root: &Path) -> WsResult<Option<Arc<Index>>> {
        let walk_root = root.to_path_buf();
        let watch = SessionStop { generation, session_generation: session.generation.clone() };
        self.index_with(session, generation, root_no, root, |include_ignored, scan_cap| async move {
            run(self.lanes.maintenance, &session.cancel, move || index_paths(&walk_root, include_ignored, scan_cap, &|| watch.superseded())).await
        })
        .await
    }

    async fn index_with<F>(
        &self,
        session: &Session,
        generation: u64,
        root_no: usize,
        root: &Path,
        walk: impl FnOnce(bool, usize) -> F,
    ) -> WsResult<Option<Arc<Index>>>
    where
        F: std::future::Future<Output = WsResult<(Vec<String>, Vec<Pending>)>> + Send,
    {
        let key = index_key(root, &session.config);
        let (_, include_ignored, scan_cap) = key;
        let slot = {
            let mut indexes = self.indexes.lock().expect("search indexes");
            if session.generation.load(Ordering::SeqCst) != generation {
                return Ok(None);
            }
            indexes.entry(key).or_default().clone()
        };
        let _build = slot.building.acquire().await.expect("the build gate is never closed");
        if session.generation.load(Ordering::SeqCst) != generation {
            return Ok(None);
        }
        let watch_id = index_watch_id(&session.id, root_no);
        let coverage = self.watcher.coverage_for(&watch_id, include_ignored);
        {
            let mut current = slot.current.lock().expect("index state");
            if let Some((built_under, index)) = &*current
                && coverage.as_ref().is_some_and(|now| Arc::ptr_eq(now, built_under))
            {
                return Ok(Some(index.clone()));
            }
            *current = None;
        }
        let (files, pending) = walk(include_ignored, scan_cap).await?;
        if session.generation.load(Ordering::SeqCst) != generation {
            return Ok(None);
        }
        let index = Arc::new(Index { files, pending, beyond: Mutex::new(None) });
        if let (Some(before), Some(after)) = (coverage, self.watcher.coverage_for(&watch_id, include_ignored))
            && Arc::ptr_eq(&before, &after)
        {
            *slot.current.lock().expect("index state") = Some((before, index.clone()));
        }
        // This query gets one walk even on a busy tree. A walk invalidated while
        // it was running must not become the next query's cached view.
        Ok(Some(index))
    }

    /// Matches among the unvisited folders: answered from an earlier finished walk when the
    /// query extends its needle, else walked within the time budget (an unfinished walk keeps nothing).
    async fn beyond(&self, session: &Session, generation: u64, root: &Path, index: &Arc<Index>, query: &str) -> WsResult<Vec<String>> {
        let needle = normalize_query(query);
        if let Some((cached, matches)) = &*index.beyond.lock().expect("beyond cache")
            && needle.contains(cached.as_str())
        {
            return Ok(matches.iter().filter(|p| match_file(p, query).is_some()).cloned().collect());
        }
        let (walk_root, pending, include_ignored, q) = (root.to_path_buf(), index.pending.clone(), session.config.include_ignored, query.to_owned());
        let watch = SessionStop { generation, session_generation: session.generation.clone() };
        let deadline = std::time::Instant::now() + session.config.beyond_budget.unwrap_or(BEYOND_BUDGET);
        let (found, finished) = run(self.lanes.maintenance, &session.cancel, move || {
            matches_beyond(&walk_root, &pending, include_ignored, &|| watch.superseded() || std::time::Instant::now() > deadline, &|p| {
                match_file(p, &q).is_some()
            })
        })
        .await?;
        // A walk the budget cut short answers with what it found and keeps nothing.
        if finished && found.len() <= INDEX_MAX_ENTRIES {
            *index.beyond.lock().expect("beyond cache") = Some((needle, found.clone()));
        }
        Ok(found)
    }

    async fn search(&self, session: &Arc<Session>, generation: u64, query: String, lone: bool) -> WsResult<()> {
        let mut scored_roots = Vec::new();
        for (root_no, root) in session.config.roots.iter().enumerate().filter(|_| !lone) {
            let Some(index) = self.index_for(session, generation, root_no, root).await? else { return Ok(()) };
            // The cap keeps the cached index small, not the search narrow: a typed query also
            // walks the folders the cap left over, keeping only what matches.
            let extra = if index.pending.is_empty() || normalize_query(&query).is_empty() {
                Vec::new()
            } else {
                let found = self.beyond(session, generation, root, &index, &query).await?;
                let indexed: HashSet<&String> = index.files.iter().collect();
                found.into_iter().filter(|p| !indexed.contains(p)).collect()
            };
            scored_roots.push((root.clone(), index, extra));
        }
        let limit = session.config.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
        let include_directories = session.config.include_directories;
        let q = query.clone();
        let files = run(self.lanes.cpu_bulk, &session.cancel, move || rank_roots(&scored_roots, &q, limit, include_directories)).await?;
        if session.generation.load(Ordering::SeqCst) != generation {
            return Ok(());
        }
        let state = json!({ "query": query, "files": files });
        session.publisher.publish("search/updated", json!({ "sessionId": session.id, "query": query, "files": files }), Some(state));
        session.publisher.publish("search/completed", json!({ "sessionId": session.id, "query": query }), None);
        Ok(())
    }
}

struct SessionStop {
    generation: u64,
    session_generation: Arc<AtomicU64>,
}

impl SessionStop {
    fn superseded(&self) -> bool {
        self.session_generation.load(Ordering::SeqCst) != self.generation
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::watcher::ChangeKind;
    use crate::watcher::ChangeSink;
    use mixdog_core_api::mock::MockLimits;
    use mixdog_core_api::mock::MockScopedFeeds;

    struct Null;
    impl ChangeSink for Null {
        fn changed(&self, _: &str, _: Vec<String>, _: ChangeKind) {}
    }

    fn session_of(sessions: &SearchSessions, id: &str) -> Arc<Session> {
        sessions.sessions.lock().unwrap().get(id).cloned().unwrap()
    }

    // Current-thread runtime: the 30 launched tasks cannot start before the test first awaits, so
    // every earlier query is already superseded when it runs.
    #[tokio::test(flavor = "current_thread")]
    async fn thirty_updates_end_with_the_last_query_and_stop_frees_the_index() {
        let tokens = mixdog_rt::testing::tokens();
        let lanes =
            Lanes { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io, cpu_bulk: tokens.cpu_bulk };
        let dir = tempfile::tempdir().unwrap();
        let root = crate::pathguard::canonical(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/main.rs"), "").unwrap();
        std::fs::write(root.join("readme.md"), "").unwrap();
        let feeds = Arc::new(MockScopedFeeds::new(MockLimits::default()));
        let sessions = SearchSessions::new(lanes, feeds, Arc::new(FolderWatcher::new(Arc::new(Null)).unwrap()));
        let publisher = sessions
            .start(
                "s1",
                SessionConfig {
                    roots: vec![root.clone()],
                    limit: None,
                    include_ignored: false,
                    include_directories: false,
                    consumer: None,
                    scan_cap: None,
                    beyond_budget: None,
                },
            )
            .unwrap();
        for i in 0..29 {
            sessions.update("s1", format!("q{i}"), false).unwrap();
        }
        sessions.update("s1", "main".into(), false).unwrap();
        // Every launched search task holds a clone of `sessions` until it ends, so the strong count
        // returning to 1 means all 30 ended. A missing launch never changes the count, so the wait
        // is bounded by the position check below instead.
        let all_ended = async {
            while Arc::strong_count(&sessions) > 1 {
                tokio::task::yield_now().await;
            }
        };
        let _ = mixdog_rt::time::timeout(std::time::Duration::from_secs(5), all_ended).await;
        assert_eq!(Arc::strong_count(&sessions), 1, "searches are still running");
        // All 30 are superseded but the last: one search published (an updated and a completed
        // frame), so a stale one did not.
        assert_eq!(publisher.position().seq, 2, "update did not publish exactly the last query's search");
        let state = publisher.state();
        assert_eq!(state["query"], "main");
        assert!(state["files"].to_string().contains("src/main.rs"), "{state}");
        let position = publisher.source().feed_id();
        assert_eq!(position.to_string(), "search:s1");
        assert_eq!(sessions.index_count(), 1);
        sessions.stop("s1");
        assert_eq!(sessions.index_count(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stop_owned_by_cleans_active_sessions_after_supersede_without_affecting_other_owners() {
        let tokens = mixdog_rt::testing::tokens();
        let lanes =
            Lanes { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io, cpu_bulk: tokens.cpu_bulk };
        let dir = tempfile::tempdir().unwrap();
        let root = crate::pathguard::canonical(dir.path()).unwrap();
        std::fs::write(root.join("alpha.txt"), "").unwrap();
        let feeds = Arc::new(MockScopedFeeds::new(MockLimits::default()));
        let sessions = SearchSessions::new(lanes, feeds, Arc::new(FolderWatcher::new(Arc::new(Null)).unwrap()));
        let cfg = |consumer: Option<&str>| SessionConfig {
            roots: vec![root.clone()],
            limit: None,
            include_ignored: false,
            include_directories: false,
            consumer: consumer.map(str::to_owned),
            scan_cap: None,
            beyond_budget: None,
        };

        let _p1 = sessions.start_owned("s1", Some("conn:1".into()), cfg(Some("picker"))).unwrap();
        let _p2 = sessions.start_owned("s2", Some("conn:1".into()), cfg(Some("picker"))).unwrap();
        let _p3 = sessions.start_owned("s3", Some("conn:2".into()), cfg(None)).unwrap();

        assert!(!sessions.sessions.lock().unwrap().contains_key("s1"), "superseded session removed");
        assert!(sessions.sessions.lock().unwrap().contains_key("s2"));
        assert!(sessions.sessions.lock().unwrap().contains_key("s3"));

        let s2 = session_of(&sessions, "s2");
        let s3 = session_of(&sessions, "s3");
        sessions.index_for(&s2, 0, 0, &root).await.unwrap().unwrap();
        assert_eq!(sessions.index_count(), 1);

        sessions.stop_owned_by("conn:1");
        assert!(!sessions.sessions.lock().unwrap().contains_key("s2"), "conn:1 session stopped");
        assert!(s2.cancel.is_cancelled());
        assert!(sessions.sessions.lock().unwrap().contains_key("s3"), "conn:2 session untouched");
        assert!(!s3.cancel.is_cancelled());
        assert_eq!(sessions.index_count(), 1, "shared index kept for conn:2");

        sessions.stop_owned_by("conn:2");
        assert!(sessions.sessions.lock().unwrap().is_empty());
        assert_eq!(sessions.index_count(), 0, "index freed once last owner closes");
    }
}

fn rank_roots(roots: &[(PathBuf, Arc<Index>, Vec<String>)], query: &str, limit: usize, include_directories: bool) -> Vec<Value> {
    struct Hit<'a> {
        root: &'a Path,
        path: &'a str,
        matched: FileMatch,
        name: &'a str,
        directory: bool,
    }
    let root_only = normalize_query(query).is_empty();
    let mut hits: Vec<Hit> = Vec::new();
    for (root, index, extra) in roots {
        for path in index.files.iter().chain(extra) {
            let directory = path.ends_with('/');
            if directory && !include_directories {
                continue;
            }
            let entry = path.strip_suffix('/').unwrap_or(path);
            if root_only && entry.contains('/') {
                continue;
            }
            if let Some(matched) = match_file(path, query) {
                let name = entry.rsplit('/').next().unwrap_or(entry);
                hits.push(Hit { root, path, matched, name, directory });
            }
        }
    }
    if root_only {
        hits.sort_by(|a, b| {
            b.directory.cmp(&a.directory).then_with(|| mixdog_js::locale_compare(a.name, b.name)).then_with(|| mixdog_js::locale_compare(a.path, b.path))
        });
    } else {
        hits.sort_by(|a, b| compare((a.path, &a.matched), (b.path, &b.matched)));
    }
    hits.into_iter()
        .take(limit)
        .map(|h| {
            let path = h.path.strip_suffix('/').unwrap_or(h.path);
            json!({
                "root": h.root.to_string_lossy(),
                "path": path,
                "matchType": if h.directory { "directory" } else { "file" },
                "fileName": h.name,
                "score": 1000u32.saturating_sub(u32::from(h.matched.tier) * 100),
                "indices": (h.matched.start..h.matched.end).collect::<Vec<_>>(),
            })
        })
        .collect()
}
