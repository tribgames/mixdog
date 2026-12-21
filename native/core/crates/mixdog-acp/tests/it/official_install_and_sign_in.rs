//! Installing, updating, quota and sign-in of the official server.

use super::*;

/// The feature's install takes the official server from the ACP registry: the build for this system with its own
/// arguments, named by `installed.json`, and never one from a host the preset does not name. A check of the installed
/// build brings it to the registry's newest, never while its server runs, and keeps it where the registry cannot be
/// reached.
#[tokio::test]
async fn the_official_server_is_installed_from_the_registry_and_kept_current_only_while_it_does_not_run() {
    let world = World::official(&[]);
    let builds = builds_of(&world);
    #[allow(clippy::disallowed_methods, reason = "a test removes the build it installed")]
    std::fs::remove_file(builds.join("installed.json")).expect("the install");
    world.registry.offer("1.5.2", "https://downloads.example/agy-acp-server.zip");
    let refused = within("the refused install", world.agents.install()).await.expect_err("a build from another host");
    assert!(refused.contains("is not on a host the build may come from"), "{refused}");
    assert!(world.registry.downloads().is_empty());

    world.registry.offer("1.5.2", ARCHIVE);
    within("the install", world.agents.install()).await.expect("the install");
    assert_eq!(world.registry.downloads(), [ARCHIVE]);
    let installed = read_json(&builds.join("installed.json"));
    assert_eq!((&installed["version"], &installed["args"]), (&json!("1.5.2"), &json!(["--uid="])), "{installed}");
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["version"], &agent["lastError"]), (&json!("ready"), &json!("1.5.2"), &Value::Null), "{agent}");
    // A session's server is the build, started with the build's own arguments.
    assert!(world.answer_in(&thread(), &world.cwd(), "whoami").await.starts_with("session=sess-1"));
    let home = home_of(world.dir.path(), "antigravity");
    assert!(world.logged(&format!("official args=--uid= GEMINI_HOME={} AGY_ACP_FORCE_FILE_STORAGE=1", home.display())) >= 1, "{:?}", world.log());

    // A newer build is not installed while the server runs.
    world.registry.offer("1.5.3", ARCHIVE);
    assert_eq!(world.checked().await["version"], "1.5.2");
    assert_eq!(world.registry.downloads().len(), 1);

    let server = world.agents.running(&thread()).expect("the session's agent").connection.clone();
    world.agents.release_all();
    within("the server's exit", server.exited().cancelled()).await;
    #[allow(clippy::disallowed_methods, reason = "the fake names the version of the build it was unpacked as")]
    std::fs::write(world.dir.path().join("version"), "1.5.3").expect("the fake's version");
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["version"], &agent["lastError"]), (&json!("ready"), &json!("1.5.3"), &Value::Null), "{agent}");
    assert_eq!(world.registry.downloads().len(), 2);
    assert_eq!(read_json(&builds.join("installed.json"))["version"], "1.5.3");
    assert!(exists(&builds.join("1.5.3")) && !exists(&builds.join("1.5.2")), "the build replaced is removed");

    // A registry that cannot be reached leaves the installed build as it is, with no failure to tell.
    *world.registry.index.lock().unwrap() = None;
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["version"], &agent["lastError"]), (&json!("ready"), &json!("1.5.3"), &Value::Null), "{agent}");
    assert_eq!(world.registry.downloads().len(), 2);
}

/// The build of the held official server for this system, as the shipped preset names it; `None` on a system it has no
/// build for (an Intel Mac, where the preset is unsupported).
fn held_build() -> Option<mixdog_acp::preset::PinnedBuild> {
    let shipped = mixdog_acp::preset::test_presets().into_iter().find(|preset| preset.id == "antigravity").expect("the official preset");
    let Distribution::Registry { source: BuildSource::Pinned { builds, .. }, .. } = shipped.distribution else { panic!("the official server is held") };
    let target = mixdog_acp::registry::this_target()?;
    builds.into_iter().find(|build| build.target == target)
}

/// On a system the held server has no build for, the shipped preset is unsupported: an install and a check fetch
/// nothing, and Settings says so, naming no held version.
async fn the_held_server_is_unsupported_here() {
    let world = World::of(&["antigravity"], &[], hold);
    world.registry.offer("1.5.29", ARCHIVE);
    let _ = within("the install", world.agents.install()).await;
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["heldAt"]), (&json!("unsupported"), &Value::Null), "{agent}");
    assert!(world.registry.downloads().is_empty(), "{:?}", world.registry.downloads());
}

/// A fresh install of the official server fetches the held 1.5.2 from Google's own address for this system, checked
/// against the digest held for it, with the registry not read; Settings shows it held at that version.
#[tokio::test]
async fn a_fresh_install_of_the_official_server_fetches_its_held_build() {
    let Some(pinned) = held_build() else { return the_held_server_is_unsupported_here().await };
    let world = World::of(&["antigravity"], &[], hold);
    let builds = builds_of(&world);
    #[allow(clippy::disallowed_methods, reason = "a test removes the build it installed")]
    std::fs::remove_file(builds.join("installed.json")).expect("the install");
    *world.registry.serves.lock().unwrap() = Some(pinned.sha256.clone());
    within("the install", world.agents.install()).await.expect("the install");
    assert_eq!(world.registry.downloads(), [pinned.archive.clone()]);
    assert!(pinned.archive.starts_with("https://dl.google.com/agy-extensions/releases/") && pinned.archive.contains("/agy-acp-server-1.5.2-"), "{pinned:?}");
    let installed = read_json(&builds.join("installed.json"));
    assert_eq!((&installed["version"], &installed["sha256"]), (&json!("1.5.2"), &json!(pinned.sha256)), "{installed}");
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["version"], &agent["lastError"]), (&json!("ready"), &json!("1.5.2"), &Value::Null), "{agent}");
    assert_eq!(agent["heldAt"], "1.5.2", "Settings shows the version it is held at");
    assert_eq!(world.registry.index_reads.load(Ordering::SeqCst), 0, "the registry is not read");
}

