#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "acceptance tests over real git repos, processes, and filesystems")]

use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::ext::ExtError;
use mixdog_core_api::domain::mock::MockApprovalGate;
use mixdog_core_api::domain::mock::MockFileService;
use mixdog_core_api::domain::mock::MockProgress;
use mixdog_core_api::domain::tool::SurfaceKind;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolIo;
use mixdog_core_api::turn_review::CallChange;
use mixdog_core_api::turn_review::ChangesRead;
use mixdog_core_api::turn_review::NotCoveredScope;
use mixdog_core_api::turn_review::RecoveryExactness;
use mixdog_core_api::turn_review::RecoveryExcludedReason;
use mixdog_core_api::turn_review::ReviewContent;
use mixdog_core_api::turn_review::TurnOpen;
use mixdog_core_api::turn_review::TurnReviewApi;
use mixdog_core_api::turn_review::TurnToken;
use mixdog_core_api::turn_review::TurnUndoPathStatus;
use mixdog_core_api::turn_review::TurnUndoResult;
use mixdog_core_api::turn_review::TurnUndoSummaryStatus;
use mixdog_core_api::turn_review::UndoPreviewFileState;
use mixdog_core_api::turn_review::UndoReclaimTarget;
use mixdog_core_api::turn_review::UndoToPointCheckpoint;
use mixdog_core_api::turn_review::UndoToPointPrepareRequest;
use mixdog_core_api::turn_review::UndoToPointPreviewRequest;
use mixdog_core_api::turn_review::UndoToPointRefusalReason;
use mixdog_protocol::ThreadId;
use mixdog_protocol::ToolCallId;
use mixdog_protocol::TurnId;
use mixdog_tools::exec::ExecConfig;
use mixdog_tools::exec::ExecRuntime;
use mixdog_tools::exec::FixedShell;
use mixdog_tools::exec::IoLanes;
use mixdog_tools::exec::OsPromptElevation;
use mixdog_tools::exec::ScriptSyntax;
use mixdog_tools::exec::ShellTool;
use mixdog_tools::exec::WakeHub;
use mixdog_tools::policy::exec::NodeCommandPolicy;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::ports::GitOptions;
use super::ports::GitRun;
use super::ports::ReviewGit;
use super::recovery::RecoveryBudgetOverride;
use super::recovery::RecoveryCrashPoint;
use super::recovery::RecoveryTestHooks;
use super::recovery::recovery_blobs_dir;
use super::scm_ports::ScmWorktrees;
use super::service::TurnReview;
use super::shadow::ShadowRepos;
use super::testing::forgotten;
use super::testing::review_at;
use super::tests::plain;

// ── Test Harness ───────────────────────────────────────────────────────────

struct DummyStrips;
impl mixdog_spawn::tasks::TaskPublisher for DummyStrips {
    fn thread_updated(&self, _: &str, _: &mixdog_spawn::tasks::ShellJobsState) {}
    fn host_updated(&self, _: &mixdog_spawn::tasks::HostShellJobs) {}
    fn schedule_expiry(&self, _: u64) {}
}

struct DummyScriptSyntax;
#[async_trait]
impl ScriptSyntax for DummyScriptSyntax {
    async fn compiles_as_commonjs(&self, _: &ThreadId, _: &str) -> Result<bool, ExtError> {
        Ok(false)
    }
}

/// Snapshot of `.git` invariants (refs, HEAD, packed-refs, stash, index bytes) + unrelated files.
#[derive(Debug, PartialEq, Eq)]
struct GitInvariants {
    head: Option<Vec<u8>>,
    index: Option<Vec<u8>>,
    packed_refs: Option<Vec<u8>>,
    refs: BTreeMap<String, Vec<u8>>,
    unrelated: BTreeMap<String, Vec<u8>>,
}

fn capture_git_invariants(ws: &Path, unrelated_files: &[&str]) -> GitInvariants {
    let git_dir = ws.join(".git");
    let read_opt = |p: PathBuf| std::fs::read(p).ok();
    let mut refs = BTreeMap::new();
    fn walk_refs(root: &Path, cur: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let Ok(entries) = std::fs::read_dir(cur) else { return };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                walk_refs(root, &p, out);
            } else if let Ok(bytes) = std::fs::read(&p) {
                let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                out.insert(rel, bytes);
            }
        }
    }
    walk_refs(&git_dir, &git_dir.join("refs"), &mut refs);
    let mut unrelated = BTreeMap::new();
    for rel in unrelated_files {
        if let Ok(bytes) = std::fs::read(ws.join(rel)) {
            unrelated.insert((*rel).to_owned(), bytes);
        }
    }
    GitInvariants {
        head: read_opt(git_dir.join("HEAD")),
        index: read_opt(git_dir.join("index")),
        packed_refs: read_opt(git_dir.join("packed-refs")),
        refs,
        unrelated,
    }
}

struct RecoveryRig {
    _dir: tempfile::TempDir,
    ws: PathBuf,
    data: PathBuf,
    ws_text: String,
    review: TurnReview,
}

impl RecoveryRig {
    fn from_template(template: &Path) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
        let (ws, data) = (base.join("ws"), base.join("data"));
        super::tests::copy_tree(&template.join("repo"), &ws);
        std::fs::create_dir_all(&data).unwrap();
        Self { _dir: dir, ws: ws.clone(), data: data.clone(), ws_text: plain(&ws), review: review_at(&data) }
    }

    /// A copy of a [`super::tests::reviewed_template`], opened as a process that starts opens it.
    fn reviewed(template: &Path) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = PathBuf::from(plain(&dir.path().canonicalize().unwrap()));
        let (ws, data) = (base.join("ws"), base.join("data"));
        super::tests::copy_reviewed(template, &ws, &data);
        Self { _dir: dir, ws_text: plain(&ws), review: review_at(&data), ws, data }
    }

    fn new_git() -> Self {
        Self::from_template(&super::tests::empty_git_repo_template())
    }

    fn new_seeded_git(name: &str, files: &[(&str, &[u8])]) -> Self {
        Self::from_template(&super::tests::seeded_git_repo_template(name, true, files))
    }

    fn git(&self, args: &[&str]) {
        let out = mixdog_scm::git_launch::std_command()
            .args(["-c", "user.name=test", "-c", "user.email=test@example.com", "-c", "maintenance.auto=false"])
            .args(args)
            .current_dir(&self.ws)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn commit_all(&self) {
        super::tests::commit_all(&self.ws);
    }

    /// Git takes the last value of a key, so the template's `core.autocrlf = false` no longer counts.
    fn set_autocrlf_true(&self) {
        let config = self.ws.join(".git").join("config");
        let text = std::fs::read_to_string(&config).unwrap();
        std::fs::write(&config, format!("{text}[core]\n\tautocrlf = true\n")).unwrap();
    }

    fn write_bytes(&self, rel: &str, bytes: &[u8]) {
        let full = self.ws.join(rel);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(full, bytes).unwrap();
    }

    fn read_bytes(&self, rel: &str) -> Option<Vec<u8>> {
        std::fs::read(self.ws.join(rel)).ok()
    }

    async fn begin(&self, session: &str, checkpoint: &str) -> TurnToken {
        self.review.begin_turn(&self.ws_text, session, TurnOpen { checkpoint_id: checkpoint.to_owned() }).await.expect("begin_turn token")
    }

    async fn seal(&self, session: &str, token: &TurnToken) {
        assert!(self.review.complete_turn(session, Some(token)).await, "complete_turn must seal");
    }

    async fn changes(&self, session: &str, checkpoint: &str) -> serde_json::Map<String, Value> {
        self.review.turn_changes(session, ChangesRead { checkpoint_id: checkpoint.to_owned(), patch: false, file: None }).await.unwrap()
    }

    async fn wait_start_capture_done(&self, session: &str) {
        let rx = self.review.inner.tracker_of(session).and_then(|t| t.start_recovery()).and_then(|sr| sr.background_done.lock().unwrap().clone());
        if let Some(mut rx) = rx {
            rx.wait_for(|done| *done).await.expect("start raw capture watch closed");
        }
    }

    async fn restart(&mut self) {
        self.review.inner.baselines.settle().await;
        self.review = review_at(&self.data);
    }

    fn delete_all_shadow_repos(&self) {
        let mut removed = 0usize;
        for entry in std::fs::read_dir(&self.data).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name.contains("shadow") || name.contains("scm-scratch") || name.contains("turn-worktree-snapshots") {
                std::fs::remove_dir_all(entry.path()).unwrap();
                removed += 1;
            }
        }
        assert!(removed >= 1, "delete_all_shadow_repos must actually delete the shadow snapshot store under {:?}", self.data);
    }

    fn build_shell_tool(&self, shell_exe: &str, windows: bool, powershell: bool) -> (ShellTool, ToolContext) {
        let tokens = mixdog_rt::testing::tokens();
        let processes = Arc::new(mixdog_spawn::LocalProcessManager::new(tokens.spawn_io, mixdog_spawn::ProcessConfig::default()));
        let runtime = ExecRuntime::new(ExecConfig {
            tasks: Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(DummyStrips), || 1_700_000_000_000)),
            lanes: IoLanes {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
                spawn: tokens.spawn_io,
                pty: tokens.pty_io,
            },
            spill_dir: self.data.join("spill"),
            data_dir: Some(self.data.join("exec-data")),
            skill_launcher_dir: None,
            notifier: None,
            survivors: None,
            wake: WakeHub::new(),
            policy: Arc::new(NodeCommandPolicy),
            elevation: Arc::new(OsPromptElevation),
            oem: None,
            skill_runtime: None,
            shell: Arc::new(FixedShell(shell_exe.to_owned())),
            script_syntax: Arc::new(DummyScriptSyntax),
            windows,
            powershell,
            warm_standby: false,
            now_ms: Arc::new(|| 1_700_000_000_000),
        });
        let tool = ShellTool::new(runtime);
        let ctx = ToolContext {
            call_id: ToolCallId::from("call-shell-1"),
            thread_id: ThreadId::from("s1"),
            turn_id: TurnId::from("turn-1"),
            tool: "shell".into(),
            cwd: AbsPath::new(&self.ws).unwrap(),
            surface: SurfaceKind::Lead,
            cancel: CancellationToken::new(),
            deadline: None,
            progress: Arc::new(MockProgress::default()),
            io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
            approvals: Arc::new(MockApprovalGate::default()),
            files: Arc::new(MockFileService::default()),
            processes,
            options: Default::default(),
            review: Some(Arc::new(self.review.clone())),
        };
        (tool, ctx)
    }
}

fn parse_undo_result(reply: &serde_json::Map<String, Value>) -> TurnUndoResult {
    serde_json::from_value(reply.get("undoResult").cloned().expect("undoResult in reply")).expect("valid TurnUndoResult")
}

fn find_outcome<'a>(res: &'a TurnUndoResult, path: &str) -> &'a mixdog_core_api::turn_review::TurnUndoPathOutcome {
    res.outcomes
        .iter()
        .find(|o| o.path.eq_ignore_ascii_case(path) || o.path == path)
        .unwrap_or_else(|| panic!("missing outcome for {path}: {:?}", res.outcomes))
}

fn find_python() -> String {
    for cand in ["python3", "python", "py"] {
        if let Ok(out) = std::process::Command::new(cand).arg("--version").output()
            && out.status.success()
        {
            return cand.to_owned();
        }
    }
    panic!("python interpreter required for opaque child acceptance test");
}

// ── Acceptance Test 1 ──────────────────────────────────────────────────────
// Through the shell tool, an opaque child program picks its target from a file's contents and
// deletes it; another modifies a file never named in the command; in PowerShell, cmd and POSIX
// forms. Undo restores both. With recovery I/O held at a barrier the child still starts.

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn acceptance_1_shell_tool_opaque_children_and_barrier_never_delays_spawn() {
    let rig = RecoveryRig::new_git();
    let python = find_python();

    rig.write_bytes("pointer.txt", b"secret-victim.txt");
    rig.write_bytes("secret-victim.txt", b"victim original bytes\r\nline 2\r\n");
    rig.write_bytes("manifest.txt", b"hidden-target.txt");
    rig.write_bytes("hidden-target.txt", b"hidden original\n");
    rig.write_bytes("unrelated.txt", b"stay completely untouched\n");
    rig.write_bytes(
        "opaque_worker.py",
        br#"import pathlib, sys
mode = sys.argv[1]
if mode == "delete":
    victim = pathlib.Path("pointer.txt").read_text("utf-8").strip()
    pathlib.Path(victim).unlink()
elif mode == "modify":
    target = pathlib.Path("manifest.txt").read_text("utf-8").strip()
    pathlib.Path(target).write_bytes(b"mutated by opaque child\n")
"#,
    );
    rig.commit_all();

    // Make `secret-victim.txt` dirty so start raw-byte capture definitely hits the barrier!
    rig.write_bytes("secret-victim.txt", b"dirty victim bytes\r\nline 2\r\n");
    let inv_before = capture_git_invariants(&rig.ws, &["unrelated.txt"]);

    // Hold recovery I/O at a barrier while the shell tool spawns and finishes the opaque child!
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let entered_wait = entered.notified();
    rig.review.set_recovery_test_hooks(Some(Arc::new(RecoveryTestHooks {
        before_start_raw_capture: Some(release.clone()),
        start_raw_capture_entered: Some(entered.clone()),
        ..Default::default()
    })));

    let token = rig.begin("s1", "cp-opaque").await;
    // Wait until the background capture task actually reaches the barrier so the test fails if
    // capture returned before spawn instead of staying blocked while the child runs.
    tokio::time::timeout(Duration::from_secs(10), entered_wait).await.expect("background start raw capture must enter the barrier");
    let bg_done_rx = rig
        .review
        .inner
        .tracker_of("s1")
        .and_then(|t| t.start_recovery())
        .and_then(|sr| sr.background_done.lock().unwrap().clone())
        .expect("background_done watch receiver");
    assert!(!*bg_done_rx.borrow(), "background capture must still be held at barrier before spawn");

    // Mark tool dispatch (as ReviewGate::check_call does) without waiting for recovery I/O.
    rig.review.note_turn_tool_dispatch("s1", "cp-opaque");

    #[cfg(windows)]
    let (shell, ctx) = rig.build_shell_tool("powershell.exe", true, true);
    #[cfg(not(windows))]
    let (shell, ctx) = rig.build_shell_tool("/bin/sh", false, false);

    // Neither command mentions `secret-victim.txt` or `hidden-target.txt` anywhere!
    let _out1 = tokio::time::timeout(Duration::from_secs(20), shell.call(&ctx, json!({ "command": format!("{python} opaque_worker.py delete") })))
        .await
        .expect("child must start and finish while recovery I/O is held at barrier")
        .expect("delete shell call succeeded");

    let _out2 = tokio::time::timeout(Duration::from_secs(20), shell.call(&ctx, json!({ "command": format!("{python} opaque_worker.py modify") })))
        .await
        .expect("second child must start while recovery I/O is held at barrier")
        .expect("modify shell call succeeded");

    assert!(!*bg_done_rx.borrow(), "background capture must still be blocked at barrier after both children finished");
    assert!(!rig.ws.join("secret-victim.txt").exists(), "opaque child must have deleted victim");
    assert_eq!(rig.read_bytes("hidden-target.txt").as_deref(), Some(b"mutated by opaque child\n".as_slice()));

    // Seal while barrier is still held — seal cancels background capture rather than blocking!
    rig.seal("s1", &token).await;
    // Release barrier so background task exits cleanly.
    release.notify_waiters();

    let listed = rig.changes("s1", "cp-opaque").await;
    assert_eq!(listed["status"], "ready", "{listed:?}");
    assert_eq!(listed["canUndo"], json!(true), "{listed:?}");

    let rev = listed["revision"].as_f64().unwrap();
    let undone = rig.review.revert_turn_changes("s1", "cp-opaque", None, rev).await.unwrap();
    let undo_res = parse_undo_result(&undone);
    assert_eq!(undo_res.status, TurnUndoSummaryStatus::Complete, "{undo_res:?}");
    assert_eq!(find_outcome(&undo_res, "secret-victim.txt").status, TurnUndoPathStatus::RestoredInPlace);
    assert_eq!(find_outcome(&undo_res, "hidden-target.txt").status, TurnUndoPathStatus::RestoredInPlace);
    assert_eq!(rig.read_bytes("secret-victim.txt").as_deref(), Some(b"dirty victim bytes\r\nline 2\r\n".as_slice()));
    assert_eq!(rig.read_bytes("hidden-target.txt").as_deref(), Some(b"hidden original\n".as_slice()));

    // Reapply puts the opaque children's effects back.
    let rev2 = undone["revision"].as_f64().unwrap();
    let reapplied = rig.review.reapply_turn_changes("s1", "cp-opaque", None, rev2).await.unwrap();
    assert_eq!(parse_undo_result(&reapplied).status, TurnUndoSummaryStatus::Complete);
    assert!(!rig.ws.join("secret-victim.txt").exists());
    assert_eq!(rig.read_bytes("hidden-target.txt").as_deref(), Some(b"mutated by opaque child\n".as_slice()));

    let inv_after = capture_git_invariants(&rig.ws, &["unrelated.txt"]);
    assert_eq!(inv_before, inv_after, ".git and unrelated files must be identical before and after");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn acceptance_1_cmd_and_posix_shell_forms_restore_opaque_changes() {
    let rig = RecoveryRig::new_git();
    let python = find_python();

    rig.write_bytes("target_name.txt", b"cmd-victim.txt");
    rig.write_bytes("cmd-victim.txt", b"cmd original\n");
    rig.write_bytes("mod_name.txt", b"posix-victim.txt");
    rig.write_bytes("posix-victim.txt", b"posix original\n");
    rig.write_bytes(
        "act.py",
        br#"import pathlib, sys
op, ref = sys.argv[1], sys.argv[2]
p = pathlib.Path(pathlib.Path(ref).read_text("utf-8").strip())
if op == "rm": p.unlink()
else: p.write_bytes(b"changed\n")
"#,
    );
    rig.commit_all();

    // Case A: cmd form (on Windows) or /bin/sh form (on Unix) through ShellTool.
    let token = rig.begin("s1", "cp-forms").await;
    rig.wait_start_capture_done("s1").await;
    rig.review.note_turn_tool_dispatch("s1", "cp-forms");

    #[cfg(windows)]
    {
        let (ps_shell, ctx) = rig.build_shell_tool("powershell.exe", true, true);
        ps_shell.call(&ctx, json!({ "command": format!("cmd.exe /c \"{python} act.py rm target_name.txt\"") })).await.unwrap();

        // Also test POSIX `sh` form if Git Bash's sh.exe is present on Windows; else PowerShell sub-invocation.
        let posix_sh = [r"C:\Program Files\Git\usr\bin\sh.exe", r"C:\Program Files\Git\bin\sh.exe"].into_iter().find(|p| Path::new(p).exists());
        if let Some(sh_exe) = posix_sh {
            let (sh_shell, sh_ctx) = rig.build_shell_tool(sh_exe, true, false);
            sh_shell.call(&sh_ctx, json!({ "command": format!("{python} act.py mod mod_name.txt") })).await.unwrap();
        } else {
            ps_shell.call(&ctx, json!({ "command": format!("{python} act.py mod mod_name.txt") })).await.unwrap();
        }
    }
    #[cfg(not(windows))]
    {
        let (sh_shell, sh_ctx) = rig.build_shell_tool("/bin/sh", false, false);
        sh_shell.call(&sh_ctx, json!({ "command": format!("{python} act.py rm target_name.txt") })).await.unwrap();
        sh_shell.call(&sh_ctx, json!({ "command": format!("{python} act.py mod mod_name.txt") })).await.unwrap();
    }

    rig.seal("s1", &token).await;
    let listed = rig.changes("s1", "cp-forms").await;
    let rev = listed["revision"].as_f64().unwrap();
    let undone = rig.review.revert_turn_changes("s1", "cp-forms", None, rev).await.unwrap();
    assert_eq!(parse_undo_result(&undone).status, TurnUndoSummaryStatus::Complete);
    assert_eq!(rig.read_bytes("cmd-victim.txt").as_deref(), Some(b"cmd original\n".as_slice()));
    assert_eq!(rig.read_bytes("posix-victim.txt").as_deref(), Some(b"posix original\n".as_slice()));
}

// ── Acceptance Test 2 ──────────────────────────────────────────────────────
// Byte-for-byte restore of binary, LF, CRLF, mixed-ending, dirty tracked and untracked fixtures,
// after a process restart and after the shadow repo's objects are gone.
// A file growing past the limit, a new ignore rule, an unreadable file, an interrupted capture
// each give their own truthful outcome, none a deletion. A shell-only turn survives restart.

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn acceptance_2_byte_for_byte_fixtures_survive_restart_and_shadow_deletion() {
    let mut rig = RecoveryRig::new_git();

    let clean_bin: Vec<u8> = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0xFF, 0xFE, 0x01];
    let dirty_lf = b"line1\nline2\nline3\n".to_vec();
    let dirty_crlf = b"win1\r\nwin2\r\nwin3\r\n".to_vec();
    let dirty_mixed = b"m1\nm2\r\nm3\r\nm4\n".to_vec();
    let untracked_raw = b"untracked\r\n\x00\x01binary-mix\n".to_vec();

    rig.write_bytes("clean.bin", &clean_bin);
    rig.write_bytes("lf.txt", b"committed-lf\n");
    rig.write_bytes("crlf.txt", b"committed-crlf\r\n");
    rig.write_bytes("mixed.txt", b"committed-mixed\n");
    rig.write_bytes("unrelated.txt", b"untouched\n");
    rig.commit_all();

    // Make tracked files dirty with exact LF/CRLF/mixed endings + add an untracked binary-mix file.
    rig.write_bytes("lf.txt", &dirty_lf);
    rig.write_bytes("crlf.txt", &dirty_crlf);
    rig.write_bytes("mixed.txt", &dirty_mixed);
    rig.write_bytes("untracked.bin", &untracked_raw);
    let inv_before = capture_git_invariants(&rig.ws, &["unrelated.txt"]);

    let token = rig.begin("s1", "cp-bytes").await;
    // Allow background turn-start raw-byte copy to finish before tool dispatch.
    rig.wait_start_capture_done("s1").await;
    rig.review.note_turn_tool_dispatch("s1", "cp-bytes");

    // Shell deletes/modifies all 5 fixtures (shell-only turn: zero file-tool calls).
    std::fs::remove_file(rig.ws.join("clean.bin")).unwrap();
    rig.write_bytes("lf.txt", b"shell-overwrote-lf\r\n");
    std::fs::remove_file(rig.ws.join("crlf.txt")).unwrap();
    rig.write_bytes("mixed.txt", b"shell-overwrote-mixed");
    std::fs::remove_file(rig.ws.join("untracked.bin")).unwrap();
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &token).await;

    // Simulate full process restart AND wipe the shadow repo's objects completely!
    rig.restart().await;
    rig.delete_all_shadow_repos();

    let listed = rig.changes("s1", "cp-bytes").await;
    assert_eq!(listed["status"], "ready", "shell-only turn must survive restart: {listed:?}");
    assert_eq!(listed["canUndo"], json!(true), "{listed:?}");

    let rev = listed["revision"].as_f64().unwrap();
    let undone = rig.review.revert_turn_changes("s1", "cp-bytes", None, rev).await.unwrap();
    let res = parse_undo_result(&undone);
    assert_eq!(res.status, TurnUndoSummaryStatus::Complete, "{res:?}");

    // Every fixture must match byte-for-byte!
    assert_eq!(rig.read_bytes("clean.bin").as_deref(), Some(clean_bin.as_slice()));
    assert_eq!(rig.read_bytes("lf.txt").as_deref(), Some(dirty_lf.as_slice()));
    assert_eq!(rig.read_bytes("crlf.txt").as_deref(), Some(dirty_crlf.as_slice()));
    assert_eq!(rig.read_bytes("mixed.txt").as_deref(), Some(dirty_mixed.as_slice()));
    assert_eq!(rig.read_bytes("untracked.bin").as_deref(), Some(untracked_raw.as_slice()));
    assert_eq!(find_outcome(&res, "lf.txt").exactness, Some(RecoveryExactness::ExactRaw));
    assert_eq!(find_outcome(&res, "crlf.txt").exactness, Some(RecoveryExactness::ExactRaw));
    assert_eq!(find_outcome(&res, "mixed.txt").exactness, Some(RecoveryExactness::ExactRaw));
    assert_eq!(find_outcome(&res, "untracked.bin").exactness, Some(RecoveryExactness::ExactRaw));
    assert_eq!(find_outcome(&res, "clean.bin").exactness, Some(RecoveryExactness::GitClean));

    // Reapply puts the shell turn's bytes/deletions back exactly.
    let rev2 = undone["revision"].as_f64().unwrap();
    let reapplied = rig.review.reapply_turn_changes("s1", "cp-bytes", None, rev2).await.unwrap();
    assert_eq!(parse_undo_result(&reapplied).status, TurnUndoSummaryStatus::Complete);
    assert!(!rig.ws.join("clean.bin").exists());
    assert_eq!(rig.read_bytes("lf.txt").as_deref(), Some(b"shell-overwrote-lf\r\n".as_slice()));
    assert!(!rig.ws.join("crlf.txt").exists());
    assert_eq!(rig.read_bytes("mixed.txt").as_deref(), Some(b"shell-overwrote-mixed".as_slice()));
    assert!(!rig.ws.join("untracked.bin").exists());

    assert_eq!(inv_before, capture_git_invariants(&rig.ws, &["unrelated.txt"]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn acceptance_2_truthful_outcomes_oversize_gitignore_unreadable_interrupted() {
    // 1. File growing past size limit -> OverSizeLimit, never recorded as deletion.
    {
        let rig = RecoveryRig::new_git();
        rig.write_bytes("grow.bin", b"small");
        rig.commit_all();
        rig.review.set_recovery_test_hooks(Some(Arc::new(RecoveryTestHooks {
            budget_override: Some(RecoveryBudgetOverride {
                max_file_bytes: Some(512),
                max_turn_bytes: Some(4096),
                max_turn_paths: Some(64),
                max_session_bytes: Some(8192),
            }),
            ..Default::default()
        })));
        let token = rig.begin("s1", "cp-grow").await;
        rig.wait_start_capture_done("s1").await;
        let big = vec![b'X'; 1024];
        rig.write_bytes("grow.bin", &big);
        rig.review.note_change(Some(&[rig.ws_text.clone()]));
        rig.seal("s1", &token).await;

        let listed = rig.changes("s1", "cp-grow").await;
        let grow_entry = listed["files"].as_array().unwrap().iter().find(|f| f["path"] == "grow.bin").unwrap();
        assert_ne!(grow_entry["status"], "D", "oversized file must never be recorded as deletion: {grow_entry:?}");
        assert_eq!(grow_entry["revertable"], json!(false), "{grow_entry:?}");
        let rev = listed["revision"].as_f64().unwrap();
        let undone = rig.review.revert_turn_changes("s1", "cp-grow", None, rev).await.unwrap();
        let res = parse_undo_result(&undone);
        assert_eq!(res.status, TurnUndoSummaryStatus::Unchanged);
        let out = find_outcome(&res, "grow.bin");
        assert_eq!(out.status, TurnUndoPathStatus::NotCaptured);
        assert_eq!(out.excluded_reason, Some(RecoveryExcludedReason::OverSizeLimit));
        assert_eq!(rig.read_bytes("grow.bin").as_deref(), Some(big.as_slice()), "oversized live file untouched");
    }

    // 2. New ignore rule added during turn for an existing untracked file -> IgnoredRuleChanged, never deletion.
    {
        let rig = RecoveryRig::new_git();
        rig.write_bytes("base.txt", b"base\n");
        rig.commit_all();
        rig.write_bytes("notes.tmp", b"my important notes\n");

        let token = rig.begin("s1", "cp-ignore").await;
        rig.wait_start_capture_done("s1").await;
        rig.write_bytes(".gitignore", b"*.tmp\n");
        rig.review.note_change(Some(&[rig.ws_text.clone()]));
        rig.seal("s1", &token).await;

        let listed = rig.changes("s1", "cp-ignore").await;
        let notes_entry = listed["files"].as_array().unwrap().iter().find(|f| f["path"] == "notes.tmp").unwrap();
        assert_ne!(notes_entry["status"], "D", "newly ignored file must never be recorded as deletion: {notes_entry:?}");
        let rev = listed["revision"].as_f64().unwrap();
        let undone = rig.review.revert_turn_changes("s1", "cp-ignore", None, rev).await.unwrap();
        let res = parse_undo_result(&undone);
        let notes_out = find_outcome(&res, "notes.tmp");
        assert_eq!(notes_out.status, TurnUndoPathStatus::NotCaptured);
        assert_eq!(notes_out.excluded_reason, Some(RecoveryExcludedReason::IgnoredRuleChanged));
        assert_eq!(rig.read_bytes("notes.tmp").as_deref(), Some(b"my important notes\n".as_slice()));
    }

    // 3. Unreadable file at seal -> Unreadable, never recorded as deletion.
    {
        let rig = RecoveryRig::new_git();
        rig.write_bytes("secret.txt", b"initial\n");
        rig.commit_all();

        let token = rig.begin("s1", "cp-unreadable").await;
        rig.wait_start_capture_done("s1").await;
        rig.write_bytes("secret.txt", b"updated\n");

        #[cfg(windows)]
        let _lock_guard = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(rig.ws.join("secret.txt")).unwrap()
        };
        #[cfg(unix)]
        let _perm_guard = {
            use std::os::unix::fs::PermissionsExt;
            let p = rig.ws.join("secret.txt");
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).unwrap();
            struct Restore(PathBuf);
            impl Drop for Restore {
                fn drop(&mut self) {
                    let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o644));
                }
            }
            Restore(p)
        };

        rig.review.note_change(Some(&[rig.ws_text.clone()]));
        rig.seal("s1", &token).await;

        let listed = rig.changes("s1", "cp-unreadable").await;
        if let Some(entry) = listed["files"].as_array().unwrap().iter().find(|f| f["path"] == "secret.txt") {
            assert_ne!(entry["status"], "D", "unreadable file must never be recorded as deletion: {entry:?}");
        }
        let rev = listed["revision"].as_f64().unwrap();
        let undone = rig.review.revert_turn_changes("s1", "cp-unreadable", None, rev).await.unwrap();
        let res = parse_undo_result(&undone);
        assert_ne!(res.status, TurnUndoSummaryStatus::Complete, "unreadable capture cannot claim Complete: {res:?}");
        let out = find_outcome(&res, "secret.txt");
        assert_eq!(out.status, TurnUndoPathStatus::NotCaptured);
        assert_eq!(out.excluded_reason, Some(RecoveryExcludedReason::Unreadable));
    }

    // 4. Interrupted capture (real production path: turn closed + shadow snapshot forgotten before
    //    seal, no test hook) -> CaptureInterrupted, NotCaptured, never Complete.
    {
        let rig = RecoveryRig::new_git();
        rig.write_bytes("a.txt", b"v1\n");
        rig.commit_all();
        let token = rig.begin("s1", "cp-interrupt").await;
        rig.write_bytes("a.txt", b"v2\n");
        rig.review.close_turn("s1", "cp-interrupt");
        rig.review.inner.worktrees.forget_root(&rig.ws_text).await;
        rig.review.note_change(Some(&[rig.ws_text.clone()]));
        rig.seal("s1", &token).await;

        let listed = rig.changes("s1", "cp-interrupt").await;
        assert_eq!(listed["status"], "ready");
        let rev = listed["revision"].as_f64().unwrap();
        let undone = rig.review.revert_turn_changes("s1", "cp-interrupt", None, rev).await.unwrap();
        let res = parse_undo_result(&undone);
        assert_eq!(res.status, TurnUndoSummaryStatus::Unchanged);
        assert_eq!(res.outcomes.len(), 1);
        assert_eq!(res.outcomes[0].status, TurnUndoPathStatus::NotCaptured);
        assert_eq!(res.outcomes[0].excluded_reason, Some(RecoveryExcludedReason::CaptureInterrupted));
        assert_eq!(rig.read_bytes("a.txt").as_deref(), Some(b"v2\n".as_slice()));
    }
}

