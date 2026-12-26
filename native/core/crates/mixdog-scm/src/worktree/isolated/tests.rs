#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test fixture setup on temp dirs")]

use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::engine::Scm;
use crate::golden_tests::append_config;
use crate::golden_tests::blob;
use crate::golden_tests::rev;
use crate::testing::TestProcesses;
use crate::worktree::manager::Worktrees;

use super::CreateWorkerRequest;
use super::ISOLATED_STORE_DIR;
use super::IntegrateWorkerRequest;
use super::IsolatedWorkers;
use super::IsolationLimits;
use super::IsolationReason;

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = crate::git_launch::std_command()
        .current_dir(cwd)
        .env("GIT_AUTHOR_NAME", "Mixdog Test")
        .env("GIT_AUTHOR_EMAIL", "test@mixdog.local")
        .env("GIT_COMMITTER_NAME", "Mixdog Test")
        .env("GIT_COMMITTER_EMAIL", "test@mixdog.local")
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("git {args:?} failed to spawn: {e}"));
    assert!(
        out.status.success(),
        "git {args:?} failed in {}: stdout={} stderr={}",
        cwd.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn init_repo(dir: &Path) {
    crate::golden_tests::copy_tree(&crate::golden_tests::empty_repo_template().join("repo"), dir);
    append_config(dir, "[user]\n\tname = Mixdog Test\n\temail = test@mixdog.local\n");
}

/// Project files that `python -m` run in `project` finds before the installed modules: a `venv` without the bundled pip and a
/// `pip` that only records its arguments in the environment's `pip-args.txt`. The real pair unpacks and imports pip for
/// seconds to install nothing; `worktreeinclude_links_copies_and_dependency_setup` runs it.
fn write_quick_python_modules(project: &Path) {
    write_file(
        &project.join("venv.py"),
        "import os, sys\nsys.path.remove(os.path.dirname(__file__))\nimport venv\nvenv.main(['--without-pip', *sys.argv[1:]])\n",
    );
    write_file(&project.join("pip.py"), "import pathlib, sys\npathlib.Path(sys.prefix, 'pip-args.txt').write_text(' '.join(sys.argv[1:]))\n");
}

fn isolated_sub_origin_template(name: &str, content: &str) -> PathBuf {
    crate::golden_tests::cached_template(name, "ready", |root| {
        let sub_origin = root.join("sub-origin");
        std::fs::create_dir_all(&sub_origin).unwrap();
        init_repo(&sub_origin);
        write_file(&sub_origin.join("sub.txt"), content);
        git(&sub_origin, &["add", "."]);
        git(&sub_origin, &["commit", "-m", "sub base"]);
        std::fs::write(root.join("ready"), b"1").unwrap();
    })
}

fn isolated_unchanged_submodule_repo_template() -> PathBuf {
    let sub_origin = isolated_sub_origin_template("isolated-sub-origin-unchanged", "sub-base\n").join("sub-origin");
    crate::golden_tests::cached_template("isolated-unchanged-submodule-repo", "ready", |root| {
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        write_file(&repo.join(".gitignore"), ".env.local\n*.log\n");
        write_file(&repo.join(".worktreeinclude"), "copy .env.local\n");
        write_file(&repo.join("tracked.txt"), "base\n");
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "base"]);
        git(&repo, &["-c", "protocol.file.allow=always", "submodule", "add", &sub_origin.to_string_lossy(), "sub"]);
        git(&repo, &["commit", "-m", "add submodule"]);
        std::fs::write(root.join("ready"), b"1").unwrap();
    })
}

fn isolated_integrate_submodule_repo_template() -> PathBuf {
    let sub_origin = isolated_sub_origin_template("isolated-sub-origin-integrate", "v1\n").join("sub-origin");
    crate::golden_tests::cached_template("isolated-integrate-submodule-repo", "ready", |root| {
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        write_file(&repo.join("a.txt"), "a-base\n");
        write_file(&repo.join("z.txt"), "z-base\n");
        write_file(&repo.join(".gitattributes"), "z.txt filter=failwrite\n");
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "base"]);
        git(&repo, &["-c", "protocol.file.allow=always", "submodule", "add", &sub_origin.to_string_lossy(), "sub"]);
        git(&repo, &["commit", "-m", "add submodule"]);
        std::fs::write(root.join("ready"), b"1").unwrap();
    })
}

fn make_engine(data_dir: &Path) -> Arc<IsolatedWorkers> {
    let tokens = mixdog_rt::testing::tokens();
    let processes = TestProcesses::shared();
    let scm = Scm::new(processes.clone(), tokens.maintenance_io, data_dir.to_path_buf());
    let worktrees = Arc::new(Worktrees::new(scm, data_dir.to_path_buf()));
    Arc::new(IsolatedWorkers::new(worktrees, processes))
}

fn write_file(path: &Path, bytes: impl AsRef<[u8]>) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, bytes).unwrap();
}

async fn verify_dirty_snapshot_scenario(lead_top: &Path, lead_cwd: &Path, data: &Path, label: &str) {
    let iso = make_engine(data);
    let cancel = CancellationToken::new();

    // Prepare Lead dirt:
    // - tracked.txt: HEAD="v0", index="v1", worktree="v2"
    // - untracked_dep.txt: non-ignored untracked file
    // - ignored.log: ignored file (must NOT be copied to worker)
    // - deleted.txt: tracked file deleted from working tree
    write_file(&lead_top.join("tracked.txt"), "v1\n");
    git(lead_top, &["add", "tracked.txt"]);
    write_file(&lead_top.join("tracked.txt"), "v2\n");
    write_file(&lead_top.join("untracked_dep.txt"), "dep-value\n");
    write_file(&lead_top.join("ignored.log"), "secret-ignored\n");
    std::fs::remove_file(lead_top.join("deleted.txt")).unwrap();

    let worker = iso
        .create_worker(
            CreateWorkerRequest {
                lead_cwd: lead_cwd.to_path_buf(),
                owner_session_id: format!("lead-{label}"),
                worker_tag: format!("w-{label}"),
                limits: IsolationLimits::default(),
            },
            &cancel,
        )
        .await
        .unwrap();

    let wt_root = PathBuf::from(&worker.worktree_root);
    let eff_cwd = PathBuf::from(&worker.effective_cwd);
    assert!(eff_cwd.exists(), "effective cwd must exist for {label}");

    // Worker sees staged+unstaged effective tree, untracked dep, and deletion; ignored file excluded.
    assert_eq!(std::fs::read_to_string(wt_root.join("tracked.txt")).unwrap(), "v2\n");
    assert_eq!(blob(&wt_root, ":tracked.txt"), "v1\n");
    assert_eq!(std::fs::read_to_string(wt_root.join("untracked_dep.txt")).unwrap(), "dep-value\n");
    assert!(!wt_root.join("deleted.txt").exists(), "worker must see tracked deletion");
    assert!(!wt_root.join("ignored.log").exists(), "ignored file must NOT be copied to worker");

    // Worker works across multiple turns in its copy; nothing reaches Lead's tree before integrate.
    write_file(&eff_cwd.join("worker_added.txt"), format!("turn1-{label}\n"));
    write_file(&wt_root.join("tracked.txt"), "v2+turn1\n");
    assert_eq!(std::fs::read_to_string(lead_top.join("tracked.txt")).unwrap(), "v2\n");
    assert!(!lead_cwd.join("worker_added.txt").exists());

    // Second turn refines the same files in the persistent copy.
    write_file(&eff_cwd.join("worker_added.txt"), format!("from-{label}\n"));
    write_file(&wt_root.join("tracked.txt"), "v2+worker\n");
    assert_eq!(std::fs::read_to_string(lead_top.join("tracked.txt")).unwrap(), "v2\n");
    assert_eq!(blob(lead_top, ":tracked.txt"), "v1\n");

    let res = iso
        .integrate_worker(
            IntegrateWorkerRequest { worker_id: worker.id.clone(), lead_cwd: lead_cwd.to_path_buf(), owner_session_id: Some(format!("lead-{label}")) },
            &cancel,
        )
        .await
        .unwrap();
    assert!(res.copy_removed, "clean integrate must remove the copy");
    assert!(!wt_root.exists(), "worktree root must be removed after clean integrate");
    assert!(iso.get_worker(&worker.id, &cancel).await.unwrap().is_none());

    // Patch touched ONLY worker's own changes, never inherited dirt.
    assert!(!res.touched_paths.iter().any(|p| p == "untracked_dep.txt"), "inherited untracked must not be touched: {:?}", res.touched_paths);
    assert!(!res.touched_paths.iter().any(|p| p == "deleted.txt"), "inherited deletion must not be touched: {:?}", res.touched_paths);
    assert!(res.touched_paths.iter().any(|p| p == "tracked.txt"));
    assert!(res.touched_paths.iter().any(|p| p.ends_with("worker_added.txt")));

    // Lead's working tree receives worker edits unstaged, while Lead's staged index stays v1 intact!
    assert_eq!(std::fs::read_to_string(lead_top.join("tracked.txt")).unwrap(), "v2+worker\n");
    assert_eq!(blob(lead_top, ":tracked.txt"), "v1\n", "Lead's staged index must remain intact");
    assert_eq!(std::fs::read_to_string(lead_cwd.join("worker_added.txt")).unwrap(), format!("from-{label}\n"));
    assert_eq!(std::fs::read_to_string(lead_top.join("untracked_dep.txt")).unwrap(), "dep-value\n");
    assert!(!lead_top.join("deleted.txt").exists());
    assert_eq!(std::fs::read_to_string(lead_top.join("ignored.log")).unwrap(), "secret-ignored\n");
}

