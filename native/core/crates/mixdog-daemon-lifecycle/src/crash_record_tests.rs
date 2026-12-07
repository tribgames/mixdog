use super::*;

// The recorder's ends (panic, fatal boot error, exit code, kill, abort) are replayed through the real binary's start-up:
// mixdog-cli/tests/crash_record_replay.rs.
#[test]
fn an_exit_is_described_as_node_describes_it() {
    assert_eq!(describe_exit(Some(0)), "exited normally (code 0)");
    assert_eq!(describe_exit(Some(7)), "exited with code 7");
    assert_eq!(describe_exit(Some(0xC000_013Au32 as i32)), "terminated by Ctrl+C / console close (STATUS_CONTROL_C_EXIT 0xC000013A)");
    assert_eq!(describe_exit(None), "exit not observed");
    assert!(is_capture_record("daemon-20260915-064900-123-0a9f.json"));
    assert!(!is_capture_record("daemon-20260915-064900-123-0a9f.err.log"));
    assert!(!is_capture_record("daemon-2026091-064900-123-0a9f.json"));
}

#[test]
fn reconcile_lost_reports_real_err_log_size() {
    let dir = tempfile::tempdir().unwrap();
    let stem_with_err = "daemon-20261205-042354-76216-3849";
    let err_body = b"fatal: sample stderr captured before kill\nmore\n";
    std::fs::write(dir.path().join(format!("{stem_with_err}.err.log")), err_body).unwrap();
    let sidecar_with_err = dir.path().join(format!("{stem_with_err}.json"));
    std::fs::write(
        &sidecar_with_err,
        json!({
            "kind": "mixdog-daemon-crash-capture",
            "pid": 76216,
            "stderrFile": format!("{stem_with_err}.err.log"),
            "exitedAt": null,
            "exitReason": null,
            "stderrBytes": 0,
        })
        .to_string(),
    )
    .unwrap();

    let stem_missing_err = "daemon-20261205-042400-76217-abcd";
    let sidecar_missing_err = dir.path().join(format!("{stem_missing_err}.json"));
    std::fs::write(
        &sidecar_missing_err,
        json!({
            "kind": "mixdog-daemon-crash-capture",
            "pid": 76217,
            "stderrFile": format!("{stem_missing_err}.err.log"),
            "exitedAt": null,
            "exitReason": null,
            "stderrBytes": 0,
        })
        .to_string(),
    )
    .unwrap();

    let marked = reconcile_lost(dir.path(), 99_999, &|_| false, 1_796_444_634_000);
    assert_eq!(marked, 2);

    let updated: Value = serde_json::from_slice(&std::fs::read(&sidecar_with_err).unwrap()).unwrap();
    assert_eq!(updated["stderrBytes"].as_u64(), Some(err_body.len() as u64));
    assert!(updated["exitReason"].as_str().unwrap().starts_with("unrecorded-termination"));
    assert!(updated["exitReconciledAt"].is_string());

    let missing: Value = serde_json::from_slice(&std::fs::read(&sidecar_missing_err).unwrap()).unwrap();
    assert_eq!(missing["stderrBytes"].as_u64(), Some(0));
}
