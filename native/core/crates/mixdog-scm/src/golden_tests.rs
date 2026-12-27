//! A scripted repository read and mutated through the engine, and the worktree and GitHub features over it.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "tests build their fixture repositories and run git on the test thread")]

use std::path::Path;
#[cfg(windows)]
use std::process::Command;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::engine::Scm;
use crate::testing::TestProcesses;

pub(crate) fn git(cwd: &Path, args: &[&str]) -> String {
    let out = crate::git_launch::std_command()
        .args(["-c", "core.autocrlf=false", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(cwd)
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .env("GIT_AUTHOR_DATE", "2026-01-02T03:04:05+00:00")
        .env("GIT_COMMITTER_DATE", "2026-01-02T03:04:05+00:00")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// The id `spec` names in `repo`, read without a git process.
pub(crate) fn rev(repo: &Path, spec: &str) -> String {
    gix::open(repo).unwrap().rev_parse_single(spec).unwrap_or_else(|e| panic!("{spec}: {e}")).to_string()
}

/// The text of the blob `spec` names (`HEAD:path`, or `:path` for the staged one), read without a git process.
pub(crate) fn blob(repo: &Path, spec: &str) -> String {
    let repo = gix::open(repo).unwrap();
    let object = repo.rev_parse_single(spec).unwrap_or_else(|e| panic!("{spec}: {e}")).object().unwrap();
    String::from_utf8(object.data.clone()).unwrap()
}

/// Appends to the repository's own config file: git takes the last value of a name.
pub(crate) fn append_config(repo: &Path, text: &str) {
    use std::io::Write;
    std::fs::File::options().append(true).open(repo.join(".git").join("config")).unwrap().write_all(text.as_bytes()).unwrap();
}

/// Builds a fixture template once for every test process of a run under a name of its own and renames it into place,
/// so every test process that finds it finds it whole. An OS file lock serializes first-time builds across parallel
/// nextest processes so only one process pays the git setup cost.
pub(crate) fn cached_template(name: &str, ready: &str, build: impl FnOnce(&std::path::Path)) -> std::path::PathBuf {
    let exe = std::env::current_exe().unwrap();
    let meta = std::fs::metadata(&exe).unwrap();
    let stamp = meta.modified().ok().and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    let key = format!("mixdog-scm-{name}-{}-{stamp}", meta.len());
    let template = std::env::temp_dir().join(&key);
    if template.join(ready).exists() {
        return template;
    }
    let lock_path = std::env::temp_dir().join(format!("{key}.lock"));
    let lock = std::fs::OpenOptions::new().create(true).read(true).write(true).open(&lock_path).unwrap();
    lock.lock().unwrap();
    if template.join(ready).exists() {
        return template;
    }
    let building = real_tempdir();
    build(building.path());
    let staged = building.keep();
    if std::fs::rename(&staged, &template).is_ok() {
        return template;
    }
    if template.join(ready).exists() {
        let _ = std::fs::remove_dir_all(&staged);
        return template;
    }
    staged
}

/// No sample hooks to copy into every test's repository, and no `git maintenance` child after every commit and merge.
pub(crate) fn empty_repo_template() -> std::path::PathBuf {
    cached_template("empty-repo", "repo/.git/HEAD", |root| {
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "--template=", "-b", "main"]);
        append_config(&repo, "[core]\n\tautocrlf = false\n[maintenance]\n\tauto = false\n");
    })
}

pub(crate) fn bare_repo_template() -> std::path::PathBuf {
    cached_template("bare-repo", "repo/HEAD", |root| {
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "--template=", "--bare"]);
        git(&repo, &["config", "maintenance.auto", "false"]);
    })
}

fn template_repo() -> std::path::PathBuf {
    cached_template("fixture-repo", "head", |root| {
        let repo = root.join("repo");
        build_fixture_repo(&repo);
        std::fs::write(root.join("head"), git(&repo, &["rev-parse", "HEAD"])).unwrap();
    })
}

fn clean_template_repo() -> std::path::PathBuf {
    cached_template("fixture-clean", "head", |root| {
        let repo = root.join("repo");
        copy_tree(&template_repo().join("repo"), &repo);
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "clean"]);
        std::fs::write(root.join("head"), git(&repo, &["rev-parse", "HEAD"])).unwrap();
    })
}

pub(crate) fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// Refreshes the stat metadata `index` holds of the entries that were stat-clean in `template` so no later git read of `copied`
/// rewrites the index (which watchers report), without spawning `git update-index -q --refresh`.
fn refresh_copied_index(index: &std::path::Path, template: &std::path::Path, copied: &std::path::Path) {
    let mut index = gix::index::File::at(index, gix::hash::Kind::Sha1, false, gix::index::decode::Options::default()).unwrap();
    let stat_opts = gix::index::entry::stat::Options::default();
    for (entry, rel) in index.entries_mut_with_paths() {
        let rel_str = std::str::from_utf8(rel.as_ref()).unwrap();
        let was_clean = gix::index::fs::Metadata::from_path_no_follow(&template.join(rel_str))
            .ok()
            .and_then(|meta| gix::index::entry::Stat::from_fs(&meta).ok())
            .is_some_and(|tpl_stat| entry.stat.matches(&tpl_stat, stat_opts));
        if was_clean
            && let Ok(meta) = gix::index::fs::Metadata::from_path_no_follow(&copied.join(rel_str))
            && let Ok(new_stat) = gix::index::entry::Stat::from_fs(&meta)
        {
            entry.stat = new_stat;
        }
    }
    index.write(gix::index::write::Options::default()).unwrap();
}

/// A temporary folder at its real path: the stores and the registry keep the real path of a folder, and a test names it through its own.
pub(crate) fn real_tempdir() -> tempfile::TempDir {
    tempfile::Builder::new().tempdir_in(mixdog_workspace::pathguard::canonical(&std::env::temp_dir()).unwrap()).unwrap()
}

fn copy_fixture_from(template: &std::path::Path) -> (tempfile::TempDir, std::path::PathBuf, String) {
    let dir = real_tempdir();
    // The plain spelling of the folder, as git names it and as every caller of the core passes it (not the verbatim `\\?\` one).
    let canonical = std::fs::canonicalize(dir.path()).unwrap();
    let repo = std::path::PathBuf::from(canonical.to_string_lossy().trim_start_matches(r"\\?\")).join("repo");
    let template_repo = template.join("repo");
    copy_tree(&template_repo, &repo);
    refresh_copied_index(&repo.join(".git/index"), &template_repo, &repo);
    let head = std::fs::read_to_string(template.join("head")).unwrap().trim().to_owned();
    (dir, repo, head)
}

pub(crate) fn fixture_repo() -> (tempfile::TempDir, std::path::PathBuf, String) {
    copy_fixture_from(&template_repo())
}

fn clean_fixture_repo() -> (tempfile::TempDir, std::path::PathBuf, String) {
    copy_fixture_from(&clean_template_repo())
}

fn build_fixture_repo(repo: &std::path::Path) {
    let repo = repo.to_path_buf();
    copy_tree(&empty_repo_template().join("repo"), &repo);
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(repo.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    std::fs::write(repo.join("src/b.mjs"), "export const b = 1;\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    std::fs::write(repo.join("a.txt"), "one\nTWO\nthree\nfour\n").unwrap();
    git(&repo, &["commit", "-q", "-am", "second: edit a"]);
    git(&repo, &["branch", "feature"]);
    std::fs::write(repo.join("a.txt"), "one\nTWO\nthree\nfour\nfive\n").unwrap();
    std::fs::write(repo.join("src/b.mjs"), "export const b = 2;\n").unwrap();
    git(&repo, &["add", "src/b.mjs"]);
    std::fs::write(repo.join("new.txt"), "untracked\n").unwrap();
}

/// A review scratch folder no other process used: a Git process killed there leaves its index lock behind, and process ids come
/// round again.
pub(crate) fn engine_scratch() -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!("mixdog-scm-test-{}-{nanos}", std::process::id()))
}

pub(crate) fn scm() -> std::sync::Arc<Scm> {
    Scm::new(TestProcesses::shared(), mixdog_rt::testing::tokens().maintenance_io, engine_scratch())
}

/// Drops what depends on the clock or the recorded paths.
fn comparable(mut value: Value) -> Value {
    match &mut value {
        Value::Object(map) => {
            for key in ["root", "hash", "shortHash", "when", "lastCommitRelative", "lastCommitAt", "authoredAt"] {
                map.shift_remove(key);
            }
            map.values_mut().for_each(|v| *v = comparable(v.take()));
        }
        Value::Array(items) => items.iter_mut().for_each(|v| *v = comparable(v.take())),
        Value::String(text) => {
            if text.len() == 40 && text.bytes().all(|b| b.is_ascii_hexdigit()) {
                *text = "<H40>".into();
            }
        }
        _ => {}
    }
    value
}

#[tokio::test]
async fn commit_transaction_commits_only_the_selection() {
    let (_guard, repo, _head) = fixture_repo();
    let scm = scm();
    let cancel = CancellationToken::new();
    let open = scm.open(&repo, &cancel).await.unwrap();
    let summary = open.commit_paths("only b", &["src/b.mjs".into(), "new.txt".into()]).await.unwrap();
    assert!(summary.contains("only b"), "{summary}");
    assert_eq!(git(&repo, &["show", "--name-only", "--format=", "HEAD"]).replace('\r', ""), "new.txt\nsrc/b.mjs");
    // a.txt stays an unstaged edit.
    assert_eq!(git(&repo, &["status", "--porcelain"]), "M a.txt");
}

/// The index refresh after a commit holds `index.lock` from reading the index to publishing it (Node: refreshCommittedPaths,
/// git-commit-transaction.ts:1010), so a stage another process makes in that window is refused by git instead of read and then
/// overwritten. The same sequence is recorded from Node as `gitCommitPaths-competing-stage` (its `competing` answer).
#[tokio::test]
async fn a_stage_by_another_process_inside_the_index_refresh_is_never_overwritten() {
    let (_guard, repo, _head) = fixture_repo();
    std::fs::write(repo.join("other.txt"), "staged by another process\n").unwrap();
    let scm = scm();
    let cancel = CancellationToken::new();
    let open = scm.open(&repo, &cancel).await.unwrap();
    let git_dir = repo.join(".git");
    let (reached, release) = crate::commit_tx::commit_gate::arm(&git_dir);
    let competing = async {
        mixdog_rt::time::timeout(std::time::Duration::from_secs(60), reached.notified()).await.expect("the refresh never reached its gate");
        let ran = crate::git_launch::std_command().args(["add", "other.txt"]).current_dir(&repo).output().unwrap();
        release.notify_one();
        ran
    };
    let selection = ["src/b.mjs".to_owned()];
    let (committed, ran) = tokio::join!(open.commit_paths("only b", &selection), competing);
    committed.unwrap();
    assert!(!ran.status.success(), "git staged a file while the refresh held the index lock");
    assert!(String::from_utf8_lossy(&ran.stderr).contains("index.lock"), "{}", String::from_utf8_lossy(&ran.stderr));
    // The refused stage is simply made again afterwards, and the published index holds it next to the refreshed entry.
    git(&repo, &["add", "other.txt"]);
    let staged = git(&repo, &["diff", "--cached", "--name-only"]).replace('\r', "");
    assert_eq!(staged, "other.txt");
}

#[tokio::test]
async fn concurrent_status_reads_share_one_inspection_and_evidence_refreshes() {
    let (_guard, repo, _head) = fixture_repo();
    let scm = scm();
    let cancel = CancellationToken::new();
    let open = scm.open(&repo, &cancel).await.unwrap();
    let reference = open.repo_ref().unwrap();
    let lane = scm.lane;
    let (a, b, c) =
        tokio::join!(scm.inspector.scan(lane, reference.clone()), scm.inspector.scan(lane, reference.clone()), scm.inspector.scan(lane, reference.clone()),);
    assert!(a.is_ok() && b.is_ok() && c.is_ok());
    assert_eq!(scm.inspector.flights_started(), 1);
    // Cached until evidence arrives.
    scm.inspector.scan(lane, reference.clone()).await.unwrap();
    assert_eq!(scm.inspector.flights_started(), 1);
    use mixdog_core_api::domain::repo::RepoEvidence;
    use mixdog_core_api::domain::repo::RepoInspector;
    scm.inspector.evidence(&reference, RepoEvidence::WorkTree);
    scm.inspector.scan(lane, reference).await.unwrap();
    assert_eq!(scm.inspector.flights_started(), 2);
}

#[tokio::test]
async fn a_credential_request_reads_as_node_words_it() {
    use std::io::Read;
    use std::io::Write;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    let (_guard, repo, _head) = fixture_repo();
    git(&repo, &["remote", "add", "origin", &format!("http://127.0.0.1:{port}/r.git")]);
    let scm = scm();
    let cancel = CancellationToken::new();
    let open = scm.open(&repo, &cancel).await.unwrap();
    let error = open.fetch().await.unwrap_err();
    assert_eq!(error.code(), Some(crate::git::CODE_AUTH_REQUIRED), "{error:?}");
    assert!(error.to_string().starts_with("Git authentication is required."));
}
/// A process manager whose `git status` children start late: the injected slow inspection.
struct SlowStatus {
    inner: std::sync::Arc<dyn mixdog_core_api::domain::process::ProcessManager>,
    /// The inspection's status child starts once the test adds a permit; it is held, not timed,
    /// so the check does not depend on how fast the machine runs the merge's git processes.
    gate: std::sync::Arc<tokio::sync::Semaphore>,
    /// Told when the inspection's status child is held at the gate.
    held: std::sync::Arc<tokio::sync::Notify>,
}

#[async_trait::async_trait]
impl mixdog_core_api::domain::process::ProcessManager for SlowStatus {
    async fn spawn(
        &self,
        request: mixdog_core_api::domain::process::SpawnRequest,
    ) -> Result<mixdog_core_api::domain::process::SpawnedProcess, mixdog_core_api::domain::process::ProcessError> {
        if let mixdog_core_api::domain::process::CommandSpec::Argv { args, .. } = &request.command {
            // The inspector's scan only; the merge's own preflight status is not the inspection.
            if args.iter().any(|a| a == "--porcelain=v2") {
                self.held.notify_one();
                // The permit goes back on drop: once the test opens the gate, every inspection status passes.
                drop(self.gate.acquire().await.unwrap());
            }
        }
        self.inner.spawn(request).await
    }

    fn subscribe(
        &self,
        handle: &mixdog_protocol::ProcessHandle,
        from_seq: Option<u64>,
    ) -> Result<
        Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
        mixdog_core_api::domain::process::ProcessError,
    > {
        self.inner.subscribe(handle, from_seq)
    }
    fn subscribe_holding(
        &self,
        handle: &mixdog_protocol::ProcessHandle,
        from_seq: Option<u64>,
    ) -> Result<
        Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
        mixdog_core_api::domain::process::ProcessError,
    > {
        self.inner.subscribe_holding(handle, from_seq)
    }

    async fn write_stdin(&self, handle: &mixdog_protocol::ProcessHandle, bytes: Vec<u8>) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        self.inner.write_stdin(handle, bytes).await
    }

    fn close_stdin(&self, handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        self.inner.close_stdin(handle)
    }

    fn resize_pty(
        &self,
        handle: &mixdog_protocol::ProcessHandle,
        size: mixdog_core_api::domain::process::PtySize,
    ) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        self.inner.resize_pty(handle, size)
    }

    fn kill(&self, handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        self.inner.kill(handle)
    }

    fn list(&self) -> Vec<mixdog_core_api::domain::process::ProcessInfo> {
        self.inner.list()
    }
}

#[tokio::test]
async fn g9_a_slow_inspection_delays_neither_a_review_page_nor_a_merge() {
    use crate::worktree::branches::CheckoutRequest;
    use mixdog_core_api::domain::repo::Cached;
    use mixdog_core_api::domain::repo::RepoInspector;
    use mixdog_core_api::domain::repo::ReviewRequest;
    use mixdog_core_api::domain::repo::ReviewScope;
    let (_guard, repo, head) = clean_fixture_repo();
    git(&repo, &["branch", "topic"]);
    let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let held = std::sync::Arc::new(tokio::sync::Notify::new());
    let slow_pm: std::sync::Arc<dyn mixdog_core_api::domain::process::ProcessManager> =
        std::sync::Arc::new(SlowStatus { inner: TestProcesses::shared(), gate: gate.clone(), held: held.clone() });
    let scm = Scm::new(slow_pm, mixdog_rt::testing::tokens().maintenance_io, engine_scratch());
    let cancel = CancellationToken::new();
    let reference = scm.open(&repo, &cancel).await.unwrap().repo_ref().unwrap();
    // The review summary of an earlier key is cached; the slow status scan starts now.
    let base = mixdog_core_api::domain::repo::ObjectId(head);
    let request = ReviewRequest { repo: reference.clone(), scope: ReviewScope::Session { thread_id: mixdog_protocol::ThreadId::from("t") }, base };
    let summary = scm.inspector.review_summary(scm.lane, request).await.unwrap();
    let inspecting = {
        let scm = scm.clone();
        let reference = reference.clone();
        tokio::spawn(async move { scm.inspector.scan(scm.lane, reference).await.map(drop) })
    };
    mixdog_rt::time::timeout(std::time::Duration::from_secs(60), held.notified()).await.expect("the inspection got to its status");
    // review/diff/get: answered from the cache while the inspection is held.
    let page = scm.inspector.review_page(&summary.key, None, None).unwrap();
    assert!(matches!(page, Cached::Ready(_)));
    assert!(!inspecting.is_finished(), "the page was read while the inspection ran");
    // A merge takes the repository lock and does not wait for the inspection.
    let worktrees = crate::worktree::manager::Worktrees::new(scm.clone(), std::env::temp_dir().join("mixdog-g9-data"));
    let merged = worktrees.merge_branch_into_project(&repo, "topic", "main", true, &cancel).await.unwrap();
    assert_eq!(merged["merged"], true);
    assert!(!inspecting.is_finished(), "the merge waited for the inspection");
    gate.add_permits(1);
    let _ = CheckoutRequest { project_path: repo.clone(), branch: None, create: false, remote: false, start_point: None, detach: None };
    inspecting.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_captured_review_base_diffs_only_what_changed_since() {
    use crate::service::ReviewBases;
    use mixdog_core_api::domain::repo::RepoInspector;
    use mixdog_core_api::domain::repo::ReviewRequest;
    use mixdog_core_api::domain::repo::ReviewScope;
    let (_guard, repo, _head) = fixture_repo();
    let scm = scm();
    let cancel = CancellationToken::new();
    let open = scm.open(&repo, &cancel).await.unwrap();
    // The turn starts with the fixture's edits already in the work tree.
    let base = open.capture_review_base().await.unwrap();
    std::fs::write(repo.join("later.txt"), "after\n").unwrap();
    let bases = crate::worktree::review_bases::CapturedBases::new();
    let thread = mixdog_protocol::ThreadId::from("t1");
    bases.record(&thread, mixdog_app_protocol::v2::domain::ReviewScope::Turn, Some("cp1"), repo.clone(), base);
    let (cwd, found) = bases.base(&thread, mixdog_app_protocol::v2::domain::ReviewScope::Turn, Some("cp1")).await.unwrap();
    assert_eq!(cwd, repo);
    let summary = scm
        .inspector
        .review_summary(scm.lane, ReviewRequest { repo: open.repo_ref().unwrap(), scope: ReviewScope::Session { thread_id: thread.clone() }, base: found })
        .await
        .unwrap();
    let paths: Vec<_> = summary.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["later.txt"]);
    assert!(bases.base(&thread, mixdog_app_protocol::v2::domain::ReviewScope::Session, None).await.is_none());
}