/// Staged+unstaged edits to one file, untracked dep, unrelated deletion:
/// tested on main checkout, linked worktree, and project subfolder.
#[tokio::test]
async fn dirty_lead_snapshot_main_linked_worktree_and_subfolder() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);

    write_file(&repo.join(".gitignore"), "*.log\n");
    write_file(&repo.join("tracked.txt"), "v0\n");
    write_file(&repo.join("deleted.txt"), "gone\n");
    write_file(&repo.join("sub/pkg/keep.txt"), "sub\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    verify_dirty_snapshot_scenario(&repo, &repo, &data, "main").await;

    let linked = tmp.path().join("linked-wt");
    git(&repo, &["worktree", "add", "-b", "feat-linked", linked.to_str().unwrap(), "HEAD"]);
    verify_dirty_snapshot_scenario(&linked, &linked, &data, "linked").await;

    let linked_sub = tmp.path().join("linked-sub-wt");
    git(&repo, &["worktree", "add", "-b", "feat-sub", linked_sub.to_str().unwrap(), "HEAD"]);
    verify_dirty_snapshot_scenario(&linked_sub, &linked_sub.join("sub/pkg"), &data, "subfolder").await;
}

/// Whole-patch integrate covers binary edits, renames, deletions, multi-turn commits inside the
/// copy, and no-op integrate when the copy has no effective diff.
#[tokio::test]
async fn binary_rename_delete_multiturn_commits_and_noop_integrate() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);

    let bin_v1: Vec<u8> = vec![0x00, 0x01, 0x02, 0xFF, 0x10, 0x20];
    let bin_v2: Vec<u8> = vec![0x00, 0x01, 0xFE, 0xFF, 0x42, 0x99, 0x00];
    write_file(&repo.join("asset.bin"), &bin_v1);
    write_file(&repo.join("old.txt"), "rename me\nline2\n");
    write_file(&repo.join("drop.txt"), "delete me\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();

    // (a) Worker edits binary, renames file, deletes file, and commits part of it inside its copy.
    let w1 = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w1".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let wt1 = PathBuf::from(&w1.effective_cwd);
    write_file(&wt1.join("asset.bin"), &bin_v2);
    git(&wt1, &["mv", "old.txt", "renamed.txt"]);
    git(&wt1, &["add", "asset.bin"]);
    git(&wt1, &["commit", "-m", "worker intermediate commit"]);
    std::fs::remove_file(wt1.join("drop.txt")).unwrap();

    let head_before = rev(&repo, "HEAD");
    let res = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w1.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap();
    assert!(res.copy_removed);
    assert!(!wt1.exists());
    // Lead's HEAD and index are untouched; all changes land unstaged.
    assert_eq!(rev(&repo, "HEAD"), head_before);
    assert!(git(&repo, &["diff", "--cached", "--name-only"]).trim().is_empty(), "integrate must apply unstaged");
    assert_eq!(std::fs::read(repo.join("asset.bin")).unwrap(), bin_v2);
    assert!(!repo.join("old.txt").exists());
    assert_eq!(std::fs::read_to_string(repo.join("renamed.txt")).unwrap(), "rename me\nline2\n");
    assert!(!repo.join("drop.txt").exists());

    // (b) Worker with no effective diff: integrate removes copy cleanly with empty touched_paths.
    let w2 = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w2".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let wt2 = PathBuf::from(&w2.effective_cwd);
    let noop = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w2.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap();
    assert!(noop.copy_removed);
    assert!(noop.touched_paths.is_empty());
    assert!(!wt2.exists());
}

#[tokio::test]
async fn non_git_and_oversized_dirt_refuse_with_typed_reasons() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let iso = make_engine(&data);
    let cancel = CancellationToken::new();

    let plain = tmp.path().join("plain-dir");
    std::fs::create_dir_all(&plain).unwrap();
    let err = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: plain, owner_session_id: "lead".into(), worker_tag: "w".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap_err();
    assert_eq!(err.reason, IsolationReason::NotAGitRepo);

    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    write_file(&repo.join("a.txt"), "base\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    write_file(&repo.join("u1.txt"), "111");
    write_file(&repo.join("u2.txt"), "222");
    write_file(&repo.join("u3.txt"), "333");
    let too_many = iso
        .create_worker(
            CreateWorkerRequest {
                lead_cwd: repo.clone(),
                owner_session_id: "lead".into(),
                worker_tag: "w".into(),
                limits: IsolationLimits { max_untracked_files: 2, max_untracked_bytes: 1024 * 1024 },
            },
            &cancel,
        )
        .await
        .unwrap_err();
    assert_eq!(too_many.reason, IsolationReason::TooLarge);

    let too_big = iso
        .create_worker(
            CreateWorkerRequest {
                lead_cwd: repo.clone(),
                owner_session_id: "lead".into(),
                worker_tag: "w".into(),
                limits: IsolationLimits { max_untracked_files: 100, max_untracked_bytes: 5 },
            },
            &cancel,
        )
        .await
        .unwrap_err();
    assert_eq!(too_big.reason, IsolationReason::TooLarge);
}

/// `.worktreeinclude` links & copies, safe unlink on copy removal, and dependency setup in worker copy.
#[tokio::test]
async fn worktreeinclude_links_copies_and_dependency_setup() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);

    write_file(&repo.join(".gitignore"), "node_modules/\n.env.local\n*.cache\n");
    write_file(&repo.join(".worktreeinclude"), "link node_modules\ncopy .env.local\n*.cache\n");
    write_file(&repo.join("app.js"), "module.exports = { v: 1 };\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    write_file(&repo.join("node_modules/helper/index.js"), "module.exports = { ok: () => 'from-node-modules' };\n");
    write_file(&repo.join(".env.local"), "TOKEN=local-secret\n");
    write_file(&repo.join("data.cache"), "cached-blob\n");

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();

    let w1 = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w1".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let wt1 = PathBuf::from(&w1.effective_cwd);
    assert!(wt1.join("node_modules/helper/index.js").exists(), "worker copy must have linked node_modules");
    assert_eq!(std::fs::read_to_string(wt1.join(".env.local")).unwrap(), "TOKEN=local-secret\n");
    assert_eq!(std::fs::read_to_string(wt1.join("data.cache")).unwrap(), "cached-blob\n");

    write_file(&wt1.join("app.js"), "module.exports = { v: 2 };\n");

    // Removing the worker must abort without deleting Lead's linked target if unlinking the
    // junction/symlink fails, and once unblocked integrate removes the copy with Lead's target intact.
    {
        #[cfg(windows)]
        let _blocker = {
            let link_path = wt1.join("node_modules");
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&link_path)
                .unwrap()
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&wt1, std::fs::Permissions::from_mode(0o555)).unwrap();
        }
        let blocked = iso.remove_worker(&w1.id, &cancel).await;
        assert!(blocked.is_err(), "remove_worker must fail instead of deleting through an unremovable link");
        assert!(repo.join("node_modules/helper/index.js").exists(), "failed link unlink must never delete Lead's target folder");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&wt1, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    let res = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w1.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap();
    assert!(res.copy_removed);
    assert_eq!(res.touched_paths, vec!["app.js"], "ignored includes must never pollute integrated patch");
    assert!(repo.join("node_modules/helper/index.js").exists(), "Lead's linked node_modules must stay intact");
    assert_eq!(std::fs::read_to_string(repo.join("app.js")).unwrap(), "module.exports = { v: 2 };\n");

    // Dependency installation: offline Python `requirements.txt` installs `.venv` in the worker copy.
    let dep_repo = tmp.path().join("dep-repo");
    std::fs::create_dir_all(&dep_repo).unwrap();
    init_repo(&dep_repo);
    write_file(&dep_repo.join(".gitignore"), ".venv/\n");
    write_file(&dep_repo.join("requirements.txt"), "# offline venv verification\n");
    write_file(&dep_repo.join("app.py"), "VALUE = 1\n");
    git(&dep_repo, &["add", "."]);
    git(&dep_repo, &["commit", "-m", "base"]);

    let w_dep = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: dep_repo.clone(), owner_session_id: "lead".into(), worker_tag: "w-dep".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let wt_dep = PathBuf::from(&w_dep.effective_cwd);
    let venv_python = if cfg!(windows) { ".venv/Scripts/python.exe" } else { ".venv/bin/python" };
    assert!(wt_dep.join(venv_python).exists(), "dependency installation must create .venv in the worker copy");
    write_file(&wt_dep.join("app.py"), "VALUE = 2\n");

    let dep_res = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w_dep.id.clone(), lead_cwd: dep_repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap();
    assert!(dep_res.copy_removed);
    assert_eq!(dep_res.touched_paths, vec!["app.py"]);
    assert_eq!(std::fs::read_to_string(dep_repo.join("app.py")).unwrap(), "VALUE = 2\n");
}

/// Project folders `dirs` of a repository, each a pip project the main checkout installed, so its setup is planned: a `venv`
/// step run by `venv.py` with the given source, then a `pip` step run by the environment's own Python.
fn write_pip_projects(repo: &Path, dirs: &[(&str, &str)]) {
    init_repo(repo);
    write_file(&repo.join(".gitignore"), ".venv/\n__pycache__/\n.env.local\n");
    write_file(&repo.join(".env.local"), "A=1\n");
    write_file(&repo.join("app.py"), "VALUE = 1\n");
    for (dir, venv) in dirs {
        let project = repo.join(dir);
        write_quick_python_modules(&project);
        write_file(&project.join("requirements.txt"), "# offline\n");
        if !venv.is_empty() {
            write_file(&project.join("venv.py"), venv);
        }
        std::fs::create_dir_all(project.join(".venv")).unwrap();
    }
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "base"]);
}

const FAILING_VENV: &str = "import sys\nopen('left.txt', 'w').write('junk')\nopen('requirements.txt', 'a').write('# junk')\nopen('../.env.local', 'a').write('B=2')\nprint('TOKEN=output-secret')\nsys.exit(3)\n";