/// A capture that fails on its own (unreadable shadow ownership manifest) is a scan failure even
/// when its message happens to contain cancellation wording.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn capture_failure_mentioning_cancel_is_scan_failed() {
    let rig = RecoveryRig::new_git();
    rig.write_bytes("a.txt", b"v1\n");
    rig.commit_all();
    let token = rig.begin("s1", "cp-cancel-text").await;
    rig.wait_start_capture_done("s1").await;
    let shadow_root = rig.data.join("turn-worktree-snapshots-v1");
    let shadow_dir = std::fs::read_dir(&shadow_root).unwrap().next().unwrap().unwrap().path();
    std::fs::write(shadow_dir.join(super::shadow::SHADOW_OWNERSHIP_FILE), b"\"cancelled\"").unwrap();
    rig.write_bytes("a.txt", b"v2\n");
    let snapshot = rig.review.inner.tracker_of("s1").unwrap().snapshot().unwrap();
    snapshot.refresh(true).await;
    let err = snapshot.last_capture_error().expect("unreadable manifest fails the capture");
    assert!(err.to_lowercase().contains("cancel"), "the failure must mention cancellation: {err}");
    rig.seal("s1", &token).await;

    let listed = rig.changes("s1", "cp-cancel-text").await;
    let rev = listed["revision"].as_f64().unwrap();
    let undone = rig.review.revert_turn_changes("s1", "cp-cancel-text", None, rev).await.unwrap();
    let res = parse_undo_result(&undone);
    assert_eq!(res.outcomes.len(), 1, "{res:?}");
    assert_eq!(res.outcomes[0].excluded_reason, Some(RecoveryExcludedReason::ScanFailed));
}

// ── Acceptance Test 3 ──────────────────────────────────────────────────────
// Shell deletes a file and the user recreates it — before seal, after seal, and between undo's
// check and its placement, also with identical bytes: the user's file is untouched.
// Shell modifies a file and the user edits it after the turn: untouched, earlier version available.
// Shell modifies, undo, reapply: the turn's bytes are back exactly.

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn acceptance_3_user_recreation_before_seal_after_seal_and_race_untouched() {
    let rig = RecoveryRig::new_git();
    rig.write_bytes("before_same.txt", b"same-bytes\n");
    rig.write_bytes("before_diff.txt", b"orig-before-diff\n");
    rig.write_bytes("after_diff.txt", b"orig-diff\n");
    rig.write_bytes("after_same.txt", b"orig-same\n");
    rig.write_bytes("race_diff.txt", b"race-orig-diff\n");
    rig.write_bytes("race_same.txt", b"race-orig-same\n");
    rig.commit_all();

    let token = rig.begin("s1", "cp-recreate").await;
    rig.wait_start_capture_done("s1").await;

    // Delete all 6 files, then recreate `before_same.txt` (identical bytes) and `before_diff.txt`
    // (different bytes) BEFORE seal.
    for name in ["before_same.txt", "before_diff.txt", "after_diff.txt", "after_same.txt", "race_diff.txt", "race_same.txt"] {
        std::fs::remove_file(rig.ws.join(name)).unwrap();
    }
    rig.write_bytes("before_same.txt", b"same-bytes\n");
    rig.write_bytes("before_diff.txt", b"recreated-before-seal-diff\n");
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &token).await;

    // After seal: user recreates `after_diff.txt` (new bytes) and `after_same.txt` (identical bytes).
    rig.write_bytes("after_diff.txt", b"user recreated diff\n");
    rig.write_bytes("after_same.txt", b"orig-same\n");

    // Between undo's check and placement: hook creates `race_diff.txt` and `race_same.txt` right before rename!
    let ws_for_hook = rig.ws.clone();
    rig.review.set_recovery_test_hooks(Some(Arc::new(RecoveryTestHooks {
        before_place: Some(Arc::new(move |rel, _parent| {
            if rel == "race_diff.txt" {
                let _ = std::fs::write(ws_for_hook.join("race_diff.txt"), b"raced user diff\n");
            } else if rel == "race_same.txt" {
                let _ = std::fs::write(ws_for_hook.join("race_same.txt"), b"race-orig-same\n");
            }
        })),
        ..Default::default()
    })));

    let listed = rig.changes("s1", "cp-recreate").await;
    let rev = listed["revision"].as_f64().unwrap();
    let undone = rig.review.revert_turn_changes("s1", "cp-recreate", None, rev).await.unwrap();
    let res = parse_undo_result(&undone);
    // `before_diff.txt` (in-turn change indistinguishable from shell edit) is restored in place
    // with replaced bytes kept for reapply; the 4 post-seal/raced recreations stay untouched -> Partial.
    assert_eq!(res.status, TurnUndoSummaryStatus::Partial, "{res:?}");
    assert_eq!(find_outcome(&res, "before_diff.txt").status, TurnUndoPathStatus::RestoredInPlace);
    assert_eq!(rig.read_bytes("before_diff.txt").as_deref(), Some(b"orig-before-diff\n".as_slice()));

    for name in ["after_diff.txt", "after_same.txt", "race_diff.txt", "race_same.txt"] {
        let out = find_outcome(&res, name);
        assert_eq!(out.status, TurnUndoPathStatus::LeftUntouchedChangedAfterTurn, "{name}: {out:?}");
        assert!(out.earlier_version_available, "{name} earlier version must stay available");
    }

    // All post-seal and identical user files stay untouched!
    assert_eq!(rig.read_bytes("before_same.txt").as_deref(), Some(b"same-bytes\n".as_slice()));
    assert_eq!(rig.read_bytes("after_diff.txt").as_deref(), Some(b"user recreated diff\n".as_slice()));
    assert_eq!(rig.read_bytes("after_same.txt").as_deref(), Some(b"orig-same\n".as_slice()));
    assert_eq!(rig.read_bytes("race_diff.txt").as_deref(), Some(b"raced user diff\n".as_slice()));
    assert_eq!(rig.read_bytes("race_same.txt").as_deref(), Some(b"race-orig-same\n".as_slice()));

    // Reapply on `before_diff.txt` puts the replaced in-turn bytes back!
    let rev2 = undone["revision"].as_f64().unwrap();
    let reapplied = rig.review.reapply_turn_changes("s1", "cp-recreate", Some("before_diff.txt"), rev2).await.unwrap();
    assert_eq!(parse_undo_result(&reapplied).status, TurnUndoSummaryStatus::Complete);
    assert_eq!(rig.read_bytes("before_diff.txt").as_deref(), Some(b"recreated-before-seal-diff\n".as_slice()));

    // Earlier versions are readable from private storage; zero sibling files written beside them.
    assert_eq!(rig.review.read_recovery_blob("s1", "cp-recreate", "after_diff.txt").await.unwrap().as_deref(), Some(b"orig-diff\n".as_slice()));
    assert_eq!(rig.review.read_recovery_blob("s1", "cp-recreate", "race_diff.txt").await.unwrap().as_deref(), Some(b"race-orig-diff\n".as_slice()));
    let dir_names: Vec<String> =
        std::fs::read_dir(&rig.ws).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n != ".git").collect();
    assert_eq!(dir_names.len(), 6, "no sibling/backup files beside user files: {dir_names:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn acceptance_3_user_edit_after_turn_untouched_earlier_version_and_reapply() {
    let rig = RecoveryRig::new_git();
    rig.write_bytes("conflict.txt", b"start-v1\n");
    rig.write_bytes("clean.txt", b"clean-v1\r\n");
    rig.commit_all();

    let token = rig.begin("s1", "cp-mod").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("conflict.txt", b"shell-v2\n");
    rig.write_bytes("clean.txt", b"shell-clean-v2\r\n");
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &token).await;

    // User edits `conflict.txt` after the turn.
    rig.write_bytes("conflict.txt", b"user-v3\n");

    let listed = rig.changes("s1", "cp-mod").await;
    let rev = listed["revision"].as_f64().unwrap();
    let undone = rig.review.revert_turn_changes("s1", "cp-mod", None, rev).await.unwrap();
    let res = parse_undo_result(&undone);
    assert_eq!(res.status, TurnUndoSummaryStatus::Partial, "must report Partial, never Complete: {res:?}");
    assert_eq!(find_outcome(&res, "clean.txt").status, TurnUndoPathStatus::RestoredInPlace);
    let conf = find_outcome(&res, "conflict.txt");
    assert_eq!(conf.status, TurnUndoPathStatus::LeftUntouchedChangedAfterTurn);
    assert!(conf.earlier_version_available);
    assert_eq!(rig.read_bytes("clean.txt").as_deref(), Some(b"clean-v1\r\n".as_slice()));
    assert_eq!(rig.read_bytes("conflict.txt").as_deref(), Some(b"user-v3\n".as_slice()));
    assert_eq!(rig.review.read_recovery_blob("s1", "cp-mod", "conflict.txt").await.unwrap().as_deref(), Some(b"start-v1\n".as_slice()));

    // Reapply restores `clean.txt` to exact turn-end bytes and leaves `conflict.txt` untouched.
    let rev2 = undone["revision"].as_f64().unwrap();
    let reapplied = rig.review.reapply_turn_changes("s1", "cp-mod", None, rev2).await.unwrap();
    let rres = parse_undo_result(&reapplied);
    assert_eq!(find_outcome(&rres, "clean.txt").status, TurnUndoPathStatus::RestoredInPlace);
    assert_eq!(rig.read_bytes("clean.txt").as_deref(), Some(b"shell-clean-v2\r\n".as_slice()));
    assert_eq!(rig.read_bytes("conflict.txt").as_deref(), Some(b"user-v3\n".as_slice()));
}

