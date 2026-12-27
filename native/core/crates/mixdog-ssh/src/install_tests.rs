use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use super::*;
use crate::install_payload::InstallPayload;

/// `manifestBuild` of server-manifest.mjs over the binaries of `MANIFEST_JSON`.
const EXPECTED_BUILD: &str = "a888562fff32273b";

const MANIFEST_JSON: &str = r#"{
  "version": "1.4.6",
  "build": "a888562fff32273b",
  "binaries": {
    "linux-x64": { "target": "x86_64-unknown-linux-gnu", "sha256": "aa11", "size": 1,
      "bundle": { "asset": "mixdog-server-linux-x64.tgz", "sha256": "dd44", "size": 2, "content": "c1" } },
    "darwin-arm64": { "target": "aarch64-apple-darwin", "sha256": "bb22", "size": 1,
      "bundle": { "asset": "mixdog-server-darwin-arm64.tgz", "sha256": "ee55", "size": 2, "content": "c2" } },
    "linux-arm64": { "target": "aarch64-unknown-linux-gnu", "sha256": "cc33", "size": 1 }
  }
}"#;

#[test]
fn manifest_build_equals_what_the_js_computes() {
    let manifest: ServerManifest = serde_json::from_str(MANIFEST_JSON).unwrap();
    assert_eq!(manifest_build(&manifest.binaries), EXPECTED_BUILD);
    let parsed = ServerManifest::parse(MANIFEST_JSON).unwrap();
    assert_eq!(parsed.install_id(), "1.4.6-a888562fff32273b");
}

#[test]
fn manifest_that_does_not_match_its_binaries_is_local_payload() {
    let tampered = MANIFEST_JSON.replace("\"sha256\": \"aa11\"", "\"sha256\": \"aa12\"");
    assert_eq!(ServerManifest::parse(&tampered).unwrap_err().code, "local-payload");
    assert_eq!(ServerManifest::parse("{").unwrap_err().code, "local-payload");
    let unsafe_version = MANIFEST_JSON.replace("1.4.6", "../x");
    assert_eq!(ServerManifest::parse(&unsafe_version).unwrap_err().code, "local-payload");
}

#[test]
fn every_copy_of_a_bundle_is_held_to_the_length_and_checksum_the_manifest_lists() {
    // The SHA-256 of "abc" (FIPS 180-2, appendix B.1).
    let payload = InstallPayload {
        key: "linux-x64".to_owned(),
        asset: "mixdog-server-linux-x64.tgz".to_owned(),
        size: 3,
        bundle_sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".to_owned(),
        sha256: "aa11".to_owned(),
        version: "1.5.0".to_owned(),
        build: "a888562fff32273b".to_owned(),
    };
    assert_eq!(payload.check(b"abc"), Ok(()));
    assert!(payload.check(b"abd").unwrap_err().contains("checksum"), "the same length with other bytes");
    assert!(payload.check(b"abcd").unwrap_err().contains("4 bytes"), "more bytes than listed");
}

#[test]
fn quotes_for_sh() {
    assert_eq!(sh_quote("abc"), "'abc'");
    assert_eq!(sh_quote("it's"), r"'it'\''s'");
    assert!(is_safe_segment("1.4.6-abc"));
    assert!(!is_safe_segment("../x"));
    assert!(!is_safe_segment("-x"));
    assert!(!is_safe_segment(""));
}

fn upload_args() -> ProgramArgs {
    let mut args = ProgramArgs::new(Mode::Ensure, "1.4.6", "abc");
    args.upload = true;
    args.sha256 = Some("a".repeat(64));
    args.bundle_sha256 = Some("b".repeat(64));
    args
}

#[test]
fn the_script_runs_the_installed_or_the_uploaded_program() {
    let probe = remote_program_script(&ProgramArgs::new(Mode::Probe, "1.4.6", "abc")).unwrap();
    assert!(probe.contains(r#"INSTALLED="$ROOT/versions/1.4.6-abc/mixdogd""#));
    assert!(probe.contains(r#"if [ -x "$INSTALLED" ]; then exec "$INSTALLED" server-ensure "$ARGS"; fi"#));
    assert!(probe.contains(r#""installed":false"#));
    let ensure = remote_program_script(&ProgramArgs::new(Mode::Ensure, "1.4.6", "abc")).unwrap();
    assert!(ensure.contains("fail install-missing"));
    assert!(ensure.ends_with("server-ensure \"$ARGS\"\n"));
    let upload = remote_program_script(&upload_args()).unwrap();
    assert!(upload.contains(&format!("[ \"$ACTUAL\" = '{}' ]", "b".repeat(64))));
    assert!(upload.contains(r#""$WORK/mixdogd" server-ensure "$ARGS""#));
    assert!(!upload.contains("@BUNDLE_SHA256@"));
}

#[test]
fn the_script_refuses_what_it_cannot_run_safely() {
    let mut unsafe_id = ProgramArgs::new(Mode::Ensure, "1.4.6", "abc");
    unsafe_id.install_id = "x/../y".to_owned();
    assert!(remote_program_script(&unsafe_id).is_err());
    let mut no_digest = upload_args();
    no_digest.bundle_sha256 = None;
    assert!(remote_program_script(&no_digest).is_err());
}

#[test]
fn the_shell_command_carries_only_base64() {
    let command = remote_shell_command("echo 'x'");
    let encoded = STANDARD.encode("echo 'x'");
    assert_eq!(command, format!(r#"sh -c 'eval "$(printf %s {encoded} | base64 -d)"'"#));
}
