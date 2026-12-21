//! End-to-end tests for Antigravity ACP home session cleanup (single-session delete, daemon startup reconcile,
//! partial/failed catalog safety, and `mixdog exec` exclusion + shared-lock protection).
#![allow(clippy::disallowed_methods, reason = "test fixture setup under tempdir only")]

use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use mixdog_core_api::CallContext;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::Reply;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::thread::ThreadDirectory;
use serde_json::Value;
use serde_json::json;

use super::*;

fn antigravity_preset() -> mixdog_acp::preset::AgentPreset {
    mixdog_acp::preset::test_presets().into_iter().find(|preset| preset.id == "antigravity").expect("builtin antigravity preset")
}

fn seed_agent_session(acp_data_dir: &Path, session_id: &str) {
    let home = acp_data_dir.join("homes").join("antigravity");
    let conv = home.join("antigravity-acp").join("conversations");
    let brain = home.join("antigravity-acp").join("brain").join(session_id);
    std::fs::create_dir_all(&conv).expect("conversations dir");
    std::fs::create_dir_all(&brain).expect("brain dir");
    for suffix in [".db", ".db-wal", ".db-shm", ".meta"] {
        std::fs::write(conv.join(format!("{session_id}{suffix}")), b"session-data").expect("conv file");
    }
    std::fs::write(brain.join("note.txt"), b"brain-data").expect("brain file");
}

fn seed_sign_in_and_staging(acp_data_dir: &Path) {
    let agy = acp_data_dir.join("homes").join("antigravity").join("antigravity-acp");
    std::fs::create_dir_all(&agy).expect("antigravity-acp dir");
    std::fs::write(agy.join("settings.json"), b"{}").expect("settings.json");
    std::fs::write(agy.join("acp_token.json"), b"{\"token\":\"kept\"}").expect("acp_token.json");
    let staging = acp_data_dir.join("homes").join("antigravity.login-99999");
    std::fs::create_dir_all(&staging).expect("staging dir");
    std::fs::write(staging.join("pending.json"), b"{}").expect("staging file");
}

fn assert_agent_session_exists(acp_data_dir: &Path, session_id: &str, expected: bool) {
    let home = acp_data_dir.join("homes").join("antigravity");
    let conv = home.join("antigravity-acp").join("conversations");
    let brain = home.join("antigravity-acp").join("brain").join(session_id);
    for suffix in [".db", ".db-wal", ".db-shm", ".meta"] {
        assert_eq!(conv.join(format!("{session_id}{suffix}")).exists(), expected, "conversations/{session_id}{suffix}");
    }
    assert_eq!(brain.exists(), expected, "brain/{session_id}");
}

async fn compose_core(tokens: &LaneTokens, data: &Path, dir: &Path, acp_data_dir: Option<PathBuf>) -> ComposedCore {
    std::fs::create_dir_all(data).expect("create data dir");
    std::fs::create_dir_all(dir).expect("create test dir");
    let stop = mixdog_rt::CancellationToken::new();
    let log = crate::daemon_log::DaemonLog::new(data.join("daemon.log"), tokens.maintenance_io, stop.clone());
    let mut config = tests::config_without_postgres(data, dir, log, stop, "acp session storage tests must not install PostgreSQL");
    config.js_runtime.program = "node".into();
    let mut preset = antigravity_preset();
    if acp_data_dir.is_some() {
        preset.distribution = preset.distribution.without_mutations();
    }
    config.agent_presets = vec![preset];
    config.acp_data_dir = acp_data_dir;
    mixdog_rt::time::timeout(Duration::from_secs(60), compose(tokens, config))
        .await
        .expect("compose timed out")
        .unwrap_or_else(|error| panic!("compose failed: {error}"))
}

async fn stop_core(core: ComposedCore) {
    mixdog_rt::time::timeout(Duration::from_secs(30), core.stop("acp session storage test")).await.expect("core stop timed out");
    core.close_data_files();
}

