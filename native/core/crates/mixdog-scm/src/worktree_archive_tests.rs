//! Checkouts with uncommitted changes and unmerged commits: they go only once all of it is saved, and come back to the byte.

use futures::FutureExt;

use super::*;
use crate::worktree::archive::ARCHIVE_REFS;
use crate::worktree::archive::fingerprint;
use crate::worktree::archive::look;
use crate::worktree::housekeeping;
use crate::worktree::path_lock::PathLock;

/// All git and the disk tell of the checkout: its files, its index, its branch.
fn state(path: &Path) -> [String; 5] {
    let index = git(path, &["ls-files", "-s"]);
    let files = fingerprint(&look(path, &HashSet::new(), true).unwrap());
    [files, index, git(path, &["status", "--porcelain", "-uall"]), git(path, &["symbolic-ref", "HEAD"]), rev(path, "HEAD")]
}

/// A worktree of `s1` with a staged, an unstaged and an untracked change.
async fn with_work() -> (World, WorktreeRecord, PathBuf, [String; 5]) {
    let (world, [first]) = world([FIRST]).await;
    let path = PathBuf::from(&first.path);
    std::fs::write(path.join("a.txt"), "staged\n").unwrap();
    git(&path, &["add", "a.txt"]);
    std::fs::write(path.join("a.txt"), "then edited\n").unwrap();
    std::fs::write(path.join("draft.txt"), "mine").unwrap();
    let state = state(&path);
    (world, first, path, state)
}

/// Every place beside the checkouts an archive put one.
fn aside(path: &Path) -> Vec<PathBuf> {
    let rows = std::fs::read_dir(path.parent().unwrap()).into_iter().flatten().flatten().map(|row| row.path());
    rows.filter(|row| row.file_name().unwrap().to_string_lossy().starts_with(".a")).collect()
}

impl World {
    fn refs(&self, below: &str) -> Vec<String> {
        git(&self.repo, &["for-each-ref", "--format=%(refname)", below]).lines().map(str::to_owned).collect()
    }

    fn at_step(&self, step: &'static str, act: impl Fn() + Send + Sync + 'static) {
        *self.worktrees.steps.lock().unwrap() = Some(Arc::new(move |reached: &str| {
            if reached == step {
                act();
            }
        }));
    }

    fn undisturbed(&self) {
        *self.worktrees.steps.lock().unwrap() = None;
    }

    async fn archived(&self) -> usize {
        self.worktrees.with_registry(&self.cancel, |registry| registry.archives()).await.unwrap().len()
    }

    /// The next start of Mixdog on the same data.
    fn started_again(self) -> Self {
        let worktrees = Worktrees::new(scm(), self.data.path().to_path_buf()).with_root_cleanup(self.users.clone());
        worktrees.set_folder_users(self.users.clone());
        Self { worktrees, ..self }
    }

    /// Runs a pass whose process ends at `step`.
    async fn ends_at(self, step: &'static str) -> Self {
        self.at_step(step, move || panic!("the process ends at: {step}"));
        let pass = std::panic::AssertUnwindSafe(self.pass(25 * HOUR)).catch_unwind().await;
        assert!(pass.is_err(), "{step} was not reached");
        self.started_again()
    }
}

/// Staged, unstaged, untracked, deleted, a mode, links, line ends and expanded keywords come back as they were, on commits no other
/// branch has, after git tidied up; then nothing is left of what was saved.
#[tokio::test]
async fn all_of_a_checkout_comes_back_to_the_byte() {
    let (world, []) = world([]).await;
    git(&world.repo, &["config", "core.symlinks", "true"]);
    let write = |at: &Path, name: &str, text: &str| {
        std::fs::create_dir_all(at.join(name).parent().unwrap()).unwrap();
        std::fs::write(at.join(name), text).unwrap();
    };
    write(&world.repo, ".gitattributes", "id.txt ident\ncrlf.txt text eol=crlf\n");
    write(&world.repo, "id.txt", "$Id$\n");
    write(&world.repo, "crlf.txt", "one\r\ntwo\r\n");
    write(&world.repo, "mixed.txt", "one\r\ntwo\n");
    for name in ["gone.txt", "removed.txt", "run.sh", "kept/deep/file.txt"] {
        write(&world.repo, name, name);
    }
    commit(&world.repo, "files");
    let entry = world.worktrees.create(env_request(&world), &world.cancel).await.unwrap();
    let path = PathBuf::from(&entry.path);
    assert!(std::fs::read_to_string(path.join("id.txt")).unwrap().starts_with("$Id: "), "git expanded it");
    write(&path, "committed.txt", "only here");
    commit(&path, "a commit no other branch has");
    write(&path, "a.txt", "staged\n");
    write(&path, "new.txt", "staged");
    write(&path, "crlf.txt", "one\r\nTWO\r\n");
    let link = |name: &str| {
        // Not every account may make one.
        #[cfg(windows)]
        let _ = std::os::windows::fs::symlink_file("a.txt", path.join(name));
        #[cfg(unix)]
        std::os::unix::fs::symlink("a.txt", path.join(name)).unwrap();
    };
    link("staged-link");
    git(&path, &["add", "-A"]);
    git(&path, &["rm", "-q", "--cached", "removed.txt"]);
    std::fs::remove_file(path.join("removed.txt")).unwrap();
    git(&path, &["update-index", "--chmod=+x", "run.sh"]);
    write(&path, "a.txt", "staged\nand edited\n");
    write(&path, "mixed.txt", "one\r\ntwo\nthree\r\n");
    std::fs::remove_file(path.join("gone.txt")).unwrap();
    write(&path, "notes/\u{d55c}\u{ae00} \u{e9}.txt", "untracked");
    write(&path, "empty.txt", "");
    link("link");
    // As `chmod +x` and git do it: who may read may run.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path.join("new.txt")).unwrap().permissions().mode();
        std::fs::set_permissions(path.join("new.txt"), std::fs::Permissions::from_mode(mode | (mode & 0o444) >> 2)).unwrap();
    }
    let before = state(&path);

    let options = world.at(25 * HOUR);
    let plan = world.worktrees.plan_worktree_cleanup(&world.sessions(), &options, &world.cancel).await.unwrap();
    assert_eq!(plan, HashSet::from([entry.id.clone()]), "the preview names it");
    let report = world.pass(25 * HOUR).await;
    assert_eq!(report["removed"], json!([entry.id]), "{report}");
    world.worktrees.deletions_end(&world.cancel).await.unwrap();
    assert!(!path.exists() && aside(&path).is_empty() && world.trash() == 0);
    assert_eq!((world.registered(), world.record(&entry.id).await), (1, None));
    assert_eq!(world.refs(ARCHIVE_REFS).len(), 1);
    git(&world.repo, &["reflog", "expire", "--expire=now", "--all"]);
    git(&world.repo, &["gc", "-q", "--prune=now"]);

    let made = restored(world.turn(&path, "s1").await.unwrap());
    assert_eq!((made.id, made.state.as_str()), (entry.id, "ready"));
    assert_eq!(state(&path), before);
    assert_eq!((world.refs("refs/mixdog"), world.archived().await), (Vec::new(), 0));
    world.pass(HOUR).await;
    assert_eq!(state(&path), before, "an ordinary worktree again");
}