/// A setup command that fails and one that cannot start are named in the copy's record without their output, the others still run, and
/// whatever a finished or a failed one left belongs to the copy's baseline, not to the worker's change.
#[tokio::test]
async fn failed_dependency_setups_are_named_and_what_setups_left_is_never_integrated() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let made = "import os, sys\nopen('made.txt', 'w').write('made')\nsys.path.remove(os.path.dirname(__file__))\nimport venv\nvenv.main(['--without-pip', *sys.argv[1:]])\n";
    write_pip_projects(&repo, &[("a", FAILING_VENV), ("b", made), ("c", FAILING_VENV)]);
    write_file(&repo.join("app.py"), "VALUE = 2\n");
    git(&repo, &["add", "app.py"]);
    write_file(&repo.join("app.py"), "VALUE = 3\n");

    let iso = make_engine(&tmp.path().join("data"));
    let cancel = CancellationToken::new();
    let worker = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();

    let failures = &worker.setup_failures;
    assert_eq!(failures.len(), 4, "{failures:#?}");
    for (at, dir) in [(0, "a"), (2, "c")] {
        let (exited, unstarted) = (&failures[at], &failures[at + 1]);
        assert!(exited.starts_with(&format!("pip ({dir}): \"")) && exited.ends_with("\" -m venv .venv (exit code 3)"), "{exited}");
        assert!(unstarted.starts_with(&format!("pip ({dir}): \"")) && unstarted.ends_with("-r requirements.txt (could not be started)"), "{unstarted}");
    }
    assert_eq!(iso.get_worker(&worker.id, &cancel).await.unwrap().unwrap().setup_failures, *failures);

    let copy = PathBuf::from(&worker.worktree_root);
    assert!(copy.join("b/.venv/pip-args.txt").exists(), "the setups after a failed one still run");
    assert_eq!(std::fs::read_to_string(copy.join("b/made.txt")).unwrap(), "made", "what a completed setup left stays");
    assert_eq!(std::fs::read_to_string(copy.join("a/left.txt")).unwrap(), "junk", "and what a failed one left");
    assert!(iso.worker_is_unchanged(&worker, &cancel).await.unwrap(), "the setup's own files are no change of the worker");
    assert_eq!(rev(&repo, &format!("{}^{{tree}}", worker.base_ref)), worker.baseline_tree, "the baseline is pinned");
    assert_eq!(blob(&copy, ":app.py"), "VALUE = 2\n", "the staged state survives the setup");

    write_file(&copy.join("app.py"), "VALUE = 4\n");
    let res = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: worker.id, lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap();
    assert_eq!(res.touched_paths, ["app.py"], "nothing a setup left is taken for the worker's change");
    assert!(!repo.join("a/left.txt").exists() && !repo.join("b/made.txt").exists(), "nor reaches the Lead's tree");
}

/// A cancel while a later setup runs is a cancellation, whatever failed before it, and leaves no copy.
#[tokio::test]
async fn a_cancel_after_a_failed_dependency_setup_stays_a_cancellation() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, data, running) = (tmp.path().join("repo"), tmp.path().join("data"), tmp.path().join("running"));
    std::fs::create_dir_all(&repo).unwrap();
    let blocking = format!("import time\nopen({:?}, 'w').close()\ntime.sleep(600)\n", running.to_string_lossy());
    write_pip_projects(&repo, &[("a", FAILING_VENV), ("b", &blocking)]);

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();
    let create = iso.create_worker(
        CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w".into(), limits: IsolationLimits::default() },
        &cancel,
    );
    let stop = async {
        while !running.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        cancel.cancel();
    };
    tokio::pin!(create);
    let created = tokio::select! {
        created = &mut create => created,
        () = stop => create.await,
    };
    assert_eq!(created.unwrap_err().reason, IsolationReason::Cancelled);
    assert!(iso.list_workers_whole(&CancellationToken::new()).await.unwrap().is_empty());
    assert_eq!(git(&repo, &["worktree", "list"]).lines().count(), 1, "the cancelled copy is removed");
}

/// Unchanged detection checks HEAD, index, working tree, copied `.worktreeinclude` files, and
/// submodules, while uncopied ignored files (caches, logs, build output) never block removal.
#[tokio::test]
async fn unchanged_check_preserves_copied_ignored_staged_and_submodule_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    crate::golden_tests::copy_tree(&isolated_unchanged_submodule_repo_template().join("repo"), &repo);
    write_file(&repo.join(".env.local"), "SECRET=1111\n");

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();

    // (a) Edit ONLY copied ignored `.env.local` (same byte length as baseline!).
    let w_env = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "env".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    iso.bind_worker_session(&w_env.id, "s-env", &cancel).await.unwrap();
    write_file(&PathBuf::from(&w_env.effective_cwd).join(".env.local"), "SECRET=2222\n");
    iso.remove_build_for_session("s-env", &cancel).await.unwrap();
    assert!(Path::new(&w_env.worktree_root).exists(), "copy with edited .env.local must NOT be deleted on close");
    assert_eq!(std::fs::read_to_string(PathBuf::from(&w_env.effective_cwd).join(".env.local")).unwrap(), "SECRET=2222\n");
    assert!(!Path::new(&w_env.build_dir).exists(), "build dir still drops on close");

    // (b) Stage a change in index then restore working file to baseline.
    let w_idx = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "idx".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    iso.bind_worker_session(&w_idx.id, "s-idx", &cancel).await.unwrap();
    let wt_idx = PathBuf::from(&w_idx.effective_cwd);
    write_file(&wt_idx.join("tracked.txt"), "staged-different\n");
    git(&wt_idx, &["add", "tracked.txt"]);
    write_file(&wt_idx.join("tracked.txt"), "base\n");
    iso.remove_build_for_session("s-idx", &cancel).await.unwrap();
    assert!(Path::new(&w_idx.worktree_root).exists(), "copy with staged index differing from working file must NOT be deleted");
    assert!(git(&wt_idx, &["diff", "--cached", "--name-only"]).contains("tracked.txt"));

    // (c) Edit inside an initialized submodule without changing the gitlink OID.
    let w_sub = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "sub".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    iso.bind_worker_session(&w_sub.id, "s-sub", &cancel).await.unwrap();
    let wt_sub = PathBuf::from(&w_sub.effective_cwd);
    git(&wt_sub, &["-c", "protocol.file.allow=always", "submodule", "update", "--init"]);
    write_file(&wt_sub.join("sub/sub.txt"), "sub-worker-edit\n");
    iso.remove_build_for_session("s-sub", &cancel).await.unwrap();
    assert!(Path::new(&w_sub.worktree_root).exists(), "copy with dirty submodule must NOT be deleted on close");
    assert_eq!(std::fs::read_to_string(wt_sub.join("sub/sub.txt")).unwrap(), "sub-worker-edit\n");

    // (d) Uncopied ignored files (logs, caches, build output) never block removal on close.
    let w_ign = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "ign".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    iso.bind_worker_session(&w_ign.id, "s-ign", &cancel).await.unwrap();
    write_file(&PathBuf::from(&w_ign.effective_cwd).join("scratch.log"), "notes\n");
    iso.remove_build_for_session("s-ign", &cancel).await.unwrap();
    assert!(!Path::new(&w_ign.worktree_root).exists(), "uncopied ignored file must not block copy removal on close");

    // (e) Genuinely untouched copy IS removed on session close.
    let w_clean = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "clean".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    iso.bind_worker_session(&w_clean.id, "s-clean", &cancel).await.unwrap();
    iso.remove_build_for_session("s-clean", &cancel).await.unwrap();
    assert!(!Path::new(&w_clean.worktree_root).exists(), "truly unchanged copy must be removed on close");
}

/// On `core.fileMode=false`, executable mode flips refuse with `UnsupportedModeChange` and keep
/// the copy, while content-only edits to already-executable files apply cleanly.
#[tokio::test]
async fn windows_exec_mode_refusal_keeps_copy_and_allows_content_edit_on_existing_exec() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    write_file(&repo.join("script.sh"), "#!/bin/sh\necho base\n");
    write_file(&repo.join("existing_exec.sh"), "#!/bin/sh\necho v1\n");
    git(&repo, &["add", "."]);
    git(&repo, &["update-index", "--chmod=+x", "existing_exec.sh"]);
    git(&repo, &["commit", "-m", "base"]);
    git(&repo, &["config", "core.fileMode", "false"]);

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();

    // (a) Mode flip 100644 -> 100755 on core.fileMode=false refuses and keeps copy.
    let w1 = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w1".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let wt1 = PathBuf::from(&w1.effective_cwd);
    git(&wt1, &["update-index", "--chmod=+x", "script.sh"]);
    let err = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w1.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap_err();
    assert_eq!(err.reason, IsolationReason::UnsupportedModeChange);
    assert_eq!(err.paths, vec!["script.sh"]);
    assert!(wt1.exists(), "copy must be kept on UnsupportedModeChange");

    // (b) Content-only edit to an ALREADY-100755 file still applies cleanly under core.fileMode=false.
    let w2 = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w2".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    write_file(&PathBuf::from(&w2.effective_cwd).join("existing_exec.sh"), "#!/bin/sh\necho v2\n");
    let ok = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w2.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap();
    assert!(ok.copy_removed);
    assert_eq!(std::fs::read_to_string(repo.join("existing_exec.sh")).unwrap(), "#!/bin/sh\necho v2\n");
}

