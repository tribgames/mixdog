//! Goldens of the turn review against Node's real functions (fixtures under
//! `fixtures/turn-review/`), and the behaviour of the component around them.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup: real directories and a real git")]

use std::path::Path;
use std::path::PathBuf;

use mixdog_core_api::turn_review::CallChange;
use mixdog_core_api::turn_review::ReviewContent;
use mixdog_core_api::turn_review::ReviewRead;
use mixdog_core_api::turn_review::TurnOpen;
use mixdog_core_api::turn_review::TurnReviewApi;

use super::nodepath;
use super::testing::review_at;
use super::testing::start_capture_done;

// ── whole turns ─────────────────────────────────────────────────────────────

pub(super) fn plain(path: &Path) -> String {
    path.to_string_lossy().trim_start_matches(r"\\?\").to_owned()
}

fn copy_tree_inner(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree_inner(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// Gives each index entry of `repo` whose file `clean` answers for the stat of that file as it is there now.
fn stamp_index(repo: &Path, clean: impl Fn(&gix::index::entry::Stat, &str) -> bool) {
    let index_path = repo.join(".git").join("index");
    if !index_path.is_file() {
        return;
    }
    let mut index = gix::index::File::at(&index_path, gix::hash::Kind::Sha1, false, gix::index::decode::Options::default()).unwrap();
    for (entry, rel) in index.entries_mut_with_paths() {
        if let Ok(rel_str) = std::str::from_utf8(rel.as_ref())
            && clean(&entry.stat, rel_str)
            && let Some(new_stat) = file_stat(&repo.join(rel_str))
        {
            entry.stat = new_stat;
        }
    }
    index.write(gix::index::write::Options::default()).unwrap();
}

fn file_stat(file: &Path) -> Option<gix::index::entry::Stat> {
    gix::index::entry::Stat::from_fs(&gix::index::fs::Metadata::from_path_no_follow(file).ok()?).ok()
}

/// Copies a repository; the files its index knows as unchanged are so in the copy too, a changed one stays changed.
pub(super) fn copy_tree(from: &Path, to: &Path) {
    copy_tree_inner(from, to);
    let options = gix::index::entry::stat::Options::default();
    stamp_index(to, |known, rel| file_stat(&from.join(rel)).is_some_and(|now| known.matches(&now, options)));
}

fn write_worktree_tree(git: &gix::Repository, dir: &Path, autocrlf: bool) -> gix::hash::ObjectId {
    use gix::objs::tree::EntryKind;

    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        if name == ".git" {
            continue;
        }
        let (kind, oid) = if entry.file_type().unwrap().is_dir() {
            (EntryKind::Tree, write_worktree_tree(git, &entry.path(), autocrlf))
        } else {
            let mut bytes = std::fs::read(entry.path()).unwrap();
            if autocrlf {
                bytes = String::from_utf8(bytes).expect("an autocrlf fixture is text").replace("\r\n", "\n").into_bytes();
            }
            (EntryKind::Blob, git.write_blob(bytes).unwrap().detach())
        };
        entries.push(gix::objs::tree::Entry { mode: kind.into(), filename: name.into(), oid });
    }
    entries.sort();
    git.write_object(&gix::objs::Tree { entries }).unwrap().detach()
}

/// The first commit of `repo` with every file of its worktree, and the index `git add .` would leave, written without
/// a Git process. The worktree holds no ignored file and no empty folder.
pub(super) fn commit_all(repo: &Path) {
    let git = gix::open_opts(repo, gix::open::Options::isolated()).unwrap();
    let autocrlf = git.config_snapshot().boolean("core.autocrlf") == Some(true);
    let tree = write_worktree_tree(&git, repo, autocrlf);
    let who = gix::actor::SignatureRef { name: "test".into(), email: "test@example.com".into(), time: "1700000000 +0000" };
    git.commit_as(who, who, "HEAD", "init\n", tree, std::iter::empty::<gix::hash::ObjectId>()).unwrap();
    git.index_from_tree(&tree).unwrap().write(gix::index::write::Options::default()).unwrap();
    stamp_index(repo, |_, _| true);
}

/// Builds a fixture template once per test binary under a cross-process file lock and renames it
/// into place so parallel nextest processes share the setup instead of repeating `git init`/`commit`.
pub(super) fn cached_template(name: &str, ready: &str, build: impl FnOnce(&Path)) -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let meta = std::fs::metadata(&exe).unwrap();
    let stamp = meta.modified().ok().and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    let key = format!("mixdog-core-review-{name}-{}-{stamp}", meta.len());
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
    let building = tempfile::Builder::new().tempdir_in(std::env::temp_dir()).unwrap();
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

const NO_FILE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

/// Keeps a Git run from the user's and the machine's configuration, attribute and ignore files.
pub(super) const REPOSITORY_CONFIG_ONLY: [(&str, &str); 4] =
    [("GIT_CONFIG_GLOBAL", NO_FILE), ("GIT_CONFIG_NOSYSTEM", "1"), ("GIT_ATTR_NOSYSTEM", "1"), ("XDG_CONFIG_HOME", NO_FILE)];

fn fixture_git(cwd: &Path, args: &[&str]) {
    let out = mixdog_scm::git_launch::std_command()
        .envs(REPOSITORY_CONFIG_ONLY)
        .args(["-c", "user.name=test", "-c", "user.email=test@example.com", "-c", "maintenance.auto=false"])
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

pub(super) fn plain_empty_git_repo_template() -> PathBuf {
    cached_template("plain-empty-repo", "repo/.git/HEAD", |root| {
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        fixture_git(&repo, &["init", "-q"]);
        // Fourteen sample hooks Git never runs, which every copy of the template would write again.
        let hooks = repo.join(".git").join("hooks");
        if hooks.exists() {
            std::fs::remove_dir_all(hooks).unwrap();
        }
    })
}

pub(super) fn empty_git_repo_template() -> PathBuf {
    cached_template("empty-repo-autocrlf-false", "repo/.git/HEAD", |root| {
        let repo = root.join("repo");
        copy_tree(&plain_empty_git_repo_template().join("repo"), &repo);
        fixture_git(&repo, &["config", "core.autocrlf", "false"]);
    })
}

pub(super) fn seeded_git_repo_template(name: &str, autocrlf_false: bool, files: &[(&str, &[u8])]) -> PathBuf {
    cached_template(name, "repo/.git/HEAD", |root| {
        let repo = root.join("repo");
        let base = if autocrlf_false { empty_git_repo_template() } else { plain_empty_git_repo_template() };
        copy_tree(&base.join("repo"), &repo);
        for (rel, bytes) in files {
            let full = repo.join(rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(full, bytes).unwrap();
        }
        commit_all(&repo);
    })
}

/// A project folder and its review data as finished turns left them, made once by the product: `make` runs them in the folders it is
/// given, `ws` (a copy of the repository `repo`) and `data`.
pub(super) fn reviewed_template<F: Future<Output = ()>>(name: &str, repo: &Path, make: impl FnOnce(PathBuf, PathBuf) -> F + Send) -> PathBuf {
    cached_template(name, "made.json", |root| {
        let made = tempfile::tempdir().unwrap();
        let base = PathBuf::from(plain(&made.path().canonicalize().unwrap()));
        let (ws, data) = (base.join("ws"), base.join("data"));
        copy_tree(&repo.join("repo"), &ws);
        // The build is synchronous and the test that needs it already runs on a runtime.
        std::thread::scope(|scope| {
            let (ws, data) = (ws.clone(), data.clone());
            let runtime = || tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
            scope.spawn(move || runtime().block_on(make(ws, data))).join().unwrap();
        });
        copy_tree(&ws, &root.join("ws"));
        copy_tree_inner(&data, &root.join("data"));
        let file_id = super::recovery_fs::capture_root(&plain(&ws), "git").unwrap().file_id;
        let told = serde_json::json!({ "base": base.to_str().unwrap(), "fileId": file_id.to_string() });
        std::fs::write(root.join("made.json"), told.to_string()).unwrap();
    })
}

/// Copies a [`reviewed_template`] to `ws` and `data`; what its files say of the project folder's place and identity becomes the copy's.
pub(super) fn copy_reviewed(template: &Path, ws: &Path, data: &Path) {
    use super::shadow::shadow_dir_name;
    use super::shadow::shadow_key;
    let told: serde_json::Value = serde_json::from_slice(&std::fs::read(template.join("made.json")).unwrap()).unwrap();
    let made_ws = Path::new(told["base"].as_str().unwrap()).join("ws");
    let (old, new) = (plain(&made_ws), plain(ws));
    copy_tree(&template.join("ws"), ws);
    copy_tree_inner(&template.join("data"), data);
    let shadow = |root: &str| data.join("turn-worktree-snapshots-v1").join(shadow_dir_name(&shadow_key(root)));
    std::fs::rename(shadow(&old), shadow(&new)).unwrap();

    let file_id = super::recovery_fs::capture_root(&new, "git").unwrap().file_id;
    let mut moved = Vec::new();
    for spelled in [|path: &str| path.replace('\\', "\\\\"), |path: &str| path.to_owned(), |path: &str| path.replace('\\', "/"), |path: &str| shadow_key(path)]
    {
        moved.push((spelled(&old), spelled(&new)));
    }
    let identity = |id: &str| format!("\"file_id\":\"{id}\"");
    moved.push((identity(told["fileId"].as_str().unwrap()), identity(&file_id.to_string())));
    let mut files = vec![shadow(&new).join(super::shadow::SHADOW_OWNERSHIP_FILE), shadow(&new).join("objects/info/alternates")];
    let mut folders = vec![data.join("turn-snapshots")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|kind| kind == "json" || kind == "jsonl") {
                files.push(path);
            }
        }
    }
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, moved.iter().fold(text, |text, (old, new)| text.replace(old, new))).unwrap();
    }
}

