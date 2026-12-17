#![allow(clippy::disallowed_methods, reason = "test setup: reads and hand-edits the config file on the test thread")]
use super::*;
use std::time::{Duration, Instant};

// On a marked runtime, as the other composed tests outside the runner: on the macOS runner this test was killed after 60 s with
// nothing said past the composition (release gate run 44959677392), so neither its body's steps nor its runtime's end were placed.
#[test]
fn a_hand_edit_of_the_config_file_reaches_the_composed_core() {
    crate::compose_test_support::on_marked_runtime(the_hand_edit_reaches_the_core());
}

async fn the_hand_edit_reaches_the_core() {
    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let stop = mixdog_rt::CancellationToken::new();
    let core = mixdog_rt::time::timeout(
        Duration::from_secs(60),
        compose(
            &tokens,
            tests::config_without_postgres(
                &data,
                dir.path(),
                crate::daemon_log::DaemonLog::new(data.join("daemon.log"), tokens.maintenance_io, stop.clone()),
                stop,
                "the config watch test must not install PostgreSQL",
            ),
        ),
    )
    .await
    .expect("composition did not complete within 60 seconds")
    .unwrap();
    let config = core.real.config.clone();
    let mut changes = config.changes();
    let watch_passes = config.watch_passes();
    // The hand edit, made after the composition returned: what the file holds (startup normally writes it first) plus one key,
    // saved in place as an editor saves it.
    let file = crate::compose_flip::config_file(&data);
    let mut doc = match std::fs::read(&file) {
        Ok(bytes) => serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&bytes).unwrap(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => serde_json::Map::new(),
        Err(error) => panic!("reading {}: {error}", file.display()),
    };
    let probe = serde_json::json!("edited by hand");
    doc.insert("watchProbe".into(), probe.clone());
    let rev_before = config.revision();
    let changes_before = *changes.borrow();
    let passes_before = *watch_passes.borrow();
    let armed = Instant::now();
    // Process-global probe: matches any FolderWatcher in the process, not specifically ConfigWatcher.
    mixdog_workspace::watcher::await_backend_event(&file);
    std::fs::write(&file, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
    let edited = Instant::now();
    eprintln!("[config-watch] the file is edited; the wait for its adoption begins");
    let adopted = mixdog_rt::time::timeout(Duration::from_secs(30), async {
        while config.get("watchProbe").as_ref() != Some(&probe) {
            changes.changed().await.expect("the config outlives the wait");
        }
    })
    .await;
    let failure = adopted.is_err().then(|| {
        let disk_probe = match std::fs::read(&file) {
            Ok(bytes) => match serde_json::from_slice::<serde_json::Value>(&bytes) {
                Ok(value) if value.get("watchProbe") == Some(&probe) => "matches",
                Ok(_) => "mismatch",
                Err(_) => "invalid-json",
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => "missing",
            Err(_) => "read-error",
        };
        let since = |at: Option<Instant>| at.map(|t| t.saturating_duration_since(armed));
        let detail = format!(
            "same_path={} disk_probe={disk_probe} rev={rev_before}->{} changes={changes_before}->{} watch_passes={passes_before}->{} any_watcher(not_instance_specific): told={:?} took={:?} batch_flushed={:?}",
            file == config.path(),
            config.revision(),
            *changes.borrow(),
            *watch_passes.borrow(),
            since(mixdog_workspace::watcher::backend_told()),
            since(mixdog_workspace::watcher::worker_took()),
            since(mixdog_workspace::watcher::batch_pushed()),
        );
        eprintln!("[config-watch] not adopted: {detail}");
        detail
    });
    eprintln!("[config-watch] the wait ended after {:?} (adopted: {}); the stop begins", edited.elapsed(), adopted.is_ok());
    mixdog_rt::time::timeout(Duration::from_secs(30), core.stop("config watch test")).await.expect("the core stopped within 30 seconds");
    eprintln!("[config-watch] the stop ended {:?} after the edit", edited.elapsed());
    assert!(adopted.is_ok(), "the hand edit was not adopted within 30s ({})", failure.as_deref().unwrap_or(""));
}