async fn wait_acp_reconcile(core: &ComposedCore) {
    let mut rx = core.real.acp_storage_reconcile.clone();
    mixdog_rt::time::timeout(Duration::from_secs(30), rx.wait_for(|done| *done))
        .await
        .expect("acp storage reconcile timed out")
        .expect("acp storage reconcile signal dropped");
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("copy dir");
    for entry in std::fs::read_dir(from).expect("read dir to copy") {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            copy_dir(&entry.path(), &target);
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &target).unwrap_or_else(|e| panic!("copy {}: {e}", entry.path().display()));
        }
    }
}

#[test]
fn deleting_a_session_removes_its_named_agent_files_and_keeps_another_sessions() {
    crate::compose_test_support::on_marked_runtime(async {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let acp_data = crate::acp_tools::acp_data_dir(&data);
        let id_a = "11111111-1111-4111-8111-111111111111";
        let id_b = "22222222-2222-4222-8222-222222222222";

        let core = compose_core(&tokens, &data, dir.path(), None).await;
        wait_acp_reconcile(&core).await;
        let header_a = json!({
            "cwd": dir.path().to_string_lossy(),
            "acpSession": { "agent": "antigravity", "sessionId": id_a }
        })
        .as_object()
        .cloned()
        .unwrap();
        let header_b = json!({
            "cwd": dir.path().to_string_lossy(),
            "acpSession": { "agent": "antigravity", "sessionId": id_b }
        })
        .as_object()
        .cloned()
        .unwrap();
        core.real.directory.create_with_id(ThreadId::from("sess_a"), header_a, json!({})).await.expect("create sess_a");
        core.real.directory.create_with_id(ThreadId::from("sess_b"), header_b, json!({})).await.expect("create sess_b");

        seed_sign_in_and_staging(&acp_data);
        seed_agent_session(&acp_data, id_a);
        seed_agent_session(&acp_data, id_b);

        // Hold sess_a's agent process exit until we verify files remain untouched before exit.
        let (exit_token, awaiting_exit) = core.real.acp_agents.test_hold_exiting_own(&ThreadId::from("sess_a"));
        let directory = core.real.directory.clone();
        let delete_task = tokio::spawn(async move {
            directory
                .request(CoreRequest {
                    method: Method("thread/delete"),
                    params: json!({ "threadId": "sess_a", "opId": "op-del-a" }),
                    op: Some(mixdog_core_api::ids::OpId::from("op-del-a")),
                    ctx: CallContext::internal("acp-session-storage-test"),
                })
                .await
        });

        mixdog_rt::time::timeout(Duration::from_secs(15), awaiting_exit.cancelled()).await.expect("delete should await agent process exit");
        assert!(!delete_task.is_finished(), "delete must wait until the agent process exits");
        assert_agent_session_exists(&acp_data, id_a, true);

        // Once the agent process exits, delete finishes and removes sess_a's managed files.
        exit_token.cancel();
        let reply = mixdog_rt::time::timeout(Duration::from_secs(15), delete_task)
            .await
            .expect("delete timed out after process exit")
            .expect("delete task joined")
            .expect("thread/delete succeeds");
        assert!(matches!(reply, Reply::Value(Value::Bool(true))), "expected delete=true, got {reply:?}");

        assert_agent_session_exists(&acp_data, id_a, false);
        assert_agent_session_exists(&acp_data, id_b, true);
        assert!(acp_data.join("homes/antigravity/antigravity-acp/settings.json").exists());
        assert!(acp_data.join("homes/antigravity/antigravity-acp/acp_token.json").exists());
        assert!(acp_data.join("homes/antigravity.login-99999/pending.json").exists());

        stop_core(core).await;
    });
}

