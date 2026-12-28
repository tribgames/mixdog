//! What stands of the code agents wrote, in real repositories.

use std::path::PathBuf;
use std::process::Command;

use mixdog_core_review::turn_review::LaneDisk;
use mixdog_core_review::turn_review::Store;
use mixdog_ledger::share::Sent;
use mixdog_ledger::share::Written;

use super::*;

fn real_now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Runs git with a commit's time at `at`.
fn git_at(folder: &Path, at: i64, args: &[&str]) {
    let date = format!("@{} +0000", at / 1000);
    let mut git = Command::new("git");
    git.current_dir(folder).args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"]);
    let output = git.args(args).env("GIT_COMMITTER_DATE", &date).env("GIT_AUTHOR_DATE", &date).output().unwrap();
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

/// A repository with a commit from the day before, and a data folder with the change records of turns.
pub(super) struct Work {
    dir: tempfile::TempDir,
    pub(super) top: PathBuf,
    records: Store,
}

impl Work {
    pub(super) fn new(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("repo");
        std::fs::create_dir_all(&top).unwrap();
        git_at(&top, 0, &["init", "-q", "-b", "main"]);
        for (path, text) in files {
            put(&top, path, text);
        }
        put(&top, "README", "a repository\n");
        let work = Self { records: Store::new(Arc::new(LaneDisk::new(mixdog_rt::testing::tokens())), dir.path()), dir, top };
        work.commit_at(real_now() - DAY);
        work
    }

    fn commit_at(&self, at: i64) {
        git_at(&self.top, at, &["add", "-A"]);
        git_at(&self.top, at, &["commit", "-q", "-m", "c"]);
    }

    /// Commits all there is, later than anything written so far.
    pub(super) fn commit(&self) {
        self.commit_at(real_now() + MINUTE);
    }

    fn git(&self, args: &[&str]) {
        git_at(&self.top, real_now() + MINUTE, args);
    }

    /// `session` writes `text` into a file below `root`, over what stands there, and its turn is recorded.
    pub(super) async fn write(&self, session: &str, root: &Path, path: &str, text: &str) {
        let before = std::fs::read_to_string(root.join(path)).unwrap_or_default();
        put(root, path, text);
        let lines = |sign: &str, text: &str| text.lines().map(|line| format!("{sign}{line}\n")).collect::<String>();
        let patch = format!("--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n{}{}", lines("-", &before), lines("+", text));
        let record = json!({
            "checkpointId": format!("{session}-{path}"), "kind": "git", "root": root,
            "files": [{ "path": path, "status": "M", "state": "applied", "patch": patch, "patchEncoding": "utf8" }]
        });
        self.records.upsert_turn_change_record(session, record.as_object().unwrap()).await.unwrap();
    }

    /// What is noted of the turns `sessions` had since `from`.
    pub(super) async fn noted(&self, sessions: &[&str], known: &[(i64, Written)]) -> Vec<(i64, Written)> {
        let code = code(self.dir.path());
        let mut sent = Vec::new();
        for session in sessions {
            for record in self.records.load_turn_change_records(session).await.iter() {
                let checkpoint = record["checkpointId"].as_str().unwrap().to_owned();
                sent.push(Sent { at: real_now() - HOUR, session: (*session).to_owned(), turn: format!("turn of {session}"), checkpoint });
            }
        }
        let mut changes = code.changes(&sent, (0, i64::MAX)).await;
        for change in &mut changes {
            change.copied = change.session_of_copy().map(|_| Copied { top: self.copy(), of: self.top.clone() });
        }
        code.written(changes, known.to_vec(), |_| 0).await.unwrap()
    }

    /// Where an agent has its copy of the repository.
    fn copy(&self) -> PathBuf {
        self.dir.path().join("isolated-workers").join("w-worker")
    }

    /// Path, written and kept of each file that can be measured.
    async fn standing(&self, noted: Vec<(i64, Written)>) -> Vec<(String, u32, u32)> {
        self.stood(noted, None).await
    }

    /// The same as of a time.
    async fn stood(&self, noted: Vec<(i64, Written)>, at: Option<i64>) -> Vec<(String, u32, u32)> {
        let standing = code(self.dir.path()).standing(noted.into_iter().map(|(_, file)| (file, at)).collect()).await;
        let mut standing: Vec<_> = standing.into_iter().flatten().map(|file| (file.path, file.written, file.kept)).collect();
        standing.sort();
        standing
    }
}

fn put(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn lines(name: &str, numbers: std::ops::Range<u32>) -> String {
    numbers.map(|n| format!("    let {name}_{n} = {n};\n")).collect()
}

fn row(path: &str, written: u32, kept: u32) -> (String, u32, u32) {
    (path.to_owned(), written, kept)
}

#[tokio::test(flavor = "multi_thread")]
async fn lines_that_stand_a_day_later_are_kept_wherever_they_went() {
    let work = Work::new(&[(".gitignore", "out/\n"), (".gitattributes", "api.rs linguist-generated\n"), ("old name.rs", &lines("before", 0..20))]);
    let top = work.top.clone();
    work.write("a", &top, "kept.rs", &format!("fn a() {{\n{}}}\n\n", lines("kept", 0..4))).await;
    for path in ["rewritten.rs", "reformatted.rs", "deleted.rs", "out/ignored.rs", "api.rs", "package-lock.json", "web/app.min.js"] {
        work.write("a", &top, path, &lines("a", 0..4)).await;
    }
    work.write("a", &top, "old name.rs", &format!("{}{}", lines("before", 0..20), lines("a", 0..4))).await;
    work.write("a", &top, "fresh.rs", &lines("fresh", 0..4)).await;
    let noted = work.noted(&["a"], &[]).await;
    work.commit();
    put(&top, "rewritten.rs", &format!("{}{}", lines("a", 0..1), lines("person", 0..9)));
    put(&top, "reformatted.rs", &format!("mod a {{\r\n{}}}", lines("a", 0..4).replace("    ", "\t\t").replace(" = ", "  =  ").replace('\n', "\r\n")));
    std::fs::remove_file(top.join("deleted.rs")).unwrap();
    std::fs::create_dir(top.join("deleted.rs")).unwrap();
    put(&top, "deleted.rs/a folder now", "text\n");
    std::fs::create_dir(top.join("moved")).unwrap();
    std::fs::rename(top.join("old name.rs"), top.join("moved/new name.rs")).unwrap();
    std::fs::rename(top.join("fresh.rs"), top.join("moved/fresh.rs")).unwrap();
    work.commit();
    // What stands in the work tree alone is no committed state, and no file of it is read.
    put(&top, "kept.rs", "");
    assert_eq!(
        work.standing(noted.clone()).await,
        [
            row("deleted.rs", 4, 0),
            row("fresh.rs", 4, 4),
            row("kept.rs", 5, 5),
            row("old name.rs", 4, 4),
            row("reformatted.rs", 4, 4),
            row("rewritten.rs", 4, 1)
        ]
    );
    // Without the commit they were written on, nobody knows whether a file that is not there was moved.
    let lost = noted.into_iter().map(|(day, file)| (day, Written { base: "1".repeat(40), ..file })).collect();
    assert_eq!(work.standing(lost).await, [row("kept.rs", 5, 5), row("reformatted.rs", 4, 4), row("rewritten.rs", 4, 1)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_written_on_a_branch_that_is_gone_is_measured_where_it_went_and_nowhere_else() {
    // `main` has the same paths, with none of the lines.
    let work = Work::new(&["open.rs", "squashed.rs", "dropped.rs", "detached.rs", "loose.rs"].map(|path| (path, "fn of_main() {}\n")));
    let top = work.top.clone();
    let mut noted = Vec::new();
    for branch in ["open", "squashed", "dropped"] {
        work.git(&["checkout", "-q", "-b", branch, "main"]);
        work.write(branch, &top, &format!("{branch}.rs"), &lines("a", 0..4)).await;
        if branch == "dropped" {
            work.commit();
        }
        noted.extend(work.noted(&[branch], &[]).await);
        if branch != "dropped" {
            work.commit();
        }
    }
    // Noted before its commit, and after it.
    for (name, commits) in [("detached", false), ("loose", true)] {
        work.git(&["checkout", "-q", "--detach", "main"]);
        work.write(name, &top, &format!("{name}.rs"), &lines("a", 0..4)).await;
        if commits {
            work.commit();
        }
        noted.extend(work.noted(&[name], &[]).await);
        if !commits {
            work.commit();
        }
    }
    assert_eq!(noted.len(), 5);
    work.git(&["checkout", "-q", "main"]);
    work.git(&["merge", "-q", "--squash", "squashed"]);
    work.commit();
    work.git(&["branch", "-q", "-D", "squashed", "dropped"]);
    assert_eq!(work.standing(noted.clone()).await, [row("open.rs", 4, 4), row("squashed.rs", 4, 4)]);

    std::fs::rename(&top, work.dir.path().join("elsewhere")).unwrap();
    assert_eq!(work.standing(noted).await, [], "the repository is gone");
}

#[tokio::test(flavor = "multi_thread")]
async fn lines_of_a_pull_request_are_kept_once_its_merge_is_fetched_though_its_branch_is_deleted() {
    for merge in ["--squash", "--no-ff"] {
        let (origin, mut work) = (Work::new(&[]), Work::new(&[]));
        work.top = work.dir.path().join("clone");
        git_at(work.dir.path(), real_now(), &["clone", "-q", origin.top.to_str().unwrap(), "clone"]);
        let top = work.top.clone();
        work.git(&["checkout", "-q", "-b", "topic"]);
        work.write("worker", &top, "a.rs", &lines("a", 0..4)).await;
        // The agent committed it in its turn.
        work.commit();
        let noted = work.noted(&["worker"], &[]).await;
        work.git(&["push", "-q", "origin", "topic"]);
        work.git(&["checkout", "-q", "main"]);
        work.git(&["branch", "-q", "-D", "topic"]);
        origin.git(&["merge", "-q", merge, "topic"]);
        put(&origin.top, "a.rs", &lines("a", 0..3));
        origin.commit();
        assert_eq!(work.standing(noted.clone()).await, [], "{merge}: nobody knows here where it went");
        work.git(&["fetch", "-q"]);
        assert_eq!(work.standing(noted.clone()).await, [row("a.rs", 4, 3)], "{merge}");
        assert_eq!(work.stood(noted, Some(real_now() + HOUR)).await, [row("a.rs", 4, 3)], "{merge}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_merged_branch_that_is_gone_is_measured_by_the_names_of_now_whatever_another_one_holds() {
    let work = Work::new(&[]);
    let top = work.top.clone();
    let mut noted = Vec::new();
    for (branch, written) in [("large", 0..400), ("small", 0..4)] {
        work.git(&["checkout", "-q", "-b", branch, "main"]);
        work.write(branch, &top, &format!("{branch}.rs"), &lines("a", written)).await;
        noted.extend(work.noted(&[branch], &[]).await);
        work.commit();
        work.git(&["checkout", "-q", "main"]);
        work.git(&["merge", "-q", "--squash", branch]);
        work.commit();
        work.git(&["branch", "-q", "-D", branch]);
    }
    for (old, new) in [("small.rs", "smaller.rs"), ("smaller.rs", "smallest.rs")] {
        work.git(&["mv", old, new]);
        work.commit();
    }
    assert_eq!(work.standing(noted.clone()).await, [row("large.rs", 400, 400), row("small.rs", 4, 4)]);

    let mut code = code(work.dir.path());
    code.max_blobs = 1000;
    let standing = code.standing(noted.into_iter().map(|(_, file)| (file, None)).collect()).await;
    let standing: Vec<_> = standing.into_iter().flatten().map(|file| (file.path, file.written, file.kept)).collect();
    assert_eq!(standing, [row("small.rs", 4, 4)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_an_agent_wrote_in_a_copy_is_its_own_once_whether_the_copy_is_still_there() {
    let work = Work::new(&[("a.rs", "fn of_main() {}\n")]);
    let (top, copy) = (work.top.clone(), work.copy());
    work.git(&["worktree", "add", "-q", "--detach", copy.to_str().unwrap()]);
    // Of the second file the turn that took it over is recorded first.
    work.write("worker", &copy, "a.rs", &lines("a", 0..4)).await;
    work.write("lead", &top, "a.rs", &lines("a", 0..4)).await;
    work.write("lead", &top, "b.rs", &lines("b", 0..4)).await;
    work.write("worker", &copy, "b.rs", &lines("b", 0..4)).await;
    let there = work.noted(&["worker", "lead"], &[]).await;
    work.git(&["worktree", "remove", "--force", copy.to_str().unwrap()]);
    let gone = work.noted(&["worker", "lead"], &[]).await;
    work.commit();
    for noted in [there, gone] {
        assert!(noted.iter().all(|(_, file)| file.turn == "turn of worker" && file.branch == "main"), "{noted:?}");
        assert_eq!(work.standing(noted).await, [row("a.rs", 4, 4), row("b.rs", 4, 4)]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn code_from_before_the_consent_has_all_a_task_over_midnight_took() {
    let rig = Rig::new("http://stats");
    let midnight = NOON - 36 * HOUR;
    let dir = tempfile::tempdir().unwrap();
    let work = Work { records: Store::new(Arc::new(LaneDisk::new(mixdog_rt::testing::tokens())), rig.dir.path()), top: dir.path().join("repo"), dir };
    let (top, session) = (work.top.clone(), format!("{PRIVATE}-session"));
    put(&top, "README", "a repository\n");
    git_at(&top, midnight - DAY, &["init", "-q", "-b", "main"]);
    work.commit_at(midnight - DAY);
    work.write(&session, &top, "a.rs", &lines("a", 0..4)).await;
    work.commit_at(midnight + 2 * HOUR);
    // It was recorded as the turn ended.
    let records = std::fs::read_dir(work.records.root().join("changes")).unwrap().map(|file| file.unwrap().path());
    for file in records.filter(|file| file.is_file()) {
        let text = std::fs::read_to_string(&file).unwrap();
        let created = text.split_once("\"createdAt\":").unwrap().1.split_once(',').unwrap().0;
        std::fs::write(&file, text.replace(created, &(midnight + 65 * MINUTE).to_string())).unwrap();
    }
    let turn = turn_at(midnight - HOUR);
    let [provider, model, effort] = ["anthropic-oauth", "claude-opus-4-5", "xhigh"].map(str::to_owned);
    let ended = Some(TurnWorked { at: midnight + 64 * MINUTE, ms: Some(7_000_000), tools: true });
    let sent = Some((provider.clone(), model.clone(), effort.clone()));
    let began = Began { at: midnight - HOUR, turn: turn.clone(), of: None, sent, ended, used: Vec::new() };
    *PASTS.lock().unwrap() = vec![(session.clone(), Past { role: "lead".to_owned(), source: "lead".to_owned(), turns: vec![began], others: Vec::new() })];
    TURNS.lock().unwrap().push((session.leak(), Turn { at: midnight - HOUR, turn, role: "lead".to_owned(), provider, model, effort }));
    for at in [-50 * MINUTE, HOUR] {
        rig.record(record(&format!("{at}"), midnight + at)).await;
    }
    rig.join_telling().await;
    rig.house.overdue().await.unwrap();
    rig.pass(2 * HOUR).await;
    assert_eq!(code_in(of_day(&rig, "2026-03-10").last().unwrap()), [4, 4, 7_000_000, 2000]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_line_is_whose_who_wrote_it_first_and_never_the_persons() {
    let work = Work::new(&[]);
    let top = work.top.clone();
    put(&top, "a.rs", &lines("person", 0..5));
    work.write("worker", &top, "a.rs", &format!("{}{}", lines("person", 0..5), lines("a", 0..4))).await;
    let first = work.noted(&["worker"], &[]).await;
    work.write("lead", &top, "a.rs", &format!("{}{}", lines("a", 2..7), lines("person", 3..5))).await;
    // The turn of the one that called the worker holds the worker's lines as well.
    let patch = format!("@@ -0,0 +1 @@\n{}", lines("a", 0..4).lines().map(|line| format!("+{line}\n")).collect::<String>());
    let record = json!({ "checkpointId": "all", "kind": "git", "root": top, "files": [{ "path": "a.rs", "status": "M", "state": "applied", "patch": patch, "patchEncoding": "utf8" }] });
    work.records.upsert_turn_change_record("lead", record.as_object().unwrap()).await.unwrap();
    work.commit();
    let together = work.noted(&["lead", "worker"], &[]).await;
    let later = [first.clone(), work.noted(&["lead"], &first).await].concat();
    for noted in [together, later] {
        let standing = code(work.dir.path()).standing(noted.into_iter().map(|(_, file)| (file, None)).collect()).await;
        let mut by: Vec<_> = standing.iter().flatten().map(|file| (file.turn.as_str(), file.written, file.kept)).collect();
        by.sort_unstable();
        assert_eq!(by, [("turn of lead", 3, 3), ("turn of worker", 4, 2)]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_look_sees_what_stood_a_day_after_the_writing() {
    let work = Work::new(&[]);
    let top = work.top.clone();
    work.write("worker", &top, "a.rs", &lines("a", 0..4)).await;
    work.write("worker", &top, "never.rs", &lines("n", 0..4)).await;
    let noted = work.noted(&["worker"], &[]).await;
    let (now, due) = (real_now(), noted[0].1.due());
    git_at(&top, now, &["add", "a.rs"]);
    git_at(&top, now, &["commit", "-q", "-m", "c"]);
    put(&top, "a.rs", &lines("a", 0..3));
    git_at(&top, now + 20 * HOUR, &["commit", "-q", "-a", "-m", "c"]);
    put(&top, "a.rs", "");
    work.commit_at(now + 30 * HOUR);
    assert_eq!(work.standing(noted.clone()).await, [row("a.rs", 4, 0), row("never.rs", 4, 4)]);
    assert_eq!(work.stood(noted.clone(), Some(due)).await, [row("a.rs", 4, 3), row("never.rs", 4, 0)]);
    // No state is known of before the first commit or without Git's log. Of a branch that was deleted and made again since, that of
    // `HEAD` is, where its lines were.
    assert_eq!(work.stood(noted.clone(), Some(now - 2 * DAY)).await, []);
    git_at(&top, now + 40 * HOUR, &["checkout", "-q", "-b", "other"]);
    git_at(&top, now + 40 * HOUR, &["branch", "-q", "-D", "main"]);
    git_at(&top, now + 40 * HOUR, &["branch", "-q", "main"]);
    assert_eq!(work.stood(noted.clone(), Some(due)).await, [row("a.rs", 4, 3), row("never.rs", 4, 0)]);
    std::fs::remove_dir_all(top.join(".git/logs")).unwrap();
    assert_eq!(work.stood(noted, Some(due)).await, []);
}