#[tokio::test]
async fn claiming_the_setup_detaches_an_old_dependency_link_without_touching_the_main_checkout() {
    use crate::worktree::include::IncludeItem;
    use crate::worktree::manager::CreateRequest;
    use crate::worktree::manager::Worktrees;
    let (_guard, repo, _head) = fixture_repo();
    std::fs::create_dir_all(repo.join("node_modules").join("pkg")).unwrap();
    std::fs::write(repo.join("node_modules").join("pkg").join("x.txt"), "kept\n").unwrap();
    let data = real_tempdir();
    let cancel = CancellationToken::new();
    let worktrees = Worktrees::new(scm(), data.path().to_path_buf());
    let created = worktrees
        .create_full(
            CreateRequest {
                project_path: repo.clone(),
                session_id: "s1".into(),
                runtime_token: "rt".into(),
                tx_id: "t1".into(),
                name_hint: "links".into(),
                carry: Some("leave".into()),
                ..CreateRequest::default()
            },
            &cancel,
        )
        .await
        .unwrap();
    // What an earlier version recorded: node_modules linked into the main checkout.
    let link = std::path::Path::new(&created.record.path).join("node_modules");
    let source = repo.join("node_modules");
    #[cfg(windows)]
    assert!(std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&source).output().unwrap().status.success());
    #[cfg(not(windows))]
    std::os::unix::fs::symlink(&source, &link).unwrap();
    let mut record = created.record.clone();
    let item = IncludeItem {
        mode: "link".into(),
        rel: "node_modules".into(),
        path: link.to_string_lossy().into_owned(),
        status: "created".into(),
        digest: None,
        source: Some(source.to_string_lossy().into_owned()),
        link_type: None,
        dependency: true,
    };
    record.extra.insert("resources".into(), serde_json::json!({ "includes": [item] }));
    worktrees.put_record(&cancel, record).await.unwrap();

    let claim = worktrees.claim_setup(&created.record.id, &cancel).await.unwrap().unwrap();
    assert!(claim.blocked.is_empty() && claim.prepared.is_some(), "{claim:?}");
    assert!(std::fs::symlink_metadata(&link).is_err(), "the link is gone");
    assert_eq!(std::fs::read_to_string(source.join("pkg").join("x.txt")).unwrap(), "kept\n");
    assert!(worktrees.claim_setup(&created.record.id, &cancel).await.unwrap().is_none());
}

struct TinyThreshold;
#[async_trait::async_trait]
impl crate::worktree::settings::SettingsSource for TinyThreshold {
    async fn worktree_settings(&self) -> crate::worktree::settings::WorktreeSettings {
        crate::worktree::settings::WorktreeSettings { size_warn_bytes: 1, ..Default::default() }
    }
}