#[test]
fn daemon_startup_reconcile_removes_unowned_and_keeps_owned_archived_closed_signin_and_non_uuid() {
    crate::compose_test_support::on_marked_runtime(async {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let acp_data = crate::acp_tools::acp_data_dir(&data);
        let id_active = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        let id_archived = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
        let id_closed = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
        let id_unowned = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";

        {
            let core = compose_core(&tokens, &data, dir.path(), None).await;
            wait_acp_reconcile(&core).await;
            let cwd = dir.path().to_string_lossy().into_owned();
            for (thread, header) in [
                ("sess_active", json!({ "cwd": cwd, "acpSession": { "agent": "antigravity", "sessionId": id_active } })),
                (
                    "sess_archived",
                    json!({ "cwd": cwd, "archivedAt": 1_700_000_000_000_i64, "acpSession": { "agent": "antigravity", "sessionId": id_archived } }),
                ),
                ("sess_closed", json!({ "cwd": cwd, "closed": true, "status": "closed", "acpSession": { "agent": "antigravity", "sessionId": id_closed } })),
            ] {
                core.real.directory.create_with_id(ThreadId::from(thread), header.as_object().cloned().unwrap(), json!({})).await.expect("seed stored session");
            }
            stop_core(core).await;
        }

        seed_sign_in_and_staging(&acp_data);
        for id in [id_active, id_archived, id_closed, id_unowned] {
            seed_agent_session(&acp_data, id);
        }
        let conv = acp_data.join("homes/antigravity/antigravity-acp/conversations");
        let brain = acp_data.join("homes/antigravity/antigravity-acp/brain");
        std::fs::write(conv.join("notes.db"), b"non-uuid").unwrap();
        std::fs::write(conv.join(format!("{id_unowned}.txt")), b"other-ext").unwrap();
        std::fs::create_dir_all(brain.join("not-a-uuid")).unwrap();

        let core = compose_core(&tokens, &data, dir.path(), None).await;
        wait_acp_reconcile(&core).await;

        assert_agent_session_exists(&acp_data, id_unowned, false);
        assert_agent_session_exists(&acp_data, id_active, true);
        assert_agent_session_exists(&acp_data, id_archived, true);
        assert_agent_session_exists(&acp_data, id_closed, true);
        assert!(conv.join("notes.db").exists());
        assert!(conv.join(format!("{id_unowned}.txt")).exists());
        assert!(brain.join("not-a-uuid").exists());
        assert!(acp_data.join("homes/antigravity/antigravity-acp/settings.json").exists());
        assert!(acp_data.join("homes/antigravity/antigravity-acp/acp_token.json").exists());

        stop_core(core).await;
    });
}

#[test]
fn failed_or_partial_catalog_read_removes_nothing() {
    crate::compose_test_support::on_marked_runtime(async {
        let tokens = mixdog_rt::testing::tokens();
        let id_owned = "12121212-1212-4121-8121-121212121212";
        let id_unowned = "34343434-3434-4343-8343-343434343434";

        let seeded = tempfile::tempdir().unwrap();
        {
            let core = compose_core(&tokens, &seeded.path().join("data"), seeded.path(), None).await;
            wait_acp_reconcile(&core).await;
            let cwd = seeded.path().to_string_lossy().into_owned();
            core.real
                .directory
                .create_with_id(
                    ThreadId::from("sess_good"),
                    json!({ "cwd": cwd, "acpSession": { "agent": "antigravity", "sessionId": id_owned } }).as_object().cloned().unwrap(),
                    json!({}),
                )
                .await
                .expect("seed good session");
            core.real
                .directory
                .create_with_id(ThreadId::from("sess_broken"), json!({ "cwd": cwd }).as_object().cloned().unwrap(), json!({}))
                .await
                .expect("seed broken session");
            stop_core(core).await;
        }

        // Boot two copies of the exact same data: once with a corrupted session log (must remove nothing), and once with a
        // readable catalog as a positive control (must remove `id_unowned` while keeping `id_owned`).
        for corrupt_broken in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            copy_dir(seeded.path(), dir.path());
            let data = dir.path().join("data");
            let acp_data = crate::acp_tools::acp_data_dir(&data);

            if corrupt_broken {
                let broken_dir = data.join("sessions").join("sess_broken");
                for entry in std::fs::read_dir(&broken_dir).expect("read broken session dir") {
                    let path = entry.unwrap().path();
                    if path.is_file() {
                        std::fs::write(&path, b"corrupted-not-a-valid-frame").expect("corrupt log");
                    }
                }
            }
            // Drop the index in both cases so the next boot rebuilds from the logs: with `corrupt_broken == true`
            // the rebuild marks `sess_broken` damaged (failing reconcile closed); with `corrupt_broken == false` the
            // rebuild succeeds and reconcile removes `id_unowned`.
            std::fs::remove_dir_all(data.join("index")).expect("remove index dir to force rebuild");

            seed_sign_in_and_staging(&acp_data);
            seed_agent_session(&acp_data, id_owned);
            seed_agent_session(&acp_data, id_unowned);

            let core = compose_core(&tokens, &data, dir.path(), None).await;
            wait_acp_reconcile(&core).await;

            assert_agent_session_exists(&acp_data, id_owned, true);
            assert_agent_session_exists(&acp_data, id_unowned, corrupt_broken);

            stop_core(core).await;
        }
    });
}

