//! Installing, updating, checking and signing in an agent CLI.

use super::*;

/// A world whose CLI is on no `PATH` and under no variable's folder: it is found only as the file it is, as in a folder
/// a package manager links its programs into.
fn found_only_as_its_file(settings: &[(&str, &str)]) -> World {
    World::build(settings, |preset, _| {
        let fake = std::mem::replace(&mut preset.command, "mixdog-acp-no-such-cli".into());
        preset.distribution = Distribution::Cli { installer: None, installed_at: vec![Location { env: None, path: fake }], update_args: None };
    })
}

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
async fn a_failed_install_says_what_failed() {
    let world = uninstalled(&[("FAKE_AGENT_INSTALL_FAILS", "no route to the download server")]);
    let failed = within("the install", world.agents.install()).await.expect_err("the install fails");
    assert_eq!(failed, "Antigravity could not be installed: no route to the download server");
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!(agent["state"], "notInstalled");
    assert_eq!(agent["lastError"], json!({ "action": "install", "message": "no route to the download server" }));
    world.all_exited().await;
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

/// Connecting Antigravity on a clean machine the official server runs on takes its steps in order (#423): the install
/// installs the official server and ends at its Gemini sign-in, with nothing of the CLI installed, updated or started and
/// the CLI's sign-in refused for it; once that sign-in settled with its models, the CLI is looked at again, and the next
/// install installs it.
#[tokio::test]
async fn connecting_antigravity_takes_the_gemini_step_before_anything_of_the_cli() {
    let models = json!([{ "modelId": "gemini-a", "name": "Gemini A" }, { "modelId": "claude-opus-5-5", "name": "Claude Opus 5.5" }]).to_string();
    let settings = [("FAKE_AGENT_MODELS", models.as_str()), ("FAKE_AGENT_AUTH_UNTIL", "signed-in-on-the-page")];
    let mut world = World::of(&["antigravity", "antigravity-cli"], &settings, |_, dir| {
        #[allow(clippy::disallowed_methods, reason = "a clean machine: no build of the official server, no sign-in, nothing it told")]
        {
            std::fs::remove_file(dir.join("acp-agents").join("bin").join("antigravity").join("installed.json")).expect("the install");
            std::fs::remove_dir_all(home_of(dir, "antigravity").join("antigravity-acp")).expect("the home's sign-in");
            std::fs::remove_file(probe_cache(dir)).expect("what it told");
        }
    });
    let dir = world.dir.path().to_path_buf();
    make_uninstalled(&mut world.presets[1], &dir);
    world.restart();
    world.registry.offer("1.5.2", ARCHIVE);
    let cli = world.presets[1].clone();

    within("the install", world.agents.install()).await.expect("the install ends at the Gemini sign-in");
    let agents = world.agents.status()["agents"].clone();
    assert_eq!((&agents[0]["state"], &agents[1]["state"]), (&json!("signedOut"), &json!("waiting")), "{agents}");
    let step = "Finish Antigravity's step 1 first: Antigravity is signed out. Sign in to it in Settings.";
    assert_eq!(agents[1]["message"], step);
    assert_eq!(world.registry.downloads(), [ARCHIVE]);
    let refused = within("the CLI's sign-in", world.agents.begin_login(&cli)).await.err();
    assert_eq!(refused.as_deref(), Some(step));
    assert!(world.log().is_empty(), "nothing of the CLI ran: {:?}", world.log());

    let login = within("the Gemini sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    #[allow(clippy::disallowed_methods, reason = "the user signs in on the page")]
    std::fs::write(world.dir.path().join("signed-in-on-the-page"), "").expect("the sign-in");
    assert_eq!(login_state(login.as_ref(), LoginState::is_terminal).await, LoginState::Done { account: None });
    assert_eq!(within("the sign-in's settle", (world.agents.settle_login(&world.preset))(true)).await, Ok(true));
    assert_eq!(within("the CLI's check", world.agents.look(&cli)).await, Some(Readiness::NotInstalled));
    assert_eq!(world.logged("install"), 0, "a check installs nothing");

    within("the CLI's install", world.agents.install()).await.expect("the CLI's step is installed");
    let agents = world.agents.status()["agents"].clone();
    assert_eq!((&agents[0]["state"], &agents[1]["state"]), (&json!("ready"), &json!("ready")), "{agents}");
    assert_eq!(world.logged("install"), 1);
}

/// A CLI installed and signed in while the official server is not (a profile of v1.5.0) is used as it was (#423): after
/// the first look Settings starts and after a check again, it is ready, the picker lists its models and a turn runs on
/// it, while Settings names the Gemini step as still to do. One not signed in yet is not signed in before that step.
#[tokio::test]
async fn a_cli_signed_in_before_the_gemini_step_serves_as_it_did_and_a_signed_out_one_waits_on_it() {
    let models = json!([{ "modelId": "gemini-a", "name": "Gemini A" }, { "modelId": "claude-opus-5-5", "name": "Claude Opus 5.5" }]).to_string();
    let no_official = |_: &mut AgentPreset, dir: &std::path::Path| {
        #[allow(clippy::disallowed_methods, reason = "a machine the official server was never installed on")]
        std::fs::remove_file(dir.join("acp-agents").join("bin").join("antigravity").join("installed.json")).expect("the install");
    };
    let world = World::of(&["antigravity", "antigravity-cli"], &[("FAKE_AGENT_MODELS", models.as_str())], no_official);
    let cli = world.presets[1].clone();
    for first in [true, false] {
        if first {
            world.agents.status();
        } else {
            world.agents.recheck();
        }
        assert!(matches!(within("the CLI's check", world.agents.look(&cli)).await, Some(Readiness::Ready { .. })));
        let agents = world.agents.status()["agents"].clone();
        assert_eq!((&agents[0]["state"], &agents[1]["state"]), (&json!("notInstalled"), &json!("ready")), "{agents}");
        let rows = world.agents.picker_rows();
        let listed: Vec<(&str, &str)> = rows.iter().map(|row| (row["provider"].as_str().unwrap(), row["id"].as_str().unwrap())).collect();
        assert_eq!(listed, [("acp-antigravity-cli", "claude-opus-5-5")]);
        let end = within("the turn", world.serve_on(&cli, "claude-opus-5-5")).await;
        assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    }

    let signed_out = World::of(&["antigravity", "antigravity-cli"], &[("FAKE_AGENT_SIGNED_OUT", "1")], no_official);
    let cli = signed_out.presets[1].clone();
    let found = within("the CLI's check", signed_out.agents.look(&cli)).await;
    let Some(Readiness::Waiting { message }) = found else { panic!("the CLI waits on the Gemini step: {found:?}") };
    assert!(message.starts_with("Finish Antigravity's step 1 first: "), "{message}");
    let refused = within("the CLI's sign-in", signed_out.agents.begin_login(&cli)).await.err();
    assert_eq!(refused, Some(message));
    signed_out.all_exited().await;
    assert_eq!(signed_out.logged("login"), 0, "{:?}", signed_out.log());
}

/// The CLI waits on nothing of the official server's check (#423): while that check never ends (an update of the
/// official server whose download never finishes), a turn on the CLI's route completes and the picker lists the CLI's
/// models, the CLI's own check having taken the official server as not checked yet.
#[tokio::test]
async fn a_turn_on_the_cli_waits_on_nothing_of_an_official_check_that_never_ends() {
    let models = json!([{ "modelId": "gemini-a", "name": "Gemini A" }, { "modelId": "claude-opus-5-5", "name": "Claude Opus 5.5" }]).to_string();
    let world = World::of(&["antigravity", "antigravity-cli"], &[("FAKE_AGENT_MODELS", models.as_str())], |_, _| {});
    world.registry.offer("1.5.9", ARCHIVE);
    world.registry.hangs.store(true, Ordering::SeqCst);
    let downloading = world.registry.entered.notified();
    tokio::pin!(downloading);
    downloading.as_mut().enable();
    world.agents.status();
    within("the official server's download", downloading).await;

    let cli = world.presets[1].clone();
    let end = within("the turn", world.serve_on(&cli, "claude-opus-5-5")).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    let rows = world.agents.picker_rows();
    let listed: Vec<(&str, &str)> = rows.iter().map(|row| (row["provider"].as_str().unwrap(), row["id"].as_str().unwrap())).collect();
    assert_eq!(listed, [("acp-antigravity-cli", "claude-opus-5-5")]);
    assert_eq!(world.agents.status()["agents"][0]["state"], "updating", "the official server's check is still under way");
}

#[tokio::test]
async fn a_cli_on_no_path_and_under_no_variables_folder_is_found_as_the_file_it_is() {
    let world = found_only_as_its_file(&[]);
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["version"]), (&json!("ready"), &json!("1.5.1")), "{agent}");
}