/// The registry's `antigravity-acp` now names another program at a newer version: an install of the official server
/// still fetches the held build, never what the registry offers.
#[tokio::test]
async fn an_install_of_the_official_server_ignores_the_registrys_offer() {
    let Some(pinned) = held_build() else { return the_held_server_is_unsupported_here().await };
    let world = World::of(&["antigravity"], &[], hold);
    let builds = builds_of(&world);
    #[allow(clippy::disallowed_methods, reason = "a test removes the build it installed")]
    std::fs::remove_file(builds.join("installed.json")).expect("the install");
    world.registry.offer("1.5.29", ARCHIVE);
    within("the install", world.agents.install()).await.expect("the install");
    assert_eq!(world.registry.downloads(), [pinned.archive]);
    assert_eq!(read_json(&builds.join("installed.json"))["version"], "1.5.2");
    assert_eq!(world.registry.index_reads.load(Ordering::SeqCst), 0, "the registry is not read");
}

/// A working install of the held version is left exactly as it is by an install and by a check, whatever newer build
/// the registry offers: nothing is downloaded and no update is tried.
#[tokio::test]
async fn an_existing_install_of_the_official_server_is_kept_as_it_is() {
    if held_build().is_none() {
        return the_held_server_is_unsupported_here().await;
    }
    let world = World::of(&["antigravity"], &[], hold);
    let record = builds_of(&world).join("installed.json");
    #[allow(clippy::disallowed_methods, reason = "a test reads the install record as it was")]
    let before = std::fs::read_to_string(&record).expect("the install record");
    world.registry.offer("1.5.29", ARCHIVE);
    within("the install", world.agents.install()).await.expect("the install");
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["version"], &agent["lastError"]), (&json!("ready"), &json!("1.5.2"), &Value::Null), "{agent}");
    assert_eq!(agent["heldAt"], "1.5.2", "Settings shows the version it is held at");
    assert!(world.registry.downloads().is_empty(), "{:?}", world.registry.downloads());
    #[allow(clippy::disallowed_methods, reason = "a test reads the install record after")]
    let after = std::fs::read_to_string(&record).expect("the install record");
    assert_eq!(after, before);
}

/// An install of the official server older than the held version is replaced by the held build at a check while it
/// does not run; one newer than it is kept as it is, Settings naming the held version beside it.
#[tokio::test]
async fn an_older_install_of_the_official_server_is_replaced_by_the_held_build_and_a_newer_one_kept() {
    let Some(pinned) = held_build() else { return the_held_server_is_unsupported_here().await };
    let older = World::of(&["antigravity"], &[("FAKE_AGENT_VERSION", "1.5.1")], hold);
    older.registry.offer("1.5.29", ARCHIVE);
    #[allow(clippy::disallowed_methods, reason = "the fake names the version of the build it was unpacked as")]
    std::fs::write(older.dir.path().join("version"), "1.5.2").expect("the fake's version");
    let agent = older.checked().await;
    assert_eq!(
        (&agent["state"], &agent["version"], &agent["lastError"], &agent["heldAt"]),
        (&json!("ready"), &json!("1.5.2"), &Value::Null, &json!("1.5.2")),
        "{agent}"
    );
    assert_eq!(older.registry.downloads(), [pinned.archive]);
    let builds = builds_of(&older);
    assert_eq!(read_json(&builds.join("installed.json"))["version"], "1.5.2");
    assert!(exists(&builds.join("1.5.2")) && !exists(&builds.join("1.5.1")), "the build replaced is removed");

    let newer = World::of(&["antigravity"], &[("FAKE_AGENT_VERSION", "1.5.3")], hold);
    newer.registry.offer("1.5.29", ARCHIVE);
    let agent = newer.checked().await;
    assert_eq!(
        (&agent["state"], &agent["version"], &agent["lastError"], &agent["heldAt"]),
        (&json!("ready"), &json!("1.5.3"), &Value::Null, &json!("1.5.2")),
        "{agent}"
    );
    assert!(newer.registry.downloads().is_empty(), "{:?}", newer.registry.downloads());
    assert_eq!(read_json(&builds_of(&newer).join("installed.json"))["version"], "1.5.3");
}

/// Where the official server is not supported, nothing is held for it: no build is offered and Settings names no held
/// version.
#[tokio::test]
async fn an_unsupported_official_server_names_no_held_version() {
    let world = World::of(&["antigravity"], &[], |preset, dir| {
        hold(preset, dir);
        let Distribution::Registry { supported, .. } = &mut preset.distribution else { panic!("the official server is a registry agent") };
        *supported = false;
    });
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["heldAt"]), (&json!("unsupported"), &Value::Null), "{agent}");
    assert!(world.registry.downloads().is_empty(), "{:?}", world.registry.downloads());
}

/// An archive whose SHA-256 is not the one held for it is refused before anything of it is installed, and the install
/// says why.
#[tokio::test]
async fn an_official_server_archive_with_another_digest_is_refused() {
    let Some(pinned) = held_build() else { return the_held_server_is_unsupported_here().await };
    let world = World::of(&["antigravity"], &[], hold);
    let builds = builds_of(&world);
    #[allow(clippy::disallowed_methods, reason = "a test removes the build it installed")]
    std::fs::remove_file(builds.join("installed.json")).expect("the install");
    let other = "0".repeat(64);
    *world.registry.serves.lock().unwrap() = Some(other.clone());
    let failed = within("the install", world.agents.install()).await.expect_err("a refused archive");
    let why = format!("the archive {} was refused: its SHA-256 is {other}, not the expected {}", pinned.archive, pinned.sha256);
    assert_eq!(failed, format!("Antigravity could not be installed: {why}"));
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["lastError"]), (&json!("notInstalled"), &json!({ "action": "install", "message": why })), "{agent}");
    assert!(!exists(&builds.join("installed.json")));
}

/// Turning the feature off ends a download of the official server at once, and the next install clears what it left.
#[tokio::test]
async fn turning_the_feature_off_ends_a_download_of_the_official_server() {
    let world = World::official(&[]);
    let builds = builds_of(&world);
    #[allow(clippy::disallowed_methods, reason = "a test removes the build it installed")]
    std::fs::remove_file(builds.join("installed.json")).expect("the install");
    world.registry.offer("1.5.2", ARCHIVE);
    world.registry.hangs.store(true, Ordering::SeqCst);
    let installing = world.agents.install();
    let off = async {
        while world.registry.downloads().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(world.agents.status()["agents"][0]["state"], "installing");
        world.enabled.store(false, Ordering::SeqCst);
        world.agents.status();
    };
    let (installed, ()) = within("the install's end", async { tokio::join!(installing, off) }).await;
    assert_eq!(installed, Err("ACP agents were turned off before the install ended.".to_owned()));
    assert!(!exists(&builds.join("installed.json")));

    world.enabled.store(true, Ordering::SeqCst);
    world.registry.hangs.store(false, Ordering::SeqCst);
    within("the install", world.agents.install()).await.expect("the install");
    #[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "a test lists the builds' folder")]
    let left: Vec<String> =
        std::fs::read_dir(&builds).expect("the builds").filter_map(Result::ok).map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
    assert!(!left.iter().any(|name| name.starts_with(".staging-")), "{left:?}");
}

