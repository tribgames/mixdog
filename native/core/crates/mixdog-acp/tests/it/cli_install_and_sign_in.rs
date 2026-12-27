//! Installing, updating, checking and signing in an agent CLI.

use super::*;

#[tokio::test]
async fn a_missing_cli_is_installed_by_the_feature_and_found_without_a_restart() {
    let world = uninstalled(&[]);
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["canInstall"]), (&json!("notInstalled"), &json!(true)));
    assert_eq!(world.logged("install"), 0, "a check installs nothing");

    within("the install", world.agents.install()).await.expect("the install");
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["version"], &agent["lastError"]), (&json!("ready"), &json!("1.5.1"), &Value::Null));
    assert_eq!(world.logged("install"), 1);
    // A session starts on the CLI where the installer put it.
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert!(completed_text(&end).starts_with("session=sess-1"), "{end:?}");
}

#[tokio::test]
async fn turning_the_feature_off_ends_a_running_install_at_once() {
    let world = uninstalled(&[("FAKE_AGENT_INSTALL_HANGS", "1")]);
    let installing = world.agents.install();
    let off = async {
        while world.logged("install") == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(world.agents.status()["agents"][0]["state"], "installing");
        // The switch is written and the value read again, as the settings call does while the install call still waits.
        world.enabled.store(false, Ordering::SeqCst);
        assert_eq!(world.agents.status()["agents"][0]["state"], "off");
    };
    let (installed, ()) = within("the install's end", async { tokio::join!(installing, off) }).await;
    assert_eq!(installed, Err("ACP agents were turned off before the install ended.".to_owned()));
    world.all_exited().await;
    assert_eq!(world.logged("install"), 1);
}

#[tokio::test]
async fn a_newer_version_is_fetched_at_the_features_check_and_never_under_a_running_session() {
    let world = World::new(&[("FAKE_AGENT_VERSION", "1.5.1"), ("FAKE_AGENT_UPDATE_TO", "1.6.0")]);
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["version"]), (&json!("ready"), &json!("1.6.0")));
    assert_eq!(world.logged("update"), 1);

    // A session's agent runs on the CLI: a check leaves the CLI as it is.
    within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert_eq!(world.checked().await["state"], "ready");
    assert_eq!(world.logged("update"), 1);

    let session = world.agents.running(&thread()).expect("the session's agent");
    world.agents.release(&thread());
    within("the agent's exit", session.connection.exited().cancelled()).await;
    world.checked().await;
    assert_eq!(world.logged("update"), 2);
}

#[tokio::test]
async fn a_failed_update_keeps_the_working_cli_and_is_reported_once() {
    let world = World::new(&[("FAKE_AGENT_UPDATE_FAILS", "the download was interrupted")]);
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["version"]), (&json!("ready"), &json!("1.5.1")));
    assert_eq!(agent["lastError"], json!({ "action": "update", "message": "the download was interrupted" }));
    assert_eq!(world.logged("update"), 1, "a failed update is not tried again by the check that ran it");
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
}

/// The official server's install is the agent's first step (#423): where its build cannot be had, the install ends there,
/// telling why, and the CLI after it is not installed but waits on that step. Where the official server does not run on
/// this system, the CLI's step is the agent's only one, and is installed.
#[tokio::test]
async fn an_install_whose_official_step_fails_installs_no_cli_after_it() {
    let mut world = World::of(&["antigravity", "antigravity-cli"], &[], |_, dir| {
        #[allow(clippy::disallowed_methods, reason = "a test removes the build it installed")]
        std::fs::remove_file(dir.join("acp-agents").join("bin").join("antigravity").join("installed.json")).expect("the install");
    });
    let dir = world.dir.path().to_path_buf();
    make_uninstalled(&mut world.presets[1], &dir);
    world.restart();
    let failed = within("the install", world.agents.install()).await.expect_err("the official server's install fails");
    assert_eq!(failed, "Antigravity could not be installed: the registry cannot be reached");
    within("the CLI's look", world.agents.look(&world.presets[1])).await;
    let agents = world.agents.status()["agents"].clone();
    assert_eq!(
        (&agents[0]["state"], &agents[0]["lastError"]["action"], &agents[1]["state"]),
        (&json!("notInstalled"), &json!("install"), &json!("waiting")),
        "{agents}"
    );
    assert_eq!(world.logged("install"), 0, "the CLI's installer never ran");

    let mut unsupported = World::of(&["antigravity", "antigravity-cli"], &[], |preset, _| {
        if let Distribution::Registry { supported, .. } = &mut preset.distribution {
            *supported = false;
        }
    });
    let dir = unsupported.dir.path().to_path_buf();
    make_uninstalled(&mut unsupported.presets[1], &dir);
    unsupported.restart();
    within("the install", unsupported.agents.install()).await.expect("the CLI's step is installed");
    let agents = unsupported.agents.status()["agents"].clone();
    assert_eq!((&agents[0]["state"], &agents[1]["state"]), (&json!("unsupported"), &json!("ready")), "{agents}");
    assert_eq!(unsupported.logged("install"), 1);
}