#[test]
fn missing_acp_sessions_row_keeps_agent_files_and_backfill_enables_zero_log_open_reconcile() {
    crate::compose_test_support::on_marked_runtime(async {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let acp_data = crate::acp_tools::acp_data_dir(&data);
        let id_owned = "67676767-6767-4676-8676-676767676767";
        let id_unowned_1 = "78787878-7878-4787-8787-787878787878";
        let id_unowned_2 = "89898989-8989-4898-8898-898989898989";

        // 1. Seed two stored sessions; then remove one row from `acp_sessions` and confirm reconcile fails closed
        //    (keeps both owned and unowned files when any session row is missing from `acp_sessions`).
        {
            let core = compose_core(&tokens, &data, dir.path(), None).await;
            wait_acp_reconcile(&core).await;
            let cwd = dir.path().to_string_lossy().into_owned();
            core.real
                .directory
                .create_with_id(
                    ThreadId::from("sess_owned"),
                    json!({ "cwd": cwd, "acpSession": { "agent": "antigravity", "sessionId": id_owned } }).as_object().cloned().unwrap(),
                    json!({}),
                )
                .await
                .expect("seed owned session");
            core.real
                .directory
                .create_with_id(ThreadId::from("sess_plain"), json!({ "cwd": cwd }).as_object().cloned().unwrap(), json!({}))
                .await
                .expect("seed plain session");

            seed_sign_in_and_staging(&acp_data);
            seed_agent_session(&acp_data, id_owned);
            seed_agent_session(&acp_data, id_unowned_1);

            core.real.catalog_index.clear_acp_sessions(Some("sess_owned")).await.expect("clear one acp_sessions row");
            let err = core
                .real
                .acp_agents
                .reconcile_session_storage(|| crate::acp_tools::read_owned_agent_sessions(&core.real.catalog_index))
                .await
                .expect_err("reconcile must fail closed when a session row is missing from acp_sessions");
            assert!(err.contains("incomplete"), "unexpected error: {err}");
            assert_agent_session_exists(&acp_data, id_owned, true);
            assert_agent_session_exists(&acp_data, id_unowned_1, true);

            // Clear all `acp_sessions` rows to simulate a pre-upgrade v21 index before the next boot.
            core.real.catalog_index.clear_acp_sessions(None).await.expect("clear all acp_sessions rows");
            stop_core(core).await;
        }

        // 2. Next boot runs one-time backfill behind serving, populates `acp_sessions`, and reconciles `id_unowned_1`.
        {
            let core = compose_core(&tokens, &data, dir.path(), None).await;
            wait_acp_reconcile(&core).await;
            assert_agent_session_exists(&acp_data, id_owned, true);
            assert_agent_session_exists(&acp_data, id_unowned_1, false);
            stop_core(core).await;
        }

        // 3. Make `sess_owned`'s log unreadable on disk and seed a new unowned entry: if the next boot tried to open
        //    session logs it would fail closed; succeeding while keeping `id_owned` proves reconcile read `acp_sessions`
        //    with zero log opens.
        let owned_dir = data.join("sessions").join("sess_owned");
        for entry in std::fs::read_dir(&owned_dir).expect("read owned session dir") {
            let path = entry.unwrap().path();
            if path.is_file() {
                std::fs::write(&path, b"unreadable-log-must-not-be-opened").expect("overwrite log");
            }
        }
        seed_agent_session(&acp_data, id_unowned_2);

        let core = compose_core(&tokens, &data, dir.path(), None).await;
        wait_acp_reconcile(&core).await;
        assert_agent_session_exists(&acp_data, id_owned, true);
        assert_agent_session_exists(&acp_data, id_unowned_2, false);
        let scanned = crate::acp_tools::backfill_acp_sessions(
            &core.real.catalog_index,
            &mixdog_store::blobs::BlobStore::new(&data),
            &data,
            tokens.maintenance_io,
            &mixdog_rt::CancellationToken::new(),
        )
        .await
        .expect("backfill is a no-op once complete");
        assert_eq!(scanned, 0, "subsequent boots must scan zero logs");
        stop_core(core).await;
    });
}