/// Each of them keeps an idle checkout that would go with its work otherwise, and leaves nothing of a try.
#[tokio::test]
async fn whatever_git_would_not_give_back_keeps_the_checkout() {
    let (world, first, path, before) = with_work().await;
    let branch = first.branch.clone().unwrap();
    let own = PathBuf::from(git(&path, &["rev-parse", "--absolute-git-dir"]));
    let head = rev(&path, "HEAD");
    let run = |args: &[&str]| {
        git(&path, args);
    };
    let looked_at = async |why: &str, looks: usize| {
        world.worktrees.looks.store(0, Ordering::SeqCst);
        let report = world.pass(25 * HOUR).await;
        assert_eq!(world.worktrees.looks.load(Ordering::SeqCst), looks, "{why}");
        assert_eq!(report["removed"], json!([]), "{why}: {report}");
        assert!(path.join("draft.txt").exists() && aside(&path).is_empty(), "{why}");
        assert_eq!(world.record(&first.id).await.unwrap().state, "ready", "{why}");
        assert_eq!((world.refs(ARCHIVE_REFS), world.archived().await), (Vec::new(), 0), "{why}");
    };
    let kept = async |why: &str| {
        // What an earlier case was told of it counts as long as its files look the same.
        std::fs::File::options().write(true).open(path.join("draft.txt")).unwrap().set_modified(std::time::SystemTime::now()).unwrap();
        looked_at(why, 1).await;
    };
    let without = |name: &str| std::fs::remove_file(path.join(name)).unwrap();

    std::fs::write(path.join("note.txt"), "announced").unwrap();
    run(&["add", "-N", "note.txt"]);
    kept("a file that is only announced").await;
    run(&["rm", "-q", "--cached", "note.txt"]);
    without("note.txt");
    for flag in ["assume-unchanged", "skip-worktree"] {
        run(&["update-index", &format!("--{flag}"), "src/b.mjs"]);
        kept(flag).await;
        run(&["update-index", &format!("--no-{flag}"), "src/b.mjs"]);
    }
    git(&world.repo, &["config", "core.sparseCheckout", "true"]);
    kept("a sparse checkout").await;
    git(&world.repo, &["config", "--unset", "core.sparseCheckout"]);

    run(&["checkout", "-q", "--detach"]);
    kept("no branch").await;
    run(&["checkout", "-q", "-b", "another"]);
    kept("another branch than its own").await;
    run(&["checkout", "-q", &branch]);
    run(&["symbolic-ref", "HEAD", "refs/heads/unborn"]);
    kept("a branch without a commit").await;
    run(&["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")]);

    std::fs::write(own.join("MERGE_HEAD"), format!("{head}\n")).unwrap();
    kept("a merge in progress").await;
    std::fs::remove_file(own.join("MERGE_HEAD")).unwrap();
    let index = std::fs::read(own.join("index")).unwrap();
    let staged = git(&path, &["rev-parse", ":a.txt"]);
    let rows: String = (1..=3).map(|stage| format!("100644 {staged} {stage}\tsrc/b.mjs\n")).collect();
    let mut unmerged =
        std::process::Command::new("git").args(["update-index", "--index-info"]).current_dir(&path).stdin(std::process::Stdio::piped()).spawn().unwrap();
    std::io::Write::write_all(unmerged.stdin.as_mut().unwrap(), format!("0 {} 0\tsrc/b.mjs\n{rows}", "0".repeat(40)).as_bytes()).unwrap();
    assert!(unmerged.wait().unwrap().success());
    kept("a conflict").await;
    std::fs::write(own.join("index"), &index).unwrap();
    run(&["update-index", "--add", "--cacheinfo", &format!("160000,{head},sub")]);
    kept("a submodule").await;
    std::fs::write(own.join("index"), &index).unwrap();

    std::fs::create_dir(path.join("nested")).unwrap();
    git(&path.join("nested"), &["init", "-q"]);
    kept("a repository of its own inside").await;
    std::fs::remove_dir_all(path.join("nested")).unwrap();
    std::fs::write(own.join("config.worktree"), "[user]\n\tname = me\n").unwrap();
    kept("settings of its own").await;
    std::fs::remove_file(own.join("config.worktree")).unwrap();
    std::fs::write(path.join(".gitattributes"), "draft.txt filter=lfs\n").unwrap();
    kept("a filter").await;
    std::fs::write(path.join(".gitattributes"), "keyword.txt ident\n").unwrap();
    std::fs::write(path.join("keyword.txt"), "$Id$\n").unwrap();
    kept("a keyword git would expand").await;
    looked_at("not tried again while nothing changes", 0).await;
    without(".gitattributes");
    without("keyword.txt");
    git(&world.repo, &["config", "core.autocrlf", "true"]);
    std::fs::write(path.join("lines.txt"), "one\n").unwrap();
    kept("line ends git would change").await;
    without("lines.txt");
    git(&world.repo, &["config", "core.autocrlf", "false"]);

    let other_name = world.data.path().join("other-name.txt");
    std::fs::hard_link(path.join("draft.txt"), &other_name).unwrap();
    kept("a file with a second name").await;
    std::fs::remove_file(other_name).unwrap();
    world.ignore("node_modules/\n");
    for folder in ["node_modules/pkg", "empty"] {
        std::fs::create_dir_all(path.join(folder)).unwrap();
    }
    for place in ["empty", "node_modules/pkg", "draft.txt"] {
        *crate::worktree::trash::TEST_MOUNTS.lock().unwrap() = vec![std::fs::canonicalize(path.join(place)).unwrap()];
        kept(&format!("something mounted at {place}")).await;
        crate::worktree::trash::TEST_MOUNTS.lock().unwrap().clear();
    }

    world.ignore("*.sqlite\n");
    std::fs::write(path.join("app.sqlite"), "mine").unwrap();
    kept("an ignored file that is only here").await;
    without("app.sqlite");
    sized(&path.join("video.bin"), 3 * LARGE);
    kept("more than is saved").await;
    without("video.bin");
    run(&["worktree", "unlock", &first.path]);
    run(&["worktree", "lock", "--reason", "mine", &first.path]);
    kept("a lock of somebody else's").await;
    run(&["worktree", "unlock", &first.path]);
    run(&["worktree", "lock", "--reason", "mixdog session=s1", &first.path]);

    world.volume(true);
    world.worktrees.reclaim_idle_worktrees(&world.sessions(), &world.at(25 * HOUR), &world.cancel).await.unwrap();
    assert!(path.exists(), "a full volume has no room to save anything");
    world.volume(false);

    assert_eq!(state(&path), before);
    let report = world.pass(25 * HOUR).await;
    assert_eq!(report["removed"], json!([first.id]), "nothing keeps it any more: {report}");
    restored(world.turn(&path, "s1").await.unwrap());
    assert_eq!(state(&path), before);
}