/// A sign-in begun before any check runs the CLI where a look finds it, not a command `PATH` does not have.
#[tokio::test]
async fn a_sign_in_begun_before_any_check_runs_the_cli_where_it_is_found() {
    let world = found_only_as_its_file(&[("FAKE_AGENT_SIGNED_OUT", "1")]);
    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts on the CLI found");
    let shown = login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    assert!(matches!(shown, LoginState::Authorize { .. }), "{shown:?}");
    login.cancel();
    assert_eq!(login_state(login.as_ref(), LoginState::is_terminal).await, LoginState::Cancelled);
    world.all_exited().await;
}

/// A CLI sign-in begun while the agents are on, switched off while it still looks for the CLI, starts nothing (#419).
#[tokio::test]
async fn a_cli_sign_in_switched_off_while_it_looks_for_the_cli_starts_nothing() {
    let world = World::new(&[("FAKE_AGENT_INIT_UNTIL", "initialize-answers")]);
    let begun = world.agents.begin_login(&world.preset);
    let off = async {
        world.logs("initialize").await;
        world.enabled.store(false, Ordering::SeqCst);
        world.agents.status();
    };
    let (begun, ()) = within("the sign-in's start", async { tokio::join!(begun, off) }).await;
    assert_eq!(begun.err().as_deref(), Some("ACP agents were turned off before the sign-in started."));
    world.all_exited().await;
    assert_eq!(world.logged("login"), 0, "{:?}", world.log());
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

/// A turn that ends the update the Gemini step's end started (#423) starts nothing more of the CLI than its own agent:
/// the check it ended starts no other.
#[tokio::test]
async fn a_turn_that_ends_the_update_after_the_gemini_step_starts_no_further_cli_run() {
    let models = json!([{ "modelId": "gemini-a", "name": "Gemini A" }, { "modelId": "claude-opus-5-5", "name": "Claude Opus 5.5" }]).to_string();
    let world = World::of(&["antigravity", "antigravity-cli"], &[("FAKE_AGENT_MODELS", models.as_str()), ("FAKE_AGENT_UPDATE_HANGS", "1")], |_, _| {});
    let cli = world.presets[1].clone();
    // Looked at before the official server was, the CLI is ready with its update held back on the Gemini step.
    assert!(matches!(within("the CLI's look", world.agents.look(&cli)).await, Some(Readiness::Ready { .. })));
    // That step found done, the update it held back runs.
    within("the official server's look", world.agents.look(&world.preset)).await;
    world.logs("update").await;
    let (versions, starts) = (world.logged("version"), world.logged("start acp"));

    let end = within("the turn", world.serve_on(&cli, "claude-opus-5-5")).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    world.agents.release(&thread());
    world.all_exited().await;
    assert_eq!((world.logged("version"), world.logged("start acp")), (versions, starts + 1), "{:?}", world.log());
}

/// A version run that fails is a failed check in the CLI's own words, whatever version it printed beside them.
#[tokio::test]
async fn a_version_run_that_fails_is_a_failed_check_in_the_clis_words() {
    let why = "error while loading shared libraries: libsecret-1.so.0";
    let world = World::new(&[("FAKE_AGENT_VERSION_FAILS", why)]);
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["message"]), (&json!("failed"), &json!(why)), "{agent}");
    assert_eq!(world.logged("start acp"), 0, "a CLI whose version run failed is not started");
}

