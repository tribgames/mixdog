//! Rules of the compaction helpers, each stated on a small transcript written in the test: what the meter
//! prices, which ids a compaction reports as dropped, the shape every summary must have and how a broken one
//! is repaired, which tool results a later observation replaces, and what is hidden from the summary's input.

use mixdog_agent::compact::observation::stale_observations;
use mixdog_agent::compact::observation::supersede_observation;
use mixdog_agent::compact::redact::redact_tool_call_secrets;
use mixdog_agent::compact::summary::enforce_compact_summary_schema;
use mixdog_agent::compact::summary::enforce_compact_summary_update;
use mixdog_agent::compact::summary_run::SummaryMode;
use mixdog_agent::compact::summary_schema::minimal_schema_summary;
use mixdog_agent::compact::summary_schema::summary_is_schema_valid;
use mixdog_agent::message::AgentMessage;
use mixdog_agent::message::Source;
use mixdog_agent::message::ToolKind;
use mixdog_core_api::domain::provider::ToolCall;
use serde_json::json;

fn call(id: &str, name: &str, arguments: serde_json::Value) -> ToolCall {
    ToolCall { id: id.into(), name: name.into(), arguments, native_type: None }
}

fn asks(calls: Vec<ToolCall>) -> AgentMessage {
    AgentMessage::assistant(String::new(), calls)
}

// ---- the summary's structure -------------------------------------------------------------------------------

const SECTIONS: [&str; 7] =
    ["## Goal", "## Constraints & Preferences", "## Progress", "## Key Decisions", "## Next Steps", "## Critical Context", "## Relevant Files"];

fn heading_positions(text: &str) -> Vec<usize> {
    SECTIONS.iter().map(|h| text.find(h).unwrap_or_else(|| panic!("{h} missing in:\n{text}"))).collect()
}

fn in_order(positions: &[usize]) -> bool {
    positions.windows(2).all(|w| w[0] < w[1])
}

