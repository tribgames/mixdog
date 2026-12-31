//! The reminder block of a user turn: which staged reminders a turn carries, in which order, what each one
//! acknowledges once the turn is accepted, and when the current time is added.

use mixdog_core::run_host::turn_reminders::Facts;
use mixdog_core::run_host::turn_reminders::Reminders;
use mixdog_core::run_host::turn_reminders::build;
use mixdog_core::run_host::turn_reminders::carried_mode;
use mixdog_core::run_host::turn_reminders::resubmit;
use mixdog_core_session::session::reminders as staged;
use mixdog_js::time::Tz;
use mixdog_js::time::with_local_zone;
use mixdog_store::schema::record::Header;
use serde_json::Value;
use serde_json::json;

/// 2023-11-14T22:13:20.000Z.
const NOW: i64 = 1_700_000_000_000;

fn header(session: Value) -> Header {
    session.as_object().expect("a session object").clone()
}

/// A session that has every staged reminder pending, each with its own revision.
fn staged_session() -> Header {
    header(json!({
        "workflowSwitch": { "revision": 1, "from": { "name": "Team" }, "to": { "id": "solo", "name": "Solo" } },
        "workflowOverlay": { "workflow": { "id": "solo" }, "content": "WORKFLOW-TEXT" },
        "promptSettingsNotice": { "revision": 3, "content": "SETTINGS-TEXT" },
        "orchestrationModeSwitch": { "revision": 2, "to": "plan" },
        "orchestrationModeOverlay": { "mode": "plan", "content": "MODE-TEXT" },
        "workspaceReroot": { "revision": 5, "seen": { "cwd": "/old" }, "target": { "cwd": "/new" } },
        "pendingSetupNotice": { "revision": 4, "content": "SETUP-TEXT" },
    }))
}

fn facts<'a>(header: &'a Header, prompt: &'a str) -> Facts<'a> {
    Facts {
        header,
        prior: &[],
        prompt_text: prompt,
        genuine: true,
        current_agents: None,
        mode_instructions: None,
        goal: None,
        hidden_agent: false,
        now_ms: NOW as f64,
    }
}

fn built(facts: &Facts<'_>) -> Reminders {
    with_local_zone(Tz::Asia__Seoul, || build(facts)).expect("the reminders build")
}

#[test]
fn a_turn_carries_every_pending_reminder_in_a_fixed_order_joined_by_a_blank_line() {
    let session = staged_session();
    let mut turn = facts(&session, "what time is it");
    turn.goal = Some("GOAL-TEXT");
    let reminders = built(&turn);
    let order = ["WORKFLOW-TEXT", "SETTINGS-TEXT", "MODE-TEXT", "# Working Folder Changed", "SETUP-TEXT", "# Current Time", "GOAL-TEXT"];
    let at: Vec<usize> = order.iter().map(|marker| reminders.block.find(marker).unwrap_or_else(|| panic!("{marker} is in the block"))).collect();
    assert!(at.windows(2).all(|pair| pair[0] < pair[1]), "workflow, settings, mode, folder, setup, time, goal: {at:?}");
    assert!(
        reminders
            .block
            .starts_with("WORKFLOW-TEXT\n\nSETTINGS-TEXT\n\nMODE-TEXT\n\n<system-reminder>\n# Working Folder Changed\nThe working folder is now /new.")
    );
    assert!(reminders.block.ends_with("\n\nGOAL-TEXT"));
    assert_eq!(reminders.agent_listing, None);
}

#[test]
fn each_reminder_reports_the_revision_the_turn_must_acknowledge() {
    let session = staged_session();
    let revisions = built(&facts(&session, "hello")).revisions;
    assert_eq!(
        (revisions.workflow, revisions.settings, revisions.orchestration, revisions.workspace, revisions.setup, revisions.deferred),
        (Some(1), Some(3), Some(2), Some(5), Some(4), None)
    );
}

#[test]
fn a_session_with_nothing_pending_carries_no_block_and_leaves_the_message_as_it_is() {
    let session = header(json!({}));
    let reminders = built(&facts(&session, "hello"));
    assert_eq!(reminders.block, "");
    let message = json!({ "role": "user", "content": "hello" });
    assert_eq!(reminders.carry(&message), Some(message));
}