/// A build whose program is gone (deleted, or quarantined by an antivirus) is no build: a check finds the official server
/// not installed, and the install puts it back.
#[tokio::test]
async fn a_build_whose_program_is_gone_is_not_installed_and_the_install_puts_it_back() {
    let world = World::official(&[]);
    let builds = builds_of(&world);
    let record = json!({ "version": "1.5.2", "cmd": "agy_acp_server.exe", "args": [], "sha256": "" });
    #[allow(clippy::disallowed_methods, reason = "a test names a build whose program is gone")]
    std::fs::write(builds.join("installed.json"), record.to_string()).expect("the record");
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["canInstall"]), (&json!("notInstalled"), &json!(true)), "{agent}");

    world.registry.offer("1.5.2", ARCHIVE);
    within("the install", world.agents.install()).await.expect("the install");
    assert_eq!(world.registry.downloads(), [ARCHIVE]);
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["version"]), (&json!("ready"), &json!("1.5.2")), "{agent}");
}

/// A build whose helper binary (`localharness_external[.exe]`) is gone while `installed.json` and the server remain is
/// incomplete: a check finds it not installed, and the install repairs it.
#[tokio::test]
async fn a_build_whose_helper_is_gone_is_not_installed_and_the_install_puts_it_back() {
    let world = World::official(&[]);
    let builds = builds_of(&world);
    let helper = if cfg!(windows) { "localharness_external.exe" } else { "localharness_external" };
    let helper_path = builds.join("1.5.2").join(helper);
    assert!(exists(&helper_path));
    #[allow(clippy::disallowed_methods, reason = "a test removes the build's helper binary")]
    std::fs::remove_file(&helper_path).expect("the helper");
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["canInstall"]), (&json!("notInstalled"), &json!(true)), "{agent}");

    world.registry.offer("1.5.2", ARCHIVE);
    within("the install", world.agents.install()).await.expect("the install");
    assert_eq!(world.registry.downloads(), [ARCHIVE]);
    assert!(exists(&helper_path));
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["version"]), (&json!("ready"), &json!("1.5.2")), "{agent}");
}

/// An install ended while its unpack still writes into its folder leaves that unpack to finish before the next install
/// clears away what it left: nothing of the next one starts meanwhile, and no folder of the ended one is left after.
#[tokio::test]
async fn the_next_install_waits_for_an_ended_unpack_before_it_clears_what_that_left() {
    let world = World::official(&[]);
    let builds = builds_of(&world);
    #[allow(clippy::disallowed_methods, reason = "a test removes the build it installed")]
    std::fs::remove_file(builds.join("installed.json")).expect("the install");
    world.registry.offer("1.5.2", ARCHIVE);
    world.registry.hangs.store(true, Ordering::SeqCst);
    world.registry.lingers.store(true, Ordering::SeqCst);
    let first_entered = world.registry.entered.notified();
    tokio::pin!(first_entered);
    first_entered.as_mut().enable();
    let installing = world.agents.install();
    let off = async {
        first_entered.await;
        world.enabled.store(false, Ordering::SeqCst);
        world.agents.status();
    };
    let (installed, ()) = within("the install's end", async { tokio::join!(installing, off) }).await;
    assert_eq!(installed, Err("ACP agents were turned off before the install ended.".to_owned()));

    world.enabled.store(true, Ordering::SeqCst);
    world.registry.hangs.store(false, Ordering::SeqCst);
    let late_done = world.registry.late_done.notified();
    tokio::pin!(late_done);
    late_done.as_mut().enable();
    let again = world.agents.install();
    let finish = async {
        loop {
            let changed = world.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if world.agents.status()["agents"][0]["state"] == "installing" {
                break;
            }
            changed.await;
        }
        assert_eq!(world.registry.downloads().len(), 1, "the next install started while the ended unpack still wrote");
        world.registry.finish.notify_one();
        late_done.await;
    };
    let (installed, ()) = within("the install", async { tokio::join!(again, finish) }).await;
    installed.expect("the install");
    assert_eq!(world.registry.downloads().len(), 2);
    #[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "a test lists the builds' folder")]
    let left: Vec<String> =
        std::fs::read_dir(&builds).expect("the builds").filter_map(Result::ok).map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
    assert!(!left.iter().any(|name| name.starts_with(".staging-")), "{left:?}");
}

/// The official server signs in on its own, in a home Mixdog keeps: as shipped, each of its sessions runs a server of its
/// own, and its quota is the answer to `/usage` of a server started for the read under that sign-in, which ends with
/// the answer. It is never the Antigravity CLI's report, which is of the CLI's sign-in; the CLI's own quota is.
#[tokio::test]
async fn the_official_servers_quota_is_never_the_antigravity_cli_report() {
    let world = World::of(&["antigravity", "antigravity-cli"], &[], |_, _| {});
    assert_eq!(world.preset.scope, mixdog_acp::preset::ProcessScope::PerSessionServer, "the shipped configuration");
    let cli = world.agents.presets().iter().find(|p| p.id == "antigravity-cli").expect("cli preset").clone();
    assert!(matches!(within("official look", world.agents.look(&world.preset)).await, Some(Readiness::Ready { .. })));
    assert!(world.agents.reports_usage(&world.preset), "its own sign-in is ready");
    assert!(matches!(within("cli look", world.agents.look(&cli)).await, Some(Readiness::Ready { .. })));
    let starts = world.logged("start acp");
    let report = within("the official report", world.agents.usage(&world.preset)).await.expect("the server is asked").expect("the report");
    let weekly = &report["groups"].as_array().and_then(|groups| groups.last()).expect("a group")["buckets"][0];
    assert_eq!((&weekly["id"], &weekly["remaining_fraction"]), (&json!("3p-weekly"), &json!(0.65)), "the server's own answer: {report}");
    assert_eq!((world.logged("usage"), world.logged("usage prompt"), world.logged("start acp")), (0, 1, starts + 1), "{:?}", world.log());

    let report = within("the CLI's report", world.agents.usage(&cli)).await.expect("a ready CLI is asked").expect("the report");
    assert!(report["groups"].as_array().is_some_and(|groups| !groups.is_empty()), "{report}");
    assert_eq!((world.logged("usage"), world.logged("usage prompt")), (1, 1));
}