fn valid_summary() -> String {
    SECTIONS
        .iter()
        .map(|h| {
            if *h == "## Progress" {
                format!("{h}\n### Done\n- parsed\n\n### In Progress\n- (none)\n\n### Blocked\n- (none)")
            } else {
                format!("{h}\n- body of {h}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[test]
fn a_complete_summary_is_accepted_as_written_and_an_empty_one_is_left_empty() {
    assert!(summary_is_schema_valid(&valid_summary()));
    let padded = format!("\n  {}\n\n", valid_summary());
    let kept = enforce_compact_summary_schema(&padded, &[], &[]);
    assert_eq!((kept.summary.as_str(), kept.repaired), (valid_summary().as_str(), false), "only trimmed");
    let empty = enforce_compact_summary_schema("  \n", &[], &[]);
    assert_eq!((empty.summary.as_str(), empty.repaired), ("", false), "an empty answer is rejected by the caller, not repaired");
}

#[test]
fn a_heading_only_counts_when_unindented_and_a_known_section() {
    assert!(!summary_is_schema_valid(&valid_summary().replace("## Goal", "## Goalkeeper")), "a longer word is not the section");
    assert!(!summary_is_schema_valid(&valid_summary().replace("## Goal", "  ## Goal")), "an indented heading does not start a section");
    assert!(summary_is_schema_valid(&valid_summary().replace("## Goal", "## Goal: extra")), "a known title extended at a boundary is its section");
    let fenced = valid_summary().replace("- body of ## Next Steps", "```\n## Not A Heading\n```");
    assert!(summary_is_schema_valid(&fenced), "a heading inside a code fence is text");
    assert!(summary_is_schema_valid(&minimal_schema_summary()));
}

#[test]
fn a_broken_summary_is_repaired_by_keeping_what_the_model_wrote_and_scaffolding_the_rest() {
    let head = vec![AgentMessage::user("Please fix src/lib.rs and then Cargo.toml"), AgentMessage::assistant("Looking at src/lib.rs again", Vec::new())];
    let tail = vec![AgentMessage::user("now run the tests")];
    let broken = "Stray preamble line\n## Goal\n- ship it\n## Progress\n### Done\n- parsed\n## Next Steps\n- release";
    let fixed = enforce_compact_summary_schema(broken, &head, &tail);
    assert!(fixed.repaired);
    let text = &fixed.summary;
    assert!(summary_is_schema_valid(text), "{text}");
    assert!(in_order(&heading_positions(text)), "{text}");
    // What the model wrote stays where it was written.
    assert!(text.contains("## Goal\n- ship it"));
    assert!(text.contains("### Done\n- parsed"));
    assert!(text.contains("## Next Steps\n- release"));
    // Missing sections are scaffolded; the user's words are carried beside the summary, not in it.
    assert!(text.contains("## Constraints & Preferences\n- (none)"));
    assert!(!text.contains("## User Messages"));
    assert!(text.contains("## Key Decisions\n- (none)"));
    let critical = &text[text.find("## Critical Context").unwrap()..text.find("## Relevant Files").unwrap()];
    assert!(critical.contains("- Stray preamble line"), "preamble not in {critical}");
    // Relevant files come from the history, each once, in order of appearance.
    assert!(text.ends_with("## Relevant Files\n- src/lib.rs\n- Cargo.toml"), "{text}");
}

#[test]
fn a_repaired_update_keeps_what_its_previous_summary_required_and_decided() {
    let previous = valid_summary()
        .replace("- body of ## Constraints & Preferences", "- user: \"never push without asking\"")
        .replace("- body of ## Key Decisions", "- user: keep the routing as it is");
    let cut_short = "## Goal\n- ship it\n\n## Progress\n### Done\n- parsed";
    let updated = enforce_compact_summary_update(cut_short, Some(&previous), &[], &[]);
    assert!(updated.repaired && summary_is_schema_valid(&updated.summary), "{}", updated.summary);
    assert!(updated.summary.contains("## Constraints & Preferences\n- user: \"never push without asking\""), "{}", updated.summary);
    assert!(updated.summary.contains("## Key Decisions\n- user: keep the routing as it is"), "{}", updated.summary);

    // The user messages an earlier summary listed exist nowhere else.
    let listed = previous.replace("## Progress", "## User Messages\n- Not like that\n\n## Progress");
    let updated = enforce_compact_summary_update(cut_short, Some(&listed), &[], &[]);
    assert!(updated.summary.contains("## User Messages\n- Not like that\n"), "{}", updated.summary);
}

// ---- observations a later one replaces --------------------------------------------------------------------

fn stale_indices(messages: &[AgentMessage]) -> Vec<usize> {
    let mut indices: Vec<usize> = stale_observations(messages).keys().copied().collect();
    indices.sort_unstable();
    indices
}

fn browser_read(id: &str, snapshot: &str, body: &str) -> [AgentMessage; 2] {
    [asks(vec![call(id, "browser", json!({}))]), AgentMessage::tool_text(id, format!("{body}\n\nSnapshot: {snapshot}\n- button"), ToolKind::Normal)]
}

fn plain_read(id: &str) -> [AgentMessage; 2] {
    [asks(vec![call(id, "read", json!({ "path": "notes.txt" }))]), AgentMessage::tool_text(id, "text", ToolKind::Normal)]
}

#[test]
fn an_older_snapshot_of_a_page_is_replaced_by_a_newer_one_and_keeps_what_preceded_it() {
    let mut messages = vec![AgentMessage::user("browse")];
    messages.extend(browser_read("b1", "p1-s1", "page intro"));
    messages.extend(browser_read("b2", "p1-s2", "page intro"));
    messages.extend(plain_read("r1"));
    let stale = stale_observations(&messages);
    assert_eq!(stale_indices(&messages), [2], "only the older snapshot of page p1");
    let replaced = supersede_observation(&messages[2], &stale[&2], "ORIGIN");
    assert_eq!(replaced.text(), "page intro\n\n[Snapshot p1-s1 superseded: a newer snapshot of this page follows. ORIGIN]");
    assert_eq!(replaced.tool_call_id(), Some("b1"), "the result still answers its call");
}

#[test]
fn the_latest_tool_group_other_pages_and_failed_results_are_never_replaced() {
    // The newer snapshot is in the latest group: the older is replaced, the newest stays verbatim.
    let mut latest = vec![AgentMessage::user("browse")];
    latest.extend(browser_read("b1", "p1-s1", "intro"));
    latest.extend(browser_read("b2", "p1-s2", "intro"));
    assert_eq!(stale_indices(&latest), [2]);
    // Only one group: nothing newer exists, and it is the group in use.
    assert!(stale_indices(&latest[..3]).is_empty());
    // A different page is a different observation.
    let mut pages = vec![AgentMessage::user("browse")];
    pages.extend(browser_read("b1", "p1-s1", "intro"));
    pages.extend(browser_read("b2", "p2-s1", "intro"));
    pages.extend(plain_read("r1"));
    assert!(stale_indices(&pages).is_empty());
    // A failed read observed nothing.
    let mut failed = vec![AgentMessage::user("browse")];
    failed.extend(browser_read("b1", "p1-s1", "intro"));
    failed[2].tool_kind = Some(ToolKind::Error);
    failed.extend(browser_read("b2", "p1-s2", "intro"));
    failed.extend(plain_read("r1"));
    assert!(stale_indices(&failed).is_empty());
    // A group with a call still unanswered stays whole.
    let mut open = vec![AgentMessage::user("browse")];
    open.extend(browser_read("b1", "p1-s1", "intro"));
    open[1] = asks(vec![call("b1", "browser", json!({})), call("b9", "browser", json!({}))]);
    open.extend(browser_read("b2", "p1-s2", "intro"));
    open.extend(plain_read("r1"));
    assert!(stale_indices(&open).is_empty(), "the group of an unanswered call is in use");
}

// ---- what a kept tool call may still carry ---------------------------------------------------------------

#[test]
fn secrets_in_kept_tool_calls_are_redacted_by_key_and_by_shape_and_nothing_else_changes() {
    let args = json!({
        "command": "curl https://example.test",
        "api_key": "abc123",
        "headers": { "Authorization": "Bearer abc", "Accept": "text/plain" },
        "list": [{ "refresh_token": "r" }],
    });
    let original = asks(vec![call("c1", "bash", args)]);
    let [redacted] = <[AgentMessage; 1]>::try_from(redact_tool_call_secrets(std::slice::from_ref(&original))).unwrap();
    assert_eq!(
        redacted.tool_calls()[0].arguments,
        json!({
            "command": "curl https://example.test",
            "api_key": "[redacted]",
            "headers": { "Authorization": "[redacted]", "Accept": "text/plain" },
            "list": [{ "refresh_token": "[redacted]" }],
        })
    );
    assert_eq!(redacted.tool_calls()[0].id, "c1");

    let harmless = asks(vec![call("c2", "read", json!({ "path": "src/lib.rs", "tokens": 5 }))]);
    let [same] = <[AgentMessage; 1]>::try_from(redact_tool_call_secrets(std::slice::from_ref(&harmless))).unwrap();
    assert_eq!(same, harmless, "a call without secrets is returned untouched");

    let as_text = asks(vec![call("c3", "bash", json!("{\"password\":\"hunter2\",\"cwd\":\"/tmp\"}"))]);
    let [text] = <[AgentMessage; 1]>::try_from(redact_tool_call_secrets(std::slice::from_ref(&as_text))).unwrap();
    assert_eq!(text.tool_calls()[0].arguments, json!("{\"password\":\"[redacted]\",\"cwd\":\"/tmp\"}"), "arguments sent as JSON text keep their shape");

    let code_paths = asks(vec![call("c4", "shell", json!({ "command": "cargo test auth::refresh && git clone ssh://git@github.com/org/repo.git" }))]);
    let [untouched] = <[AgentMessage; 1]>::try_from(redact_tool_call_secrets(std::slice::from_ref(&code_paths))).unwrap();
    assert_eq!(untouched, code_paths, "path separators (::) and user-only ssh URLs are not secrets");

    let mixed = asks(vec![call(
        "c5",
        "shell",
        json!({
            "command": "cargo test auth::refresh api_key==sk-live-abc123def456 token===\"ghp_1234567890abcdef123456\" token=s3cr3t"
        }),
    )]);
    let [mixed_out] = <[AgentMessage; 1]>::try_from(redact_tool_call_secrets(std::slice::from_ref(&mixed))).unwrap();
    assert_eq!(
        mixed_out.tool_calls()[0].arguments,
        json!({
            "command": "cargo test auth::refresh api_key=[redacted] token=[redacted] token=[redacted]"
        }),
        ":: stays intact while ==, ===, and = keep redacting"
    );

    let by_shape = asks(vec![call(
        "c6",
        "shell",
        json!({
            "command": "psql postgres://svc:dbpass123@db.internal:5432/app && echo sk-proj-abcdef1234567890 ghp_abcdefghijklmnopqrstuvwx AKIAIOSFODNN7EXAMPLE Basic dXNlcjpwYXNz Basic authentication",
            "key_body": "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEAsecretline\n-----END RSA PRIVATE KEY-----",
            "truncated_pem": "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,0123456789ABCDEF\n\n  MIIEowIBAAKCAQEA_cut_line_1\n  AgMBAAECggEA==\nnext_field: keep_me",
            "json_pem": "{\"pem\":\"-----BEGIN OPENSSH PRIVATE KEY-----\\nb3BlbnNzaC1rZXktdjE_cut\\nQyNTUxOQAAACB\",\"ok\":true}"
        }),
    )]);
    let [shape_out] = <[AgentMessage; 1]>::try_from(redact_tool_call_secrets(std::slice::from_ref(&by_shape))).unwrap();
    assert_eq!(
        shape_out.tool_calls()[0].arguments,
        json!({
            "command": "psql postgres://[redacted]@db.internal:5432/app && echo [redacted] [redacted] [redacted] Basic [redacted] Basic authentication",
            "key_body": "[redacted]",
            "truncated_pem": "[redacted]\nnext_field: keep_me",
            "json_pem": "{\"pem\":\"[redacted]\",\"ok\":true}"
        }),
        "shape-based secrets redact without touching plain English or harmless URLs"
    );

    let ordinary = json!({
        "content": "const BEGIN: &str = \"-----BEGIN PRIVATE KEY-----\";\nfn parse(pem: &str) -> Key { decode(pem) }\nconst END: &str = \"-----END PRIVATE KEY-----\";",
        "note": "Basic src/compact/redact.rs and basic rust-analyzer, Basic HTTP-handling",
        "ids": "sk-learn-compatible-api pk-users-email-unique-idx rk-cluster-node-pool-a",
        "image": "docker://ubuntu:22.04@sha256:0123abcd"
    });
    let kept = asks(vec![call("c7", "write", ordinary.clone())]);
    let [kept_out] = <[AgentMessage; 1]>::try_from(redact_tool_call_secrets(std::slice::from_ref(&kept))).unwrap();
    assert_eq!(
        kept_out.tool_calls()[0].arguments,
        json!({
            "content": "const BEGIN: &str = \"[redacted]\";\nfn parse(pem: &str) -> Key { decode(pem) }\nconst END: &str = \"-----END PRIVATE KEY-----\";",
            "note": ordinary["note"],
            "ids": ordinary["ids"],
            "image": ordinary["image"]
        }),
        "code between two key markers, prose after Basic, kebab-case ids and image digests survive"
    );
}

// ---- which user turns are the person's own instruction ---------------------------------------------------

#[test]
fn only_the_persons_own_text_is_an_instruction_not_summaries_reminders_or_runtime_turns() {
    use mixdog_agent::project::is_actual_user_instruction as instruction;
    assert!(instruction(&AgentMessage::user("please fix the bug")));
    assert!(!instruction(&AgentMessage::user("   ")));
    assert!(!instruction(&AgentMessage::user("<system-reminder>state</system-reminder>")), "a reminder envelope is context");
    assert!(instruction(&AgentMessage::user("<system-reminder>state</system-reminder>\nplease fix the bug")), "text after the envelope is the request");
    for source in [
        Source::TaskNotification,
        Source::CompactSummary,
        Source::Skill,
        Source::GoalContinuation,
        Source::ScheduleResult,
        Source::CompactContext,
        Source::ActiveTurnContinuation,
        Source::StreamCutRecovery,
    ] {
        assert!(!instruction(&AgentMessage::sourced(source, "text a model needs")), "{source:?}");
    }
    assert!(!instruction(&AgentMessage::assistant("I will", Vec::new())));
}

// ---- the saved summary mode ---------------------------------------------------------------------------------

#[test]
fn the_saved_summary_mode_is_kept_when_it_names_one_else_the_retired_switch_decides() {
    use mixdog_agent::compact::settings::normalize_compaction;
    let modes = [
        Some(json!("smart")),
        Some(json!("maintainer")),
        Some(json!("self")),
        None,
        Some(json!("unknown")),
        Some(json!("Smart")),
        Some(json!(5)),
        Some(json!(null)),
    ];
    let switches = [None, Some(json!(true)), Some(json!(false)), Some(json!("false")), Some(json!(null))];
    for mode in &modes {
        for switch in &switches {
            let mut saved = serde_json::Map::new();
            if let Some(mode) = mode {
                saved.insert("summaryMode".into(), mode.clone());
            }
            if let Some(switch) = switch {
                saved.insert("useMaintainer".into(), switch.clone());
            }
            let named = mode.as_ref().and_then(|m| m.as_str()).filter(|m| ["smart", "maintainer", "self"].contains(m));
            // A valid mode is itself; anything else follows the retired boolean, where only `false` means the conversation's own model.
            let want = match named {
                Some(named) => named,
                None if switch == &Some(json!(false)) => "self",
                None => "smart",
            };
            let got = normalize_compaction(Some(&serde_json::Value::Object(saved.clone())));
            assert_eq!(got["summaryMode"], want, "{saved:?}");
            assert!(!got.contains_key("useMaintainer"), "the retired switch is not kept: {saved:?}");
            // The loop reads the same mode from the same saved values.
            let loop_mode = SummaryMode::normalize(saved.get("summaryMode").and_then(|m| m.as_str()), saved.get("useMaintainer").and_then(|s| s.as_bool()));
            assert_eq!(
                match loop_mode {
                    SummaryMode::Smart => "smart",
                    SummaryMode::Maintainer => "maintainer",
                    SummaryMode::Session => "self",
                },
                want,
                "{saved:?}"
            );
        }
    }
    assert_eq!(normalize_compaction(None)["summaryMode"], "smart", "nothing saved");
}

// ---- IO read and search observation superseding -----------------------------------------------------------

#[test]
fn offloaded_preview_and_partial_batch_failures_never_supersede_earlier_complete_reads() {
    let full = "full_file_evidence_line ".repeat(40);
    let offloaded_preview = format!(
        "[Tool output offloaded: read → /tmp/offload.txt (12 KB, 400 lines)]\n\n{}\n[preview truncated; full output preserved at the artifact path above]",
        "preview_line ".repeat(30)
    );
    let partial_batch = format!("read 2 (1 failed)\n\nsrc/a.rs [ok]\n{}\n\nsrc/b.rs [error]\nError: not found", "ok_body ".repeat(40));

    // An offloaded truncated preview must NOT supersede an earlier full read of the same path.
    let mut offloaded = vec![AgentMessage::user("inspect")];
    offloaded.extend([asks(vec![call("r1", "read", json!({ "file_path": "src/big.rs" }))]), AgentMessage::tool_text("r1", full.clone(), ToolKind::Normal)]);
    offloaded
        .extend([asks(vec![call("r2", "read", json!({ "file_path": "src/big.rs" }))]), AgentMessage::tool_text("r2", offloaded_preview, ToolKind::Normal)]);
    offloaded.extend(plain_read("tail"));
    assert!(stale_indices(&offloaded).is_empty(), "offloaded truncated preview must not supersede earlier complete read");

    // A partially failed batch read must NOT supersede an earlier successful batch with identical args.
    let mut batch = vec![AgentMessage::user("inspect")];
    batch.extend([
        asks(vec![call("b1", "read", json!({ "file_path": ["src/a.rs", "src/b.rs"] }))]),
        AgentMessage::tool_text("b1", format!("read 2\n\nsrc/a.rs [ok]\n{full}\n\nsrc/b.rs [ok]\n{full}"), ToolKind::Normal),
    ]);
    batch.extend([
        asks(vec![call("b2", "read", json!({ "file_path": ["src/a.rs", "src/b.rs"] }))]),
        AgentMessage::tool_text("b2", partial_batch, ToolKind::Normal),
    ]);
    batch.extend(plain_read("tail"));
    assert!(stale_indices(&batch).is_empty(), "partially failed batch read must not supersede earlier successful batch");
}