/// Writes other bytes of the same length into `file`, which looks as old as before.
fn edit_unseen(file: &Path) {
    let meta = std::fs::metadata(file).unwrap();
    std::fs::write(file, vec![b'x'; meta.len() as usize]).unwrap();
    std::fs::File::options().write(true).open(file).unwrap().set_modified(meta.modified().unwrap()).unwrap();
}

/// Whatever is written into the checkout until it was read for the last time keeps it, though neither size nor time tells, and is in
/// it when it goes later.
async fn what_is_written_while_it_is_saved_is_never_lost(step: &'static str) {
    for name in ["a.txt", "draft.txt", "src/b.mjs", "late.txt"] {
        let (world, first, path, _) = with_work().await;
        let folder = path.clone();
        world.at_step(step, move || {
            let folder = if folder.exists() { folder.clone() } else { aside(&folder).remove(0) };
            if name == "late.txt" { std::fs::write(folder.join(name), "xxxx").unwrap() } else { edit_unseen(&folder.join(name)) }
        });
        let report = world.pass(25 * HOUR).await;
        world.undisturbed();
        assert_eq!(report["removed"], json!([]), "{step}, {name}: {report}");
        assert!(std::fs::read(path.join(name)).unwrap().iter().all(|byte| *byte == b'x'), "{step}, {name}");
        assert_eq!(world.record(&first.id).await.as_ref(), Some(&first), "{step}, {name}");
        assert_eq!((aside(&path), world.refs(ARCHIVE_REFS), world.archived().await), (Vec::new(), Vec::new(), 0), "{step}, {name}");
        if name == "draft.txt" {
            // What was found not to come back is tried again once it looks changed.
            std::fs::File::options().write(true).open(path.join(name)).unwrap().set_modified(std::time::SystemTime::now()).unwrap();
            assert_eq!(world.pass(26 * HOUR).await["removed"], json!([first.id]), "{step}");
            restored(world.turn(&path, "s1").await.unwrap());
            assert_eq!(std::fs::read_to_string(path.join(name)).unwrap(), "xxxx", "{step}");
        }
    }
}

// One test a step: each case runs about a hundred git commands one after the other.
#[tokio::test]
async fn a_write_after_the_checkout_was_looked_at_is_never_lost() {
    what_is_written_while_it_is_saved_is_never_lost("looked at").await;
}

#[tokio::test]
async fn a_write_after_the_copy_was_proven_is_never_lost() {
    what_is_written_while_it_is_saved_is_never_lost("proven").await;
}

#[tokio::test]
async fn a_write_after_the_removal_was_decided_is_never_lost() {
    what_is_written_while_it_is_saved_is_never_lost("decided").await;
}

#[tokio::test]
async fn a_write_after_the_archive_was_journaled_is_never_lost() {
    what_is_written_while_it_is_saved_is_never_lost("journaled").await;
}

