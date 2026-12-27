//! The device store: credential rules, registration, revocation, debounced activity writes, persistence failures and the devices file format. Time is the virtual clock of tokio's paused test runtime.

use std::path::{Path, PathBuf};

use base64::Engine;
use mixdog_relay::store::{DeviceStore, ProfileInput, client_token_usable, leg_credentials_usable, read_device_credentials, registrable_device_id};
use mixdog_testkit as testkit;
use serde_json::{Value, json};

const SECRET: &str = "0123456789abcdef";
const TOKEN: &str = "fedcba9876543210";
const DEVICE: &str = "6f1d3c2e-8a4b-4c5d-9e7f-0a1b2c3d4e5f";
const HASH_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const HASH_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const HASH_C: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

fn devices_file(dir: &Path) -> PathBuf {
    dir.join("devices.json")
}

fn parsed(dir: &Path) -> Value {
    mixdog_relay::js::parse(&testkit::read_string(devices_file(dir))).expect("devices.json is JSON")
}

/// Makes the next write of a store opened on `dir` fail: a file stands where the data directory was.
fn block_writes(dir: &Path) {
    testkit::remove_dir_all(dir);
    testkit::write(dir, "not a directory");
}

fn uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn hex64() -> String {
    "0123456789abcdef".repeat(4)
}

// ---- readDeviceCredentials, registrableDeviceId, the leg checks ----

fn basic(text: &str) -> String {
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(text))
}

#[test]
fn device_authentication_accepts_headers_and_never_a_url() {
    let credentials = read_device_credentials(Some(&basic("header-device:header-secret")));
    assert_eq!((credentials.device_id.as_str(), credentials.secret.as_str()), ("header-device", "header-secret"));
    // No header: the query string of the upgrade is never read for credentials.
    assert_eq!(read_device_credentials(None), Default::default());
}

#[test]
fn a_basic_header_is_split_at_the_first_colon_of_the_decoded_text() {
    let split = read_device_credentials(Some(&basic("id:se:cret")));
    assert_eq!((split.device_id.as_str(), split.secret.as_str()), ("id", "se:cret"));
    let lower = read_device_credentials(Some(&basic("id:secret").replacen("Basic", "bAsIc", 1)));
    assert_eq!(lower.device_id, "id");
    let tabs = read_device_credentials(Some(&format!("Basic \t {}", base64::engine::general_purpose::STANDARD.encode("id:secret"))));
    assert_eq!(tabs.secret, "secret");
    // Buffer.from reads unpadded base64: "a:" is YTo=.
    let unpadded = read_device_credentials(Some("Basic YTo"));
    assert_eq!((unpadded.device_id.as_str(), unpadded.secret.as_str()), ("a", ""));
    for refused in [
        basic(":secret"),
        basic("no-colon"),
        "Bearer abc".to_owned(),
        "Basic".to_owned(),
        "Basic ".to_owned(),
        "Basic YTo===".to_owned(),
        "Basic YT o".to_owned(),
        "BasicYTo=".to_owned(),
        String::new(),
    ] {
        assert_eq!(read_device_credentials(Some(&refused)), Default::default(), "{refused:?}");
    }
}

#[test]
fn registrable_ids_are_uuids_or_long_hex_and_the_leg_checks_count_utf16_units() {
    assert!(!registrable_device_id(""));
    assert!(!registrable_device_id("00000001"));
    assert!(!registrable_device_id("0123456789abcdef"));
    assert!(registrable_device_id(&uuid()));
    assert!(!registrable_device_id("12345678-abcd-4321-abcd-1234567890a"));
    assert!(!registrable_device_id("12345678-ABCD-4321-abcd-1234567890ab"));
    assert!(registrable_device_id(&hex64()));
    assert!(!registrable_device_id(&hex64().to_uppercase()));
    assert!(!registrable_device_id(&"a".repeat(31)));
    assert!(registrable_device_id(&"a".repeat(32)));
    assert!(!registrable_device_id(&"a".repeat(65)));
    assert!(!registrable_device_id(&"a".repeat(80)));
    assert!(leg_credentials_usable("abcdef12", SECRET));
    assert!(!leg_credentials_usable("nope", SECRET));
    assert!(!leg_credentials_usable("abcdef12", "short"));
    assert!(!leg_credentials_usable("abcdef12", "0123456789abcde"));
    // Eight emoji are sixteen UTF-16 units.
    assert!(leg_credentials_usable("abcdef12", &"\u{1F600}".repeat(8)));
    assert!(!leg_credentials_usable("abcdef12", &"\u{1F600}".repeat(7)));
    assert!(client_token_usable(TOKEN));
    assert!(!client_token_usable("short"));
}