/// Closing a worker session or running startup sweep with an absent session id preserves any copy
/// holding unmerged edits while still sweeping unchanged copies and orphan artifacts.
#[tokio::test]
async fn unmerged_worker_edits_survive_close_gone_session_and_startup_sweep() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    write_file(&repo.join("app.txt"), "base\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();

    // Dirty worker whose session will close and later be absent from live_worker_ids on startup.
    let w_dirty = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "dirty".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    iso.bind_worker_session(&w_dirty.id, "sess-dirty", &cancel).await.unwrap();
    write_file(&PathBuf::from(&w_dirty.effective_cwd).join("app.txt"), "worker-unmerged\n");
    write_file(&PathBuf::from(&w_dirty.effective_cwd).join("feature.txt"), "new-feature\n");

    // Unchanged worker whose session is gone -> MUST still be swept.
    let w_clean = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "clean".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    iso.bind_worker_session(&w_clean.id, "sess-clean", &cancel).await.unwrap();

    // Plant an orphan build dir and an unreferenced isolated ref to verify housekeeping still works.
    let orphan_build = data.join(ISOLATED_STORE_DIR).join("builds").join("iso_orphan_build");
    std::fs::create_dir_all(&orphan_build).unwrap();
    write_file(&repo.join(".git/refs/mixdog/isolated/iso_orphan/base"), format!("{}\n", rev(&repo, "HEAD")));

    // (a) Closing the session drops only the build dir and keeps the copy with all edits.
    iso.remove_build_for_session("sess-dirty", &cancel).await.unwrap();
    assert!(Path::new(&w_dirty.worktree_root).exists(), "close must keep copy holding edits");
    assert!(!Path::new(&w_dirty.build_dir).exists(), "close drops build dir");

    // (b) Restart + startup sweep with an empty live_worker_ids set.
    let restarted = make_engine(&data);
    let swept = restarted.recover_on_startup(&HashSet::new(), &cancel).await.unwrap();
    assert!(swept >= 3, "must sweep unchanged worker, orphan build, and orphan ref; swept={swept}");

    assert!(Path::new(&w_dirty.worktree_root).exists(), "startup sweep must NEVER delete a copy holding unmerged work");
    assert_eq!(std::fs::read_to_string(PathBuf::from(&w_dirty.effective_cwd).join("app.txt")).unwrap(), "worker-unmerged\n");
    assert_eq!(std::fs::read_to_string(PathBuf::from(&w_dirty.effective_cwd).join("feature.txt")).unwrap(), "new-feature\n");
    assert!(restarted.get_worker(&w_dirty.id, &cancel).await.unwrap().is_some());
    assert!(!Path::new(&w_clean.worktree_root).exists(), "unchanged gone copy must be swept");
    assert!(!orphan_build.exists(), "orphan build dir must be swept");
    assert!(!git(&repo, &["for-each-ref", "--format=%(refname)", "refs/mixdog/isolated/"]).contains("iso_orphan"), "orphan ref must be removed");

    // (c) Lead can still integrate the surviving copy after restart.
    let res = restarted
        .integrate_worker(IntegrateWorkerRequest { worker_id: w_dirty.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap();
    assert!(res.copy_removed);
    assert_eq!(std::fs::read_to_string(repo.join("app.txt")).unwrap(), "worker-unmerged\n");
    assert_eq!(std::fs::read_to_string(repo.join("feature.txt")).unwrap(), "new-feature\n");
    assert!(!Path::new(&w_dirty.worktree_root).exists());
}

/// When Lead or the user edits a file after worker spawn in a way that mismatches the worker's
/// patch (or creates a colliding file, including an ignored file, or edits a file the worker
/// deleted), `integrate_worker` refuses atomically with `PatchMismatch`, writes nothing to Lead's
/// working tree (including clean sibling files in the same patch), keeps the worker copy intact,
/// and reports the affected paths. For non-overlapping edits far apart in the same file, whole-patch
/// apply patches only the worker's hunk and preserves the later user save instead of overwriting
/// the whole file.
#[tokio::test]
async fn conflicting_later_user_edits_are_refused_atomically_and_preserve_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    write_file(&repo.join(".gitignore"), "*.secret\n");
    write_file(&repo.join("clean.txt"), "clean-base\n");
    write_file(&repo.join("shared.txt"), "line1\nline2\nline3\n");
    write_file(&repo.join("to_delete.txt"), "delete-base\n");
    let long_base: String = (1..=30).map(|i| format!("line-{i}\n")).collect();
    write_file(&repo.join("long.txt"), &long_base);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();

    // (a) Worker modifies clean.txt + shared.txt and adds ignored-name collision `notes.secret` (unignored `new.txt`).
    let w1 = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w1".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let wt1 = PathBuf::from(&w1.effective_cwd);
    write_file(&wt1.join("clean.txt"), "clean-worker\n");
    write_file(&wt1.join("shared.txt"), "worker-line1\nline2\nline3\n");
    write_file(&wt1.join("new_file.txt"), "worker-new\n");

    // Meanwhile user saves a conflicting edit to shared.txt and creates new_file.txt in Lead's tree.
    write_file(&repo.join("shared.txt"), "user-later-save\nline2\nline3\n");
    write_file(&repo.join("new_file.txt"), "user-created-file\n");

    let err = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w1.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap_err();
    assert_eq!(err.reason, IsolationReason::PatchMismatch);
    assert!(err.paths.iter().any(|p| p == "shared.txt"), "must report conflicting path: {:?}", err.paths);
    assert!(err.paths.iter().any(|p| p == "new_file.txt"), "must report colliding path: {:?}", err.paths);

    // Whole-patch atomicity: NOTHING written to Lead's tree (even clean.txt is untouched!).
    assert_eq!(std::fs::read_to_string(repo.join("shared.txt")).unwrap(), "user-later-save\nline2\nline3\n");
    assert_eq!(std::fs::read_to_string(repo.join("new_file.txt")).unwrap(), "user-created-file\n");
    assert_eq!(std::fs::read_to_string(repo.join("clean.txt")).unwrap(), "clean-base\n");
    // Worker copy is KEPT so Lead can port by hand or send the worker on.
    assert!(wt1.exists(), "copy must be kept on PatchMismatch");
    assert!(iso.get_worker(&w1.id, &cancel).await.unwrap().is_some());

    // (b) Ignored user file collision: worker adds a tracked path that matches an existing ignored
    // file in Lead's checkout (e.g. if user has an untracked/ignored file there).
    write_file(&repo.join(".gitignore"), "*.secret\nlocal_drop.txt\n");
    git(&repo, &["add", ".gitignore"]);
    git(&repo, &["commit", "-m", "ignore local_drop"]);
    let w_ign = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w-ign".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let wt_ign = PathBuf::from(&w_ign.effective_cwd);
    write_file(&wt_ign.join("local_drop.txt"), "worker-forced\n");
    git(&wt_ign, &["add", "-f", "local_drop.txt"]);
    write_file(&repo.join("local_drop.txt"), "user-ignored-precious\n");
    let err_ign = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w_ign.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap_err();
    assert_eq!(err_ign.reason, IsolationReason::PatchMismatch);
    assert!(err_ign.paths.iter().any(|p| p == "local_drop.txt"), "{:?}", err_ign.paths);
    assert_eq!(std::fs::read_to_string(repo.join("local_drop.txt")).unwrap(), "user-ignored-precious\n");
    assert!(wt_ign.exists());

    // (c) Worker deletes `to_delete.txt`, while user saves a later edit to `to_delete.txt`.
    let w_del = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w-del".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let wt_del = PathBuf::from(&w_del.effective_cwd);
    std::fs::remove_file(wt_del.join("to_delete.txt")).unwrap();
    write_file(&repo.join("to_delete.txt"), "user-edited-after-spawn\n");
    let err_del = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w_del.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap_err();
    assert_eq!(err_del.reason, IsolationReason::PatchMismatch);
    assert_eq!(std::fs::read_to_string(repo.join("to_delete.txt")).unwrap(), "user-edited-after-spawn\n");
    assert!(wt_del.exists());

    // (d) Non-overlapping later user save in another region of the same file is preserved
    // (never clobbered by a whole-file snapshot copy).
    let w_long = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w-long".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let wt_long = PathBuf::from(&w_long.effective_cwd);
    let worker_long = long_base.replacen("line-1\n", "worker-line-1\n", 1);
    write_file(&wt_long.join("long.txt"), &worker_long);
    let user_long = long_base.replacen("line-30\n", "user-later-line-30\n", 1);
    write_file(&repo.join("long.txt"), &user_long);

    let ok_long = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w_long.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap();
    assert!(ok_long.copy_removed);
    let merged_long = std::fs::read_to_string(repo.join("long.txt")).unwrap();
    assert!(merged_long.starts_with("worker-line-1\n"), "worker hunk must land: {merged_long}");
    assert!(merged_long.ends_with("user-later-line-30\n"), "later user save must NEVER be overwritten: {merged_long}");
}

/// Startup housekeeping never writes to Lead's destination tree even when legacy journal files
/// exist under `<dataDir>/isolated-workers/journals/<transaction>/journal.json`.
#[tokio::test]
async fn startup_recovery_never_writes_destination_even_with_legacy_journal() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    write_file(&repo.join("app.txt"), "committed-base\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    // User has active unsaved/uncommitted edits in Lead's destination tree.
    write_file(&repo.join("app.txt"), "user-live-edit-must-not-be-touched\n");

    let tx_dir = data.join(ISOLATED_STORE_DIR).join("journals").join("tx_legacy_1");
    let backup_file = tx_dir.join("backup-0");
    let candidate_file = tmp.path().join("legacy-candidate-app.txt");
    write_file(&backup_file, "stale-pre-publish-backup\n");
    write_file(&candidate_file, "stale-candidate-content\n");
    let legacy_journal = serde_json::json!({
        "transactionId": "tx_legacy_1",
        "destinationRoot": repo.to_string_lossy(),
        "status": "applying",
        "startedAtMs": 1_700_000_000_000i64,
        "ops": [
            {
                "path": "app.txt",
                "action": "write",
                "backupPath": backup_file.to_string_lossy(),
                "candidatePath": candidate_file.to_string_lossy(),
                "expectedBeforeSha256": "deadbeef",
                "applied": true
            },
            {
                "path": "phantom.txt",
                "action": "write",
                "backupPath": null,
                "candidatePath": candidate_file.to_string_lossy(),
                "expectedBeforeSha256": null,
                "applied": false
            }
        ]
    });
    write_file(&tx_dir.join("journal.json"), serde_json::to_vec_pretty(&legacy_journal).unwrap());

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();
    let _ = iso.recover_on_startup(&HashSet::new(), &cancel).await.unwrap();

    assert_eq!(
        std::fs::read_to_string(repo.join("app.txt")).unwrap(),
        "user-live-edit-must-not-be-touched\n",
        "startup recovery must NEVER overwrite or roll back Lead's working tree"
    );
    assert!(!repo.join("phantom.txt").exists(), "startup recovery must NEVER create files in Lead's working tree");
}

/// Concurrent integrations targeting the same destination contend on the destination gate lock and
/// serialize cleanly: the first lands and removes its copy, the second detects `PatchMismatch`,
/// writes nothing, and keeps its copy. A pre-cancelled integration writes nothing and keeps the copy.
#[tokio::test]
async fn racing_integrations_serialize_and_cancelled_integrate_keeps_copy() {
    use std::sync::atomic::Ordering;

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    write_file(&repo.join("shared.txt"), "base\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();

    let w1 = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w1".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let w2 = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w2".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    write_file(&PathBuf::from(&w1.effective_cwd).join("shared.txt"), "from-w1\n");
    write_file(&PathBuf::from(&w2.effective_cwd).join("shared.txt"), "from-w2\n");

    // Hold the destination gate so both callers deterministically reach the lock before either runs.
    let gate = iso.destination_gate(&PathBuf::from(&w1.lead_top_level));
    let held = gate.lock.acquire().await.unwrap();
    let iso1 = Arc::clone(&iso);
    let iso2 = Arc::clone(&iso);
    let req1 = IntegrateWorkerRequest { worker_id: w1.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) };
    let req2 = IntegrateWorkerRequest { worker_id: w2.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) };
    let c1 = cancel.clone();
    let c2 = cancel.clone();
    let t1 = tokio::spawn(async move { iso1.integrate_worker(req1, &c1).await });
    let t2 = tokio::spawn(async move { iso2.integrate_worker(req2, &c2).await });

    while gate.waiters.load(Ordering::SeqCst) < 2 {
        gate.waiter_entered.notified().await;
    }
    drop(held);

    let (r1, r2) = (t1.await.unwrap(), t2.await.unwrap());

    let (winner_content, loser_root) = match (r1, r2) {
        (Ok(ok), Err(err)) => {
            assert!(ok.copy_removed);
            assert_eq!(err.reason, IsolationReason::PatchMismatch);
            ("from-w1\n", w2.worktree_root.clone())
        }
        (Err(err), Ok(ok)) => {
            assert!(ok.copy_removed);
            assert_eq!(err.reason, IsolationReason::PatchMismatch);
            ("from-w2\n", w1.worktree_root.clone())
        }
        (a, b) => panic!("expected exactly one winner and one PatchMismatch: r1={a:?} r2={b:?}"),
    };
    assert_eq!(std::fs::read_to_string(repo.join("shared.txt")).unwrap(), winner_content);
    assert!(Path::new(&loser_root).exists(), "losing worker's copy must stay intact");

    // Pre-cancelled integrate writes nothing and keeps the copy.
    let pre_cancelled = CancellationToken::new();
    pre_cancelled.cancel();
    let w3 = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w3".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    write_file(&PathBuf::from(&w3.effective_cwd).join("extra.txt"), "never\n");
    let err = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w3.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &pre_cancelled)
        .await
        .unwrap_err();
    assert_eq!(err.reason, IsolationReason::Cancelled);
    assert!(!repo.join("extra.txt").exists());
    assert!(Path::new(&w3.worktree_root).exists());
}