/// What changes the account an agent's quota was read of (a sign-in settled, a sign-out, the feature turned off) reaches
/// the callback bound for it, with the agent's id; only the settled sign-in asks for the next reading to be taken at
/// once. A sign-in begun changes nothing until it settles: the account and its reading stay.
#[tokio::test]
async fn each_change_of_an_agents_account_reaches_the_bound_callback() {
    let world = World::new(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let told: Arc<Mutex<Vec<(String, AccountEvent)>>> = Arc::default();
    world.agents.bind_account_change({
        let told = told.clone();
        Arc::new(move |id: &str, event: AccountEvent| told.lock().unwrap().push((id.to_owned(), event)))
    });
    let id = world.preset.id.clone();
    let seen = || told.lock().unwrap().clone();

    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    assert_eq!(seen(), [], "a sign-in begun");
    login.cancel();

    // The look the settle makes finds the CLI ready (askable), then the sign-in is told.
    assert_eq!(within("the sign-in's settle", (world.agents.settle_login(&world.preset))(true)).await, Ok(true));
    assert_eq!(seen(), [(id.clone(), AccountEvent::Askable), (id.clone(), AccountEvent::SignedIn)], "a sign-in settled");

    assert_eq!(within("the sign-out", world.agents.sign_out(&world.preset)).await, Ok(()));
    let after_sign_out = seen();
    assert!(after_sign_out.len() > 2 && after_sign_out[2..].iter().all(|told| told == &(id.clone(), AccountEvent::Left)), "a sign-out: {after_sign_out:?}");

    let before_off = after_sign_out.len();
    world.enabled.store(false, Ordering::SeqCst);
    world.agents.status();
    assert_eq!(seen()[before_off..], [(id, AccountEvent::Left)], "the feature turned off");
}

/// A turn that finds the CLI signed out, which the user did outside the app, is the account leaving: the bound callback
/// is told it as a sign-out is, and the agent has no quota to report from then on.
#[tokio::test]
async fn a_turn_whose_open_finds_the_cli_signed_out_tells_the_bound_callback_the_account_left() {
    let world = World::new(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let told: Arc<Mutex<Vec<AccountEvent>>> = Arc::default();
    world.agents.bind_account_change({
        let told = told.clone();
        Arc::new(move |_: &str, event: AccountEvent| told.lock().unwrap().push(event))
    });
    assert!(world.agents.reports_usage(&world.preset));

    #[allow(clippy::disallowed_methods, reason = "a test signs the fake agent out as the user would outside the app")]
    std::fs::write(world.dir.path().join("signed-out"), "signed out").expect("the fake's sign-out");
    let end = world.ask(&Surface::default(), "hello", Turns::default()).await;
    assert!(matches!(end, TurnEnd::Failed { code: Some(-32000), .. }), "{end:?}");

    assert_eq!(world.agents.status()["agents"][0]["state"], "signedOut");
    let told = told.lock().unwrap().clone();
    assert!(!told.is_empty() && told.iter().all(|event| *event == AccountEvent::Left), "{told:?}");
    assert!(!world.agents.reports_usage(&world.preset));
}

/// A check that finds the CLI ready tells the core its quota can be asked now; one that finds it signed out tells
/// it the account is gone. A check that ends with nothing says nothing.
#[tokio::test]
async fn a_check_that_finds_the_cli_ready_or_signed_out_is_told_to_the_bound_callback() {
    let world = World::new(&[]);
    let told: Arc<Mutex<Vec<AccountEvent>>> = Arc::default();
    world.agents.bind_account_change({
        let told = told.clone();
        Arc::new(move |_: &str, event: AccountEvent| told.lock().unwrap().push(event))
    });
    assert_eq!(world.checked().await["state"], "ready");
    assert_eq!(*told.lock().unwrap(), [AccountEvent::Askable]);

    let signed_out = World::new(&[("FAKE_AGENT_SIGNED_OUT", "1")]);
    let told: Arc<Mutex<Vec<AccountEvent>>> = Arc::default();
    signed_out.agents.bind_account_change({
        let told = told.clone();
        Arc::new(move |_: &str, event: AccountEvent| told.lock().unwrap().push(event))
    });
    assert_eq!(signed_out.checked().await["state"], "signedOut");
    assert_eq!(*told.lock().unwrap(), [AccountEvent::Left]);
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