// ---- the file form ----

fn node_file_text(extra_client_name: &str) -> String {
    let rows = json!({
        "6f1d3c2e-8a4b-4c5d-9e7f-0a1b2c3d4e5f": {
            "secretHash": HASH_A,
            "clientTokenHash": HASH_B,
            "clients": {
                "12345678": { "tokenHash": HASH_C, "name": extra_client_name, "platform": "iPhone", "browser": "Safari", "createdAt": 1_700_000_000_000_i64, "lastSeenAt": 1_700_000_000_001_i64 },
                "bbbbbbbb": { "tokenHash": HASH_A, "name": "Browser", "platform": "", "browser": "", "createdAt": 1_700_000_000_002_i64, "lastSeenAt": 1_700_000_000_003_i64 },
            },
            "appVersion": "1.2.3",
            "rendererRelease": hex64(),
            "versionSeenAt": 1_700_000_000_004_i64,
        },
    });
    mixdog_relay::js::pretty(&rows)
}

fn io() -> mixdog_rt::DurabilityIo {
    mixdog_rt::testing::tokens().durability_io
}
async fn open(dir: &Path) -> DeviceStore {
    DeviceStore::open(dir, io()).await.expect("the store opens")
}
// ---- persistence ----

#[tokio::test]
async fn devices_json_is_owner_only_and_corrupt_state_is_refused_at_load() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let store = open(&data).await;
    assert!(store.authenticate(DEVICE, SECRET).await);
    assert!(store.set_client_token(DEVICE, TOKEN).await);
    store.save().await.unwrap();
    let persisted = parsed(&data);
    let row = &persisted[DEVICE];
    for key in ["secretHash", "clientTokenHash"] {
        let digest = row[key].as_str().unwrap();
        assert!(digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)), "{key}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = mixdog_fsio::metadata(&mixdog_fsio::Unlaned, devices_file(&data)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // No temporary file is left behind.
    assert_eq!(testkit::entry_names(&data), vec![std::ffi::OsString::from("devices.json")]);
    testkit::write(devices_file(&data), "{corrupt");
    let error = DeviceStore::open(&data, io()).await.err().expect("a corrupt file refuses the start");
    assert!(error.to_string().starts_with("failed to load device store: "), "{error}");
    assert!(error.to_string().contains("JSON"), "{error}");
}
#[tokio::test]
async fn every_invalid_row_refuses_the_start_and_a_missing_file_is_an_empty_store() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!open(dir.path()).await.is_known(DEVICE));
    let good_client = json!({ "tokenHash": HASH_B });
    let cases: Vec<(Value, &str)> = vec![
        (json!([]), "device store root is invalid"),
        (json!("text"), "device store root is invalid"),
        (json!({ "short": { "secretHash": HASH_A } }), "device store row is invalid"),
        (json!({ "abcdef12": [] }), "device store row is invalid"),
        (json!({ "abcdef12": { "secretHash": "xyz" } }), "device store row is invalid"),
        (json!({ "abcdef12": { "secretHash": HASH_A, "clientTokenHash": "zz" } }), "device store row is invalid"),
        (json!({ "abcdef12": { "secretHash": HASH_A, "clients": [] } }), "device store row is invalid"),
        (json!({ "abcdef12": { "secretHash": HASH_A, "clients": { "NOT-ROUTING": good_client } } }), "device store client row is invalid"),
        (json!({ "abcdef12": { "secretHash": HASH_A, "clients": { "bbbbbbbb": { "tokenHash": "no" } } } }), "device store client row is invalid"),
        (json!({ "abcdef12": { "secretHash": HASH_A, "clients": { "bbbbbbbb": 5 } } }), "device store client row is invalid"),
    ];
    for (document, reason) in cases {
        testkit::write(devices_file(dir.path()), mixdog_relay::js::wire(&document));
        let error = DeviceStore::open(dir.path(), io()).await.err().expect("an invalid file refuses the start");
        assert_eq!(error.to_string(), format!("failed to load device store: {reason}"), "{document}");
    }
}
#[tokio::test]
async fn a_new_registration_is_persisted_before_the_credential_authenticates() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let store = open(&data).await;
    let device = uuid();
    assert!(store.authenticate(&device, SECRET).await);
    // The credential is on disk before it is honoured.
    assert!(testkit::exists(devices_file(&data)));
    assert!(!parsed(&data)[device.as_str()].is_null());
    assert!(open(&data).await.is_known(&device));

    // A write that cannot land leaves nothing live behind it.
    block_writes(&data);
    let rejected = uuid();
    assert!(!store.authenticate(&rejected, SECRET).await);
    assert!(!store.is_known(&rejected));
    // The same holds for a CHANGED pairing token.
    assert!(!store.set_client_token(&device, TOKEN).await);
    assert_eq!(store.device_id_for_client_token(TOKEN), None);
}
#[tokio::test]
async fn trust_on_first_use_refuses_a_guessable_id_and_a_wrong_secret() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(dir.path()).await;
    assert!(!store.authenticate("00000001", SECRET).await);
    assert!(!store.is_known("00000001"));
    let device = uuid();
    assert!(store.authenticate(&device, SECRET).await);
    assert!(!store.authenticate(&device, "wrong-secret-value").await);
    assert!(!store.authenticate(&device, "").await);
    assert!(store.authenticate(&device, SECRET).await);
    // Two first dials of one id at once: the first secret wins, the other is a stranger.
    let racing = uuid();
    let (first, second) = tokio::join!(store.authenticate(&racing, SECRET), store.authenticate(&racing, "another-secret-xyz"));
    assert!(first && !second);
    assert!(store.authenticate(&racing, SECRET).await);
}
#[tokio::test]
async fn a_revocation_that_cannot_persist_reports_failure_and_keeps_both_pairing_and_phone() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let store = open(&data).await;
    assert!(store.authenticate(DEVICE, SECRET).await);
    assert!(store.set_client_token(DEVICE, TOKEN).await);
    let phone = store.register_client(DEVICE, "bbbbbbbb", &ProfileInput::default()).await.expect("registered");
    block_writes(&data);
    assert!(!store.revoke(DEVICE).await);
    assert!(store.is_known(DEVICE));
    assert_eq!(store.device_id_for_client_token(TOKEN).as_deref(), Some(DEVICE));
    assert_eq!(store.client_access_for_token(&phone.token).and_then(|access| access.client_id).as_deref(), Some("bbbbbbbb"));
    assert!(!store.revoke_client(DEVICE, "bbbbbbbb").await);
    assert!(store.has_client(DEVICE, "bbbbbbbb"));
    assert!(store.register_client(DEVICE, "cccccccc", &ProfileInput::default()).await.is_none());
    assert!(!store.has_client(DEVICE, "cccccccc"));
    // Once the disk is back the same revocation lands.
    testkit::remove_file(&data);
    assert!(store.revoke(DEVICE).await);
    assert!(!store.is_known(DEVICE));
    assert_eq!(store.device_id_for_client_token(TOKEN), None);
    assert_eq!(store.client_access_for_token(&phone.token), None);
    assert!(open(&data).await.client_access_for_token(&phone.token).is_none());
}
#[tokio::test(start_paused = true)]
async fn a_credential_write_carries_pending_activity_and_cancels_the_beat() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let store = open(&data).await;
    assert!(store.authenticate(DEVICE, SECRET).await);
    assert!(store.register_client(DEVICE, "bbbbbbbb", &ProfileInput::default()).await.is_some());
    assert!(store.touch_client(DEVICE, "bbbbbbbb", &ProfileInput::text("Quiet", "", "")));
    assert!(store.save_pending());
    // A save writes the whole map: the touch rides on this registration and the beat is not needed.
    assert!(store.register_client(DEVICE, "cccccccc", &ProfileInput::default()).await.is_some());
    assert!(!store.save_pending());
    assert_eq!(parsed(&data)[DEVICE]["clients"]["bbbbbbbb"]["name"], "Quiet");
}

