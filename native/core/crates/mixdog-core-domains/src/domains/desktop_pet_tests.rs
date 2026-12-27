#![allow(clippy::disallowed_methods, reason = "test setup: files of a scratch data dir and profile are written and read on the test thread")]

use std::sync::Arc;

use mixdog_core_base::support::testing::request;
use mixdog_core_base::support::testing::value;
use serde_json::Value;
use serde_json::json;

use super::*;

// Prefs

#[test]
fn a_missing_or_damaged_file_reads_as_the_default() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(read_prefs(&dir.path().join("none.json")), default_prefs());
    let damaged = dir.path().join("damaged.json");
    std::fs::write(&damaged, "{ not json").unwrap();
    assert_eq!(read_prefs(&damaged), default_prefs());
    let stored = dir.path().join("stored.json");
    std::fs::write(&stored, r#"{"enabled":true,"scale":150}"#).unwrap();
    let prefs = read_prefs(&stored);
    assert!(prefs.enabled);
    assert_eq!(prefs.scale, 150);
}

struct Rig {
    root: tempfile::TempDir,
    service: DesktopPetService,
}

#[tokio::test]
async fn the_profiles_file_is_copied_once_one_way_and_kept() {
    let rig = Rig::new(true);
    std::fs::write(rig.legacy(), r#"{"enabled":true,"scale":150,"alwaysOnTop":true}"#).unwrap();
    let first = rig.read().await;
    assert_eq!(first["enabled"], json!(true));
    assert_eq!(first["scale"], json!(150));
    assert_eq!(first["keepAbove"], json!(false), "an older build's alwaysOnTop is not read");
    assert!(rig.legacy().exists(), "the old file is kept");
    assert!(rig.file().exists(), "the core's copy is made");
    // Idempotent: a second read changes nothing; the profile's file changed later is not read again.
    let copy = std::fs::read(rig.file()).unwrap();
    std::fs::write(rig.legacy(), r#"{"enabled":false}"#).unwrap();
    assert_eq!(rig.read().await, first);
    assert_eq!(std::fs::read(rig.file()).unwrap(), copy);
    // One way: a write reaches the core's file only.
    rig.write(json!({ "enabled": false })).await;
    assert_eq!(std::fs::read_to_string(rig.legacy()).unwrap(), r#"{"enabled":false}"#);
}

#[tokio::test]
async fn an_existing_core_file_is_never_overwritten_by_the_import() {
    let rig = Rig::new(true);
    rig.write(json!({ "enabled": true, "scale": 70 })).await;
    std::fs::write(rig.legacy(), r#"{"enabled":false,"scale":200}"#).unwrap();
    let read = rig.read().await;
    assert_eq!(read["scale"], json!(70));
    assert_eq!(read["enabled"], json!(true));
}

#[tokio::test]
async fn a_damaged_profile_file_is_copied_and_reads_as_the_default() {
    let rig = Rig::new(true);
    std::fs::write(rig.legacy(), "{ nope").unwrap();
    assert_eq!(rig.read().await, serde_json::to_value(default_prefs()).unwrap());
}

impl Rig {
    fn new(profile: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        for dir in ["data", "profile"] {
            std::fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        let named = profile.then(|| root.path().join("profile"));
        let service = DesktopPetService::new(root.path().join("data"), Arc::new(move || named.clone()), Arc::new(|_| {}), &mixdog_rt::testing::tokens());
        Self { root, service }
    }

    fn file(&self) -> std::path::PathBuf {
        self.root.path().join("data").join(STATE_FILE)
    }

    fn legacy(&self) -> std::path::PathBuf {
        self.root.path().join("profile").join(LEGACY_FILE)
    }

    async fn read(&self) -> Value {
        value(&self.service, request("desktopPet/state/read", json!({}), None)).await.unwrap()
    }

    async fn write(&self, prefs: Value) -> Value {
        value(&self.service, request("desktopPet/state/write", json!({ "prefs": prefs }), None)).await.unwrap()
    }
}