#[test]
fn a_message_carries_the_block_as_its_trailing_suffix_and_the_meta_a_retry_needs() {
    let session = staged_session();
    let reminders = built(&facts(&session, "hello"));
    let suffix = format!("\n\n{}", reminders.block);
    let text = reminders.carry(&json!({ "role": "user", "content": "hello" })).expect("text content carries");
    assert_eq!(text["content"], json!(format!("hello{suffix}")));
    assert_eq!(text["meta"]["runtimeUserContext"], json!({ "prefix": "", "suffix": suffix }));
    assert_eq!(text["meta"]["promptSettingsNoticeRevision"], 3);

    let parts = reminders.carry(&json!({ "role": "user", "content": [{ "type": "text", "text": "hello" }] })).expect("blocks carry");
    assert_eq!(parts["content"], json!([{ "type": "text", "text": "hello" }, { "type": "text", "text": suffix }]));
}

#[test]
fn a_mode_switch_the_prompt_already_caught_up_with_needs_the_hosts_instructions() {
    let session = header(json!({ "orchestrationModeSwitch": { "revision": 2, "to": "plan" } }));
    assert_eq!(carried_mode(&session).as_deref(), Some("plan"));
    let turn = facts(&session, "hello");
    assert!(build(&turn).is_err(), "no overlay holds the text and the host supplied none");
    let mut supplied = facts(&session, "hello");
    supplied.mode_instructions = Some("PLAN-INSTRUCTIONS");
    let block = built(&supplied).block;
    assert!(block.contains("# Orchestration Mode Changed") && block.contains("PLAN-INSTRUCTIONS"), "{block}");

    let overlaid = staged_session();
    assert_eq!(carried_mode(&overlaid), None, "an overlay holds the text");
}

#[test]
fn an_accepted_turn_clears_what_it_carried_and_a_newer_revision_staged_meanwhile_stays() {
    let mut session = staged_session();
    session.shift_remove("promptSettingsNotice");
    let reminders = built(&facts(&session, "hello"));
    let change = staged::acknowledge(&session, &reminders.revisions, NOW).expect("the turn carried pending reminders");
    let mut unset = change.unset.clone();
    unset.sort();
    assert_eq!(unset, ["orchestrationModeSwitch", "pendingSetupNotice", "workflowSwitch"]);
    // The folder change stays recorded, now as what the model has seen.
    assert_eq!(change.set["workspaceReroot"]["seen"]["cwd"], "/new");

    let mut newer = reminders.revisions;
    for revision in [&mut newer.workflow, &mut newer.orchestration, &mut newer.workspace, &mut newer.setup] {
        *revision = revision.map(|revision| revision + 100);
    }
    assert!(staged::acknowledge(&session, &newer, NOW).is_none(), "a revision staged after the turn started is not acknowledged");
}

#[test]
fn a_retry_acknowledges_every_reminder_its_message_carries_so_none_is_told_again() {
    let mut session = staged_session();
    session.insert("pendingDeferredToolDelta".into(), json!({ "revision": 6, "added": [{ "name": "recall" }], "removed": [] }));
    let reminders = built(&facts(&session, "hello"));
    let failed = reminders.carry(&json!({ "role": "user", "content": "hello" })).expect("text content carries");

    let (resent, revisions) = resubmit(&failed, &session, &[], None, None).expect("the retry builds");
    assert_eq!(resent, failed);
    assert_eq!(revisions, reminders.revisions);
    // Failed again: the resent message still says the same.
    assert_eq!(resubmit(&resent, &session, &[], None, None).expect("the retry builds").1, reminders.revisions);
}

#[test]
fn a_retry_leaves_a_reminder_staged_after_its_message_pending() {
    let mut session = staged_session();
    let failed = built(&facts(&session, "hello")).carry(&json!({ "role": "user", "content": "hello" })).expect("text content carries");
    session.insert("pendingSetupNotice".into(), json!({ "revision": 4, "content": "NEWER-SETUP" }));
    assert_eq!(staged::told_by(&failed, &session, None).setup, None);
}