#[tokio::test]
async fn a_write_after_the_folder_was_moved_is_never_lost() {
    what_is_written_while_it_is_saved_is_never_lost("moved").await;
}

/// A command that starts in the folder while it is saved keeps it: one Mixdog knows of as it is taken, any other by its process.
#[tokio::test]
async fn a_command_that_starts_meanwhile_keeps_the_checkout() {
    let (world, first, path, before) = with_work().await;
    let users = world.users.clone();
    world.at_step("proven", move || users.busy.store(true, Ordering::SeqCst));
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([]));
    world.users.busy.store(false, Ordering::SeqCst);
    assert_eq!((state(&path), world.refs(ARCHIVE_REFS)), (before.clone(), Vec::new()));

    for step in ["decided", "journaled"] {
        let running = Arc::new(Mutex::new(None));
        let (started, folder) = (running.clone(), path.clone());
        world.at_step(step, move || {
            let command = std::process::Command::new(if cfg!(windows) { "ping" } else { "sleep" })
                .args(if cfg!(windows) { &["-n", "600", "127.0.0.1"][..] } else { &["600"][..] })
                .stdout(std::process::Stdio::null())
                .current_dir(&folder)
                .spawn();
            *started.lock().unwrap() = Some(command.unwrap());
        });
        let report = world.pass(25 * HOUR).await;
        world.undisturbed();
        let mut command = running.lock().unwrap().take().unwrap();
        assert!(path.exists(), "{step}: {report}");
        command.kill().unwrap();
        command.wait().unwrap();
        assert_eq!((&report["removed"], state(&path)), (&json!([]), before.clone()), "{step}: {report}");
        assert_eq!((world.record(&first.id).await.unwrap().state.as_str(), world.archived().await), ("ready", 0), "{step}");
    }
}

/// What 1.5.10, which knows neither the journal nor its mark, finds: no state it ends on its own, no worktree it would make again, and
/// while the folder is not at its place a registration nobody but this version drops.
fn assert_missing_for_1_5_10(world: &World, first: &WorktreeRecord, why: &str) {
    let read = |name: &str| std::fs::read(world.store().join(name)).map_or(Value::Null, |bytes| serde_json::from_slice::<Value>(&bytes).unwrap());
    let state = &read("registry.json")["entries"][&first.id]["state"];
    assert!(state.is_null() || state == "ready", "{why}: {state}");
    assert!(read("retired.json")["entries"].as_array().is_none_or(|entries| entries.iter().all(|entry| entry["record"]["id"] != first.id)), "{why}");
    if state == "ready" && !Path::new(&first.path).exists() {
        let locks = git(&world.repo, &["worktree", "list", "--porcelain"]);
        assert!(locks.contains("locked archiving, Mixdog a") && !locks.contains("mixdog session="), "{why}: {locks}");
    }
}

/// A process that ends at any step leaves the checkout at its place or its work saved, whoever comes next: a turn or a pass.
async fn a_stop_at_any_step_loses_nothing(by_turn: bool) {
    let steps = ["looked at", "proven", "decided", "journaled", "moved", "verified", "retired", "trashed"];
    for (at, step) in steps.into_iter().enumerate() {
        let (world, first, path, before) = with_work().await;
        let world = world.ends_at(step).await;
        if at >= 3 {
            assert_missing_for_1_5_10(&world, &first, step);
        }
        if !by_turn {
            world.pass(HOUR).await;
            world.worktrees.deletions_end(&world.cancel).await.unwrap();
            assert_eq!((aside(&path), world.trash(), path.exists()), (Vec::new(), 0, at < 6), "{step}");
        }
        let found = world.turn(&path, "s1").await.unwrap();
        assert_eq!(matches!(found, Checkout::Restored(_)), at >= 6, "{step}: {found:?}");
        assert_eq!(state(&path), before, "{step}");
        assert_eq!(world.record(&first.id).await.unwrap().state, "ready", "{step}");
        assert_eq!((aside(&path), world.archived().await, world.registered()), (Vec::new(), 0, 2), "{step}");
        if at >= 6 {
            assert!(world.refs("refs/mixdog").is_empty(), "{step}");
        }
    }
}

#[tokio::test]
async fn a_stop_at_any_step_is_ended_by_the_next_turn() {
    a_stop_at_any_step_loses_nothing(true).await;
}

#[tokio::test]
async fn a_stop_at_any_step_is_ended_by_the_next_pass() {
    a_stop_at_any_step_loses_nothing(false).await;
}

/// Every folder that was set apart.
fn apart(path: &Path) -> Vec<PathBuf> {
    let rows = std::fs::read_dir(path.with_file_name(".trash")).into_iter().flatten().flatten().map(|row| row.path());
    rows.filter(|row| row.file_name().unwrap().to_string_lossy().starts_with("kept-")).collect()
}

