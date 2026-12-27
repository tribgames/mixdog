//! `runSlashCommand`, the prompt submit and the Tab workflow cycle against a recording fake host: which opener or store call
//! each command reaches, what it reports, and when a busy state refuses it (ports of `slash-dispatch.test.mjs`,
//! `prompt-submit.test.mjs` and `prompt-submit/provider-prompts.test.mjs`).

mod slash_support;

use mixdog_tui::slash::host::{PromptSurface, SlashHost};
use mixdog_tui::slash::submit::panel_write;
use mixdog_tui::slash::{on_submit, run_slash_command};
use serde_json::{Value, json};
use slash_support::{Fake, prompt_from};

fn ok(value: Value) -> Result<Value, String> {
    Ok(value)
}

/// The fake store of `slash-dispatch.test.mjs`'s harness.
fn harness() -> Fake {
    let mut fake = Fake::new();
    fake.script("setModel", ok(json!(true)));
    fake.script("setWorkflow", ok(json!({"id": "review"})));
    fake.script("setOutputStyle", ok(json!({"current": {"id": "simple"}})));
    fake.script("getOutputStyle", ok(json!({"current": {"label": "Simple"}})));
    fake.script("listThemes", ok(json!([{"id": "dawn", "label": "Dawn"}, {"id": "dusk", "label": "Dusk"}])));
    fake.script("getTheme", ok(json!("dusk")));
    fake.script("setTheme", ok(json!({"id": "dawn"})));
    fake.script("setEffort", ok(json!("high")));
    fake.script("setFast", ok(json!(false)));
    fake.script("toggleFast", ok(json!(true)));
    fake.script("setAutoClear", ok(json!({"enabled": true, "idleMs": 600_000})));
    fake.script("getAutoClear", ok(json!({"enabled": true, "idleMs": 300_000})));
    fake.script("compact", ok(json!({"changed": true})));
    fake.script("newSession", ok(json!(true)));
    fake.script("clear", ok(Value::Null));
    fake.script("resume", ok(json!(true)));
    fake.script("memoryControl", ok(Value::Null));
    fake.script("goalControl", ok(json!({"message": "Goal paused."})));
    fake.script("inheritSession", ok(json!({"messages": 4, "sessionId": "s9"})));
    fake
}

fn names(fake: &Fake) -> Vec<String> {
    fake.call_names()
}

#[test]
fn argument_forms_write_through_the_store_and_report_the_outcome() {
    let mut fake = harness();
    for (command, arg) in [
        ("model", "gpt-x"),
        ("workflow", "review"),
        ("outputstyle", "simple"),
        ("outputstyle", "status"),
        ("theme", "Dawn"),
        ("theme", "status"),
        ("theme", "nope"),
        ("effort", "high"),
        ("fast", "off"),
        ("fast", ""),
        ("fast", "maybe"),
        ("autoclear", "10m"),
        ("autoclear", "status"),
        ("memory", "search x"),
        ("project", "C:/other"),
        ("goal", "pause"),
    ] {
        run_slash_command(&mut fake, command, arg);
    }
    let called = names(&fake);
    assert_eq!(
        called,
        [
            "setModel",
            "setWorkflow",
            "setOutputStyle",
            "getOutputStyle",
            "listThemes",
            "setTheme",
            "listThemes",
            "getTheme",
            "listThemes",
            "setEffort",
            "setFast",
            "toggleFast",
            "setAutoClear",
            "getAutoClear",
            "memoryControl",
            "goalControl"
        ]
    );
    assert_eq!(fake.calls().iter().find(|call| call[1] == "setAutoClear").map(|call| call[2].clone()), Some(json!([{"duration": "10m"}])));
    assert_eq!(fake.calls().iter().find(|call| call[1] == "memoryControl").map(|call| call[2].clone()), Some(json!([{"action": "search"}])));
    assert!(fake.log.contains(&json!(["enterProject", "C:/other"])));
    let messages = fake.messages();
    for expected in [
        "Model saved \u{b7} new sessions",
        "Workflow saved \u{b7} new sessions",
        "Output style set to simple.",
        "Output style: Simple",
        "Theme set to dawn",
        "Theme: Dusk",
        "usage: /theme [id]. Available: dawn, dusk",
        "Effort set to high",
        "Fast mode off for openai/gpt-5",
        "usage: /fast [on|off|ultra]",
        // The real `formatDuration` (the Node test stubbed it as whole minutes): 600000 ms is "10m 0s".
        "autoclear on \u{b7} idle 10m 0s",
        "Goal paused.",
    ] {
        assert!(messages.iter().any(|message| message == expected), "{expected}: {messages:?}");
    }
}