/// The phone of [`node_file_text`], and the time that file holds for it.
const PHONE: &str = "12345678";
const PHONE_SEEN: i64 = 1_700_000_000_001;
const MINUTE: i64 = 60_000;

/// A store opened on a file that holds [`PHONE`], and the directory of the file.
async fn open_with_a_phone(dir: &Path) -> (DeviceStore, PathBuf) {
    let data = dir.join("data");
    testkit::create_dir_all(&data);
    testkit::write(devices_file(&data), node_file_text("iPhone"));
    (open(&data).await, data)
}

fn stored_as_seen_at(data: &Path, client_id: &str) -> Option<i64> {
    parsed(data)[DEVICE]["clients"][client_id]["lastSeenAt"].as_i64()
}

#[tokio::test(start_paused = true)]
async fn the_save_of_an_orderly_stop_and_any_credential_write_carry_the_times_not_yet_written() {
    let dir = tempfile::tempdir().unwrap();
    let (store, data) = open_with_a_phone(dir.path()).await;
    assert!(store.touch_client_at(DEVICE, PHONE, &ProfileInput::default(), PHONE_SEEN + 10 * MINUTE));
    assert!(!store.save_pending());
    assert!(store.save_or_log().await);
    assert_eq!(stored_as_seen_at(&data, PHONE), Some(PHONE_SEEN + 10 * MINUTE));
    assert!(store.touch_client_at(DEVICE, PHONE, &ProfileInput::default(), PHONE_SEEN + 20 * MINUTE));
    assert!(store.revoke_client(DEVICE, "bbbbbbbb").await);
    assert_eq!(stored_as_seen_at(&data, PHONE), Some(PHONE_SEEN + 20 * MINUTE));
}

