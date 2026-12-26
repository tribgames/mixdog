#![allow(clippy::disallowed_methods, reason = "test setup under a tempdir, on the test thread")]
use std::time::Duration;

use mixdog_core_api::ids::ThreadId;
use serde_json::json;

use super::*;

/// What deletes stored data ends while the sessions it asks are still there: a stop waits for it before it takes them down.
#[test]
fn a_stop_ends_the_deletions_of_stored_data_before_the_sessions() {
    crate::compose_test_support::on_marked_runtime(async {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let stop = mixdog_rt::CancellationToken::new();
        let log = crate::daemon_log::DaemonLog::new(data.join("daemon.log"), tokens.maintenance_io, stop.clone());
        let config = tests::config_without_postgres(&data, dir.path(), log, stop, "the storage stop test must not install PostgreSQL");
        let core = mixdog_rt::time::timeout(Duration::from_secs(60), compose(&tokens, config)).await.expect("composed in time").unwrap();
        let id = ThreadId::from("sess_open");
        let header = json!({ "cwd": dir.path().to_string_lossy() }).as_object().cloned().unwrap();
        core.real.directory.create_with_id(id.clone(), header, json!({})).await.unwrap();
        assert_eq!(core.real.directory.loaded_ids(), std::slice::from_ref(&id));

        let (directory, work) = (core.real.directory.clone(), core.storage_work().clone());
        let (told, seen) = tokio::sync::oneshot::channel();
        let ends = work.stop.clone();
        work.spawn("storage-stop-test", async move {
            ends.cancelled().await;
            // The item at work ends with what it asks of the sessions.
            mixdog_rt::time::sleep(Duration::from_millis(300)).await;
            told.send(directory.loaded_ids()).unwrap();
        });
        mixdog_rt::time::timeout(Duration::from_secs(60), core.stop("storage stop test")).await.expect("the core stopped in time");
        assert_eq!(seen.await.unwrap(), [id]);
        assert!(core.real.directory.loaded_ids().is_empty());
        core.close_data_files();
    });
}