/// Adding a file where a non-empty directory exists in Lead's tree alongside an edit to another
/// file must refuse with `PatchMismatch` before touching any destination file, preserving Lead's
/// unstaged edit and keeping the worker copy.
#[tokio::test]
async fn directory_collision_mismatch_writes_nothing_and_preserves_user_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let long_base: String = (1..=20).map(|i| format!("line-{i}\n")).collect();
    write_file(&repo.join("other.txt"), &long_base);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();
    let w = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w-dir".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let wt = PathBuf::from(&w.effective_cwd);
    write_file(&wt.join("other.txt"), long_base.replacen("line-1\n", "worker-line-1\n", 1));
    write_file(&wt.join("collide"), "worker-file-at-dir\n");

    // Lead has an unstaged edit on a non-overlapping line of `other.txt` AND a non-empty directory `collide/`.
    let user_other = long_base.replacen("line-20\n", "user-unstaged-line-20\n", 1);
    write_file(&repo.join("other.txt"), &user_other);
    write_file(&repo.join("collide/keep.txt"), "important-dir-file\n");

    let err = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap_err();
    assert_eq!(err.reason, IsolationReason::PatchMismatch);
    assert!(err.paths.iter().any(|p| p == "collide"), "must report colliding directory path: {:?}", err.paths);

    // Nothing in Lead's tree was written or unlinked, and the worker copy is kept.
    assert_eq!(std::fs::read_to_string(repo.join("other.txt")).unwrap(), user_other);
    assert_eq!(std::fs::read_to_string(repo.join("collide/keep.txt")).unwrap(), "important-dir-file\n");
    assert!(wt.exists(), "copy must be kept on directory collision mismatch");
}

/// Integration keeps a copy after a clean apply only when copied `.worktreeinclude` files or
/// staged-only index versions remain unrepresented; other ignored files (caches, `__pycache__`,
/// dependency installs) never block removal.
#[tokio::test]
async fn integrate_retains_copy_when_unrepresented_ignored_or_staged_work_remains() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    write_file(&repo.join(".gitignore"), ".env.local\ndeps/\n");
    write_file(&repo.join(".worktreeinclude"), "copy .env.local\n");
    write_file(&repo.join("app.txt"), "base\n");
    write_file(&repo.join("staged.txt"), "staged-base\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);
    write_file(&repo.join(".env.local"), "TOKEN=aaaa\n");

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();

    // (a) Edited copied ignored `.env.local` (same byte length) alongside a tracked edit.
    let w_env = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "env".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let wt_env = PathBuf::from(&w_env.effective_cwd);
    write_file(&wt_env.join("app.txt"), "from-env-worker\n");
    write_file(&wt_env.join(".env.local"), "TOKEN=bbbb\n");
    let res_env = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w_env.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap();
    assert!(!res_env.copy_removed, "copy with edited .env.local must be kept after integrate");
    assert!(res_env.note.as_deref().is_some_and(|n| n.contains(".env.local")), "note={:?}", res_env.note);
    assert_eq!(std::fs::read_to_string(repo.join("app.txt")).unwrap(), "from-env-worker\n");
    assert!(wt_env.exists());
    assert_eq!(std::fs::read_to_string(wt_env.join(".env.local")).unwrap(), "TOKEN=bbbb\n");

    // Reset Lead's tracked file for next sub-case.
    write_file(&repo.join("app.txt"), "base\n");

    // (b) Staged-only version in worker's index alongside a tracked edit.
    let w_idx = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "idx".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let wt_idx = PathBuf::from(&w_idx.effective_cwd);
    write_file(&wt_idx.join("app.txt"), "from-idx-worker\n");
    write_file(&wt_idx.join("staged.txt"), "staged-only-version\n");
    git(&wt_idx, &["add", "staged.txt"]);
    write_file(&wt_idx.join("staged.txt"), "staged-base\n");
    let res_idx = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w_idx.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap();
    assert!(!res_idx.copy_removed, "copy with staged-only index version must be kept after integrate");
    assert!(res_idx.note.as_deref().is_some_and(|n| n.contains("staged.txt")), "note={:?}", res_idx.note);
    assert_eq!(std::fs::read_to_string(repo.join("app.txt")).unwrap(), "from-idx-worker\n");
    assert!(wt_idx.exists());
    assert_eq!(blob(&wt_idx, ":staged.txt"), "staged-only-version\n");

    write_file(&repo.join("app.txt"), "base\n");

    // (c) Other ignored files (caches, __pycache__, dependency install output) never block removal.
    let dep_repo = tmp.path().join("dep-ign-repo");
    std::fs::create_dir_all(&dep_repo).unwrap();
    init_repo(&dep_repo);
    write_file(&dep_repo.join(".gitignore"), ".venv/\n__pycache__/\n");
    write_file(&dep_repo.join("requirements.txt"), "# offline venv\n");
    write_file(&dep_repo.join("app.py"), "V = 1\n");
    write_quick_python_modules(&dep_repo);
    git(&dep_repo, &["add", "."]);
    git(&dep_repo, &["commit", "-m", "base"]);

    let w_dep = iso
        .create_worker(
            CreateWorkerRequest {
                lead_cwd: dep_repo.clone(),
                owner_session_id: "lead".into(),
                worker_tag: "dep-edit".into(),
                limits: IsolationLimits::default(),
            },
            &cancel,
        )
        .await
        .unwrap();
    let wt_dep = PathBuf::from(&w_dep.effective_cwd);
    assert_eq!(std::fs::read_to_string(wt_dep.join(".venv/pip-args.txt")).unwrap(), "install -r requirements.txt");
    write_file(&wt_dep.join("app.py"), "V = 2\n");
    write_file(&wt_dep.join(".venv/worker-patched.txt"), "custom-dep-patch\n");
    write_file(&wt_dep.join("__pycache__/app.cpython-312.pyc"), "bytecode\n");
    let res_dep = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w_dep.id.clone(), lead_cwd: dep_repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap();
    assert!(res_dep.copy_removed, "uncopied ignored files must not block copy removal after clean integrate: {:?}", res_dep.note);
    assert_eq!(std::fs::read_to_string(dep_repo.join("app.py")).unwrap(), "V = 2\n");
    assert!(!wt_dep.exists(), "copy must be removed after clean integrate when only uncopied ignored files exist");
}