#[tokio::test(start_paused = true)]
async fn a_write_that_failed_leaves_the_hour_and_an_owed_name_as_they_were() {
    let dir = tempfile::tempdir().unwrap();
    let (store, data) = open_with_a_phone(dir.path()).await;
    let seen = ProfileInput::default();
    assert!(store.touch_client_at(DEVICE, PHONE, &seen, PHONE_SEEN + 30 * MINUTE));
    block_writes(&data);
    assert!(store.save().await.is_err());
    assert!(!store.set_client_token(DEVICE, TOKEN).await);
    // The file still holds the first time: an hour after that one is due, half an hour after the last is not what counts.
    assert!(store.touch_client_at(DEVICE, PHONE, &seen, PHONE_SEEN + 60 * MINUTE));
    assert!(store.save_pending());
    testkit::remove_file(&data);
    store.save().await.unwrap();
    // A new name whose write failed is written with the next thing the phone does, inside the hour or not.
    block_writes(&data);
    assert!(store.touch_client_at(DEVICE, PHONE, &ProfileInput::text("Renamed", "", ""), PHONE_SEEN + 61 * MINUTE));
    assert!(!store.save_or_log().await);
    testkit::remove_file(&data);
    assert!(store.touch_client_at(DEVICE, PHONE, &seen, PHONE_SEEN + 62 * MINUTE));
    assert!(store.save_pending());
    store.save().await.unwrap();
    assert_eq!(parsed(&data)[DEVICE]["clients"][PHONE]["name"], "Renamed");
}
// ---- browser credentials ----