/// What is written into the folder of a retired worktree whose process ended before it was deleted is set apart with the folder, once,
/// whoever comes next, and told; what was saved comes back. What cannot be compared counts as written.
async fn a_write_between_the_retirement_and_a_later_deletion_is_never_lost(by_turn: bool) {
    for what in ["edit", "new", "ignored", "a second name"] {
        let (world, first, path, _) = with_work().await;
        world.ignore("node_modules/\n");
        for name in ["package.json", "package-lock.json"] {
            std::fs::write(path.join(name), "{}").unwrap();
        }
        git(&path, &["add", "package.json", "package-lock.json"]);
        git(&path, &["commit", "-q", "-m", "packages", "--only", "package.json", "package-lock.json"]);
        let before = state(&path);
        std::fs::create_dir(path.join("node_modules")).unwrap();
        std::fs::write(path.join("node_modules/pkg.js"), "installed").unwrap();
        let world = world.ends_at("retired").await;
        let left = aside(&path).remove(0);
        let name = match what {
            "edit" => "draft.txt",
            "new" => "late.txt",
            "ignored" => "node_modules/late.js",
            _ => "a.txt",
        };
        if what == "a second name" {
            std::fs::hard_link(left.join(name), world.data.path().join("other-name.txt")).unwrap();
        } else {
            std::fs::write(left.join(name), "late").unwrap();
        }
        let wanted = std::fs::read(left.join(name)).unwrap();
        if !by_turn {
            world.pass(HOUR).await;
            assert_eq!((path.exists(), world.registered(), world.refs(ARCHIVE_REFS).len()), (false, 1, 1), "{what}: the archive is as ever");
        }
        let kept = apart(&path);
        restored(world.turn(&path, "s1").await.unwrap());
        assert_eq!(state(&path), before, "{what}, {by_turn}");
        assert_eq!(world.record(&first.id).await.unwrap().state, "ready", "{what}, {by_turn}");
        assert_eq!((aside(&path), world.archived().await, world.registered()), (Vec::new(), 0, 2), "{what}, {by_turn}");
        let found = apart(&path);
        assert!(found.len() == 1 && (by_turn || found == kept), "{what}, {by_turn}: {found:?}");
        assert_eq!(std::fs::read(found[0].join(name)).unwrap(), wanted, "{what}, {by_turn}");
        for _ in 0..2 {
            let report = world.pass(HOUR).await;
            let told: Vec<&Value> = report["kept"].as_array().unwrap().iter().filter(|left| left["reason"] == "incomplete").collect();
            assert_eq!(told.len(), 1, "{what}, {by_turn}: {report}");
            assert_eq!(told[0]["remaining"][0]["path"], json!(found[0].to_string_lossy()), "{what}, {by_turn}");
            assert_eq!((apart(&path), world.trash()), (found.clone(), 1), "{what}, {by_turn}");
        }
    }
}

#[tokio::test]
async fn a_write_between_the_retirement_and_the_next_turn_is_never_lost() {
    a_write_between_the_retirement_and_a_later_deletion_is_never_lost(true).await;
}

#[tokio::test]
async fn a_write_between_the_retirement_and_the_next_pass_is_never_lost() {
    a_write_between_the_retirement_and_a_later_deletion_is_never_lost(false).await;
}

/// A folder that changed and cannot be set apart stays where it is and is told; what was saved can be had meanwhile, and the next pass
/// sets it apart without looking into it again.
#[tokio::test]
async fn a_changed_folder_that_cannot_be_set_apart_is_tried_again() {
    let (world, _, path, before) = with_work().await;
    let world = world.ends_at("retired").await;
    let left = aside(&path).remove(0);
    let old = std::fs::read(left.join("draft.txt")).unwrap();
    std::fs::write(left.join("draft.txt"), "late").unwrap();
    // In the way of every move into the trash.
    let trash = path.with_file_name(".trash");
    let _ = std::fs::remove_dir(&trash);
    std::fs::write(&trash, "").unwrap();
    let report = world.pass(HOUR).await;
    let told = report["kept"].as_array().unwrap().iter().any(|kept| kept["remaining"][0]["path"] == json!(left.to_string_lossy()));
    assert!(told && left.join("draft.txt").exists(), "{report}");
    // As it was saved, which only another comparison would tell.
    std::fs::write(left.join("draft.txt"), old).unwrap();
    std::fs::remove_file(&trash).unwrap();
    world.pass(HOUR).await;
    assert_eq!((aside(&path), apart(&path).len()), (Vec::new(), 1));
    restored(world.turn(&path, "s1").await.unwrap());
    assert_eq!(state(&path), before);
}

/// Only the files of the folder count: one that is as it was saved is deleted though its branch moved and git's registration is gone. A
/// restore that fails tells where a folder that changed is.
#[tokio::test]
async fn a_branch_that_moved_meanwhile_keeps_no_folder() {
    for changed in [false, true] {
        let (world, first, path, _) = with_work().await;
        let world = world.ends_at("retired").await;
        if changed {
            std::fs::write(aside(&path)[0].join("draft.txt"), "late").unwrap();
        }
        commit(&world.repo, "later");
        git(&world.repo, &["update-ref", &format!("refs/heads/{}", first.branch.clone().unwrap()), "HEAD"]);
        std::fs::remove_dir_all(world.repo.join(".git/worktrees")).unwrap();
        world.pass(HOUR).await;
        world.worktrees.deletions_end(&world.cancel).await.unwrap();
        assert_eq!((aside(&path), world.trash(), path.exists()), (Vec::new(), usize::from(changed), false));
        assert_eq!((world.refs(ARCHIVE_REFS).len(), world.archived().await), (1, 1));
        let told = world.turn(&path, "s1").await.unwrap_err().message().unwrap().to_owned();
        assert!(told.contains("moved to another commit"), "{told}");
        assert_eq!(apart(&path).first().is_some_and(|folder| told.contains(&*folder.to_string_lossy())), changed, "{told}");
    }
}

/// A stop while the folder stood beside its place, and then somebody: with the folder deleted what was saved is the work, and what came
/// to its place meanwhile is not written over, nor is the folder given up for it.
#[tokio::test]
async fn a_folder_left_beside_its_place_is_never_given_up_for_another() {
    let (world, first, path, before) = with_work().await;
    let world = world.ends_at("moved").await;
    std::fs::remove_dir_all(aside(&path).remove(0)).unwrap();
    restored(world.turn(&path, "s1").await.unwrap());
    assert_eq!(state(&path), before);

    let world = world.ends_at("moved").await;
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("theirs.txt"), "theirs").unwrap();
    world.pass(25 * HOUR).await;
    assert!(world.turn(&path, "s1").await.is_err());
    assert!(path.join("theirs.txt").exists() && aside(&path)[0].join("draft.txt").exists());
    std::fs::remove_dir_all(&path).unwrap();
    assert_eq!(world.turn(&path, "s1").await.unwrap(), Checkout::Ready);
    assert_eq!((state(&path), world.record(&first.id).await.unwrap().state), (before, "ready".into()));
}