/// Every file under `dir` with its bytes' length and a cheap checksum, for before/after comparison.
pub(super) fn tree_listing(dir: &Path) -> Vec<(String, u64, u64)> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, u64, u64)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(base, &path, out);
            } else {
                let bytes = std::fs::read(&path).unwrap();
                let sum = bytes.iter().fold(0u64, |a, b| a.wrapping_mul(31).wrapping_add(*b as u64));
                out.push((path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"), bytes.len() as u64, sum));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

/// Where a review starts is recorded where the turn's snapshot is taken: the turn's own tree under its
/// checkpoint, the thread's first tree for the session, the durable record again after a restart, and
/// nothing once the thread is forgotten.
#[tokio::test(flavor = "multi_thread")]
async fn review_starts_are_recorded_at_the_snapshot_and_forgotten_with_the_thread() {
    use mixdog_app_protocol::v2::domain::ReviewScope;
    use mixdog_scm::service::ReviewBases;

    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let (ws, data) = (base.join("ws"), base.join("data"));
    copy_tree(&seeded_git_repo_template("seeded-a-one-two", false, &[("a.txt", b"one\ntwo\n")]).join("repo"), &ws);
    let ws_text = plain(&ws);
    let thread = mixdog_protocol::ThreadId::from("s1");
    let (review, bases) = super::testing::review_with_bases(&data);
    let token = review.begin_turn(&ws_text, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await;
    let first = bases.base(&thread, ReviewScope::Turn, Some("cp1")).await.expect("the turn's start");
    assert_eq!(nodepath::resolve_host(&[&plain(&first.0)]), nodepath::resolve_host(&[&ws_text]));
    assert!(!first.1.0.is_empty());
    assert_eq!(bases.base(&thread, ReviewScope::Session, None).await.map(|b| b.1.0), Some(first.1.0.clone()), "the session starts at its first turn");
    std::fs::write(ws.join("a.txt"), "one\n2\n").unwrap();
    let change = CallChange {
        path: plain(&ws.join("a.txt")),
        new_path: None,
        before: ReviewContent::bytes(b"one\ntwo\n".to_vec()),
        after: ReviewContent::bytes(b"one\n2\n".to_vec()),
    };
    review.record_tool_changes("s1", &ws_text, vec![change]).await;
    assert!(review.complete_turn("s1", token.as_ref()).await);
    review.begin_turn(&ws_text, "s1", TurnOpen { checkpoint_id: "cp2".into() }).await;
    let second = bases.base(&thread, ReviewScope::Turn, Some("cp2")).await.expect("the second turn's start");
    assert_ne!(second.1.0, first.1.0, "the second turn starts from the edited tree");
    assert_eq!(bases.base(&thread, ReviewScope::Session, None).await.map(|b| b.1.0), Some(first.1.0.clone()), "the session start does not move");
    // A restarted process holds none; the sealed turn's durable record gives its start back.
    let (restarted, fresh) = super::testing::review_with_bases(&data);
    assert!(fresh.base(&thread, ReviewScope::Turn, Some("cp1")).await.is_none());
    assert!(restarted.restore_bases(&thread).await);
    assert_eq!(fresh.base(&thread, ReviewScope::Turn, Some("cp1")).await.map(|b| b.1.0), Some(first.1.0.clone()));
    TurnReviewApi::forget_session(&review, "s1");
    assert!(bases.base(&thread, ReviewScope::Turn, Some("cp1")).await.is_none() && bases.base(&thread, ReviewScope::Session, None).await.is_none());
}
/// The baseline tree and tool baselines live in the shadow repository (borrowing the user's
/// objects through `objects/info/alternates`): the user's `.git` gains no object, no ref and no
/// index change from a whole turn, its session review and its undo.
#[tokio::test(flavor = "multi_thread")]
async fn user_repository_is_never_written() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let (ws, data) = (base.join("ws"), base.join("data"));
    copy_tree(&seeded_git_repo_template("seeded-a-one-two", false, &[("a.txt", b"one\ntwo\n")]).join("repo"), &ws);
    let before = tree_listing(&ws.join(".git"));
    let ws_text = plain(&ws);
    let review = review_at(&data);
    let token = review.begin_turn(&ws_text, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await;
    std::fs::write(ws.join("a.txt"), "one\n2\n").unwrap();
    std::fs::write(ws.join("b.txt"), "new\n").unwrap();
    let change = |path: &str, before: ReviewContent, after: &str| CallChange {
        path: plain(&ws.join(path)),
        new_path: None,
        before,
        after: ReviewContent::bytes(after.as_bytes().to_vec()),
    };
    review
        .record_tool_changes(
            "s1",
            &ws_text,
            vec![change("a.txt", ReviewContent::bytes(b"one\ntwo\n".to_vec()), "one\n2\n"), change("b.txt", ReviewContent::Absent, "new\n")],
        )
        .await;
    let reply = review.turn_review_diff(&ws_text, "s1", ReviewRead::default()).await;
    assert_eq!(reply["files"].as_array().unwrap().len(), 2);
    assert!(review.complete_turn("s1", token.as_ref()).await);
    review.session_review_diff(&ws_text, "s1").await;
    review.revert_turn_review(&ws_text, "s1", "cp1").await.unwrap();
    assert_eq!(tree_listing(&ws.join(".git")), before, "the user's .git changed");
    // The baseline lives in the shadow repository: one directory under the snapshot store, with
    // the user's objects borrowed.
    let shadows: Vec<PathBuf> = std::fs::read_dir(data.join("turn-worktree-snapshots-v1")).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(shadows.len(), 1);
    let name = shadows[0].file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.len() == 24 && name.bytes().all(|b| b.is_ascii_hexdigit()), "{name}");
    let alternates = std::fs::read_to_string(shadows[0].join("objects").join("info").join("alternates")).unwrap();
    assert!(alternates.lines().any(|l| nodepath::resolve_host(&[l]) == nodepath::resolve_host(&[&plain(&ws.join(".git").join("objects"))])), "{alternates}");
    assert!(shadows[0].join("objects").read_dir().unwrap().count() > 2, "the baseline objects are in the shadow repository");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_undo_snapshots_usage_busy_refusal_clear_and_reseed_preserve_hardlinks() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let (ws, non_git, data) = (base.join("ws"), base.join("plain-dir"), base.join("data"));
    std::fs::create_dir_all(&non_git).unwrap();
    copy_tree(&seeded_git_repo_template("seeded-a-one-two", false, &[("a.txt", b"one\ntwo\n")]).join("repo"), &ws);
    let ws_text = plain(&ws);
    let review = review_at(&data);

    // Non-Git directory reports no repository root and initializes nothing.
    let no_git = review.project_undo_snapshots_usage(&plain(&non_git)).await.unwrap();
    assert_eq!(no_git.repository_root, None);
    assert!(!no_git.exists);
    assert_eq!(no_git.bytes, 0);
    assert!(!no_git.busy);

    // Reading usage before any turn must not initialize shadow storage.
    let before = review.project_undo_snapshots_usage(&ws_text).await.unwrap();
    assert!(before.repository_root.is_some());
    assert!(!before.exists);
    assert_eq!(before.bytes, 0);
    assert!(!before.busy);
    assert!(!data.join("turn-worktree-snapshots-v1").exists());

    // An active unsealed turn marks usage busy and refuses clear.
    let token = review.begin_turn(&ws_text, "s1", TurnOpen { checkpoint_id: "cp1".into() }).await.unwrap();
    let during = review.project_undo_snapshots_usage(&ws_text).await.unwrap();
    assert!(during.exists && during.bytes > 0 && during.busy);
    let err = review.clear_project_undo_snapshots(&ws_text, during.bytes).await.unwrap_err();
    assert_eq!(err.code, Some(mixdog_protocol::TurnReviewErrorCode::TurnRunning));

    // After sealing, an unreadable undo-ops manifest fails closed (busy) until cleared.
    assert!(review.complete_turn("s1", Some(&token)).await);
    start_capture_done(&review, "s1").await;
    let corrupt_op = data.join("turn-snapshots").join("undo-ops").join("corrupt-op");
    std::fs::create_dir_all(&corrupt_op).unwrap();
    std::fs::write(corrupt_op.join("manifest.json"), b"{not valid json").unwrap();
    let corrupt_usage = review.project_undo_snapshots_usage(&ws_text).await.unwrap();
    assert!(corrupt_usage.busy, "unreadable undo-ops manifest must fail closed");
    let corrupt_err = review.clear_project_undo_snapshots(&ws_text, corrupt_usage.bytes).await.unwrap_err();
    assert_eq!(corrupt_err.code, Some(mixdog_protocol::TurnReviewErrorCode::TurnRunning));
    std::fs::remove_dir_all(&corrupt_op).unwrap();

    // Once idle, a hardlinked readonly external file stays intact and readonly across cleanup.
    let shadows: Vec<PathBuf> = std::fs::read_dir(data.join("turn-worktree-snapshots-v1")).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(shadows.len(), 1);
    let external = base.join("shared-git-object.bin");
    std::fs::write(&external, b"shared readonly object").unwrap();
    let original = std::fs::metadata(&external).unwrap().permissions();
    let mut ro = original.clone();
    ro.set_readonly(true);
    std::fs::set_permissions(&external, ro).unwrap();
    std::fs::hard_link(&external, shadows[0].join("hardlinked-object.bin")).unwrap();

    let stale = review.clear_project_undo_snapshots(&ws_text, corrupt_usage.bytes).await.unwrap_err();
    assert!(stale.message.contains("size changed"));
    assert!(shadows[0].join("hardlinked-object.bin").exists());
    let refreshed = review.project_undo_snapshots_usage(&ws_text).await.unwrap();
    let cleared = review.clear_project_undo_snapshots(&ws_text, refreshed.bytes).await.unwrap();
    assert!(cleared.cleared);
    assert!(cleared.freed_bytes > 0);
    assert_eq!(cleared.remaining_bytes, 0);
    assert!(!shadows[0].exists());
    assert_eq!(std::fs::read(&external).unwrap(), b"shared readonly object");
    assert!(std::fs::metadata(&external).unwrap().permissions().readonly(), "external hardlink readonly permission must stay intact");

    std::fs::set_permissions(&external, original).unwrap();

    // Subsequent turns recreate a clean shadow repository safely.
    let token2 = review.begin_turn(&ws_text, "s1", TurnOpen { checkpoint_id: "cp2".into() }).await.unwrap();
    assert!(review.complete_turn("s1", Some(&token2)).await);
    start_capture_done(&review, "s1").await;
    let after = review.project_undo_snapshots_usage(&ws_text).await.unwrap();
    assert!(after.exists && after.bytes > 0 && !after.busy);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_undo_snapshots_stay_protected_during_edits_beyond_the_turn_cache_limit() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let (ws_target, ws_other, data) = (base.join("ws-target"), base.join("ws-other"), base.join("data"));
    let template = seeded_git_repo_template("seeded-a-one-two", false, &[("a.txt", b"one\ntwo\n")]);
    copy_tree(&template.join("repo"), &ws_target);
    std::fs::create_dir(&ws_other).unwrap();
    let target_text = plain(&ws_target);
    let other_text = plain(&ws_other);
    let review = review_at(&data);

    let token0 = review.begin_turn(&target_text, "s-evicted", TurnOpen { checkpoint_id: "cp-evicted".into() }).await.unwrap();

    // Open 33 concurrent unsealed turns on `ws_other`, forcing `s-evicted` past `TURN_CACHE_MAX` (32).
    let mut other_tokens = Vec::with_capacity(33);
    for i in 0..33 {
        let session = format!("s-other-{i}");
        let token = review.begin_turn(&other_text, &session, TurnOpen { checkpoint_id: format!("cp-other-{i}") }).await.unwrap();
        other_tokens.push((session, token));
    }

    std::fs::write(ws_target.join("a.txt"), "after\n").unwrap();
    let change = CallChange {
        path: plain(&ws_target.join("a.txt")),
        new_path: None,
        before: ReviewContent::bytes(b"one\ntwo\n".to_vec()),
        after: ReviewContent::bytes(b"after\n".to_vec()),
    };
    review.record_tool_changes("s-evicted", &target_text, vec![change]).await;
    let during = review.project_undo_snapshots_usage(&target_text).await.unwrap();
    assert!(during.exists && during.busy, "unsealed turn must keep target project busy");
    let err = review.clear_project_undo_snapshots(&target_text, during.bytes).await.unwrap_err();
    assert_eq!(err.code, Some(mixdog_protocol::TurnReviewErrorCode::TurnRunning));

    assert!(review.complete_turn("s-evicted", Some(&token0)).await, "the original turn token must still complete the edited turn");
    start_capture_done(&review, "s-evicted").await;

    let idle = review.project_undo_snapshots_usage(&target_text).await.unwrap();
    assert!(idle.exists && !idle.busy, "target project becomes idle once the turn completes");
    let cleared = review.clear_project_undo_snapshots(&target_text, idle.bytes).await.unwrap();
    assert!(cleared.cleared && cleared.remaining_bytes == 0);

    for (session, token) in other_tokens {
        assert!(review.complete_turn(&session, Some(&token)).await, "turn {session} must complete");
    }
    let reg = review.inner.reg();
    assert!(reg.turns.len() <= 32);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clear_project_undo_snapshots_refuses_when_nested_checkout_disappears_without_touching_parent() {
    let dir = tempfile::tempdir().unwrap();
    let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
    let (parent, data) = (base.join("parent"), base.join("data"));
    let nested = parent.join("nested");
    let template = seeded_git_repo_template("seeded-a-one-two", false, &[("a.txt", b"one\ntwo\n")]);
    copy_tree(&template.join("repo"), &parent);
    let parent_text = plain(&parent);
    let nested_text = plain(&nested);
    let review = review_at(&data);

    let parent_token = review.begin_turn(&parent_text, "s-parent", TurnOpen { checkpoint_id: "cp-parent".into() }).await.unwrap();
    assert!(review.complete_turn("s-parent", Some(&parent_token)).await);

    copy_tree(&template.join("repo"), &nested);
    let nested_token = review.begin_turn(&nested_text, "s-nested", TurnOpen { checkpoint_id: "cp-nested".into() }).await.unwrap();
    assert!(review.complete_turn("s-nested", Some(&nested_token)).await);

    let admitted_nested_root = review.project_undo_snapshots_root(&nested_text).await.expect("nested checkout resolves its own root");
    let parent_before = review.project_undo_snapshots_usage(&parent_text).await.unwrap();
    assert!(parent_before.exists && parent_before.bytes > 0);
    let shadows_before: usize = std::fs::read_dir(data.join("turn-worktree-snapshots-v1")).unwrap().count();
    assert_eq!(shadows_before, 2);

    // 1. Nested `.git` disappears while `nested` directory remains: Git climbs to `parent`, so clear must refuse instead of deleting `parent`'s snapshots.
    std::fs::rename(nested.join(".git"), base.join("disappeared-nested-git")).unwrap();
    let climbed = review.project_undo_snapshots_root(&admitted_nested_root).await;
    assert_eq!(climbed.as_deref(), parent_before.repository_root.as_deref());
    let mismatch_err = review
        .clear_project_undo_snapshots(&admitted_nested_root, parent_before.bytes)
        .await
        .expect_err("clearing an admitted nested checkout whose .git vanished must not fall back to parent repo");
    assert_eq!(mismatch_err.code, None);

    let parent_after_climb = review.project_undo_snapshots_usage(&parent_text).await.unwrap();
    assert!(parent_after_climb.exists);
    assert_eq!(parent_after_climb.bytes, parent_before.bytes);
    assert_eq!(std::fs::read_dir(data.join("turn-worktree-snapshots-v1")).unwrap().count(), 2);

    // 2. Nested directory disappears completely: discovery returns `None`, so clear must error rather than silently returning no-op success.
    std::fs::rename(&nested, base.join("disappeared-nested")).unwrap();
    assert_eq!(review.project_undo_snapshots_root(&admitted_nested_root).await, None);
    let missing_err = review
        .clear_project_undo_snapshots(&admitted_nested_root, parent_before.bytes)
        .await
        .expect_err("clearing a disappeared checkout must return an error");
    assert_eq!(missing_err.code, None);

    let parent_after_remove = review.project_undo_snapshots_usage(&parent_text).await.unwrap();
    assert!(parent_after_remove.exists);
    assert_eq!(parent_after_remove.bytes, parent_before.bytes);
}