// ── Acceptance Test 4 ──────────────────────────────────────────────────────
// Replaced parent/root, symlink/junction substitution, Windows sharing violation, long path.

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn acceptance_4_root_replaced_symlink_substitution_sharing_violation_and_long_path() {
    // 4a. Replaced root directory -> refused without writing into substituted root.
    {
        let rig = RecoveryRig::new_git();
        rig.write_bytes("a.txt", b"orig\n");
        rig.commit_all();

        let token = rig.begin("s1", "cp-root").await;
        rig.wait_start_capture_done("s1").await;
        rig.write_bytes("a.txt", b"shell\n");
        rig.review.note_change(Some(&[rig.ws_text.clone()]));
        rig.seal("s1", &token).await;

        let listed = rig.changes("s1", "cp-root").await;
        let rev = listed["revision"].as_f64().unwrap();

        // Replace workspace root directory with a freshly created directory at the same path!
        let moved = rig.ws.with_file_name("ws-moved");
        std::fs::rename(&rig.ws, &moved).unwrap();
        std::fs::create_dir_all(&rig.ws).unwrap();
        std::fs::write(rig.ws.join("a.txt"), b"substituted-root\n").unwrap();

        let undone = rig.review.revert_turn_changes("s1", "cp-root", None, rev).await.unwrap();
        let res = parse_undo_result(&undone);
        assert_eq!(res.status, TurnUndoSummaryStatus::Unchanged, "{res:?}");
        assert_eq!(find_outcome(&res, "a.txt").status, TurnUndoPathStatus::LeftUntouchedConflict);
        assert_eq!(rig.read_bytes("a.txt").as_deref(), Some(b"substituted-root\n".as_slice()));
    }

    // 4b. Symlink/junction substitution on parent directory -> refused, outside dir untouched.
    {
        let rig = RecoveryRig::new_git();
        rig.write_bytes("sub/victim.txt", b"inside\n");
        rig.commit_all();

        let token = rig.begin("s1", "cp-sym").await;
        rig.wait_start_capture_done("s1").await;
        std::fs::remove_dir_all(rig.ws.join("sub")).unwrap();
        rig.review.note_change(Some(&[rig.ws_text.clone()]));
        rig.seal("s1", &token).await;

        let outside_dir = rig.data.join("outside-target");
        std::fs::create_dir_all(&outside_dir).unwrap();
        let link_created = {
            #[cfg(windows)]
            {
                // Junction works without admin/Developer Mode on Windows!
                let status = std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J", &rig.ws.join("sub").to_string_lossy(), &outside_dir.to_string_lossy()])
                    .output()
                    .map(|o| o.status.success())
                    .unwrap_or(false);
                status
            }
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&outside_dir, rig.ws.join("sub")).is_ok()
            }
        };
        assert!(link_created, "must create symlink/junction for substitution test");

        let listed = rig.changes("s1", "cp-sym").await;
        let rev = listed["revision"].as_f64().unwrap();
        let undone = rig.review.revert_turn_changes("s1", "cp-sym", None, rev).await.unwrap();
        let res = parse_undo_result(&undone);
        assert_eq!(res.status, TurnUndoSummaryStatus::Unchanged, "{res:?}");
        assert_eq!(find_outcome(&res, "sub/victim.txt").status, TurnUndoPathStatus::LeftUntouchedConflict);
        assert!(!outside_dir.join("victim.txt").exists(), "must never write through symlink/junction");
    }

    // 4c. Windows sharing violation -> LeftUntouchedConflict while locked, RestoredInPlace after unlock.
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;

        let rig = RecoveryRig::new_git();
        rig.write_bytes("locked.txt", b"before-lock\n");
        rig.commit_all();

        let token = rig.begin("s1", "cp-lock").await;
        rig.wait_start_capture_done("s1").await;
        rig.write_bytes("locked.txt", b"after-lock\n");
        rig.review.note_change(Some(&[rig.ws_text.clone()]));
        rig.seal("s1", &token).await;

        let listed = rig.changes("s1", "cp-lock").await;
        let rev = listed["revision"].as_f64().unwrap();

        let holder = std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(rig.ws.join("locked.txt")).unwrap();
        let undone_locked = rig.review.revert_turn_changes("s1", "cp-lock", None, rev).await.unwrap();
        let res_locked = parse_undo_result(&undone_locked);
        assert_eq!(res_locked.status, TurnUndoSummaryStatus::Unchanged);
        assert_eq!(find_outcome(&res_locked, "locked.txt").status, TurnUndoPathStatus::LeftUntouchedConflict);
        drop(holder);

        let rev2 = undone_locked["revision"].as_f64().unwrap();
        let undone_ok = rig.review.revert_turn_changes("s1", "cp-lock", None, rev2).await.unwrap();
        assert_eq!(parse_undo_result(&undone_ok).status, TurnUndoSummaryStatus::Complete);
        assert_eq!(rig.read_bytes("locked.txt").as_deref(), Some(b"before-lock\n".as_slice()));
    }

    // 4d. Long path (>260 characters) -> restore and reapply succeed cleanly.
    {
        let rig = RecoveryRig::new_git();
        rig.git(&["config", "core.longpaths", "true"]);
        let rel = format!(
            "{}/{}/{}/{}/{}/{}/{}/deep_target.txt",
            "a".repeat(38),
            "b".repeat(38),
            "c".repeat(38),
            "d".repeat(38),
            "e".repeat(38),
            "f".repeat(38),
            "g".repeat(38)
        );
        assert!(rig.ws.join(&rel).to_string_lossy().len() > 260, "test path must exceed 260 chars");
        // Write using extended path prefix on Windows so test setup itself handles >260 chars.
        let write_long = |p: &Path, data: &[u8]| {
            #[cfg(windows)]
            let target = PathBuf::from(format!(r"\\?\{}", p.to_string_lossy().replace('/', r"\")));
            #[cfg(not(windows))]
            let target = p.to_path_buf();
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(&target, data).unwrap();
        };
        let read_long = |p: &Path| -> Option<Vec<u8>> {
            #[cfg(windows)]
            let target = PathBuf::from(format!(r"\\?\{}", p.to_string_lossy().replace('/', r"\")));
            #[cfg(not(windows))]
            let target = p.to_path_buf();
            std::fs::read(&target).ok()
        };
        let remove_long = |p: &Path| {
            #[cfg(windows)]
            let target = PathBuf::from(format!(r"\\?\{}", p.to_string_lossy().replace('/', r"\")));
            #[cfg(not(windows))]
            let target = p.to_path_buf();
            std::fs::remove_file(&target).unwrap();
        };

        write_long(&rig.ws.join(&rel), b"deep-original\n");
        rig.git(&["add", "."]);
        rig.git(&["commit", "-q", "-m", "init-long"]);

        let token = rig.begin("s1", "cp-long").await;
        rig.wait_start_capture_done("s1").await;
        remove_long(&rig.ws.join(&rel));
        rig.review.note_change(Some(&[rig.ws_text.clone()]));
        rig.seal("s1", &token).await;

        let listed = rig.changes("s1", "cp-long").await;
        let rev = listed["revision"].as_f64().unwrap();
        let undone = rig.review.revert_turn_changes("s1", "cp-long", None, rev).await.unwrap();
        assert_eq!(parse_undo_result(&undone).status, TurnUndoSummaryStatus::Complete, "{undone:?}");
        assert_eq!(read_long(&rig.ws.join(&rel)).as_deref(), Some(b"deep-original\n".as_slice()));

        let rev2 = undone["revision"].as_f64().unwrap();
        let reapplied = rig.review.reapply_turn_changes("s1", "cp-long", None, rev2).await.unwrap();
        assert_eq!(parse_undo_result(&reapplied).status, TurnUndoSummaryStatus::Complete);
        assert!(read_long(&rig.ws.join(&rel)).is_none());
    }
}

/// A Git process killed inside the shadow repository leaves its `index.lock`: the next turn's
/// capture must still record the worktree, so a change of that turn can be undone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lock_file_left_in_the_shadow_repository_does_not_cost_the_next_turn_its_capture() {
    let rig = RecoveryRig::new_git();
    rig.write_bytes("kept.txt", b"before\n");
    rig.commit_all();
    let first = rig.begin("s1", "cp-first").await;
    rig.wait_start_capture_done("s1").await;
    rig.seal("s1", &first).await;

    let mut left = 0;
    for repo in std::fs::read_dir(rig.data.join("turn-worktree-snapshots-v1")).unwrap().flatten() {
        if repo.path().join("config").is_file() {
            std::fs::write(repo.path().join("index.lock"), b"").unwrap();
            left += 1;
        }
    }
    assert_eq!(left, 1, "the worktree's shadow repository");

    // Dirty before the turn begins, so the turn-start capture has a path to add.
    rig.write_bytes("kept.txt", b"dirty-at-start\n");
    let token = rig.begin("s1", "cp-locked-index").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("kept.txt", b"after\n");
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &token).await;

    let listed = rig.changes("s1", "cp-locked-index").await;
    let rev = listed["revision"].as_f64().unwrap();
    let undone = rig.review.revert_turn_changes("s1", "cp-locked-index", None, rev).await.unwrap();
    assert_eq!(parse_undo_result(&undone).status, TurnUndoSummaryStatus::Complete, "{undone:?}");
    assert_eq!(rig.read_bytes("kept.txt").as_deref(), Some(b"dirty-at-start\n".as_slice()));
}

/// A turn over an unchanged worktree leaves the shadow index unwritten; a turn that changes a
/// file still captures the change and can undo it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_capture_of_an_unchanged_worktree_writes_no_copy_of_the_shadow_index() {
    let rig = RecoveryRig::new_git();
    rig.write_bytes("kept.txt", b"before\n");
    rig.commit_all();
    let first = rig.begin("s1", "cp-first").await;
    rig.wait_start_capture_done("s1").await;
    rig.seal("s1", &first).await;

    let repos: Vec<PathBuf> =
        std::fs::read_dir(rig.data.join("turn-worktree-snapshots-v1")).unwrap().flatten().map(|e| e.path()).filter(|p| p.join("config").is_file()).collect();
    assert_eq!(repos.len(), 1, "the worktree's shadow repository");
    let index = repos[0].join("index");
    let written = |p: &Path| (std::fs::read(p).unwrap(), std::fs::metadata(p).unwrap().modified().unwrap());
    let before = written(&index);

    let idle = rig.begin("s1", "cp-idle").await;
    rig.wait_start_capture_done("s1").await;
    rig.seal("s1", &idle).await;
    assert!(written(&index) == before, "an unchanged worktree must leave the shadow index unwritten");

    let token = rig.begin("s1", "cp-edit").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("kept.txt", b"after\n");
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &token).await;
    let leftovers: Vec<String> =
        std::fs::read_dir(&repos[0]).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("index.")).collect();
    assert!(leftovers.is_empty(), "no scratch index outlives its capture: {leftovers:?}");

    let listed = rig.changes("s1", "cp-edit").await;
    let entry = listed["files"].as_array().unwrap().iter().find(|f| f["path"] == "kept.txt").expect("the edit is captured");
    assert_eq!(entry["status"], "M", "{entry:?}");
    let rev = listed["revision"].as_f64().unwrap();
    let undone = rig.review.revert_turn_changes("s1", "cp-edit", None, rev).await.unwrap();
    assert_eq!(parse_undo_result(&undone).status, TurnUndoSummaryStatus::Complete, "{undone:?}");
    assert_eq!(rig.read_bytes("kept.txt").as_deref(), Some(b"before\n".as_slice()));
}

/// A tool rewrote an ignored file that then cannot be read at the seal: the capture lacks it, and
/// the review must not show the file as deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ignored_file_a_tool_wrote_that_cannot_be_read_is_never_listed_as_deleted() {
    use mixdog_core_api::turn_review::CallChange;
    use mixdog_core_api::turn_review::ReviewContent;

    let rig = RecoveryRig::new_git();
    rig.write_bytes(".gitignore", b"out/\n");
    rig.write_bytes("kept.txt", b"kept\n");
    rig.commit_all();
    rig.write_bytes("out/gen.env", b"initial\n");

    let token = rig.begin("s1", "cp-ignored-unreadable").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("out/gen.env", b"updated\n");
    let change = CallChange {
        path: plain(&rig.ws.join("out/gen.env")),
        new_path: None,
        before: ReviewContent::bytes(b"initial\n".to_vec()),
        after: ReviewContent::bytes(b"updated\n".to_vec()),
    };
    rig.review.record_tool_changes("s1", &rig.ws_text, vec![change]).await;

    #[cfg(windows)]
    let _lock_guard = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(rig.ws.join("out/gen.env")).unwrap()
    };
    #[cfg(unix)]
    let _perm_guard = {
        use std::os::unix::fs::PermissionsExt;
        let p = rig.ws.join("out/gen.env");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).unwrap();
        struct Restore(PathBuf);
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o644));
            }
        }
        Restore(p)
    };

    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &token).await;

    let listed = rig.changes("s1", "cp-ignored-unreadable").await;
    let entry = listed["files"].as_array().unwrap().iter().find(|f| f["path"] == "out/gen.env");
    let entry = entry.unwrap_or_else(|| panic!("the tool's file is listed: {listed:?}"));
    assert_eq!(entry["status"], "M", "an unreadable file is not a deleted one: {entry:?}");
    assert_eq!(entry["revertable"], false, "{entry:?}");
    assert!(entry["reason"].as_str().is_some_and(|reason| reason.contains("unable to index file")), "the capture's own failure is the reason: {entry:?}");
}