#[test]
fn a_retry_with_a_bare_or_trimmed_prompt_acknowledges_only_what_it_adds() {
    let session = staged_session();
    let failed = built(&facts(&session, "hello")).carry(&json!({ "role": "user", "content": "hello" })).expect("text content carries");
    let whole = failed["content"].as_str().expect("text");
    for content in ["hello", &whole[..whole.len() - 1]] {
        let mut resent = failed.clone();
        resent["content"] = json!(content);
        let (sent, revisions) = resubmit(&resent, &session, &[], None, None).expect("the retry builds");
        let added = sent["content"].as_str().expect("text").strip_prefix(content).expect("behind it");
        assert!(added.contains("SETTINGS-TEXT") && !added.contains("# Current Time"), "{added}");
        assert_eq!(revisions.settings, Some(3), "{content}");
    }
}

#[test]
fn a_retried_turn_resends_its_message_and_acknowledges_only_what_it_carries() {
    let message = json!({
        "role": "user",
        "content": "hello\n\nSETTINGS-TEXT",
        "meta": {
            "promptSettingsNoticeRevision": 3,
            "runtimeUserContext": { "prefix": "", "suffix": "\n\nSETTINGS-TEXT" },
            "transcript": { "previousCompletions": [] },
        },
    });
    let mut session = staged_session();
    for key in ["workflowSwitch", "orchestrationModeSwitch", "workspaceReroot", "pendingSetupNotice"] {
        session.shift_remove(key);
    }
    let (resent, revisions) = resubmit(&message, &session, &[], None, None).expect("the retry builds");
    assert_eq!(resent, message, "no agent list change: the message goes again as it was");
    assert_eq!(
        (revisions.settings, revisions.workflow, revisions.orchestration, revisions.workspace, revisions.setup, revisions.deferred),
        (Some(3), None, None, None, None, None)
    );
}

/// A failed message resent tells of the tools and the worktree set up since too, and acknowledges both.
#[test]
fn a_retry_adds_the_pending_tool_change_and_setup_notice() {
    let typed = json!({ "role": "user", "content": "hello" });
    let session = header(json!({
        "pendingSetupNotice": { "revision": 4, "content": "SETUP-TEXT" },
        "pendingDeferredToolDelta": { "revision": 6, "added": [{ "name": "recall" }], "removed": [] },
    }));
    let (sent, revisions) = resubmit(&typed, &session, &[], None, None).expect("the retry builds");
    let text = sent["content"].as_str().expect("text");
    assert!(text.contains("SETUP-TEXT") && text.contains("recall"), "{text}");
    assert_eq!((revisions.setup, revisions.deferred), (Some(4), Some(6)));
    assert_eq!(resubmit(&sent, &session, &[], None, None).expect("again"), (sent, revisions));
}

/// A failed message resent tells what is pending now behind what it told, each once.
#[test]
fn a_retry_adds_the_notices_pending_now() {
    let settings = |text: &str| format!("<system-reminder>\nSettings changed during this conversation; x\n\n{text}\n</system-reminder>");
    let folder = |cwd: &str| json!({ "revision": 5, "seen": { "cwd": "/old" }, "target": { "cwd": cwd } });
    let staged = |revision: i64, text: &str, cwd: &str| {
        header(json!({ "promptSettingsNotice": { "revision": revision, "content": settings(text) }, "workspaceReroot": folder(cwd) }))
    };
    let first = staged(3, "First.", "/new");
    let typed = json!({ "role": "user", "content": "hello" });
    let failed = built(&facts(&first, "hello")).carry(&typed).expect("text content carries");
    let second = staged(4, "Second.", "/newer");
    for (message, told) in [(&typed, &["Second.", "is now /newer."][..]), (&failed, &["First.", "is now /new.", "Second.", "is now /newer."])] {
        let (sent, revisions) = resubmit(message, &second, &[], None, None).expect("the retry builds");
        let text = sent["content"].as_str().expect("text");
        let at: Vec<usize> = told.iter().map(|part| text.find(part).unwrap_or_else(|| panic!("{part} is not in {text}"))).collect();
        assert!(at.is_sorted() && told.iter().all(|part| text.matches(part).count() == 1), "{text}");
        assert_eq!((revisions.settings, revisions.workspace, sent["meta"]["promptSettingsNoticeRevision"].as_i64()), (Some(4), Some(5), Some(4)));
        assert_eq!(resubmit(&sent, &second, &[], None, None).expect("again").0, sent);
    }
}