/// Submodule pointer changes are refused with `UnsupportedSubmoduleChange`, and a mid-apply write
/// failure (via a failing required smudge filter) fails with `ApplyFailed` without rolling back
/// already applied files or removing the worker copy.
#[tokio::test]
async fn integrate_refuses_submodule_pointer_change_and_reports_mid_apply_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    crate::golden_tests::copy_tree(&isolated_integrate_submodule_repo_template().join("repo"), &repo);

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();

    // (a) Submodule pointer change (gitlink 160000) is refused with typed reason and writes nothing.
    let w_sub = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w-sub".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let wt_sub = PathBuf::from(&w_sub.effective_cwd);
    git(&wt_sub, &["-c", "protocol.file.allow=always", "submodule", "update", "--init"]);
    write_file(&wt_sub.join("sub/sub.txt"), "v2\n");
    git(&wt_sub.join("sub"), &["add", "sub.txt"]);
    git(&wt_sub.join("sub"), &["commit", "-m", "sub v2"]);
    git(&wt_sub, &["add", "sub"]);
    write_file(&wt_sub.join("a.txt"), "should-not-land\n");

    let err_sub = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w_sub.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap_err();
    assert_eq!(err_sub.reason, IsolationReason::UnsupportedSubmoduleChange);
    assert_eq!(err_sub.paths, vec!["sub"]);
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "a-base\n");
    assert!(wt_sub.exists());

    // (b) Mid-apply failure: worker edits `a.txt` and `z.txt`; a required smudge filter on `z.txt`
    // succeeds on `clean` (so `git apply --check` passes) and fails during `git apply` after
    // `a.txt` has already been written. Apply fails with `ApplyFailed`, keeps copy, and does not
    // roll back `a.txt`.
    let w_fail = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w-fail".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let wt_fail = PathBuf::from(&w_fail.effective_cwd);
    write_file(&wt_fail.join("a.txt"), "a-after-apply\n");
    write_file(&wt_fail.join("z.txt"), "z-after-apply\n");

    append_config(&repo, "[filter \"failwrite\"]\n\tclean = cat\n\tsmudge = exit 1\n\trequired = true\n");

    let err_fail = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w_fail.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap_err();

    assert_eq!(err_fail.reason, IsolationReason::ApplyFailed);
    assert!(err_fail.paths.iter().any(|p| p == "z.txt"), "paths={:?}", err_fail.paths);
    assert!(wt_fail.exists(), "copy must be kept after mid-apply failure");
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "a-after-apply\n", "interrupted apply is reported, never rolled back");
}

/// If removing the worker copy fails after a clean apply, `integrate_worker` reports
/// `copy_removed == false` with a note instead of claiming the copy was removed.
#[cfg(windows)]
#[tokio::test]
async fn copy_removal_failure_reports_copy_removed_false() {
    use std::os::windows::fs::OpenOptionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    write_file(&repo.join("app.txt"), "v1\n");
    write_file(&repo.join("hold.txt"), "held\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();
    let w = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w-rm".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let wt = PathBuf::from(&w.effective_cwd);
    write_file(&wt.join("app.txt"), "v2\n");

    // Allow git to read `hold.txt` during diff/snapshot, but deny deletion so copy removal fails.
    let hold_handle = std::fs::OpenOptions::new().read(true).share_mode(1 | 2).open(wt.join("hold.txt")).unwrap();

    let res = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap();
    assert!(!res.copy_removed, "copy removal failure must report copy_removed=false");
    assert!(res.note.is_some(), "copy removal failure must include a note");
    assert_eq!(std::fs::read_to_string(repo.join("app.txt")).unwrap(), "v2\n");
    assert!(wt.exists(), "copy directory still exists on disk");
    let worktrees_admin = repo.join(".git/worktrees");
    if worktrees_admin.exists() {
        for entry in std::fs::read_dir(&worktrees_admin).unwrap().flatten() {
            assert!(!entry.path().join("locked").exists(), "admin entry {} must be unlocked after failed removal", entry.path().display());
        }
    }

    drop(hold_handle);
}

/// Checkouts configured with `core.autocrlf=true` and CRLF files on disk integrate cleanly,
/// preserving CRLF line endings, nested `.gitattributes` `eol=lf` overrides, and non-overlapping
/// Lead edits.
#[tokio::test]
async fn crlf_repository_integrates_cleanly_preserving_line_endings() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    init_repo(&repo);
    append_config(&repo, "[core]\n\tautocrlf = true\n");

    let crlf_base: String = (1..=20).map(|i| format!("row-{i}\r\n")).collect();
    write_file(&repo.join("notes.txt"), &crlf_base);
    write_file(&repo.join("scripts/.gitattributes"), "*.sh text eol=lf\n");
    write_file(&repo.join("scripts/run.sh"), "#!/bin/sh\necho 1\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();
    let w = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w-crlf".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let wt = PathBuf::from(&w.effective_cwd);
    write_file(&wt.join("notes.txt"), crlf_base.replacen("row-1\r\n", "worker-row-1\r\n", 1));
    write_file(&wt.join("added.txt"), "hello\r\ncrlf\r\n");
    write_file(&wt.join("scripts/run.sh"), "#!/bin/sh\necho 2\n");
    write_file(&wt.join("scripts/new.sh"), "#!/bin/sh\necho new\n");

    // Lead edits a non-overlapping line with CRLF.
    write_file(&repo.join("notes.txt"), crlf_base.replacen("row-20\r\n", "lead-row-20\r\n", 1));

    let res = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap();
    assert!(res.copy_removed);
    let got_notes = std::fs::read_to_string(repo.join("notes.txt")).unwrap();
    assert!(got_notes.starts_with("worker-row-1\r\n"), "worker CRLF edit must land: {got_notes:?}");
    assert!(got_notes.ends_with("lead-row-20\r\n"), "Lead non-overlapping CRLF edit must survive: {got_notes:?}");
    assert_eq!(std::fs::read_to_string(repo.join("added.txt")).unwrap(), "hello\r\ncrlf\r\n");
    assert_eq!(std::fs::read(repo.join("scripts/run.sh")).unwrap(), b"#!/bin/sh\necho 2\n", "nested .gitattributes eol=lf must override autocrlf");
    assert_eq!(std::fs::read(repo.join("scripts/new.sh")).unwrap(), b"#!/bin/sh\necho new\n", "new file matching nested eol=lf must stay LF");
}

/// `find_worker_by_tag` is scoped to the requesting repository so a tag never continues in a kept
/// copy belonging to a different repository.
#[tokio::test]
async fn find_worker_by_tag_is_scoped_to_matching_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let repo_a = tmp.path().join("repo-a");
    let repo_b = tmp.path().join("repo-b");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(repo_a.join("pkg")).unwrap();
    init_repo(&repo_a);
    write_file(&repo_a.join("pkg/app.txt"), "base\n");
    git(&repo_a, &["add", "."]);
    git(&repo_a, &["commit", "-m", "base"]);
    crate::golden_tests::copy_tree(&repo_a, &repo_b);

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();
    let w_a = iso
        .create_worker(
            CreateWorkerRequest {
                lead_cwd: repo_a.clone(),
                owner_session_id: "lead".into(),
                worker_tag: "shared-tag".into(),
                limits: IsolationLimits::default(),
            },
            &cancel,
        )
        .await
        .unwrap();
    write_file(&PathBuf::from(&w_a.effective_cwd).join("pkg/app.txt"), "edit-a\n");

    let found_same = iso.find_worker_by_tag("lead", "shared-tag", Some(&repo_a), &cancel).await.unwrap();
    assert_eq!(found_same.as_ref().map(|w| w.id.as_str()), Some(w_a.id.as_str()));

    let found_subdir = iso.find_worker_by_tag("lead", "shared-tag", Some(&repo_a.join("pkg")), &cancel).await.unwrap();
    assert_eq!(found_subdir.as_ref().map(|w| w.id.as_str()), Some(w_a.id.as_str()));

    let found_other = iso.find_worker_by_tag("lead", "shared-tag", Some(&repo_b), &cancel).await.unwrap();
    assert!(found_other.is_none(), "must not return another repository's kept copy: {found_other:?}");
}

