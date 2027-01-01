//! The user-data guard seen through the config: every write is snapshotted, and a config that is lost or damaged in a dir that
//! was initialized comes back from the newest complete snapshot.
#![allow(clippy::disallowed_methods, reason = "test setup: lays out and removes the config file on the test thread")]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use mixdog_core_api::mock::MockStatePublisher;
use serde_json::json;

use super::Config;
use super::ConfigLanes;
use crate::user_data::Env;
use crate::user_data::UserData;

fn lanes() -> ConfigLanes {
    let tokens = mixdog_rt::testing::tokens();
    ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io }
}

fn guard(root: &Path) -> Arc<UserData> {
    let mhome = root.join("mhome").to_string_lossy().into_owned();
    let env = Env::new(move |name| (name == "MIXDOG_HOME").then(|| mhome.clone()), Some(root.join("home")));
    let ids = AtomicU64::new(0);
    Arc::new(UserData::new(env, || 1_767_225_600_000, move || format!("00000000-0000-4000-8000-{:012}", ids.fetch_add(1, Ordering::SeqCst) + 1), |_| {}))
}

async fn write_config(root: &Path, set: serde_json::Value) {
    let path = root.join("data").join("mixdog-config.json");
    let config = Config::open_unread(path, Arc::new(MockStatePublisher::default()), lanes(), guard(root));
    let set = set.as_object().unwrap().clone();
    config
        .update(move |doc| {
            for (key, value) in set {
                doc.insert(key, value);
            }
            Ok(())
        })
        .await
        .unwrap();
}

async fn read_config(root: &Path) -> serde_json::Value {
    let path = root.join("data").join("mixdog-config.json");
    let (config, _) = Config::open_guarded(path, Arc::new(MockStatePublisher::default()), lanes(), guard(root)).await.unwrap();
    serde_json::Value::Object((*config.full()).clone())
}

#[tokio::test]
async fn a_written_config_reads_back_through_the_guard() {
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path(), json!({ "agent": { "name": "a" }, "theme": "dark" })).await;
    let read = read_config(dir.path()).await;
    assert_eq!(read["theme"], json!("dark"));
    assert_eq!(read["agent"], json!({ "name": "a" }));
}

#[tokio::test]
async fn a_config_lost_from_an_initialized_dir_is_restored_from_its_newest_backup() {
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path(), json!({ "agent": { "name": "a" }, "theme": "dark" })).await;
    std::fs::remove_file(dir.path().join("data/mixdog-config.json")).unwrap();
    let read = read_config(dir.path()).await;
    assert_eq!(read["theme"], json!("dark"));
}

#[tokio::test]
async fn a_damaged_config_is_restored_the_same_way() {
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path(), json!({ "agent": { "name": "a" }, "theme": "dark" })).await;
    std::fs::write(dir.path().join("data/mixdog-config.json"), "{ not json").unwrap();
    let read = read_config(dir.path()).await;
    assert_eq!(read["theme"], json!("dark"));
}

#[tokio::test]
async fn asking_for_a_backup_leaves_a_damaged_config_where_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data/mixdog-config.json");
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    let open = || Config::open_unread(path.clone(), Arc::new(MockStatePublisher::default()), lanes(), guard(dir.path()));
    std::fs::write(&path, "{ not json").unwrap();
    assert!(!open().has_restorable_backup().await.unwrap());
    write_config(dir.path(), json!({ "agent": { "name": "a" }, "theme": "dark" })).await;
    std::fs::write(&path, "{ not json").unwrap();
    assert!(open().has_restorable_backup().await.unwrap());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
}

/// A repair with nothing to restore leaves the damaged file where it is and the running document as it was.
#[tokio::test(flavor = "multi_thread")]
async fn restoring_without_a_backup_touches_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data/mixdog-config.json");
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    std::fs::write(&path, r#"{"theme":"dark"}"#).unwrap();
    let env = Env::new(|name| (name == "MIXDOG_SKIP_USER_DATA_BACKUP").then(|| "1".to_owned()), Some(dir.path().join("home")));
    let user_data = Arc::new(UserData::new(env, || 0, String::new, |_| {}));
    let (config, _) = Config::open_guarded(&path, Arc::new(MockStatePublisher::default()), lanes(), user_data).await.unwrap();
    std::fs::write(&path, "{ not json").unwrap();
    assert!(!config.restore_from_backup().await.unwrap());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
    assert_eq!(config.full().get("theme"), Some(&json!("dark")));
}

/// A writer holding the file's lock delays the restore; it never leaves the file unrestored.
#[tokio::test(flavor = "multi_thread")]
async fn restoring_waits_for_the_writer_that_holds_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data/mixdog-config.json");
    write_config(dir.path(), json!({ "agent": { "name": "a" }, "theme": "dark" })).await;
    let (config, _) = Config::open_guarded(&path, Arc::new(MockStatePublisher::default()), lanes(), guard(dir.path())).await.unwrap();
    std::fs::write(&path, "{ not json").unwrap();
    let lock = dir.path().join("data/mixdog-config.json.lock");
    std::fs::write(&lock, format!("{} 1 other-token\n", std::process::id())).unwrap();
    let released = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        std::fs::remove_file(lock).unwrap();
    });
    assert!(config.restore_from_backup().await.unwrap());
    released.join().unwrap();
    let file: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(file["theme"], json!("dark"));
}

#[tokio::test]
async fn a_dir_that_was_never_initialized_opens_as_an_empty_config() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    let read = read_config(dir.path()).await;
    assert!(read.as_object().unwrap().get("theme").is_none());
}