#[test]
fn busy_guards_refuse_the_destructive_session_commands_and_say_so() {
    let mut fake = harness();
    fake.state.busy = true;
    for command in ["clear", "outputstyle", "compact", "resume", "inherit", "fork"] {
        let arg = if command == "outputstyle" { "x" } else { "" };
        assert!(!run_slash_command(&mut fake, command, arg), "{command}");
    }
    assert_eq!(
        fake.messages(),
        [
            "wait for the current session command to finish before /clear",
            "wait for the current turn to finish before /OutputStyle",
            "wait for the current turn to finish before /compact",
            "wait for the current turn to finish before /resume",
            "wait for the current turn to finish before /inherit",
            "wait for the current turn to finish before /fork",
        ]
    );
    let mut busy_command = harness();
    busy_command.state.command_busy = true;
    assert!(!run_slash_command(&mut busy_command, "doctor", ""));
    assert!(!run_slash_command(&mut busy_command, "new", ""));
}

#[test]
fn session_commands_report_their_outcomes() {
    let mut fake = harness();
    for (reply, expected) in [
        (json!({"changed": true}), "Compact done."),
        (json!({"changed": false, "reason": "too small"}), "too small"),
        (json!({"changed": false}), "nothing to compact"),
        (Value::Null, "Compact failed."),
        (json!({"error": "x"}), "Compact failed: x"),
        (
            json!({"error": "Compact failed on OpenAI OAuth gpt-5-mini: Provider is rate-limited (retry in 90s)."}),
            "Compact failed on OpenAI OAuth gpt-5-mini: Provider is rate-limited (retry in 90s).",
        ),
        (
            json!({"error": "Compact failed on OpenAI OAuth gpt-5-mini: The request exceeds the size limit."}),
            "Compact failed on OpenAI OAuth gpt-5-mini: The request exceeds the size limit.",
        ),
    ] {
        fake.script("compact", Ok(reply));
        let before = fake.log.len();
        run_slash_command(&mut fake, "compact", "");
        let reported: Vec<String> =
            fake.log[before..].iter().filter(|entry| entry[0] == "notice").map(|entry| entry[1].as_str().unwrap_or_default().to_owned()).collect();
        assert_eq!(reported, [expected], "{expected}");
    }
    let mut fake = harness();
    for (command, arg) in
        [("new", ""), ("clear", ""), ("resume", "abc"), ("fork", ""), ("inherit", ""), ("schedules", ""), ("doctor", ""), ("quit", ""), ("bogus", "")]
    {
        run_slash_command(&mut fake, command, arg);
    }
    assert_eq!(names(&fake), ["newSession", "clear", "resume", "inheritSession", "inheritSession"]);
    let messages = fake.messages();
    for expected in ["Resumed abc", "forked 4 messages into s9", "Schedules and webhooks are managed in the Mixdog desktop app", "unknown command: /bogus"] {
        assert!(messages.iter().any(|message| message == expected), "{expected}");
    }
    assert!(fake.log.contains(&json!(["doctor"])));
    assert!(fake.log.contains(&json!(["exit"])));
    assert!(fake.log.contains(&json!(["repaint"])));
}