/// No room for the journal: nothing moves. No room as the worktree would be retired: the folder is back, and usable once there is room.
#[tokio::test]
async fn a_full_disk_stops_an_archive() {
    for step in ["decided", "verified"] {
        let (world, first, path, before) = with_work().await;
        let full = Arc::new(AtomicBool::new(false));
        let (asked, fills) = (full.clone(), full.clone());
        world.worktrees.registry().full_while(move || asked.load(Ordering::SeqCst));
        world.at_step(step, move || fills.store(true, Ordering::SeqCst));
        let report = world.worktrees.run_worktree_cleanup(&world.sessions(), &world.at(25 * HOUR), &world.cancel).await;
        assert!(report.as_ref().map_or(true, |report| report["removed"] == json!([])), "{step}: {report:?}");
        world.undisturbed();
        assert_eq!((state(&path), aside(&path)), (before.clone(), Vec::new()), "{step}");
        if step == "decided" {
            assert_eq!((world.record(&first.id).await.as_ref(), world.refs(ARCHIVE_REFS)), (Some(&first), Vec::new()));
        }
        full.store(false, Ordering::SeqCst);
        assert_eq!(world.turn(&path, "s1").await.unwrap(), Checkout::Ready, "{step}");
        assert_eq!((world.record(&first.id).await.unwrap().state.as_str(), world.archived().await), ("ready", 0), "{step}");
    }
}

/// A disk that fills as the restored checkout was registered: it is usable, and what was saved goes later, the checkout untouched.
#[tokio::test]
async fn what_was_saved_goes_after_the_restored_checkout_is_registered() {
    let (world, first, path, before) = with_work().await;
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([first.id]));
    let (registry, full) = (world.store().join("registry.json"), Arc::new(AtomicBool::new(true)));
    let asked = full.clone();
    world.worktrees.registry().full_while(move || asked.load(Ordering::SeqCst) && std::fs::read_to_string(&registry).unwrap().contains("restoredArchive"));
    restored(world.turn(&path, "s1").await.unwrap());
    assert_eq!((state(&path), world.archived().await), (before.clone(), 1));
    full.store(false, Ordering::SeqCst);
    let world = world.started_again();
    world.pass(HOUR).await;
    assert_eq!((world.refs("refs/mixdog"), world.archived().await, state(&path)), (Vec::new(), 0, before));
    assert_eq!(world.record(&first.id).await.unwrap().state, "ready");
}

/// A restore that fails says why, on which branch and where the work is, leaves that there and makes nothing; once the cause is gone it
/// all comes back.
#[tokio::test]
async fn a_failed_restore_keeps_what_was_saved_and_tells_where() {
    let (world, first, path, before) = with_work().await;
    let (branch, head) = (first.branch.clone().unwrap(), rev(&path, "HEAD"));
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([first.id]));
    let saved = world.refs(ARCHIVE_REFS).remove(0);
    let refused = async |why: &str| {
        let failure = world.turn(&path, "s1").await.unwrap_err();
        let text = failure.message().unwrap_or_default();
        assert_eq!(failure.code(), Some(errors::WORKTREE_MISSING), "{failure}");
        assert!(text.contains(why) && text.contains(&branch) && text.contains(&saved), "{text}");
        assert_eq!(world.refs(ARCHIVE_REFS), [saved.clone()], "{why}");
        assert!(world.record(&first.id).await.is_none(), "{why}");
    };
    git(&world.repo, &["branch", "-D", &branch]);
    refused("no longer exists").await;
    commit(&world.repo, "later");
    git(&world.repo, &["branch", &branch]);
    refused("moved to another commit").await;
    git(&world.repo, &["branch", "-f", &branch, &head]);
    std::fs::create_dir_all(&path).unwrap();
    refused("Something else is at the worktree's folder").await;
    std::fs::remove_dir(&path).unwrap();
    let commit = rev(&world.repo, &saved);
    git(&world.repo, &["update-ref", &saved, &head]);
    refused("is not there any more").await;
    git(&world.repo, &["update-ref", &saved, &commit]);
    restored(world.turn(&path, "s1").await.unwrap());
    assert_eq!(state(&path), before);
}

/// The work of a conversation that was deleted, or of a worktree given up, stays in git under a recovered ref, and giving it up needs
/// the confirmation a removal needs.
#[tokio::test]
async fn work_of_a_deleted_conversation_is_kept_as_a_recovered_ref() {
    for deleted in [true, false] {
        let (world, first, _, _) = with_work().await;
        assert_eq!(world.pass(25 * HOUR).await["removed"], json!([first.id]));
        let entry = world.worktrees.retired_of_session("s1", &world.cancel).await.unwrap().unwrap();
        assert_eq!(Worktrees::assert_given_up(&entry, false).unwrap_err().code(), Some(errors::WORKTREE_DIRTY));
        Worktrees::assert_given_up(&entry, true).unwrap();
        if deleted {
            world.know(|known| known.stored.clear());
            world.pass(26 * HOUR).await;
        } else {
            world.worktrees.forget_retired(&entry, false, &world.cancel).await.unwrap();
        }
        assert!(world.worktrees.retired_of_session("s1", &world.cancel).await.unwrap().is_none());
        assert!(world.refs(ARCHIVE_REFS).is_empty());
        let recovered = world.refs("refs/mixdog/recovered").remove(0);
        assert_eq!(git(&world.repo, &["show", &format!("{recovered}:draft.txt")]), "mine");
        assert_eq!(git(&world.repo, &["show", &format!("{recovered}^2:a.txt")]), "staged");
    }
}