#[tokio::test]
async fn browser_credentials_are_isolated_per_desktop_and_individually_revocable() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let store = open(&data).await;
    assert!(store.authenticate(DEVICE, SECRET).await);
    assert!(store.set_client_token(DEVICE, TOKEN).await);
    let first = store.register_client(DEVICE, "bbbbbbbb", &ProfileInput::text("iPhone \u{b7} Safari", "iPhone", "Safari")).await.unwrap();
    let second = store.register_client(DEVICE, "cccccccc", &ProfileInput::text("Windows \u{b7} Edge", "Windows", "Edge")).await.unwrap();
    assert_eq!(first.token.len(), 64);
    assert_ne!(first.token, second.token);
    assert_eq!(first.client.id, "bbbbbbbb");
    assert_eq!(first.client.name, "iPhone \u{b7} Safari");
    assert_eq!(store.client_access_for_token(&first.token).and_then(|access| access.client_id).as_deref(), Some("bbbbbbbb"));
    assert_eq!(store.client_access_for_token(&second.token).and_then(|access| access.client_id).as_deref(), Some("cccccccc"));
    // The pairing token names the device and no browser.
    let pairing = store.client_access_for_token(TOKEN).unwrap();
    assert_eq!((pairing.device_id.as_str(), pairing.client_id), (DEVICE, None));
    let online = |id: &str| id == "bbbbbbbb";
    let listed = store.list_clients(DEVICE, &online);
    assert!(listed.iter().find(|row| row.id == "bbbbbbbb").unwrap().online);
    assert!(!listed.iter().find(|row| row.id == "cccccccc").unwrap().online);
    assert!(store.revoke_client(DEVICE, "bbbbbbbb").await);
    assert!(!store.revoke_client(DEVICE, "bbbbbbbb").await);
    assert_eq!(store.client_access_for_token(&first.token), None);
    assert_eq!(store.client_access_for_token(&second.token).map(|access| access.device_id).as_deref(), Some(DEVICE));
    store.save().await.unwrap();
    let restored = open(&data).await;
    let ids: Vec<String> = restored.list_clients(DEVICE, &|_| false).into_iter().map(|row| row.id).collect();
    assert_eq!(ids, vec!["cccccccc".to_owned()]);
    assert_eq!(restored.client_access_for_token(&second.token).and_then(|access| access.client_id).as_deref(), Some("cccccccc"));
    // Nothing is registered for an unknown desktop or an id that is not a routing id.
    assert!(store.register_client(&uuid(), "dddddddd", &ProfileInput::default()).await.is_none());
    assert!(store.register_client(DEVICE, "NOT-ROUTING", &ProfileInput::default()).await.is_none());
    assert!(store.register_client(DEVICE, "short", &ProfileInput::default()).await.is_none());
}
#[tokio::test]
async fn at_most_256_browsers_are_paired_to_one_desktop_and_a_known_one_is_still_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(dir.path()).await;
    assert!(store.authenticate(DEVICE, SECRET).await);
    let mut tokens = Vec::new();
    for index in 0..256 {
        let registered = store.register_client(DEVICE, &format!("{index:08x}"), &ProfileInput::default()).await;
        tokens.push(registered.expect("under the limit").token);
    }
    assert!(store.register_client(DEVICE, "0000ffff", &ProfileInput::default()).await.is_none());
    assert!(!store.has_client(DEVICE, "0000ffff"));
    assert_eq!(store.list_clients(DEVICE, &|_| false).len(), 256);
    let replaced = store.register_client(DEVICE, "00000000", &ProfileInput::default()).await.expect("replacing is not adding");
    assert_eq!(store.client_access_for_token(&tokens[0]), None);
    assert!(store.client_access_for_token(&replaced.token).is_some());
    // Room again once one is revoked.
    assert!(store.revoke_client(DEVICE, "00000001").await);
    assert!(store.register_client(DEVICE, "0000ffff", &ProfileInput::default()).await.is_some());
}
#[tokio::test]
async fn tokens_are_looked_up_by_digest_and_an_empty_one_matches_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(dir.path()).await;
    assert!(store.authenticate(DEVICE, SECRET).await);
    assert!(store.set_client_token(DEVICE, TOKEN).await);
    assert!(store.set_client_token(DEVICE, TOKEN).await, "an unchanged token is accepted");
    assert!(!store.set_client_token(&uuid(), TOKEN).await, "an unknown device has no token");
    assert_eq!(store.client_access_for_token(""), None);
    assert_eq!(store.client_access_for_token("not-a-token"), None);
    // A changed pairing token retires the previous one.
    assert!(store.set_client_token(DEVICE, "0123456789abcdef0").await);
    assert_eq!(store.device_id_for_client_token(TOKEN), None);
    assert_eq!(store.device_id_for_client_token("0123456789abcdef0").as_deref(), Some(DEVICE));
}
// ---- desktop versions ----