/// An update that never ends holds no turn: the turn ends it, and runs on the CLI as it was before it.
#[tokio::test]
async fn a_turn_ends_an_update_that_never_ends_and_runs_on_the_cli_as_it_was() {
    let world = World::new(&[("FAKE_AGENT_UPDATE_HANGS", "1")]);
    world.agents.recheck();
    world.logs("update").await;
    assert_eq!(world.agents.status()["agents"][0]["state"], "updating");
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert!(completed_text(&end).starts_with("session=sess-1"), "{end:?}");
    assert_eq!(world.agents.status()["agents"][0]["state"], "ready");
    // The update ended with its check: once the session's agent is gone, nothing of it runs.
    let session = world.agents.running(&thread()).expect("the session's agent");
    world.agents.release(&thread());
    within("the agent's exit", session.connection.exited().cancelled()).await;
    world.all_exited().await;
    assert_eq!(world.logged("update"), 1);
}

#[tokio::test]
async fn a_sign_in_shows_the_clis_page_takes_its_code_and_leaves_the_agent_ready() {
    let world = World::new(&[("FAKE_AGENT_SIGNED_OUT", "1")]);
    assert_eq!(world.checked().await["state"], "signedOut");

    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    let shown = login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    let page = "https://accounts.example/o/oauth2/auth?state=fake".to_owned();
    assert_eq!(shown, LoginState::Authorize { url: page.clone(), manual_url: Some(page) });
    login.provide(LoginInput::AuthorizationCode("good-code".into())).await.expect("the code is taken");
    assert_eq!(login_state(login.as_ref(), LoginState::is_terminal).await, LoginState::Done { account: None });

    // The state moves with no toggle: the next look finds the CLI signed in.
    let found = within("the look", world.agents.look(&world.preset)).await;
    assert!(matches!(found, Some(Readiness::Ready { .. })), "{found:?}");
    assert_eq!(world.agents.status()["agents"][0]["state"], "ready");
}

#[tokio::test]
async fn a_refused_and_a_cancelled_sign_in_are_told_apart_and_leave_no_process() {
    let world = World::new(&[("FAKE_AGENT_SIGNED_OUT", "1")]);
    let refused = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    login_state(refused.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    refused.provide(LoginInput::AuthorizationCode("wrong".into())).await.expect("the code is taken");
    let ended = login_state(refused.as_ref(), LoginState::is_terminal).await;
    assert_eq!(ended, LoginState::Failed(LoginFailure::Failed { code: "agentLogin".into(), message: "The code was not accepted.".into() }));

    let cancelled = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    login_state(cancelled.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    cancelled.cancel();
    assert_eq!(login_state(cancelled.as_ref(), LoginState::is_terminal).await, LoginState::Cancelled);
    world.all_exited().await;
    assert_eq!(world.checked().await["state"], "signedOut");
}

#[tokio::test]
async fn a_check_of_a_cli_that_never_answers_ends_with_the_feature_and_leaves_no_process() {
    let world = World::new(&[("FAKE_AGENT_SILENT_NEW", "1")]);
    // Asking for a check returns at once; the value says it runs.
    world.agents.recheck();
    assert_eq!(world.agents.status()["agents"][0]["state"], "checking");
    within("the check to reach the agent", async {
        while world.logged("session/new") == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    // A turn that finds the check running waits for that one and starts no other.
    let asking = thread();
    let waiting = world.agents.session(&asking, &world.preset, world.cwd(), None, None);
    let off = async {
        world.enabled.store(false, Ordering::SeqCst);
        assert_eq!(world.agents.status()["agents"][0]["state"], "off");
    };
    let (refused, ()) = within("the check's end", async { tokio::join!(waiting, off) }).await;
    assert_eq!(refused.err(), Some(Refusal::Off));
    world.all_exited().await;
    assert_eq!(world.logged("start acp"), 1);
}