/// What an outside git does to the registration or the branch while the folder is aside keeps the worktree, with what it did.
async fn what_git_is_told_while_the_folder_is_aside_is_never_lost(step: &'static str) {
    for what in ["add", "reset", "branch", "config", "merge"] {
        let (world, first, path, _) = with_work().await;
        let admin = PathBuf::from(git(&path, &["rev-parse", "--absolute-git-dir"]));
        let (repo, folder, own, head) = (world.repo.clone(), path.clone(), admin.clone(), rev(&path, "HEAD"));
        let reference = format!("refs/heads/{}", first.branch.clone().unwrap());
        world.at_step(step, move || {
            let (at, tree) = (format!("--git-dir={}", own.display()), format!("--work-tree={}", aside(&folder)[0].display()));
            match what {
                "add" => drop(git(&repo, &[&at, &tree, "add", "draft.txt"])),
                "reset" => drop(git(&repo, &[&at, &tree, "reset", "-q"])),
                "branch" => {
                    let later = git(&repo, &["commit-tree", "-p", &head, "-m", "later", &format!("{head}^{{tree}}")]);
                    git(&repo, &["update-ref", &reference, &later]);
                }
                "config" => std::fs::write(own.join("config.worktree"), "[user]\n\tname = me\n").unwrap(),
                _ => std::fs::write(own.join("MERGE_HEAD"), format!("{head}\n")).unwrap(),
            }
        });
        let report = world.pass(25 * HOUR).await;
        assert_eq!(report["removed"], json!([]), "{step}, {what}: {report}");
        assert_eq!(std::fs::read_to_string(path.join("draft.txt")).unwrap(), "mine", "{step}, {what}");
        match what {
            "add" => assert_eq!(git(&path, &["show", ":draft.txt"]), "mine", "{step}"),
            "reset" => assert!(git(&path, &["diff", "--cached", "--name-only"]).is_empty(), "{step}"),
            "branch" => assert_eq!(git(&path, &["log", "-1", "--format=%s"]), "later", "{step}"),
            "config" => assert!(admin.join("config.worktree").exists(), "{step}"),
            _ => assert!(admin.join("MERGE_HEAD").exists(), "{step}"),
        }
        assert_eq!(world.record(&first.id).await.as_ref(), Some(&first), "{step}, {what}");
    }
}

#[tokio::test]
async fn what_git_is_told_once_the_folder_was_moved_is_never_lost() {
    what_git_is_told_while_the_folder_is_aside_is_never_lost("moved").await;
}

#[tokio::test]
async fn what_git_is_told_once_the_folder_was_compared_is_never_lost() {
    what_git_is_told_while_the_folder_is_aside_is_never_lost("compared").await;
}

/// A file written once its bytes were compared, by one who had it open all along.
#[tokio::test]
async fn a_write_after_the_comparison_is_never_lost() {
    let (world, first, path, _) = with_work().await;
    let folder = path.clone();
    world.at_step("compared", move || std::fs::write(aside(&folder)[0].join("draft.txt"), "late").unwrap());
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([]));
    assert_eq!(std::fs::read_to_string(path.join("draft.txt")).unwrap(), "late");
    assert_eq!(world.record(&first.id).await.as_ref(), Some(&first));
}

/// Neither git's prune nor the one of another core drops the registration of a folder that is aside, though nobody had locked it. Where it
/// is gone all the same the files stay where they are and are told.
#[tokio::test]
async fn the_registration_of_a_folder_that_is_aside_stays() {
    let (world, first, path, before) = with_work().await;
    git(&world.repo, &["worktree", "unlock", &first.path]);
    let (repo, data, folder) = (world.repo.clone(), world.data.path().to_path_buf(), path.clone());
    world.at_step("moved", move || {
        git(&repo, &["worktree", "prune", "--expire=now"]);
        assert!(housekeeping::prune_own_registrations(&repo.join(".git"), &data).is_empty());
        std::fs::write(aside(&folder)[0].join("late.txt"), "late").unwrap();
    });
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([]));
    std::fs::remove_file(path.join("late.txt")).unwrap();
    assert_eq!((state(&path), world.registered()), (before, 2));
    assert!(git(&world.repo, &["worktree", "list", "--porcelain"]).contains("locked mixdog session=s1"));

    let world = world.ends_at("moved").await;
    std::fs::remove_dir_all(world.repo.join(".git/worktrees")).unwrap();
    let told = world.turn(&path, "s1").await.unwrap_err();
    let left = aside(&path).remove(0);
    assert!(told.to_string().contains(&*left.file_name().unwrap().to_string_lossy()), "{told}");
    assert!(left.join("draft.txt").exists() && !path.exists());
}

/// A conversation that is made a favorite while its worktree is saved keeps it.
#[tokio::test]
async fn a_favorite_made_meanwhile_keeps_the_checkout() {
    let (world, first, path, before) = with_work().await;
    let known = world.known.clone();
    world.at_step("proven", move || known.0.lock().unwrap().favorites = Some(HashSet::from(["s1".to_owned()])));
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([]));
    assert_eq!((state(&path), world.record(&first.id).await.as_ref()), (before, Some(&first)));
}