#[tokio::test]
async fn unusable_version_fields_are_dropped_at_load_and_the_rest_of_the_row_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let rows = json!({
        "abcdef12": { "secretHash": HASH_A, "clientTokenHash": "", "clients": {}, "appVersion": "bad version", "rendererRelease": hex64(), "versionSeenAt": 5 },
        "abcdef34": { "secretHash": HASH_B, "clientTokenHash": "", "clients": {}, "appVersion": "2.0.0", "rendererRelease": "zz", "versionSeenAt": "late" },
        "abcdef56": { "secretHash": HASH_C, "extra": { "kept": true } },
    });
    testkit::write(devices_file(dir.path()), mixdog_relay::js::pretty(&rows));
    let store = open(dir.path()).await;
    assert_eq!(store.device_version("abcdef12"), Default::default());
    let second = store.device_version("abcdef34");
    assert_eq!((second.app_version.as_str(), second.renderer_release.as_str()), ("2.0.0", ""));
    store.save().await.unwrap();
    let saved = parsed(dir.path());
    assert!(
        saved["abcdef12"].get("appVersion").is_none() && saved["abcdef12"].get("versionSeenAt").is_none() && saved["abcdef12"].get("rendererRelease").is_none()
    );
    assert!(saved["abcdef34"].get("rendererRelease").is_none());
    assert!(saved["abcdef34"]["versionSeenAt"].is_number(), "a missing timestamp is the load time");
    // Defaults are added to a sparse row, and what the file holds besides is kept.
    assert_eq!(saved["abcdef56"]["clientTokenHash"], "");
    assert_eq!(saved["abcdef56"]["clients"], json!({}));
    assert_eq!(saved["abcdef56"]["extra"], json!({ "kept": true }));
}
#[tokio::test]
async fn a_file_with_a_clipped_emoji_name_and_an_all_digit_client_id_is_rewritten_byte_for_byte() {
    let dir = tempfile::tempdir().unwrap();
    // 79 characters and an emoji cut by `slice(0, 80)`: the file holds the lone high surrogate as the escape JSON.stringify writes.
    let clipped = format!("{}\\ud83d", "a".repeat(79));
    let text = node_file_text("PLACEHOLDER").replace("PLACEHOLDER", &clipped);
    assert!(text.contains("\\ud83d\""));
    // An all-digit eight character id is listed first by JavaScript, and the text has it first.
    assert!(text.find("\"12345678\"").unwrap() < text.find("\"bbbbbbbb\"").unwrap());
    testkit::write(devices_file(dir.path()), &text);
    let store = open(dir.path()).await;
    store.save().await.unwrap();
    assert_eq!(testkit::read_string(devices_file(dir.path())), text);
    assert_eq!(store.list_clients(DEVICE, &|_| false).len(), 2);
    // A touch that sets no profile field keeps the clipped name as it is.
    assert!(store.touch_client(DEVICE, "12345678", &ProfileInput::default()));
    store.save().await.unwrap();
    assert!(testkit::read_string(devices_file(dir.path())).contains(&clipped));
}