#[test]
fn shells_lists_held_shells_and_releases_one_only_with_confirm() {
    let mut fake = harness();
    fake.script(
        "listShellJobs",
        ok(json!({"jobs": [
            {"taskId": "job_a", "command": "npm run dev"},
            {"taskId": "job_b", "command": "node server.js", "terminationUnconfirmed": true}
        ]})),
    );
    fake.script("releaseShellJob", ok(json!({"released": true})));
    run_slash_command(&mut fake, "shells", "");
    let notices = fake.notices();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].1, "warn");
    assert!(notices[0].0.contains("job_a  running  npm run dev"));
    assert!(notices[0].0.contains("job_b  termination unconfirmed  node server.js"));
    assert!(notices[0].0.ends_with("Release a held shell with /shells release <task_id>."));
    run_slash_command(&mut fake, "shells", "release job_b");
    assert!(fake.notices()[1].0.contains("may still be running"));
    assert!(fake.notices()[1].0.ends_with("/shells release job_b --confirm"));
    assert!(!names(&fake).contains(&"releaseShellJob".to_owned()), "nothing is released without --confirm");
    run_slash_command(&mut fake, "shells", "release job_b --confirm");
    assert_eq!(fake.calls().last().map(|call| (call[1].clone(), call[2].clone())), Some((json!("releaseShellJob"), json!(["job_b"]))));
    assert_eq!(fake.notices()[2], ("Released job_b.".to_owned(), "info".to_owned()));
}

fn stop_fake(stop_result: Value, jobs: Value) -> Fake {
    let mut fake = harness();
    fake.script("listStoppableShellJobs", ok(json!({"jobs": jobs})));
    fake.script("stopShellJobs", ok(stop_result));
    fake
}

fn two_jobs() -> Value {
    json!([{"taskId": "job_a", "command": "npm run dev", "label": "Run the dev server"}, {"taskId": "job_b", "command": "tail -f log"}])
}

#[test]
fn stop_confirms_once_with_the_commands_and_stops_only_after_the_stop_item() {
    let mut fake = stop_fake(json!({"stopped": 2, "stopping": 0}), two_jobs());
    run_slash_command(&mut fake, "stop", "");
    assert!(fake.log.contains(&json!(["paintStop", "Stop background shells (2)?", ["Run the dev server", "tail -f log"]])));
    assert!(!names(&fake).contains(&"stopShellJobs".to_owned()), "nothing is stopped before the confirmation");
    fake.select("stop");
    assert_eq!(names(&fake).last().map(String::as_str), Some("stopShellJobs"));
    assert_eq!(fake.notices(), [("Stopped background shells: 2".to_owned(), "info".to_owned())]);
    assert!(!fake.surface_open());
}

#[test]
fn stop_reports_shells_that_are_still_stopping() {
    let mut fake = stop_fake(json!({"stopped": 1, "stopping": 1}), two_jobs());
    run_slash_command(&mut fake, "stop", "");
    fake.select("stop");
    assert_eq!(fake.notices(), [("Stopped background shells: 1 \u{b7} still stopping: 1".to_owned(), "warn".to_owned())]);
}

// ----------------------------------------------------------- prompt submit

fn settings_fake(prompt: Value) -> Fake {
    let mut fake = harness();
    fake.settings = Some(prompt_from(&prompt));
    fake
}

#[test]
fn a_second_settings_submit_is_refused_while_the_first_write_is_in_flight() {
    let mut fake = settings_fake(json!({"kind": "system-shell", "label": "System shell"}));
    fake.script("setSystemShell", ok(json!(true)));
    // The first submit began a write that has not been acknowledged yet.
    let target = fake.settings.clone().expect("a settings prompt");
    let token = panel_write::begin(&mut fake, PromptSurface::Settings, &target);
    assert!(panel_write::in_flight(&fake, PromptSurface::Settings));
    assert!(!on_submit(&mut fake, "bash"), "refused: the draft is kept and no overlapping write starts");
    assert!(!names(&fake).contains(&"setSystemShell".to_owned()));
    assert!(fake.notices().iter().any(|(message, tone)| tone == "warn" && message.contains("settings change")));
    panel_write::finish(&mut fake, PromptSurface::Settings, token, |host| {
        host.push_notice("acknowledged", mixdog_tui::slash::host::Tone::Info);
    });
    assert_eq!(fake.closed_prompts("settings"), 1);
    assert!(!panel_write::in_flight(&fake, PromptSurface::Settings));
}