/// 1.5.10 went on with the worktree of an archive that was cut off before its folder moved: what it wrote of it stays.
#[tokio::test]
async fn what_an_earlier_version_wrote_of_a_worktree_half_archived_stays() {
    let (world, first, path, before) = with_work().await;
    let world = world.ends_at("journaled").await;
    let file = world.store().join("registry.json");
    let mut document: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(document["entries"][&first.id]["state"], "ready");
    document["entries"][&first.id]["mergeTarget"] = json!("release");
    std::fs::write(&file, document.to_string()).unwrap();
    assert_eq!(world.turn(&path, "s1").await.unwrap(), Checkout::Ready);
    let record = world.record(&first.id).await.unwrap();
    assert_eq!((record.state.as_str(), record.merge_target.as_deref(), record.extra.get("archiving")), ("ready", Some("release"), None));
    assert_eq!((state(&path), world.archived().await), (before, 0));
}

struct Open;
#[async_trait::async_trait]
impl crate::worktree::branches::FolderAdmission for Open {
    async fn admit(&self, _: &[PathBuf], _: bool) -> Result<crate::worktree::branches::Admitted, ScmFailure> {
        Ok(crate::worktree::branches::Admitted { retained_session_ids: Vec::new(), hold: None })
    }
}

/// The branch of an archived worktree is its own: nobody else checks it out, renames, deletes or merges it without the changes.
#[tokio::test]
async fn the_branch_of_an_archived_worktree_is_taken() {
    use crate::worktree::branches::CheckoutRequest;
    use crate::worktree::branches::ManageRequest;
    let (world, first, path, before) = with_work().await;
    let (branch, cancel) = (first.branch.clone().unwrap(), world.cancel.clone());
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([first.id]));
    let menu = world.worktrees.branch_occupancy(&world.repo, None, &cancel).await.unwrap();
    let row = menu["occupancy"].as_array().unwrap().iter().find(|row| row["branch"] == branch).unwrap();
    assert_eq!((&row["kind"], &row["sessionId"]), (&json!("session"), &json!("s1")));
    let checkout =
        CheckoutRequest { project_path: world.repo.clone(), branch: Some(branch.clone()), create: false, remote: false, start_point: None, detach: None };
    assert_eq!(world.worktrees.checkout_project_branch(checkout, &cancel).await.unwrap_err().code(), Some(errors::WORKTREE_BRANCH_OCCUPIED));
    let seen = world.worktrees.inspect_project_branch(&world.repo, &branch, &cancel).await.unwrap();
    let manage = async |action: &str| {
        let request = ManageRequest {
            project_path: world.repo.clone(),
            branch: branch.clone(),
            action: action.into(),
            commit: seen.commit.clone(),
            target: seen.target.clone(),
            target_commit: seen.target_commit.clone(),
            confirmed: true,
            force: true,
        };
        world.worktrees.manage_project_branch(request, &Open, &cancel).await.unwrap_err().code()
    };
    assert_eq!(manage("delete-branch").await, Some(errors::WORKTREE_BUSY_JOBS));
    assert_eq!(manage("merge").await, Some(errors::WORKTREE_DIRTY));
    let target = seen.target.clone().unwrap();
    let merged = world.worktrees.merge_branch_into_project(&world.repo, &branch, &target, true, &cancel).await;
    assert_eq!(merged.unwrap_err().code(), Some(errors::WORKTREE_DIRTY));
    let repo = world.worktrees.scm().open(&world.repo, &cancel).await.unwrap();
    assert!(repo.rename_branch(&branch, "renamed").await.is_err() && repo.delete_branch(&branch).await.is_err());
    restored(world.turn(&path, "s1").await.unwrap());
    assert_eq!(state(&path), before);
}

/// Another core works on the checkout for longer than a write waits: the turn waits for it, and git writes of this core do not.
#[tokio::test]
async fn a_turn_waits_for_a_core_that_works_on_its_checkout_as_long_as_that_lives() {
    for cut_off in [false, true] {
        let (mut world, first, path, before) = with_work().await;
        if cut_off {
            world = world.ends_at("moved").await;
        } else {
            assert_eq!(world.pass(25 * HOUR).await["removed"], json!([first.id]));
        }
        let held = PathLock::acquire(world.worktrees.scm().lane, &path, &world.cancel).await.unwrap();
        let repo = world.worktrees.scm().open(&world.repo, &world.cancel).await.unwrap();
        let works = async {
            held.wait_for_contender().await;
            let free = mixdog_rt::time::timeout(std::time::Duration::from_secs(3), repo.lock_repository()).await;
            drop(free.expect("the repository is free meanwhile").unwrap());
            mixdog_rt::time::sleep(std::time::Duration::from_secs(6)).await;
            drop(held);
        };
        let (turn, ()) = tokio::join!(world.turn(&path, "s1"), works);
        assert_eq!(matches!(turn.unwrap(), Checkout::Restored(_)), !cut_off);
        assert_eq!(state(&path), before, "cut off: {cut_off}");
    }
}

/// A restore that stands already is not given up: whoever asks is told.
#[tokio::test]
async fn a_worktree_made_again_is_not_given_up() {
    let (world, first, path, _) = with_work().await;
    assert_eq!(world.pass(25 * HOUR).await["removed"], json!([first.id]));
    let entry = world.worktrees.retired_of_session("s1", &world.cancel).await.unwrap().unwrap();
    assert_eq!(world.worktrees.archived_owners(&world.cancel).await.unwrap(), HashSet::from(["s1".to_owned()]));
    restored(world.turn(&path, "s1").await.unwrap());
    assert!(!world.worktrees.forget_retired(&entry, false, &world.cancel).await.unwrap());
    assert!(path.join("draft.txt").exists() && world.refs("refs/mixdog").is_empty());
}