/// Exec mode never reconciles and holds the storage lock while it runs. A daemon that found the storage busy at its start
/// reconciles once exec has ended, by the idle sweep; a daemon started then does so at its start.
#[test]
fn exec_blocks_a_daemons_reconcile_until_it_ends_and_the_idle_sweep_or_the_next_start_runs_it() {
    use crate::session_sweep::SweepStore;
    crate::compose_test_support::on_marked_runtime(async {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let host_data = dir.path().join("host-data");
        let exec_data = dir.path().join("exec-data");
        let host_acp_data = crate::acp_tools::acp_data_dir(&host_data);
        let id_exec = "56565656-5656-4565-8565-565656565656";

        seed_sign_in_and_staging(&host_acp_data);
        seed_agent_session(&host_acp_data, id_exec);

        // 1. Exec mode borrows `host_acp_data` via `acp_data_dir: Some(...)`: it must never reconcile.
        let exec_core = compose_core(&tokens, &exec_data, &dir.path().join("exec-run"), Some(host_acp_data.clone())).await;
        wait_acp_reconcile(&exec_core).await;
        assert_agent_session_exists(&host_acp_data, id_exec, true);
        assert!(host_acp_data.join("homes/antigravity.login-99999/pending.json").exists());

        // 2. While exec holds its shared OS storage lock, a host daemon starting up skips reconciling this preset.
        let daemon_while_exec = compose_core(&tokens, &host_data, &dir.path().join("daemon-1"), None).await;
        wait_acp_reconcile(&daemon_while_exec).await;
        assert_agent_session_exists(&host_acp_data, id_exec, true);

        // 3. Once exec shuts down and releases its shared OS lock, that daemon's idle sweep reconciles what its start owed.
        stop_core(exec_core).await;
        let sweep = daemon_while_exec.real.sweep_store(&host_data, mixdog_rt::CancellationToken::new());
        // A pass the catalog cannot answer whole (a loaded session's row is incomplete) leaves the reconcile owed too.
        let open = ThreadId::from("sess_open");
        let header = json!({ "cwd": dir.path().to_string_lossy() }).as_object().cloned().unwrap();
        daemon_while_exec.real.directory.create_with_id(open.clone(), header, json!({})).await.expect("create sess_open");
        sweep.reap_agent_storage().await;
        assert_agent_session_exists(&host_acp_data, id_exec, true);
        // A release decides at once, and a thread still finishing its start stays loaded: asked until it has left.
        while daemon_while_exec.real.directory.handle(&open).is_some() {
            daemon_while_exec.real.directory.release(&open).await;
            tokio::task::yield_now().await;
        }
        daemon_while_exec.real.directory.unload_settled(&open).await;
        sweep.reap_agent_storage().await;
        assert_agent_session_exists(&host_acp_data, id_exec, false);
        stop_core(daemon_while_exec).await;

        // 4. With no exec left, the next host daemon cleans up at its start, and keeps the sign-in.
        seed_agent_session(&host_acp_data, id_exec);
        let daemon_after_exec = compose_core(&tokens, &host_data, &dir.path().join("daemon-2"), None).await;
        wait_acp_reconcile(&daemon_after_exec).await;
        assert_agent_session_exists(&host_acp_data, id_exec, false);
        assert!(host_acp_data.join("homes/antigravity/antigravity-acp/settings.json").exists());
        assert!(host_acp_data.join("homes/antigravity/antigravity-acp/acp_token.json").exists());
        stop_core(daemon_after_exec).await;
    });
}