/// Replacing a recorded include link (symlink or Windows hard-link fallback) with a standalone
/// regular file counts as unrepresented worker work: `worker_is_unchanged` returns `false`,
/// `integrate_worker` keeps the copy with a note, and `remove_include_links` never unlinks the
/// regular file that replaced the link.
#[tokio::test]
async fn replaced_include_link_counts_as_worker_work_and_cleanup_preserves_regular_file() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    write_file(&repo.join(".gitignore"), "local.cfg\nshared-dir/\n");
    write_file(&repo.join(".worktreeinclude"), "link local.cfg\nlink shared-dir\n");
    write_file(&repo.join("app.txt"), "base\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    write_file(&repo.join("local.cfg"), "lead-config=1\n");
    write_file(&repo.join("shared-dir/item.txt"), "shared-data\n");

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();
    let w = iso
        .create_worker(
            CreateWorkerRequest {
                lead_cwd: repo.clone(),
                owner_session_id: "lead".into(),
                worker_tag: "w-link-replace".into(),
                limits: IsolationLimits::default(),
            },
            &cancel,
        )
        .await
        .unwrap();
    let wt = PathBuf::from(&w.effective_cwd);
    assert!(iso.worker_is_unchanged(&w, &cancel).await.unwrap(), "fresh copy with intact include links must be unchanged");
    assert!(w.include_links.iter().any(|l| l.rel == "local.cfg"));
    assert!(w.include_links.iter().any(|l| l.rel == "shared-dir"));

    // Simulate an editor's atomic save over the linked config: write a new file and rename over
    // the link path so it becomes a standalone regular file (breaking symlinks and hard links).
    let atomic_tmp = wt.join(".local.cfg.tmp");
    write_file(&atomic_tmp, "worker-only-config=2\n");
    std::fs::remove_file(wt.join("local.cfg")).unwrap();
    std::fs::rename(&atomic_tmp, wt.join("local.cfg")).unwrap();

    assert!(!iso.worker_is_unchanged(&w, &cancel).await.unwrap(), "replacing an include link with a regular file must count as worker work");

    // Integrating with no tracked diff must still keep the copy because the replaced link holds
    // worker-only content that the patch does not carry.
    let res = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap();
    assert!(!res.copy_removed, "copy must be kept when a recorded include link was replaced");
    assert!(res.note.as_deref().is_some_and(|n| n.contains("local.cfg")), "note should name the replaced include link: {:?}", res.note);
    assert_eq!(std::fs::read_to_string(wt.join("local.cfg")).unwrap(), "worker-only-config=2\n");
    assert_eq!(std::fs::read_to_string(repo.join("local.cfg")).unwrap(), "lead-config=1\n");

    // Link cleanup must never remove a regular file at a recorded link path, while still unlinking
    // intact directory links without touching Lead's target.
    let remaining = crate::worktree::include::remove_include_links(&w.include_links);
    assert!(remaining.is_empty(), "remaining: {remaining:?}");
    assert_eq!(
        std::fs::read_to_string(wt.join("local.cfg")).unwrap(),
        "worker-only-config=2\n",
        "cleanup must never remove a regular file that replaced an include link"
    );
    assert!(std::fs::symlink_metadata(wt.join("shared-dir")).is_err(), "intact directory link should be unlinked");
    assert_eq!(std::fs::read_to_string(repo.join("shared-dir/item.txt")).unwrap(), "shared-data\n");

    // Also verify hard-link identity directly (mirrors Windows hard-link fallback on all OSes).
    let hard_src = tmp.path().join("hard-src.txt");
    let hard_dst = tmp.path().join("hard-dst.txt");
    write_file(&hard_src, "shared\n");
    std::fs::hard_link(&hard_src, &hard_dst).unwrap();
    let hard_item = crate::worktree::include::IncludeItem {
        mode: "link".into(),
        rel: "hard-dst.txt".into(),
        path: hard_dst.to_string_lossy().into_owned(),
        status: "created".into(),
        digest: None,
        source: Some(hard_src.to_string_lossy().into_owned()),
        link_type: Some("hard".into()),
        dependency: false,
    };
    assert!(crate::worktree::include::is_original_include_link(&hard_item), "intact hard link must match recorded source");
    std::fs::remove_file(&hard_dst).unwrap();
    write_file(&hard_dst, "standalone\n");
    assert!(!crate::worktree::include::is_original_include_link(&hard_item), "standalone regular file replacing a hard link must not match as original link");
    let stuck = crate::worktree::include::remove_include_links(&[hard_item]);
    assert!(stuck.is_empty());
    assert_eq!(std::fs::read_to_string(&hard_dst).unwrap(), "standalone\n", "cleanup must preserve standalone file at hard-link path");

    // Deleting a linked include leaves nothing of the worker's own and must not keep an empty copy.
    let w_del = iso
        .create_worker(
            CreateWorkerRequest {
                lead_cwd: repo.clone(),
                owner_session_id: "lead".into(),
                worker_tag: "w-link-delete".into(),
                limits: IsolationLimits::default(),
            },
            &cancel,
        )
        .await
        .unwrap();
    let wt_del = PathBuf::from(&w_del.effective_cwd);
    std::fs::remove_file(wt_del.join("local.cfg")).unwrap();
    assert!(iso.worker_is_unchanged(&w_del, &cancel).await.unwrap(), "deleting a linked include without replacing it must not count as worker work");
    let res_del = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w_del.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap();
    assert!(res_del.copy_removed, "empty copy with only a deleted include link should be removed");
    assert_eq!(std::fs::read_to_string(repo.join("local.cfg")).unwrap(), "lead-config=1\n");
}

/// Deleting a tracked file and replacing that path with a directory containing new files in the
/// same patch passes the post-apply existence check cleanly.
#[tokio::test]
async fn integrate_accepts_deleted_file_replaced_by_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    write_file(&repo.join("entry"), "old file\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();
    let w = iso
        .create_worker(
            CreateWorkerRequest {
                lead_cwd: repo.clone(),
                owner_session_id: "lead".into(),
                worker_tag: "w-file-to-dir".into(),
                limits: IsolationLimits::default(),
            },
            &cancel,
        )
        .await
        .unwrap();
    let wt = PathBuf::from(&w.effective_cwd);
    std::fs::remove_file(wt.join("entry")).unwrap();
    write_file(&wt.join("entry/child.txt"), "nested\n");

    let res = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap();
    assert!(res.copy_removed, "clean file-to-directory integrate should remove the copy");
    assert!(repo.join("entry").is_dir(), "entry must be a directory after apply");
    assert_eq!(std::fs::read_to_string(repo.join("entry/child.txt")).unwrap(), "nested\n");
}

/// A worker copy whose index marks tracked files `assume-unchanged` or `skip-worktree` must never
/// be judged unchanged or removed with "no changes": both `worker_is_unchanged` and
/// `integrate_worker` preserve the copy and `integrate_worker` returns the typed reason and paths.
#[tokio::test]
async fn copy_hidden_index_flags_refuse_integrate_and_prevent_unchanged_removal() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    write_file(&repo.join("app.txt"), "v1\n");
    write_file(&repo.join("other.txt"), "o1\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();

    // Case 1: assume-unchanged in the worker copy.
    let w1 = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w-assume".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let wt1 = PathBuf::from(&w1.effective_cwd);
    git(&wt1, &["update-index", "--assume-unchanged", "app.txt"]);
    write_file(&wt1.join("app.txt"), "hidden-assume-edit\n");

    assert!(!iso.worker_is_unchanged(&w1, &cancel).await.unwrap(), "assume-unchanged copy must never be treated as unchanged");
    let err1 = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w1.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap_err();
    assert_eq!(err1.reason, IsolationReason::AssumeUnchanged);
    assert_eq!(err1.paths, vec!["app.txt"]);
    assert_eq!(std::fs::read_to_string(wt1.join("app.txt")).unwrap(), "hidden-assume-edit\n");
    assert_eq!(std::fs::read_to_string(repo.join("app.txt")).unwrap(), "v1\n");

    // Case 2: skip-worktree in the worker copy.
    let w2 = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w-skip".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let wt2 = PathBuf::from(&w2.effective_cwd);
    git(&wt2, &["update-index", "--skip-worktree", "other.txt"]);
    write_file(&wt2.join("other.txt"), "hidden-skip-edit\n");

    assert!(!iso.worker_is_unchanged(&w2, &cancel).await.unwrap(), "skip-worktree copy must never be treated as unchanged");
    let err2 = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w2.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap_err();
    assert_eq!(err2.reason, IsolationReason::SkipWorktree);
    assert_eq!(err2.paths, vec!["other.txt"]);
    assert_eq!(std::fs::read_to_string(wt2.join("other.txt")).unwrap(), "hidden-skip-edit\n");
    assert_eq!(std::fs::read_to_string(repo.join("other.txt")).unwrap(), "o1\n");
}

/// Adding a new ignored file inside a directory copied from Lead (`.worktreeinclude`) never keeps
/// the copy when every file copied from Lead is unchanged.
#[tokio::test]
async fn new_ignored_file_inside_copied_include_directory_does_not_keep_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    write_file(&repo.join(".gitignore"), "local-cfg/\n");
    write_file(&repo.join(".worktreeinclude"), "copy local-cfg\n");
    write_file(&repo.join("app.txt"), "v1\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);
    write_file(&repo.join("local-cfg/base.json"), "{\"v\":1}\n");

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();
    let w = iso
        .create_worker(
            CreateWorkerRequest {
                lead_cwd: repo.clone(),
                owner_session_id: "lead".into(),
                worker_tag: "w-copied-dir-cache".into(),
                limits: IsolationLimits::default(),
            },
            &cancel,
        )
        .await
        .unwrap();
    let wt = PathBuf::from(&w.effective_cwd);
    write_file(&wt.join("local-cfg/runtime-cache.tmp"), "generated\n");

    assert!(iso.worker_is_unchanged(&w, &cancel).await.unwrap(), "new ignored file inside a copied include dir must not make the copy look dirty");

    write_file(&wt.join("app.txt"), "v2\n");
    let res = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap();
    assert!(res.copy_removed, "copy should be removed when all files copied from Lead are unchanged: {:?}", res.note);
    assert_eq!(std::fs::read_to_string(repo.join("app.txt")).unwrap(), "v2\n");
}

/// Finding 1: integrate capture enforces the total byte budget across files, skips any file whose
/// before+after bytes do not fit (leaving it for seal-time recovery), and reclaims skipped before
/// bytes so subsequent smaller files are still captured.
#[tokio::test]
async fn integrate_capture_respects_total_byte_budget_and_reclaims_skipped_before() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    write_file(&repo.join("big.txt"), &"a".repeat(600));
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();
    let w = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w-budget".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let wt = PathBuf::from(&w.effective_cwd);
    write_file(&wt.join("big.txt"), &"b".repeat(600));
    write_file(&wt.join("small.txt"), "tiny\n");

    let res = iso
        .integrate_worker_with_capture_budget(
            IntegrateWorkerRequest { worker_id: w.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) },
            800,
            &cancel,
        )
        .await
        .unwrap();
    assert!(res.copy_removed);
    assert_eq!(std::fs::read_to_string(repo.join("big.txt")).unwrap(), "b".repeat(600));
    assert_eq!(std::fs::read_to_string(repo.join("small.txt")).unwrap(), "tiny\n");
    assert_eq!(res.touched_paths.len(), 2, "both files applied: {:?}", res.touched_paths);
    assert_eq!(res.applied_abs_paths.len(), 2, "both abs paths reported for note_change: {:?}", res.applied_abs_paths);
    assert_eq!(res.applied_changes.len(), 1, "only small.txt fits within 800-byte budget after big.txt before+after exceeds it: {:?}", res.applied_changes);
    assert!(res.applied_changes[0].path.ends_with("small.txt"), "got {:?}", res.applied_changes[0].path);
}