#[test]
fn an_ack_superseded_by_esc_never_closes_the_live_prompt_or_navigates() {
    let mut fake = settings_fake(json!({"kind": "system-shell", "label": "System shell"}));
    fake.script("setSystemShell", ok(json!(true)));
    // Esc on the prompt hands the surface back while the write is in flight.
    fake.esc_during_call = true;
    assert!(on_submit(&mut fake, "pwsh"));
    assert_eq!(fake.closed_prompts("settings"), 0);
    assert!(fake.opened().is_empty());
    // A fresh prompt and submit: the abandoned write does not block it.
    fake.esc_during_call = false;
    assert!(on_submit(&mut fake, "bash"));
    assert_eq!(fake.closed_prompts("settings"), 1);
    assert_eq!(fake.opened(), [("settings".to_owned(), json!({}))]);
}

fn oauth_fake(prompt: Value) -> Fake {
    let mut fake = harness();
    fake.provider = Some(prompt_from(&prompt));
    fake
}

#[test]
fn an_oauth_code_prompt_whose_login_is_gone_still_releases_the_in_flight_guard() {
    let mut fake = oauth_fake(json!({"kind": "oauth-code", "providerName": "Grok", "_failureReturn": true}));
    assert!(on_submit(&mut fake, "abc#state"));
    assert!(!fake.oauth_submitting());
    assert_eq!(fake.log.iter().filter(|entry| entry[0] == "failureReturn").count(), 1);
    assert!(fake.notices().iter().any(|(message, tone)| message.starts_with("oauth code failed") && tone == "error"));
    assert_eq!(fake.last_prompt("provider"), Some(Value::Null));
}

#[test]
fn an_oauth_code_completion_that_throws_releases_the_in_flight_guard() {
    let mut fake = oauth_fake(json!({"kind": "oauth-code", "providerName": "Grok", "_login": "throw:bad state"}));
    assert!(on_submit(&mut fake, "abc#state"));
    assert!(!fake.oauth_submitting());
    assert!(fake.messages().contains(&"oauth code failed: bad state".to_owned()));
}

#[test]
fn express_mode_vertex_key_saves_with_auth_mode_api_key_and_other_saves_send_no_options() {
    let save = |prompt: Value, value: &str| {
        let mut fake = oauth_fake(prompt);
        fake.script("saveProviderApiKey", ok(Value::Null));
        on_submit(&mut fake, value);
        fake.calls().into_iter().map(|call| call[2].clone()).collect::<Vec<_>>()
    };
    assert_eq!(
        save(json!({"kind": "api-key", "providerId": "vertex-ai", "authMode": "api-key", "_afterSave": true}), "AQ.key"),
        [json!(["vertex-ai", "AQ.key", {"authMode": "api-key"}])]
    );
    assert_eq!(save(json!({"kind": "api-key", "providerId": "vertex-ai", "_afterSave": true}), "{}"), [json!(["vertex-ai", "{}"])]);
}

#[test]
fn a_provider_write_is_refused_while_another_is_in_flight() {
    let mut fake = oauth_fake(json!({"kind": "api-key", "providerId": "openai"}));
    fake.script("saveProviderApiKey", ok(Value::Null));
    let target = fake.provider.clone().expect("a provider prompt");
    panel_write::begin(&mut fake, PromptSurface::Provider, &target);
    assert!(!on_submit(&mut fake, "k"));
    assert!(fake.messages().contains(&"API key is already being saved".to_owned()));
    assert!(names(&fake).is_empty());
}

#[test]
fn a_slash_line_runs_the_command_and_a_busy_session_refuses_it() {
    let mut fake = harness();
    assert!(on_submit(&mut fake, "/theme dawn"));
    assert_eq!(names(&fake), ["listThemes", "setTheme"]);
    fake.state.command_busy = true;
    assert!(!on_submit(&mut fake, "/theme dusk"));
    assert_eq!(fake.messages().last().map(String::as_str), Some("wait for the current command to finish"));
}

// ------------------------------------------------------- Tab workflow cycle

// --------------------------------------------------------- skill mention list
