//! What stands of the code agents wrote, in real repositories.

use std::path::PathBuf;
use std::process::Command;

use mixdog_core_review::turn_review::LaneDisk;
use mixdog_core_review::turn_review::Store;
use mixdog_ledger::share::Sent;
use mixdog_ledger::share::Written;

use super::super::code::Change;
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
        code.written(code.changes(&sent, (0, i64::MAX)).await, known.to_vec(), |_| 0).await.unwrap()
    }

    /// Path, written and kept of each file that can be measured.
    async fn standing(&self, noted: Vec<(i64, Written)>) -> Vec<(String, u32, u32)> {
        let standing = code(self.dir.path()).standing(noted.into_iter().map(|(_, file)| file).collect()).await;
        let mut standing: Vec<_> = standing.into_iter().map(|file| (file.path, file.written, file.kept)).collect();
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
async fn lines_that_stand_a_week_later_are_kept_wherever_they_went() {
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
async fn a_record_is_the_turns_that_names_its_checkpoint() {
    let work = Work::new(&[]);
    work.write("a", &work.top.clone(), "a.rs", &lines("a", 0..4)).await;
    let code = code(work.dir.path());
    let sent = |checkpoint: &str| [Sent { at: real_now(), session: "a".to_owned(), turn: "turn".to_owned(), checkpoint: checkpoint.to_owned() }];
    assert!(code.changes(&sent("another"), (0, i64::MAX)).await.is_empty());
    assert_eq!(code.changes(&sent("a-a.rs"), (0, i64::MAX)).await.len(), 1);
}

#[tokio::test]
async fn what_agents_wrote_is_read_and_hashed_on_the_maintenance_lane() {
    let work = Work::new(&[]);
    work.write("a", &work.top, "a.rs", &lines("a", 0..4)).await;
    let code = code(work.dir.path());
    let sent = [Sent { at: real_now(), session: "a".to_owned(), turn: "turn".to_owned(), checkpoint: "a-a.rs".to_owned() }];
    let held = mixdog_rt::testing::hold_full(mixdog_rt::LaneKind::InteractiveIo);
    let changes = tokio::select! {
        biased;
        changes = code.changes(&sent, (0, i64::MAX)) => changes,
        () = held.met_by_a_submit() => panic!("a record is read on the lane of what a person waits for"),
    };
    drop(held);
    assert_eq!(changes.len(), 1);
    // The checkout is looked at in the first job, the lines are hashed in the second.
    let refused = mixdog_rt::testing::refuse_nth_job_on_this_thread(1);
    assert!(code.written(changes, Vec::new(), |_| 0).await.is_none(), "without its job there is no answer, which is no empty one");
    drop(refused);
}

/// Two branches are read one after the other: each fits, both together do not.
#[tokio::test(flavor = "multi_thread")]
async fn a_repository_over_the_limit_is_left_out_whole() {
    let work = Work::new(&[]);
    let mut files = Vec::new();
    for branch in ["one", "two"] {
        work.git(&["checkout", "-q", "-b", branch, "main"]);
        work.write(branch, &work.top, &format!("{branch}.rs"), &lines(branch, 0..100)).await;
        files.extend(work.noted(&[branch], &[]).await.into_iter().map(|(_, file)| file));
        work.commit();
    }
    let size = std::fs::metadata(work.top.join("two.rs")).unwrap().len();
    let mut code = code(work.dir.path());
    code.max_blobs = 2 * size;
    assert!(code.standing(files.clone()).await.is_empty());
    code.max_blobs = 3 * size;
    assert_eq!(code.standing(files).await.len(), 2);
}

/// Git answers for the first of them before it was asked for the last.
#[tokio::test(flavor = "multi_thread")]
async fn many_files_are_measured_as_one_is() {
    let work = Work::new(&[]);
    let text = lines("a", 0..1500);
    work.write("a", &work.top, "a.rs", &text).await;
    let one = work.noted(&["a"], &[]).await.pop().unwrap();
    let path = |n: u32| format!("{}/{n}.rs", "a folder of a long name".repeat(5));
    (0..300).for_each(|n| put(&work.top, &path(n), &text));
    work.commit();
    let noted = (0..300).map(|n| (0, Written { path: path(n), ..one.1.clone() })).collect();
    let standing = work.standing(noted).await;
    assert_eq!((standing.len(), standing.iter().all(|(_, written, kept)| (*written, *kept) == (1500, 1500))), (300, true));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_never_committed_is_not_measured_until_something_is() {
    let work = Work::new(&[]);
    work.write("a", &work.top.clone(), "a.rs", &lines("a", 0..4)).await;
    let noted = work.noted(&["a"], &[]).await;
    assert_eq!(noted.len(), 1);
    assert_eq!(work.standing(noted.clone()).await, []);
    git_at(&work.top, real_now() + MINUTE, &["commit", "-q", "--allow-empty", "-m", "another"]);
    assert_eq!(work.standing(noted).await, [row("a.rs", 4, 0)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_written_on_a_branch_that_is_gone_or_on_none_is_never_measured_against_another() {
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
    assert_eq!(work.standing(noted.clone()).await, [row("open.rs", 4, 4)]);

    std::fs::rename(&top, work.dir.path().join("elsewhere")).unwrap();
    assert_eq!(work.standing(noted).await, [], "the repository is gone");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_work_tree_of_an_agent_is_followed_into_main() {
    let work = Work::new(&[]);
    let tree = work.dir.path().join("worker's tree");
    work.git(&["worktree", "add", "-q", "-b", "worker", tree.to_str().unwrap()]);
    work.write("worker", &tree, "a.rs", &lines("a", 0..6)).await;
    let noted = work.noted(&["worker"], &[]).await;
    git_at(&tree, real_now() + MINUTE, &["add", "-A"]);
    git_at(&tree, real_now() + MINUTE, &["commit", "-q", "-m", "c"]);
    let committed = work.noted(&["worker"], &[]).await;
    assert_eq!(work.standing(noted.clone()).await, [row("a.rs", 6, 6)], "on its own branch");
    work.git(&["merge", "-q", "--no-ff", "-m", "m", "worker"]);
    work.git(&["worktree", "remove", tree.to_str().unwrap()]);
    put(&work.top, "a.rs", &lines("a", 0..3));
    work.commit();
    assert_eq!(work.standing(noted.clone()).await, [row("a.rs", 6, 3)], "merged, and main went on");
    work.git(&["branch", "-q", "-D", "worker"]);
    assert_eq!(work.standing(committed).await, [row("a.rs", 6, 3)], "its commit is known to be merged");
    assert_eq!(work.standing(noted).await, [], "nobody knows what became of it");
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
        let standing = code(work.dir.path()).standing(noted.into_iter().map(|(_, file)| file).collect()).await;
        let mut by: Vec<_> = standing.iter().map(|file| (file.turn.as_str(), file.written, file.kept)).collect();
        by.sort_unstable();
        assert_eq!(by, [("turn of lead", 3, 3), ("turn of worker", 4, 2)]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_code_of_a_day_is_in_the_report_of_a_week_later_and_goes() {
    let rig = Rig::new("http://stats");
    let work = Work::new(&[]);
    rig.clock.store(real_now(), Ordering::Relaxed);
    let session = "thread-1";
    let records = Store::new(Arc::new(LaneDisk::new(mixdog_rt::testing::tokens())), rig.dir.path());
    let agent = async |name: &str| {
        rig.request(name).await;
        work.write(session, &work.top, &format!("{name}.rs"), &lines("a", 0..4)).await;
        let made = work.records.load_turn_change_records(session).await.last().unwrap().clone();
        records.upsert_turn_change_record(session, &made).await.unwrap();
    };

    agent("before").await;
    rig.pass(2 * HOUR).await;
    assert_eq!(rig.stored("share:").iter().filter(|row| !row.starts_with("share:asked:")).count(), 0, "nothing without a consent");

    rig.clock.store(real_now(), Ordering::Relaxed);
    rig.join().await;
    let day = rig.now().div_euclid(DAY);
    agent("a").await;
    rig.house.tick().await.unwrap();
    assert!(rig.stored("share:code:").is_empty());
    work.commit();
    rig.pass(70 * MINUTE).await;
    assert_eq!(rig.stored("share:code:").len(), 1);
    rig.pass(8 * DAY + 7 * HOUR).await;
    let sent = rig.server.seen("PUT");
    let bodies: Vec<Value> = sent.iter().map(|request| serde_json::from_slice(&request.body).unwrap()).collect();
    assert_eq!(bodies.len(), 2);
    assert!(bodies[0].get("code").is_none());
    let date = chrono::DateTime::from_timestamp_millis((day + 7) * DAY).unwrap().format("%Y-%m-%d").to_string();
    assert!(sent[1].url.ends_with(&date), "{}", sent[1].url);
    let code = json!([{ "role": "lead", "provider": "anthropic", "model": "claude-opus-4-5", "effort": "high", "lang": "rust", "written": 4, "kept": 4, "usd": 0.1, "ms": 9000, "tokens": 1000 }]);
    assert_eq!(bodies[1], json!({ "rev": 3, "v": 1, "measure": 2, "models": [], "code": code, "plans": [], "providers": [] }));
    assert!(rig.stored("share:code:").is_empty() && rig.stored("share:spent:").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_written_before_anybody_noted_it_is_of_the_branch_that_was_checked_out_then() {
    let work = Work::new(&[]);
    let code = code(work.dir.path());
    let now = real_now();
    let worked = |branch: &str| now - if branch == "open" { 8 } else { 4 } * HOUR;
    for branch in ["open", "dropped"] {
        git_at(&work.top, worked(branch) - HOUR, &["checkout", "-q", "-b", branch, "main"]);
        work.write(branch, &work.top, &format!("{branch}.rs"), &lines("a", 0..4)).await;
        work.commit_at(worked(branch) + HOUR);
        git_at(&work.top, worked(branch) + HOUR, &["checkout", "-q", "main"]);
    }
    work.git(&["branch", "-q", "-D", "dropped"]);
    let found = async |earlier: i64| {
        let records = code.records(["open", "dropped"].into_iter(), (0, i64::MAX)).await;
        let past = |(session, _, record): (String, i64, _)| {
            let at = worked(&session) - earlier;
            Change::past(session, at, at, record)
        };
        let changes = records.into_iter().map(past).collect();
        let written = code.written(changes, Vec::new(), |_| 0).await.unwrap();
        (written.iter().map(|(_, file)| file.branch.clone()).collect::<Vec<_>>(), work.standing(written).await)
    };
    assert_eq!(found(0).await, (vec!["open".to_owned(), "dropped".to_owned()], vec![row("open.rs", 4, 4)]));
    assert_eq!(found(9 * DAY).await, (Vec::new(), Vec::new()), "nobody knows what was checked out");
}

/// The rows of the last report that went out: role, written and kept.
fn code_told(rig: &Rig) -> Vec<(String, u64, u64)> {
    let body = rig.reports().last().unwrap().1.clone();
    let rows = body.get("code").and_then(Value::as_array).cloned().unwrap_or_default();
    assert!(rows.iter().all(|row| ["usd", "ms", "tokens", "auto"].iter().all(|field| row.get(field).is_none())), "{rows:?}");
    rows.iter().map(|row| (row["role"].as_str().unwrap().to_owned(), row["written"].as_u64().unwrap(), row["kept"].as_u64().unwrap())).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_code_of_a_week_before_joining_is_told_from_the_day_of_joining_where_all_of_it_is_recorded() {
    let rig = Rig::new("http://stats");
    let work = Work::new(&[]);
    let records = Store::new(Arc::new(LaneDisk::new(mixdog_rt::testing::tokens())), rig.dir.path());
    let now = real_now();
    let of = |session: &str, model: &str| UsageRecord { session_id: session.to_owned(), model: model.to_owned(), share: None, ..record(session, now) };
    let write = async |session: &'static str, told: Option<&str>, agents: &[&str], text: &str| {
        rig.record(of(session, "claude-opus-4-5")).await;
        if let Some(role) = told {
            let [role, provider, model, effort] = [role, "anthropic-oauth", "claude-opus-4-5", "high"].map(str::to_owned);
            TURNS.lock().unwrap().push((session, Turn { at: now - MINUTE, role, provider, model, effort }));
        }
        // Another one's file, unless it is the worker's and its Lead's.
        let path = if session == "lead" { "worker.rs".to_owned() } else { format!("{session}.rs") };
        put(&work.top, &path, text);
        let patch = format!("@@ -0,0 +1 @@\n{}", text.lines().map(|line| format!("+{line}\n")).collect::<String>());
        let agents: Vec<Value> = agents.iter().map(|agent| json!({ "sessionId": agent })).collect();
        let file = json!({ "path": path, "status": "M", "state": "applied", "patch": patch, "patchEncoding": "utf8" });
        let record = json!({ "checkpointId": "c", "kind": "git", "root": work.top, "agents": agents, "files": [file] });
        records.upsert_turn_change_record(session, record.as_object().unwrap()).await.unwrap();
    };
    write("worker", Some("worker"), &[], &lines("a", 0..4)).await;
    write("lead", Some("lead"), &["worker"], &lines("a", 0..7)).await;
    write("unknown", None, &[], &lines("b", 0..4)).await;
    write("of an agent that is gone", Some("lead"), &["gone"], &lines("c", 0..4)).await;
    write("two models", Some("worker"), &[], &lines("d", 0..4)).await;
    rig.record(UsageRecord { id: "other".to_owned(), ..of("two models", "gpt-5.5") }).await;
    work.commit();

    rig.clock.store((now.div_euclid(DAY) + 7) * DAY + 12 * HOUR, Ordering::Relaxed);
    rig.join_telling().await;
    assert_eq!(code_told(&rig), [], "joining does not wait for it");
    rig.house.tick().await.unwrap();
    rig.pass(50 * MINUTE).await;
    assert_eq!(rig.reports().len(), 1);
    rig.pass(10 * MINUTE).await;
    let known = [("worker".to_owned(), 4, 4), ("lead".to_owned(), 3, 3)];
    assert_eq!((rig.reports().len(), code_told(&rig)), (2, known.to_vec()));

    // Measured once for the day, whatever becomes of the code, and by whichever core.
    put(&work.top, "worker.rs", &lines("a", 0..1));
    git_at(&work.top, rig.now(), &["commit", "-q", "-a", "-m", "c"]);
    let (second, _ledger) = core(&rig.dir.path().join("ledger.sqlite"), rig.server.clone(), "http://stats", "", &rig.clock);
    rig.clock.fetch_add(HOUR, Ordering::Relaxed);
    second.tell().await.unwrap();
    assert_eq!(rig.reports().len(), 2);
    rig.request("a").await;
    rig.clock.fetch_add(HOUR, Ordering::Relaxed);
    second.tell().await.unwrap();
    assert_eq!((rig.reports().len(), code_told(&rig)), (3, known.to_vec()));
    // The PC is off as the day ends.
    rig.request("b").await;
    rig.clock.fetch_add(10 * HOUR, Ordering::Relaxed);
    rig.pass(7 * HOUR).await;
    assert_eq!((rig.reports().len(), code_told(&rig)), (4, known.to_vec()), "the last report of the day");

    rig.house.set_sharing(false).await.unwrap();
    assert!(rig.stored("share:ctl:measured").is_empty() && rig.stored("share:code:").is_empty());
    rig.pass(10 * MINUTE).await;
    rig.server.seen.lock().unwrap().clear();
    rig.clock.store((now.div_euclid(DAY) + 7) * DAY + 14 * HOUR, Ordering::Relaxed);
    rig.join_telling().await;
    rig.house.tick().await.unwrap();
    rig.pass(HOUR).await;
    assert_eq!(code_told(&rig), [("worker".to_owned(), 4, 1), ("lead".to_owned(), 3, 0)], "as after the first time");
}
