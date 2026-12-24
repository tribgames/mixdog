//! `mixdogd` runs without macOS's nano zone although nothing that starts it says so, and what it starts never sees that
//! (`src/nano_zone.rs`).
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "the test lays out an install and runs the binary")]

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

/// The install's script interpreter: prints the two variables as a child of `mixdogd` reads them, then those `mixdogd` was
/// last started with, as the system keeps them.
const INTERPRETER: &str = r#"#!/bin/sh
echo "child: ${MallocNanoZone-unset} ${MIXDOG_NANO_ZONE_LEFT-unset}"
/bin/ps -Eww -o command= -p $PPID | tr ' ' '\n' | grep -E '^(MallocNanoZone|MIXDOG_NANO_ZONE_LEFT)='
"#;

#[test]
fn mixdogd_starts_itself_without_the_nano_zone_unless_the_user_chose_one() {
    let install = tempfile::tempdir().unwrap();
    let at = |name: &str| install.path().join(name);
    std::os::unix::fs::symlink(mixdog_testkit::bin_exe!("mixdogd"), at("mixdogd")).unwrap();
    std::fs::write(at("interpreter"), INTERPRETER).unwrap();
    std::fs::set_permissions(at("interpreter"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::create_dir(at("src")).unwrap();
    std::fs::write(at("src/skill-script-entry.mjs"), "").unwrap();
    std::fs::write(at("js-runtime.json"), r#"{ "program": "./interpreter", "packageRoot": "." }"#).unwrap();
    std::fs::write(at("users.mjs"), "").unwrap();
    let run = |chosen: Option<&str>| {
        let mut mixdogd = Command::new(at("mixdogd"));
        mixdogd.arg("skill-run").arg(at("users.mjs")).env_remove("MallocNanoZone").envs(chosen.map(|value| ("MallocNanoZone", value)));
        let ran = mixdogd.output().expect("mixdogd runs");
        format!("{}{}", String::from_utf8_lossy(&ran.stdout), String::from_utf8_lossy(&ran.stderr))
    };
    assert_eq!(run(None), "child: unset unset\nMallocNanoZone=0\nMIXDOG_NANO_ZONE_LEFT=1\n");
    assert_eq!(run(Some("0")), "child: 0 unset\nMallocNanoZone=0\n");
    assert_eq!(run(Some("1")), "child: 1 unset\nMallocNanoZone=1\n");
}