/// Finding 2: if Lead replaces a tracked folder with a symlink/junction pointing outside the repo
/// after the copy was created, integrating a worker delete or rename of a file under that folder
/// must refuse before reading or mutating through the link.
#[tokio::test]
async fn integrate_refuses_delete_and_rename_when_old_path_ancestor_replaced_with_link() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let outside = tmp.path().join("outside");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    init_repo(&repo);
    write_file(&repo.join("sub/victim.txt"), "tracked-victim\n");
    write_file(&repo.join("sub/moved.txt"), "tracked-moved\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);
    write_file(&outside.join("victim.txt"), "OUTSIDE_SECRET_VICTIM\n");
    write_file(&outside.join("moved.txt"), "OUTSIDE_SECRET_MOVED\n");

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();
    let w_del = iso
        .create_worker(
            CreateWorkerRequest {
                lead_cwd: repo.clone(),
                owner_session_id: "lead".into(),
                worker_tag: "w-del-link".into(),
                limits: IsolationLimits::default(),
            },
            &cancel,
        )
        .await
        .unwrap();
    std::fs::remove_file(PathBuf::from(&w_del.effective_cwd).join("sub/victim.txt")).unwrap();

    let w_ren = iso
        .create_worker(
            CreateWorkerRequest {
                lead_cwd: repo.clone(),
                owner_session_id: "lead".into(),
                worker_tag: "w-ren-link".into(),
                limits: IsolationLimits::default(),
            },
            &cancel,
        )
        .await
        .unwrap();
    std::fs::rename(PathBuf::from(&w_ren.effective_cwd).join("sub/moved.txt"), PathBuf::from(&w_ren.effective_cwd).join("kept.txt")).unwrap();

    // Replace Lead's tracked `sub` directory with a link to `outside`.
    std::fs::remove_dir_all(repo.join("sub")).unwrap();
    let link_path = repo.join("sub");
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_dir(&outside, &link_path).is_ok()
        || std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link_path).arg(&outside).output().is_ok_and(|o| o.status.success());
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&outside, &link_path).is_ok();
    assert!(made, "must create directory link/junction for ancestor-link test");

    let err_del = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w_del.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap_err();
    assert_eq!(err_del.reason, IsolationReason::PatchMismatch, "delete through link ancestor must fail preflight: {err_del:?}");
    assert!(err_del.message.contains("ancestor sub is a link"), "unexpected error: {err_del:?}");
    assert_eq!(std::fs::read_to_string(outside.join("victim.txt")).unwrap(), "OUTSIDE_SECRET_VICTIM\n");

    let err_ren = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w_ren.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap_err();
    assert_eq!(err_ren.reason, IsolationReason::PatchMismatch, "rename from link ancestor must fail preflight: {err_ren:?}");
    assert!(err_ren.message.contains("ancestor sub is a link"), "unexpected error: {err_ren:?}");
    assert_eq!(std::fs::read_to_string(outside.join("moved.txt")).unwrap(), "OUTSIDE_SECRET_MOVED\n");
    assert!(!repo.join("kept.txt").exists(), "refused rename must not write destination");
}

/// A tracked file symlink is a reparse point on Windows; integrate must treat it as a link, not a
/// directory junction, so retargeting and deleting it both integrate.
#[cfg(windows)]
#[tokio::test]
async fn integrate_retargets_and_deletes_tracked_file_symlink() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    git(&repo, &["config", "core.symlinks", "true"]);
    write_file(&repo.join("a.txt"), "a\n");
    write_file(&repo.join("b.txt"), "b\n");
    if std::os::windows::fs::symlink_file("a.txt", repo.join("retarget_link")).is_err() {
        // The link is the test: a host that cannot create one (Windows without developer mode) has verified nothing here.
        eprintln!("SKIPPED: creating a file symlink is not permitted on this host");
        return;
    }
    std::os::windows::fs::symlink_file("a.txt", repo.join("delete_link")).unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);
    assert!(git(&repo, &["ls-files", "-s", "retarget_link", "delete_link"]).lines().all(|l| l.starts_with("120000 ")));

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();
    let mut workers = Vec::new();
    for tag in ["w-retarget-link", "w-delete-link"] {
        let w = iso
            .create_worker(
                CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: tag.into(), limits: IsolationLimits::default() },
                &cancel,
            )
            .await
            .unwrap();
        let wt = PathBuf::from(&w.effective_cwd);
        assert!(std::fs::symlink_metadata(wt.join("retarget_link")).unwrap().file_type().is_symlink(), "worker copy must hold a real symlink");
        workers.push((w, wt));
    }
    std::fs::remove_file(workers[0].1.join("retarget_link")).unwrap();
    std::os::windows::fs::symlink_file("b.txt", workers[0].1.join("retarget_link")).unwrap();
    std::fs::remove_file(workers[1].1.join("delete_link")).unwrap();

    for (w, _) in &workers {
        let res = iso
            .integrate_worker(IntegrateWorkerRequest { worker_id: w.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
            .await
            .unwrap_or_else(|e| panic!("integrate {} failed: {e:?}", w.id));
        assert!(res.copy_removed);
    }
    assert_eq!(std::fs::read_link(repo.join("retarget_link")).unwrap(), PathBuf::from("b.txt"));
    assert!(std::fs::symlink_metadata(repo.join("delete_link")).is_err(), "deleted link must be gone");
    assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "a\n");
}

/// Item 6: an applied file that cannot be read during post-apply capture is still recorded as a
/// merge entry with `IntegratedContent::Omitted` and an `"unreadable"` reason instead of being
/// silently dropped to outside-tools recovery.
#[tokio::test]
async fn integrate_records_unreadable_file_as_omitted_merge_entry() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    write_file(&repo.join("base.txt"), "base\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();
    let w = iso
        .create_worker(
            CreateWorkerRequest {
                lead_cwd: repo.clone(),
                owner_session_id: "lead".into(),
                worker_tag: "w-unreadable".into(),
                limits: IsolationLimits::default(),
            },
            &cancel,
        )
        .await
        .unwrap();
    let wt = PathBuf::from(&w.effective_cwd);
    write_file(&wt.join("locked.txt"), "secret-data\n");

    let held_guard: Arc<std::sync::Mutex<Option<std::fs::File>>> = Arc::new(std::sync::Mutex::new(None));
    let guard_for_hook = held_guard.clone();
    *iso.after_apply_hook.lock().unwrap() = Some(Arc::new(move |dest: &Path| {
        let p = dest.join("locked.txt");
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let f = std::fs::OpenOptions::new().read(true).share_mode(0).open(&p).expect("lock applied file");
            *guard_for_hook.lock().unwrap() = Some(f);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = &guard_for_hook;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).expect("chmod 000 applied file");
        }
    }));

    let res = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap();

    // Release lock / restore permissions before tempdir cleanup.
    *held_guard.lock().unwrap() = None;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(repo.join("locked.txt"), std::fs::Permissions::from_mode(0o644));
    }

    assert_eq!(res.applied_changes.len(), 1, "unreadable applied file must still be recorded: {:?}", res.applied_changes);
    let entry = &res.applied_changes[0];
    assert!(entry.path.ends_with("locked.txt"));
    assert_eq!(entry.before, super::IntegratedContent::Absent);
    assert!(
        matches!(&entry.after, super::IntegratedContent::Omitted { reason, .. } if reason == "unreadable"),
        "expected Omitted(unreadable), got {:?}",
        entry.after
    );
}

/// Item 7: if `git apply` fails partway after already writing earlier files, `integrate_worker`
/// still returns `ApplyFailed` AND attaches the exact files that changed on disk in
/// `partial_changes` (without including untouched paths).
#[tokio::test]
async fn integrate_partial_git_apply_captures_already_written_files_on_error() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    write_file(&repo.join("a_first.txt"), "a1\n");
    write_file(&repo.join("sub/z_locked.txt"), "z1\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "base"]);

    let iso = make_engine(&data);
    let cancel = CancellationToken::new();
    let w = iso
        .create_worker(
            CreateWorkerRequest { lead_cwd: repo.clone(), owner_session_id: "lead".into(), worker_tag: "w-partial".into(), limits: IsolationLimits::default() },
            &cancel,
        )
        .await
        .unwrap();
    let wt = PathBuf::from(&w.effective_cwd);
    write_file(&wt.join("a_first.txt"), "a2\n");
    write_file(&wt.join("sub/z_locked.txt"), "z2\n");
    write_file(&wt.join("zz_never_written.txt"), "never\n");

    // Allow read-only `git apply --check` to pass while blocking `git apply`'s write to `sub/z_locked.txt`.
    #[cfg(windows)]
    let _read_only_lock = {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ (1): readable by `--check`, not writable/unlinkable by `apply`.
        std::fs::OpenOptions::new().read(true).share_mode(1).open(repo.join("sub/z_locked.txt")).expect("hold read-only share lock")
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(repo.join("sub"), std::fs::Permissions::from_mode(0o555)).expect("chmod 555 sub");
    }

    let err = iso
        .integrate_worker(IntegrateWorkerRequest { worker_id: w.id.clone(), lead_cwd: repo.clone(), owner_session_id: Some("lead".into()) }, &cancel)
        .await
        .unwrap_err();

    #[cfg(windows)]
    drop(_read_only_lock);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(repo.join("sub"), std::fs::Permissions::from_mode(0o755));
    }

    assert_eq!(err.reason, IsolationReason::ApplyFailed, "interrupted apply must still report ApplyFailed: {err:?}");
    assert_eq!(std::fs::read_to_string(repo.join("a_first.txt")).unwrap(), "a2\n", "a_first.txt must have been written before failure");
    assert_eq!(std::fs::read_to_string(repo.join("sub/z_locked.txt")).unwrap(), "z1\n", "locked file must stay untouched");
    assert!(!repo.join("zz_never_written.txt").exists(), "later file must not have been written");
    assert_eq!(err.partial_changes.len(), 1, "only the file actually written must be captured: {:?}", err.partial_changes);
    assert!(err.partial_changes[0].path.ends_with("a_first.txt"));
    assert_eq!(err.partial_changes[0].before, super::IntegratedContent::Bytes(b"a1\n".to_vec()));
    assert_eq!(err.partial_changes[0].after, super::IntegratedContent::Bytes(b"a2\n".to_vec()));
}