/// While the official server serves a session, its quota is that server's own answer to its `/usage` command, on one
/// session kept for it. The CLI's quota is always the CLI's report, never that answer: the two sign in on their own. No
/// server is started for the quota.
#[tokio::test]
async fn a_running_official_server_answers_its_own_quota_and_never_the_clis() {
    let world = World::of(&["antigravity", "antigravity-cli"], &[], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    let cli = world.agents.presets().iter().find(|p| p.id == "antigravity-cli").expect("cli preset").clone();
    assert!(matches!(within("official look", world.agents.look(&world.preset)).await, Some(Readiness::Ready { .. })));
    assert!(matches!(within("cli look", world.agents.look(&cli)).await, Some(Readiness::Ready { .. })));
    let first_bucket_of_the_last_group = |report: &Value| report["groups"].as_array().and_then(|groups| groups.last()).map(|group| group["buckets"][0].clone());

    assert!(!world.agents.usage_in_use(&cli) && !world.agents.usage_in_use(&world.preset), "no session of either runs");
    assert_eq!(within("no server", world.agents.usage(&world.preset)).await, None, "no server serves a session: none is started");
    within("the CLI's report", world.agents.usage(&cli)).await.expect("a ready CLI is asked").expect("the report");
    assert_eq!((world.logged("usage"), world.logged("usage prompt")), (1, 0), "{:?}", world.log());

    let _session = within("the session", world.agents.session(&thread(), &world.preset, world.cwd(), None, None)).await.expect("the server's session");
    assert!(world.agents.usage_in_use(&world.preset) && !world.agents.usage_in_use(&cli), "the server's session moves its own quota alone");
    for _ in 0..2 {
        let report = within("the server's answer", world.agents.usage(&world.preset)).await.expect("the server is asked").expect("the report");
        let weekly = first_bucket_of_the_last_group(&report).expect("the other models' weekly limit");
        assert_eq!((&weekly["id"], &weekly["remaining_fraction"], &weekly["reset_time"]), (&json!("3p-weekly"), &json!(0.65), &json!("2026-12-03T09:34:00Z")));
    }
    let report = within("the CLI's report", world.agents.usage(&cli)).await.expect("a ready CLI is asked").expect("the report");
    assert_eq!(first_bucket_of_the_last_group(&report).map(|bucket| bucket["id"].clone()), Some(json!("gemini-weekly")), "the CLI's own report: {report}");
    assert_eq!((world.logged("usage"), world.logged("usage prompt")), (2, 2), "{:?}", world.log());
    assert_eq!(world.logged("session/new"), 3, "the CLI's check, the thread's session and one for the quota: {:?}", world.log());
}

/// The official server closes no session, so it takes no new one once a session left it: the quota is still its answer
/// on the session kept for it, with no run of the CLI. That session ends with the server's last other session, so the
/// server exits as it would with no quota read of it.
#[tokio::test]
async fn the_quota_session_is_asked_after_a_session_left_and_ends_with_the_servers_last() {
    let world = World::of(&["antigravity", "antigravity-cli"], &[], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    let cli = world.agents.presets().iter().find(|p| p.id == "antigravity-cli").expect("cli preset").clone();
    assert!(matches!(within("official look", world.agents.look(&world.preset)).await, Some(Readiness::Ready { .. })));
    assert!(matches!(within("cli look", world.agents.look(&cli)).await, Some(Readiness::Ready { .. })));
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    world.answer_in(&a, &world.cwd(), "whoami").await;
    world.answer_in(&b, &world.cwd(), "whoami").await;
    let server = world.agents.running(&a).expect("a's agent").connection.clone();
    within("the server's answer", world.agents.usage(&world.preset)).await.expect("the server is asked").expect("the report");

    world.agents.release(&b);
    within("the server's answer", world.agents.usage(&world.preset)).await.expect("the server is asked").expect("the report");
    assert_eq!((world.logged("usage"), world.logged("usage prompt")), (0, 2), "the CLI's report was not run: {:?}", world.log());

    // A session after the leave opens on a new server and leaves again: A's server is asked on, on the same session.
    let c = ThreadId::from("sess_c");
    world.answer_in(&c, &world.cwd(), "whoami").await;
    let opened = world.logged("session/new");
    within("the server's answer", world.agents.usage(&world.preset)).await.expect("the server is asked").expect("the report");
    let server2 = world.agents.running(&c).expect("c's agent").connection.clone();
    world.agents.release(&c);
    within("the second server's exit", server2.exited().cancelled()).await;
    within("the server's answer", world.agents.usage(&world.preset)).await.expect("the server is asked").expect("the report");
    assert_eq!((world.logged("usage"), world.logged("usage prompt"), world.logged("session/new")), (0, 4, opened), "{:?}", world.log());

    world.agents.release(&a);
    within("the server's exit", server.exited().cancelled()).await;
}

/// A server that does not list the command is never sent its text, which its model would be handed: the official
/// server's quota cannot be read, and the CLI's report, another sign-in's, does not stand in for it. As shipped, each read
/// tries a server of its own; shared, the server is tried once.
#[tokio::test]
async fn a_server_that_lists_no_usage_command_is_not_asked_the_quota() {
    for shared in [false, true] {
        let world = World::of(&["antigravity", "antigravity-cli"], &[("FAKE_AGENT_NO_USAGE_COMMAND", "1")], |preset, _| {
            if shared {
                preset.scope = mixdog_acp::preset::ProcessScope::Shared;
            }
        });
        let cli = world.agents.presets().iter().find(|p| p.id == "antigravity-cli").expect("cli preset").clone();
        assert!(matches!(within("official look", world.agents.look(&world.preset)).await, Some(Readiness::Ready { .. })));
        assert!(matches!(within("cli look", world.agents.look(&cli)).await, Some(Readiness::Ready { .. })));
        let _session = within("the session", world.agents.session(&thread(), &world.preset, world.cwd(), None, None)).await.expect("the server's session");
        let opened = world.logged("session/new");
        for _ in 0..2 {
            assert_eq!(within("the report", world.agents.usage(&world.preset)).await, None);
        }
        assert_eq!((world.logged("usage"), world.logged("usage prompt"), world.logged("session/prompt")), (0, 0, 0), "{:?}", world.log());
        assert_eq!(world.logged("session/new"), opened + if shared { 1 } else { 2 }, "{:?}", world.log());
    }
}

/// A sign-in page that sends the browser back to the official server's loopback listener can be finished from a browser
/// on another machine: the address it ended on, pasted, reaches the listener with the page's own state, and one of
/// another sign-in is refused. The server runs with a browser of its own that takes the page and opens nothing.
#[tokio::test]
async fn an_official_sign_in_finished_on_another_machine_delivers_the_pasted_address_to_the_servers_listener() {
    use mixdog_core_api::domain::login::LoginError;
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.expect("a local listener");
    let port = listener.local_addr().expect("its address").port();
    let page = format!("https://accounts.google.com/o/oauth2/v2/auth?client_id=c&redirect_uri=http%3A%2F%2F127.0.0.1%3A{port}%2Foauth2callback&state=st-1");
    let world = World::official(&[("FAKE_AGENT_AUTH_PAGE", &page), ("FAKE_AGENT_AUTH_UNTIL", "signed-in-on-the-page")]);
    let signed_in = world.dir.path().join("signed-in-on-the-page");
    // The server's listener: the address it is asked for signs the user in.
    let listened = tokio::spawn(async move {
        let (mut connection, _) = listener.accept().await.expect("the delivery");
        let (mut request, mut chunk) = (Vec::new(), [0_u8; 1024]);
        while !request.windows(4).any(|end| end == b"\r\n\r\n") {
            match connection.read(&mut chunk).await.expect("the request") {
                0 => break,
                read => request.extend_from_slice(&chunk[..read]),
            }
        }
        #[allow(clippy::disallowed_methods, reason = "the user signs in on the page")]
        std::fs::write(&signed_in, "").expect("the sign-in");
        connection.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.expect("the answer");
        String::from_utf8_lossy(&request).split_whitespace().nth(1).map(str::to_owned)
    });
    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    let shown = login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    assert_eq!(shown, LoginState::Authorize { url: page.clone(), manual_url: Some(page.clone()) });

    let other = login.provide(LoginInput::AuthorizationCode("http://localhost:1/oauth2callback?state=another&code=c".into())).await;
    let refused = "The address is of another sign-in. Paste the address this sign-in's page ended on.";
    assert_eq!(other, Err(LoginError::Failed(LoginFailure::Failed { code: "agentLogin".into(), message: refused.into() })));
    let pasted = "http://localhost:8085/oauth2callback?state=st-1&code=4/abc&scope=email";
    login.provide(LoginInput::AuthorizationCode(pasted.into())).await.expect("the address is delivered");
    let asked = within("the listener", listened).await.expect("the listener").expect("a request");
    let asked = url::Url::parse(&format!("http://127.0.0.1:{port}{asked}")).expect("an address");
    assert_eq!(asked.path(), "/oauth2callback");
    let query: Vec<(String, String)> = asked.query_pairs().into_owned().collect();
    assert_eq!(query, [("state".to_owned(), "st-1".to_owned()), ("code".to_owned(), "4/abc".to_owned())]);
    assert_eq!(login_state(login.as_ref(), LoginState::is_terminal).await, LoginState::Done { account: None });

    let browser = world.log().iter().find_map(|line| line.strip_prefix("official browser=").map(str::to_owned)).expect("the server's start");
    assert!(browser.contains("%s"), "the server's own browser is a command given the page: {browser:?}");
}

/// A bad pasted redirect URL or a non-2xx loopback answer submitted through `OAuthFlows::complete` ends the flow as
/// `failed` and cancels the underlying `Authenticate` login so its server process, staging home and update guard
/// (`Starting`) are released instead of blocking subsequent updates.
#[tokio::test]
async fn a_failed_pasted_redirect_through_oauth_flows_cancels_the_login_and_releases_the_update_lock() {
    use mixdog_core_api::domain::process::ProcessEvent;
    use mixdog_core_api::feed_publisher::LoginFeeds;
    use mixdog_core_api::mock::MockLimits;
    use mixdog_core_api::mock::MockScopedFeeds;
    use mixdog_core_domains::domains::ai_account::flows::DEFAULT_FLOW_TTL_MS;
    use mixdog_core_domains::domains::ai_account::flows::OAuthFlows;
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.expect("a loopback listener");
    let port = listener.local_addr().expect("a port").port();
    let page = format!("https://accounts.google.com/o/oauth2/auth?redirect_uri=http%3A%2F%2F127.0.0.1%3A{port}%2Foauth2callback&state=st-1");
    let world = World::official(&[("FAKE_AGENT_AUTH_PAGE", &page), ("FAKE_AGENT_AUTH_UNTIL", "signed-in-on-the-page")]);
    let flows = OAuthFlows::new(Duration::from_millis(DEFAULT_FLOW_TTL_MS), Arc::new(LoginFeeds::new(Arc::new(MockScopedFeeds::new(MockLimits::default())))));

    // Case 1: wrong-state pasted redirect URL fails in `complete`.
    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    let proc = world.processes.list().into_iter().find(|p| p.exit.is_none()).expect("the login server process");
    let mut events = world.processes.subscribe(&proc.handle, None).expect("process events");
    let started = flows.register(&world.preset.provider, login, world.agents.settle_login(&world.preset)).expect("the flow");
    let flow_id = started["flowId"].as_str().expect("flowId").to_owned();
    assert_eq!(started["manualCodeSupported"], true);

    let err = within("the wrong-state paste", flows.complete(&flow_id, "http://localhost:1/oauth2callback?state=another&code=c")).await.unwrap_err();
    assert_eq!(err.message(), "The address is of another sign-in. Paste the address this sign-in's page ended on.");
    assert_eq!(flows.status(&flow_id).expect("status")["state"], "failed");
    within("the cancelled login server's exit", async {
        while let Some(event) = events.next().await {
            if matches!(event, ProcessEvent::Exited { .. }) {
                break;
            }
        }
    })
    .await;
    within("the staging home's removal", async {
        while !staging_homes(&world).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;

    // `_held: Starting` must have dropped so an update can acquire `begin_update`.
    let builds = builds_of(&world);
    world.registry.offer("1.5.3", ARCHIVE);
    within("the update after failed paste", world.agents.install()).await.expect("the update");
    assert_eq!(read_json(&builds.join("installed.json"))["version"], "1.5.3");

    // Case 2: non-2xx loopback delivery also cancels and releases the login session cleanly.
    let refused = tokio::spawn(async move {
        let (mut connection, _) = listener.accept().await.expect("the delivery");
        let (mut request, mut chunk) = (Vec::new(), [0_u8; 512]);
        while !request.windows(4).any(|end| end == b"\r\n\r\n") {
            match connection.read(&mut chunk).await.expect("the request") {
                0 => break,
                read => request.extend_from_slice(&chunk[..read]),
            }
        }
        connection.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.expect("the answer");
    });
    let login = within("the second sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    let proc = world.processes.list().into_iter().find(|p| p.exit.is_none()).expect("the second login server process");
    let mut events = world.processes.subscribe(&proc.handle, None).expect("process events");
    let started = flows.register(&world.preset.provider, login, world.agents.settle_login(&world.preset)).expect("the flow");
    let flow_id = started["flowId"].as_str().expect("flowId").to_owned();

    let err = within("the 400 loopback paste", flows.complete(&flow_id, "http://localhost:8085/oauth2callback?state=st-1&code=4/abc")).await.unwrap_err();
    assert!(err.message().contains("HTTP 400"), "unexpected error: {}", err.message());
    assert_eq!(flows.status(&flow_id).expect("status")["state"], "failed");
    within("the listener", refused).await.expect("the listener");
    within("the second cancelled login server's exit", async {
        while let Some(event) = events.next().await {
            if matches!(event, ProcessEvent::Exited { .. }) {
                break;
            }
        }
    })
    .await;
    within("the second staging home's removal", async {
        while !staging_homes(&world).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;

    world.registry.offer("1.5.4", ARCHIVE);
    within("the update after 400 loopback", world.agents.install()).await.expect("the update");
    assert_eq!(read_json(&builds.join("installed.json"))["version"], "1.5.4");
    flows.cancel_all();
}

/// Where the registry's build does not run (an Intel Mac) the official server is unsupported: nothing is installed or
/// started, and no other build stands in for it.
#[tokio::test]
async fn an_official_server_that_does_not_run_on_this_system_is_unsupported_and_never_installed() {
    let world = World::of(&["antigravity"], &[], |preset, _| {
        if let Distribution::Registry { supported, .. } = &mut preset.distribution {
            *supported = false;
        }
    });
    world.registry.offer("1.5.2", ARCHIVE);
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["canInstall"]), (&json!("unsupported"), &json!(false)), "{agent}");
    within("the install", world.agents.install()).await.expect("nothing to install");
    let refused = within("the refusal", world.agents.session(&thread(), &world.preset, world.cwd(), None, None)).await.err();
    assert_eq!(refused, Some(Refusal::NotReady(Readiness::Unsupported)));
    assert!(world.registry.downloads().is_empty() && world.processes.list().is_empty(), "{:?}", world.log());
}

/// With nothing it told of itself kept, a check starts the official server in a temporary folder of its own, keeps what it
/// tells, and closes it as the end of its input closes it; the next start of the app starts nothing. A server that asks
/// for a sign-in in the browser is signed out and closed at once, and a home with no sign-in is signed out with nothing
/// started.
#[tokio::test]
async fn the_official_server_is_started_for_its_state_only_where_nothing_it_told_stands() {
    let mut world = World::official(&[("FAKE_AGENT_PLAN", "Google AI Ultra")]);
    let cache = probe_cache(world.dir.path());
    #[allow(clippy::disallowed_methods, reason = "a test forgets what the server told")]
    std::fs::remove_file(&cache).expect("the kept answers");
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["plan"]), (&json!("ready"), &json!("Google AI Ultra")), "{agent}");
    let temp = world.server_temps().pop().expect("the probe's temporary folder");
    assert!(world.processes.list().iter().all(|process| process.exit == Some(CLOSED)), "closed by the end of its input");
    assert!(!exists(&temp) && world.logged("eof") == 1, "{:?}", world.log());
    let kept = read_json(&cache);
    assert_eq!((&kept["antigravity"]["version"], &kept["antigravity"]["plan"]), (&json!("1.5.2"), &json!("Google AI Ultra")), "{kept}");

    world.restart();
    assert_eq!(world.checked().await["state"], "ready");
    assert_eq!(world.logged("start acp"), 1, "the app's start starts no server");

    #[allow(clippy::disallowed_methods, reason = "a test leaves a credential the server no longer takes")]
    {
        std::fs::write(home_of(world.dir.path(), "antigravity").join("antigravity-acp").join("acp_token.json"), "expired").expect("the credential");
        std::fs::remove_file(&cache).expect("the kept answers");
    }
    world.restart();
    assert_eq!(world.checked().await["state"], "signedOut");
    assert_eq!(world.logged("browser sign-in"), 1);
    assert!(world.processes.list().iter().all(|process| process.exit.is_some()), "{:?}", world.log());
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));

    #[allow(clippy::disallowed_methods, reason = "a test signs the home out")]
    std::fs::remove_file(home_of(world.dir.path(), "antigravity").join("antigravity-acp").join("acp_token.json")).expect("the credential");
    world.restart();
    assert_eq!(world.checked().await["state"], "signedOut");
    assert_eq!(world.logged("start acp"), 2, "a home with no sign-in starts nothing");
}

/// The official sign-in asks `authenticate` of a server of its own in a staging home and shows the page it names, with
/// no form for a code. Its success moves the sign-in into the agent's home and closes the running server, which holds
/// the account left; the next look finds the agent ready.
#[tokio::test]
async fn an_official_sign_in_runs_in_a_staging_home_and_its_success_replaces_the_running_servers_account() {
    let models = json!([{ "modelId": "gemini-a", "name": "Gemini A" }]).to_string();
    let world = World::official(&[
        ("FAKE_AGENT_ACCOUNT", "the new account"),
        ("FAKE_AGENT_AUTH_UNTIL", "signed-in-on-the-page"),
        ("FAKE_AGENT_LINGERS", "1"),
        ("FAKE_AGENT_MODELS", &models),
    ]);
    // How long the lingering servers are left to end.
    let grace = Duration::from_secs(5);
    world.agents.set_server_grace(grace);
    world.answer_in(&thread(), &world.cwd(), "whoami").await;
    let server = world.agents.running(&thread()).expect("the session's agent").connection.clone();

    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    let shown = login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    assert_eq!(shown, LoginState::Authorize { url: "https://accounts.google.com/o/oauth2/auth?state=acp".into(), manual_url: None });
    assert_eq!(login.provide(LoginInput::AuthorizationCode("a code".into())).await, Err(mixdog_core_api::domain::login::LoginError::InputNotExpected));
    assert!(!server.exited().is_cancelled() && credential_of(&world).as_deref() == Some("token"), "nothing changes before the sign-in succeeds");
    #[allow(clippy::disallowed_methods, reason = "the user signs in on the page")]
    std::fs::write(world.dir.path().join("signed-in-on-the-page"), "").expect("the sign-in");
    assert_eq!(login_state(login.as_ref(), LoginState::is_terminal).await, LoginState::Done { account: None });

    // Told done once the sign-in is the agent's: the sign-in's server, which lingers after its input ends, is still to end.
    assert_eq!(credential_of(&world).as_deref(), Some("the new account"));
    let staged =
        world.log().iter().find_map(|line| line.strip_prefix("authenticate oauth-personal GEMINI_HOME=").map(std::path::PathBuf::from)).expect("the sign-in");
    assert_ne!(staged, home_of(world.dir.path(), "antigravity"));
    assert!(exists(&staged), "the staging home goes after the sign-in's server ended");
    // The server of the account left takes no session from here and is closed.
    assert!(world.agents.running(&thread()).is_none());
    within("the end of both servers' input", async {
        while world.logged("eof") < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    pass(grace).await;
    within("the old server's exit", server.exited().cancelled()).await;
    within("the staging home's removal", async {
        while !staging_homes(&world).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;

    assert_eq!(within("the sign-in's settle", (world.agents.settle_login(&world.preset))(true)).await, Ok(true));
    assert_eq!(world.agents.status()["agents"][0]["state"], "ready");
}

/// A signed-out official server's sign-in is done once the account is the agent's, and settles only once its server,
/// signed in already, told the plan and the Gemini models in a session it opens (#423): the agent is ready with them as
/// soon as the sign-in settles, and the sign-in's server is the only one started.
#[tokio::test]
async fn an_official_sign_in_settles_once_its_own_server_told_the_models_and_plan() {
    let models = json!([{ "modelId": "gemini-a", "name": "Gemini A" }]).to_string();
    let world = World::official(&[
        ("FAKE_AGENT_PLAN", "Google AI Ultra"),
        ("FAKE_AGENT_MODELS", &models),
        ("FAKE_AGENT_AUTH_UNTIL", "signed-in-on-the-page"),
        ("FAKE_AGENT_NEW_UNTIL", "session-opens"),
    ]);
    #[allow(clippy::disallowed_methods, reason = "the agent was never signed in")]
    {
        std::fs::remove_dir_all(home_of(world.dir.path(), "antigravity").join("antigravity-acp")).expect("the home's sign-in");
        std::fs::remove_file(probe_cache(world.dir.path())).expect("what it told");
    }
    assert_eq!(world.checked().await["state"], "signedOut");

    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    #[allow(clippy::disallowed_methods, reason = "the user signs in on the page")]
    std::fs::write(world.dir.path().join("signed-in-on-the-page"), "").expect("the sign-in");
    // Done as the sign-in became the agent's: its server is asked for a session, whose answer the settle waits for.
    assert_eq!(login_state(login.as_ref(), LoginState::is_terminal).await, LoginState::Done { account: None });
    assert!(credential_of(&world).is_some(), "the sign-in is the agent's");
    let settle = (world.agents.settle_login(&world.preset))(true);
    tokio::pin!(settle);
    world.logs("session/new").await;
    tokio::select! {
        biased;
        settled = &mut settle => panic!("settled before the sign-in's server told the models: {settled:?}"),
        () = std::future::ready(()) => {}
    }
    #[allow(clippy::disallowed_methods, reason = "the server opens its session")]
    std::fs::write(world.dir.path().join("session-opens"), "").expect("the session");
    assert_eq!(within("the sign-in's settle", settle).await, Ok(true));

    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!(
        (&agent["state"], &agent["plan"], &agent["models"]),
        (&json!("ready"), &json!("Google AI Ultra"), &json!([{ "id": "gemini-a", "name": "Gemini A" }])),
        "{agent}"
    );
    assert_eq!(read_json(&probe_cache(world.dir.path()))["antigravity"]["plan"], "Google AI Ultra");
    within("the staging home's removal", async {
        while !staging_homes(&world).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert_eq!(world.logged("start acp"), 1, "only the sign-in's server: {:?}", world.log());
}

/// An official sign-in whose server opens a session but lists no model fails at its settle, saying so (#423): the
/// agent's connect does not go on to the CLI's step as if the Gemini models were there.
#[tokio::test]
async fn an_official_sign_in_whose_server_lists_no_model_fails_saying_so() {
    let world = World::official(&[("FAKE_AGENT_MODELS", "[]"), ("FAKE_AGENT_AUTH_UNTIL", "signed-in-on-the-page")]);
    #[allow(clippy::disallowed_methods, reason = "the agent was never signed in")]
    {
        std::fs::remove_dir_all(home_of(world.dir.path(), "antigravity").join("antigravity-acp")).expect("the home's sign-in");
        std::fs::remove_file(probe_cache(world.dir.path())).expect("what it told");
    }
    assert_eq!(world.checked().await["state"], "signedOut");
    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    #[allow(clippy::disallowed_methods, reason = "the user signs in on the page")]
    std::fs::write(world.dir.path().join("signed-in-on-the-page"), "").expect("the sign-in");
    assert_eq!(login_state(login.as_ref(), LoginState::is_terminal).await, LoginState::Done { account: None });
    let settled = within("the sign-in's settle", (world.agents.settle_login(&world.preset))(true)).await;
    assert_eq!(settled, Err("Antigravity is signed in, but it reported no models to run.".to_owned()));
}

/// An official server's answer that lists no Gemini model (only the CLI's models) is neither kept nor taken for one
/// kept (#423): each check asks the server again, so a Check again after the account changed finds what it lists then.
#[tokio::test]
async fn an_official_answer_listing_no_model_it_runs_is_not_reused_and_each_check_asks_again() {
    let models = json!([{ "modelId": "claude-opus-5-5", "name": "Claude Opus 5.5" }]).to_string();
    // What the server told when it last ran lists only that model.
    let world = World::official(&[("FAKE_AGENT_MODELS", &models)]);
    for checks in 1..=2 {
        let agent = world.checked().await;
        assert_eq!((&agent["state"], &agent["models"]), (&json!("ready"), &json!([])), "{agent}");
        assert_eq!(world.logged("start acp"), checks, "check {checks} asked the server: {:?}", world.log());
    }
}

/// A cancelled or failed official sign-in leaves the agent's home and its running server as they were, and its staging
/// home goes.
#[tokio::test]
async fn a_cancelled_or_failed_official_sign_in_leaves_the_agents_home_and_server_as_they_were() {
    let world = World::official(&[("FAKE_AGENT_AUTH_HANGS", "1")]);
    world.answer_in(&thread(), &world.cwd(), "whoami").await;
    let server = world.agents.running(&thread()).expect("the session's agent").connection.clone();
    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    login.cancel();
    assert_eq!(login_state(login.as_ref(), LoginState::is_terminal).await, LoginState::Cancelled);
    within("the staging home's removal", async {
        while !staging_homes(&world).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(!server.exited().is_cancelled() && world.agents.running(&thread()).is_some());
    assert_eq!(credential_of(&world).as_deref(), Some("token"));

    let failing = World::official(&[("FAKE_AGENT_AUTH_FAILS", "the browser was closed")]);
    let login = within("the sign-in's start", failing.agents.begin_login(&failing.preset)).await.expect("the sign-in starts");
    let ended = login_state(login.as_ref(), LoginState::is_terminal).await;
    assert_eq!(ended, LoginState::Failed(LoginFailure::Failed { code: "agentLogin".into(), message: "the browser was closed".into() }));
    within("the staging home's removal", async {
        while !staging_homes(&failing).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert_eq!(credential_of(&failing).as_deref(), Some("token"));
}

/// The official server is signed out with `logout` on its running server, which is then closed, or on one started for it
/// in a temporary folder of its own; its sign-in leaves its home and what it told of the account is forgotten. Only the
/// CLI's sign-out is the vendor's sign-in outside Mixdog, and only the official server opens its page itself.
#[tokio::test]
async fn the_official_server_signs_out_with_logout_on_its_running_server_or_a_short_lived_one() {
    let world = World::official(&[]);
    assert_eq!(world.checked().await["canSignOut"], true);
    world.answer_in(&thread(), &world.cwd(), "whoami").await;
    let server = world.agents.running(&thread()).expect("the session's agent").connection.clone();
    assert_eq!(within("the sign-out", world.agents.sign_out(&world.preset)).await, Ok(()));
    assert_eq!((world.logged("logout"), world.logged("start acp")), (1, 1), "{:?}", world.log());
    assert_eq!(world.exit_of(server.handle()), Some(CLOSED));
    assert_eq!(credential_of(&world), None);
    assert!(read_json(&probe_cache(world.dir.path())).get("antigravity").is_none());
    assert_eq!(world.agents.status()["agents"][0]["state"], "signedOut");

    let idle = World::official(&[]);
    assert_eq!(idle.checked().await["state"], "ready");
    assert_eq!(within("the sign-out", idle.agents.sign_out(&idle.preset)).await, Ok(()));
    assert_eq!((idle.logged("logout"), idle.server_temps().len()), (1, 1), "{:?}", idle.log());
    assert!(idle.processes.list().iter().all(|process| process.exit == Some(CLOSED)));
    assert!(idle.server_temps().iter().all(|temp| !exists(temp)));
    assert_eq!(idle.agents.status()["agents"][0]["state"], "signedOut");

    let both = World::of(&["antigravity", "antigravity-cli"], &[], |_, _| {});
    both.checked().await;
    within("the CLI's check", both.agents.look(&both.presets[1])).await;
    let status = both.agents.status();
    let flags = |agent: &Value| (agent["loginOpensBrowser"].clone(), agent["sharesExternalSignIn"].clone());
    assert_eq!(
        (flags(&status["agents"][0]), flags(&status["agents"][1])),
        ((json!(false), json!(false)), (json!(cfg!(windows) || cfg!(target_os = "macos")), json!(true)))
    );
}

/// A sign-out asked while one of the same agent is under way (a second window, a second press) is refused at once: the
/// server is asked to log out once, and the sign-out under way ends as it would alone.
#[tokio::test]
async fn a_sign_out_asked_while_one_is_under_way_is_refused_and_the_server_logs_out_once() {
    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");

    let (first, second) = within("both sign-outs", async { tokio::join!(world.agents.sign_out(&world.preset), world.agents.sign_out(&world.preset)) }).await;

    assert_eq!(first, Ok(()));
    assert_eq!(second, Err("Antigravity is already signing out.".to_owned()));
    assert_eq!(world.logged("logout"), 1, "{:?}", world.log());
    assert_eq!(world.agents.status()["agents"][0]["state"], "signedOut");
}

/// The app's stop waits for a server whose retirement began before it, closed by the end of its input with nothing it
/// unpacked left, and no server starts once the stop began.
#[tokio::test]
async fn the_apps_stop_waits_for_a_retiring_server_and_no_server_starts_after_it() {
    let world = World::official_shared(&[]);
    let keeper = ThreadId::from("sess_keeper");
    world.answer_in(&keeper, &world.cwd(), "whoami").await;
    let server = world.agents.running(&keeper).expect("the keeper's agent").connection.clone();
    for n in 0..4 {
        let thread = ThreadId::from(format!("sess_{n}"));
        world.answer_in(&thread, &world.cwd(), "whoami").await;
        world.agents.release(&thread);
    }
    let temp = world.server_temps().pop().expect("the server's temporary folder");
    // The last session leaves it: its retirement begins in a task of its own.
    world.agents.release(&keeper);
    within("the stop", world.agents.shutdown()).await;
    assert_eq!(world.exit_of(server.handle()), Some(CLOSED));
    assert!(!exists(&temp), "{temp:?}");

    let started = world.server_temps().len();
    let late = within("a start after the stop", world.agents.session(&ThreadId::from("sess_late"), &world.preset, world.cwd(), None, None)).await;
    assert!(matches!(late, Err(Refusal::Closed)));
    assert_eq!(world.server_temps().len(), started, "{:?}", world.log());
    assert!(world.server_temps().iter().all(|temp| !exists(temp)), "{:?}", world.log());
}