// ── Acceptance Test 5 ──────────────────────────────────────────────────────
// edit -> shell -> edit on one path; a child outliving the turn;
// whole-subtree deletion; multi-turn undo; a crash at each publication boundary; quota exhaustion
// and eviction. The fixture's refs, stash, index bytes and unrelated files are identical before and after.

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn acceptance_5_edit_shell_edit_and_outliving_child() {
    // 5a. edit -> shell -> edit on one path restores as a whole from start state, then reapplies.
    {
        let rig = RecoveryRig::new_git();
        rig.write_bytes("mixed.txt", b"v0-start\n");
        rig.write_bytes("unrelated.txt", b"unrelated\n");
        rig.commit_all();
        let inv_before = capture_git_invariants(&rig.ws, &["unrelated.txt"]);

        let token = rig.begin("s1", "cp-ese").await;
        rig.wait_start_capture_done("s1").await;

        // 1. Edit tool: v0-start -> v1-tool
        rig.write_bytes("mixed.txt", b"v1-tool\n");
        rig.review
            .record_call(
                "c1",
                "s1",
                &rig.ws_text,
                vec![CallChange {
                    path: plain(&rig.ws.join("mixed.txt")),
                    new_path: None,
                    before: ReviewContent::bytes(b"v0-start\n".to_vec()),
                    after: ReviewContent::bytes(b"v1-tool\n".to_vec()),
                }],
            )
            .await;

        // 2. Shell command overwrites mixed.txt in between: v1-tool -> shell-mid
        rig.write_bytes("mixed.txt", b"shell-mid\n");
        rig.review.note_change(Some(&[rig.ws_text.clone()]));

        // 3. Edit tool again: shell-mid -> v2-final
        rig.write_bytes("mixed.txt", b"v2-final\n");
        rig.review
            .record_call(
                "c2",
                "s1",
                &rig.ws_text,
                vec![CallChange {
                    path: plain(&rig.ws.join("mixed.txt")),
                    new_path: None,
                    before: ReviewContent::bytes(b"shell-mid\n".to_vec()),
                    after: ReviewContent::bytes(b"v2-final\n".to_vec()),
                }],
            )
            .await;

        rig.seal("s1", &token).await;

        let listed = rig.changes("s1", "cp-ese").await;
        let rev = listed["revision"].as_f64().unwrap();
        let undone = rig.review.revert_turn_changes("s1", "cp-ese", None, rev).await.unwrap();
        assert_eq!(parse_undo_result(&undone).status, TurnUndoSummaryStatus::Complete, "{undone:?}");
        assert_eq!(rig.read_bytes("mixed.txt").as_deref(), Some(b"v0-start\n".as_slice()));

        let rev2 = undone["revision"].as_f64().unwrap();
        let reapplied = rig.review.reapply_turn_changes("s1", "cp-ese", None, rev2).await.unwrap();
        assert_eq!(parse_undo_result(&reapplied).status, TurnUndoSummaryStatus::Complete);
        assert_eq!(rig.read_bytes("mixed.txt").as_deref(), Some(b"v2-final\n".as_slice()));
        assert_eq!(inv_before, capture_git_invariants(&rig.ws, &["unrelated.txt"]));
    }

    // 5c. Child outliving the turn: seal is a boundary; later background writes are outside the checkpoint.
    {
        let rig = RecoveryRig::new_git();
        rig.write_bytes("in_turn.txt", b"orig\n");
        rig.commit_all();

        let token = rig.begin("s1", "cp-bg").await;
        rig.wait_start_capture_done("s1").await;
        rig.write_bytes("in_turn.txt", b"turn-change\n");
        rig.review.note_change(Some(&[rig.ws_text.clone()]));

        // Spawn a background child that waits for a trigger file, then writes `late_bg.txt` AFTER seal.
        let python = find_python();
        let trigger = rig.data.join("go.flag");
        let late_path = rig.ws.join("late_bg.txt");
        let mut child = std::process::Command::new(&python)
            .args([
                "-c",
                "import pathlib, sys, time\nt=pathlib.Path(sys.argv[1])\nwhile not t.exists(): time.sleep(0.02)\npathlib.Path(sys.argv[2]).write_bytes(b'late-bg\\n')\n",
                &trigger.to_string_lossy(),
                &late_path.to_string_lossy(),
            ])
            .spawn()
            .unwrap();

        // Seal finishes immediately without waiting for the outliving child!
        rig.seal("s1", &token).await;

        // Now let the outliving child finish its late write after seal.
        std::fs::write(&trigger, b"go").unwrap();
        let status = child.wait().unwrap();
        assert!(status.success());
        assert_eq!(rig.read_bytes("late_bg.txt").as_deref(), Some(b"late-bg\n".as_slice()));

        let listed = rig.changes("s1", "cp-bg").await;
        let scopes: Vec<NotCoveredScope> = serde_json::from_value(listed["notCoveredScopes"].clone()).unwrap();
        assert!(scopes.contains(&NotCoveredScope::BackgroundChangesAfterSeal));

        let rev = listed["revision"].as_f64().unwrap();
        let undone = rig.review.revert_turn_changes("s1", "cp-bg", None, rev).await.unwrap();
        assert_eq!(parse_undo_result(&undone).status, TurnUndoSummaryStatus::Complete);
        assert_eq!(rig.read_bytes("in_turn.txt").as_deref(), Some(b"orig\n".as_slice()));
        assert_eq!(rig.read_bytes("late_bg.txt").as_deref(), Some(b"late-bg\n".as_slice()), "late background write must stay untouched");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn acceptance_5_whole_subtree_deletion_and_multi_turn_undo() {
    // 5d. Whole-subtree deletion + undo + reapply.
    {
        let rig = RecoveryRig::new_git();
        rig.write_bytes("tree/top.txt", b"top\n");
        rig.write_bytes("tree/a/b/c.txt", b"deep\r\n");
        rig.write_bytes("tree/a/d.bin", &[0, 1, 2, 3, 255]);
        rig.write_bytes("keep.txt", b"keep\n");
        rig.commit_all();
        let inv_before = capture_git_invariants(&rig.ws, &["keep.txt"]);

        let token = rig.begin("s1", "cp-subtree").await;
        rig.wait_start_capture_done("s1").await;
        std::fs::remove_dir_all(rig.ws.join("tree")).unwrap();
        rig.review.note_change(Some(&[rig.ws_text.clone()]));
        rig.seal("s1", &token).await;

        let listed = rig.changes("s1", "cp-subtree").await;
        let rev = listed["revision"].as_f64().unwrap();
        let undone = rig.review.revert_turn_changes("s1", "cp-subtree", None, rev).await.unwrap();
        assert_eq!(parse_undo_result(&undone).status, TurnUndoSummaryStatus::Complete);
        assert_eq!(rig.read_bytes("tree/top.txt").as_deref(), Some(b"top\n".as_slice()));
        assert_eq!(rig.read_bytes("tree/a/b/c.txt").as_deref(), Some(b"deep\r\n".as_slice()));
        assert_eq!(rig.read_bytes("tree/a/d.bin").as_deref(), Some(&[0u8, 1, 2, 3, 255][..]));

        let rev2 = undone["revision"].as_f64().unwrap();
        let reapplied = rig.review.reapply_turn_changes("s1", "cp-subtree", None, rev2).await.unwrap();
        assert_eq!(parse_undo_result(&reapplied).status, TurnUndoSummaryStatus::Complete);
        assert!(!rig.ws.join("tree/top.txt").exists());
        assert!(!rig.ws.join("tree/a/b/c.txt").exists());
        assert!(!rig.ws.join("tree/a/d.bin").exists());
        assert_eq!(inv_before, capture_git_invariants(&rig.ws, &["keep.txt"]));
    }

    // 5e. Multi-turn undo (`undo_to_point`) across tool + shell turns.
    {
        let rig = RecoveryRig::new_git();
        rig.write_bytes("tool.txt", b"t0\n");
        rig.write_bytes("shell.txt", b"s0\n");
        rig.write_bytes("unrelated.txt", b"stay\n");
        rig.commit_all();
        let inv_before = capture_git_invariants(&rig.ws, &["unrelated.txt"]);

        // Turn 1: tool edits tool.txt, shell modifies shell.txt.
        let t1 = rig.begin("s1", "cp-mt1").await;
        rig.wait_start_capture_done("s1").await;
        rig.write_bytes("tool.txt", b"t1\n");
        rig.review
            .record_call(
                "mt-c1",
                "s1",
                &rig.ws_text,
                vec![CallChange {
                    path: plain(&rig.ws.join("tool.txt")),
                    new_path: None,
                    before: ReviewContent::bytes(b"t0\n".to_vec()),
                    after: ReviewContent::bytes(b"t1\n".to_vec()),
                }],
            )
            .await;
        rig.write_bytes("shell.txt", b"s1\n");
        rig.review.note_change(Some(&[rig.ws_text.clone()]));
        rig.seal("s1", &t1).await;

        // Turn 2: shell deletes shell.txt and creates created.txt.
        let t2 = rig.begin("s1", "cp-mt2").await;
        rig.wait_start_capture_done("s1").await;
        std::fs::remove_file(rig.ws.join("shell.txt")).unwrap();
        rig.write_bytes("created.txt", b"new-by-shell\n");
        rig.review.note_change(Some(&[rig.ws_text.clone()]));
        rig.seal("s1", &t2).await;

        let cps = vec![
            UndoToPointCheckpoint { checkpoint_id: "cp-mt2".into(), owner_session_id: Some("s1".into()) },
            UndoToPointCheckpoint { checkpoint_id: "cp-mt1".into(), owner_session_id: Some("s1".into()) },
        ];
        let preview = rig
            .review
            .preview_undo_to_point(UndoToPointPreviewRequest { session_id: "s1".into(), worktree_root: Some(rig.ws_text.clone()), checkpoints: cps.clone() })
            .await
            .unwrap();
        assert!(preview.refusals.is_empty(), "multi-turn preview must have no refusals: {:?}", preview.refusals);

        let prepared = rig
            .review
            .prepare_undo_to_point(UndoToPointPrepareRequest {
                operation_id: "op-mt-1".into(),
                session_id: "s1".into(),
                worktree_root: Some(rig.ws_text.clone()),
                checkpoints: cps,
                force_all_modified: false,
                force_paths: Vec::new(),
            })
            .await
            .unwrap();
        assert_eq!(prepared.operation_id, "op-mt-1");

        let installed = rig.review.install_undo_to_point("s1", "op-mt-1").await.unwrap();
        assert_eq!(installed.reconciled_checkpoints.len(), 2);
        let _reclaimed = rig.review.reclaim_undo_to_point("s1", "op-mt-1", UndoReclaimTarget::Committed).await.unwrap();

        assert_eq!(rig.read_bytes("tool.txt").as_deref(), Some(b"t0\n".as_slice()));
        assert_eq!(rig.read_bytes("shell.txt").as_deref(), Some(b"s0\n".as_slice()));
        assert!(!rig.ws.join("created.txt").exists());
        assert_eq!(inv_before, capture_git_invariants(&rig.ws, &["unrelated.txt"]));

        // Reapply after multi-turn undo AND reclaim (operation dir gone) must still restore
        // turn 1 and turn 2 byte-for-byte, including shell-created `created.txt`!
        let mt1_listed = rig.changes("s1", "cp-mt1").await;
        let mt1_rev = mt1_listed["revision"].as_f64().unwrap();
        let mt1_reapplied = rig.review.reapply_turn_changes("s1", "cp-mt1", None, mt1_rev).await.unwrap();
        assert_eq!(parse_undo_result(&mt1_reapplied).status, TurnUndoSummaryStatus::Complete, "{mt1_reapplied:?}");
        assert_eq!(rig.read_bytes("tool.txt").as_deref(), Some(b"t1\n".as_slice()));
        assert_eq!(rig.read_bytes("shell.txt").as_deref(), Some(b"s1\n".as_slice()));

        let mt2_listed = rig.changes("s1", "cp-mt2").await;
        let mt2_rev = mt2_listed["revision"].as_f64().unwrap();
        let mt2_reapplied = rig.review.reapply_turn_changes("s1", "cp-mt2", None, mt2_rev).await.unwrap();
        assert_eq!(parse_undo_result(&mt2_reapplied).status, TurnUndoSummaryStatus::Complete, "{mt2_reapplied:?}");
        assert!(!rig.ws.join("shell.txt").exists());
        assert_eq!(rig.read_bytes("created.txt").as_deref(), Some(b"new-by-shell\n".as_slice()));
        assert_eq!(inv_before, capture_git_invariants(&rig.ws, &["unrelated.txt"]));
    }
}

/// A crash at each publication boundary of an undo, then a restart, a retry and a second undo. Each boundary has a rig of its own,
/// so each is a test of its own.
mod acceptance_5_crash_at_each_publication_boundary_and_second_undo_idempotent {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn after_blob_write() {
        crash_then_retry(RecoveryCrashPoint::AfterBlobWrite).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn after_intent_write() {
        crash_then_retry(RecoveryCrashPoint::AfterIntentWrite).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn between_displace_and_place() {
        crash_then_retry(RecoveryCrashPoint::BetweenDisplaceAndPlace).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn after_fs_effect_before_completion() {
        crash_then_retry(RecoveryCrashPoint::AfterFsEffectBeforeCompletion).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn after_completion_before_record_update() {
        crash_then_retry(RecoveryCrashPoint::AfterCompletionBeforeRecordUpdate).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn after_record_update_before_intent_cleanup() {
        crash_then_retry(RecoveryCrashPoint::AfterRecordUpdateBeforeIntentCleanup).await;
    }
}

/// The turn `cp-crash` of `s1`, sealed: a command changed `a.txt` and deleted `b.txt`.
fn crash_template() -> PathBuf {
    let repo = super::tests::seeded_git_repo_template("recovery-crash-ab", true, &[("a.txt", b"a-orig\n"), ("b.txt", b"b-orig\n")]);
    super::tests::reviewed_template("recovery-crash-sealed", &repo, async |ws, data| {
        let review = review_at(&data);
        let ws_text = plain(&ws);
        let token = review.begin_turn(&ws_text, "s1", TurnOpen { checkpoint_id: "cp-crash".into() }).await.expect("begin_turn token");
        super::testing::start_capture_done(&review, "s1").await;
        std::fs::write(ws.join("a.txt"), b"a-shell\n").unwrap();
        std::fs::remove_file(ws.join("b.txt")).unwrap();
        review.note_change(Some(&[ws_text]));
        assert!(review.complete_turn("s1", Some(&token)).await, "complete_turn must seal");
        review.inner.baselines.settle().await;
    })
}

async fn crash_then_retry(point: RecoveryCrashPoint) {
    let mut rig = RecoveryRig::reviewed(&crash_template());
    let cp = "cp-crash";

    rig.review.set_recovery_test_hooks(Some(Arc::new(RecoveryTestHooks { crash_at: std::sync::Mutex::new(Some(point)), ..Default::default() })));

    let listed = rig.changes("s1", cp).await;
    let rev = listed["revision"].as_f64().unwrap();
    let err = rig.review.revert_turn_changes("s1", cp, None, rev).await.unwrap_err();
    assert!(err.message.contains("simulated crash"), "{point:?}: {err}");

    // Restart process and reconcile from durable intent journal!
    rig.restart().await;
    let after_restart = rig.changes("s1", cp).await;
    let rev_after = after_restart["revision"].as_f64().unwrap();

    // Zero leftover `.mixdog-rec-*.tmp` stage/displacement files in user's folder after reconcile!
    let leftover_temps: Vec<String> =
        std::fs::read_dir(&rig.ws).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with(".mixdog-rec-")).collect();
    assert!(leftover_temps.is_empty(), "{point:?}: leftover temp files after reconciliation: {leftover_temps:?}");

    // Retry undo: completes any remaining path and NEVER redoes completed rows.
    let retry = rig.review.revert_turn_changes("s1", cp, None, rev_after).await.unwrap();
    let retry_res = parse_undo_result(&retry);
    assert_ne!(retry_res.status, TurnUndoSummaryStatus::Partial, "{point:?}: {retry_res:?}");
    assert_eq!(rig.read_bytes("a.txt").as_deref(), Some(b"a-orig\n".as_slice()), "{point:?}");
    assert_eq!(rig.read_bytes("b.txt").as_deref(), Some(b"b-orig\n".as_slice()), "{point:?}");

    // Second undo after completion does not redo completed rows!
    let rev_done = retry["revision"].as_f64().unwrap();
    let second = rig.review.revert_turn_changes("s1", cp, None, rev_done).await.unwrap();
    let second_res = parse_undo_result(&second);
    assert_eq!(second_res.status, TurnUndoSummaryStatus::Unchanged, "{point:?}: {second_res:?}");
    assert!(second_res.outcomes.iter().all(|o| o.status == TurnUndoPathStatus::AlreadyInTargetState));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn acceptance_5_quota_exhaustion_user_repo_fallback_eviction_and_gc() {
    let rig = RecoveryRig::new_git();
    let tracked_bytes = vec![b'T'; 250];
    let dirty_bytes = vec![b'D'; 250];
    rig.write_bytes("tracked_big.txt", &tracked_bytes);
    rig.write_bytes("unrelated.txt", b"keep\n");
    rig.commit_all();
    rig.write_bytes("untracked_big.txt", &dirty_bytes);
    let inv_before = capture_git_invariants(&rig.ws, &["unrelated.txt"]);

    // Tight turn budget (100 bytes): neither 250-byte file fits in recovery blob budget!
    // Clean tracked file still restores via UserRepoGitFallback; untracked file reports BudgetExceeded.
    rig.review.set_recovery_test_hooks(Some(Arc::new(RecoveryTestHooks {
        budget_override: Some(RecoveryBudgetOverride {
            max_file_bytes: Some(1024),
            max_turn_bytes: Some(100),
            max_turn_paths: Some(16),
            max_session_bytes: Some(200),
        }),
        ..Default::default()
    })));

    let token = rig.begin("s1", "cp-quota").await;
    rig.wait_start_capture_done("s1").await;
    std::fs::remove_file(rig.ws.join("tracked_big.txt")).unwrap();
    rig.write_bytes("untracked_big.txt", b"overwritten\n");
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &token).await;

    let listed = rig.changes("s1", "cp-quota").await;
    let rev = listed["revision"].as_f64().unwrap();
    let undone = rig.review.revert_turn_changes("s1", "cp-quota", None, rev).await.unwrap();
    let res = parse_undo_result(&undone);
    assert_eq!(res.status, TurnUndoSummaryStatus::Partial, "{res:?}");

    let t_out = find_outcome(&res, "tracked_big.txt");
    assert_eq!(t_out.status, TurnUndoPathStatus::RestoredInPlace);
    assert_eq!(t_out.exactness, Some(RecoveryExactness::UserRepoGitFallback));
    assert_eq!(rig.read_bytes("tracked_big.txt").as_deref(), Some(tracked_bytes.as_slice()));

    let u_out = find_outcome(&res, "untracked_big.txt");
    assert_eq!(u_out.status, TurnUndoPathStatus::NotCaptured);
    assert_eq!(u_out.excluded_reason, Some(RecoveryExcludedReason::BudgetExceeded));
    assert_eq!(rig.read_bytes("untracked_big.txt").as_deref(), Some(b"overwritten\n".as_slice()));

    // Now test GC across two sessions sharing one content-addressed blob + clear + forget!
    rig.review.set_recovery_test_hooks(None);
    let shared_payload = b"shared-content-addressed-blob-payload\n";
    rig.write_bytes("shared_gc.txt", shared_payload);
    let t_s1 = rig.begin("s-gc1", "cp-gc1").await;
    rig.wait_start_capture_done("s-gc1").await;
    std::fs::remove_file(rig.ws.join("shared_gc.txt")).unwrap();
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s-gc1", &t_s1).await;

    // Put the exact same bytes back and capture in session `s-gc2`.
    rig.write_bytes("shared_gc.txt", shared_payload);
    let t_s2 = rig.begin("s-gc2", "cp-gc2").await;
    rig.wait_start_capture_done("s-gc2").await;
    std::fs::remove_file(rig.ws.join("shared_gc.txt")).unwrap();
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s-gc2", &t_s2).await;

    let blobs_dir = recovery_blobs_dir(rig.review.store().root());
    let sha = super::recovery_fs::sha256_hex(shared_payload);
    assert!(blobs_dir.join(&sha).exists(), "shared recovery blob must exist on disk");

    // Clearing s-gc1 MUST NOT delete the blob still referenced by s-gc2!
    rig.review.clear_change_history("s-gc1").await.unwrap();
    assert!(blobs_dir.join(&sha).exists(), "GC must never unlink a blob another session still claims");

    // Forgetting s-gc2 after clearing its records unlinks the now-unreferenced blob!
    rig.review.clear_change_history("s-gc2").await.unwrap();
    rig.review.forget_session("s-gc2");
    forgotten(&rig.review).await;
    assert!(!blobs_dir.join(&sha).exists(), "unreferenced recovery blob must be reclaimed on clear/forget");

    assert_eq!(inv_before, capture_git_invariants(&rig.ws, &["unrelated.txt"]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn regression_crash_write_during_restart_never_credits_recreated_or_clobbers_user_file() {
    // Case A: crash at AfterIntentWrite before recreating deleted `b.txt`; user recreates `b.txt`
    // with IDENTICAL bytes during restart -> reconciliation must NOT mark `b.txt` reverted!
    {
        let mut rig = RecoveryRig::new_git();
        rig.write_bytes("b.txt", b"identical-orig\n");
        rig.commit_all();

        let token = rig.begin("s1", "cp-rec-create").await;
        rig.wait_start_capture_done("s1").await;
        std::fs::remove_file(rig.ws.join("b.txt")).unwrap();
        rig.review.note_change(Some(&[rig.ws_text.clone()]));
        rig.seal("s1", &token).await;

        rig.review.set_recovery_test_hooks(Some(Arc::new(RecoveryTestHooks {
            crash_at: std::sync::Mutex::new(Some(RecoveryCrashPoint::AfterIntentWrite)),
            ..Default::default()
        })));
        let rev = rig.changes("s1", "cp-rec-create").await["revision"].as_f64().unwrap();
        assert!(rig.review.revert_turn_changes("s1", "cp-rec-create", None, rev).await.is_err());

        // User recreates `b.txt` with identical bytes while process is down.
        rig.write_bytes("b.txt", b"identical-orig\n");
        rig.restart().await;

        let after = rig.changes("s1", "cp-rec-create").await;
        assert_eq!(after["canReapply"], json!(false), "incomplete create must NOT be credited as undone: {after:?}");
        let rev2 = after["revision"].as_f64().unwrap();
        let retry = rig.review.revert_turn_changes("s1", "cp-rec-create", None, rev2).await.unwrap();
        let res = parse_undo_result(&retry);
        assert_eq!(res.status, TurnUndoSummaryStatus::Unchanged);
        assert_eq!(find_outcome(&res, "b.txt").status, TurnUndoPathStatus::LeftUntouchedChangedAfterTurn);
        assert_eq!(rig.read_bytes("b.txt").as_deref(), Some(b"identical-orig\n".as_slice()));
    }

    // Case B: crash at BetweenDisplaceAndPlace on `a.txt`; user writes new file during restart ->
    // reconciliation preserves user's file and removes leftover displacement temp file.
    {
        let mut rig = RecoveryRig::new_git();
        rig.write_bytes("a.txt", b"a-orig\n");
        rig.commit_all();

        let token = rig.begin("s1", "cp-rec-disp").await;
        rig.wait_start_capture_done("s1").await;
        rig.write_bytes("a.txt", b"a-shell\n");
        rig.review.note_change(Some(&[rig.ws_text.clone()]));
        rig.seal("s1", &token).await;

        rig.review.set_recovery_test_hooks(Some(Arc::new(RecoveryTestHooks {
            crash_at: std::sync::Mutex::new(Some(RecoveryCrashPoint::BetweenDisplaceAndPlace)),
            ..Default::default()
        })));
        let rev = rig.changes("s1", "cp-rec-disp").await["revision"].as_f64().unwrap();
        assert!(rig.review.revert_turn_changes("s1", "cp-rec-disp", None, rev).await.is_err());

        // User writes new bytes at `a.txt` during restart.
        rig.write_bytes("a.txt", b"user-wrote-during-restart\n");
        rig.restart().await;

        let _ = rig.changes("s1", "cp-rec-disp").await;
        assert_eq!(rig.read_bytes("a.txt").as_deref(), Some(b"user-wrote-during-restart\n".as_slice()));
        let temps: Vec<String> = std::fs::read_dir(&rig.ws)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".mixdog-rec-"))
            .collect();
        assert!(temps.is_empty(), "verified temp siblings must be cleaned after restart: {temps:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn regression_gc_fail_closed_and_in_flight_pin_and_tmp_preserved() {
    let rig = RecoveryRig::new_git();
    let blobs_dir = recovery_blobs_dir(rig.review.store().root());
    std::fs::create_dir_all(&blobs_dir).unwrap();

    // 1. In-flight pinned blob AND concurrent `<sha>.tmp-*` file must NEVER be unlinked by GC.
    let pinned_bytes = b"in-flight-pinned-blob\n";
    let pinned_sha = super::recovery_fs::sha256_hex(pinned_bytes);
    let pin = super::recovery::RecoveryBlobPin::acquire(&rig.review.inner, pinned_sha.clone());
    std::fs::write(blobs_dir.join(&pinned_sha), pinned_bytes).unwrap();
    let tmp_name = format!("{pinned_sha}.tmp-99999");
    std::fs::write(blobs_dir.join(&tmp_name), pinned_bytes).unwrap();

    let orphan_bytes = b"true-orphan-blob\n";
    let orphan_sha = super::recovery_fs::sha256_hex(orphan_bytes);
    std::fs::write(blobs_dir.join(&orphan_sha), orphan_bytes).unwrap();

    rig.review.inner.gc_unreferenced_recovery_blobs().await;
    assert!(blobs_dir.join(&pinned_sha).exists(), "GC must preserve in-flight pinned blob");
    assert!(blobs_dir.join(&tmp_name).exists(), "GC must preserve concurrent write temp file for pinned blob");
    assert!(!blobs_dir.join(&orphan_sha).exists(), "GC must reclaim unreferenced orphan blob");

    // 2. Fail-closed: if any session manifest has a half-written/corrupt line or `.tmp` file,
    //    GC must keep ALL blobs (even unpinned ones).
    drop(pin);
    let changes_dir = rig.review.store().root().join("changes");
    std::fs::create_dir_all(&changes_dir).unwrap();
    std::fs::write(changes_dir.join("corrupt-session.jsonl"), b"{\"v\":1}\n{\"half-written").unwrap();

    rig.review.inner.gc_unreferenced_recovery_blobs().await;
    assert!(blobs_dir.join(&pinned_sha).exists(), "GC must fail closed and keep all blobs when any manifest is half-written");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn regression_untouched_large_files_skipped_and_tool_edit_over_the_file_limit_keeps_tool_undo() {
    let rig = RecoveryRig::new_git();
    rig.write_bytes("small.txt", b"v1\n");
    let big_before = vec![b'A'; 4096];
    let mut big_after = big_before.clone();
    big_after[0] = b'B';
    rig.write_bytes("big_tracked.txt", &big_before);
    rig.commit_all();

    // Pre-existing untouched large untracked file (> RECOVERY_MAX_FILE_BYTES) on disk before turn starts.
    rig.write_bytes("untouched_big.bin", &vec![b'Z'; (super::recovery::RECOVERY_MAX_FILE_BYTES as usize) + 1024]);

    // Turn 1: changes nothing -> untouched_big.bin must NOT be listed!
    let t1 = rig.begin("s1", "cp-noop-big").await;
    rig.wait_start_capture_done("s1").await;
    rig.seal("s1", &t1).await;
    let listed1 = rig.changes("s1", "cp-noop-big").await;
    let files1 = listed1["files"].as_array().cloned().unwrap_or_default();
    assert!(files1.iter().all(|f| f["path"] != "untouched_big.bin"), "untouched pre-existing large file must not appear on an empty turn: {listed1:?}");

    // Turn 2: edit-tool edits a file over the recovery file limit AND shell edits small.txt.
    // big_tracked.txt must keep tool's own undo (NOT marked handledByRecovery / OverSizeLimit),
    // and untouched_big.bin must NOT cause Partial/Unchanged!
    rig.review.set_recovery_test_hooks(Some(Arc::new(RecoveryTestHooks {
        budget_override: Some(RecoveryBudgetOverride { max_file_bytes: Some(1024), max_turn_bytes: None, max_turn_paths: None, max_session_bytes: None }),
        ..Default::default()
    })));
    let t2 = rig.begin("s1", "cp-big-tool").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("big_tracked.txt", &big_after);
    rig.review
        .record_call(
            "c-big",
            "s1",
            &rig.ws_text,
            vec![CallChange {
                path: plain(&rig.ws.join("big_tracked.txt")),
                new_path: None,
                before: ReviewContent::bytes(big_before.clone()),
                after: ReviewContent::bytes(big_after.clone()),
            }],
        )
        .await;
    rig.write_bytes("small.txt", b"v2\n");
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &t2).await;

    let listed2 = rig.changes("s1", "cp-big-tool").await;
    let files2 = listed2["files"].as_array().unwrap();
    assert!(files2.iter().all(|f| f["path"] != "untouched_big.bin"), "untouched large file must not appear: {files2:?}");
    let rev = listed2["revision"].as_f64().unwrap();
    let undone = rig.review.revert_turn_changes("s1", "cp-big-tool", None, rev).await.unwrap();
    let res = parse_undo_result(&undone);
    assert_eq!(res.status, TurnUndoSummaryStatus::Complete, "both big tool edit and small shell edit must undo cleanly: {res:?}");
    assert_eq!(rig.read_bytes("big_tracked.txt").as_deref(), Some(big_before.as_slice()));
    assert_eq!(rig.read_bytes("small.txt").as_deref(), Some(b"v1\n".as_slice()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn regression_nested_gitignore_removal_and_autocrlf_eol_and_tool_edit_exactness() {
    // 1. Nested `sub/.gitignore` rule removal must NOT turn a previously ignored file into a
    //    creation that Undo deletes!
    {
        let rig = RecoveryRig::new_git();
        rig.write_bytes("sub/.gitignore", b"*.log\n");
        rig.write_bytes("sub/keep.txt", b"keep\n");
        rig.commit_all();
        rig.write_bytes("sub/secret.log", b"pre-existing ignored user log\n");

        let token = rig.begin("s1", "cp-nested-gi").await;
        rig.wait_start_capture_done("s1").await;
        // Shell removes the rule from nested `sub/.gitignore`.
        rig.write_bytes("sub/.gitignore", b"");
        rig.review.note_change(Some(&[rig.ws_text.clone()]));
        rig.seal("s1", &token).await;

        let listed = rig.changes("s1", "cp-nested-gi").await;
        let rev = listed["revision"].as_f64().unwrap();
        let undone = rig.review.revert_turn_changes("s1", "cp-nested-gi", None, rev).await.unwrap();
        let res = parse_undo_result(&undone);
        assert_eq!(res.status, TurnUndoSummaryStatus::Partial, "{res:?}");
        assert_eq!(find_outcome(&res, "sub/.gitignore").status, TurnUndoPathStatus::RestoredInPlace);
        let log_out = find_outcome(&res, "sub/secret.log");
        assert_eq!(log_out.status, TurnUndoPathStatus::NotCaptured);
        assert_eq!(log_out.excluded_reason, Some(RecoveryExcludedReason::IgnoredRuleChanged));
        assert_eq!(
            rig.read_bytes("sub/secret.log").as_deref(),
            Some(b"pre-existing ignored user log\n".as_slice()),
            "previously ignored file under nested sub/.gitignore must NEVER be deleted by undo"
        );
    }

    // 2. Under `core.autocrlf=true`: tool-only edit on an LF file stays pure tool undo (restores LF)
    //    AND an LF-only -> CRLF-only shell change is detected and restored to LF, AND a file whose line endings
    //    the user changed to CRLF before the turn gets its CRLF back!
    {
        let rig = RecoveryRig::new_git();
        rig.set_autocrlf_true();
        rig.write_bytes("tool_lf.txt", b"one\ntwo\n");
        rig.write_bytes("eol_only.txt", b"alpha\nbeta\n");
        rig.write_bytes("eol_before.txt", b"gamma\ndelta\n");
        rig.commit_all();
        rig.write_bytes("eol_before.txt", b"gamma\r\ndelta\r\n");

        let token = rig.begin("s1", "cp-autocrlf").await;
        rig.wait_start_capture_done("s1").await;
        // Tool-only edit on tool_lf.txt (LF -> LF).
        rig.write_bytes("tool_lf.txt", b"one\ntwo\nthree\n");
        rig.review
            .record_call(
                "c-ac",
                "s1",
                &rig.ws_text,
                vec![CallChange {
                    path: plain(&rig.ws.join("tool_lf.txt")),
                    new_path: None,
                    before: ReviewContent::bytes(b"one\ntwo\n".to_vec()),
                    after: ReviewContent::bytes(b"one\ntwo\nthree\n".to_vec()),
                }],
            )
            .await;
        // Shell changes ONLY line endings on eol_only.txt (LF -> CRLF).
        rig.write_bytes("eol_only.txt", b"alpha\r\nbeta\r\n");
        rig.write_bytes("eol_before.txt", b"gamma\ndelta\n");
        rig.review.note_change(Some(&[rig.ws_text.clone()]));
        rig.seal("s1", &token).await;

        let listed = rig.changes("s1", "cp-autocrlf").await;
        let rev = listed["revision"].as_f64().unwrap();
        let undone = rig.review.revert_turn_changes("s1", "cp-autocrlf", None, rev).await.unwrap();
        let res = parse_undo_result(&undone);
        assert_eq!(res.status, TurnUndoSummaryStatus::Complete, "{res:?}");
        assert_eq!(rig.read_bytes("tool_lf.txt").as_deref(), Some(b"one\ntwo\n".as_slice()), "tool-only edit must restore exact LF bytes");
        assert_eq!(rig.read_bytes("eol_only.txt").as_deref(), Some(b"alpha\nbeta\n".as_slice()), "LF->CRLF-only shell change must restore exact LF bytes");
        assert_eq!(
            rig.read_bytes("eol_before.txt").as_deref(),
            Some(b"gamma\r\ndelta\r\n".as_slice()),
            "line endings changed before the turn must come back as they were at its start"
        );
    }
}

/// `[0].txt` had LF endings and `0.txt`, whose name it matches as a pattern, CRLF: undo asks Git for the size of the file it restores.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_undone_file_takes_its_line_endings_from_no_file_its_name_matches() {
    let rig = RecoveryRig::new_git();
    rig.set_autocrlf_true();
    rig.write_bytes("[0].txt", b"alpha\nbeta\n");
    rig.write_bytes("0.txt", b"alpha\r\nbeta\r\n");
    rig.commit_all();

    let token = rig.begin("s1", "cp-odd-eol").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("[0].txt", b"alpha\r\nbeta\r\n");
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &token).await;

    let rev = rig.changes("s1", "cp-odd-eol").await["revision"].as_f64().unwrap();
    let undone = rig.review.revert_turn_changes("s1", "cp-odd-eol", None, rev).await.unwrap();
    assert_eq!(parse_undo_result(&undone).status, TurnUndoSummaryStatus::Complete);
    assert_eq!(rig.read_bytes("[0].txt").as_deref(), Some(b"alpha\nbeta\n".as_slice()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn regression_tool_patch_merge_around_later_edit_is_not_labelled_exact_raw() {
    let rig = RecoveryRig::new_git();
    let v0 = b"line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8\nline9\nline10\n";
    let v1 = b"line1-edited\nline2\nline3\nline4\nline5\nline6\nline7\nline8\nline9\nline10\n";
    let v2 = b"line1-edited\nline2\nline3\nline4\nline5\nline6\nline7\nline8\nline9\nline10-later-user-edit\n";
    rig.write_bytes("merge.txt", v0);
    rig.commit_all();

    let token = rig.begin("s1", "cp-merge").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("merge.txt", v1);
    rig.review
        .record_call(
            "c-merge",
            "s1",
            &rig.ws_text,
            vec![CallChange {
                path: plain(&rig.ws.join("merge.txt")),
                new_path: None,
                before: ReviewContent::bytes(v0.to_vec()),
                after: ReviewContent::bytes(v1.to_vec()),
            }],
        )
        .await;
    rig.seal("s1", &token).await;

    // User edits line 10 after the turn; `git apply -R` merges the hunk on line 1 while keeping line 10.
    rig.write_bytes("merge.txt", v2);
    let rev = rig.changes("s1", "cp-merge").await["revision"].as_f64().unwrap();
    let undone = rig.review.revert_turn_changes("s1", "cp-merge", None, rev).await.unwrap();
    let res = parse_undo_result(&undone);
    let out = find_outcome(&res, "merge.txt");
    assert_eq!(out.status, TurnUndoPathStatus::RestoredInPlace);
    assert_ne!(out.exactness, Some(RecoveryExactness::ExactRaw), "merged patch replay keeping later edits must not be labelled ExactRaw: {out:?}");
    assert!(rig.read_bytes("merge.txt").unwrap().ends_with(b"line10-later-user-edit\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn undo_to_point_excludes_over_limit_file_restores_others_reapplies_and_rolls_back() {
    use super::recovery::RECOVERY_MAX_FILE_BYTES;

    let rig = RecoveryRig::new_git();
    rig.write_bytes("tool.txt", b"t0\n");
    rig.write_bytes("shell.txt", b"s0\n");
    rig.write_bytes("unrelated.txt", b"keep\n");
    rig.commit_all();
    let inv_before = capture_git_invariants(&rig.ws, &["unrelated.txt"]);

    // Turn 1: tool edits tool.txt and shell edits shell.txt.
    let t1 = rig.begin("s1", "cp-ol-1").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("tool.txt", b"t1\n");
    rig.review
        .record_call(
            "c-ol-1",
            "s1",
            &rig.ws_text,
            vec![CallChange {
                path: plain(&rig.ws.join("tool.txt")),
                new_path: None,
                before: ReviewContent::bytes(b"t0\n".to_vec()),
                after: ReviewContent::bytes(b"t1\n".to_vec()),
            }],
        )
        .await;
    rig.write_bytes("shell.txt", b"s1\n");
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &t1).await;

    // Turn 2: shell edits shell.txt, creates created.txt, and writes a non-ignored file over 2 MiB.
    let huge_bytes = vec![b'X'; (RECOVERY_MAX_FILE_BYTES as usize) + 1024];
    let t2 = rig.begin("s1", "cp-ol-2").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("shell.txt", b"s2\n");
    rig.write_bytes("created.txt", b"new-by-shell\n");
    rig.write_bytes("huge.bin", &huge_bytes);
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &t2).await;

    let cps = vec![
        UndoToPointCheckpoint { checkpoint_id: "cp-ol-2".into(), owner_session_id: Some("s1".into()) },
        UndoToPointCheckpoint { checkpoint_id: "cp-ol-1".into(), owner_session_id: Some("s1".into()) },
    ];

    // Preview must keep file undo available, list huge.bin as NotRevertable(ContentOmitted),
    // and classify all other files as Revertable.
    let preview = rig
        .review
        .preview_undo_to_point(UndoToPointPreviewRequest { session_id: "s1".into(), worktree_root: Some(rig.ws_text.clone()), checkpoints: cps.clone() })
        .await
        .expect("preview with over-limit file");
    assert!(preview.has_revertable_files, "other files must remain revertable: {preview:?}");
    assert!(
        preview.refusals.iter().any(|r| r.path.as_deref() == Some("huge.bin") && r.reason == UndoToPointRefusalReason::ContentOmitted),
        "huge.bin must be listed with ContentOmitted reason: {:?}",
        preview.refusals
    );
    let huge_preview = preview.checkpoints.iter().flat_map(|cp| &cp.files).find(|f| f.path == "huge.bin").expect("huge.bin in preview files");
    assert_eq!(huge_preview.state, UndoPreviewFileState::NotRevertable);
    assert_eq!(huge_preview.reason, Some(UndoToPointRefusalReason::ContentOmitted));

    // Rollback with an excluded over-limit file in the range must restore the workspace and leave huge.bin untouched.
    let prep_rb = rig
        .review
        .prepare_undo_to_point(UndoToPointPrepareRequest {
            operation_id: "op-ol-rb".into(),
            session_id: "s1".into(),
            worktree_root: Some(rig.ws_text.clone()),
            checkpoints: cps.clone(),
            force_all_modified: false,
            force_paths: Vec::new(),
        })
        .await
        .expect("prepare for rollback");
    assert!(!prep_rb.affected_paths.iter().any(|p| p == "huge.bin"), "huge.bin must be excluded from manifest: {:?}", prep_rb.affected_paths);
    rig.review.install_undo_to_point("s1", "op-ol-rb").await.expect("install before rollback");
    assert_eq!(rig.read_bytes("tool.txt").as_deref(), Some(b"t0\n".as_slice()));
    assert_eq!(rig.read_bytes("shell.txt").as_deref(), Some(b"s0\n".as_slice()));
    assert!(!rig.ws.join("created.txt").exists());
    assert_eq!(rig.read_bytes("huge.bin").as_deref(), Some(huge_bytes.as_slice()));

    let rb = rig.review.rollback_undo_to_point("s1", "op-ol-rb").await.expect("rollback");
    assert!(rb.clean, "rollback must be clean: {rb:?}");
    let reclaimed_rb = rig.review.reclaim_undo_to_point("s1", "op-ol-rb", UndoReclaimTarget::Restored).await.expect("reclaim restored");
    assert!(reclaimed_rb.workspace_verified, "reclaim after rollback must verify workspace: {reclaimed_rb:?}");
    assert_eq!(rig.read_bytes("tool.txt").as_deref(), Some(b"t1\n".as_slice()));
    assert_eq!(rig.read_bytes("shell.txt").as_deref(), Some(b"s2\n".as_slice()));
    assert_eq!(rig.read_bytes("created.txt").as_deref(), Some(b"new-by-shell\n".as_slice()));
    assert_eq!(rig.read_bytes("huge.bin").as_deref(), Some(huge_bytes.as_slice()));

    // Committed undo-to-point + reclaim restores every restorable file, leaves huge.bin untouched,
    // and subsequent card Reapply brings later work back cleanly.
    rig.review
        .prepare_undo_to_point(UndoToPointPrepareRequest {
            operation_id: "op-ol-commit".into(),
            session_id: "s1".into(),
            worktree_root: Some(rig.ws_text.clone()),
            checkpoints: cps,
            force_all_modified: false,
            force_paths: Vec::new(),
        })
        .await
        .expect("prepare for commit");
    rig.review.install_undo_to_point("s1", "op-ol-commit").await.expect("install");
    let reclaimed = rig.review.reclaim_undo_to_point("s1", "op-ol-commit", UndoReclaimTarget::Committed).await.expect("reclaim committed");
    assert!(reclaimed.workspace_verified, "reclaim after commit must verify workspace: {reclaimed:?}");

    assert_eq!(rig.read_bytes("tool.txt").as_deref(), Some(b"t0\n".as_slice()));
    assert_eq!(rig.read_bytes("shell.txt").as_deref(), Some(b"s0\n".as_slice()));
    assert!(!rig.ws.join("created.txt").exists());
    assert_eq!(rig.read_bytes("huge.bin").as_deref(), Some(huge_bytes.as_slice()));
    assert_eq!(inv_before, capture_git_invariants(&rig.ws, &["unrelated.txt"]));

    // Re-apply Turn 1 then Turn 2 brings all later work back while keeping huge.bin untouched.
    let cp1_rev = rig.changes("s1", "cp-ol-1").await["revision"].as_f64().unwrap();
    let cp1_re = rig.review.reapply_turn_changes("s1", "cp-ol-1", None, cp1_rev).await.expect("reapply cp1");
    assert_eq!(parse_undo_result(&cp1_re).status, TurnUndoSummaryStatus::Complete, "{cp1_re:?}");
    assert_eq!(rig.read_bytes("tool.txt").as_deref(), Some(b"t1\n".as_slice()));
    assert_eq!(rig.read_bytes("shell.txt").as_deref(), Some(b"s1\n".as_slice()));

    let cp2_rev = rig.changes("s1", "cp-ol-2").await["revision"].as_f64().unwrap();
    let cp2_re = rig.review.reapply_turn_changes("s1", "cp-ol-2", None, cp2_rev).await.expect("reapply cp2");
    assert_eq!(parse_undo_result(&cp2_re).status, TurnUndoSummaryStatus::Complete, "{cp2_re:?}");
    assert_eq!(rig.read_bytes("shell.txt").as_deref(), Some(b"s2\n".as_slice()));
    assert_eq!(rig.read_bytes("created.txt").as_deref(), Some(b"new-by-shell\n".as_slice()));
    assert_eq!(rig.read_bytes("huge.bin").as_deref(), Some(huge_bytes.as_slice()));
    assert_eq!(inv_before, capture_git_invariants(&rig.ws, &["unrelated.txt"]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn undo_to_point_autocrlf_true_restores_reapplies_and_rolls_back() {
    let rig = RecoveryRig::new_git();
    rig.set_autocrlf_true();
    rig.write_bytes("tool_lf.txt", b"one\ntwo\n");
    rig.write_bytes("eol_only.txt", b"alpha\nbeta\n");
    rig.write_bytes("shell_crlf.txt", b"line1\r\nline2\r\n");
    rig.commit_all();

    // Turn 1: LF tool edit, LF->CRLF-only shell edit, and CRLF shell edit.
    let t1 = rig.begin("s1", "cp-ac-1").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("tool_lf.txt", b"one\ntwo\nthree\n");
    rig.review
        .record_call(
            "c-ac-1",
            "s1",
            &rig.ws_text,
            vec![CallChange {
                path: plain(&rig.ws.join("tool_lf.txt")),
                new_path: None,
                before: ReviewContent::bytes(b"one\ntwo\n".to_vec()),
                after: ReviewContent::bytes(b"one\ntwo\nthree\n".to_vec()),
            }],
        )
        .await;
    rig.write_bytes("eol_only.txt", b"alpha\r\nbeta\r\n");
    rig.write_bytes("shell_crlf.txt", b"line1\r\nline2\r\nline3\r\n");
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &t1).await;

    // Turn 2: another CRLF shell edit.
    let t2 = rig.begin("s1", "cp-ac-2").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("shell_crlf.txt", b"line1\r\nline2\r\nline3\r\nline4\r\n");
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &t2).await;

    let cps = vec![
        UndoToPointCheckpoint { checkpoint_id: "cp-ac-2".into(), owner_session_id: Some("s1".into()) },
        UndoToPointCheckpoint { checkpoint_id: "cp-ac-1".into(), owner_session_id: Some("s1".into()) },
    ];

    let preview = rig
        .review
        .preview_undo_to_point(UndoToPointPreviewRequest { session_id: "s1".into(), worktree_root: Some(rig.ws_text.clone()), checkpoints: cps.clone() })
        .await
        .expect("preview under autocrlf=true");
    assert!(preview.has_revertable_files, "{preview:?}");

    // Rollback preserves exact LF/CRLF bytes.
    rig.review
        .prepare_undo_to_point(UndoToPointPrepareRequest {
            operation_id: "op-ac-rb".into(),
            session_id: "s1".into(),
            worktree_root: Some(rig.ws_text.clone()),
            checkpoints: cps.clone(),
            force_all_modified: false,
            force_paths: Vec::new(),
        })
        .await
        .expect("prepare autocrlf rollback");
    rig.review.install_undo_to_point("s1", "op-ac-rb").await.expect("install autocrlf rollback");
    assert_eq!(rig.read_bytes("tool_lf.txt").as_deref(), Some(b"one\ntwo\n".as_slice()));
    assert_eq!(rig.read_bytes("eol_only.txt").as_deref(), Some(b"alpha\nbeta\n".as_slice()));
    assert_eq!(rig.read_bytes("shell_crlf.txt").as_deref(), Some(b"line1\r\nline2\r\n".as_slice()));

    let rb = rig.review.rollback_undo_to_point("s1", "op-ac-rb").await.expect("rollback autocrlf");
    assert!(rb.clean, "{rb:?}");
    let reclaimed_rb = rig.review.reclaim_undo_to_point("s1", "op-ac-rb", UndoReclaimTarget::Restored).await.expect("reclaim autocrlf rb");
    assert!(reclaimed_rb.workspace_verified);
    assert_eq!(rig.read_bytes("tool_lf.txt").as_deref(), Some(b"one\ntwo\nthree\n".as_slice()));
    assert_eq!(rig.read_bytes("eol_only.txt").as_deref(), Some(b"alpha\r\nbeta\r\n".as_slice()));
    assert_eq!(rig.read_bytes("shell_crlf.txt").as_deref(), Some(b"line1\r\nline2\r\nline3\r\nline4\r\n".as_slice()));

    // Committed undo-to-point + reclaim + reapply preserves exact LF/CRLF bytes across both turns.
    rig.review
        .prepare_undo_to_point(UndoToPointPrepareRequest {
            operation_id: "op-ac-commit".into(),
            session_id: "s1".into(),
            worktree_root: Some(rig.ws_text.clone()),
            checkpoints: cps,
            force_all_modified: false,
            force_paths: Vec::new(),
        })
        .await
        .expect("prepare autocrlf commit");
    rig.review.install_undo_to_point("s1", "op-ac-commit").await.expect("install autocrlf commit");
    let reclaimed = rig.review.reclaim_undo_to_point("s1", "op-ac-commit", UndoReclaimTarget::Committed).await.expect("reclaim autocrlf commit");
    assert!(reclaimed.workspace_verified);
    assert_eq!(rig.read_bytes("tool_lf.txt").as_deref(), Some(b"one\ntwo\n".as_slice()));
    assert_eq!(rig.read_bytes("eol_only.txt").as_deref(), Some(b"alpha\nbeta\n".as_slice()));
    assert_eq!(rig.read_bytes("shell_crlf.txt").as_deref(), Some(b"line1\r\nline2\r\n".as_slice()));

    let cp1_rev = rig.changes("s1", "cp-ac-1").await["revision"].as_f64().unwrap();
    let cp1_re = rig.review.reapply_turn_changes("s1", "cp-ac-1", None, cp1_rev).await.expect("reapply cp-ac-1");
    assert_eq!(parse_undo_result(&cp1_re).status, TurnUndoSummaryStatus::Complete, "{cp1_re:?}");
    assert_eq!(rig.read_bytes("tool_lf.txt").as_deref(), Some(b"one\ntwo\nthree\n".as_slice()));
    assert_eq!(rig.read_bytes("eol_only.txt").as_deref(), Some(b"alpha\r\nbeta\r\n".as_slice()));
    assert_eq!(rig.read_bytes("shell_crlf.txt").as_deref(), Some(b"line1\r\nline2\r\nline3\r\n".as_slice()));

    let cp2_rev = rig.changes("s1", "cp-ac-2").await["revision"].as_f64().unwrap();
    let cp2_re = rig.review.reapply_turn_changes("s1", "cp-ac-2", None, cp2_rev).await.expect("reapply cp-ac-2");
    assert_eq!(parse_undo_result(&cp2_re).status, TurnUndoSummaryStatus::Complete, "{cp2_re:?}");
    assert_eq!(rig.read_bytes("shell_crlf.txt").as_deref(), Some(b"line1\r\nline2\r\nline3\r\nline4\r\n".as_slice()));
}

/// Regression (finding 1): a turn whose snapshot scan failed (`capture_error` with empty path list)
/// leaves range coverage unknown; undo-to-point MUST refuse with `ReviewStateUnknown` rather than
/// half-restoring later turns onto an intermediate state.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn undo_to_point_refuses_half_restore_after_failed_capture() {
    use mixdog_core_api::turn_review::UndoToPointError;

    let mut rig = RecoveryRig::new_seeded_git("recovery-a-v0", &[("a.txt", b"v0\n")]);

    // Turn 1: shell edits a.txt 0->1, then simulate failed scan (`capture_error` + no path list).
    let t1 = rig.begin("s1", "cp-cap-1").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("a.txt", b"v1\n");
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &t1).await;

    let mut rec1 = rig.review.store().load_turn_change_record("s1", "cp-cap-1").await.expect("cp-cap-1 record");
    let mut tr1 = super::recovery::record_turn_recovery(&rec1).expect("cp-cap-1 recovery");
    tr1.paths.clear();
    tr1.capture_error = Some(RecoveryExcludedReason::ScanFailed);
    rec1.insert("recovery".into(), super::recovery::turn_recovery_to_value(&tr1));
    rig.review.store().upsert_turn_change_record("s1", &rec1).await.expect("save failed-capture record");

    // Turn 2: clean edit 1->2.
    let t2 = rig.begin("s1", "cp-cap-2").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("a.txt", b"v2\n");
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &t2).await;

    rig.restart().await;

    let cps = vec![
        UndoToPointCheckpoint { checkpoint_id: "cp-cap-2".into(), owner_session_id: Some("s1".into()) },
        UndoToPointCheckpoint { checkpoint_id: "cp-cap-1".into(), owner_session_id: Some("s1".into()) },
    ];
    let preview = rig
        .review
        .preview_undo_to_point(UndoToPointPreviewRequest { session_id: "s1".into(), worktree_root: Some(rig.ws_text.clone()), checkpoints: cps.clone() })
        .await
        .expect("preview returns refusals");
    assert!(
        preview.refusals.iter().any(|r| r.checkpoint_id == "cp-cap-1" && r.reason == UndoToPointRefusalReason::ReviewStateUnknown),
        "preview must report ReviewStateUnknown for failed-capture turn, got {:?}",
        preview.refusals
    );

    let err = rig
        .review
        .prepare_undo_to_point(UndoToPointPrepareRequest {
            operation_id: "op-cap-refuse".into(),
            session_id: "s1".into(),
            worktree_root: Some(rig.ws_text.clone()),
            checkpoints: cps,
            force_all_modified: false,
            force_paths: Vec::new(),
        })
        .await
        .expect_err("prepare must refuse when an earlier turn failed capture");
    match err {
        UndoToPointError::Refused { refusals } => {
            assert!(
                refusals.iter().any(|r| r.checkpoint_id == "cp-cap-1" && r.reason == UndoToPointRefusalReason::ReviewStateUnknown),
                "prepare must refuse with ReviewStateUnknown, got {refusals:?}"
            );
        }
        other => panic!("expected Refused(ReviewStateUnknown), got {other:?}"),
    }
    assert_eq!(rig.read_bytes("a.txt").as_deref(), Some(b"v2\n".as_slice()), "a.txt must never be half-restored to v1");
}

/// Regression (finding 2): prepare and preview MUST verify the sealed recovery root identity before
/// planning so a different checkout moved into the same pathname cannot have its files replaced.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn undo_to_point_prepare_refuses_substituted_workspace_root() {
    use mixdog_core_api::turn_review::UndoToPointError;

    let mut rig = RecoveryRig::new_seeded_git("recovery-a-v0", &[("a.txt", b"v0\n")]);

    let t1 = rig.begin("s1", "cp-root-1").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("a.txt", b"v1\n");
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &t1).await;

    // Move the original workspace aside and create a brand-new git checkout at the exact same path.
    let backup = rig.ws.parent().unwrap().join("ws-original");
    std::fs::rename(&rig.ws, &backup).expect("move original workspace aside");
    super::tests::copy_tree(&super::tests::empty_git_repo_template().join("repo"), &rig.ws);
    rig.write_bytes("a.txt", b"v1\n");
    rig.commit_all();

    rig.restart().await;

    let cps = vec![UndoToPointCheckpoint { checkpoint_id: "cp-root-1".into(), owner_session_id: Some("s1".into()) }];
    let preview = rig
        .review
        .preview_undo_to_point(UndoToPointPreviewRequest { session_id: "s1".into(), worktree_root: Some(rig.ws_text.clone()), checkpoints: cps.clone() })
        .await
        .expect("preview returns RootMismatch");
    assert!(
        preview.refusals.iter().any(|r| r.reason == UndoToPointRefusalReason::RootMismatch),
        "preview must refuse RootMismatch when workspace root was substituted, got {:?}",
        preview.refusals
    );

    let err = rig
        .review
        .prepare_undo_to_point(UndoToPointPrepareRequest {
            operation_id: "op-root-sub".into(),
            session_id: "s1".into(),
            worktree_root: Some(rig.ws_text.clone()),
            checkpoints: cps,
            force_all_modified: false,
            force_paths: Vec::new(),
        })
        .await
        .expect_err("prepare must refuse substituted root before planning");
    match err {
        UndoToPointError::Refused { refusals } => {
            assert!(refusals.iter().any(|r| r.reason == UndoToPointRefusalReason::RootMismatch), "prepare must refuse with RootMismatch, got {refusals:?}");
        }
        other => panic!("expected Refused(RootMismatch), got {other:?}"),
    }
    assert_eq!(rig.read_bytes("a.txt").as_deref(), Some(b"v1\n".as_slice()), "substitute checkout must never be modified");
}

/// Regression (finding 3): intermediate turn-end bytes reconstructed from a later tool patch MUST be
/// persisted during prepare so Reapply succeeds even after the shadow store is gone; and if reapply
/// bytes genuinely cannot be published at install time, install MUST fail instead of silently marking
/// the checkpoint reverted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn undo_to_point_publishes_reconstructed_reapply_blob_and_refuses_missing_blob() {
    use mixdog_core_api::turn_review::UndoToPointError;

    let mut rig = RecoveryRig::new_git();
    rig.write_bytes("keep.txt", b"base\n");
    rig.commit_all();

    // Turn 1: shell creates `a.txt` with "v1\n" (start=Absent, end=Present(v1)).
    let t1 = rig.begin("s1", "cp-rp-1").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("a.txt", b"v1\n");
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &t1).await;

    // Turn 2: tool patch edits `a.txt` "v1\n" -> "v2\n". Strip Turn 2's recovery block so Turn 2 is
    // reversed purely from its tool patch and intermediate "v1\n" exists only by patch reconstruction.
    let t2 = rig.begin("s1", "cp-rp-2").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("a.txt", b"v2\n");
    rig.review
        .record_call(
            "c-rp-2",
            "s1",
            &rig.ws_text,
            vec![CallChange {
                path: plain(&rig.ws.join("a.txt")),
                new_path: None,
                before: ReviewContent::bytes(b"v1\n".to_vec()),
                after: ReviewContent::bytes(b"v2\n".to_vec()),
            }],
        )
        .await;
    rig.seal("s1", &t2).await;

    let mut rec2 = rig.review.store().load_turn_change_record("s1", "cp-rp-2").await.expect("cp-rp-2");
    rec2.remove("recovery");
    if let Some(files) = rec2.get_mut("files").and_then(Value::as_array_mut) {
        for f in files {
            if let Some(obj) = f.as_object_mut() {
                obj.remove("handledByRecovery");
            }
        }
    }
    rig.review.store().upsert_turn_change_record("s1", &rec2).await.expect("save tool-only cp-rp-2");

    // Delete the entire shadow store so Turn 1's end bytes ("v1\n") are NOT in shadow or recovery-blobs.
    rig.delete_all_shadow_repos();
    let v1_sha = super::undo_to_point::manifest::sha256_hex(b"v1\n");
    assert!(!recovery_blobs_dir(rig.review.store().root()).join(&v1_sha).exists());
    rig.restart().await;

    let cps = vec![
        UndoToPointCheckpoint { checkpoint_id: "cp-rp-2".into(), owner_session_id: Some("s1".into()) },
        UndoToPointCheckpoint { checkpoint_id: "cp-rp-1".into(), owner_session_id: Some("s1".into()) },
    ];

    // Part A: prepare persists the reconstructed intermediate blob into `<op_dir>/blobs/<sha>`,
    // install publishes it to recovery-blobs, and Reapply restores Turn 1 ("v1\n") cleanly.
    rig.review
        .prepare_undo_to_point(UndoToPointPrepareRequest {
            operation_id: "op-rp-ok".into(),
            session_id: "s1".into(),
            worktree_root: Some(rig.ws_text.clone()),
            checkpoints: cps.clone(),
            force_all_modified: false,
            force_paths: Vec::new(),
        })
        .await
        .expect("prepare with reconstructed intermediate blob");
    rig.review.install_undo_to_point("s1", "op-rp-ok").await.expect("install publishes reconstructed reapply blob");
    let reclaimed = rig.review.reclaim_undo_to_point("s1", "op-rp-ok", UndoReclaimTarget::Committed).await.expect("reclaim");
    assert!(reclaimed.workspace_verified);
    assert!(!rig.ws.join("a.txt").exists(), "a.txt must be reverted to absent");

    let cp1_rev = rig.changes("s1", "cp-rp-1").await["revision"].as_f64().unwrap();
    let cp1_re = rig.review.reapply_turn_changes("s1", "cp-rp-1", None, cp1_rev).await.expect("reapply cp-rp-1");
    assert_eq!(parse_undo_result(&cp1_re).status, TurnUndoSummaryStatus::Complete, "{cp1_re:?}");
    assert_eq!(rig.read_bytes("a.txt").as_deref(), Some(b"v1\n".as_slice()), "Reapply must restore Turn 1 bytes");

    // Part B: if the intermediate blob is missing from `<op_dir>/blobs/` AND recovery-blobs AND shadow,
    // install MUST return an error rather than silently marking cp-rp-1 reverted without a reapply blob.
    let cp2_rev = rig.changes("s1", "cp-rp-2").await["revision"].as_f64().unwrap();
    rig.review.reapply_turn_changes("s1", "cp-rp-2", None, cp2_rev).await.expect("reapply cp-rp-2");
    assert_eq!(rig.read_bytes("a.txt").as_deref(), Some(b"v2\n".as_slice()));

    let mut rec1 = rig.review.store().load_turn_change_record("s1", "cp-rp-1").await.expect("cp-rp-1");
    let mut tr1 = super::recovery::record_turn_recovery(&rec1).expect("tr1");
    for p in &mut tr1.paths {
        p.reapply_blob = None;
    }
    rec1.insert("recovery".into(), super::recovery::turn_recovery_to_value(&tr1));
    rig.review.store().upsert_turn_change_record("s1", &rec1).await.expect("clear reapply_blob");
    let _ = std::fs::remove_file(recovery_blobs_dir(rig.review.store().root()).join(&v1_sha));
    rig.restart().await;

    rig.review
        .prepare_undo_to_point(UndoToPointPrepareRequest {
            operation_id: "op-rp-missing".into(),
            session_id: "s1".into(),
            worktree_root: Some(rig.ws_text.clone()),
            checkpoints: cps,
            force_all_modified: false,
            force_paths: Vec::new(),
        })
        .await
        .expect("prepare op-rp-missing");
    let op_dir = super::undo_to_point::manifest::operation_dir(rig.review.store().root(), "s1", "op-rp-missing");
    std::fs::remove_file(super::undo_to_point::manifest::blobs_dir(&op_dir).join(&v1_sha)).expect("remove intermediate blob");

    let err = rig.review.install_undo_to_point("s1", "op-rp-missing").await.expect_err("install must fail when reapply version cannot be published");
    match err {
        UndoToPointError::Io { detail } => {
            assert!(detail.contains("reapply version"), "expected reapply-version publication error, got: {detail}");
        }
        other => panic!("expected UndoToPointError::Io for missing reapply blob, got {other:?}"),
    }
    assert_eq!(rig.read_bytes("a.txt").as_deref(), Some(b"v2\n".as_slice()), "failed reapply-blob publication must leave workspace files untouched");
    let class = rig.review.classify_undo_to_point("s1", "op-rp-missing").await.expect("classify after failed install");
    assert_eq!(class.paths[0].class, mixdog_core_api::turn_review::UndoPathClass::Initial);
    assert!(
        class.checkpoints.iter().all(|c| c.state == mixdog_core_api::turn_review::UndoReviewStateClass::Initial),
        "all checkpoints must remain Initial when reapply publication fails before workspace writes, got {:?}",
        class.checkpoints
    );
    let rec1_after = rig.review.store().load_turn_change_record("s1", "cp-rp-1").await.expect("cp-rp-1 after failed install");
    let tr1_after = super::recovery::record_turn_recovery(&rec1_after).expect("tr1 after");
    assert_eq!(tr1_after.paths[0].state, "applied", "cp-rp-1 must NOT be marked reverted when reapply blob publication failed");

    let reclaimed_missing = rig.review.reclaim_undo_to_point("s1", "op-rp-missing", UndoReclaimTarget::Restored).await.expect("reclaim Restored");
    assert!(reclaimed_missing.workspace_verified, "workspace must already be at Initial");
    assert!(reclaimed_missing.removed_operation_dir);

    // Part C: crash-recovery ordering stays valid when reapply blobs are published before workspace
    // writes — a crash at `fail_before_first_review_update` leaves workspace at Desired and card
    // state at Initial, and resume on a fresh process finishes card state reconciliation + Reapply.
    rig.review
        .prepare_undo_to_point(UndoToPointPrepareRequest {
            operation_id: "op-rp-crash".into(),
            session_id: "s1".into(),
            worktree_root: Some(rig.ws_text.clone()),
            checkpoints: vec![
                UndoToPointCheckpoint { checkpoint_id: "cp-rp-2".into(), owner_session_id: Some("s1".into()) },
                UndoToPointCheckpoint { checkpoint_id: "cp-rp-1".into(), owner_session_id: Some("s1".into()) },
            ],
            force_all_modified: false,
            force_paths: Vec::new(),
        })
        .await
        .expect("prepare op-rp-crash");
    let hooks = Arc::new(super::undo_to_point::UndoTestHooks::default());
    hooks.fail_before_first_review_update.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.review.set_undo_test_hooks(Some(hooks));

    let crash_err = rig.review.install_undo_to_point("s1", "op-rp-crash").await.expect_err("expected injected crash");
    assert!(matches!(crash_err, UndoToPointError::Io { ref detail } if detail.contains("injected crash")), "unexpected error: {crash_err:?}");
    assert!(!rig.ws.join("a.txt").exists(), "workspace file must already be at Desired at fail_before_first_review_update");

    rig.restart().await;
    let class_crash = rig.review.classify_undo_to_point("s1", "op-rp-crash").await.expect("classify after crash");
    assert_eq!(class_crash.paths[0].class, mixdog_core_api::turn_review::UndoPathClass::Desired);
    assert!(
        class_crash.checkpoints.iter().all(|c| c.state == mixdog_core_api::turn_review::UndoReviewStateClass::Initial),
        "checkpoints must still be Initial before review update, got {:?}",
        class_crash.checkpoints
    );

    let resumed = rig.review.resume_undo_to_point("s1", "op-rp-crash").await.expect("resume after crash");
    assert!(resumed.installed_paths.is_empty());
    assert_eq!(resumed.already_desired_paths, vec!["a.txt"]);
    let reclaimed_crash = rig.review.reclaim_undo_to_point("s1", "op-rp-crash", UndoReclaimTarget::Committed).await.expect("reclaim crash");
    assert!(reclaimed_crash.workspace_verified);

    let cp1_rev2 = rig.changes("s1", "cp-rp-1").await["revision"].as_f64().unwrap();
    let cp1_re2 = rig.review.reapply_turn_changes("s1", "cp-rp-1", None, cp1_rev2).await.expect("reapply cp-rp-1 after crash resume");
    assert_eq!(parse_undo_result(&cp1_re2).status, TurnUndoSummaryStatus::Complete, "{cp1_re2:?}");
    assert_eq!(rig.read_bytes("a.txt").as_deref(), Some(b"v1\n".as_slice()), "Reapply must still restore Turn 1 bytes after crash resume");
}

/// Regression: calling `complete_turn(session, None)` after a turn is already sealed (as undo-to-point's
/// stopping phase does) must NEVER re-seal the turn. Otherwise:
/// 1. When an earlier turn created `hand_edited.txt` and a later sealed turn captured it as an
///    untracked start blob (later GC'd on seal), re-sealing after a hand-edit attributes the
///    hand-edit to the later turn with the GC'd blob and prepare reports `CaptureFailed`
///    ("recovery blob is missing or was evicted") instead of `FileModifiedSinceTurn`.
/// 2. When the latest sealed turn itself created `hand_edited.txt`, re-sealing after a hand-edit
///    adopts the user's edit into the turn's end state and deletes the hand-edited file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_to_point_sealed_turn_does_not_reseal_or_lose_hand_edited_reason() {
    let rig = RecoveryRig::new_seeded_git("reseal-hand-edit", &[("base.txt", b"base\n")]);

    // Turn 1: create `hand_edited.txt` and `clean.txt` via edit tool.
    let t1 = rig.begin("s1", "cp1").await;
    rig.write_bytes("hand_edited.txt", b"agent v1\n");
    rig.write_bytes("clean.txt", b"clean v1\n");
    rig.review
        .record_tool_changes(
            "s1",
            &rig.ws_text,
            vec![
                CallChange {
                    path: plain(&rig.ws.join("hand_edited.txt")),
                    new_path: None,
                    before: ReviewContent::Absent,
                    after: ReviewContent::bytes(b"agent v1\n".to_vec()),
                },
                CallChange {
                    path: plain(&rig.ws.join("clean.txt")),
                    new_path: None,
                    before: ReviewContent::Absent,
                    after: ReviewContent::bytes(b"clean v1\n".to_vec()),
                },
            ],
        )
        .await;
    rig.seal("s1", &t1).await;

    // Turn 2: create `mid.txt`.
    let t2 = rig.begin("s1", "cp2").await;
    rig.write_bytes("mid.txt", b"mid v1\n");
    rig.seal("s1", &t2).await;

    // Turn 3: wait for background start raw capture (which copies untracked `hand_edited.txt`
    // into recovery-blobs and admits it), then create an oversized file (> RECOVERY_MAX_FILE_BYTES)
    // without touching `hand_edited.txt`, and seal (which releases Turn 3's start pins and GCs that unreferenced blob).
    let t3 = rig.begin("s1", "cp3").await;
    rig.wait_start_capture_done("s1").await;
    let oversized = vec![b'z'; (super::recovery::RECOVERY_MAX_FILE_BYTES as usize) + 1024];
    rig.write_bytes("oversized.txt", &oversized);
    rig.seal("s1", &t3).await;

    // Hand-edit `hand_edited.txt` outside the app after Turn 3 sealed.
    rig.write_bytes("hand_edited.txt", b"user hand edit\n");

    let cps = vec![
        UndoToPointCheckpoint { checkpoint_id: "cp3".into(), owner_session_id: Some("s1".into()) },
        UndoToPointCheckpoint { checkpoint_id: "cp2".into(), owner_session_id: Some("s1".into()) },
        UndoToPointCheckpoint { checkpoint_id: "cp1".into(), owner_session_id: Some("s1".into()) },
    ];

    let preview = rig
        .review
        .preview_undo_to_point(UndoToPointPreviewRequest { session_id: "s1".into(), checkpoints: cps.clone(), worktree_root: Some(rig.ws_text.clone()) })
        .await
        .expect("preview");
    let preview_hand = preview.checkpoints.iter().flat_map(|c| c.files.iter()).find(|f| f.path == "hand_edited.txt").expect("hand_edited.txt in preview");
    assert_eq!(preview_hand.state, UndoPreviewFileState::NotRevertable);
    assert_eq!(preview_hand.reason, Some(UndoToPointRefusalReason::FileModifiedSinceTurn), "preview must report FileModifiedSinceTurn: {preview_hand:?}");
    let preview_over = preview.checkpoints.iter().flat_map(|c| c.files.iter()).find(|f| f.path == "oversized.txt").expect("oversized.txt in preview");
    assert_eq!(preview_over.state, UndoPreviewFileState::NotRevertable);
    assert_eq!(preview_over.reason, Some(UndoToPointRefusalReason::ContentOmitted), "preview must report ContentOmitted: {preview_over:?}");

    // Mirror `session/undo.rs`'s stopping phase calling `complete_turn(session, None)` before prepare.
    assert!(rig.review.complete_turn("s1", None).await);

    let prepared = rig
        .review
        .prepare_undo_to_point(UndoToPointPrepareRequest {
            operation_id: "op-reseal-hand-edit".into(),
            session_id: "s1".into(),
            checkpoints: cps,
            worktree_root: Some(rig.ws_text.clone()),
            force_all_modified: false,
            force_paths: Vec::new(),
        })
        .await
        .expect("prepare");
    let prep_hand = prepared.excluded.iter().find(|r| r.path.as_deref() == Some("hand_edited.txt")).expect("hand_edited.txt excluded in prepare");
    assert_eq!(
        prep_hand.reason,
        UndoToPointRefusalReason::FileModifiedSinceTurn,
        "prepare must match preview with FileModifiedSinceTurn (not CaptureFailed/missing blob): {prep_hand:?}"
    );
    let prep_over = prepared.excluded.iter().find(|r| r.path.as_deref() == Some("oversized.txt")).expect("oversized.txt excluded in prepare");
    assert_eq!(prep_over.reason, UndoToPointRefusalReason::ContentOmitted, "prepare must report ContentOmitted for oversized.txt: {prep_over:?}");

    rig.review.install_undo_to_point("s1", "op-reseal-hand-edit").await.expect("install");
    rig.review.reclaim_undo_to_point("s1", "op-reseal-hand-edit", UndoReclaimTarget::Committed).await.expect("reclaim");
    assert_eq!(rig.read_bytes("clean.txt"), None);
    assert_eq!(rig.read_bytes("mid.txt"), None);
    assert_eq!(rig.read_bytes("hand_edited.txt").as_deref(), Some(b"user hand edit\n".as_slice()));
    assert_eq!(rig.read_bytes("oversized.txt").as_deref(), Some(oversized.as_slice()));

    // Part B: latest sealed turn itself created `created_latest.txt`, then user hand-edited it;
    // `complete_turn("s1", None)` must not re-seal and adopt the hand-edit as the turn's end state.
    let t4 = rig.begin("s1", "cp4").await;
    rig.write_bytes("created_latest.txt", b"agent latest\n");
    rig.write_bytes("clean_latest.txt", b"clean latest\n");
    rig.seal("s1", &t4).await;

    rig.write_bytes("created_latest.txt", b"user hand edit latest\n");
    assert!(rig.review.complete_turn("s1", None).await);

    let cp4 = vec![UndoToPointCheckpoint { checkpoint_id: "cp4".into(), owner_session_id: Some("s1".into()) }];
    let prep4 = rig
        .review
        .prepare_undo_to_point(UndoToPointPrepareRequest {
            operation_id: "op-reseal-latest".into(),
            session_id: "s1".into(),
            checkpoints: cp4,
            worktree_root: Some(rig.ws_text.clone()),
            force_all_modified: false,
            force_paths: Vec::new(),
        })
        .await
        .expect("prepare cp4");
    assert!(
        prep4.excluded.iter().any(|r| r.path.as_deref() == Some("created_latest.txt") && r.reason == UndoToPointRefusalReason::FileModifiedSinceTurn),
        "latest created file hand-edited after seal must stay excluded as FileModifiedSinceTurn: {:?}",
        prep4.excluded
    );
    rig.review.install_undo_to_point("s1", "op-reseal-latest").await.expect("install cp4");
    rig.review.reclaim_undo_to_point("s1", "op-reseal-latest", UndoReclaimTarget::Committed).await.expect("reclaim cp4");
    assert_eq!(rig.read_bytes("clean_latest.txt"), None);
    assert_eq!(rig.read_bytes("created_latest.txt").as_deref(), Some(b"user hand edit latest\n".as_slice()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn seal_failed_upsert_retries_original_capture_without_recapture_and_releases_pins() {
    let rig = RecoveryRig::new_git();
    let untouched_bytes = b"untouched dirty start blob\n";
    let untouched_sha = super::recovery_fs::sha256_hex(untouched_bytes);
    let dirty_mod_bytes = b"dirty before turn1\n";
    let dirty_mod_sha = super::recovery_fs::sha256_hex(dirty_mod_bytes);
    rig.write_bytes("untouched_dirty.txt", untouched_bytes);
    rig.write_bytes("dirty_modified.txt", dirty_mod_bytes);

    let t1 = rig.begin("s1", "cp1").await;
    rig.wait_start_capture_done("s1").await;
    let blobs_dir = recovery_blobs_dir(rig.review.store().root());
    assert!(blobs_dir.join(&untouched_sha).exists(), "untouched start blob must be written");
    assert!(blobs_dir.join(&dirty_mod_sha).exists(), "modified dirty start blob must be written");

    rig.write_bytes("dirty_modified.txt", b"agent turn1 edit\n");
    rig.write_bytes("created.txt", b"agent created\n");

    // Inject a one-shot store upsert failure during the first seal attempt.
    rig.review
        .set_recovery_test_hooks(Some(Arc::new(RecoveryTestHooks { fail_next_seal_upsert: std::sync::atomic::AtomicBool::new(true), ..Default::default() })));
    rig.seal("s1", &t1).await;

    let tracker = rig.review.inner.tracker_of("s1").expect("tracker");
    assert!(tracker.sealed(), "first seal attempt must freeze the turn snapshot");
    assert!(!tracker.record_published(), "failed upsert must leave record_published false");
    assert!(rig.review.store().load_turn_change_record("s1", "cp1").await.is_none(), "record must not exist in store after failed upsert");

    // GC running between the failed upsert and retry must preserve both pins.
    rig.review.inner.gc_unreferenced_recovery_blobs().await;
    assert!(blobs_dir.join(&dirty_mod_sha).exists(), "modified start blob must stay pinned while unpublished");
    assert!(blobs_dir.join(&untouched_sha).exists(), "start pin must stay alive until publication succeeds");

    // Mutate the worktree after the failed seal (hand-edits + a brand-new post-seal file).
    rig.write_bytes("dirty_modified.txt", b"user post-seal edit\n");
    rig.write_bytes("created.txt", b"user post-seal created edit\n");
    rig.write_bytes("post_seal_only.txt", b"must not enter cp1\n");

    // A later `complete_turn(None)` (rewind/undo path) must retry publishing the exact original
    // capture without re-capturing the worktree, then release all pins and GC unused start blobs.
    assert!(rig.review.complete_turn("s1", None).await);
    assert!(tracker.record_published(), "retry complete_turn(None) must publish the pending record");

    let rec = rig.review.store().load_turn_change_record("s1", "cp1").await.expect("cp1 record persisted on retry");
    let tr = super::recovery::record_turn_recovery(&rec).expect("cp1 recovery record");
    assert!(!tr.paths.iter().any(|p| p.rel_path == "post_seal_only.txt"), "retry publication must not re-capture post-seal worktree files: {:?}", tr.paths);
    assert!(rig.review.inner.in_flight_recovery_blobs.lock().unwrap().is_empty(), "all seal and start pins must be released after publication");
    assert!(!blobs_dir.join(&untouched_sha).exists(), "unused start blob must be GC'd once start pins release");
    assert!(blobs_dir.join(&dirty_mod_sha).exists(), "published recovery blob must remain on disk");

    // Both preview and prepare must treat the post-seal hand-edits against the original frozen end
    // snapshot (FileModifiedSinceTurn), not adopt the hand-edited disk contents.
    let cps = vec![UndoToPointCheckpoint { checkpoint_id: "cp1".into(), owner_session_id: Some("s1".into()) }];
    let preview = rig
        .review
        .preview_undo_to_point(UndoToPointPreviewRequest { session_id: "s1".into(), checkpoints: cps.clone(), worktree_root: Some(rig.ws_text.clone()) })
        .await
        .expect("preview");
    for path in ["dirty_modified.txt", "created.txt"] {
        let f = preview.checkpoints[0].files.iter().find(|f| f.path == path).unwrap_or_else(|| panic!("{path} missing from preview"));
        assert_eq!(f.state, UndoPreviewFileState::NotRevertable, "{path}: {f:?}");
        assert_eq!(f.reason, Some(UndoToPointRefusalReason::FileModifiedSinceTurn), "{path}: {f:?}");
    }
    let err = rig
        .review
        .prepare_undo_to_point(UndoToPointPrepareRequest {
            operation_id: "op-retry-publish".into(),
            session_id: "s1".into(),
            checkpoints: cps,
            worktree_root: Some(rig.ws_text.clone()),
            force_all_modified: false,
            force_paths: Vec::new(),
        })
        .await
        .expect_err("prepare must refuse when every file in the range is excluded");
    match err {
        mixdog_core_api::turn_review::UndoToPointError::Refused { refusals } => {
            for path in ["dirty_modified.txt", "created.txt"] {
                assert!(
                    refusals.iter().any(|r| r.path.as_deref() == Some(path) && r.reason == UndoToPointRefusalReason::FileModifiedSinceTurn),
                    "{path} must be refused as FileModifiedSinceTurn: {refusals:?}"
                );
            }
        }
        other => panic!("expected Refused with FileModifiedSinceTurn exclusions, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn start_pin_remains_gc_visible_across_tracker_replacement_until_publication() {
    let rig = RecoveryRig::new_git();
    let dirty_bytes = b"unique dirty start content for turn A\n";
    let dirty_sha = super::recovery_fs::sha256_hex(dirty_bytes);
    rig.write_bytes("dirty.txt", dirty_bytes);

    let _t1 = rig.begin("s1", "cp1").await;
    rig.wait_start_capture_done("s1").await;
    let blobs_dir = recovery_blobs_dir(rig.review.store().root());
    assert!(blobs_dir.join(&dirty_sha).exists(), "turn A start blob must exist on disk");

    // Turn A modifies the dirty file; its start recovery will record `blob_stored: true` for `dirty_sha`.
    rig.write_bytes("dirty.txt", b"turn A modified dirty\n");

    let prior_tracker = rig.review.inner.tracker_of("s1").expect("turn A tracker");
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    rig.review.set_recovery_test_hooks(Some(Arc::new(RecoveryTestHooks {
        seal_recovery_entered: Some(entered.clone()),
        before_seal_recovery: Some(release.clone()),
        ..Default::default()
    })));

    // Start Turn B in the same session BEFORE Turn A finishes sealing: `open_turn_snapshot`
    // spawns Turn A's seal and immediately replaces Turn A in `reg.trackers` with Turn B.
    let t2 = rig.begin("s1", "cp2").await;

    // Wait until Turn A's seal is paused at the top of `capture_turn_recovery_at_seal` (before
    // `seal_pins` are acquired) while Turn A is no longer in `reg.trackers`.
    tokio::time::timeout(Duration::from_secs(10), entered.notified()).await.expect("turn A seal must reach capture_turn_recovery_at_seal barrier");
    assert_eq!(rig.review.inner.tracker_of("s1").expect("turn B tracker").meta.checkpoint_id, "cp2", "turn B must have replaced turn A in registry");
    assert!(rig.review.store().load_turn_change_record("s1", "cp1").await.is_none(), "turn A record must not be durable yet");

    // Grab Turn A's freezing completion handle before unblocking it.
    let mut prior_done = prior_tracker.freezing().expect("turn A must be freezing at barrier").done;

    // Run a GC sweep while Turn A is detached from `reg.trackers` and before `seal_pins` exist.
    rig.review.inner.gc_unreferenced_recovery_blobs().await;
    assert!(blobs_dir.join(&dirty_sha).exists(), "GC must preserve detached turn A's start pin across tracker replacement until publication");

    // Unblock Turn A's seal and wait for it to finish publishing.
    rig.review.set_recovery_test_hooks(None);
    release.notify_one();
    prior_done.wait_for(|done| *done).await.expect("turn A seal watch");

    let rec = rig.review.store().load_turn_change_record("s1", "cp1").await.expect("turn A record published");
    let tr = super::recovery::record_turn_recovery(&rec).expect("turn A recovery record");
    let dirty_entry = tr.paths.iter().find(|p| p.rel_path == "dirty.txt").expect("dirty.txt recovery entry");
    assert!(
        matches!(&dirty_entry.start, mixdog_core_api::turn_review::RecoveryPathState::Present { sha256, blob_stored: true, .. } if sha256 == &dirty_sha),
        "turn A must reference dirty_sha with blob_stored=true: {:?}",
        dirty_entry.start
    );
    assert!(blobs_dir.join(&dirty_sha).exists(), "dirty_sha must still exist after publication");

    // Seal Turn B and verify undo-to-point restores `dirty.txt` cleanly from `dirty_sha`.
    rig.seal("s1", &t2).await;
    let cps = vec![
        UndoToPointCheckpoint { checkpoint_id: "cp2".into(), owner_session_id: Some("s1".into()) },
        UndoToPointCheckpoint { checkpoint_id: "cp1".into(), owner_session_id: Some("s1".into()) },
    ];
    let prepared = rig
        .review
        .prepare_undo_to_point(UndoToPointPrepareRequest {
            operation_id: "op-detached-start-pin".into(),
            session_id: "s1".into(),
            checkpoints: cps,
            worktree_root: Some(rig.ws_text.clone()),
            force_all_modified: false,
            force_paths: Vec::new(),
        })
        .await
        .expect("prepare");
    assert!(prepared.excluded.is_empty(), "dirty.txt must be restorable with no missing-blob exclusion: {:?}", prepared.excluded);
    rig.review.install_undo_to_point("s1", "op-detached-start-pin").await.expect("install");
    rig.review.reclaim_undo_to_point("s1", "op-detached-start-pin", UndoReclaimTarget::Committed).await.expect("reclaim");
    assert_eq!(rig.read_bytes("dirty.txt").as_deref(), Some(dirty_bytes.as_slice()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn start_capture_late_producer_after_seal_close_is_rejected_without_leaking_pins() {
    let rig = RecoveryRig::new_git();
    let late_bytes = b"late producer unique blob\n";
    let late_sha = super::recovery_fs::sha256_hex(late_bytes);
    rig.write_bytes("late_dirty.txt", late_bytes);

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    rig.review.set_recovery_test_hooks(Some(Arc::new(RecoveryTestHooks {
        start_capture_before_admit_entered: Some(entered.clone()),
        before_start_capture_admit: Some(release.clone()),
        ..Default::default()
    })));

    let t1 = rig.begin("s1", "cp1").await;

    // Wait until the background producer has passed its pre-lock cancellation check, written
    // `late_sha` to disk, and is paused right before `try_admit_raw_copy`.
    tokio::time::timeout(Duration::from_secs(10), entered.notified()).await.expect("background start capture must reach pre-admit barrier");

    let tracker = rig.review.inner.tracker_of("s1").expect("tracker");
    let sr = tracker.start_recovery().expect("start recovery state");
    let mut bg_done = sr.background_done.lock().unwrap().clone().expect("background_done receiver");
    let blobs_dir = recovery_blobs_dir(rig.review.store().root());
    assert!(blobs_dir.join(&late_sha).exists(), "producer must have written blob before barrier");

    // Seal Turn 1 while the producer is paused past its pre-lock cancel check: seal closes
    // admission, publishes the turn record, and releases start pins.
    rig.seal("s1", &t1).await;
    assert!(tracker.record_published(), "turn 1 must finish publishing while producer is paused");

    // Unblock the late producer and wait for it to finish.
    rig.review.set_recovery_test_hooks(None);
    release.notify_one();
    bg_done.wait_for(|done| *done).await.expect("background_done watch");

    // Admission close must have rejected the late insert atomically with zero leaked state/pins.
    assert!(sr.admitted_snapshot().is_empty(), "sealed tracker must reject late admitted copy");
    assert!(sr.pinned_snapshot().is_empty(), "sealed tracker must hold no leaked start pins");
    assert!(
        !rig.review.inner.in_flight_recovery_blobs.lock().unwrap().contains_key(&late_sha),
        "in_flight_recovery_blobs must not retain a leaked pin for the rejected blob"
    );
    assert!(!blobs_dir.join(&late_sha).exists(), "unreferenced blob from rejected late producer must be GC'd");
}

/// Finding 3: when an oversized untracked file (> 2 MiB) is edited by a shell command earlier in
/// the turn and then purely renamed by a file tool, recovery must NOT skip it as explained
/// (its pre-turn bytes were never captured), and undo must keep the "not covered" row instead of
/// silently restoring the shell-edited bytes to the old path.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn large_untracked_file_shell_edited_then_tool_renamed_stays_not_covered() {
    let rig = RecoveryRig::new_git();
    rig.write_bytes("base.txt", b"base\n");
    rig.commit_all();

    // Pre-existing untracked oversized file (> RECOVERY_MAX_FILE_BYTES) -> excluded at turn start for OverSizeLimit.
    let over_len = (super::recovery::RECOVERY_MAX_FILE_BYTES as usize) + 1024;
    let orig = vec![b'A'; over_len];
    rig.write_bytes("old_big.bin", &orig);

    let token = rig.begin("s1", "cp-big-ren").await;
    rig.wait_start_capture_done("s1").await;

    // Earlier in the turn: shell command edits `old_big.bin` in place.
    let shell_edited = vec![b'B'; over_len];
    rig.write_bytes("old_big.bin", &shell_edited);
    rig.review.note_change(None);

    // Later in the turn: pure tool rename moves the shell-edited bytes to `new_big.bin`.
    std::fs::rename(rig.ws.join("old_big.bin"), rig.ws.join("new_big.bin")).unwrap();
    rig.review
        .record_call(
            "c-ren-big",
            "s1",
            &rig.ws_text,
            vec![CallChange {
                path: plain(&rig.ws.join("old_big.bin")),
                new_path: Some(plain(&rig.ws.join("new_big.bin"))),
                before: ReviewContent::bytes(shell_edited.clone()),
                after: ReviewContent::bytes(shell_edited.clone()),
            }],
        )
        .await;

    rig.seal("s1", &token).await;

    let listed = rig.changes("s1", "cp-big-ren").await;
    let files = listed["files"].as_array().unwrap();
    let old_row = files.iter().find(|f| f["path"] == "old_big.bin").expect("old_big.bin must stay listed as not covered");
    assert_eq!(old_row["revertable"], json!(false), "old_big.bin must not be marked revertable: {old_row:?}");

    let rev = listed["revision"].as_f64().unwrap();
    let undone = rig.review.revert_turn_changes("s1", "cp-big-ren", None, rev).await.unwrap();
    let res = parse_undo_result(&undone);
    let old_out = find_outcome(&res, "old_big.bin");
    assert_eq!(old_out.status, TurnUndoPathStatus::NotCaptured, "old_big.bin must report NotCaptured: {old_out:?}");
    assert_eq!(old_out.excluded_reason, Some(RecoveryExcludedReason::OverSizeLimit));
    assert!(!rig.ws.join("old_big.bin").exists(), "undo must never silently restore shell-edited bytes to old_big.bin");
    assert_eq!(rig.read_bytes("new_big.bin").as_deref(), Some(shell_edited.as_slice()), "live renamed file stays untouched");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn undo_to_point_force_restores_hand_edited_recovery_files_all_and_per_file_with_reapply_and_autocrlf() {
    use super::recovery::RECOVERY_MAX_FILE_BYTES;

    let rig = RecoveryRig::new_git();
    rig.set_autocrlf_true();
    rig.write_bytes("mod_a.txt", b"a0\r\n");
    rig.write_bytes("mod_b.txt", b"b0\n");
    rig.write_bytes("user_del.txt", b"ud0\n");
    rig.write_bytes("del_recreate.txt", b"dr0\n");
    rig.commit_all();

    // Turn 1: shell modifies mod_a, mod_b, user_del, deletes del_recreate, and creates created_edit and created_del.
    let t1 = rig.begin("s1", "cp-fr-1").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("mod_a.txt", b"a1\r\n");
    rig.write_bytes("mod_b.txt", b"b1\n");
    rig.write_bytes("user_del.txt", b"ud1\n");
    std::fs::remove_file(rig.ws.join("del_recreate.txt")).unwrap();
    rig.write_bytes("created_edit.txt", b"ce1\n");
    rig.write_bytes("created_del.txt", b"cd1\n");
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &t1).await;

    // Turn 2: modifies mod_a again + creates oversized huge.bin (non-forceable ContentOmitted).
    let huge_bytes = vec![b'H'; (RECOVERY_MAX_FILE_BYTES as usize) + 1024];
    let t2 = rig.begin("s1", "cp-fr-2").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("mod_a.txt", b"a2\r\n");
    rig.write_bytes("huge.bin", &huge_bytes);
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &t2).await;

    // User hand-edits mod_a (CRLF), mod_b, created_edit, recreates del_recreate, and deletes user_del & created_del.
    rig.write_bytes("mod_a.txt", b"a2-user\r\n");
    rig.write_bytes("mod_b.txt", b"b1-user\n");
    rig.write_bytes("created_edit.txt", b"ce1-user\n");
    rig.write_bytes("del_recreate.txt", b"dr-user\n");
    std::fs::remove_file(rig.ws.join("user_del.txt")).unwrap();
    std::fs::remove_file(rig.ws.join("created_del.txt")).unwrap();

    let cps = vec![
        UndoToPointCheckpoint { checkpoint_id: "cp-fr-2".into(), owner_session_id: Some("s1".into()) },
        UndoToPointCheckpoint { checkpoint_id: "cp-fr-1".into(), owner_session_id: Some("s1".into()) },
    ];

    // Preview: user-deleted files (`user_del.txt`, `created_del.txt`) restore by default without a
    // force flag; hand-edited and user-recreated files stay NotRevertable(FileModifiedSinceTurn)
    // with force_restorable = true; huge.bin is ContentOmitted with force_restorable = false.
    let preview = rig
        .review
        .preview_undo_to_point(UndoToPointPreviewRequest { session_id: "s1".into(), worktree_root: Some(rig.ws_text.clone()), checkpoints: cps.clone() })
        .await
        .expect("preview");
    assert!(preview.has_revertable_files, "user-deleted files must be revertable by default: {preview:?}");
    for path in ["user_del.txt", "created_del.txt"] {
        let f = preview.checkpoints.iter().flat_map(|c| c.files.iter()).find(|f| f.path == path).expect(path);
        assert_eq!(f.state, UndoPreviewFileState::Revertable, "{path} must auto-restore by default: {f:?}");
        assert!(!f.force_restorable, "{path} is default-revertable, not opt-in force: {f:?}");
    }
    for path in ["mod_a.txt", "mod_b.txt", "del_recreate.txt", "created_edit.txt"] {
        let f = preview.checkpoints.iter().flat_map(|c| c.files.iter()).find(|f| f.path == path).expect(path);
        assert_eq!(f.state, UndoPreviewFileState::NotRevertable);
        assert_eq!(f.reason, Some(UndoToPointRefusalReason::FileModifiedSinceTurn));
        assert!(f.force_restorable, "{path} must be force_restorable: {f:?}");
    }
    let huge_f = preview.checkpoints.iter().flat_map(|c| c.files.iter()).find(|f| f.path == "huge.bin").expect("huge.bin");
    assert_eq!(huge_f.reason, Some(UndoToPointRefusalReason::ContentOmitted));
    assert!(!huge_f.force_restorable);

    // Part A: per-file force (`mod_a.txt`, non-forceable `huge.bin` ignored); `user_del.txt`
    // restores by default even without being listed in `force_paths`, plus rollback restores absence.
    let prep_sub = rig
        .review
        .prepare_undo_to_point(UndoToPointPrepareRequest {
            operation_id: "op-fr-sub".into(),
            session_id: "s1".into(),
            worktree_root: Some(rig.ws_text.clone()),
            checkpoints: cps.clone(),
            force_all_modified: false,
            force_paths: vec!["mod_a.txt".into(), "huge.bin".into()],
        })
        .await
        .expect("prepare per-file force");
    assert!(prep_sub.affected_paths.contains(&"mod_a.txt".to_owned()));
    assert!(prep_sub.affected_paths.contains(&"user_del.txt".to_owned()));
    assert!(!prep_sub.affected_paths.contains(&"mod_b.txt".to_owned()));
    assert!(!prep_sub.affected_paths.contains(&"huge.bin".to_owned()));

    rig.review.install_undo_to_point("s1", "op-fr-sub").await.expect("install per-file force");
    assert_eq!(rig.read_bytes("mod_a.txt").as_deref(), Some(b"a0\r\n".as_slice()));
    assert_eq!(rig.read_bytes("user_del.txt").as_deref(), Some(b"ud0\n".as_slice()));
    assert_eq!(rig.read_bytes("mod_b.txt").as_deref(), Some(b"b1-user\n".as_slice()));
    assert_eq!(rig.read_bytes("created_edit.txt").as_deref(), Some(b"ce1-user\n".as_slice()));
    assert_eq!(rig.read_bytes("huge.bin").as_deref(), Some(huge_bytes.as_slice()));

    let rb = rig.review.rollback_undo_to_point("s1", "op-fr-sub").await.expect("rollback per-file force");
    assert!(rb.clean, "{rb:?}");
    let rec_rb = rig.review.reclaim_undo_to_point("s1", "op-fr-sub", UndoReclaimTarget::Restored).await.expect("reclaim rb");
    assert!(rec_rb.workspace_verified);
    assert_eq!(rig.read_bytes("mod_a.txt").as_deref(), Some(b"a2-user\r\n".as_slice()));
    assert_eq!(rig.read_bytes("user_del.txt"), None);
    assert_eq!(rig.read_bytes("mod_b.txt").as_deref(), Some(b"b1-user\n".as_slice()));

    // Part B: force_all_modified restores all 5 hand-edited/deleted files, leaves huge.bin untouched,
    // and Reapply cp1 then cp2 brings back every single user byte (and absence) faithfully.
    rig.review
        .prepare_undo_to_point(UndoToPointPrepareRequest {
            operation_id: "op-fr-all".into(),
            session_id: "s1".into(),
            worktree_root: Some(rig.ws_text.clone()),
            checkpoints: cps,
            force_all_modified: true,
            force_paths: Vec::new(),
        })
        .await
        .expect("prepare force all");
    rig.review.install_undo_to_point("s1", "op-fr-all").await.expect("install force all");
    let rec_commit = rig.review.reclaim_undo_to_point("s1", "op-fr-all", UndoReclaimTarget::Committed).await.expect("reclaim commit");
    assert!(rec_commit.workspace_verified);

    assert_eq!(rig.read_bytes("mod_a.txt").as_deref(), Some(b"a0\r\n".as_slice()));
    assert_eq!(rig.read_bytes("mod_b.txt").as_deref(), Some(b"b0\n".as_slice()));
    assert_eq!(rig.read_bytes("user_del.txt").as_deref(), Some(b"ud0\n".as_slice()));
    assert_eq!(rig.read_bytes("del_recreate.txt").as_deref(), Some(b"dr0\n".as_slice()));
    assert_eq!(rig.read_bytes("created_edit.txt"), None);
    assert_eq!(rig.read_bytes("created_del.txt"), None);
    assert_eq!(rig.read_bytes("huge.bin").as_deref(), Some(huge_bytes.as_slice()));

    let cp1_rev = rig.changes("s1", "cp-fr-1").await["revision"].as_f64().unwrap();
    let cp1_re = rig.review.reapply_turn_changes("s1", "cp-fr-1", None, cp1_rev).await.expect("reapply cp1");
    assert_eq!(parse_undo_result(&cp1_re).status, TurnUndoSummaryStatus::Complete, "{cp1_re:?}");
    assert_eq!(rig.read_bytes("mod_a.txt").as_deref(), Some(b"a1\r\n".as_slice()));
    assert_eq!(rig.read_bytes("mod_b.txt").as_deref(), Some(b"b1-user\n".as_slice()));
    assert_eq!(rig.read_bytes("user_del.txt"), None);
    assert_eq!(rig.read_bytes("del_recreate.txt").as_deref(), Some(b"dr-user\n".as_slice()));
    assert_eq!(rig.read_bytes("created_edit.txt").as_deref(), Some(b"ce1-user\n".as_slice()));
    assert_eq!(rig.read_bytes("created_del.txt"), None);

    let cp2_rev = rig.changes("s1", "cp-fr-2").await["revision"].as_f64().unwrap();
    let cp2_re = rig.review.reapply_turn_changes("s1", "cp-fr-2", None, cp2_rev).await.expect("reapply cp2");
    let cp2_res = parse_undo_result(&cp2_re);
    assert_eq!(cp2_res.status, TurnUndoSummaryStatus::Complete, "mod_a reapplies and huge.bin was never reverted: {cp2_re:?}");
    assert_eq!(find_outcome(&cp2_res, "mod_a.txt").status, TurnUndoPathStatus::RestoredInPlace);
    assert_eq!(find_outcome(&cp2_res, "huge.bin").status, TurnUndoPathStatus::AlreadyInTargetState);
    assert_eq!(rig.read_bytes("mod_a.txt").as_deref(), Some(b"a2-user\r\n".as_slice()));
    assert_eq!(rig.read_bytes("huge.bin").as_deref(), Some(huge_bytes.as_slice()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn item_2_shared_folder_contended_turn_reports_not_covered_scope_in_preview_and_prepare() {
    let rig = RecoveryRig::new_seeded_git("shared-folder-notice", &[("tool_edit.txt", b"v0\n"), ("shared_cmd.txt", b"cmd0\n")]);

    let t1 = rig.begin("s1", "cp-c1").await;
    let t2 = rig.begin("s2", "cp-c2").await;

    // Session s1 makes an own-tool edit while the git folder is shared with s2, and a shell/command
    // edit also lands on `shared_cmd.txt` outside the file tool.
    rig.write_bytes("tool_edit.txt", b"v1\n");
    rig.review
        .record_tool_changes(
            "s1",
            &rig.ws_text,
            vec![CallChange {
                path: plain(&rig.ws.join("tool_edit.txt")),
                new_path: None,
                before: ReviewContent::bytes(b"v0\n".to_vec()),
                after: ReviewContent::bytes(b"v1\n".to_vec()),
            }],
        )
        .await;
    rig.write_bytes("shared_cmd.txt", b"cmd-unrecorded\n");
    rig.review.note_change(Some(&[rig.ws_text.clone()]));

    rig.seal("s1", &t1).await;
    rig.seal("s2", &t2).await;

    let s1_changes = rig.changes("s1", "cp-c1").await;
    assert_eq!(s1_changes["status"], "ready");
    let s1_scopes: Vec<NotCoveredScope> = serde_json::from_value(s1_changes["notCoveredScopes"].clone()).expect("s1 notCoveredScopes");
    assert!(s1_scopes.contains(&NotCoveredScope::SharedFolderCommandChanges), "expected SharedFolderCommandChanges in turn_changes: {s1_scopes:?}");

    let s2_changes = rig.changes("s2", "cp-c2").await;
    assert_eq!(s2_changes["status"], "none");
    let s2_scopes: Vec<NotCoveredScope> = serde_json::from_value(s2_changes["notCoveredScopes"].clone()).expect("s2 notCoveredScopes");
    assert!(s2_scopes.contains(&NotCoveredScope::SharedFolderCommandChanges), "expected SharedFolderCommandChanges on no-edit contended turn: {s2_scopes:?}");

    let s1_cps = vec![UndoToPointCheckpoint { checkpoint_id: "cp-c1".into(), owner_session_id: Some("s1".into()) }];
    let preview = rig
        .review
        .preview_undo_to_point(UndoToPointPreviewRequest { session_id: "s1".into(), worktree_root: Some(rig.ws_text.clone()), checkpoints: s1_cps.clone() })
        .await
        .expect("preview s1");
    assert!(
        preview.not_covered_scopes.contains(&NotCoveredScope::SharedFolderCommandChanges),
        "preview must report SharedFolderCommandChanges: {:?}",
        preview.not_covered_scopes
    );
    let tool_file = preview.checkpoints[0].files.iter().find(|f| f.path == "tool_edit.txt").expect("tool_edit.txt");
    assert_eq!(tool_file.state, UndoPreviewFileState::Revertable);
    assert!(!preview.checkpoints[0].files.iter().any(|f| f.path == "shared_cmd.txt"), "unrecorded shell edit must not be fabricated in preview");

    let prepared = rig
        .review
        .prepare_undo_to_point(UndoToPointPrepareRequest {
            operation_id: "op-shared-folder".into(),
            session_id: "s1".into(),
            worktree_root: Some(rig.ws_text.clone()),
            checkpoints: s1_cps,
            force_all_modified: false,
            force_paths: Vec::new(),
        })
        .await
        .expect("prepare s1");
    assert!(
        prepared.not_covered_scopes.contains(&NotCoveredScope::SharedFolderCommandChanges),
        "prepare must propagate SharedFolderCommandChanges: {:?}",
        prepared.not_covered_scopes
    );
    rig.review.install_undo_to_point("s1", "op-shared-folder").await.expect("install s1");
    let rec = rig.review.reclaim_undo_to_point("s1", "op-shared-folder", UndoReclaimTarget::Committed).await.expect("reclaim s1");
    assert!(rec.workspace_verified);
    assert_eq!(rig.read_bytes("tool_edit.txt").as_deref(), Some(b"v0\n".as_slice()));
    assert_eq!(rig.read_bytes("shared_cmd.txt").as_deref(), Some(b"cmd-unrecorded\n".as_slice()));

    let s2_preview = rig
        .review
        .preview_undo_to_point(UndoToPointPreviewRequest {
            session_id: "s2".into(),
            worktree_root: Some(rig.ws_text.clone()),
            checkpoints: vec![UndoToPointCheckpoint { checkpoint_id: "cp-c2".into(), owner_session_id: Some("s2".into()) }],
        })
        .await
        .expect("preview s2");
    assert!(
        s2_preview.not_covered_scopes.contains(&NotCoveredScope::SharedFolderCommandChanges),
        "no-edit contended preview must still report SharedFolderCommandChanges: {:?}",
        s2_preview.not_covered_scopes
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn item_3_failed_seal_write_surfaces_unknown_state_until_retry_succeeds() {
    let rig = RecoveryRig::new_seeded_git("seal-write-unknown", &[("f.txt", b"v0\n")]);

    let t1 = rig.begin("s1", "cp-fail-1").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("f.txt", b"v1\n");

    rig.review
        .set_recovery_test_hooks(Some(Arc::new(RecoveryTestHooks { fail_next_seal_upsert: std::sync::atomic::AtomicBool::new(true), ..Default::default() })));
    rig.seal("s1", &t1).await;

    // Before retry: turn_changes surfaces unknown state (never silently missing/none).
    let failed_changes = rig.changes("s1", "cp-fail-1").await;
    assert_eq!(failed_changes["status"], "ready", "{failed_changes:?}");
    assert_eq!(failed_changes["reason"], super::patch::CHANGE_STATE_UNKNOWN_REASON, "{failed_changes:?}");

    let cps1 = vec![UndoToPointCheckpoint { checkpoint_id: "cp-fail-1".into(), owner_session_id: Some("s1".into()) }];
    let preview_failed = rig
        .review
        .preview_undo_to_point(UndoToPointPreviewRequest { session_id: "s1".into(), worktree_root: Some(rig.ws_text.clone()), checkpoints: cps1.clone() })
        .await
        .expect("preview while unknown");
    assert_eq!(preview_failed.checkpoints[0].status, "unknown", "{preview_failed:?}");
    assert_eq!(preview_failed.checkpoints[0].turn_reason, Some(UndoToPointRefusalReason::ReviewStateUnknown));
    assert!(
        preview_failed.refusals.iter().any(|r| r.path.is_none() && r.reason == UndoToPointRefusalReason::ReviewStateUnknown),
        "expected whole-op ReviewStateUnknown refusal: {:?}",
        preview_failed.refusals
    );

    let err = rig
        .review
        .prepare_undo_to_point(UndoToPointPrepareRequest {
            operation_id: "op-unknown-1".into(),
            session_id: "s1".into(),
            worktree_root: Some(rig.ws_text.clone()),
            checkpoints: cps1.clone(),
            force_all_modified: false,
            force_paths: Vec::new(),
        })
        .await
        .expect_err("prepare must refuse unknown-state checkpoint");
    match err {
        mixdog_core_api::turn_review::UndoToPointError::Refused { refusals } => {
            assert!(
                refusals.iter().any(|r| r.path.is_none() && r.reason == UndoToPointRefusalReason::ReviewStateUnknown),
                "prepare refusal must be ReviewStateUnknown, not RecordMissingOrEvicted: {refusals:?}"
            );
        }
        other => panic!("expected Refused(ReviewStateUnknown), got {other:?}"),
    }

    // Retrying publication clears unknown state and restores normal preview/undo.
    assert!(rig.review.complete_turn("s1", None).await, "retry complete_turn must succeed");
    let retried_changes = rig.changes("s1", "cp-fail-1").await;
    assert_eq!(retried_changes["status"], "ready");
    assert!(retried_changes.get("reason").is_none(), "unknown reason must clear after retry: {retried_changes:?}");
    let preview_ok = rig
        .review
        .preview_undo_to_point(UndoToPointPreviewRequest { session_id: "s1".into(), worktree_root: Some(rig.ws_text.clone()), checkpoints: cps1 })
        .await
        .expect("preview after retry");
    assert_eq!(preview_ok.checkpoints[0].status, "ready");
    assert!(preview_ok.refusals.is_empty(), "{:?}", preview_ok.refusals);
    assert_eq!(preview_ok.checkpoints[0].files.iter().find(|f| f.path == "f.txt").expect("f.txt").state, UndoPreviewFileState::Revertable);

    // If a later turn replaces the failed tracker and the prior-turn retry also fails, the failed checkpoint stays unknown.
    let t2 = rig.begin("s1", "cp-fail-2").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("f.txt", b"v2\n");
    let t2_tracker = rig.review.inner.tracker_of("s1").expect("t2 tracker");
    rig.review
        .set_recovery_test_hooks(Some(Arc::new(RecoveryTestHooks { fail_next_seal_upsert: std::sync::atomic::AtomicBool::new(true), ..Default::default() })));
    rig.seal("s1", &t2).await;

    rig.review
        .set_recovery_test_hooks(Some(Arc::new(RecoveryTestHooks { fail_next_seal_upsert: std::sync::atomic::AtomicBool::new(true), ..Default::default() })));
    let t3 = rig.begin("s1", "cp-after").await;
    if let Some(freezing) = t2_tracker.freezing() {
        let mut done = freezing.done;
        done.wait_for(|d| *d).await.expect("seal_prior watch closed");
    }
    rig.seal("s1", &t3).await;

    let orphaned_changes = rig.changes("s1", "cp-fail-2").await;
    assert_eq!(orphaned_changes["status"], "ready");
    assert_eq!(orphaned_changes["reason"], super::patch::CHANGE_STATE_UNKNOWN_REASON);
    let cps2 = vec![
        UndoToPointCheckpoint { checkpoint_id: "cp-after".into(), owner_session_id: Some("s1".into()) },
        UndoToPointCheckpoint { checkpoint_id: "cp-fail-2".into(), owner_session_id: Some("s1".into()) },
    ];
    let preview_orphaned = rig
        .review
        .preview_undo_to_point(UndoToPointPreviewRequest { session_id: "s1".into(), worktree_root: Some(rig.ws_text.clone()), checkpoints: cps2 })
        .await
        .expect("preview orphaned unknown");
    let cp_fail_2 = preview_orphaned.checkpoints.iter().find(|c| c.checkpoint_id == "cp-fail-2").expect("cp-fail-2");
    assert_eq!(cp_fail_2.status, "unknown");
    assert!(preview_orphaned.refusals.iter().any(|r| r.checkpoint_id == "cp-fail-2" && r.reason == UndoToPointRefusalReason::ReviewStateUnknown));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn finding_c_card_undo_restores_user_deleted_files_by_default_while_hand_edited_stay_untouched() {
    let rig = RecoveryRig::new_seeded_git("finding-c-card", &[("mod_del.txt", b"md0\n"), ("hand.txt", b"h0\n"), ("del_rec.txt", b"dr0\n")]);

    let t1 = rig.begin("s1", "cp-c-card").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("mod_del.txt", b"md1\n");
    rig.write_bytes("created_del.txt", b"cd1\n");
    rig.write_bytes("hand.txt", b"h1\n");
    std::fs::remove_file(rig.ws.join("del_rec.txt")).unwrap();
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &t1).await;

    // User deletes mod_del.txt & created_del.txt, hand-edits hand.txt, recreates del_rec.txt.
    std::fs::remove_file(rig.ws.join("mod_del.txt")).unwrap();
    std::fs::remove_file(rig.ws.join("created_del.txt")).unwrap();
    rig.write_bytes("hand.txt", b"h-user\n");
    rig.write_bytes("del_rec.txt", b"dr-user\n");

    let rev = rig.changes("s1", "cp-c-card").await["revision"].as_f64().unwrap();
    let undone = rig.review.revert_turn_changes("s1", "cp-c-card", None, rev).await.expect("card undo");
    let res = parse_undo_result(&undone);
    assert_eq!(res.status, TurnUndoSummaryStatus::Partial, "{res:?}");
    assert_eq!(find_outcome(&res, "mod_del.txt").status, TurnUndoPathStatus::RestoredInPlace);
    assert_eq!(find_outcome(&res, "created_del.txt").status, TurnUndoPathStatus::RestoredInPlace);
    assert_eq!(find_outcome(&res, "hand.txt").status, TurnUndoPathStatus::LeftUntouchedChangedAfterTurn);
    assert_eq!(find_outcome(&res, "del_rec.txt").status, TurnUndoPathStatus::LeftUntouchedChangedAfterTurn);

    assert_eq!(rig.read_bytes("mod_del.txt").as_deref(), Some(b"md0\n".as_slice()));
    assert_eq!(rig.read_bytes("created_del.txt"), None);
    assert_eq!(rig.read_bytes("hand.txt").as_deref(), Some(b"h-user\n".as_slice()));
    assert_eq!(rig.read_bytes("del_rec.txt").as_deref(), Some(b"dr-user\n".as_slice()));

    // Reapply restores user's pre-undo absence for mod_del.txt and keeps created_del.txt absent.
    let rev2 = undone["revision"].as_f64().unwrap();
    let reapplied = rig.review.reapply_turn_changes("s1", "cp-c-card", None, rev2).await.expect("reapply");
    let rres = parse_undo_result(&reapplied);
    assert_eq!(find_outcome(&rres, "mod_del.txt").status, TurnUndoPathStatus::RestoredInPlace);
    assert_eq!(find_outcome(&rres, "created_del.txt").status, TurnUndoPathStatus::RestoredInPlace);
    assert_eq!(rig.read_bytes("mod_del.txt"), None);
    assert_eq!(rig.read_bytes("created_del.txt"), None);
    assert_eq!(rig.read_bytes("hand.txt").as_deref(), Some(b"h-user\n".as_slice()));
    assert_eq!(rig.read_bytes("del_rec.txt").as_deref(), Some(b"dr-user\n".as_slice()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn item_4_session_recovery_budget_evicts_oldest_turns_instead_of_starving_newer_turns() {
    let rig = RecoveryRig::new_git();
    let old_tracked_bytes = vec![b'T'; 200];
    rig.write_bytes("old_tracked.txt", &old_tracked_bytes);
    rig.commit_all();

    rig.review.set_recovery_test_hooks(Some(Arc::new(RecoveryTestHooks {
        budget_override: Some(RecoveryBudgetOverride {
            max_file_bytes: Some(2048),
            max_turn_bytes: Some(1024),
            max_turn_paths: Some(32),
            max_session_bytes: Some(1024),
        }),
        ..Default::default()
    })));

    // Turn 1: fills 900 / 1024 bytes of the session recovery blob cap (700 untracked + 200 tracked).
    let old_untracked = vec![b'1'; 700];
    let old_untracked_sha = super::recovery_fs::sha256_hex(&old_untracked);
    rig.write_bytes("old_untracked.txt", &old_untracked);
    let t1 = rig.begin("s1", "cp-starve-1").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("old_untracked.txt", b"turn1-after\n");
    std::fs::remove_file(rig.ws.join("old_tracked.txt")).unwrap();
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &t1).await;

    let blobs_dir = recovery_blobs_dir(rig.review.store().root());
    assert!(blobs_dir.join(&old_untracked_sha).is_file(), "Turn 1 blob must be stored initially");

    // Turn 2: needs 700 bytes — exceeds 1024 cumulative session cap. Newest turn must NOT starve;
    // Turn 1's blobs must be evicted and GC'd so Turn 2 captures cleanly and stays within 1024 bytes.
    let mid_untracked = vec![b'2'; 700];
    let mid_untracked_sha = super::recovery_fs::sha256_hex(&mid_untracked);
    rig.write_bytes("mid_untracked.txt", &mid_untracked);
    let t2 = rig.begin("s1", "cp-starve-2").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("mid_untracked.txt", b"turn2-after\n");
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &t2).await;

    assert!(blobs_dir.join(&mid_untracked_sha).is_file(), "Turn 2 blob must be stored (newest wins)");
    assert!(!blobs_dir.join(&old_untracked_sha).exists(), "Turn 1 evicted blob must be unlinked by GC");
    assert!(
        rig.review.store().session_recovery_blob_bytes("s1").await <= 1024,
        "session recovery bytes must stay within 1024: {}",
        rig.review.store().session_recovery_blob_bytes("s1").await
    );

    // Turn 2 undoes cleanly!
    let rev2 = rig.changes("s1", "cp-starve-2").await["revision"].as_f64().unwrap();
    let undone2 = rig.review.revert_turn_changes("s1", "cp-starve-2", None, rev2).await.expect("undo Turn 2");
    let res2 = parse_undo_result(&undone2);
    assert_eq!(res2.status, TurnUndoSummaryStatus::Complete, "Turn 2 must not be starved: {res2:?}");
    assert_eq!(find_outcome(&res2, "mid_untracked.txt").status, TurnUndoPathStatus::RestoredInPlace);
    assert_eq!(rig.read_bytes("mid_untracked.txt").as_deref(), Some(mid_untracked.as_slice()));

    // Turn 1's untracked file honestly reports BudgetExceeded after eviction, while Turn 1's clean
    // tracked file still restores via UserRepoGitFallback.
    let rev1 = rig.changes("s1", "cp-starve-1").await["revision"].as_f64().unwrap();
    let undone1 = rig.review.revert_turn_changes("s1", "cp-starve-1", None, rev1).await.expect("undo Turn 1");
    let res1 = parse_undo_result(&undone1);
    let old_u = find_outcome(&res1, "old_untracked.txt");
    assert_eq!(old_u.status, TurnUndoPathStatus::NotCaptured);
    assert_eq!(old_u.excluded_reason, Some(RecoveryExcludedReason::BudgetExceeded));
    let old_t = find_outcome(&res1, "old_tracked.txt");
    assert_eq!(old_t.status, TurnUndoPathStatus::RestoredInPlace);
    assert_eq!(old_t.exactness, Some(RecoveryExactness::UserRepoGitFallback));
    assert_eq!(rig.read_bytes("old_tracked.txt").as_deref(), Some(old_tracked_bytes.as_slice()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn item_4_raised_default_recovery_limits_capture_and_undo_above_old_2mib_cap() {
    // Verify a 3 MiB untracked file (above the old 2 MiB cap) is captured and undone cleanly by default.
    let rig = RecoveryRig::new_git();
    rig.write_bytes("base.txt", b"base\n");
    rig.commit_all();

    let three_mib = vec![b'M'; 3 * 1024 * 1024];
    rig.write_bytes("medium_untracked.bin", &three_mib);

    let t1 = rig.begin("s1", "cp-3mib").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("medium_untracked.bin", b"overwritten-by-turn\n");
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &t1).await;

    let rev = rig.changes("s1", "cp-3mib").await["revision"].as_f64().unwrap();
    let undone = rig.review.revert_turn_changes("s1", "cp-3mib", None, rev).await.expect("undo 3 MiB file");
    let res = parse_undo_result(&undone);
    assert_eq!(res.status, TurnUndoSummaryStatus::Complete, "{res:?}");
    assert_eq!(find_outcome(&res, "medium_untracked.bin").status, TurnUndoPathStatus::RestoredInPlace);
    assert_eq!(rig.read_bytes("medium_untracked.bin").as_deref(), Some(three_mib.as_slice()));
}

// ── Case-only renames ───────────────────────────────────────────────────────
// On a volume that folds case, the shadow diff records a content-preserving `bar.txt` ->
// `Bar.txt` rename as a lone `A Bar.txt`; Undo must never delete that file as if the turn had
// created it. On a case-sensitive volume the rename is a plain rename and Undo reverts it.

/// Seals one shell-only turn that renames the committed `bar.txt` to `Bar.txt` (same bytes) and
/// creates `new.txt`; true when the workspace volume folds case (`bar.txt` still resolves).
async fn seal_case_only_rename_turn(rig: &RecoveryRig, checkpoint: &str) -> bool {
    rig.write_bytes("bar.txt", b"user bytes\n");
    rig.commit_all();
    let token = rig.begin("s1", checkpoint).await;
    rig.wait_start_capture_done("s1").await;
    std::fs::rename(rig.ws.join("bar.txt"), rig.ws.join("Bar.txt")).unwrap();
    rig.write_bytes("new.txt", b"created by the turn\n");
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &token).await;
    rig.ws.join("bar.txt").exists()
}

async fn undo_all(rig: &RecoveryRig, checkpoint: &str) -> TurnUndoResult {
    let rev = rig.changes("s1", checkpoint).await["revision"].as_f64().unwrap();
    parse_undo_result(&rig.review.revert_turn_changes("s1", checkpoint, None, rev).await.expect("undo"))
}

/// The outcome of undoing a case-only rename sealed by `seal_case_only_rename_turn`.
fn assert_case_only_rename_undo(rig: &RecoveryRig, folds: bool, res: &TurnUndoResult) {
    if folds {
        let kept = find_outcome(res, "Bar.txt");
        assert_eq!(kept.status, TurnUndoPathStatus::LeftUntouchedConflict, "{res:?}");
        assert!(kept.detail.is_some(), "the refusal says why: {res:?}");
        assert_eq!(rig.read_bytes("Bar.txt").as_deref(), Some(b"user bytes\n".as_slice()));
    } else {
        assert_eq!(res.status, TurnUndoSummaryStatus::Complete, "a case-sensitive volume sees no refusal: {res:?}");
        assert_eq!(rig.read_bytes("bar.txt").as_deref(), Some(b"user bytes\n".as_slice()));
        assert!(!rig.ws.join("Bar.txt").exists());
    }
    assert!(!rig.ws.join("new.txt").exists(), "a file the turn created is still removed: {res:?}");
}

#[test]
fn live_case_alias_asks_the_folder_where_the_spellings_differ() {
    use super::recovery_fs::live_case_alias;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("sub")).unwrap();
    std::fs::write(root.join("sub").join("Bar.txt"), b"user\n").unwrap();
    if root.join("sub").join("bar.txt").exists() {
        assert!(live_case_alias(root, "sub/Bar.txt", "sub/bar.txt").is_some(), "a folding folder names one file by both spellings");
        assert!(live_case_alias(root, "Sub/Bar.txt", "sub/Bar.txt").is_some(), "the root lists only `sub`, which `Sub` resolves to");
    } else {
        assert!(live_case_alias(root, "sub/Bar.txt", "sub/bar.txt").is_none(), "the other spelling names nothing");
        std::fs::write(root.join("sub").join("bar.txt"), b"distinct\n").unwrap();
        assert!(live_case_alias(root, "sub/Bar.txt", "sub/bar.txt").is_none(), "two separate entries are two files");
    }
    assert!(live_case_alias(root, "sub/Gone.txt", "sub/gone.txt").is_none(), "nothing to lose when the other spelling is gone");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn undo_removes_a_new_file_beside_a_distinct_other_spelling_in_a_case_sensitive_folder() {
    let rig = RecoveryRig::new_git();
    rig.write_bytes("bar.txt", b"user bytes\n");
    rig.commit_all();
    if rig.ws.join("BAR.TXT").exists() {
        // A folder that folds case cannot hold both spellings as separate files.
        return;
    }
    let token = rig.begin("s1", "cp-case-distinct").await;
    rig.wait_start_capture_done("s1").await;
    rig.write_bytes("Bar.txt", b"a new, separate file\n");
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &token).await;

    let res = undo_all(&rig, "cp-case-distinct").await;
    assert_eq!(res.status, TurnUndoSummaryStatus::Complete, "{res:?}");
    assert!(!rig.ws.join("Bar.txt").exists());
    assert_eq!(rig.read_bytes("bar.txt").as_deref(), Some(b"user bytes\n".as_slice()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn undo_keeps_a_file_the_turn_renamed_by_case_only() {
    let rig = RecoveryRig::new_git();
    let folds = seal_case_only_rename_turn(&rig, "cp-case").await;
    let res = undo_all(&rig, "cp-case").await;
    assert_case_only_rename_undo(&rig, folds, &res);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn composer_undo_reports_a_case_only_renamed_file_left_untouched() {
    let rig = RecoveryRig::new_git();
    let folds = seal_case_only_rename_turn(&rig, "cp-case-composer").await;
    let reply = rig.review.revert_turn_review(&rig.ws_text, "s1", "cp-case-composer").await.expect("composer undo");
    assert_case_only_rename_undo(&rig, folds, &parse_undo_result(&reply));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn undo_keeps_a_case_only_renamed_file_in_a_record_sealed_before_the_check() {
    let rig = RecoveryRig::new_git();
    let folds = seal_case_only_rename_turn(&rig, "cp-case-old").await;
    let mut record = rig.review.store().load_turn_change_record("s1", "cp-case-old").await.expect("record");
    let paths = record.get_mut("recovery").and_then(|r| r.get_mut("paths")).and_then(Value::as_array_mut).expect("recovery paths");
    for path in paths {
        path.as_object_mut().expect("recovery path entry").remove("noStartCaseAlias");
    }
    rig.review.store().upsert_turn_change_record("s1", &record).await.expect("store the record in its shipped shape");

    let res = undo_all(&rig, "cp-case-old").await;
    assert_case_only_rename_undo(&rig, folds, &res);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn undo_keeps_the_files_of_a_directory_the_turn_renamed_by_case_only() {
    let rig = RecoveryRig::new_git();
    rig.write_bytes("dir/a.txt", b"inside\n");
    rig.commit_all();
    let token = rig.begin("s1", "cp-case-dir").await;
    rig.wait_start_capture_done("s1").await;
    std::fs::rename(rig.ws.join("dir"), rig.ws.join("Dir")).unwrap();
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &token).await;
    let folds = rig.ws.join("dir/a.txt").exists();

    let res = undo_all(&rig, "cp-case-dir").await;
    if folds {
        assert_eq!(find_outcome(&res, "Dir/a.txt").status, TurnUndoPathStatus::LeftUntouchedConflict, "{res:?}");
    } else {
        assert_eq!(res.status, TurnUndoSummaryStatus::Complete, "a case-sensitive volume sees no refusal: {res:?}");
        assert!(!rig.ws.join("Dir/a.txt").exists());
    }
    assert_eq!(rig.read_bytes("dir/a.txt").as_deref(), Some(b"inside\n".as_slice()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn undo_to_point_force_does_not_remove_a_case_only_renamed_file() {
    let rig = RecoveryRig::new_git();
    let folds = seal_case_only_rename_turn(&rig, "cp-case-force").await;
    rig.write_bytes("Bar.txt", b"user edit after the turn\n");

    let prepared = rig
        .review
        .prepare_undo_to_point(UndoToPointPrepareRequest {
            operation_id: "op-case-force".into(),
            session_id: "s1".into(),
            worktree_root: Some(rig.ws_text.clone()),
            checkpoints: vec![UndoToPointCheckpoint { checkpoint_id: "cp-case-force".into(), owner_session_id: Some("s1".into()) }],
            force_all_modified: true,
            force_paths: vec!["Bar.txt".into()],
        })
        .await
        .expect("prepare");
    if folds {
        assert!(!prepared.affected_paths.iter().any(|p| p.eq_ignore_ascii_case("bar.txt")), "{prepared:?}");
    } else {
        assert!(prepared.affected_paths.contains(&"Bar.txt".to_owned()), "a case-sensitive volume sees no refusal: {prepared:?}");
    }
    rig.review.install_undo_to_point("s1", "op-case-force").await.expect("install");
    if folds {
        assert_eq!(rig.read_bytes("Bar.txt").as_deref(), Some(b"user edit after the turn\n".as_slice()));
    } else {
        assert_eq!(rig.read_bytes("bar.txt").as_deref(), Some(b"user bytes\n".as_slice()));
        assert!(!rig.ws.join("Bar.txt").exists());
    }
    assert!(!rig.ws.join("new.txt").exists(), "a file the turn created is still removed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn undo_and_reapply_round_trip_a_rename_to_another_name() {
    let rig = RecoveryRig::new_git();
    rig.write_bytes("old.txt", b"moved bytes\n");
    rig.commit_all();
    let token = rig.begin("s1", "cp-rename").await;
    rig.wait_start_capture_done("s1").await;
    std::fs::rename(rig.ws.join("old.txt"), rig.ws.join("renamed.txt")).unwrap();
    rig.review.note_change(Some(&[rig.ws_text.clone()]));
    rig.seal("s1", &token).await;

    let rev = rig.changes("s1", "cp-rename").await["revision"].as_f64().unwrap();
    let undone = rig.review.revert_turn_changes("s1", "cp-rename", None, rev).await.expect("undo");
    assert_eq!(parse_undo_result(&undone).status, TurnUndoSummaryStatus::Complete, "{undone:?}");
    assert_eq!(rig.read_bytes("old.txt").as_deref(), Some(b"moved bytes\n".as_slice()));
    assert!(!rig.ws.join("renamed.txt").exists());

    let reapplied = rig.review.reapply_turn_changes("s1", "cp-rename", None, undone["revision"].as_f64().unwrap()).await.expect("reapply");
    assert_eq!(parse_undo_result(&reapplied).status, TurnUndoSummaryStatus::Complete, "{reapplied:?}");
    assert_eq!(rig.read_bytes("renamed.txt").as_deref(), Some(b"moved bytes\n".as_slice()));
    assert!(!rig.ws.join("old.txt").exists());
}

// ── Git processes of one turn ──────────────────────────────────────────────

struct CountingGit {
    inner: Arc<dyn ReviewGit>,
    calls: std::sync::Mutex<Vec<String>>,
}

impl CountingGit {
    /// The commands run since the last call, one line each.
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }
}

#[async_trait]
impl ReviewGit for CountingGit {
    async fn run_with(&self, cwd: &str, args: &[String], input: Vec<u8>, options: &GitOptions) -> Result<GitRun, String> {
        self.calls.lock().unwrap().push(args.join(" "));
        let mut options = options.clone();
        options.extra_env.extend(super::tests::REPOSITORY_CONFIG_ONLY.map(|(key, value)| (key.to_owned(), value.to_owned())));
        self.inner.run_with(cwd, args, input, &options).await
    }
}

/// A turn resolves its root once at its start, once in the start capture and once at its seal, however many files it changed.
/// Under an explicit `core.autocrlf=false` one attribute query stands in for every checkout-filtered read except that of a
/// file an attribute converts, in a repository with a `.gitattributes` too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_turn_resolves_its_root_once_per_phase_and_reads_filtered_only_what_an_attribute_converts() {
    let mut rig = RecoveryRig::new_seeded_git(
        "git-processes-abc",
        &[(".gitattributes", b"sub/*.txt text eol=crlf\n"), ("a.txt", b"one\n"), ("b.txt", b"two\n"), ("sub/c.txt", b"three\n")],
    );
    let (disk, inner) = (rig.review.inner.disk.clone(), rig.review.inner.git.clone());
    let git = Arc::new(CountingGit { inner, calls: std::sync::Mutex::default() });
    let shadow = Arc::new(ShadowRepos::new(rig.data.join("turn-worktree-snapshots-v1"), git.clone(), disk.clone()));
    rig.review = TurnReview::new(
        super::service::Config::default(),
        mixdog_rt::testing::tokens().cpu_interactive,
        &rig.data,
        disk,
        git.clone(),
        Arc::new(ScmWorktrees::new(shadow)),
        Arc::new(mixdog_scm::worktree::review_bases::CapturedBases::new()),
    );

    let count = |calls: &[String], words: &str| calls.iter().filter(|call| call.contains(words)).count();
    let token = rig.begin("s1", "cp1").await;
    rig.wait_start_capture_done("s1").await;
    let start = git.take();
    assert_eq!(count(&start, "--show-toplevel"), 2, "{start:#?}");

    rig.write_bytes("a.txt", b"1\n");
    std::fs::remove_file(rig.ws.join("b.txt")).unwrap();
    rig.write_bytes("sub/c.txt", b"3\n");
    rig.seal("s1", &token).await;
    let seal = git.take();
    assert_eq!(count(&seal, "--show-toplevel"), 1, "{seal:#?}");
    assert_eq!(count(&seal, "check-attr"), 1, "{seal:#?}");
    let filtered: Vec<&String> = seal.iter().filter(|call| call.contains("cat-file --filters")).collect();
    assert!(matches!(filtered.as_slice(), [only] if only.ends_with(":sub/c.txt")), "{seal:#?}");

    let revision = rig.changes("s1", "cp1").await["revision"].as_f64().unwrap();
    let undone = parse_undo_result(&rig.review.revert_turn_changes("s1", "cp1", None, revision).await.unwrap());
    assert_eq!(undone.status, TurnUndoSummaryStatus::Complete, "{undone:?}");
    assert_eq!(rig.read_bytes("a.txt").as_deref(), Some(b"one\n".as_slice()));
    assert_eq!(rig.read_bytes("b.txt").as_deref(), Some(b"two\n".as_slice()));
}