fn carry_request(repo: &std::path::Path) -> crate::worktree::manager::CreateRequest {
    crate::worktree::manager::CreateRequest {
        project_path: repo.to_path_buf(),
        session_id: "s1".into(),
        runtime_token: "rt".into(),
        tx_id: "t1".into(),
        name_hint: "carry it".into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn creation_in_a_repository_over_the_size_threshold_waits_for_the_users_yes() {
    use crate::worktree::manager::Worktrees;
    let (_guard, repo, _head) = fixture_repo();
    let data = real_tempdir();
    let large = Worktrees::new(scm(), data.path().to_path_buf()).with_settings(std::sync::Arc::new(TinyThreshold));
    let refused = large.create_full(carry_request(&repo), &CancellationToken::new()).await.unwrap_err();
    assert_eq!(refused.code(), Some(crate::worktree::errors::WORKTREE_LARGE_REPO_CONFIRM));
}

#[tokio::test]
async fn creation_asking_what_to_do_with_pending_changes_refuses_while_the_project_folder_has_changes() {
    use crate::worktree::manager::CreateRequest;
    use crate::worktree::manager::Worktrees;
    let (_guard, repo, _head) = fixture_repo();
    let data = real_tempdir();
    let worktrees = Worktrees::new(scm(), data.path().to_path_buf());
    let asked = worktrees.create_full(CreateRequest { carry: Some("ask".into()), ..carry_request(&repo) }, &CancellationToken::new()).await.unwrap_err();
    assert_eq!(asked.code(), Some("WORKTREE_DIRTY_CHOICE"));
}

#[tokio::test]
async fn creation_carries_pending_changes_and_the_env_file_and_the_recovery_ref_restores_them() {
    use crate::worktree::manager::CreateRequest;
    use crate::worktree::manager::Worktrees;
    let (_guard, repo, head) = fixture_repo();
    // A local env file the repository ignores: it stays in the project folder and is copied.
    std::fs::write(repo.join(".env"), "SECRET=1\n").unwrap();
    let exclude = repo.join(".git").join("info").join("exclude");
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    std::fs::write(&exclude, ".env\n").unwrap();
    let data = real_tempdir();
    let cancel = CancellationToken::new();
    let request = carry_request(&repo);
    let worktrees = Worktrees::new(scm(), data.path().to_path_buf());

    let before_status = git(&repo, &["status", "--porcelain"]);
    assert!(before_status.contains("a.txt") && before_status.contains("new.txt"));
    let created = worktrees.create_full(CreateRequest { carry: Some("carry".into()), ..request }, &cancel).await.unwrap();
    let changes = created.changes.clone().unwrap();
    assert_eq!(changes["mode"], "carried");
    assert_eq!(changes["count"], 3);
    // The project folder is clean (its ignored/env file stays), the worktree holds the changes
    // with the staged state kept, and the env file was copied.
    assert_eq!(git(&repo, &["status", "--porcelain", "--untracked-files=all"]), "", "{changes}");
    let work = std::path::Path::new(&created.record.path);
    let status = git(work, &["status", "--porcelain", "--untracked-files=all"]);
    assert!(status.contains("M  src/b.mjs"), "{status}");
    assert!(status.contains("a.txt") && status.contains("?? new.txt"), "{status}");
    assert_eq!(std::fs::read_to_string(work.join(".env")).unwrap(), "SECRET=1\n");
    assert_eq!(created.prepared["copied"], serde_json::json!([".env"]));
    assert_eq!(created.record.state, "ready");

    // The kept recovery ref restores the project folder exactly while it is still clean.
    let reference = changes["recoveryRef"].as_str().unwrap().to_owned();
    let top = repo.clone();
    worktrees.restore_from_recovery_ref(&top, "", &reference, &cancel).await.unwrap();
    let restored = git(&repo, &["status", "--porcelain", "--untracked-files=all"]);
    assert!(restored.contains("M  src/b.mjs") && restored.contains("?? new.txt"), "{restored}");
    worktrees.drop_recovery_ref(&top, &reference, &cancel).await.unwrap();
    assert!(git(&repo, &["for-each-ref", "refs/mixdog/carry"]).is_empty());
    let _ = head;
    // The same worktree comes off with its links and lock lifted.
    git(work, &["reset", "--hard", "--quiet"]);
    git(work, &["clean", "-fdq", "-e", ".env"]);
    let removed = worktrees.remove(&created.record.id, true, Some("s1"), &cancel).await.unwrap();
    assert_eq!(removed["removed"], true);
}

struct AuthOk;
#[async_trait::async_trait]
impl crate::gh::client::GhRunner for AuthOk {
    async fn raw(
        &self,
        _command: &crate::gh::commands::GhCommand,
        _cwd: &std::path::Path,
        _cancel: &CancellationToken,
    ) -> Result<crate::gh::client::GhOutput, crate::error::ScmFailure> {
        Ok(crate::gh::client::GhOutput { code: Some(0), stdout: "Logged in to github.com account octo (keyring)".into(), stderr: String::new() })
    }
}

/// A `gh` stand-in that prints the device code and then runs (or, for `quick`, ends).
fn login_shim(dir: &std::path::Path, quick: bool) -> String {
    let (name, body) = if cfg!(windows) {
        (
            "gh.cmd",
            format!(
                "@echo off\r\necho First copy your one-time code: ABCD-1234\r\necho Open https://github.com/login/device\r\n{}",
                if quick { "exit /b 0\r\n" } else { "ping -n 30 127.0.0.1 >nul\r\n" }
            ),
        )
    } else {
        (
            "gh.sh",
            format!(
                "#!/bin/sh\necho 'First copy your one-time code: ABCD-1234'\necho 'Open https://github.com/login/device'\n{}",
                if quick { "exit 0\n" } else { "sleep 30\n" }
            ),
        )
    };
    let path = dir.join(name);
    std::fs::write(&path, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    path.to_string_lossy().into_owned()
}

/// `AuthOk` once `open` turns true. `next` hands over the latest state, not every state, so a
/// reader that is not polling when gh's output and exit come together would never see the code;
/// the verification that ends the flow waits for the test to have read it.
struct AuthOkWhenOpen(tokio::sync::watch::Receiver<bool>);
#[async_trait::async_trait]
impl crate::gh::client::GhRunner for AuthOkWhenOpen {
    async fn raw(
        &self,
        command: &crate::gh::commands::GhCommand,
        cwd: &std::path::Path,
        cancel: &CancellationToken,
    ) -> Result<crate::gh::client::GhOutput, crate::error::ScmFailure> {
        let mut open = self.0.clone();
        open.wait_for(|open| *open).await.expect("the test holds the sender");
        AuthOk.raw(command, cwd, cancel).await
    }
}

fn login_for(program: String) -> crate::gh::login::GithubLogin {
    login_with(program, std::sync::Arc::new(AuthOk))
}

fn login_with(program: String, runner: std::sync::Arc<dyn crate::gh::client::GhRunner>) -> crate::gh::login::GithubLogin {
    let scm = Scm::with_gh(
        TestProcesses::shared(),
        mixdog_rt::testing::tokens().maintenance_io,
        std::env::temp_dir().join("mixdog-scm-login"),
        runner,
        std::sync::Arc::new(move || program.clone()),
    );
    scm.github_login()
}

async fn next_state(session: &dyn mixdog_core_api::domain::login::LoginSession) -> mixdog_core_api::domain::login::LoginState {
    session.next().await.expect("a state")
}

#[tokio::test]
async fn a_login_flow_shows_its_code_to_a_reconnect_and_finishes_when_gh_exits() {
    use mixdog_core_api::domain::login::LoginFlow;
    use mixdog_core_api::domain::login::LoginState;
    let dir = real_tempdir();
    let (finish, finished) = tokio::sync::watch::channel(false);
    let flow = login_with(login_shim(dir.path(), true), std::sync::Arc::new(AuthOkWhenOpen(finished)));
    let session = flow.start().await.unwrap();
    let mut seen_code = None;
    let last = loop {
        let state = next_state(session.as_ref()).await;
        if let LoginState::DeviceCode { user_code, verification_uri, .. } = &state {
            seen_code = Some((user_code.clone(), verification_uri.clone()));
            finish.send_replace(true);
        }
        if state.is_terminal() {
            break state;
        }
    };
    assert_eq!(seen_code, Some(("ABCD-1234".into(), "https://github.com/login/device".into())));
    assert_eq!(last, LoginState::Done { account: Some("octo".into()) });
    // A reconnect reads the current state; the delivered terminal state ends the stream.
    assert_eq!(session.state(), last);
    assert!(session.next().await.is_none());
}

#[tokio::test]
async fn cancelling_a_login_flow_ends_it_and_a_second_start_supersedes_the_first() {
    use mixdog_core_api::domain::login::LoginFlow;
    use mixdog_core_api::domain::login::LoginState;
    let dir = real_tempdir();
    let flow = login_for(login_shim(dir.path(), false));
    let first = flow.start().await.unwrap();
    loop {
        if matches!(next_state(first.as_ref()).await, LoginState::DeviceCode { .. }) {
            break;
        }
    }
    first.cancel();
    assert_eq!(first.state(), LoginState::Cancelled);
    assert_eq!(next_state(first.as_ref()).await, LoginState::Cancelled);
    let second = flow.start().await.unwrap();
    loop {
        if matches!(next_state(second.as_ref()).await, LoginState::DeviceCode { .. }) {
            break;
        }
    }
    let third = flow.start().await.unwrap();
    assert_eq!(second.state(), LoginState::Cancelled, "a fresh start supersedes the earlier flow");
    third.cancel();
}

/// Node's 45 s stall and 10 minute timers on Tokio's paused clock: a gh that prints no code fails the flow as stalled, and
/// one that shows its code but never ends fails it as timed out.
#[tokio::test(start_paused = true)]
async fn a_login_flow_that_stalls_or_overruns_fails_with_nodes_text() {
    use mixdog_core_api::domain::common::EventSource;
    use mixdog_core_api::domain::login::LoginFailure;
    use mixdog_core_api::domain::login::LoginFlow;
    use mixdog_core_api::domain::login::LoginState;
    use mixdog_core_api::domain::process::OutputStream;
    use mixdog_core_api::domain::process::ProcessError;
    use mixdog_core_api::domain::process::ProcessEvent;
    use mixdog_core_api::domain::process::ProcessInfo;
    use mixdog_core_api::domain::process::ProcessManager;
    use mixdog_core_api::domain::process::PtySize;
    use mixdog_core_api::domain::process::SpawnRequest;
    use mixdog_core_api::domain::process::SpawnedProcess;
    use mixdog_protocol::ProcessHandle;

    struct HangingEvents {
        initial: Option<Vec<u8>>,
        killed: std::sync::Arc<tokio::sync::Notify>,
    }

    #[async_trait::async_trait]
    impl EventSource<ProcessEvent> for HangingEvents {
        async fn next(&mut self) -> Option<ProcessEvent> {
            if let Some(bytes) = self.initial.take() {
                return Some(ProcessEvent::Output { seq: 0, stream: OutputStream::Stdout, bytes });
            }
            self.killed.notified().await;
            None
        }
    }

    struct HangingGh {
        initial: Option<Vec<u8>>,
        killed: std::sync::Arc<tokio::sync::Notify>,
        kill_count: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl ProcessManager for HangingGh {
        async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
            Ok(SpawnedProcess { handle: request.handle, pid: 1 })
        }
        fn subscribe_holding(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
            self.subscribe(handle, from_seq)
        }
        fn subscribe(&self, _handle: &ProcessHandle, _from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
            Ok(Box::new(HangingEvents { initial: self.initial.clone(), killed: self.killed.clone() }))
        }
        async fn write_stdin(&self, _handle: &ProcessHandle, _bytes: Vec<u8>) -> Result<(), ProcessError> {
            Ok(())
        }
        fn close_stdin(&self, _handle: &ProcessHandle) -> Result<(), ProcessError> {
            Ok(())
        }
        fn resize_pty(&self, _handle: &ProcessHandle, _size: PtySize) -> Result<(), ProcessError> {
            Ok(())
        }
        fn kill(&self, _handle: &ProcessHandle) -> Result<(), ProcessError> {
            self.kill_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.killed.notify_waiters();
            Ok(())
        }
        fn list(&self) -> Vec<ProcessInfo> {
            Vec::new()
        }
    }

    let failed = |message: &str| LoginState::Failed(LoginFailure::Failed { code: "timeout".into(), message: message.into() });
    let run_with = |initial: Option<&[u8]>| {
        let gh = std::sync::Arc::new(HangingGh {
            initial: initial.map(<[u8]>::to_vec),
            killed: std::sync::Arc::new(tokio::sync::Notify::new()),
            kill_count: std::sync::atomic::AtomicUsize::new(0),
        });
        let scm = Scm::with_gh(
            gh.clone(),
            mixdog_rt::testing::tokens().maintenance_io,
            std::env::temp_dir().join("mixdog-scm-login"),
            std::sync::Arc::new(AuthOk),
            std::sync::Arc::new(|| "gh".to_owned()),
        );
        (gh, scm.github_login())
    };

    let (silent, flow) = run_with(None);
    let session = flow.start().await.unwrap();
    let last = loop {
        let state = next_state(session.as_ref()).await;
        if state.is_terminal() {
            break state;
        }
    };
    assert_eq!(last, failed("GitHub sign-in did not start. Run `gh auth login` in a terminal instead."));
    assert_eq!(silent.kill_count.load(std::sync::atomic::Ordering::SeqCst), 1);

    let (overrun, flow) = run_with(Some(b"First copy your one-time code: ABCD-1234\nOpen https://github.com/login/device\n"));
    let session = flow.start().await.unwrap();
    let last = loop {
        let state = next_state(session.as_ref()).await;
        if state.is_terminal() {
            break state;
        }
    };
    assert_eq!(last, failed("Login timed out after 10 minutes."));
    assert_eq!(overrun.kill_count.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// An old gh (< 2.40) has no `--active`: the status check retries without it instead of reporting signed out.
#[tokio::test]
async fn an_old_gh_without_the_active_flag_is_still_signed_in() {
    struct OldGh;
    #[async_trait::async_trait]
    impl crate::gh::client::GhRunner for OldGh {
        async fn raw(
            &self,
            command: &crate::gh::commands::GhCommand,
            _cwd: &std::path::Path,
            _cancel: &CancellationToken,
        ) -> Result<crate::gh::client::GhOutput, crate::error::ScmFailure> {
            let has = |flag: &str| command.args.iter().any(|arg| arg == flag);
            Ok(if has("--version") {
                crate::gh::client::GhOutput { code: Some(0), stdout: "gh version 2.39.0 (2023-12-01)\n".into(), stderr: String::new() }
            } else if has("--active") {
                crate::gh::client::GhOutput { code: Some(1), stdout: String::new(), stderr: "unknown flag: --active\n".into() }
            } else {
                crate::gh::client::GhOutput { code: Some(0), stdout: "Logged in to github.com as octo (oauth_token)".into(), stderr: String::new() }
            })
        }
    }
    let scm = Scm::with_gh(
        TestProcesses::shared(),
        mixdog_rt::testing::tokens().maintenance_io,
        std::env::temp_dir().join("mixdog-scm-old-gh"),
        std::sync::Arc::new(OldGh),
        std::sync::Arc::new(|| "gh".to_owned()),
    );
    let status = scm.gh_status(&CancellationToken::new(), false).await.unwrap();
    assert_eq!(status["authenticated"], true);
    assert_eq!(status["login"], "octo");
}

struct OpenAdmission;
#[async_trait::async_trait]
impl crate::worktree::branches::FolderAdmission for OpenAdmission {
    async fn admit(&self, _folders: &[std::path::PathBuf], _removing: bool) -> Result<crate::worktree::branches::Admitted, crate::error::ScmFailure> {
        Ok(crate::worktree::branches::Admitted { retained_session_ids: Vec::new(), hold: None })
    }
}

#[tokio::test]
async fn the_branch_menu_checks_out_merges_and_deletes_through_one_guarded_path() {
    use crate::worktree::branches::CheckoutRequest;
    use crate::worktree::branches::ManageRequest;
    use crate::worktree::manager::Worktrees;
    let (_guard, repo, _head) = clean_fixture_repo();
    let data = real_tempdir();
    let worktrees = Worktrees::new(scm(), data.path().to_path_buf());
    let cancel = CancellationToken::new();

    // `feature` is free; check it out, then come back to main.
    let occupancy = worktrees.branch_occupancy(&repo, None, &cancel).await.unwrap();
    assert_eq!(occupancy["occupancy"][0]["kind"], "free");
    let checkout = |branch: &str, create: bool| CheckoutRequest {
        project_path: repo.clone(),
        branch: Some(branch.into()),
        create,
        remote: false,
        start_point: None,
        detach: None,
    };
    let created = worktrees.checkout_project_branch(checkout("topic", true), &cancel).await.unwrap();
    assert_eq!(created["changed"], true);
    std::fs::write(repo.join("t.txt"), "t\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "topic work"]);
    // A dirty tracked file refuses the switch with the project-dirty reason.
    std::fs::write(repo.join("a.txt"), "dirty\n").unwrap();
    let refused = worktrees.checkout_project_branch(checkout("main", false), &cancel).await.unwrap_err();
    assert_eq!(refused.code(), Some(crate::worktree::errors::WORKTREE_DIRTY));
    git(&repo, &["checkout", "--", "a.txt"]);
    worktrees.checkout_project_branch(checkout("main", false), &cancel).await.unwrap();

    // Merge topic into main through the guarded path; a stale commit is a revision conflict.
    let state = worktrees.inspect_project_branch(&repo, "topic", &cancel).await.unwrap();
    let request = ManageRequest {
        project_path: repo.clone(),
        branch: "topic".into(),
        action: "merge".into(),
        commit: state.commit.clone(),
        target: state.target.clone(),
        target_commit: state.target_commit.clone(),
        confirmed: true,
        force: false,
    };
    let stale = ManageRequest { commit: "0".repeat(40), ..request.clone() };
    let conflict = worktrees.manage_project_branch(stale, &OpenAdmission, &cancel).await.unwrap_err();
    assert_eq!(conflict.code(), Some(crate::worktree::errors::WORKTREE_REVISION_CONFLICT));
    let merged = worktrees.manage_project_branch(request, &OpenAdmission, &cancel).await.unwrap();
    assert_eq!(merged["merged"], true);

    // The merged branch deletes; the check happens against the commits the user saw.
    let state = worktrees.inspect_project_branch(&repo, "topic", &cancel).await.unwrap();
    let delete = ManageRequest {
        project_path: repo.clone(),
        branch: "topic".into(),
        action: "delete-branch".into(),
        commit: state.commit,
        target: state.target,
        target_commit: state.target_commit,
        confirmed: true,
        force: false,
    };
    let deleted = worktrees.manage_project_branch(delete, &OpenAdmission, &cancel).await.unwrap();
    assert_eq!(deleted["deleted"], true);
    assert!(git(&repo, &["branch", "--list", "topic"]).is_empty());
}

struct NoRetention;
impl crate::worktree::manager::Retention for NoRetention {
    fn owner_live(&self, _: &crate::worktree::registry::WorktreeRecord) -> bool {
        false
    }
    fn retained(&self, _: &crate::worktree::registry::WorktreeRecord) -> bool {
        false
    }
}

#[tokio::test]
async fn a_managed_worktree_is_created_refused_while_unmerged_then_merged_and_removed() {
    use crate::worktree::errors::WORKTREE_UNMERGED;
    use crate::worktree::manager::CreateRequest;
    use crate::worktree::manager::Worktrees;
    let (_guard, repo, _head) = clean_fixture_repo();
    let data = real_tempdir();
    let scm = scm();
    let worktrees = Worktrees::new(scm.clone(), data.path().to_path_buf());
    let cancel = CancellationToken::new();
    let request =
        CreateRequest { project_path: repo.clone(), session_id: "s1".into(), tx_id: "t1".into(), name_hint: "Add feature".into(), ..CreateRequest::default() };
    let made = worktrees.create(request.clone(), &cancel).await.unwrap();
    assert_eq!(made.id, "add-feature");
    assert_eq!(made.state, "ready");
    // The same transaction returns the same worktree.
    assert_eq!(worktrees.create(request, &cancel).await.unwrap().id, made.id);

    std::fs::write(std::path::Path::new(&made.path).join("w.txt"), "w\n").unwrap();
    let dirty = worktrees.remove(&made.id, false, Some("s1"), &cancel).await.unwrap_err();
    assert_eq!(dirty.code(), Some(crate::worktree::errors::WORKTREE_DIRTY));
    git(std::path::Path::new(&made.path), &["add", "-A"]);
    git(std::path::Path::new(&made.path), &["commit", "-q", "-m", "work"]);
    let unmerged = worktrees.remove(&made.id, false, Some("s1"), &cancel).await.unwrap_err();
    assert_eq!(unmerged.code(), Some(WORKTREE_UNMERGED));

    let merged = worktrees.merge(&made.id, Some("main"), true, &cancel).await.unwrap();
    assert!(merged.merged && merged.conflicts.is_none());
    assert!(worktrees.merge(&made.id, Some("main"), false, &cancel).await.is_err());
    let rows = worktrees.list(None, &NoRetention, &cancel).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["mergeTarget"], "main");
    let removed = worktrees.remove(&made.id, false, Some("s1"), &cancel).await.unwrap();
    assert_eq!(removed["removed"], true);
    assert_eq!(removed["branchDeleted"], true);
    assert!(!std::path::Path::new(&made.path).exists());
    assert!(worktrees.list(None, &NoRetention, &cancel).await.unwrap().is_empty());
}

/// A store over a clean repository, holding one ready worktree for each `(session, name)`.
pub(crate) async fn managed_worktrees<const N: usize>(
    owners: [(&str, &str); N],
) -> (
    tempfile::TempDir,
    tempfile::TempDir,
    std::path::PathBuf,
    crate::worktree::manager::Worktrees,
    [crate::worktree::registry::WorktreeRecord; N],
    CancellationToken,
) {
    use crate::worktree::manager::Worktrees;
    let (guard, repo, _head) = clean_fixture_repo();
    let data = real_tempdir();
    if N > 0 {
        copy_managed(&managed_template(&owners), &repo, data.path());
    }
    let worktrees = Worktrees::new(scm(), data.path().to_path_buf());
    let cancel = CancellationToken::new();
    let mut made = Vec::new();
    for (_, name) in owners {
        made.push(worktrees.record(&cancel, name).await.unwrap().unwrap());
    }
    (guard, data, repo, worktrees, made.try_into().unwrap(), cancel)
}

/// `repo` and `data` as the engine leaves them once it made a worktree for each of `owners`, about ten git processes each.
fn managed_template(owners: &[(&str, &str)]) -> std::path::PathBuf {
    use crate::worktree::manager::CreateRequest;
    use crate::worktree::manager::Worktrees;
    let name = owners.iter().fold("managed".to_owned(), |all, (session, name)| format!("{all}-{session}-{name}"));
    cached_template(&name, "made-at", |root| {
        let make = async {
            let (repo, data) = (root.join("repo"), root.join("data"));
            let clean = clean_template_repo().join("repo");
            copy_tree(&clean, &repo);
            refresh_copied_index(&repo.join(".git/index"), &clean, &repo);
            let worktrees = Worktrees::new(scm(), data);
            for (session, name) in owners {
                let request = CreateRequest {
                    project_path: repo.clone(),
                    session_id: (*session).into(),
                    tx_id: format!("t-{name}"),
                    name_hint: (*name).into(),
                    ..CreateRequest::default()
                };
                assert_eq!(worktrees.create(request, &CancellationToken::new()).await.unwrap().id, *name);
            }
        };
        // The build is synchronous and the test that needs it already runs on a runtime.
        std::thread::scope(|scope| {
            scope.spawn(|| tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(make)).join().unwrap();
        });
        std::fs::write(root.join("made-at"), root.to_str().unwrap()).unwrap();
    })
}

/// Puts the worktrees of `template` into `repo`, a copy of the same repository, and the empty data folder `data`: every path git
/// and the registry keep names the new places, and the worktrees are as new as the copy.
fn copy_managed(template: &std::path::Path, repo: &std::path::Path, data: &std::path::Path) {
    use crate::worktree::names::managed_root;
    use crate::worktree::registry::STORE_DIR;
    let made_at = std::path::PathBuf::from(std::fs::read_to_string(template.join("made-at")).unwrap());
    let (old_repo, old_data) = (made_at.join("repo"), made_at.join("data"));
    let (old_root, new_root) = (managed_root(&old_data, &old_repo.join(".git")), managed_root(data, &repo.join(".git")));
    let moved = |text: &str| {
        [(&old_root, new_root.as_path()), (&old_repo, repo)].into_iter().fold(text.to_owned(), |text, (old, new)| {
            let (old, new) = (old.to_str().unwrap(), new.to_str().unwrap());
            text.replace(old, new).replace(&old.replace('\\', "/"), &new.replace('\\', "/"))
        })
    };
    let rewrite = |file: &Path| std::fs::write(file, moved(&std::fs::read_to_string(file).unwrap())).unwrap();

    std::fs::remove_dir_all(repo).unwrap();
    copy_tree(&template.join("repo"), repo);
    refresh_copied_index(&repo.join(".git/index"), &template.join("repo"), repo);
    copy_tree(&template.join("data"), data);
    let copied_root = data.join(old_root.strip_prefix(&old_data).unwrap());
    if copied_root != new_root {
        std::fs::rename(&copied_root, &new_root).unwrap();
    }
    for admin in std::fs::read_dir(repo.join(".git/worktrees")).unwrap() {
        let admin = admin.unwrap();
        rewrite(&admin.path().join("gitdir"));
        rewrite(&admin.path().join("locked"));
        let checkout = new_root.join(admin.file_name());
        rewrite(&checkout.join(".git"));
        let template_checkout = template.join("data").join(old_root.strip_prefix(&old_data).unwrap()).join(admin.file_name());
        refresh_copied_index(&admin.path().join("index"), &template_checkout, &checkout);
    }
    for file in ["registry.json", "registry.json.bak"] {
        let file = data.join(STORE_DIR).join(file);
        let Ok(text) = std::fs::read(&file) else { continue };
        let mut document: Value = serde_json::from_slice(&text).unwrap();
        for entry in document["entries"].as_object_mut().unwrap().values_mut() {
            relocate(entry, &moved);
            entry["createdAt"] = crate::worktree::now_ms().into();
        }
        std::fs::write(file, document.to_string()).unwrap();
    }
}

fn relocate(value: &mut Value, moved: &dyn Fn(&str) -> String) {
    match value {
        Value::String(text) => *text = moved(text),
        Value::Array(items) => items.iter_mut().for_each(|item| relocate(item, moved)),
        Value::Object(map) => map.values_mut().for_each(|item| relocate(item, moved)),
        _ => {}
    }
}

pub(crate) const FIRST: (&str, &str) = ("s1", "first");
pub(crate) const SECOND: (&str, &str) = ("s2", "second");

#[tokio::test]
async fn a_removal_is_decided_then_finished_and_keeps_work_reachable() {
    use crate::worktree::removal::RemoveRequest;
    let (_guard, _data, repo, worktrees, [first], cancel) = managed_worktrees([FIRST]).await;
    let path = std::path::Path::new(&first.path);
    std::fs::write(path.join("w.txt"), "w\n").unwrap();
    git(path, &["add", "-A"]);
    git(path, &["commit", "-q", "-m", "work"]);
    let commit = rev(path, "HEAD");
    // Forced removal drops unmerged work: the branch stays reachable by a recovery ref.
    let request = RemoveRequest { entry_id: first.id.clone(), force: true, session_id: Some("s1".into()), ..RemoveRequest::default() };
    let out = worktrees.remove_managed(request, &cancel).await.unwrap();
    assert_eq!(out["removed"], true);
    assert!(!path.exists());
    assert!(worktrees.record(&cancel, &first.id).await.unwrap().is_none());
    let reachable = git(&repo, &["for-each-ref", "--contains", &commit, "--format=%(refname)"]);
    assert!(!reachable.is_empty(), "the removed work stays reachable");
}

#[tokio::test]
async fn a_store_spelled_through_a_link_removes_its_worktree_and_git_registration() {
    use crate::worktree::manager::CreateRequest;
    use crate::worktree::manager::Worktrees;
    let (_guard, repo, _head) = clean_fixture_repo();
    // The data dir is a link (a junction on Windows) to the real folder: git records real paths.
    let data = real_tempdir();
    let (real, linked) = (data.path().join("real"), data.path().join("linked"));
    std::fs::create_dir_all(&real).unwrap();
    link_dir(&real, &linked);
    let worktrees = Worktrees::new(scm(), linked.clone());
    let cancel = CancellationToken::new();
    let request =
        CreateRequest { project_path: repo.clone(), session_id: "s1".into(), tx_id: "t-link".into(), name_hint: "through".into(), ..CreateRequest::default() };
    let made = worktrees.create(request, &cancel).await.unwrap();
    assert!(Path::new(&made.path).starts_with(&linked), "{}", made.path);
    let removed = worktrees.remove(&made.id, true, Some("s1"), &cancel).await.unwrap();
    assert_eq!(removed["removed"], true, "{removed}");
    assert!(!Path::new(&made.path).exists());
    let listed = git(&repo, &["worktree", "list", "--porcelain"]);
    assert_eq!(listed.lines().filter(|line| line.starts_with("worktree ")).count(), 1, "{listed}");
}

#[tokio::test]
async fn a_reconcile_removes_clean_unretained_work_keeps_the_rest_and_resumes_a_decided_deletion() {
    use crate::worktree::reconcile::ReconcileOptions;
    let (_guard, _data, _repo, worktrees, [first, second], cancel) = managed_worktrees([FIRST, SECOND]).await;
    // `second` has an uncommitted file; `first` is clean and merged.
    std::fs::write(std::path::Path::new(&second.path).join("dirty.txt"), "d\n").unwrap();
    // The final status check is time-bounded and a check that runs out is `busy` by design; this
    // test is about what reconcile decides, so the bound is lifted and a slow `git status` on a
    // loaded machine cannot turn the clean worktree into a `busy` one.
    let options = ReconcileOptions { remove_orphans: true, final_check_timeout: std::time::Duration::from_secs(3600), ..ReconcileOptions::default() };
    let (ids, _) = worktrees.preview_cleanup(&options, &cancel).await.unwrap();
    assert_eq!(ids.len(), 2, "the preview does not verify: both are candidates");
    let report = worktrees.reconcile(&options, &cancel).await.unwrap();
    assert_eq!(report.removed, [first.id.clone()], "{report:?}");
    assert!(report.kept.iter().any(|k| k["id"] == second.id.as_str() && k["reason"] == "dirty"), "{:?}", report.kept);
    assert!(std::path::Path::new(&second.path).exists());
    // A retained session keeps its clean worktree.
    std::fs::remove_file(std::path::Path::new(&second.path).join("dirty.txt")).unwrap();
    let mut retained = options.clone();
    retained.retained = ["s2".to_owned()].into();
    assert!(worktrees.reconcile(&retained, &cancel).await.unwrap().removed.is_empty());
    // A decided deletion that was interrupted is resumed by any pass.
    let mut record = worktrees.record(&cancel, &second.id).await.unwrap().unwrap();
    record.state = "deleting".into();
    record.extra.insert("deleting".into(), serde_json::json!({ "force": false, "remaining": [] }));
    worktrees.put_record(&cancel, record).await.unwrap();
    let resumed = worktrees.reconcile(&ReconcileOptions::default(), &cancel).await.unwrap();
    assert_eq!(resumed.removed, [second.id.clone()]);
    assert!(!std::path::Path::new(&second.path).exists());
}

struct Sessions {
    stored: std::collections::HashSet<String>,
    jobs: Vec<crate::worktree::maintenance::ShellJob>,
}

#[async_trait::async_trait]
impl crate::worktree::maintenance::SessionSource for Sessions {
    async fn stored_session_ids(&self) -> Result<std::collections::HashSet<String>, crate::error::ScmFailure> {
        Ok(self.stored.clone())
    }
    async fn favorites(&self) -> Option<std::collections::HashSet<String>> {
        Some(Default::default())
    }
    async fn archived(&self) -> Option<std::collections::HashSet<String>> {
        None
    }
    async fn activity(&self, _: &[String]) -> std::collections::HashMap<String, crate::worktree::maintenance::SessionActivity> {
        Default::default()
    }
    async fn running_jobs(&self) -> Result<Vec<crate::worktree::maintenance::ShellJob>, crate::error::ScmFailure> {
        Ok(self.jobs.clone())
    }
}

/// A session layer whose every read is counted: the preview of a repository with no managed worktree must not scan it.
struct CountedSessions(std::sync::atomic::AtomicUsize);

impl CountedSessions {
    fn touch(&self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait::async_trait]
impl crate::worktree::maintenance::SessionSource for CountedSessions {
    async fn stored_session_ids(&self) -> Result<std::collections::HashSet<String>, crate::error::ScmFailure> {
        self.touch();
        Ok(Default::default())
    }
    async fn favorites(&self) -> Option<std::collections::HashSet<String>> {
        self.touch();
        Some(Default::default())
    }
    async fn archived(&self) -> Option<std::collections::HashSet<String>> {
        self.touch();
        None
    }
    async fn activity(&self, _: &[String]) -> std::collections::HashMap<String, crate::worktree::maintenance::SessionActivity> {
        self.touch();
        Default::default()
    }
    async fn running_jobs(&self) -> Result<Vec<crate::worktree::maintenance::ShellJob>, crate::error::ScmFailure> {
        self.touch();
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn the_preview_of_a_repository_without_managed_worktrees_reads_no_session() {
    use crate::worktree::maintenance::CleanupOptions;
    use crate::worktree::maintenance::SessionSource;
    use crate::worktree::settings::WorktreeSettings;
    let (_guard, _data, _repo, worktrees, [entry], cancel) = managed_worktrees([FIRST]).await;
    let counted = std::sync::Arc::new(CountedSessions(Default::default()));
    let sessions: std::sync::Arc<dyn SessionSource> = counted.clone();
    let elsewhere = CleanupOptions {
        settings: Some(WorktreeSettings::default()),
        repo_common_dir: Some("/no/managed/worktrees/here/.git".to_owned()),
        ..CleanupOptions::default()
    };
    let (ids, stale) = worktrees.preview_worktree_cleanup(&sessions, &elsewhere, &cancel).await.unwrap();
    assert!(ids.is_empty() && stale.is_empty());
    assert_eq!(counted.0.load(std::sync::atomic::Ordering::SeqCst), 0, "no session layer read for a repository with no record");
    // The repository that does have records is still read.
    let own = CleanupOptions { repo_common_dir: Some(entry.repo_common_dir.clone()), ..elsewhere };
    worktrees.preview_worktree_cleanup(&sessions, &own, &cancel).await.unwrap();
    assert!(counted.0.load(std::sync::atomic::Ordering::SeqCst) > 0);
}

#[tokio::test]
async fn the_cleanup_pass_removes_unretained_work_but_not_what_a_job_or_a_stored_session_keeps() {
    use crate::worktree::maintenance::CleanupOptions;
    use crate::worktree::maintenance::SessionSource;
    use crate::worktree::maintenance::ShellJob;
    use crate::worktree::settings::WorktreeSettings;
    let (_guard, data, _repo, worktrees, [first, second], cancel) = managed_worktrees([FIRST, SECOND]).await;
    // The notice before the first removal was given long ago.
    std::fs::write(data.path().join("worktrees-v1/first-cleanup.json"), r#"{"toldAt":0}"#).unwrap();
    let off = CleanupOptions { settings: Some(WorktreeSettings { auto_cleanup: false, ..WorktreeSettings::default() }), ..CleanupOptions::default() };
    // The final status check is bounded and a check that runs out is `busy`; the bound is lifted
    // so a slow `git status` on a loaded machine cannot turn the removal below into a `busy` keep.
    let on = CleanupOptions {
        settings: Some(WorktreeSettings::default()),
        final_check_timeout: Some(std::time::Duration::from_secs(3600)),
        ..CleanupOptions::default()
    };
    let sessions: std::sync::Arc<dyn SessionSource> = std::sync::Arc::new(Sessions {
        stored: ["s1".to_owned()].into(),
        jobs: vec![ShellJob { cwd: Some(format!("{}/sub", second.path)), owner_session_id: None }],
    });
    // Off: the bookkeeping pass only, nothing selected or removed.
    let report = worktrees.run_worktree_cleanup(&sessions, &off, &cancel).await.unwrap();
    assert_eq!(report["removed"], serde_json::json!([]));
    assert_eq!(report["selected"], serde_json::json!([]));
    // The creating process holds an owner lease; these sessions' runtime has ended.
    for record in [&first, &second] {
        worktrees.remove_owner_lease(record, &cancel).await.unwrap();
    }
    // A job running in a folder makes its owner live, so the preview skips that worktree; with
    // the job gone it names the unretained one (nothing is verified).
    let (ids, _) = worktrees.preview_worktree_cleanup(&sessions, &on, &cancel).await.unwrap();
    assert!(ids.is_empty(), "{ids:?}");
    let idle: std::sync::Arc<dyn SessionSource> = std::sync::Arc::new(Sessions { stored: ["s1".to_owned()].into(), jobs: Vec::new() });
    let (ids, _) = worktrees.preview_worktree_cleanup(&idle, &on, &cancel).await.unwrap();
    assert_eq!(ids, [second.id.clone()]);
    // On: `first` belongs to a stored session and stays; `second` has a job running in it.
    let report = worktrees.run_worktree_cleanup(&sessions, &on, &cancel).await.unwrap();
    assert_eq!(report["removed"], serde_json::json!([]), "{report}");
    assert!(std::path::Path::new(&second.path).exists() && std::path::Path::new(&first.path).exists());
    assert_eq!(report["limits"], "applied");
    // Once the job ends the unretained worktree goes.
    let report = worktrees.run_worktree_cleanup(&idle, &on, &cancel).await.unwrap();
    assert_eq!(report["removed"], serde_json::json!([second.id]), "{report}");
    assert!(!std::path::Path::new(&second.path).exists());
}

#[tokio::test]
async fn a_registered_recovery_store_keeps_its_worktree_through_a_restart_until_the_host_discards_it() {
    use crate::worktree::housekeeping::RecoveryAction;
    use crate::worktree::maintenance::CleanupOptions;
    use crate::worktree::maintenance::SessionSource;
    use sha2::Digest;
    let (_guard, data, _repo, worktrees, [entry], cancel) = managed_worktrees([FIRST]).await;
    worktrees.remove_owner_lease(&entry, &cancel).await.unwrap();
    let checkout = std::path::Path::new(&entry.path);
    let digest: String = sha2::Sha256::digest(checkout.to_string_lossy().as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    let directory = data.path().join("host").join("editor-recovery").join(digest);
    let retain = || async {
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("retained-record"), "do not delete").unwrap();
        Ok(())
    };
    worktrees.with_recovery_store(checkout, &directory, RecoveryAction::Inspect, retain, &cancel).await.unwrap();
    // A descriptor outside the scope rules is refused, not recorded.
    let stray = worktrees.with_recovery_store(checkout, data.path(), RecoveryAction::Inspect, || async { Ok(()) }, &cancel).await.unwrap_err();
    assert_eq!(stray.code(), Some(crate::worktree::errors::WORKTREE_FILE_RECOVERY));
    std::fs::write(data.path().join("worktrees-v1/first-cleanup.json"), r#"{"toldAt":0}"#).unwrap();
    // The restart pass finds no stored session for it, but the retained record stops the removal.
    let sessions: std::sync::Arc<dyn SessionSource> = std::sync::Arc::new(Sessions { stored: Default::default(), jobs: Vec::new() });
    let options = CleanupOptions { settings: Some(crate::worktree::settings::WorktreeSettings::default()), ..CleanupOptions::default() };
    let report = worktrees.run_worktree_cleanup(&sessions, &options, &cancel).await.unwrap();
    assert!(
        report["errors"].as_array().unwrap().iter().any(|e| e["id"] == entry.id.as_str() && e["error"].as_str().unwrap().contains("Retained file recovery")),
        "{report}"
    );
    assert!(checkout.exists());
    let forced = worktrees.remove(&entry.id, true, Some("s1"), &cancel).await.unwrap_err();
    assert_eq!(forced.code(), Some(crate::worktree::errors::WORKTREE_FILE_RECOVERY));
    // Once the host discarded its record the worktree is removable; the store itself stays.
    worktrees
        .with_recovery_store(
            checkout,
            &directory,
            RecoveryAction::Discard,
            || async { Ok(std::fs::remove_file(directory.join("retained-record")).unwrap()) },
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(worktrees.remove(&entry.id, true, Some("s1"), &cancel).await.unwrap()["removed"], true);
    assert!(directory.exists());
    // A checkout that is gone leaves its reserved namespace unusable for ordinary projects.
    let gone = worktrees.with_recovery_store(checkout, &directory, RecoveryAction::Write, || async { Ok(()) }, &cancel).await.unwrap_err();
    assert_eq!(gone.code(), Some(crate::worktree::errors::WORKTREE_MISSING));
    // An ordinary project outside the store just runs.
    worktrees.with_recovery_store(data.path(), &directory, RecoveryAction::Write, || async { Ok(()) }, &cancel).await.unwrap();
}

pub(crate) fn link_dir(target: &std::path::Path, link: &std::path::Path) {
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_dir(target, link).is_ok()
        || std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(target).output().is_ok_and(|o| o.status.success());
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(target, link).is_ok();
    assert!(made, "cannot link {link:?}");
}

#[tokio::test]
async fn a_recorded_link_in_a_snapshot_or_disposable_worktree_is_unlinked_and_its_target_survives() {
    let (_guard, data, repo, worktrees, [disposable], cancel) = managed_worktrees([FIRST]).await;
    let shared = data.path().join("main-node_modules");
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::write(shared.join("pkg.txt"), "kept\n").unwrap();
    // A disposable worktree with a linked shared folder Mixdog listed on its record.
    worktrees.mark_disposable(&disposable.id, true, &cancel).await.unwrap();
    link_dir(&shared, &std::path::Path::new(&disposable.path).join("node_modules"));
    worktrees.record_link(&disposable.id, "node_modules", &shared, "created", &cancel).await.unwrap();
    // A snapshot likewise.
    let snapshot = worktrees.create_worker_snapshot("worker-9", &repo, "HEAD", "tx-9", false, &cancel).await.unwrap();
    let snapshot_path = std::path::PathBuf::from(snapshot["path"].as_str().unwrap());
    link_dir(&shared, &snapshot_path.join("node_modules"));
    worktrees.record_link(snapshot["id"].as_str().unwrap(), "node_modules", &shared, "created", &cancel).await.unwrap();
    // A link outside the checkout cannot be recorded.
    assert_eq!(
        worktrees.record_link(&disposable.id, "../escape", &shared, "created", &cancel).await.unwrap_err().code(),
        Some(crate::worktree::errors::WORKTREE_PATH_UNSAFE)
    );

    let removed = worktrees.remove(&disposable.id, true, Some("s1"), &cancel).await.unwrap();
    assert_eq!(removed["removed"], true, "{removed}");
    assert!(!std::path::Path::new(&disposable.path).exists());
    let removed = worktrees.remove_snapshot(snapshot["id"].as_str().unwrap(), true, &cancel).await.unwrap();
    assert_eq!(removed["removed"], true, "{removed}");
    assert!(!snapshot_path.exists());
    assert_eq!(std::fs::read_to_string(shared.join("pkg.txt")).unwrap(), "kept\n", "the target is never touched");
}

#[tokio::test]
async fn a_snapshot_owned_by_another_session_is_refused_without_a_live_lease() {
    let (_guard, _data, project, worktrees, [], cancel) = managed_worktrees([]).await;
    let snapshot = worktrees.create_worker_snapshot("worker-1", &project, "HEAD", "tx-snap", false, &cancel).await.unwrap();
    let id = snapshot["id"].as_str().unwrap();
    let path = std::path::PathBuf::from(snapshot["path"].as_str().unwrap());
    // No command lease is held, yet another session is refused through every session-scoped entry point.
    for failure in [
        worktrees.remove_snapshot_for(id, true, Some("lead"), &cancel).await.unwrap_err(),
        worktrees.remove_by_path(&path, true, Some("lead"), &cancel).await.unwrap_err(),
        worktrees.remove(id, true, Some("lead"), &cancel).await.unwrap_err(),
    ] {
        assert_eq!(failure.code(), Some(crate::worktree::errors::WORKTREE_BUSY_JOBS));
        assert_eq!(failure.message(), Some("This snapshot belongs to another session's turn; it is removed when that turn ends, or by a prune."));
        match failure.detail() {
            Some(mixdog_protocol::DomainErrorDetail::WorktreeBusyJobs { reason, session_id, entry_id, .. }) => {
                assert_eq!(reason, "snapshot-held");
                assert_eq!(session_id.as_deref(), Some("worker-1"));
                assert_eq!(entry_id.as_deref(), Some(id));
            }
            other => panic!("unexpected detail: {other:?}"),
        }
    }
    assert!(path.exists(), "refused removals leave the snapshot intact");
    // The holder session itself can remove it once idle.
    let removed = worktrees.remove_snapshot_for(id, true, Some("worker-1"), &cancel).await.unwrap();
    assert_eq!(removed["removed"], true, "{removed}");
    assert!(!path.exists());
}

/// A checkout someone linked shared folders into by hand goes, and what the links lead to keeps every file.
#[tokio::test]
async fn a_checkout_linked_by_hand_goes_without_what_its_links_lead_to() {
    let (_guard, data, _repo, worktrees, [entry], cancel) = managed_worktrees([FIRST]).await;
    let (shared, checkout) = (data.path().join("main-node_modules"), std::path::PathBuf::from(&entry.path));
    std::fs::create_dir_all(shared.join("pkg")).unwrap();
    std::fs::write(shared.join("pkg/index.js"), "kept\n").unwrap();
    let nested = checkout.join("apps").join("desktop");
    std::fs::create_dir_all(&nested).unwrap();
    for parent in [&checkout, &nested] {
        link_dir(&shared, &parent.join("node_modules"));
    }
    let removed = worktrees.remove(&entry.id, true, Some("s1"), &cancel).await.unwrap();
    assert_eq!(removed["removed"], true, "{removed}");
    assert!(!checkout.exists());
    assert_eq!(std::fs::read_to_string(shared.join("pkg/index.js")).unwrap(), "kept\n");
}

#[tokio::test]
async fn an_unrecorded_link_is_unlinked_itself_and_the_removal_finishes() {
    let (_guard, data, _repo, worktrees, [entry], cancel) = managed_worktrees([FIRST]).await;
    let shared = data.path().join("elsewhere");
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::write(shared.join("pkg.txt"), "kept\n").unwrap();
    link_dir(&shared, &std::path::Path::new(&entry.path).join("deps"));
    let removed = worktrees.remove(&entry.id, true, Some("s1"), &cancel).await.unwrap();
    assert_eq!(removed["removed"], true, "{removed}");
    assert!(!std::path::Path::new(&entry.path).exists());
    assert!(worktrees.record(&cancel, &entry.id).await.unwrap().is_none(), "nothing is left deleting");
    assert_eq!(std::fs::read_to_string(shared.join("pkg.txt")).unwrap(), "kept\n");
}

#[tokio::test]
async fn a_deleted_session_loses_its_snapshots_even_with_no_owned_worktree_and_neighbours_keep_theirs() {
    let (_guard, _data, project, worktrees, [], cancel) = managed_worktrees([]).await;
    let mine = worktrees.create_worker_snapshot("gone", &project, "HEAD", "tx-a", false, &cancel).await.unwrap();
    let theirs = worktrees.create_worker_snapshot("neighbour", &project, "HEAD", "tx-b", false, &cancel).await.unwrap();
    let (mine, theirs) = (std::path::PathBuf::from(mine["path"].as_str().unwrap()), std::path::PathBuf::from(theirs["path"].as_str().unwrap()));
    // No owned worktree: nothing to report, but the snapshot goes.
    assert!(worktrees.cleanup_deleted_session_worktree("gone", &cancel).await.unwrap().is_none());
    assert!(!mine.exists());
    assert!(theirs.exists());
}

#[tokio::test]
async fn snapshots_go_before_the_owned_worktree_is_judged_and_a_kept_one_does_not_hold_them() {
    let (_guard, _data, project, worktrees, [owned], cancel) = managed_worktrees([SECOND]).await;
    let snapshot = worktrees.create_worker_snapshot("s2", &project, "HEAD", "tx-c", false, &cancel).await.unwrap();
    let snapshot = std::path::PathBuf::from(snapshot["path"].as_str().unwrap());
    std::fs::write(std::path::Path::new(&owned.path).join("dirty.txt"), "d\n").unwrap();
    let kept = worktrees.cleanup_deleted_session_worktree("s2", &cancel).await.unwrap().unwrap();
    assert_ne!(kept["removed"], true, "{kept}");
    assert!(std::path::Path::new(&owned.path).exists(), "dirty work is kept");
    assert!(!snapshot.exists(), "its snapshot is removed whatever the owned worktree does");
}

/// A session that shared a worktree under an earlier run of the core leaves it under this one: its reference and that
/// run's lease go with it, while a lease whose process still runs is another runtime's and stays.
#[tokio::test]
async fn a_shared_session_leaving_after_a_restart_drops_the_reference_its_earlier_run_left() {
    use crate::worktree::ownership::Owner;
    let (_guard, _data, _repo, worktrees, [entry], cancel) = managed_worktrees([FIRST]).await;
    let id = &entry.id;
    let mut ended =
        std::process::Command::new(if cfg!(windows) { "cmd" } else { "true" }).args(if cfg!(windows) { vec!["/c", "exit"] } else { vec![] }).spawn().unwrap();
    let dead_pid = ended.id();
    ended.wait().unwrap();
    let guest = |token: &str, pid: u32| Owner { session_id: "guest".into(), runtime_token: token.into(), pid: Some(pid) };

    worktrees.claim_owner(id, guest("earlier-run", std::process::id()), &cancel).await.unwrap();
    assert_eq!(worktrees.release_owner(id, guest("this-run", std::process::id()), true, &cancel).await.unwrap()["released"], false);
    assert_eq!(worktrees.record(&cancel, id).await.unwrap().unwrap().shared_session_ids, ["guest"], "a live runtime's lease is not this one's");

    worktrees.claim_owner(id, guest("earlier-run", dead_pid), &cancel).await.unwrap();
    assert_eq!(worktrees.release_owner(id, guest("this-run", std::process::id()), true, &cancel).await.unwrap()["released"], true);
    let after = worktrees.record(&cancel, id).await.unwrap().unwrap();
    assert!(after.shared_session_ids.is_empty());
    assert!(after.extra["sharedLeases"].get("guest").is_none());
    assert_eq!(after.owner_session_id.as_deref(), Some("s1"));
}

#[tokio::test]
async fn a_deleted_sessions_shared_references_are_forgotten_and_the_owners_are_not() {
    use crate::worktree::ownership::Owner;
    let (_guard, _data, _repo, worktrees, [entry], cancel) = managed_worktrees([FIRST]).await;
    let id = &entry.id;
    let guest = Owner { session_id: "guest".into(), runtime_token: "rt".into(), pid: None };
    worktrees.claim_owner(id, guest, &cancel).await.unwrap();
    let before = worktrees.all_records(&cancel).await.unwrap().into_iter().find(|r| r.id == *id).unwrap();
    assert_eq!(before.shared_session_ids, ["guest"]);
    assert!(before.extra["sharedLeases"].get("guest").is_some());
    // The guest owns no worktree of its own.
    assert!(worktrees.cleanup_deleted_session_worktree("guest", &cancel).await.unwrap().is_none());
    let after = worktrees.all_records(&cancel).await.unwrap().into_iter().find(|r| r.id == *id).unwrap();
    assert!(after.shared_session_ids.is_empty());
    assert!(after.extra["sharedLeases"].get("guest").is_none());
    assert_eq!(after.owner_session_id.as_deref(), Some("s1"));
    assert!(std::path::Path::new(&entry.path).exists());
}

#[tokio::test]
async fn a_deleted_sessions_worktree_is_removed_when_clean_and_kept_when_not() {
    let (_guard, _data, _repo, worktrees, [first, second], cancel) = managed_worktrees([FIRST, SECOND]).await;
    std::fs::write(std::path::Path::new(&second.path).join("dirty.txt"), "d\n").unwrap();
    let kept = worktrees.cleanup_deleted_session_worktree("s2", &cancel).await.unwrap().unwrap();
    assert_ne!(kept["removed"], true, "{kept}");
    assert!(std::path::Path::new(&second.path).exists());
    let gone = worktrees.cleanup_deleted_session_worktree("s1", &cancel).await.unwrap().unwrap();
    assert_eq!(gone["removed"], true, "{gone}");
    assert!(!std::path::Path::new(&first.path).exists());
    assert!(worktrees.cleanup_deleted_session_worktree("nobody", &cancel).await.unwrap().is_none());
}

#[tokio::test]
async fn the_list_carries_sizes_until_the_worktree_is_removed_and_measured_again_when_recreated() {
    let (_guard, _data, _repo, worktrees, [first, _second], cancel) = managed_worktrees([FIRST, SECOND]).await;
    let rows = worktrees.list_with_sizes(None, &NoRetention, &cancel).await.unwrap();
    assert!(rows.iter().all(|row| row["sizeBytes"].as_u64().is_some_and(|n| n > 0) && row["sizeComplete"] == true), "{rows:?}");
    worktrees.remove(&first.id, false, Some("s1"), &cancel).await.unwrap();
    let rows = worktrees.list_with_sizes(None, &NoRetention, &cancel).await.unwrap();
    assert_eq!(rows.len(), 1);
}

#[tokio::test]
async fn an_automatic_removal_that_finds_the_checkout_changed_keeps_it() {
    use crate::worktree::removal::Auto;
    use crate::worktree::removal::AutoOptions;
    use crate::worktree::removal::KeepReason;
    let (_guard, _data, _repo, worktrees, [entry], cancel) = managed_worktrees([FIRST]).await;
    let mut record = worktrees.record(&cancel, &entry.id).await.unwrap().unwrap();
    std::fs::write(std::path::Path::new(&record.path).join("late.txt"), "x\n").unwrap();
    match worktrees.remove_automatically(&mut record, &AutoOptions::default(), &cancel).await.unwrap() {
        Auto::Kept(kept) => assert_eq!(kept.reason, KeepReason::Dirty),
        Auto::Removed(_) => panic!("dirty work was removed"),
    }
    assert!(std::path::Path::new(&record.path).exists());
}

/// Node 2eaa9c6d7 (`removeAutomatically`): the registry record must be exactly the one that was checked. A claim, share,
/// mark or any other write made while the slow checks ran keeps the worktree, `changed`.
#[tokio::test]
async fn an_automatic_removal_keeps_a_worktree_whose_record_changed_meanwhile() {
    use crate::worktree::removal::Auto;
    use crate::worktree::removal::AutoOptions;
    use crate::worktree::removal::KeepReason;
    let (_guard, _data, _repo, worktrees, [entry], cancel) = managed_worktrees([FIRST]).await;
    // A final check that runs out is `busy` by design (its own test below); this test is about the
    // record check, so the bound is lifted and a slow `git status` on a loaded machine cannot turn
    // the removal of the current record into a `busy` keep.
    let options = AutoOptions { final_check_timeout: std::time::Duration::from_secs(3600), ..AutoOptions::default() };
    // The record as a pass read it, then a write to it (a mark) before the removal takes the lock.
    let mut stale = worktrees.record(&cancel, &entry.id).await.unwrap().unwrap();
    worktrees.mark_disposable(&entry.id, true, &cancel).await.unwrap();
    match worktrees.remove_automatically(&mut stale, &options, &cancel).await.unwrap() {
        Auto::Kept(kept) => assert_eq!(kept.reason, KeepReason::Changed, "{kept:?}"),
        Auto::Removed(_) => panic!("a worktree whose record changed was removed"),
    }
    assert!(std::path::Path::new(&stale.path).exists());
    assert!(worktrees.record(&cancel, &entry.id).await.unwrap().is_some());
    // The record as it is now is removed.
    let mut current = worktrees.record(&cancel, &entry.id).await.unwrap().unwrap();
    match worktrees.remove_automatically(&mut current, &options, &cancel).await.unwrap() {
        Auto::Removed(_) => {}
        Auto::Kept(kept) => panic!("the current record was kept: {kept:?}"),
    }
    assert!(!std::path::Path::new(&stale.path).exists());
}

/// Node 2eaa9c6d7 (`maintenance-lock.slow.test.mjs`): the slow checks run outside the repository lock, so a pass that keeps a
/// worktree never waits for the lock; only the removal itself takes it.
#[tokio::test]
async fn an_automatic_removal_runs_its_checks_outside_the_repository_lock() {
    use crate::worktree::removal::Auto;
    use crate::worktree::removal::AutoOptions;
    use crate::worktree::removal::KeepReason;
    let (_guard, _data, _repo, worktrees, [first, second], cancel) = managed_worktrees([FIRST, SECOND]).await;
    let mut dirty = worktrees.record(&cancel, &first.id).await.unwrap().unwrap();
    let mut clean = worktrees.record(&cancel, &second.id).await.unwrap().unwrap();
    std::fs::write(
        std::path::Path::new(&dirty.path).join("late.txt"),
        "x
",
    )
    .unwrap();
    let opened = worktrees.scm().open(std::path::Path::new(&dirty.project_path), &cancel).await.unwrap();
    let lock = opened.lock_repository().await.unwrap();
    // Kept on the checks alone: answered while another writer holds the lock.
    let options = AutoOptions::default();
    let kept = tokio::time::timeout(std::time::Duration::from_secs(60), worktrees.remove_automatically(&mut dirty, &options, &cancel))
        .await
        .expect("the checks do not wait for the lock")
        .unwrap();
    assert!(matches!(&kept, Auto::Kept(kept) if kept.reason == KeepReason::Dirty));
    // Clean and merged: the removal waits for the lock, and runs once it is free.
    let removal = worktrees.remove_automatically(&mut clean, &options, &cancel);
    tokio::pin!(removal);
    let wait = async {
        tokio::select! {
            _ = &mut removal => panic!("the removal itself takes the repository lock"),
            () = worktrees.scm().locks.wait_until_queued(&opened.identity.common_dir, 1) => {}
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(60), wait).await.expect("the removal never reached the repository lock");
    assert!(std::path::Path::new(&second.path).exists());
    drop(lock);
    assert!(matches!(removal.await.unwrap(), Auto::Removed(_)));
    assert!(!std::path::Path::new(&second.path).exists());
}

#[tokio::test]
async fn an_automatic_removal_whose_final_check_runs_out_of_time_is_kept_busy() {
    use crate::worktree::removal::Auto;
    use crate::worktree::removal::AutoOptions;
    use crate::worktree::removal::KeepReason;
    let (_guard, _data, _repo, worktrees, [entry], cancel) = managed_worktrees([FIRST]).await;
    let mut record = worktrees.record(&cancel, &entry.id).await.unwrap().unwrap();
    // A zero bound is spent before `git status` can answer: never read as clean.
    let options = AutoOptions { final_check_timeout: std::time::Duration::ZERO, ..AutoOptions::default() };
    match worktrees.remove_automatically(&mut record, &options, &cancel).await.unwrap() {
        Auto::Kept(kept) => assert_eq!(kept.reason, KeepReason::Busy),
        Auto::Removed(_) => panic!("a check that timed out was read as clean"),
    }
    assert!(std::path::Path::new(&record.path).exists());
}

/// An aged-out directory without an owner is removed too (Node ages the entry whatever its kind);
/// a directory is not aged by this test, so the cutoff is moved instead.
#[test]
fn an_ownerless_directory_ages_out_after_an_hour() {
    let root = real_tempdir();
    let path = root.path().join("mixdog-commit-nobody-1");
    std::fs::create_dir(&path).unwrap();
    let now = std::time::SystemTime::now();
    assert_eq!(crate::engine::sweep_dead_commit_scratch(root.path(), now), 0);
    assert_eq!(crate::engine::sweep_dead_commit_scratch(root.path(), now + std::time::Duration::from_secs(2 * 60 * 60)), 1);
    assert!(!path.exists());
}

/// A commit sweeps before it builds its own scratch, in the OS temp folder.
#[tokio::test]
async fn a_commit_sweeps_the_temp_folder_it_builds_in() {
    let scm = scm();
    assert_eq!(scm.commit_scratch_root(), std::env::temp_dir());
    let orphan = tempfile::Builder::new().prefix("mixdog-commit-2147483646-").tempdir_in(scm.commit_scratch_root()).unwrap();
    assert!(scm.sweep_commit_scratch(&CancellationToken::new()).await.unwrap() >= 1);
    assert!(!orphan.path().exists());
}
struct Recording {
    seen: std::sync::Mutex<Vec<crate::gh::commands::GhCommand>>,
}

#[async_trait::async_trait]
impl crate::gh::client::GhRunner for Recording {
    async fn raw(
        &self,
        command: &crate::gh::commands::GhCommand,
        _cwd: &std::path::Path,
        _cancel: &CancellationToken,
    ) -> Result<crate::gh::client::GhOutput, crate::error::ScmFailure> {
        self.seen.lock().unwrap().push(command.clone());
        let stdout = if command.args.first().map(String::as_str) == Some("repo") {
            r#"{"nameWithOwner":"owner/name"}"#.to_owned()
        } else if command.list {
            r#"[{"number":1,"state":"open","title":"fixture"}]"#.to_owned()
        } else {
            r#"{"number":1,"title":"fixture"}"#.to_owned()
        };
        Ok(crate::gh::client::GhOutput { code: Some(0), stdout, stderr: String::new() })
    }
}

#[tokio::test]
async fn a_status_read_does_not_wait_on_the_repository_write_lock() {
    let (_guard, repo, _head) = fixture_repo();
    let scm = scm();
    let cancel = CancellationToken::new();
    let open = scm.open(&repo, &cancel).await.unwrap();
    let held = open.lock_repository().await.unwrap();
    let read = mixdog_rt::time::timeout(std::time::Duration::from_secs(20), scm.git_status(&repo, &cancel)).await;
    assert!(read.expect("the read waited on the lock").is_ok());
    drop(held);
}

#[tokio::test]
async fn review_pages_come_from_the_cache_and_follow_the_work_tree() {
    use mixdog_core_api::domain::repo::Cached;
    use mixdog_core_api::domain::repo::RepoInspector;
    use mixdog_core_api::domain::repo::ReviewRequest;
    use mixdog_core_api::domain::repo::ReviewScope;
    let (_guard, repo, _head) = fixture_repo();
    let base = mixdog_core_api::domain::repo::ObjectId(rev(&repo, "HEAD"));
    let scm = scm();
    let cancel = CancellationToken::new();
    let reference = scm.open(&repo, &cancel).await.unwrap().repo_ref().unwrap();
    let request = ReviewRequest { repo: reference.clone(), scope: ReviewScope::Session { thread_id: mixdog_protocol::ThreadId::from("t") }, base };
    let summary = scm.inspector.review_summary(scm.lane, request.clone()).await.unwrap();
    let paths: Vec<_> = summary.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["a.txt", "new.txt", "src/b.mjs"]);
    match scm.inspector.review_page(&summary.key, Some("a.txt"), None).unwrap() {
        Cached::Ready(page) => assert!(page.patch.contains("+five"), "{}", page.patch),
        other => panic!("{other:?}"),
    }
    // A second summary of the same key is the cached one.
    let before = scm.inspector.flights_started();
    scm.inspector.review_summary(scm.lane, request).await.unwrap();
    assert_eq!(scm.inspector.flights_started(), before);
    // A key nobody computed is pending, never a wait.
    let mut other = summary.key.clone();
    other.worktree_token.push('x');
    assert!(matches!(scm.inspector.review_page(&other, None, None).unwrap(), Cached::Pending { .. }));
}
#[tokio::test]
async fn g10_a_replayed_day_has_no_periodic_review_reads_and_inspects_only_on_change() {
    use mixdog_core_api::domain::repo::Cached;
    use mixdog_core_api::domain::repo::RepoEvidence;
    use mixdog_core_api::domain::repo::RepoInspector;
    use mixdog_core_api::domain::repo::ReviewRequest;
    use mixdog_core_api::domain::repo::ReviewScope;
    #[derive(Clone, Copy)]
    enum Event {
        Edit(usize),
        Focus,
        TurnEnd,
        Idle,
    }
    let (_guard, repo, head) = fixture_repo();
    let base = mixdog_core_api::domain::repo::ObjectId(head);
    let scm = scm();
    let cancel = CancellationToken::new();
    let reference = scm.open(&repo, &cancel).await.unwrap().repo_ref().unwrap();
    let request = ReviewRequest { repo: reference.clone(), scope: ReviewScope::Session { thread_id: mixdog_protocol::ThreadId::from("day") }, base };

    // A deterministic replay: 3 edits, each followed by one round of events that change nothing.
    let mut trace = Vec::new();
    for edit in 0..3 {
        trace.push(Event::Edit(edit));
        for step in 0..4 {
            trace.push(match step % 4 {
                0 => Event::Focus,
                1 => Event::Idle,
                2 => Event::TurnEnd,
                _ => Event::Focus,
            });
        }
    }
    let edits = trace.iter().filter(|e| matches!(e, Event::Edit(_))).count() as u64;

    let (mut updates, mut reads) = (0u64, 0u64);
    let mut flights_before_noop;
    let first = scm.inspector.review_summary(scm.lane, request.clone()).await.unwrap();
    let mut last_key = Some(first.key.clone());
    for event in &trace {
        flights_before_noop = scm.inspector.flights_started();
        match event {
            Event::Edit(n) => {
                std::fs::write(repo.join("a.txt"), format!("edit {n}\n")).unwrap();
                scm.inspector.evidence(&reference, RepoEvidence::WorkTree);
            }
            // Nothing changed: the publish after the event is served from the cache.
            Event::Focus | Event::Idle | Event::TurnEnd => {}
        }
        let summary = scm.inspector.review_summary(scm.lane, request.clone()).await.unwrap();
        if !matches!(event, Event::Edit(_)) {
            assert_eq!(scm.inspector.flights_started(), flights_before_noop, "an event that changed nothing inspected the repository");
        }
        if last_key.as_ref() != Some(&summary.key) {
            updates += 1;
            last_key = Some(summary.key.clone());
            // The client's one read for this update is a cache hit.
            match scm.inspector.review_page(&summary.key, Some("a.txt"), None).unwrap() {
                Cached::Ready(_) => reads += 1,
                other => panic!("{other:?}"),
            }
        }
    }
    assert_eq!(updates, edits, "every edit published exactly one new review key");
    assert!(reads <= updates, "reads {reads} exceed updates {updates}");
    assert!(scm.inspector.flights_started() <= edits + 1, "{} inspections for {edits} edits", scm.inspector.flights_started());
}

#[tokio::test]
async fn a_worker_snapshot_is_held_by_a_lease_and_removed_when_its_turn_settles() {
    use crate::worktree::manager::Worktrees;
    let (_guard, repo, _head) = clean_fixture_repo();
    let data = real_tempdir();
    let worktrees = Worktrees::new(scm(), data.path().to_path_buf());
    let cancel = CancellationToken::new();
    let entry = worktrees.create_worker_snapshot("worker-1", &repo, "HEAD", "tx-1", false, &cancel).await.unwrap();
    let path = std::path::PathBuf::from(entry["path"].as_str().unwrap());
    assert!(path.join("a.txt").exists());
    let ledger = worktrees.ledger();
    assert_eq!(ledger.containing(&path.join("src")).unwrap().0, entry["id"]);
    let lease = ledger.admit(&path).unwrap();
    let kept = worktrees.release_worker_snapshots("worker-1", Some(1), &cancel).await.unwrap();
    assert_eq!(kept["removed"], serde_json::json!([]));
    assert_eq!(kept["kept"][0]["reason"], "in-use");
    drop(lease);
    assert!(path.exists());
    // The turn was consumed by the release; the prune takes what is left.
    let rows = worktrees.list(None, &NoRetention, &cancel).await.unwrap();
    assert_eq!(rows.len(), 1);
    worktrees.remove_snapshot(entry["id"].as_str().unwrap(), true, &cancel).await.unwrap();
    assert!(!path.exists());
}

/// A probe that never ran is an error; it is not the answer "not a repository".
#[tokio::test(flavor = "current_thread")]
async fn is_repository_reports_a_probe_that_never_ran() {
    let folder = std::env::temp_dir().join(format!("mixdog-scm-no-repo-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (scm, cancel) = (scm(), CancellationToken::new());
    assert!(!scm.is_repository(&folder, &cancel).await.unwrap());
    let _refused = mixdog_rt::testing::refuse_jobs_on_this_thread();
    assert!(scm.is_repository(&folder, &cancel).await.is_err());
}

#[tokio::test]
async fn a_failed_creation_is_rolled_back_whole_and_its_own_failure_is_the_one_surfaced() {
    use crate::worktree::manager::CreateRequest;
    use crate::worktree::manager::Worktrees;
    let (_guard, repo, _head) = fixture_repo();
    let data = real_tempdir();
    let cancel = CancellationToken::new();
    let worktrees = Worktrees::new(scm(), data.path().to_path_buf());
    // The owner-lease directory is a file: the creation fails after the checkout, its lock and
    // (no carry) before anything else, so the rollback has a checkout, a lock and a branch to undo.
    let facts = worktrees.inspect_repo(&repo, &cancel).await.unwrap();
    let root = crate::worktree::names::managed_root(data.path(), &facts.common_dir);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join(".owners"), "in the way").unwrap();
    let request = CreateRequest {
        project_path: repo.clone(),
        session_id: "s1".into(),
        runtime_token: "rt".into(),
        tx_id: "t1".into(),
        name_hint: "doomed".into(),
        ..CreateRequest::default()
    };
    let failure = worktrees.create_full(request, &cancel).await.unwrap_err();
    assert!(!failure.to_string().is_empty());
    assert_eq!(git(&repo, &["branch", "--list", "mixdog/*"]), "", "the branch the creation made went with it");
    assert_eq!(git(&repo, &["worktree", "list", "--porcelain"]).matches("worktree ").count(), 1, "only the main checkout is left");
    assert!(!root.join("doomed").exists());
    assert!(worktrees.list(None, &NoRetention, &cancel).await.unwrap().is_empty(), "the record is gone");
}

/// Another process taking the worktree folder after the name was reserved and before git's checkout
/// add (the first `n` adds find it taken), over the real process manager.
struct TakesTheFolder {
    inner: std::sync::Arc<dyn mixdog_core_api::domain::process::ProcessManager>,
    left: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl mixdog_core_api::domain::process::ProcessManager for TakesTheFolder {
    async fn spawn(
        &self,
        request: mixdog_core_api::domain::process::SpawnRequest,
    ) -> Result<mixdog_core_api::domain::process::SpawnedProcess, mixdog_core_api::domain::process::ProcessError> {
        use std::sync::atomic::Ordering::SeqCst;
        if let mixdog_core_api::domain::process::CommandSpec::Argv { args, .. } = &request.command
            && let Some(add) = args.windows(2).position(|pair| pair[0] == "worktree" && pair[1] == "add")
            && self.left.try_update(SeqCst, SeqCst, |n| n.checked_sub(1)).is_ok()
        {
            let rest = &args[add + 2..];
            let target = if rest.first().map(String::as_str) == Some("-b") { &rest[2] } else { &rest[0] };
            std::fs::create_dir_all(target).unwrap();
            std::fs::write(Path::new(target).join("taken-by-another-process.txt"), "x").unwrap();
        }
        self.inner.spawn(request).await
    }
    fn subscribe(
        &self,
        handle: &mixdog_protocol::ProcessHandle,
        from_seq: Option<u64>,
    ) -> Result<
        Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
        mixdog_core_api::domain::process::ProcessError,
    > {
        self.inner.subscribe(handle, from_seq)
    }
    fn subscribe_holding(
        &self,
        handle: &mixdog_protocol::ProcessHandle,
        from_seq: Option<u64>,
    ) -> Result<
        Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
        mixdog_core_api::domain::process::ProcessError,
    > {
        self.inner.subscribe_holding(handle, from_seq)
    }
    async fn write_stdin(&self, handle: &mixdog_protocol::ProcessHandle, bytes: Vec<u8>) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        self.inner.write_stdin(handle, bytes).await
    }
    fn close_stdin(&self, handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        self.inner.close_stdin(handle)
    }
    fn resize_pty(
        &self,
        handle: &mixdog_protocol::ProcessHandle,
        size: mixdog_core_api::domain::process::PtySize,
    ) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        self.inner.resize_pty(handle, size)
    }
    fn kill(&self, handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        self.inner.kill(handle)
    }
    fn list(&self) -> Vec<mixdog_core_api::domain::process::ProcessInfo> {
        self.inner.list()
    }
}

struct MixdogPrefix;
#[async_trait::async_trait]
impl crate::worktree::settings::SettingsSource for MixdogPrefix {
    async fn worktree_settings(&self) -> crate::worktree::settings::WorktreeSettings {
        crate::worktree::settings::WorktreeSettings { branch_prefix: "mixdog/".into(), ..Default::default() }
    }
}

/// What Node's `createManagedWorktree` leaves behind when the folder was taken after the name was
/// reserved (`record-worktree-add-retry.mjs`: the real manager over a real repository).
async fn taken_folder_outcome(clashes: usize, branch: Option<&str>) -> Value {
    use crate::worktree::manager::CreateRequest;
    use crate::worktree::manager::Worktrees;
    let (_guard, repo, _head) = fixture_repo();
    // Node's recorder repository has only `main`; this fixture also carries a `feature` branch, which
    // makes `feature/login` an impossible ref (a branch is a file where a directory is needed), so git
    // would refuse before making it and the golden's leftover branch could never appear.
    git(&repo, &["branch", "-D", "feature"]);
    let data = real_tempdir();
    let cancel = CancellationToken::new();
    let processes = std::sync::Arc::new(TakesTheFolder { inner: TestProcesses::shared(), left: clashes.into() });
    let scm = Scm::new(processes, mixdog_rt::testing::tokens().maintenance_io, engine_scratch());
    let worktrees = Worktrees::new(scm, data.path().to_path_buf()).with_settings(std::sync::Arc::new(MixdogPrefix));
    let request = CreateRequest {
        project_path: repo.clone(),
        session_id: "s1".into(),
        runtime_token: "rt".into(),
        tx_id: "t1".into(),
        name_hint: "Fix the login page".into(),
        branch: branch.map(str::to_owned),
        ..CreateRequest::default()
    };
    let outcome = match worktrees.create_full(request, &cancel).await {
        Ok(created) => serde_json::json!({ "created": true, "id": created.record.id, "branch": created.record.branch, "state": created.record.state }),
        Err(failure) => {
            let text = failure.to_string().to_lowercase();
            serde_json::json!({ "created": false, "alreadyExists": text.contains("already exists") || text.contains("exists; cannot create") })
        }
    };
    let branches: Vec<String> =
        git(&repo, &["for-each-ref", "--format=%(refname:short)", "refs/heads/feature/", "refs/heads/mixdog/"]).lines().map(str::to_owned).collect();
    let mut ids: Vec<String> = worktrees.list(None, &NoRetention, &cancel).await.unwrap().iter().map(|row| row["id"].as_str().unwrap().to_owned()).collect();
    ids.sort();
    serde_json::json!({
        "outcome": outcome,
        "branches": branches,
        "registryIds": ids,
        "worktrees": git(&repo, &["worktree", "list", "--porcelain"]).lines().filter(|line| line.starts_with("worktree ")).count(),
    })
}

/// Node's `inspectRepo` refusal (`record-worktree-inspect-repo.mjs`) as the window gets it: code, text and details, the
/// folder's path written `<folder>`.
async fn inspect_refusal(folder: &Path) -> Value {
    use crate::worktree::manager::Worktrees;
    let data = real_tempdir();
    let worktrees = Worktrees::new(scm(), data.path().to_path_buf());
    let failure = worktrees.inspect_repo(folder, &CancellationToken::new()).await.unwrap_err();
    let mixdog_core_api::CoreError::DomainError { code, message, detail, .. } = mixdog_core_api::CoreError::from(failure) else { panic!("not a domain error") };
    let mut details = serde_json::to_value(detail).unwrap();
    if let Some(fields) = details.as_object_mut() {
        fields.shift_remove("type");
        fields.retain(|_, value| !value.is_null());
        if fields.get("projectPath").and_then(Value::as_str) == Some(folder.to_string_lossy().as_ref()) {
            fields.insert("projectPath".into(), "<folder>".into());
        }
    }
    serde_json::json!({ "code": code, "message": message, "details": details })
}

#[tokio::test]
async fn a_repository_review_names_the_default_branch_it_diffs_against() {
    let (_guard, repo, _head) = clean_fixture_repo();
    let scm = scm();
    let (name, point) = crate::inspect::review::repo_base(&scm.git, &CancellationToken::new(), &repo, "branch").await.unwrap();
    assert_eq!(name, "main");
    assert_eq!(point.0, rev(&repo, "HEAD"));
    let (uncommitted, _) = crate::inspect::review::repo_base(&scm.git, &CancellationToken::new(), &repo, "uncommitted").await.unwrap();
    assert_eq!(uncommitted, "HEAD");
}
#[tokio::test]
async fn a_status_that_skips_line_stats_has_no_counts_and_leaves_the_counted_scan_alone() {
    let (_guard, repo, _head) = fixture_repo();
    let scm = scm();
    let cancel = CancellationToken::new();
    let skipped = scm.git_status_counting(&repo, &cancel, false, false).await.unwrap();
    let files = skipped["files"].as_array().unwrap();
    assert!(!files.is_empty());
    assert!(files.iter().all(|file| file["additions"] == 0 && file["deletions"] == 0));
    let counted = scm.git_status_counting(&repo, &cancel, true, false).await.unwrap();
    assert!(counted["files"].as_array().unwrap().iter().any(|file| file["additions"].as_u64().unwrap_or(0) > 0));
}

/// Merging into a project folder whose only change is the untracked session identity marker is not refused `MERGE_TARGET_DIRTY`
/// (creation leaves the marker out the same way); any other file under `.mixdog/` still is.
#[tokio::test]
async fn a_merge_target_with_only_the_identity_marker_untracked_is_clean() {
    let (_guard, repo, _head) = clean_fixture_repo();
    std::fs::create_dir_all(repo.join(".mixdog")).unwrap();
    std::fs::write(repo.join(".mixdog/project.id"), "id\n").unwrap();
    let scm = scm();
    let cancel = CancellationToken::new();
    let merged = scm.merge_branch_into_checkout(&cancel, &repo, "feature", Some("main"), true, None).await.unwrap();
    assert!(merged.merged || merged.up_to_date);

    std::fs::write(repo.join(".mixdog/other"), "x\n").unwrap();
    let dirty = scm.merge_branch_into_checkout(&cancel, &repo, "feature", Some("main"), true, None).await.unwrap_err();
    assert_eq!(dirty.code(), Some(crate::worktree::errors::MERGE_TARGET_DIRTY));

    // An untracked folder is named once, as Node's `uncommittedPaths` names it, not file by file.
    std::fs::remove_file(repo.join(".mixdog/other")).unwrap();
    std::fs::create_dir_all(repo.join("newdir")).unwrap();
    std::fs::write(
        repo.join("newdir/x.txt"),
        "x
",
    )
    .unwrap();
    std::fs::write(
        repo.join("newdir/y.txt"),
        "y
",
    )
    .unwrap();
    let dirty = scm.merge_branch_into_checkout(&cancel, &repo, "feature", Some("main"), true, None).await.unwrap_err();
    let crate::error::ScmFailure::Coded { detail, .. } = dirty else { panic!("coded") };
    let shown = format!("{detail:?}");
    assert!(shown.contains("newdir/") && !shown.contains("x.txt"), "{shown}");
}

/// `assertManagedCheckoutPath`: the record's path is exactly the managed path of its id and its `.git` links back into this
/// repository, whether or not the project folder is still there.
#[tokio::test]
async fn a_managed_worktree_path_is_exactly_the_managed_path_of_its_id_and_links_back() {
    let (_guard, _data, _repo, worktrees, [record, second], cancel) = managed_worktrees([FIRST, SECOND]).await;
    worktrees.assert_managed_path(&record, &cancel).await.unwrap();

    let reason = |error: crate::error::ScmFailure| match error {
        crate::error::ScmFailure::Coded { detail, .. } => format!("{detail:?}"),
        other => format!("{other:?}"),
    };
    // Another managed folder of the store is not this id's path.
    let mut other = record.clone();
    other.path = second.path.clone();
    let refused = worktrees.assert_managed_path(&other, &cancel).await.unwrap_err();
    assert!(reason(refused).contains("outside-managed-root"));
    // A folder inside the store whose `.git` links elsewhere is foreign.
    let mut foreign = record.clone();
    foreign.id = second.id.clone();
    foreign.path = second.path.clone();
    foreign.repo_common_dir = second.repo_common_dir.clone();
    std::fs::write(Path::new(&foreign.path).join(".git"), "gitdir: /nowhere/.git/worktrees/x\n").unwrap();
    let refused = worktrees.assert_managed_path(&foreign, &cancel).await.unwrap_err();
    assert!(reason(refused).contains("foreign-back-link"));
}

/// A process that dies while a creation is locking its checkout (the spawn of `git worktree lock` never answers).
struct HangsOnLock {
    inner: std::sync::Arc<dyn mixdog_core_api::domain::process::ProcessManager>,
    hang: std::sync::atomic::AtomicBool,
    reached: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl mixdog_core_api::domain::process::ProcessManager for HangsOnLock {
    async fn spawn(
        &self,
        request: mixdog_core_api::domain::process::SpawnRequest,
    ) -> Result<mixdog_core_api::domain::process::SpawnedProcess, mixdog_core_api::domain::process::ProcessError> {
        if let mixdog_core_api::domain::process::CommandSpec::Argv { args, .. } = &request.command
            && args.windows(2).any(|pair| pair[0] == "worktree" && pair[1] == "lock")
            && self.hang.load(std::sync::atomic::Ordering::SeqCst)
        {
            self.reached.notify_one();
            return std::future::pending().await;
        }
        self.inner.spawn(request).await
    }
    fn subscribe(
        &self,
        handle: &mixdog_protocol::ProcessHandle,
        from_seq: Option<u64>,
    ) -> Result<
        Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
        mixdog_core_api::domain::process::ProcessError,
    > {
        self.inner.subscribe(handle, from_seq)
    }
    fn subscribe_holding(
        &self,
        handle: &mixdog_protocol::ProcessHandle,
        from_seq: Option<u64>,
    ) -> Result<
        Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
        mixdog_core_api::domain::process::ProcessError,
    > {
        self.inner.subscribe_holding(handle, from_seq)
    }
    async fn write_stdin(&self, handle: &mixdog_protocol::ProcessHandle, bytes: Vec<u8>) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        self.inner.write_stdin(handle, bytes).await
    }
    fn close_stdin(&self, handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        self.inner.close_stdin(handle)
    }
    fn resize_pty(
        &self,
        handle: &mixdog_protocol::ProcessHandle,
        size: mixdog_core_api::domain::process::PtySize,
    ) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        self.inner.resize_pty(handle, size)
    }
    fn kill(&self, handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        self.inner.kill(handle)
    }
    fn list(&self) -> Vec<mixdog_core_api::domain::process::ProcessInfo> {
        self.inner.list()
    }
}

fn commit_all(repo: &Path) {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", "clean"]);
}

/// The ledger is persisted as the creation goes (`setResource`: `pending` before a resource is made, `created` after), so a
/// creation that dies midway leaves a record whose rollback finds the checkout; the session's next creation completes that
/// rollback first (`settleSessionAttempts`) and then makes its own worktree.
#[tokio::test]
async fn a_creation_that_dies_midway_leaves_a_ledger_and_the_sessions_next_creation_rolls_it_back() {
    use crate::worktree::manager::CreateRequest;
    use crate::worktree::manager::Worktrees;
    let (_guard, repo, _head) = clean_fixture_repo();
    let data = real_tempdir();
    let cancel = CancellationToken::new();
    let processes = std::sync::Arc::new(HangsOnLock { inner: TestProcesses::shared(), hang: true.into(), reached: tokio::sync::Notify::new() });
    let scm = Scm::new(processes.clone(), mixdog_rt::testing::tokens().maintenance_io, engine_scratch());
    let worktrees = std::sync::Arc::new(Worktrees::new(scm, data.path().to_path_buf()));
    let request =
        CreateRequest { project_path: repo.clone(), session_id: "s1".into(), tx_id: "t1".into(), name_hint: "doomed".into(), ..CreateRequest::default() };
    let creation = tokio::spawn({
        let (worktrees, cancel, request) = (worktrees.clone(), cancel.clone(), request.clone());
        async move { worktrees.create_full(request, &cancel).await.map(drop) }
    });
    tokio::time::timeout(std::time::Duration::from_secs(60), processes.reached.notified()).await.expect("the creation never reached the lock");
    // The process dies there: nothing of the creation runs any more.
    creation.abort();
    let _ = creation.await;
    let left = worktrees.record(&cancel, "doomed").await.unwrap().filter(|r| r.extra["resources"]["lock"] == "pending").expect("the creation reached the lock");
    assert_eq!((left.state.as_str(), &left.extra["resources"]["worktree"]), ("creating", &Value::from("created")));
    assert!(Path::new(&left.path).exists());

    processes.hang.store(false, std::sync::atomic::Ordering::SeqCst);
    let fresh = worktrees.create_full(CreateRequest { tx_id: "t2".into(), name_hint: "fresh".into(), ..request }, &cancel).await.unwrap();
    assert_eq!(fresh.record.id, "fresh");
    assert!(!Path::new(&left.path).exists(), "the leaked checkout is gone");
    assert_eq!(git(&repo, &["branch", "--list", "*doomed*"]), "", "and its branch");
    let ids: Vec<String> = worktrees.list(None, &NoRetention, &cancel).await.unwrap().iter().map(|row| row["id"].as_str().unwrap().to_owned()).collect();
    assert_eq!(ids, ["fresh"]);
}

/// A creation under a new transaction returns the worktree the session already retains (`settleSessionAttempts`), unless it
/// asks for an exact branch.
#[tokio::test]
async fn a_new_transaction_of_a_session_that_retains_a_worktree_returns_it() {
    use crate::worktree::manager::CreateRequest;
    use crate::worktree::manager::Worktrees;
    let (_guard, repo, _head) = clean_fixture_repo();
    let data = real_tempdir();
    let worktrees = Worktrees::new(scm(), data.path().to_path_buf());
    let cancel = CancellationToken::new();
    let request =
        CreateRequest { project_path: repo.clone(), session_id: "s1".into(), tx_id: "t1".into(), name_hint: "first".into(), ..CreateRequest::default() };
    let first = worktrees.create(request.clone(), &cancel).await.unwrap();
    let again = worktrees.create(CreateRequest { tx_id: "t2".into(), name_hint: "second".into(), ..request.clone() }, &cancel).await.unwrap();
    assert_eq!(again.id, first.id);
    let exact =
        worktrees.create(CreateRequest { tx_id: "t3".into(), name_hint: "third".into(), branch: Some("topic".into()), ..request }, &cancel).await.unwrap();
    assert_ne!(exact.id, first.id, "an exact branch settles only its own transaction");
    assert_eq!(worktrees.list(None, &NoRetention, &cancel).await.unwrap().len(), 2);
}

/// A disk without room for the checkout and its margin gets no worktree, one that is only low gets it; the refusal says how much is
/// needed.
#[tokio::test]
async fn a_disk_without_room_for_the_checkout_refuses_it_before_anything_is_made() {
    use crate::worktree::manager::CreateRequest;
    use crate::worktree::manager::Worktrees;
    use mixdog_fsio::space::GIB;
    use mixdog_fsio::space::Space;
    use mixdog_fsio::space::testing::set_space;
    let (_guard, repo, _head) = clean_fixture_repo();
    let data = real_tempdir();
    let worktrees = Worktrees::new(scm(), data.path().to_path_buf());
    let cancel = CancellationToken::new();
    let request = CreateRequest { project_path: repo.clone(), session_id: "s1".into(), tx_id: "t1".into(), name_hint: "x".into(), ..CreateRequest::default() };
    set_space(data.path(), Some(Space { free: 10 * 1024 * 1024, total: 1000 * GIB }));
    let refused = worktrees.create(request.clone(), &cancel).await.unwrap_err();
    assert_eq!(refused.code(), Some(crate::worktree::errors::WORKTREE_DISK_INSUFFICIENT));
    let mixdog_core_api::CoreError::DomainError { code, detail, .. } = mixdog_core_api::CoreError::from(refused) else { panic!("not a domain error") };
    let detail = serde_json::to_value(detail).unwrap();
    let needed = detail["requiredBytes"].as_u64().unwrap();
    assert!((64 * 1024 * 1024..65 * 1024 * 1024).contains(&needed) && detail["freeBytes"] == 10 * 1024 * 1024, "{detail}");
    let detail = serde_json::from_value(detail).unwrap();
    let text = crate::worktree::texts::failure_text(code.as_deref().unwrap(), Some(&detail));
    assert!(text.starts_with("Not enough free disk space to create the worktree (64"), "{text}");
    assert!(worktrees.list(None, &NoRetention, &cancel).await.unwrap().is_empty());
    set_space(data.path(), Some(Space { free: 2 * GIB, total: 1000 * GIB }));
    worktrees.create(request, &cancel).await.unwrap();
}

/// `resolveStartPoint`: a base branch that does not exist is an unsupported repository, a start commit is stored resolved.
#[tokio::test]
async fn a_missing_base_branch_is_refused_and_a_start_commit_is_resolved() {
    use crate::worktree::manager::CreateRequest;
    use crate::worktree::manager::Worktrees;
    let (_guard, repo, _head) = clean_fixture_repo();
    let data = real_tempdir();
    let worktrees = Worktrees::new(scm(), data.path().to_path_buf());
    let cancel = CancellationToken::new();
    let request = CreateRequest { project_path: repo.clone(), session_id: "s1".into(), tx_id: "t1".into(), name_hint: "x".into(), ..CreateRequest::default() };
    let missing = worktrees.create(CreateRequest { base_branch: Some("nope".into()), ..request.clone() }, &cancel).await.unwrap_err();
    assert_eq!(missing.code(), Some(crate::worktree::errors::WORKTREE_UNSUPPORTED_REPO));
    assert_eq!(missing.message(), Some("Base branch nope does not exist."));
    let exact = CreateRequest { branch: Some("topic".into()), ..request };
    let unknown = worktrees.create(CreateRequest { start_commit: Some("no-such-commit".into()), ..exact.clone() }, &cancel).await.unwrap_err();
    assert_eq!(unknown.to_string(), "Commit no-such-commit does not exist.");
    let made = worktrees.create(CreateRequest { start_commit: Some("HEAD".into()), ..exact }, &cancel).await.unwrap();
    assert_eq!(made.base_commit.as_deref(), Some(rev(&repo, "HEAD").as_str()));
}

/// A failed `git merge` says what git said and that the merge was aborted (`merge.mjs`), both in the failure's message and in the
/// text a surface shows.
#[tokio::test]
async fn a_failed_merge_carries_gits_output_and_whether_it_was_aborted() {
    let (_guard, repo, _head) = clean_fixture_repo();
    git(&repo, &["checkout", "-q", "-b", "topic"]);
    std::fs::write(repo.join("t.txt"), "t\n").unwrap();
    commit_all(&repo);
    git(&repo, &["checkout", "-q", "main"]);
    let hook = repo.join(".git").join("hooks").join("pre-merge-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho 'hook says no' >&2\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let failed = scm().merge_branch_into_checkout(&CancellationToken::new(), &repo, "topic", Some("main"), true, None).await.unwrap_err();
    assert_eq!(failed.code(), Some(crate::worktree::errors::MERGE_FAILED));
    let message = failed.message().expect("git's output is the message");
    assert!(message.starts_with("git merge failed (exit "), "{message}");
    assert!(message.contains("hook says no"), "{message}");
    assert!(message.ends_with(" (the merge was aborted; the project folder is unchanged)"), "{message}");
    assert_eq!(git(&repo, &["status", "--porcelain"]), "", "the merge was aborted");
    let shown = crate::worktree::texts::failure_json(&failed, false).unwrap();
    assert_eq!(shown["error"], format!("The merge failed: {message}"));
}

/// The owner and sharer bookkeeping locks the repository through its common dir when the project folder is gone
/// (`withRepoLock(record.repoCommonDir)`): the Project here is a linked checkout that was deleted.
#[tokio::test]
async fn ownership_survives_a_project_folder_that_is_gone() {
    use crate::worktree::manager::CreateRequest;
    use crate::worktree::manager::Worktrees;
    use crate::worktree::ownership::Owner;
    let (guard, repo, _head) = clean_fixture_repo();
    let linked = guard.path().join("linked");
    git(&repo, &["worktree", "add", "-q", "-b", "side", &linked.to_string_lossy()]);
    let data = real_tempdir();
    let worktrees = Worktrees::new(scm(), data.path().to_path_buf());
    let cancel = CancellationToken::new();
    let request = CreateRequest {
        project_path: linked.clone(),
        session_id: "s1".into(),
        runtime_token: "rt".into(),
        tx_id: "t1".into(),
        name_hint: "kept".into(),
        ..CreateRequest::default()
    };
    let made = worktrees.create(request, &cancel).await.unwrap();
    std::fs::remove_dir_all(&linked).unwrap();
    let guest = Owner { session_id: "guest".into(), runtime_token: "rt".into(), pid: None };
    worktrees.claim_owner(&made.id, guest.clone(), &cancel).await.unwrap();
    assert_eq!(worktrees.record(&cancel, &made.id).await.unwrap().unwrap().shared_session_ids, ["guest"]);
    worktrees.release_owner(&made.id, guest, true, &cancel).await.unwrap();
    worktrees.claim_owner(&made.id, Owner { session_id: "guest".into(), runtime_token: "rt".into(), pid: None }, &cancel).await.unwrap();
    worktrees.forget_shared_worktree_session("guest", &cancel).await.unwrap();
    assert!(worktrees.record(&cancel, &made.id).await.unwrap().unwrap().shared_session_ids.is_empty());
}

/// A snapshot is deleted under the cross-process write lock of its folder (`withAdvisoryLocks([record.path])`): while another
/// process holds it the deletion waits, and it finishes once the lock is released.
#[tokio::test]
async fn a_snapshot_is_deleted_under_the_cross_process_lock_of_its_folder() {
    use crate::worktree::manager::Worktrees;
    use crate::worktree::path_lock::PathLock;
    let (_guard, repo, _head) = clean_fixture_repo();
    let data = real_tempdir();
    let worktrees = std::sync::Arc::new(Worktrees::new(scm(), data.path().to_path_buf()));
    let cancel = CancellationToken::new();
    let holder = crate::worktree::ownership::Owner { session_id: "holder-1".into(), runtime_token: "runtime-1".into(), pid: Some(std::process::id()) };
    let record = worktrees.snapshot_held(&repo, &holder, "HEAD", "tx-1", false, &cancel).await.unwrap();
    let held = PathLock::acquire(mixdog_rt::testing::tokens().maintenance_io, Path::new(&record.path), &cancel).await.unwrap();
    let mut removal = tokio::spawn({
        let (worktrees, cancel, id) = (worktrees.clone(), cancel.clone(), record.id.clone());
        async move { worktrees.remove(&id, true, Some("holder-1"), &cancel).await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        tokio::select! {
            res = &mut removal => panic!("the deletion finished without waiting for the lock: {res:?}"),
            () = held.wait_for_contender() => {}
        }
    })
    .await
    .expect("the deletion never reached the path lock");
    assert!(!removal.is_finished(), "the deletion waits for the lock");
    assert!(Path::new(&record.path).exists());
    drop(held);
    let removed = removal.await.unwrap().unwrap();
    assert_eq!(removed["removed"], true, "{removed}");
    assert!(!Path::new(&record.path).exists());
}

#[test]
fn a_review_revision_names_the_file_identity_or_deleted() {
    let dir = real_tempdir();
    std::fs::write(dir.path().join("a.txt"), "abc").unwrap();
    let revision = crate::inspect::status::worktree_revision(dir.path(), "a.txt");
    assert!(revision.starts_with("3:"), "size first: {revision}");
    assert_eq!(revision.split(':').count(), 4);
    assert_eq!(crate::inspect::status::worktree_revision(dir.path(), "gone.txt"), "deleted");
}

/// What a dirty repository reads as: the status rows with their staged and unstaged counts, the branches, the log with its refs,
/// one commit's files, and a diff of an untracked file.
#[tokio::test]
async fn a_dirty_repository_reads_its_status_branches_log_commit_and_diff() {
    let (_guard, repo, head) = fixture_repo();
    let scm = scm();
    let cancel = CancellationToken::new();
    let row = |path: &str, index: &str, worktree: &str, staged: (u64, u64), unstaged: (u64, u64), untracked: bool| {
        serde_json::json!({
            "additions": staged.0 + unstaged.0, "conflicted": false, "deletions": staged.1 + unstaged.1, "index": index, "path": path,
            "stagedAdditions": staged.0, "stagedDeletions": staged.1, "unstagedAdditions": unstaged.0, "unstagedDeletions": unstaged.1,
            "untracked": untracked, "worktree": worktree,
        })
    };
    let status = scm.git_status(&repo, &cancel).await.unwrap();
    assert_eq!(
        comparable(status),
        serde_json::json!({
            "ahead": 0, "behind": 0, "branch": "main", "detached": false,
            "files": [row("a.txt", " ", "M", (0, 0), (1, 0), false), row("src/b.mjs", "M", " ", (1, 1), (0, 0), false), row("new.txt", "?", "?", (0, 0), (1, 0), true)],
            "operation": "", "remote": false, "remoteUrl": "", "repository": true, "unborn": false, "untrackedOmitted": 0,
            "upstream": false, "upstreamName": "",
        })
    );

    let branches = scm.git_branches(&repo, &cancel).await.unwrap();
    let branch = |name: &str, current: bool| serde_json::json!({ "ahead": 0, "behind": 0, "current": current, "name": name, "remote": false, "upstream": "" });
    assert_eq!(comparable(branches), serde_json::json!([branch("main", true), branch("feature", false)]));

    let log = scm.git_log(&repo, &cancel, "", 0, 40).await.unwrap();
    let commit = |subject: &str, refs: &[&str], parents: usize, is_head: bool| serde_json::json!({ "author": "Fixture", "branches": refs, "isHead": is_head, "parents": vec!["<H40>"; parents], "pushed": false, "refs": refs, "remotes": [], "subject": subject, "tags": [] });
    assert_eq!(comparable(log), serde_json::json!([commit("second: edit a", &["main", "feature"], 1, true), commit("first", &[], 0, false)]));
    let filtered = scm.git_log(&repo, &cancel, "second", 0, 40).await.unwrap();
    assert_eq!(comparable(filtered), serde_json::json!([commit("second: edit a", &["main", "feature"], 1, true)]));

    let show = scm.git_show(&repo, &cancel, &head).await.unwrap();
    assert_eq!(
        comparable(show),
        serde_json::json!({
            "author": "Fixture", "email": "fixture@example.invalid", "parents": ["<H40>"], "subject": "second: edit a",
            "files": [{ "additions": 2, "deletions": 1, "path": "a.txt", "status": "M" }],
        })
    );

    let diff = scm.git_diff(&repo, &cancel, "new.txt", false, false, true).await.unwrap();
    assert_eq!(diff, "diff --git a/new.txt b/new.txt\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1,1 @@\n+untracked\n");
    assert_eq!(scm.git_stash_list(&repo, &cancel).await.unwrap(), serde_json::json!([]));
}

/// Staging moves a file's counts from unstaged to staged, unstaging moves them back, reverting a file's worktree drops it from
/// the status; a blank commit message is refused and a tag cannot be created twice.
#[tokio::test]
async fn staging_unstaging_reverting_and_tagging_change_the_repository_as_asked() {
    let (_guard, repo, head) = fixture_repo();
    let scm = scm();
    let cancel = CancellationToken::new();
    let open = scm.open(&repo, &cancel).await.unwrap();
    let rows = |status: Value| -> Vec<(String, String, String)> {
        status["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| (f["path"].as_str().unwrap().to_owned(), f["index"].as_str().unwrap().to_owned(), f["worktree"].as_str().unwrap().to_owned()))
            .collect()
    };
    let row = |path: &str, index: &str, worktree: &str| (path.to_owned(), index.to_owned(), worktree.to_owned());

    open.stage(&["a.txt".into()]).await.unwrap();
    assert_eq!(rows(scm.git_status(&repo, &cancel).await.unwrap()), [row("a.txt", "M", " "), row("src/b.mjs", "M", " "), row("new.txt", "?", "?")]);
    open.unstage(&["a.txt".into()]).await.unwrap();
    assert_eq!(rows(scm.git_status(&repo, &cancel).await.unwrap()), [row("a.txt", " ", "M"), row("src/b.mjs", "M", " "), row("new.txt", "?", "?")]);

    assert!(open.commit(" ").await.is_err());
    let made = open.create_tag("v-fixture", &head).await.unwrap();
    assert!(made.starts_with("Created tag v-fixture at "));
    let duplicate = open.create_tag("v-fixture", &head).await.unwrap_err();
    assert!(duplicate.to_string().contains("already exists"));

    open.revert_file("a.txt", false, "worktree").await.unwrap();
    assert_eq!(rows(scm.git_status(&repo, &cancel).await.unwrap()), [row("src/b.mjs", "M", " "), row("new.txt", "?", "?")]);
}

/// A file whose name reads as a pattern (`a[1].txt` also matches `a1.txt`) is the only one its own request touches or shows.
#[tokio::test]
async fn a_name_with_glob_characters_acts_on_that_file_alone() {
    let (_guard, repo, _) = clean_fixture_repo();
    let scm = scm();
    let cancel = CancellationToken::new();
    let (odd, plain) = ("n[1].txt", "n1.txt");
    let write = |odd_text: &str, plain_text: &str| {
        std::fs::write(repo.join(odd), odd_text).unwrap();
        std::fs::write(repo.join(plain), plain_text).unwrap();
    };
    let status = || git(&repo, &["status", "--porcelain"]).replace('\r', "");
    write("odd\n", "plain\n");
    let open = scm.open(&repo, &cancel).await.unwrap();

    open.stage(&[odd.into()]).await.unwrap();
    assert_eq!(status(), "A  n[1].txt\n?? n1.txt");
    git(&repo, &["add", "-A"]);
    open.unstage(&[odd.into()]).await.unwrap();
    assert_eq!(status(), "A  n1.txt\n?? n[1].txt");
    git(&repo, &["reset", "-q"]);
    open.revert_file(odd, true, "all").await.unwrap();
    assert!(!repo.join(odd).exists() && repo.join(plain).exists(), "only the named untracked file is removed");

    write("odd\n", "plain\n");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "names"]);
    write("odd two\n", "plain two\n");
    let shows_odd_alone = |what: &str, patch: &str| {
        assert!(patch.contains("+odd") && !patch.contains("+plain"), "{what}: {patch}");
    };
    shows_odd_alone("diff", &scm.git_diff(&repo, &cancel, odd, false, false, false).await.unwrap().to_string());
    shows_odd_alone("show", &scm.git_show_diff(&repo, &cancel, "HEAD", odd).await.unwrap().to_string());
    shows_odd_alone("review", &crate::phone_review::git_review_diff(&scm.git, &cancel, &repo, odd, false, "uncommitted").await.unwrap());
    let context = scm.git_request_context(&repo, &cancel, &[odd.into()], "").await.unwrap();
    shows_odd_alone("request", context["files"][0]["patch"].as_str().unwrap());

    let patch = git(&repo, &["diff", "--", ":(literal)n[1].txt"]) + "\n";
    open.apply_patch(odd, &patch, false).await.unwrap();
    assert_eq!(status(), "M n1.txt\nM  n[1].txt", "a hunk of it is staged");
    git(&repo, &["reset", "-q"]);

    open.revert_file(odd, false, "worktree").await.unwrap();
    assert_eq!(status(), "M n1.txt");
    write("odd two\n", "plain two\n");
    open.revert_file(odd, false, "all").await.unwrap();
    assert_eq!(status(), "M n1.txt");
}

/// A snapshot worktree is a ready, disposable, existing-branch record whose worktree, lock and owner were all created; git lists
/// it locked with the holder named, and the holder's lease names the holder and its runtime.
#[tokio::test]
async fn a_snapshot_is_locked_for_its_holder_and_leased_to_it() {
    use crate::worktree::manager::Worktrees;
    let (_guard, repo, _head) = fixture_repo();
    let data = real_tempdir();
    let cancel = CancellationToken::new();
    let worktrees = Worktrees::new(scm(), data.path().to_path_buf());
    let holder = crate::worktree::ownership::Owner { session_id: "holder-1".into(), runtime_token: "runtime-1".into(), pid: Some(std::process::id()) };
    let record = worktrees.snapshot_held(&repo, &holder, "HEAD", "tx-1", false, &cancel).await.unwrap();
    let resources = &record.extra["resources"];
    assert_eq!(record.extra["kind"], "snapshot");
    assert_eq!(
        (record.state.as_str(), &record.extra["existingBranch"], &record.extra["disposable"]),
        ("ready", &serde_json::json!(true), &serde_json::json!(true))
    );
    assert_eq!((record.owner_session_id.as_deref(), &record.extra["holderSessionId"]), (None, &serde_json::json!("holder-1")));
    assert_eq!(
        (&resources["worktree"], &resources["lock"], &resources["owner"]),
        (&serde_json::json!("created"), &serde_json::json!("created"), &serde_json::json!("created"))
    );
    let listing = git(&repo, &["worktree", "list", "--porcelain"]);
    assert_eq!(listing.lines().find(|line| line.starts_with("locked")), Some("locked mixdog snapshot session=holder-1"));
    assert_eq!(listing.lines().filter(|line| line.starts_with("worktree ")).count(), 2);
    let lease = worktrees.read_owner_lease(&record, &cancel).await.unwrap().expect("the holder's lease");
    assert_eq!((lease.owner.session_id.as_str(), lease.owner.runtime_token.as_str()), ("holder-1", "runtime-1"));
}

/// A snapshot whose owner lease cannot be written is rolled back whole: the call fails, no registry row stays and the worktree
/// git made for it is gone.
#[tokio::test]
async fn a_snapshot_whose_lease_cannot_be_written_is_rolled_back_whole() {
    use crate::worktree::manager::Worktrees;
    let (_guard, repo, _head) = fixture_repo();
    let data = real_tempdir();
    let cancel = CancellationToken::new();
    let worktrees = Worktrees::new(scm(), data.path().to_path_buf());
    let facts = worktrees.inspect_repo(&repo, &cancel).await.unwrap();
    let root = crate::worktree::names::managed_root(data.path(), &facts.common_dir);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join(".owners"), "in the way").unwrap();
    let holder = crate::worktree::ownership::Owner { session_id: "holder-1".into(), runtime_token: "runtime-1".into(), pid: Some(std::process::id()) };
    assert!(worktrees.snapshot_held(&repo, &holder, "HEAD", "tx-1", false, &cancel).await.is_err());
    assert!(worktrees.list(None, &NoRetention, &cancel).await.unwrap().is_empty());
    assert_eq!(git(&repo, &["worktree", "list", "--porcelain"]).lines().filter(|line| line.starts_with("worktree ")).count(), 1);
}

/// A transaction whose worktree another session retains is refused with a revision conflict naming the transaction, and nothing is
/// made for it.
#[tokio::test]
async fn a_transaction_of_another_session_is_refused_with_a_revision_conflict() {
    use crate::worktree::manager::CreateRequest;
    use crate::worktree::manager::Worktrees;
    let (_guard, repo, _head) = clean_fixture_repo();
    let data = real_tempdir();
    let worktrees = Worktrees::new(scm(), data.path().to_path_buf());
    let cancel = CancellationToken::new();
    let request = CreateRequest {
        project_path: repo.clone(),
        session_id: "s1".into(),
        tx_id: "s-quit-worktree".into(),
        name_hint: "first".into(),
        ..CreateRequest::default()
    };
    worktrees.create(request.clone(), &cancel).await.unwrap();
    let refused = worktrees.create(CreateRequest { session_id: "s2".into(), ..request }, &cancel).await.unwrap_err();
    assert_eq!(refused.code(), Some("WORKTREE_REVISION_CONFLICT"));
    assert_eq!(refused.message(), Some("This transaction belongs to another session."));
    let mut details = serde_json::to_value(refused.detail().expect("details")).unwrap();
    details.as_object_mut().expect("fields").remove("type");
    assert_eq!(details, serde_json::json!({ "txId": "s-quit-worktree" }));
    assert_eq!(worktrees.list(None, &NoRetention, &cancel).await.unwrap().len(), 1, "nothing is made for the refused transaction");
}

/// The scratch sweep removes the commit scratch entries of a dead owner whatever their age, keeps a live owner's whatever its age,
/// removes an entry without an owner only once it is an hour old, and touches nothing else in the folder.
#[test]
fn the_commit_scratch_sweep_removes_dead_owners_and_stale_unowned_entries_only() {
    const HOUR: u64 = 3_600_000;
    let (dead, own) = (2_147_483_646u32, std::process::id());
    // (name, is a folder, age in ms, kept)
    let entries = [
        (format!("mixdog-commit-{dead}-orphan"), true, 0, false),
        (format!("mixdog-commit-{dead}-file"), false, 0, false),
        (format!("mixdog-commit-+{dead}-plus"), true, 0, false),
        (format!("mixdog-commit-{dead}"), true, 0, false),
        (format!("mixdog-commit-{own}-live"), true, 0, true),
        (format!("mixdog-commit-{own}-slow"), false, 72 * HOUR, true),
        ("mixdog-commit-abc-old".to_owned(), false, 2 * HOUR, false),
        ("mixdog-commit-abc-fresh".to_owned(), false, 0, true),
        ("mixdog-commit--old".to_owned(), false, 2 * HOUR, false),
        ("mixdog-commit-0-old".to_owned(), false, 2 * HOUR, false),
        ("mixdog-commit-0-fresh".to_owned(), false, 0, true),
        (format!("mixdog-other-{dead}-old"), false, 72 * HOUR, true),
        ("unrelated".to_owned(), true, 72 * HOUR, true),
    ];
    let root = real_tempdir();
    let now = std::time::SystemTime::now();
    for (name, folder, age, _) in &entries {
        let path = root.path().join(name);
        if *folder {
            std::fs::create_dir(&path).unwrap();
            std::fs::write(path.join("commit.index"), b"x").unwrap();
        } else {
            std::fs::write(&path, b"x").unwrap();
            // Only files are aged: a folder's time cannot be set portably.
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(now - std::time::Duration::from_millis(*age)).unwrap();
        }
    }
    let removed = entries.iter().filter(|entry| !entry.3).count();
    assert_eq!(crate::engine::sweep_dead_commit_scratch(root.path(), now), removed);
    for (name, _, _, kept) in &entries {
        assert_eq!(root.path().join(name).exists(), *kept, "{name}");
    }
}

/// GitHub requests become `gh api` calls: a list is a GET with its page size, a view a GET of the item, a comment a POST with a
/// JSON body fed on stdin, a merge a PUT carrying the head sha; without a repo the current one is asked of `gh repo view` first.
#[tokio::test]
async fn github_requests_spawn_the_gh_commands_they_stand_for() {
    let sha = "a".repeat(40);
    let call = |args: Vec<&str>, input: Option<&str>, list: bool, mutation: bool| {
        let mut command = serde_json::json!({ "args": args, "input": input, "json": true, "list": list, "mutation": mutation });
        if args.first() == Some(&"repo") {
            command["hostname"] = serde_json::json!("github.com");
        }
        command
    };
    let get = |path: &'static str| vec!["api", path, "--hostname", "github.com", "--method", "GET"];
    let send = |path: &'static str, method: &'static str| vec!["api", path, "--hostname", "github.com", "--method", method, "--input", "-"];
    let list = serde_json::json!([{ "number": 1, "state": "open", "title": "fixture" }]);
    let item = serde_json::json!({ "number": 1, "title": "fixture" });
    let merge_body = format!(r#"{{"merge_method":"merge","sha":"{sha}"}}"#);
    let listed =
        |action: &str| serde_json::json!({ "action": action, "data": list, "hasMore": false, "hostname": "github.com", "page": 1, "repo": "owner/name" });
    let one = |action: &str| serde_json::json!({ "action": action, "data": item, "hostname": "github.com", "repo": "owner/name" });
    let cases = [
        (
            serde_json::json!({ "action": "pr.list", "limit": 5, "repo": "owner/name", "state": "open" }),
            listed("pr.list"),
            vec![call(get("repos/owner/name/pulls?per_page=5&page=1&state=open"), None, true, false)],
        ),
        (
            serde_json::json!({ "action": "pr.view", "number": 1, "repo": "owner/name" }),
            one("pr.view"),
            vec![call(get("repos/owner/name/pulls/1"), None, false, false)],
        ),
        (
            serde_json::json!({ "action": "issue.comment", "body": "fixture comment", "number": 3, "repo": "owner/name" }),
            one("issue.comment"),
            vec![call(send("repos/owner/name/issues/3/comments", "POST"), Some(r#"{"body":"fixture comment"}"#), false, true)],
        ),
        (
            serde_json::json!({ "action": "pr.merge", "number": 3, "repo": "owner/name", "sha": sha }),
            one("pr.merge"),
            vec![call(send("repos/owner/name/pulls/3/merge", "PUT"), Some(&merge_body), false, true)],
        ),
        (
            serde_json::json!({ "action": "pr.list" }),
            listed("pr.list"),
            vec![
                call(vec!["repo", "view", "--json", "nameWithOwner"], None, false, false),
                call(get("repos/owner/name/pulls?per_page=30&page=1&state=open"), None, true, false),
            ],
        ),
    ];
    for (input, response, spawned) in cases {
        let runner = std::sync::Arc::new(Recording { seen: Default::default() });
        let scm = Scm::with_gh(
            TestProcesses::shared(),
            mixdog_rt::testing::tokens().maintenance_io,
            std::env::temp_dir().join("mixdog-scm-gh"),
            runner.clone(),
            std::sync::Arc::new(|| "gh".to_owned()),
        );
        let got = scm.github.execute(&input, &std::env::current_dir().unwrap(), &CancellationToken::new()).await.unwrap();
        assert_eq!(got, response, "{input}");
        let seen: Vec<Value> = runner
            .seen
            .lock()
            .unwrap()
            .iter()
            .map(|c| {
                let mut v = serde_json::json!({"args": c.args, "input": c.input, "json": c.json, "list": c.list, "mutation": c.mutation});
                if let Some(h) = &c.hostname {
                    v["hostname"] = serde_json::json!(h);
                }
                v
            })
            .collect();
        assert_eq!(seen, spawned, "{input}");
    }
}

/// When the folder picked for a new worktree is taken after the name was reserved, creation reserves the next free name once; a
/// second clash fails the creation and rolls the second name back; a branch asked for by name is not retried.
#[tokio::test]
async fn a_taken_folder_reserves_the_next_free_name_once() {
    assert_eq!(
        taken_folder_outcome(1, None).await,
        serde_json::json!({
            "outcome": { "created": true, "id": "fix-the-login-page-2", "branch": "mixdog/fix-the-login-page-2", "state": "ready" },
            "branches": ["mixdog/fix-the-login-page", "mixdog/fix-the-login-page-2"],
            "registryIds": ["fix-the-login-page-2"],
            "worktrees": 2,
        })
    );
    let refused =
        |branch: &str| serde_json::json!({ "outcome": { "created": false, "alreadyExists": true }, "branches": [branch], "registryIds": [], "worktrees": 1 });
    assert_eq!(taken_folder_outcome(2, None).await, refused("mixdog/fix-the-login-page"));
    assert_eq!(taken_folder_outcome(1, Some("feature/login")).await, refused("feature/login"));
}

/// A project folder that is gone, not a repository, bare, or without a commit is refused with its own code and text, and the
/// details name the folder.
#[tokio::test]
async fn inspecting_a_folder_that_cannot_host_worktrees_refuses_with_a_code_text_and_details() {
    let root = real_tempdir();
    let (plain, bare, empty) = (root.path().join("plain"), root.path().join("bare"), root.path().join("empty"));
    std::fs::create_dir_all(&plain).unwrap();
    copy_tree(&bare_repo_template().join("repo"), &bare);
    copy_tree(&empty_repo_template().join("repo"), &empty);
    let refusal = |code: &str, message: &str, details: Value| serde_json::json!({ "code": code, "message": message, "details": details });
    let folder = serde_json::json!({ "projectPath": "<folder>" });
    assert_eq!(
        inspect_refusal(&root.path().join("gone")).await,
        refusal("WORKTREE_PROJECT_UNKNOWN", "The project folder no longer exists.", serde_json::json!({ "projectPath": "<folder>", "reason": "missing" }))
    );
    assert_eq!(inspect_refusal(&plain).await, refusal("WORKTREE_UNSUPPORTED_REPO", "The project folder is not a git repository.", folder.clone()));
    assert_eq!(inspect_refusal(&bare).await, refusal("WORKTREE_UNSUPPORTED_REPO", "Bare repositories cannot host managed worktrees.", folder.clone()));
    assert_eq!(inspect_refusal(&empty).await, refusal("WORKTREE_UNSUPPORTED_REPO", "The repository has no commits yet; commit once first.", folder));
}

/// Every spelling of one folder (relative, `..`, mixed separators, other casing, through a junction, the 8.3 short name, a
/// trailing separator) resolves to one canonical path; a folder inside a repository keeps its own path but names the repository's top
/// level; a path that does not exist is refused naming its cleaned-up spelling.
#[cfg(windows)]
#[tokio::test]
async fn every_spelling_of_a_folder_resolves_to_its_one_canonical_path() {
    use crate::worktree::manager::Worktrees;
    use mixdog_workspace::pathguard::canonical_path;
    use std::os::windows::process::CommandExt;
    let scratch = real_tempdir();
    let verbatim = std::fs::canonicalize(scratch.path()).unwrap();
    let base = std::path::PathBuf::from(verbatim.to_string_lossy().trim_start_matches(r"\\?\")).join("Long Folder Name");
    let repo = base.join("repo");
    copy_tree(&empty_repo_template().join("repo"), &repo);
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
    let linked_path = base.join("linked");
    git(&repo, &["worktree", "add", "-q", "-b", "side", linked_path.to_str().unwrap()]);
    let junction = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(base.join("junc")).arg(&repo).output().unwrap();
    assert!(junction.status.success(), "mklink: {}", String::from_utf8_lossy(&junction.stdout));
    let short = Command::new("cmd").arg("/c").raw_arg(format!("for %I in (\"{}\") do @echo %~sI", base.display())).output().unwrap();
    let short = String::from_utf8(short.stdout).unwrap().trim().to_owned();
    let base_text = base.to_string_lossy().into_owned();
    // The sandbox's folder name has a space, so it has a short name (unless the volume has 8.3 names off).
    let has_short = short != base_text;
    std::env::set_current_dir(&base).unwrap();
    let (repo_text, linked_text) = (format!("{base_text}\\repo"), format!("{base_text}\\linked"));
    let mut same_repo = vec![
        format!("{base_text}\\repo"),
        "repo".to_owned(),
        "linked\\..\\repo".to_owned(),
        ".\\repo\\.".to_owned(),
        format!("{base_text}/repo/sub/.."),
        format!("{base_text}/repo\\sub\\.."),
        format!("{}\\REPO", base_text.to_uppercase()),
        format!("{base_text}\\junc"),
        format!("{base_text}\\junc\\..\\repo"),
        format!("{base_text}\\repo\\"),
    ];
    if has_short {
        same_repo.push(format!("{short}\\repo"));
    }
    let data = real_tempdir();
    let worktrees = Worktrees::new(scm(), data.path().to_path_buf());
    let cancel = CancellationToken::new();
    for input in same_repo {
        let spelled = std::path::PathBuf::from(&input);
        assert_eq!(canonical_path(&spelled).to_string_lossy(), repo_text, "{input}: canonical path");
        let got = worktrees.inspect_repo(&spelled, &cancel).await.unwrap();
        assert_eq!(
            (got.project_path.to_string_lossy().into_owned(), got.top_level.to_string_lossy().into_owned()),
            (repo_text.clone(), repo_text.clone()),
            "{input}"
        );
        assert_eq!(got.common_dir.to_string_lossy(), format!("{repo_text}\\.git"), "{input}");
        assert_eq!(got.current_branch.as_deref(), Some("main"), "{input}");
        let rows: Vec<String> =
            worktrees.list_git_worktrees(&mixdog_workspace::pathguard::resolve(&spelled), &cancel).await.unwrap().into_iter().map(|row| row.path).collect();
        assert_eq!(rows, [repo_text.clone(), linked_text.clone()], "{input}: worktree rows");
    }
    let linked = worktrees.inspect_repo(&std::path::PathBuf::from(format!("{base_text}\\junc\\sub\\..\\..\\linked")), &cancel).await.unwrap();
    assert_eq!((linked.project_path.to_string_lossy().into_owned(), linked.current_branch.as_deref()), (linked_text, Some("side")));
    let inside = worktrees.inspect_repo(&std::path::PathBuf::from(format!("{base_text}\\repo\\sub")), &cancel).await.unwrap();
    assert_eq!(
        (inside.project_path.to_string_lossy().into_owned(), inside.top_level.to_string_lossy().into_owned()),
        (format!("{repo_text}\\sub"), repo_text.clone())
    );
    for (input, named) in [
        (format!("{base_text}\\repo\\nope\\deeper\\..\\x"), format!("{repo_text}\\nope\\x")),
        (format!("{base_text}\\junc\\nope"), format!("{repo_text}\\nope")),
    ] {
        let failure = worktrees.inspect_repo(&std::path::PathBuf::from(&input), &cancel).await.unwrap_err();
        let mixdog_core_api::CoreError::DomainError { code, detail, .. } = mixdog_core_api::CoreError::from(failure) else {
            panic!("{input}: not a domain error")
        };
        assert_eq!(code.as_deref(), Some("WORKTREE_PROJECT_UNKNOWN"), "{input}");
        let path = serde_json::to_value(detail).unwrap()["projectPath"].as_str().map(str::to_owned);
        assert_eq!(path.as_deref(), Some(named.as_str()), "{input}");
    }
}

#[tokio::test]
async fn a_conflicting_merge_names_its_files_and_leaves_the_project_folder_untouched() {
    let (_guard, repo, _head) = clean_fixture_repo();
    std::fs::write(repo.join("c.txt"), "base\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    git(&repo, &["checkout", "-q", "-b", "topic"]);
    std::fs::write(repo.join("c.txt"), "topic\n").unwrap();
    git(&repo, &["commit", "-q", "-am", "topic"]);
    git(&repo, &["checkout", "-q", "main"]);
    std::fs::write(repo.join("c.txt"), "main\n").unwrap();
    git(&repo, &["commit", "-q", "-am", "main"]);
    let before = rev(&repo, "HEAD");
    let merged = scm().merge_branch_into_checkout(&CancellationToken::new(), &repo, "topic", Some("main"), true, None).await.unwrap();
    assert!(!merged.merged && merged.commit.is_none());
    assert_eq!(merged.conflicts, Some(vec!["c.txt".to_owned()]));
    assert_eq!(rev(&repo, "HEAD"), before);
    assert_eq!(git(&repo, &["status", "--porcelain"]).trim(), "");
}

#[tokio::test]
async fn a_reconcile_reaps_a_snapshot_whose_holder_is_gone_and_keeps_one_a_command_runs_in() {
    use crate::worktree::reconcile::ReconcileOptions;
    let (_guard, _data, project, worktrees, [], cancel) = managed_worktrees([]).await;
    let idle = worktrees.create_worker_snapshot("idle", &project, "HEAD", "tx-1", false, &cancel).await.unwrap();
    let busy = worktrees.create_worker_snapshot("busy", &project, "HEAD", "tx-2", false, &cancel).await.unwrap();
    let (idle_path, busy_path) = (std::path::PathBuf::from(idle["path"].as_str().unwrap()), std::path::PathBuf::from(busy["path"].as_str().unwrap()));
    let lease = worktrees.ledger().admit(&busy_path).unwrap();
    let report = worktrees.reconcile(&ReconcileOptions::default(), &cancel).await.unwrap();
    assert!(report.removed.contains(&idle["id"].as_str().unwrap().to_owned()), "{report:?}");
    assert!(!idle_path.exists());
    assert!(busy_path.exists());
    assert!(report.kept.iter().any(|k| k["id"] == busy["id"] && k["reason"] == "snapshot-in-use"), "{:?}", report.kept);
    drop(lease);
}

#[tokio::test]
async fn a_reconcile_puts_back_an_interrupted_automatic_removal_and_never_resumes_it() {
    use crate::worktree::reconcile::ReconcileOptions;
    let (_guard, _data, _repo, worktrees, [_first, second], cancel) = managed_worktrees([FIRST, SECOND]).await;
    let mut record = worktrees.record(&cancel, &second.id).await.unwrap().unwrap();
    record.state = "deleting".into();
    record.extra.insert("deleting".into(), serde_json::json!({ "automatic": true, "remaining": [], "undo": { "links": true, "lock": null } }));
    worktrees.put_record(&cancel, record).await.unwrap();
    let report = worktrees.reconcile(&ReconcileOptions::default(), &cancel).await.unwrap();
    assert!(report.kept.iter().any(|k| k["id"] == second.id.as_str() && k["reason"] == "incomplete"), "{:?}", report.kept);
    assert!(report.removed.is_empty());
    assert!(std::path::Path::new(&second.path).exists());
    let record = worktrees.record(&cancel, &second.id).await.unwrap().unwrap();
    assert_eq!((record.state.as_str(), record.extra["removalIncomplete"]["reason"].as_str()), ("ready", Some("interrupted")));
}

#[tokio::test]
async fn git_log_marks_only_head_when_another_branch_is_newer_or_filtered() {
    let (_guard, repo, head_before) = clean_fixture_repo();
    std::fs::write(repo.join("remote.txt"), "fetched\n").unwrap();
    git(&repo, &["add", "remote.txt"]);
    git(&repo, &["commit", "-q", "-m", "newer fetched commit"]);
    let fetched = rev(&repo, "HEAD");
    git(&repo, &["update-ref", "refs/remotes/origin/main", &fetched]);
    git(&repo, &["reset", "--hard", "-q", &head_before]);

    let scm = scm();
    let cancel = CancellationToken::new();
    let log = scm.git_log(&repo, &cancel, "", 0, 40).await.unwrap();
    let rows = log.as_array().unwrap();
    assert_eq!(rows[0]["hash"].as_str(), Some(fetched.as_str()));
    assert_eq!(rows[0]["isHead"].as_bool(), Some(false));
    assert_eq!(rows[1]["hash"].as_str(), Some(head_before.as_str()));
    assert_eq!(rows[1]["isHead"].as_bool(), Some(true));
    assert_eq!(rows.iter().filter(|row| row["isHead"] == true).count(), 1);

    let filtered = scm.git_log(&repo, &cancel, "first", 0, 40).await.unwrap();
    let filtered_rows = filtered.as_array().unwrap();
    assert_eq!(filtered_rows.len(), 1);
    assert_eq!(filtered_rows[0]["subject"].as_str(), Some("first"));
    assert_eq!(filtered_rows[0]["isHead"].as_bool(), Some(false));
}

#[tokio::test]
async fn amend_paths_commits_only_checked_paths_and_leaves_unchecked_staged_changes() {
    let (_guard, repo, head_before) = fixture_repo();
    let parent_before = rev(&repo, "HEAD^");
    let scm = scm();
    let cancel = CancellationToken::new();
    let open = scm.open(&repo, &cancel).await.unwrap();

    // a.txt is unstaged, new.txt is untracked, src/b.mjs is staged (unchecked).
    let summary = open.amend("", Some(&["a.txt".into(), "new.txt".into()]), Some(&head_before)).await.unwrap();
    assert!(summary.contains("second: edit a"), "{summary}");
    let head_after = rev(&repo, "HEAD");
    assert_ne!(head_after, head_before);
    assert_eq!(rev(&repo, "HEAD^"), parent_before);
    assert_eq!(git(&repo, &["log", "-1", "--format=%s", "HEAD"]), "second: edit a");
    assert!(blob(&repo, "HEAD:a.txt").contains("five"));
    assert!(blob(&repo, "HEAD:new.txt").contains("untracked"));
    assert!(blob(&repo, "HEAD:src/b.mjs").contains("b = 1"));
    assert_eq!(git(&repo, &["diff", "--cached", "--name-only"]), "src/b.mjs");
    assert_eq!(git(&repo, &["diff", "--name-only"]), "");
    assert_eq!(git(&repo, &["ls-files", "--others", "--exclude-standard"]), "");

    // Rewording with no checked paths must not sweep staged src/b.mjs into the amended commit.
    let reword = open.amend("reworded subject", Some(&[]), Some(&head_after)).await.unwrap();
    assert!(reword.contains("reworded subject"), "{reword}");
    assert_eq!(git(&repo, &["log", "-1", "--format=%s", "HEAD"]), "reworded subject");
    assert!(blob(&repo, "HEAD:src/b.mjs").contains("b = 1"));
    assert_eq!(git(&repo, &["diff", "--cached", "--name-only"]), "src/b.mjs");
}

#[tokio::test]
async fn push_resolves_configured_or_sole_remote_and_refuses_ambiguous_remotes() {
    let (_guard, repo, head) = clean_fixture_repo();
    let bare_upstream_dir = real_tempdir();
    let bare_upstream = bare_upstream_dir.path().join("upstream.git");
    copy_tree(&bare_repo_template().join("repo"), &bare_upstream);
    let bare_fork_dir = real_tempdir();
    let bare_fork = bare_fork_dir.path().join("fork.git");
    copy_tree(&bare_repo_template().join("repo"), &bare_fork);

    let scm = scm();
    let cancel = CancellationToken::new();
    let open = scm.open(&repo, &cancel).await.unwrap();

    // No remotes configured.
    let no_remote = open.push().await.unwrap_err();
    assert_eq!(no_remote.code(), Some("NO_REMOTE"), "{no_remote:?}");

    // Only one non-origin remote configured: push uses it and status reports it.
    git(&repo, &["remote", "add", "upstream", bare_upstream.to_str().unwrap()]);
    let sole_status = scm.git_status(&repo, &cancel).await.unwrap();
    assert_eq!(sole_status["remoteName"].as_str(), Some("upstream"));
    open.push().await.unwrap();
    assert_eq!(rev(&bare_upstream, "refs/heads/main"), head);

    // Two remotes on a fresh repo (avoids the 60s remote_metadata cache of `repo`):
    // ambiguous push is refused and status reports no remoteName.
    let (_guard_multi, multi_repo, multi_head) = clean_fixture_repo();
    git(&multi_repo, &["remote", "add", "upstream", bare_upstream.to_str().unwrap()]);
    git(&multi_repo, &["remote", "add", "fork", bare_fork.to_str().unwrap()]);
    git(&multi_repo, &["checkout", "-q", "-b", "topic"]);
    let multi_open = scm.open(&multi_repo, &cancel).await.unwrap();
    let ambiguous_status = scm.git_status(&multi_repo, &cancel).await.unwrap();
    assert!(ambiguous_status.get("remoteName").is_none(), "{ambiguous_status}");
    let ambiguous = multi_open.push().await.unwrap_err();
    assert_eq!(ambiguous.code(), Some("AMBIGUOUS_REMOTE"), "{ambiguous:?}");
    let text = ambiguous.to_string();
    assert!(text.contains("upstream") && text.contains("fork"), "{text}");

    // Configuring branch.topic.remote disambiguates push and status.
    git(&multi_repo, &["config", "branch.topic.remote", "fork"]);
    let configured_status = scm.git_status(&multi_repo, &cancel).await.unwrap();
    assert_eq!(configured_status["remoteName"].as_str(), Some("fork"));
    multi_open.push().await.unwrap();
    assert_eq!(rev(&bare_fork, "refs/heads/topic"), multi_head);
}

#[tokio::test]
async fn push_new_branch_in_fork_repo_uses_origin_and_push_default_precedence() {
    let (_guard, repo, head) = clean_fixture_repo();
    let bare_origin_dir = real_tempdir();
    let bare_origin = bare_origin_dir.path().join("origin.git");
    copy_tree(&bare_repo_template().join("repo"), &bare_origin);
    let bare_upstream_dir = real_tempdir();
    let bare_upstream = bare_upstream_dir.path().join("upstream.git");
    copy_tree(&bare_repo_template().join("repo"), &bare_upstream);

    git(&repo, &["remote", "add", "origin", bare_origin.to_str().unwrap()]);
    git(&repo, &["remote", "add", "upstream", bare_upstream.to_str().unwrap()]);

    let scm = scm();
    let cancel = CancellationToken::new();
    let open = scm.open(&repo, &cancel).await.unwrap();

    // Fork setup (origin + upstream), new branch without upstream: pushes to origin with tracking.
    git(&repo, &["checkout", "-q", "-b", "feat-origin"]);
    open.push().await.unwrap();
    assert_eq!(rev(&bare_origin, "refs/heads/feat-origin"), head);
    assert_eq!(git(&bare_upstream, &["branch", "--list", "feat-origin"]), "");
    assert_eq!(git(&repo, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"]), "origin/feat-origin");

    // remote.pushDefault takes precedence over branch.<name>.remote and origin.
    git(&repo, &["checkout", "-q", "-b", "feat-default"]);
    git(&repo, &["config", "branch.feat-default.remote", "origin"]);
    git(&repo, &["config", "remote.pushDefault", "upstream"]);
    open.push().await.unwrap();
    assert_eq!(rev(&bare_upstream, "refs/heads/feat-default"), head);
    assert_eq!(git(&bare_origin, &["branch", "--list", "feat-default"]), "");
    assert_eq!(git(&repo, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"]), "upstream/feat-default");

    // branch.<name>.pushRemote takes precedence over remote.pushDefault.
    git(&repo, &["checkout", "-q", "-b", "feat-push-remote"]);
    git(&repo, &["config", "branch.feat-push-remote.pushRemote", "origin"]);
    open.push().await.unwrap();
    assert_eq!(rev(&bare_origin, "refs/heads/feat-push-remote"), head);
    assert_eq!(git(&bare_upstream, &["branch", "--list", "feat-push-remote"]), "");
    assert_eq!(git(&repo, &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"]), "origin/feat-push-remote");
}

#[tokio::test]
async fn amend_paths_refuses_when_checked_path_collides_with_unchecked_staged_entry() {
    let (_guard, repo, head_before) = clean_fixture_repo();
    std::fs::create_dir_all(repo.join("notes")).unwrap();
    std::fs::write(repo.join("notes/draft"), "staged draft content\n").unwrap();
    git(&repo, &["add", "notes/draft"]);
    std::fs::remove_dir_all(repo.join("notes")).unwrap();
    std::fs::write(repo.join("notes"), "replacement file\n").unwrap();

    let scm = scm();
    let cancel = CancellationToken::new();
    let open = scm.open(&repo, &cancel).await.unwrap();
    let err = open.amend("", Some(&["notes".into()]), Some(&head_before)).await.unwrap_err();
    assert_eq!(err.code(), Some("STAGED_PATH_CONFLICT"), "{err:?}");
    assert_eq!(rev(&repo, "HEAD"), head_before);
    assert_eq!(git(&repo, &["diff", "--cached", "--name-only"]), "notes/draft");
    assert_eq!(blob(&repo, ":notes/draft"), "staged draft content\n");
}

#[tokio::test]
async fn amend_and_undo_refuse_when_head_moved_after_confirmation() {
    let (_guard, repo, confirmed_head) = clean_fixture_repo();
    std::fs::write(repo.join("terminal.txt"), "from terminal\n").unwrap();
    git(&repo, &["add", "terminal.txt"]);
    git(&repo, &["commit", "-q", "-m", "terminal commit"]);
    let moved_head = rev(&repo, "HEAD");
    assert_ne!(moved_head, confirmed_head);

    let scm = scm();
    let cancel = CancellationToken::new();
    let open = scm.open(&repo, &cancel).await.unwrap();

    let amend_paths_err = open.amend("stale", Some(&[]), Some(&confirmed_head)).await.unwrap_err();
    assert_eq!(amend_paths_err.code(), Some("HEAD_MOVED"), "{amend_paths_err:?}");
    assert_eq!(rev(&repo, "HEAD"), moved_head);

    let amend_index_err = open.amend("stale", None, Some(&confirmed_head)).await.unwrap_err();
    assert_eq!(amend_index_err.code(), Some("HEAD_MOVED"), "{amend_index_err:?}");
    assert_eq!(rev(&repo, "HEAD"), moved_head);

    let undo_err = open.undo_last_commit(Some(&confirmed_head)).await.unwrap_err();
    assert_eq!(undo_err.code(), Some("HEAD_MOVED"), "{undo_err:?}");
    assert_eq!(rev(&repo, "HEAD"), moved_head);

    open.undo_last_commit(Some(&moved_head)).await.unwrap();
    assert_eq!(rev(&repo, "HEAD"), confirmed_head);
}

#[tokio::test]
async fn status_reports_origin_not_local_upstream_branch_name() {
    let (_guard, repo, _head) = clean_fixture_repo();
    git(&repo, &["remote", "add", "origin", "https://example.com/owner/repo.git"]);
    git(&repo, &["checkout", "-q", "-b", "feat", "--track", "main"]);

    let scm = scm();
    let cancel = CancellationToken::new();
    let status = scm.git_status(&repo, &cancel).await.unwrap();
    assert_eq!(status["upstreamName"].as_str(), Some("main"));
    assert_eq!(status["remoteName"].as_str(), Some("origin"));

    let (_guard_two, two_repo, _two_head) = clean_fixture_repo();
    git(&two_repo, &["remote", "add", "origin", "https://example.com/owner/repo.git"]);
    git(&two_repo, &["remote", "add", "upstream", "https://example.com/up/repo.git"]);
    git(&two_repo, &["checkout", "-q", "-b", "feat", "--track", "main"]);
    let two_status = scm.git_status(&two_repo, &cancel).await.unwrap();
    assert_eq!(two_status["upstreamName"].as_str(), Some("main"));
    assert!(two_status.get("remoteName").is_none(), "{two_status}");
}

#[tokio::test]
async fn amend_paths_preserves_author_when_log_show_signature_is_enabled() {
    use std::io::Write;
    let (_guard, repo, parent_head) = clean_fixture_repo();
    let tree = rev(&repo, "HEAD^{tree}");
    let signed_commit_body = format!(
        "tree {tree}\nparent {parent_head}\nauthor Signed Author <signed@example.invalid> 1767323045 +0000\ncommitter Fixture <fixture@example.invalid> 1767323045 +0000\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n iQEzBAABCAAdFiEEAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==\n -----END PGP SIGNATURE-----\n\nsigned commit subject\n"
    );
    let mut child = crate::git_launch::std_command()
        .args(["hash-object", "-t", "commit", "-w", "--stdin"])
        .current_dir(&repo)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.as_mut().unwrap().write_all(signed_commit_body.as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let signed_head = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    git(&repo, &["update-ref", "HEAD", &signed_head]);
    git(&repo, &["config", "log.showSignature", "true"]);

    std::fs::write(repo.join("a.txt"), "edited under showSignature\n").unwrap();
    let scm = scm();
    let cancel = CancellationToken::new();
    let open = scm.open(&repo, &cancel).await.unwrap();
    open.amend("", Some(&["a.txt".into()]), Some(&signed_head)).await.unwrap();

    let meta = git(&repo, &["log", "-1", "--no-show-signature", "--format=%an|%ae|%s", "HEAD"]);
    assert_eq!(meta, "Signed Author|signed@example.invalid|signed commit subject");
}
