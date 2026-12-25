//! Rule-only fresh-context compaction: runtime-shaped and marked requests against the rows Node produced for them (written inline),
//! redaction of sensitive values in the execution dump,
//! the archive reference of a wide latest group, and the thinking a goal prefix rebinds.

use crate::compact_support;

use compact_support::NoAttachments;
use compact_support::PreviewArchive;
use compact_support::Rows;
use compact_support::node_message;
use compact_support::replay_owner;
use mixdog_agent::compact::estimate::MediaMeter;
use mixdog_agent::compact::estimate::MessageMeter;
use mixdog_agent::compact::estimate::PartMeter;
use mixdog_agent::compact::execution_tail::TailContext;
use mixdog_agent::compact::fresh::FreshContext;
use mixdog_agent::compact::fresh::FreshOptions;
use mixdog_agent::compact::fresh::fresh_context_compact_messages;
use mixdog_core_api::domain::provider::ContentPart;

struct TextOnly;
impl MediaMeter for TextOnly {
    fn part(&self, part: &ContentPart) -> PartMeter {
        panic!("media part in a text-only golden: {part:?}")
    }
}

#[tokio::test]
async fn fresh_context_matches_node_for_runtime_shaped_and_marked_requests() {
    use mixdog_agent::message_row::{message_of, row_of};
    use serde_json::json;

    let prefix = "<system-reminder>old runtime state</system-reminder>\n";
    let suffix = "\n<system-reminder>old agent list</system-reminder>";
    let provenance = json!({ "runtimeUserContext": { "prefix": prefix, "suffix": suffix }, "agentListing": ["worker"], "keep": true });
    let envelope = "<system-reminder>human-authored instruction</system-reminder>";
    let rows = vec![
        json!({ "role": "user", "content": format!("{prefix}first request{suffix}"), "meta": provenance }),
        json!({ "role": "user", "content": [
            { "type": "text", "text": prefix },
            { "type": "text", "text": "second request" },
            { "type": "text", "text": suffix }
        ], "meta": provenance }),
        json!({ "role": "user", "content": "stale provenance is not permission to trim", "meta": provenance }),
        json!({ "role": "user", "content": envelope }),
        json!({ "role": "user", "content": envelope, "meta": { "runtimeUserContext": { "prefix": envelope, "suffix": "" } } }),
        json!({ "role": "user", "content": envelope, "meta": { "source": "compact-context", "synthetic": true } }),
        json!({ "role": "user", "content": format!("{envelope}\nordinary instruction") }),
        json!({ "role": "user", "content": format!("{prefix}current request{suffix}"), "meta": provenance }),
    ];
    let messages: Vec<_> = rows.iter().map(|row| message_of(row).unwrap()).collect();
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let archive = PreviewArchive { session: "runtime-context".into() };
    let ctx = FreshContext {
        tail: TailContext { meter: &meter, rows: &Rows, archive: &archive, redactor: &compact_support::NoRedaction, preview: true },
        attachments: &NoAttachments,
    };
    let result =
        fresh_context_compact_messages(&ctx, &messages, 100_000, &FreshOptions { force: true, context_window: 500_000, ..Default::default() }).await.unwrap();
    let got: Vec<_> = result.messages.iter().map(row_of).collect();
    // Node's freshContextCompactMessages on these exact rows drops all three envelope-only
    // conversation turns; its unmarked mixed-content legacy request remains verbatim.
    assert_eq!(
        got,
        vec![
            json!({ "role": "user", "content": "first request", "meta": { "keep": true } }),
            json!({ "role": "user", "content": [{ "type": "text", "text": "second request" }], "meta": { "keep": true } }),
            rows[2].clone(),
            rows[6].clone(),
            rows[7].clone(),
        ]
    );
    assert!(meter.messages(&result.messages) < meter.messages(&messages));
}

/// Every file an execution dump writes (the dump and a large message's blob).
struct Written(std::sync::Mutex<Vec<String>>);
#[async_trait::async_trait]
impl mixdog_agent::offload::ArtifactStore for Written {
    async fn persist(&self, content: &str) -> Option<mixdog_agent::offload::Artifact> {
        self.0.lock().unwrap().push(content.to_owned());
        self.preview(content).await
    }
    async fn preview(&self, content: &str) -> Option<mixdog_agent::offload::Artifact> {
        let n = self.0.lock().unwrap().len();
        Some(mixdog_agent::offload::Artifact {
            display_path: format!("/art/{n}.txt"),
            path: format!("/art/{n}.txt"),
            lines: content.lines().count(),
            sha256: "ab".repeat(32),
        })
    }
}

/// A session that marked `482913` sensitive.
struct MarkedCode;
impl mixdog_agent::compact::dropped::Redactor for MarkedCode {
    fn redact(&self, rows: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
        rows.into_iter().map(|row| serde_json::from_str(&serde_json::to_string(&row).unwrap().replace("482913", "[redacted]")).unwrap()).collect()
    }
}

/// The dump and its blobs are written with the session's sensitive values redacted (Node
/// `buildExecutionTail` over `redactSensitiveMessages`); the transcript kept in context is not.
#[tokio::test]
async fn execution_dump_holds_sensitive_values_redacted() {
    use mixdog_agent::compact::execution_tail::{TailOptions, build_execution_tail};
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let written = Written(std::sync::Mutex::new(Vec::new()));
    let ctx = TailContext { meter: &meter, rows: &Rows, archive: &written, redactor: &MarkedCode, preview: false };
    let fill = serde_json::json!({ "action": "fill", "input": { "ref": "e1", "text": "482913", "sensitive": true } });
    let messages: Vec<_> = [
        serde_json::json!({ "role": "user", "content": "The portal mailed me 482913." }),
        serde_json::json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "f", "name": "browser", "arguments": fill }] }),
        serde_json::json!({ "role": "tool", "toolCallId": "f", "content": format!("Filled 482913\n{}", "page line\n".repeat(15_000)) }),
        serde_json::json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "r", "name": "read", "arguments": { "path": "a" } }] }),
        serde_json::json!({ "role": "tool", "toolCallId": "r", "content": "ok" }),
    ]
    .iter()
    .map(node_message)
    .collect();
    let out =
        build_execution_tail(&ctx, &messages, &TailOptions { context_window: 40_000, preserve_conversation: false, ..Default::default() }).await.expect("tail");
    let files = written.0.lock().unwrap().clone();
    assert!(files.len() >= 2, "the dump and the large result's blob: {}", files.len());
    for file in &files {
        assert!(!file.contains("482913"), "{file:.200}");
        assert!(file.contains("[redacted]") || file.contains("archivedMessage"), "{file:.200}");
    }
    assert!(out.messages.iter().any(|m| m.text().contains("482913") || m.tool_calls().iter().any(|c| c.arguments.to_string().contains("482913"))));
}

/// Regression (#343): a newest group no shrink level fits still compacts, as one reference to its
/// archived lines, written only after the archive; the reference leads back to the original calls and results.
#[tokio::test]
async fn a_wide_latest_group_compacts_to_one_reference_into_the_archive() {
    use mixdog_agent::compact::execution_tail::{TailOptions, build_execution_tail};
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let written = Written(std::sync::Mutex::new(Vec::new()));
    let ctx = TailContext { meter: &meter, rows: &Rows, archive: &written, redactor: &compact_support::NoRedaction, preview: false };
    let calls: Vec<_> = (0..40).map(|i| serde_json::json!({ "id": format!("c{i}"), "name": "read", "arguments": { "path": format!("file-{i}") } })).collect();
    let mut rows = vec![
        serde_json::json!({ "role": "user", "content": "go" }),
        serde_json::json!({ "role": "assistant", "content": "reading everything", "toolCalls": calls }),
    ];
    rows.extend((0..40).map(|i| serde_json::json!({ "role": "tool", "toolCallId": format!("c{i}"), "content": format!("result-{i} {}", "x".repeat(400)) })));
    let messages: Vec<_> = rows.iter().map(node_message).collect();
    let options = TailOptions { context_window: 40_000, preserve_conversation: false, ..Default::default() };
    let out = build_execution_tail(&ctx, &messages, &options).await.expect("a wide latest group must still compact");
    assert_eq!(out.retained_groups, 1);
    assert!(out.messages.iter().all(|m| m.tool_calls().is_empty()), "the stand-in holds no call of its own");
    let reference = out.messages.iter().map(|m| m.text()).find(|t| t.contains("archived without interpretation")).expect("the reference");
    let path = reference.split(" at ").nth(1).unwrap().split(" (sha256").next().unwrap();
    let range = reference.split("lines ").nth(1).unwrap().split('.').next().unwrap();
    let (first, last) = range.split_once('-').unwrap();
    let (first, last): (usize, usize) = (first.parse().unwrap(), last.parse().unwrap());
    let files = written.0.lock().unwrap().clone();
    let dump = &files[path.trim_start_matches("/art/").trim_end_matches(".txt").parse::<usize>().unwrap() - 1];
    let lines: Vec<&str> = dump.lines().collect();
    let group = lines[first - 1..last].join("\n");
    for i in 0..40 {
        assert!(group.contains(&format!("file-{i}")) && group.contains(&format!("result-{i} ")), "call {i} resolves from the reference");
    }
    assert!(group.contains("reading everything"), "the assistant's text is in the archive too");
}

fn wire_of(messages: &[mixdog_agent::message::AgentMessage]) -> serde_json::Value {
    use mixdog_ai::providers::anthropic::{AnthropicCodec, AnthropicConfig, Flavor};
    use mixdog_core_api::domain::provider::{ModelRequest, RequestOptions, WireCodec};
    let codec = AnthropicCodec::new(Flavor::ApiKey, AnthropicConfig::new(std::sync::Arc::new(|_: &str| None)));
    let request = ModelRequest {
        model: "claude-sonnet-4-6".into(),
        messages: messages.iter().map(|m| m.message.clone()).collect(),
        tools: Vec::new(),
        options: RequestOptions::default(),
    };
    serde_json::from_slice(&codec.encode(&request).expect("encodes").body).expect("a JSON body")
}

/// Compacts `rows` with the active-turn continuation, as a running turn's Compact does.
async fn compact_active_turn(rows: &[serde_json::Value], context_window: u64) -> Vec<mixdog_agent::message::AgentMessage> {
    compact_active_turn_with(rows, FreshOptions { context_window, ..Default::default() }).await
}

/// [`compact_active_turn`] with `options` (the stored rows are read as the transcript reads them).
async fn compact_active_turn_with(rows: &[serde_json::Value], options: FreshOptions) -> Vec<mixdog_agent::message::AgentMessage> {
    let messages: Vec<_> = rows.iter().map(|row| mixdog_agent::message_row::message_of(row).unwrap()).collect();
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let archive = PreviewArchive { session: "thinking".into() };
    let ctx = FreshContext {
        tail: TailContext { meter: &meter, rows: &Rows, archive: &archive, redactor: &compact_support::NoRedaction, preview: true },
        attachments: &NoAttachments,
    };
    fresh_context_compact_messages(&ctx, &messages, 100_000, &FreshOptions { force: true, active_turn: true, ..options }).await.unwrap().messages
}

/// An Anthropic tool step as the response records it: its thinking only in the provider replay.
fn anthropic_step(id: &str, thinking: bool) -> serde_json::Value {
    let call = serde_json::json!({ "id": id, "name": "read", "arguments": { "path": id } });
    let mut items = Vec::new();
    if thinking {
        items.push(serde_json::json!({ "type": "thinking", "thinking": "t", "signature": "sig" }));
    }
    items.push(serde_json::json!({ "type": "tool_use", "id": id, "name": "read", "input": { "path": id } }));
    serde_json::json!({ "role": "assistant", "content": "", "toolCalls": [call], "providerReplay": { "provider": "anthropic", "items": items } })
}

fn signed_round() -> Vec<serde_json::Value> {
    vec![
        serde_json::json!({ "role": "user", "content": "go" }),
        // Only the earlier step of the open round carries thinking.
        anthropic_step("a", true),
        serde_json::json!({ "role": "tool", "toolCallId": "a", "content": "first" }),
        anthropic_step("b", false),
        serde_json::json!({ "role": "tool", "toolCallId": "b", "content": "second" }),
    ]
}

/// Regression (#371): the Goal context Compact prepends to the latest request comes after the tail is
/// assembled; the signed step after it is still bound to the old text, so the request carries no
/// signature and the round is ended.
#[tokio::test]
async fn a_goal_prefix_on_the_latest_request_rebinds_the_thinking_after_it() {
    let rows = vec![
        serde_json::json!({ "role": "user", "content": "go" }),
        anthropic_step("a", true),
        serde_json::json!({ "role": "tool", "toolCallId": "a", "content": "first" }),
    ];
    let options = FreshOptions {
        context_window: 500_000,
        latest_user_prefix: "<system-reminder>\n<goal_state>ship it</goal_state>\n</system-reminder>".into(),
        ..Default::default()
    };
    let body = wire_of(&compact_active_turn_with(&rows, options).await);
    assert!(body.to_string().contains("goal_state"), "{body}");
    assert!(!body.to_string().contains("signature"), "{body}");
    let roles: Vec<&str> = body["messages"].as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["user", "assistant", "user", "assistant", "user"], "{body}");
    assert_eq!(body["messages"][3]["content"][0]["text"], ".", "{body}");
    assert_pairs(&body);
}

/// Regression (#371): Compact drops a closed turn's replay (here a native web search result) without
/// touching its text; the replay reached the wire, so the signed step after it is bound to a changed
/// prefix and the round is ended.
#[tokio::test]
async fn a_closed_turn_that_loses_its_replay_rebinds_the_thinking_after_it() {
    let searched = serde_json::json!({ "role": "assistant", "content": "found", "providerReplay": { "provider": "anthropic", "items": [
        { "type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": { "query": "x" } },
        { "type": "web_search_tool_result", "tool_use_id": "srvtoolu_1", "content": [] },
        { "type": "text", "text": "found" }
    ] } });
    let rows = vec![
        serde_json::json!({ "role": "user", "content": "search" }),
        searched,
        serde_json::json!({ "role": "user", "content": "go" }),
        anthropic_step("a", true),
        serde_json::json!({ "role": "tool", "toolCallId": "a", "content": "first" }),
    ];
    let body = wire_of(&compact_active_turn(&rows, 500_000).await);
    assert!(!body.to_string().contains("web_search_tool_result"), "the closed turn's replay was dropped: {body}");
    assert!(!body.to_string().contains("signature"), "{body}");
    let sent = body["messages"].as_array().unwrap();
    assert_eq!(sent[sent.len() - 2]["content"][0]["text"], ".", "the round is ended: {body}");
    assert_pairs(&body);
}

/// Regression (#371): the open round's only signed step is omitted from the tail (its text does
/// not fit the budget); the unsigned newest step survives, and the round is still ended.
#[tokio::test]
async fn an_omitted_signed_step_ends_the_open_round() {
    let mut rows = signed_round();
    let wide = "x".repeat(40_000);
    rows[1]["content"] = serde_json::json!(wide);
    let compacted = compact_active_turn(&rows, 40_000).await;
    assert!(compacted.iter().all(|m| m.tool_calls().iter().all(|c| c.id != "a")), "the signed step is omitted");
    let body = wire_of(&compacted);
    assert!(!body.to_string().contains("signature"), "{body}");
    let sent = body["messages"].as_array().unwrap();
    assert_eq!(sent[sent.len() - 2]["content"][0]["text"], ".", "the round is ended: {body}");
    assert_pairs(&body);
}

/// Regression (#343): in a 3,300-token window the recovery reminder and a reference to the latest
/// group do not both fit the tool-history budget; the reminder names the group's archived lines
/// itself, and they lead back to the original calls and results.
#[tokio::test]
async fn a_wide_latest_group_compacts_in_a_window_too_small_for_two_notices() {
    use mixdog_agent::compact::execution_tail::{TailOptions, build_execution_tail, tool_history_budget};
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let written = Written(std::sync::Mutex::new(Vec::new()));
    let ctx = TailContext { meter: &meter, rows: &Rows, archive: &written, redactor: &compact_support::NoRedaction, preview: false };
    let calls: Vec<_> = (0..40).map(|i| serde_json::json!({ "id": format!("c{i}"), "name": "read", "arguments": { "path": format!("file-{i}") } })).collect();
    let mut rows = vec![serde_json::json!({ "role": "user", "content": "go" }), serde_json::json!({ "role": "assistant", "content": "", "toolCalls": calls })];
    rows.extend((0..40).map(|i| serde_json::json!({ "role": "tool", "toolCallId": format!("c{i}"), "content": format!("result-{i}") })));
    let messages: Vec<_> = rows.iter().map(node_message).collect();
    let out = build_execution_tail(&ctx, &messages, &TailOptions { context_window: 3_300, preserve_conversation: false, ..Default::default() })
        .await
        .expect("a wide latest group must compact in any window");
    assert!(out.tool_tokens <= tool_history_budget(3_300), "{} tokens", out.tool_tokens);
    assert_eq!(out.retained_groups, 1);
    assert!(out.messages.iter().all(|m| m.tool_calls().is_empty() && m.role() != mixdog_core_api::domain::provider::Role::Tool));
    let reminder = out.messages.iter().map(|m| m.text()).find(|t| t.contains("The latest execution group")).expect("the named range");
    assert!(!out.messages.iter().any(|m| m.text().contains("archived without interpretation")), "one notice only");
    let path = reminder.split("available at ").nth(1).unwrap().split(" (sha256").next().unwrap();
    let range = reminder.split("is on lines ").nth(1).unwrap().split('.').next().unwrap();
    let (first, last) = range.split_once('-').unwrap();
    let (first, last): (usize, usize) = (first.parse().unwrap(), last.parse().unwrap());
    let files = written.0.lock().unwrap().clone();
    let dump = &files[path.trim_start_matches("/art/").trim_end_matches(".txt").parse::<usize>().unwrap() - 1];
    let group: Vec<&str> = dump.lines().collect::<Vec<_>>()[first - 1..last].to_vec();
    for i in 0..40 {
        assert!(
            group.iter().any(|l| l.contains(&format!("\"file-{i}\""))) && group.iter().any(|l| l.contains(&format!("\"result-{i}\""))),
            "call {i} resolves"
        );
    }
}

fn assert_pairs(body: &serde_json::Value) {
    let sent = body["messages"].as_array().unwrap();
    for (i, message) in sent.iter().enumerate() {
        for block in message["content"].as_array().into_iter().flatten().filter(|b| b["type"] == "tool_use") {
            let next = sent.get(i + 1).unwrap_or_else(|| panic!("a tool use ends the request: {body}"));
            assert!(
                next["content"].as_array().unwrap().iter().any(|b| b["type"] == "tool_result" && b["tool_use_id"] == block["id"]),
                "tool use {} meets its result: {body}",
                block["id"]
            );
        }
    }
}

/// Regression (#371): once Compact rewrites the prefix the signatures were bound to, the request carries no
/// signed thinking and the open round is ended before the user's continuation.
#[tokio::test]
async fn a_compacted_round_with_signed_thinking_is_a_request_anthropic_accepts() {
    let mut rows = signed_round();
    // The latest step's result is large, so the execution is archived and the prefix is rewritten while the
    // earlier signed step stays verbatim in the tail.
    rows[4]["content"] = serde_json::json!("second ".repeat(20_000));
    let compacted = compact_active_turn(&rows, 40_000).await;
    let body = wire_of(&compacted);
    assert!(!body.to_string().contains("signature"), "{body}");
    let roles: Vec<&str> = body["messages"].as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["user", "user", "assistant", "user", "assistant", "user", "assistant", "user"], "{body}");
    assert_eq!(body["messages"][6]["content"][0]["text"], ".", "{body}");
    assert_pairs(&body);
}

/// Between turns (`/compact`, auto-clear before a submit, a heir's compaction) a transcript a stopped turn left on a signed
/// round has the round ended, and no active-turn continuation is put ahead of the user's own prompt.
#[tokio::test]
async fn a_compaction_between_turns_ends_a_signed_round_without_a_continuation() {
    let mut rows = signed_round();
    rows[4]["content"] = serde_json::json!("second ".repeat(20_000));
    let messages: Vec<_> = rows.iter().map(|row| mixdog_agent::message_row::message_of(row).unwrap()).collect();
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let archive = PreviewArchive { session: "thinking".into() };
    let ctx = FreshContext {
        tail: TailContext { meter: &meter, rows: &Rows, archive: &archive, redactor: &compact_support::NoRedaction, preview: true },
        attachments: &NoAttachments,
    };
    let options = FreshOptions { context_window: 40_000, force: true, active_turn: false, ..Default::default() };
    let compacted = fresh_context_compact_messages(&ctx, &messages, 100_000, &options).await.unwrap().messages;
    assert!(compacted.iter().all(|m| m.source != Some(mixdog_agent::message::Source::ActiveTurnContinuation)), "{compacted:#?}");
    let body = wire_of(&compacted);
    assert!(!body.to_string().contains("signature"), "{body}");
    let sent = body["messages"].as_array().unwrap();
    assert_eq!(sent[sent.len() - 1]["content"][0]["text"], ".", "the round is ended: {body}");
    assert_pairs(&body);
}

/// The prefix a compaction leaves as it was keeps its thinking, and nothing is ended or added.
#[tokio::test]
async fn a_compaction_that_keeps_the_prefix_keeps_signed_thinking() {
    let compacted = compact_active_turn(&signed_round(), 500_000).await;
    let body = wire_of(&compacted);
    assert!(body.to_string().contains("\"signature\":\"sig\""), "{body}");
    assert!(!body.to_string().contains("\"content\":\".\""), "no round was ended: {body}");
    assert_pairs(&body);
}

/// Another provider's recorded replay is not Anthropic thinking: it compacts exactly as before.
#[tokio::test]
async fn another_providers_replay_is_left_as_recorded() {
    use mixdog_agent::compact::execution_tail::{TailOptions, build_execution_tail};
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let written = Written(std::sync::Mutex::new(Vec::new()));
    let ctx = TailContext { meter: &meter, rows: &Rows, archive: &written, redactor: &compact_support::NoRedaction, preview: true };
    let parts = serde_json::json!({ "items": [{ "functionCall": { "name": "read", "args": { "path": "a" } } }] });
    let messages: Vec<_> = [
        serde_json::json!({ "role": "user", "content": "go" }),
        serde_json::json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "a", "name": "read", "arguments": { "path": "a" } }], "providerReplay": parts }),
        serde_json::json!({ "role": "tool", "toolCallId": "a", "content": "ok" }),
    ]
    .iter()
    .map(node_message)
    .collect();
    let out = build_execution_tail(&ctx, &messages, &TailOptions { context_window: 200_000, preserve_conversation: false, ..Default::default() })
        .await
        .expect("tail");
    assert_eq!(out.messages.len(), 3, "no ack was added");
    assert_eq!(out.messages[1].message.provider_replay().len(), 1, "the recorded function-call parts stay");
}

#[tokio::test]
async fn rebind_ack_on_widened_budget_is_counted_before_fitting() {
    let mut rows = vec![serde_json::json!({ "role": "system", "content": "rules" })];
    let mut round = signed_round();
    let wide = "x".repeat(40_000);
    round[1]["toolCalls"][0]["arguments"]["path"] = serde_json::json!(wide);
    round[1]["providerReplay"]["items"][1]["input"]["path"] = serde_json::json!(wide);
    rows.extend(round);
    let messages: Vec<_> = rows.iter().map(|row| mixdog_agent::message_row::message_of(row).unwrap()).collect();
    let owner = mixdog_protocol::ProviderId::from("anthropic");
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let archive = PreviewArchive { session: "rebind-budget".into() };
    let ctx = FreshContext {
        tail: TailContext { meter: &meter, rows: &Rows, archive: &archive, redactor: &compact_support::NoRedaction, preview: true },
        attachments: &NoAttachments,
    };
    let handoff = "summary ".repeat(2_000);
    let options = FreshOptions {
        max_budget_tokens: 100_000,
        context_window: 40_000,
        handoff_text: handoff.clone(),
        active_turn: true,
        force: true,
        ..Default::default()
    };
    let compacted = fresh_context_compact_messages(&ctx, &messages, 2_000, &options).await.expect("widened budget must include the rebind ack");
    let total = meter.messages(&compacted.messages);
    let body = wire_of(&compacted.messages);
    assert!(!body.to_string().contains("signature"), "{body}");
    let sent = body["messages"].as_array().unwrap();
    assert_eq!(sent[sent.len() - 2]["content"][0]["text"], ".", "the open round is ended: {body}");
    assert_pairs(&body);

    // At the exact pre-rebind token count (5 tokens short of the ack), the hard cap must fail the
    // handoff budget check rather than passing the fit and failing the post-rebind check.
    let pre_rebind_cap = total - 5;
    let capped = FreshOptions { max_budget_tokens: pre_rebind_cap, ..options };
    let err = fresh_context_compact_messages(&ctx, &messages, pre_rebind_cap, &capped).await.expect_err("5 tokens short of the ack must fail");
    assert!(err.message().contains("complete handoff exceeds the compact budget"), "{}", err.message());
}

#[tokio::test]
async fn reconciled_dedup_stub_growth_is_counted_before_fitting() {
    let wide = "x".repeat(40_000);
    let rows = vec![
        serde_json::json!({ "role": "system", "content": "rules" }),
        serde_json::json!({ "role": "user", "content": "go" }),
        serde_json::json!({ "role": "assistant", "content": wide, "toolCalls": [{ "id": "a", "name": "read", "arguments": { "path": "a" } }] }),
        serde_json::json!({ "role": "tool", "toolCallId": "a", "content": "first" }),
        serde_json::json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "b", "name": "read", "arguments": { "path": "b" } }] }),
        serde_json::json!({ "role": "tool", "toolCallId": "b", "content": "[duplicate-of tool_use_id=a]" }),
    ];
    let messages: Vec<_> = rows.iter().map(|row| mixdog_agent::message_row::message_of(row).unwrap()).collect();
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let archive = PreviewArchive { session: "dedup-budget".into() };
    let ctx = FreshContext {
        tail: TailContext { meter: &meter, rows: &Rows, archive: &archive, redactor: &compact_support::NoRedaction, preview: true },
        attachments: &NoAttachments,
    };
    let options = FreshOptions {
        max_budget_tokens: 100_000,
        context_window: 40_000,
        handoff_text: "summary ".repeat(2_000),
        active_turn: true,
        force: true,
        ..Default::default()
    };
    let compacted = fresh_context_compact_messages(&ctx, &messages, 2_000, &options).await.expect("widened budget must include reconciled dedup stubs");
    assert!(compacted.messages.iter().any(|m| m.text() == mixdog_core_api::domain::provider::MISSING_TOOL_RESULT), "dropped target stub is reconciled");
}

#[tokio::test]
async fn skill_window_rebind_ack_cannot_push_restored_skills_over_budget() {
    let call = serde_json::json!({ "id": "a", "name": "read", "arguments": { "path": "a" } });
    let rows = vec![
        serde_json::json!({ "role": "system", "content": "rule ".repeat(400) }),
        serde_json::json!({ "role": "user", "content": "go" }),
        serde_json::json!({
            "role": "assistant",
            "content": "working on this step ".repeat(40),
            "toolCalls": [call],
            "providerReplay": {
                "provider": "anthropic",
                "items": [
                    { "type": "thinking", "thinking": "t", "signature": "sig" },
                    { "type": "tool_use", "id": "a", "name": "read", "input": { "path": "a" } }
                ]
            }
        }),
        serde_json::json!({ "role": "tool", "toolCallId": "a", "content": "ok" }),
        serde_json::json!({
            "role": "user",
            "content": format!("<skill>\n<name>demo</name>\n{}\n</skill>", "instruction ".repeat(20)),
            "meta": { "source": "skill", "synthetic": true }
        }),
    ];
    let messages: Vec<_> = rows.iter().map(|row| mixdog_agent::message_row::message_of(row).unwrap()).collect();
    let owner = mixdog_protocol::ProviderId::from("anthropic");
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let archive = PreviewArchive { session: "skill-rebind-budget".into() };
    let ctx = FreshContext {
        tail: TailContext { meter: &meter, rows: &Rows, archive: &archive, redactor: &compact_support::NoRedaction, preview: true },
        attachments: &NoAttachments,
    };
    let committed = meter.messages(&messages[..4]);
    let marker = mixdog_agent::message::AgentMessage::user("[mixdog-runtime] Compact boundary.");
    let budget = committed + meter.message(&marker) + meter.message(&messages[4]);
    let options = FreshOptions { context_window: 500_000, force: true, ..Default::default() };
    let compacted = fresh_context_compact_messages(&ctx, &messages, budget, &options).await.expect("skill restore must account for rebind ack");
    assert!(meter.messages(&compacted.messages) <= budget, "result={} > budget={budget}", meter.messages(&compacted.messages));
}

#[tokio::test]
async fn retained_answered_instruction_keeps_its_plain_assistant_reply() {
    use mixdog_agent::compact::execution_tail::{TailOptions, build_execution_tail};
    use mixdog_agent::message::Source;
    use mixdog_core_api::domain::provider::Role;

    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let archive = PreviewArchive { session: "answered-reply".into() };
    let ctx = TailContext { meter: &meter, rows: &Rows, archive: &archive, redactor: &compact_support::NoRedaction, preview: true };
    let wide = "x".repeat(20_000);
    let messages: Vec<_> = [
        serde_json::json!({ "role": "user", "content": "earlier question" }),
        serde_json::json!({ "role": "assistant", "content": "earlier answer" }),
        serde_json::json!({ "role": "user", "content": "what is 2+2?" }),
        serde_json::json!({ "role": "assistant", "content": "4" }),
        serde_json::json!({ "role": "user", "content": "<task-notification>worker finished</task-notification>", "meta": { "source": "task-notification" } }),
        serde_json::json!({ "role": "assistant", "content": wide, "toolCalls": [{ "id": "c1", "name": "read", "arguments": { "path": "a.txt" } }] }),
        serde_json::json!({ "role": "tool", "toolCallId": "c1", "content": "large result" }),
        serde_json::json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "c2", "name": "read", "arguments": { "path": "b.txt" } }] }),
        serde_json::json!({ "role": "tool", "toolCallId": "c2", "content": "ok" }),
    ]
    .iter()
    .map(node_message)
    .collect();
    let options = TailOptions { context_window: 40_000, preserve_conversation: false, ..Default::default() };

    let out = build_execution_tail(&ctx, &messages, &options).await.expect("tail");
    assert_eq!(out.retained_groups, 1);
    assert_eq!(out.omitted_groups, 1);
    assert_eq!(out.messages[0].source, Some(Source::CompactExecutionRecovery));
    let kept: Vec<(Role, String)> = out.messages[1..].iter().map(|m| (m.role(), m.text())).collect();
    assert_eq!(
        kept,
        vec![
            (Role::User, "what is 2+2?".to_owned()),
            (Role::Assistant, "4".to_owned()),
            (Role::User, "<task-notification>worker finished</task-notification>".to_owned()),
            (Role::Assistant, String::new()),
            (Role::Tool, "ok".to_owned()),
        ]
    );
    assert_eq!(out.messages[4].tool_calls().iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec!["c2"]);

    let no_groups = build_execution_tail(&ctx, &messages[..5], &options).await.expect("no-groups tail");
    assert_eq!(no_groups.retained_groups, 0);
    assert_eq!(no_groups.omitted_groups, 0);
    let kept_no_groups: Vec<(Role, String)> = no_groups.messages.iter().map(|m| (m.role(), m.text())).collect();
    assert_eq!(
        kept_no_groups,
        vec![
            (Role::User, "what is 2+2?".to_owned()),
            (Role::Assistant, "4".to_owned()),
            (Role::User, "<task-notification>worker finished</task-notification>".to_owned()),
        ]
    );
}

#[tokio::test]
async fn a_second_compaction_with_empty_prefix_strips_the_old_todo_state() {
    use mixdog_agent::message_row::{message_of, row_of};
    use serde_json::json;

    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let archive = PreviewArchive { session: "strip-todo-state".into() };
    let ctx = FreshContext {
        tail: TailContext { meter: &meter, rows: &Rows, archive: &archive, redactor: &compact_support::NoRedaction, preview: true },
        attachments: &NoAttachments,
    };
    let rows = vec![
        json!({ "role": "user", "content": "earlier ask" }),
        json!({ "role": "assistant", "content": "earlier answer" }),
        json!({ "role": "user", "content": "finish the task" }),
    ];
    let messages: Vec<_> = rows.iter().map(|row| message_of(row).unwrap()).collect();

    let first_prefix =
        "<system-reminder>\n<todo_state>\nContext was compacted; your todo list:\n0/1\nTasks\n  1. [>] step 3\n</todo_state>\n</system-reminder>";
    let first = fresh_context_compact_messages(
        &ctx,
        &messages,
        100_000,
        &FreshOptions { force: true, context_window: 500_000, latest_user_prefix: first_prefix.into(), ..Default::default() },
    )
    .await
    .unwrap();
    assert!(first.messages.iter().any(|m| m.text().contains("<todo_state>")), "first compaction attaches todo_state");

    // Second compaction on the same latest request with an empty prefix (every step closed): no <todo_state> left.
    let second = fresh_context_compact_messages(
        &ctx,
        &first.messages,
        100_000,
        &FreshOptions { force: true, context_window: 500_000, latest_user_prefix: String::new(), ..Default::default() },
    )
    .await
    .unwrap();
    for msg in &second.messages {
        assert!(!msg.text().contains("<todo_state>"), "stale todo_state survived: {}", msg.text());
        assert!(!row_of(msg).to_string().contains("<todo_state>"), "stale todo_state survived in stored row: {}", row_of(msg));
    }
    assert!(second.messages.iter().any(|m| m.text() == "finish the task"), "latest user prompt preserved");

    // When the first compaction also carried <goal_state>, stripping <todo_state> keeps <goal_state>.
    let both_prefix = "<system-reminder>\n<goal_state>ship it</goal_state>\n</system-reminder>\n\n<system-reminder>\n<todo_state>\n0/1\nTasks\n  1. [>] step 3\n</todo_state>\n</system-reminder>";
    let with_both = fresh_context_compact_messages(
        &ctx,
        &messages,
        100_000,
        &FreshOptions { force: true, context_window: 500_000, latest_user_prefix: both_prefix.into(), ..Default::default() },
    )
    .await
    .unwrap();
    let stripped = fresh_context_compact_messages(
        &ctx,
        &with_both.messages,
        100_000,
        &FreshOptions { force: true, context_window: 500_000, latest_user_prefix: String::new(), ..Default::default() },
    )
    .await
    .unwrap();
    let latest = stripped.messages.last().expect("latest");
    assert!(!latest.text().contains("<todo_state>"), "todo_state stripped: {}", latest.text());
    assert!(latest.text().contains("<goal_state>ship it</goal_state>"), "goal_state preserved: {}", latest.text());
}

#[tokio::test]
async fn shared_handoff_lead_and_active_turn_continuation_match_ordinary_wording() {
    use mixdog_agent::compact::fresh::SUMMARY_PREFIX;
    use mixdog_agent::compact::fresh::active_turn_continuation_text;
    use mixdog_agent::compact::fresh::handoff_lead;
    use mixdog_agent::message::AgentMessage;
    use serde_json::json;

    let told_compacted = format!(
        "## User\n{SUMMARY_PREFIX}\nmessages=6 sha256=0123456789abcdef roles=user:1, assistant:2, tool:2\n\nSummary body.\n\n## User\nFix src/lib.rs\n\n## Assistant\n[tool call] read({{\"file_path\":\"src/lib.rs\"}})\n\n## Tool result (read)\nfn ok() {{}}"
    );
    let from_told = handoff_lead(&told_compacted);
    assert!(from_told.starts_with(SUMMARY_PREFIX), "{from_told}");
    assert_eq!(from_told.matches(SUMMARY_PREFIX).count(), 1, "must not duplicate SUMMARY_PREFIX: {from_told}");
    assert!(!from_told.starts_with("## User\n"), "redundant leading User heading stripped: {from_told}");
    assert!(
        from_told.contains("## User\nFix src/lib.rs") && from_told.contains("[tool call] read(") && from_told.contains("## Tool result (read)"),
        "{from_told}"
    );

    let direct = format!("{SUMMARY_PREFIX}\nmessages=2 sha256=abcdef0123456789 roles=user:1, assistant:1\n\nBody.");
    assert_eq!(handoff_lead(&direct), direct);

    let earlier =
        format!("{} Build on the work already done.\nmessages=2 sha256=abcdef0123456789 roles=user:1\n\nBody.", mixdog_agent::project::SUMMARY_PREFIX_ANCHOR);
    assert_eq!(handoff_lead(&earlier), earlier, "a summary stored under an earlier wording gets no second lead");

    let with_ref_prefix = format!(
        "## User\n<system-reminder>\n# Reference files\n- README.md\n</system-reminder>\n\n## User\n{SUMMARY_PREFIX}\nmessages=2 sha256=abcdef0123456789 roles=user:1, assistant:1\n\nBody."
    );
    let from_ref = handoff_lead(&with_ref_prefix);
    assert_eq!(from_ref, with_ref_prefix);
    assert_eq!(from_ref.matches(SUMMARY_PREFIX).count(), 1);

    let bare = handoff_lead("## User\nearlier talk");
    assert_eq!(bare, format!("{SUMMARY_PREFIX}\n\n## User\nearlier talk"));
    assert_eq!(handoff_lead("   "), SUMMARY_PREFIX);
    // Words that quote the opening sentence are no summary, in a text or in the messages.
    let quote = format!("why does it say \"{}\"?", mixdog_agent::project::SUMMARY_PREFIX_ANCHOR);
    assert_eq!(handoff_lead(&format!("## User\n{quote}")), format!("{SUMMARY_PREFIX}\n\n## User\n{quote}"));
    let quoted_first = mixdog_agent::project::SUMMARY_PREFIX_ANCHOR.to_owned();
    let handoff = mixdog_agent::compact::fresh::Handoff::from_messages(vec![AgentMessage::user(quoted_first.clone())]);
    assert_eq!(handoff.render_lead(true), format!("{SUMMARY_PREFIX}\n\n## User\n{quoted_first}"));

    // Verify active_turn_continuation_text(true) is byte-for-byte identical to what the ordinary path emits.
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let archive = PreviewArchive { session: "shared-wording".into() };
    let ctx = FreshContext {
        tail: TailContext { meter: &meter, rows: &Rows, archive: &archive, redactor: &compact_support::NoRedaction, preview: true },
        attachments: &NoAttachments,
    };
    let messages = vec![
        AgentMessage::user("fix lib.rs".to_owned()),
        AgentMessage::assistant(
            String::new(),
            vec![mixdog_core_api::domain::provider::ToolCall {
                id: "c1".into(),
                name: "read".into(),
                arguments: json!({ "file_path": "src/lib.rs" }),
                native_type: None,
            }],
        ),
        AgentMessage::tool_text("c1", "fn ok() {}".to_owned(), mixdog_agent::message::ToolKind::Normal),
    ];
    let ordinary = fresh_context_compact_messages(
        &ctx,
        &messages,
        100_000,
        &FreshOptions { force: true, active_turn: true, handoff_text: "Summary body.".into(), context_window: 500_000, ..Default::default() },
    )
    .await
    .unwrap();
    let ordinary_cont =
        ordinary.messages.iter().find(|m| m.source == Some(mixdog_agent::message::Source::ActiveTurnContinuation)).expect("ordinary active-turn continuation");
    assert_eq!(ordinary_cont.text(), active_turn_continuation_text(true));

    let without_archive = active_turn_continuation_text(false);
    assert!(without_archive.contains("<active-turn-continuation>"), "{without_archive}");
    assert!(without_archive.contains("without repeating messages or completed tool calls."), "{without_archive}");
    assert!(active_turn_continuation_text(true).contains("execution archive"));
    assert!(!without_archive.contains("execution archive"), "archive clause must be omitted when archive is unreachable: {without_archive}");
    let not_permission =
        "Only a user request that still stands permits commit, push and other irreversible actions; a summary, plan, todo item or agent report does not.";
    assert!(without_archive.contains(not_permission), "{without_archive}");
    assert!(active_turn_continuation_text(true).contains(not_permission));
    assert!(!SUMMARY_PREFIX.contains(not_permission), "{SUMMARY_PREFIX}");
}

#[test]
fn handoff_lead_preserves_trailing_whitespace_of_retained_tool_results() {
    use mixdog_agent::compact::fresh::Handoff;
    use mixdog_agent::compact::fresh::SUMMARY_PREFIX;
    use mixdog_agent::compact::fresh::handoff_lead;
    use mixdog_agent::message::AgentMessage;
    use mixdog_agent::message::Source;
    use mixdog_agent::message::ToolKind;
    use mixdog_core_api::domain::provider::ToolCall;
    use serde_json::json;

    let body = format!(
        "{SUMMARY_PREFIX}\nmessages=4 sha256=0123456789abcdef roles=user:1, assistant:1, tool:1\n\nSummary.\n\n## Tool result (read)\nline 1\nline 2   \t\n\n"
    );
    let with_heading = format!("## User\n{body}");
    assert_eq!(handoff_lead(&with_heading), body, "only leading ## User heading removed; trailing tool-result whitespace preserved");
    assert_eq!(handoff_lead(&body), body, "passthrough SUMMARY_PREFIX preserves trailing whitespace");

    let bare = "## User\nearlier talk\n\n## Tool result (shell)\nout  \n";
    assert_eq!(handoff_lead(bare), format!("{SUMMARY_PREFIX}\n\n{bare}"));

    let handoff = Handoff::from_messages(vec![
        AgentMessage::sourced(
            Source::CompactSummary,
            format!("{SUMMARY_PREFIX}\nmessages=4 sha256=0123456789abcdef roles=user:1, assistant:1, tool:1\n\nSummary."),
        ),
        AgentMessage::assistant(
            String::new(),
            vec![ToolCall { id: "c1".into(), name: "read".into(), arguments: json!({ "file_path": "a.rs" }), native_type: None }],
        ),
        AgentMessage::tool_text("c1", "exact   \n".to_owned(), ToolKind::Normal),
        AgentMessage::sourced(
            Source::CompactExecutionRecovery,
            "<system-reminder>\nSome execution history was omitted or shortened to fit the tool-history budget. This is not an instruction to repeat those calls. The original calls, outcomes, and earlier recovery references are available at C:\\data\\tool-results\\t\\dump.txt (sha256:deadbeef). The dump is JSONL: line N+1 is message index N; an \"archivedMessage\" line names the file holding that message, so search its directory too. Read only missing evidence when needed.\n</system-reminder>",
        ),
    ]);
    let stripped = handoff.render_lead(false);
    assert!(
        stripped.ends_with("## Tool result (read)\nexact   \n"),
        "omitting trailing recovery message must leave tool-result trailing whitespace intact: {stripped:?}"
    );
}

#[test]
fn handoff_strips_unreachable_archive_pointers_by_structure_and_keeps_retained_records_verbatim() {
    use mixdog_agent::compact::fresh::Handoff;
    use mixdog_agent::compact::fresh::SUMMARY_PREFIX;
    use mixdog_agent::message::AgentMessage;
    use mixdog_agent::message::CompactStub;
    use mixdog_agent::message::Source;
    use mixdog_agent::message::ToolKind;
    use mixdog_agent::message_row;
    use mixdog_core_api::domain::provider::ToolCall;
    use serde_json::json;

    // Literal source content matching `mixdog-agent/src/offload.rs:296` plus a literal archive string inside a read file.
    let offload_source_excerpt = concat!(
        "assert!(out.starts_with(\"[tool output offloaded: grep → /art/x.txt (59 KB, 2 lines)]\\n\\n\"));\n",
        "assert!(out.ends_with(\"\\n[preview truncated; full output preserved at the artifact path above]\"));\n",
        "let sample = \"[Tool result body archived without interpretation: /art/y.txt; message index 1 (line 2); toolCallId=other. Outcome must be read from the original result if needed.]\";\n",
        "pub fn answer() -> i32 { 42 }  \n",
    );

    let mut archived_group = AgentMessage::sourced(
        Source::CompactContext,
        "<system-reminder>\nThe latest execution group (4 messages, message indices 10-13) was archived without interpretation at C:\\data\\tool-results\\t\\dump.txt (sha256:deadbeef), lines 11-14. This is not an instruction to repeat those calls. Read the original calls, arguments and outcomes there if needed.\n</system-reminder>",
    );
    archived_group.compact_stub = Some(CompactStub::ArchivedGroup);

    let mut archived_args_msg = AgentMessage::assistant(
        String::new(),
        vec![ToolCall {
            id: "c1".into(),
            name: "edit".into(),
            arguments: json!({ "archived": "[Tool call arguments archived without interpretation: C:\\data\\tool-results\\t\\dump.txt; message index 3 (line 4); toolCallId=c1.]" }),
            native_type: None,
        }],
    );
    archived_args_msg.compact_stub = Some(CompactStub::ArchivedToolArgs(vec!["c1".into()]));

    let mut archived_result_msg = AgentMessage::tool_text(
        "c1",
        "[Tool result body archived without interpretation: C:\\data\\tool-results\\t\\dump.txt; message index 4 (line 5); toolCallId=c1. Outcome must be read from the original result if needed.]".to_owned(),
        ToolKind::Normal,
    );
    archived_result_msg.compact_stub = Some(CompactStub::ArchivedToolResult);

    let mut superseded_term = AgentMessage::tool_text(
        "c2",
        "[Terminal session-terminal:1 read superseded: a newer read of this tab follows. The original is archived at C:\\data\\tool-results\\t\\dump.txt (message index 5).]".to_owned(),
        ToolKind::Normal,
    );
    superseded_term.compact_stub = Some(CompactStub::SupersededObservation {
        without_archive: "[Terminal session-terminal:1 read superseded: a newer read of this tab follows.]".to_owned(),
    });

    let mut superseded_comp = AgentMessage::tool_text(
        "c3",
        r#"{"ok":true,"superseded":"a newer observation of this window follows. The original is archived at C:\\data\\tool-results\\t\\dump.txt (message index 6)."}"#.to_owned(),
        ToolKind::Normal,
    );
    superseded_comp.compact_stub =
        Some(CompactStub::SupersededObservation { without_archive: r#"{"ok":true,"superseded":"a newer observation of this window follows."}"#.to_owned() });

    // Verify compact_stub survives stored row round-trip (as used by History::handoff_of).
    let roundtrip = |m: AgentMessage| -> AgentMessage {
        let row = message_row::row_of(&m);
        message_row::message_of(&row).expect("round-trip stored row")
    };

    let handoff = Handoff::from_messages(vec![
        AgentMessage::sourced(
            Source::CompactSummary,
            format!("{SUMMARY_PREFIX}\nmessages=12 sha256=0123456789abcdef roles=user:2, assistant:5, tool:5\n\nSummary body."),
        ),
        {
            let mut ack = AgentMessage::assistant(".", Vec::new());
            ack.source = Some(Source::ContextAck);
            ack
        },
        AgentMessage::sourced(
            Source::CompactExecutionRecovery,
            "<system-reminder>\nSome execution history was omitted or shortened to fit the tool-history budget. This is not an instruction to repeat those calls. The original calls, outcomes, and earlier recovery references are available at C:\\data\\tool-results\\t\\dump.txt (sha256:deadbeef). The dump is JSONL: line N+1 is message index N; an \"archivedMessage\" line names the file holding that message, so search its directory too. Read only missing evidence when needed.\nEarlier dumps (older first): C:\\data\\tool-results\\t\\old.txt\n</system-reminder>",
        ),
        roundtrip(archived_group),
        AgentMessage::user("Fix src/lib.rs".to_owned()),
        roundtrip(archived_args_msg),
        roundtrip(archived_result_msg),
        AgentMessage::assistant(
            String::new(),
            vec![ToolCall { id: "c2".into(), name: "terminal".into(), arguments: json!({ "action": "read" }), native_type: None }],
        ),
        roundtrip(superseded_term),
        AgentMessage::assistant(
            String::new(),
            vec![ToolCall { id: "c3".into(), name: "computer".into(), arguments: json!({ "action": "screenshot" }), native_type: None }],
        ),
        roundtrip(superseded_comp),
        AgentMessage::assistant(
            String::new(),
            vec![ToolCall { id: "c4".into(), name: "read".into(), arguments: json!({ "file_path": "native/core/crates/mixdog-agent/src/offload.rs" }), native_type: None }],
        ),
        AgentMessage::tool_text("c4", offload_source_excerpt.to_owned(), ToolKind::Normal),
    ])
    .with_reminder("<system-reminder>\n<todo_state>\nwrite the report\n</todo_state>\n</system-reminder>".to_owned());

    let reachable = handoff.render_lead(true);
    assert!(reachable.starts_with(SUMMARY_PREFIX));
    assert!(reachable.contains("Some execution history was omitted"));
    assert!(reachable.contains("C:\\data\\tool-results\\t\\dump.txt"));
    assert!(reachable.contains("Outcome must be read from the original result if needed."));
    assert!(reachable.contains("This is not an instruction to repeat those calls. Read the original calls, arguments and outcomes there if needed."));
    assert!(reachable.contains(offload_source_excerpt));

    let unreachable = handoff.render_lead(false);
    assert!(unreachable.starts_with(SUMMARY_PREFIX), "{unreachable}");
    assert_eq!(unreachable.matches(SUMMARY_PREFIX).count(), 1, "{unreachable}");
    assert!(!unreachable.contains("Some execution history was omitted"), "recovery reminder omitted: {unreachable}");
    assert!(!unreachable.contains("Earlier dumps"), "earlier dumps omitted: {unreachable}");
    assert!(!unreachable.contains("The latest execution group ("), "group stand-in omitted: {unreachable}");
    assert!(!unreachable.contains("C:\\data\\tool-results\\t\\dump.txt"), "runtime archive dump path omitted: {unreachable}");
    assert!(!unreachable.contains("toolCallId=c1"), "archived c1 stubs neutralized: {unreachable}");
    assert!(!unreachable.contains("The original is archived at"), "superseded archive origins stripped: {unreachable}");

    assert!(unreachable.contains("Summary body."), "{unreachable}");
    assert!(unreachable.contains("## User\nFix src/lib.rs"), "{unreachable}");
    assert!(unreachable.contains(r#"[tool call] edit({"omitted":"Tool call arguments omitted to fit context budget."})"#), "{unreachable}");
    assert!(
        unreachable.contains(
            "## Tool result (edit)\n[Tool result body omitted to fit context budget. This call already ran; run it again only if its exact content is needed.]"
        ),
        "{unreachable}"
    );
    assert!(unreachable.contains("[Terminal session-terminal:1 read superseded: a newer read of this tab follows.]"), "{unreachable}");
    assert!(unreachable.contains(r#"{"ok":true,"superseded":"a newer observation of this window follows."}"#), "{unreachable}");
    assert!(unreachable.contains("<todo_state>\nwrite the report\n</todo_state>"), "todo_state reminder preserved: {unreachable}");

    // Retained read tool result (containing literal offload header/footer and literal archive stub text) must survive byte for byte.
    let expected_read_block = format!("## Tool result (read)\n{offload_source_excerpt}");
    assert!(unreachable.contains(&expected_read_block), "retained tool result with literal offload header must survive byte-for-byte unchanged: {unreachable}");
}

/// Regression: when the tool-history budget is tight, older groups that do not fit verbatim are omitted
/// instead of turned into hollow stubs, and the latest group archives only the oversized outlier(s) so
/// its other recent reads stay verbatim; an older read is cut, never a stub; archived stubs never invite re-reading.
#[tokio::test]
async fn execution_tail_keeps_recent_reads_verbatim_skips_older_stubs_and_never_invites_reread() {
    use mixdog_agent::compact::execution_tail::{TailOptions, build_execution_tail};
    use mixdog_agent::compact::fresh::Handoff;

    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let written = Written(std::sync::Mutex::new(Vec::new()));
    let ctx = TailContext { meter: &meter, rows: &Rows, archive: &written, redactor: &compact_support::NoRedaction, preview: false };

    // Older group: a large read (~2,100 tokens) that cannot fit whole in the 2,000-token budget, and does cut.
    let old_read = format!("OLDER_READ_FINDING\n{}", "old line of code\n".repeat(500));
    // Latest group: one huge outlier (~16k tokens) + one moderate recent read (~900 tokens, > ARCHIVE_THRESHOLD_TOKENS=512).
    let huge_read = format!("HUGE_OUTLIER_START\n{}", "huge dump line 0123456789abcdef\n".repeat(2_000));
    let recent_read = format!("RECENT_VERBATIM_READ_FINDING\n{}", "recent context line 123456\n".repeat(130));

    let messages: Vec<_> = [
        serde_json::json!({ "role": "user", "content": "Fix the bug" }),
        serde_json::json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "old1", "name": "read", "arguments": { "file_path": "src/old.rs" } }] }),
        serde_json::json!({ "role": "tool", "toolCallId": "old1", "content": old_read }),
        serde_json::json!({
            "role": "assistant",
            "content": "",
            "toolCalls": [
                { "id": "big1", "name": "read", "arguments": { "file_path": "src/huge.rs" } },
                { "id": "rec1", "name": "read", "arguments": { "file_path": "src/recent.rs" } }
            ]
        }),
        serde_json::json!({ "role": "tool", "toolCallId": "big1", "content": huge_read }),
        serde_json::json!({ "role": "tool", "toolCallId": "rec1", "content": recent_read }),
    ]
    .iter()
    .map(node_message)
    .collect();

    // Context window 40_000 -> tool-history budget ~4,000 tokens: fits recovery + archived big1 + verbatim rec1,
    // but neither huge_read whole nor old_read whole.
    let out = build_execution_tail(&ctx, &messages, &TailOptions { context_window: 40_000, preserve_conversation: false, ..Default::default() })
        .await
        .expect("tail builds");
    assert_eq!((out.retained_groups, out.omitted_groups), (2, 0));

    let tool_rows: Vec<(&str, String)> = out.messages.iter().filter_map(|m| m.tool_call_id().map(|id| (id, m.text()))).collect();
    let (_, old_text) = tool_rows.iter().find(|(id, _)| *id == "old1").expect("old1 retained");
    assert!(old_text.starts_with("OLDER_READ_FINDING") && old_text.contains(" chars omitted]"), "cut to its start and end: {old_text}");
    assert!(!old_text.contains("archived"), "never a stub: {old_text}");
    let (_, big_text) = tool_rows.iter().find(|(id, _)| *id == "big1").expect("big1 retained as stub");
    assert!(big_text.contains("archived without interpretation"), "the outlier is the one result archived: {big_text}");
    let (_, rec_text) = tool_rows.iter().find(|(id, _)| *id == "rec1").expect("rec1 retained verbatim");
    assert!(rec_text.contains("RECENT_VERBATIM_READ_FINDING"), "moderate recent read in latest group must stay verbatim: {rec_text}");
    assert!(!rec_text.contains("archived without interpretation"), "moderate recent read must not be archived: {rec_text}");

    let handoff = Handoff::from_messages(out.messages);
    for accessible in [true, false] {
        let rendered = handoff.render_body(accessible);
        assert!(rendered.contains("RECENT_VERBATIM_READ_FINDING"), "accessible={accessible}: {rendered}");
        assert_eq!(rendered.contains("Outcome must be read from the original result if needed."), accessible, "accessible={accessible}: {rendered}");
        assert_eq!(rendered.contains("run it again only if its exact content is needed"), !accessible, "accessible={accessible}: {rendered}");
    }
}

struct TestDir(std::path::PathBuf);

#[allow(clippy::disallowed_methods, reason = "test-only: creates temporary fixture files on disk")]
impl TestDir {
    fn new(tag: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!("mixdog-file-restore-{}-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed), tag));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create test dir");
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

#[allow(clippy::disallowed_methods, reason = "test-only: removes temporary fixture files on disk")]
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn file_restore_budget_takes_half_the_post_compaction_target_up_to_fifty_thousand_tokens() {
    use mixdog_agent::compact::file_restore::{MAX_RESTORED_FILES, PER_FILE_MAX_TOKENS, RESTORE_BUDGET_MAX_TOKENS, restore_budget_tokens};
    assert_eq!((MAX_RESTORED_FILES, PER_FILE_MAX_TOKENS, RESTORE_BUDGET_MAX_TOKENS), (5, 5_000, 50_000));
    assert_eq!(restore_budget_tokens(400_000), 50_000, "large targets stop at the hard cap");
    assert_eq!(restore_budget_tokens(100_000), 50_000);
    assert_eq!(restore_budget_tokens(30_000), 15_000, "a 200k window's default 15% target");
    assert_eq!(restore_budget_tokens(4_000), 2_000, "a small window keeps half its target for the work");
}

/// `messages` with `filler` moved from the results it pads into the text of the step that called them: a long result is cut
/// and its step kept, a step with a long text of its own is left out whole.
fn filler_as_step_text(mut messages: Vec<mixdog_agent::message::AgentMessage>, filler: &str) -> Vec<mixdog_agent::message::AgentMessage> {
    use mixdog_core_api::domain::provider::Content;

    let mut step = 0;
    for index in 0..messages.len() {
        if !messages[index].tool_calls().is_empty() {
            step = index;
        }
        let text = messages[index].text();
        if index != step
            && let Some(rest) = text.strip_suffix(filler)
        {
            messages[index].message.content = Content::Text(rest.trim_end().to_owned().into());
            let grown = format!("{}{filler}", messages[step].text());
            messages[step].message.content = Content::Text(grown.into());
        }
    }
    messages
}

/// Six edited files omitted from the kept tail, each about 3,300 tokens on disk.
#[allow(clippy::disallowed_methods, reason = "test-only: writes temporary fixture files on disk")]
fn six_edited_files(root: &std::path::Path) -> Vec<mixdog_agent::message::AgentMessage> {
    use serde_json::json;
    std::fs::create_dir_all(root.join("src")).expect("mkdir src");
    for n in 1..=6 {
        let body: String = (1..=120).map(|i| format!("file{n}_line_{i:03}_{}\n", "x".repeat(40))).collect();
        std::fs::write(root.join(format!("src/f{n}.rs")), body).expect("write fixture");
    }
    std::fs::write(root.join("src/tail.rs"), "tail\n").expect("write tail");
    let filler = "older_history_filler ".repeat(4_000);
    let mut rows = vec![json!({ "role": "user", "content": "Refactor the six modules" })];
    for n in 1..=6 {
        rows.push(json!({
            "role": "assistant",
            "content": "",
            "toolCalls": [
                { "id": format!("e{n}"), "name": "edit", "arguments": { "file_path": format!("src/f{n}.rs"), "old_string": "a", "new_string": "b" } },
                { "id": format!("g{n}"), "name": "grep", "arguments": { "pattern": format!("needle{n}"), "path": "docs" } }
            ]
        }));
        rows.push(json!({ "role": "tool", "toolCallId": format!("e{n}"), "content": format!("Updated src/f{n}.rs (1 replacement)") }));
        rows.push(json!({ "role": "tool", "toolCallId": format!("g{n}"), "content": filler.clone() }));
    }
    rows.push(json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "r_tail", "name": "read", "arguments": { "file_path": "src/tail.rs" } }] }));
    rows.push(json!({ "role": "tool", "toolCallId": "r_tail", "content": "tail" }));
    filler_as_step_text(rows.iter().map(node_message).collect(), &filler)
}

#[tokio::test]
async fn fresh_compaction_restores_whole_files_within_what_the_kept_work_leaves_of_the_allowance() {
    use mixdog_agent::compact::file_restore::DiskFileRestorer;
    use mixdog_agent::compact::fresh::fresh_context_compact_messages_with_file_restore;
    use mixdog_agent::message::Source;

    let temp = TestDir::new("five");
    let messages = six_edited_files(temp.path());
    let restorer = DiskFileRestorer::new(Some(temp.path().to_path_buf()), mixdog_rt::testing::tokens().interactive_io);
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let archive = PreviewArchive { session: "five-files".into() };
    let ctx = FreshContext {
        tail: TailContext { meter: &meter, rows: &Rows, archive: &archive, redactor: &compact_support::NoRedaction, preview: false },
        attachments: &NoAttachments,
    };
    let opts = FreshOptions {
        force: true,
        active_turn: true,
        handoff_text: "## Goal\nRefactor.\n## Progress\nEdited six modules.".into(),
        context_window: 200_000,
        require_reduction: false,
        ..Default::default()
    };
    let restored_files = |text: &str| (1..=6).filter(|n| text.contains(&format!("### src/f{n}.rs"))).count();

    let roomy = fresh_context_compact_messages_with_file_restore(&ctx, &messages, 200_000, &opts, Some(&restorer)).await.expect("compacts");
    let restore = roomy.messages.iter().find(|m| m.source == Some(Source::CompactFileRestore)).expect("restore row").text();
    let restore_tokens = |row: &mixdog_agent::message::AgentMessage| meter.messages(std::slice::from_ref(row));
    let roomy_row = roomy.messages.iter().find(|m| m.source == Some(Source::CompactFileRestore)).unwrap();
    assert!(restored_files(&restore) >= 2, "what 10,000 tokens hold is restored: {restore}");
    assert!(restore_tokens(roomy_row) <= 10_000, "a 200k window's allowance bounds the excerpts: {}", restore_tokens(roomy_row));
    assert!(
        (1..=6).any(|n| restore.contains(&format!("### src/f{n}.rs [lines 1-120 of 120]")) && restore.contains(&format!("file{n}_line_120_"))),
        "a ~3,300-token file is restored whole: {restore}"
    );

    let small = fresh_context_compact_messages_with_file_restore(&ctx, &messages, 10_000, &opts, Some(&restorer)).await.expect("compacts small");
    let restore_row = small.messages.iter().find(|m| m.source == Some(Source::CompactFileRestore)).expect("restore row");
    let restore = restore_row.text();
    let restore_tokens = restore_tokens(restore_row);
    assert!(restored_files(&restore) >= 1, "a small target still restores the newest: {restore}");
    assert!(restore_tokens <= 5_000 + 600, "excerpts stay within half the target (plus the index): {restore_tokens}");
}

#[tokio::test]
async fn a_fresh_summary_names_the_dump_of_the_transcript_it_replaced_except_to_an_agent_that_cannot_read_it() {
    use mixdog_agent::compact::fresh::{Handoff, TRANSCRIPT_POINTER_LEAD};
    use mixdog_agent::message::Source;
    use serde_json::json;

    let messages: Vec<_> = [
        json!({ "role": "user", "content": "Fix the parser" }),
        json!({ "role": "assistant", "content": "Looking at the parser now." }),
        json!({ "role": "user", "content": "Also keep the old API" }),
    ]
    .iter()
    .map(node_message)
    .collect();
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let archive = PreviewArchive { session: "pointer".into() };
    let opts = FreshOptions { force: true, handoff_text: "## Goal\n- Fix the parser.".into(), context_window: 200_000, ..Default::default() };
    let summary_of = |preview: bool| {
        let ctx = FreshContext {
            tail: TailContext { meter: &meter, rows: &Rows, archive: &archive, redactor: &compact_support::NoRedaction, preview },
            attachments: &NoAttachments,
        };
        let messages = messages.clone();
        let opts = opts.clone();
        async move { fresh_context_compact_messages(&ctx, &messages, 100_000, &opts).await.expect("compacts").messages }
    };

    let compacted = summary_of(false).await;
    let summary = compacted.iter().find(|m| m.source == Some(Source::CompactSummary)).expect("summary").text();
    let pointer = summary.lines().find(|l| l.starts_with(TRANSCRIPT_POINTER_LEAD)).unwrap_or_else(|| panic!("no transcript pointer: {summary}"));
    assert!(pointer.contains("<DATA>/tool-results/pointer/") && pointer.contains(".txt"), "{pointer}");
    assert!(summary.find(pointer) < summary.find("## Goal"), "the pointer rides the header, ahead of the body: {summary}");
    assert!(Handoff::from_messages(compacted.clone()).render_body(true).contains(TRANSCRIPT_POINTER_LEAD));
    assert!(!Handoff::from_messages(compacted).render_body(false).contains(TRANSCRIPT_POINTER_LEAD), "an agent without the archive is not pointed at it");

    let previewed = summary_of(true).await;
    let previewed = previewed.iter().find(|m| m.source == Some(Source::CompactSummary)).expect("preview summary").text();
    assert!(previewed.lines().any(|l| l == pointer), "a preview measures the pointer the real pass writes: {previewed}");
}

#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "test-only: writes temporary fixture files on disk")]
async fn fresh_compaction_restores_omitted_disk_files_with_ranges_skips_tail_and_deleted_and_bounds_consecutive_runs() {
    use mixdog_agent::compact::file_restore::{DiskFileRestorer, MAX_INDEX_LINES};
    use mixdog_agent::compact::fresh::{Handoff, fresh_context_compact_messages_with_file_restore};
    use mixdog_agent::message::Source;
    use serde_json::json;

    let temp = TestDir::new("main");
    let root = temp.path();
    std::fs::create_dir_all(root.join("src")).expect("mkdir src");

    let alpha_lines: String = (1..=120).map(|i| format!("alpha_line_{i:03}_payload\n")).collect();
    let beta_lines: String = (1..=40).map(|i| format!("beta_modified_line_{i:02}\n")).collect();
    let gamma_lines: String = (1..=30).map(|i| format!("gamma_grep_hot_line_{i:02}\n")).collect();
    let tail_lines: String = (1..=25).map(|i| format!("tail_already_visible_{i:02}\n")).collect();

    std::fs::write(root.join("src/alpha.rs"), &alpha_lines).expect("write alpha");
    std::fs::write(root.join("src/beta.rs"), &beta_lines).expect("write beta");
    std::fs::write(root.join("src/gamma.rs"), &gamma_lines).expect("write gamma");
    std::fs::write(root.join("src/tail.rs"), &tail_lines).expect("write tail");
    // `src/deleted.rs` is intentionally absent on disk to verify deletion pruning.

    let restorer = DiskFileRestorer::new(Some(root.to_path_buf()), mixdog_rt::testing::tokens().interactive_io);
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let rows = Rows;
    let archive = PreviewArchive { session: "file-restore".into() };
    let ctx = FreshContext {
        tail: TailContext { meter: &meter, rows: &rows, archive: &archive, redactor: &compact_support::NoRedaction, preview: false },
        attachments: &NoAttachments,
    };

    let filler = "older_history_filler_text ".repeat(260);
    let messages: Vec<_> = [
        json!({ "role": "user", "content": "Fix the bug across alpha, beta, gamma" }),
        // Older reads & edits that will be omitted from the kept tail.
        json!({
            "role": "assistant",
            "content": "",
            "toolCalls": [
                { "id": "r_alpha", "name": "read", "arguments": { "file_path": "src/alpha.rs", "offset": 50, "limit": 10 } },
                { "id": "r_del", "name": "read", "arguments": { "file_path": "src/deleted.rs" } },
                { "id": "e_beta", "name": "edit", "arguments": { "file_path": "src/beta.rs", "old_string": "a", "new_string": "b" } }
            ]
        }),
        json!({ "role": "tool", "toolCallId": "r_alpha", "content": format!("[lines 50-59]\n{filler}") }),
        json!({ "role": "tool", "toolCallId": "r_del", "content": format!("deleted content\n{filler}") }),
        json!({ "role": "tool", "toolCallId": "e_beta", "content": "Updated src/beta.rs (1 replacement)" }),
        // Two grep calls hitting `src/gamma.rs` so it qualifies via repeated search hits without direct read.
        json!({
            "role": "assistant",
            "content": "",
            "toolCalls": [
                { "id": "g1", "name": "grep", "arguments": { "pattern": "gamma_grep", "path": "src" } },
                { "id": "g2", "name": "grep", "arguments": { "pattern": "hot_line", "path": "src" } }
            ]
        }),
        json!({ "role": "tool", "toolCallId": "g1", "content": format!("# src/gamma.rs:1 [lines 1-3]\ngamma_grep_hot_line_01\n{filler}") }),
        json!({ "role": "tool", "toolCallId": "g2", "content": format!("# src/gamma.rs:2 [lines 1-3]\ngamma_grep_hot_line_02\n{filler}") }),
        // Latest group: stays verbatim in the execution tail (`src/tail.rs` must not be duplicated in restore).
        json!({
            "role": "assistant",
            "content": "",
            "toolCalls": [{ "id": "r_tail", "name": "read", "arguments": { "file_path": "src/tail.rs" } }]
        }),
        json!({ "role": "tool", "toolCallId": "r_tail", "content": tail_lines }),
    ]
    .iter()
    .map(node_message)
    .collect();
    let messages = filler_as_step_text(messages, &filler);

    let opts = FreshOptions {
        force: true,
        active_turn: true,
        handoff_text: "## Goal\nFix bug.\n## Progress\nInspected files.".into(),
        context_window: 30_000,
        require_reduction: false,
        ..Default::default()
    };

    let compacted =
        fresh_context_compact_messages_with_file_restore(&ctx, &messages, 80_000, &opts, Some(&restorer)).await.expect("compacts with file restore");

    let restore_msgs: Vec<_> = compacted.messages.iter().filter(|m| m.source == Some(Source::CompactFileRestore)).collect();
    assert_eq!(restore_msgs.len(), 1, "exactly one CompactFileRestore row expected");
    let restore_text = restore_msgs[0].text();

    assert!(restore_text.contains("<compacted-exploration-index>"), "{restore_text}");
    assert!(restore_text.contains("<restored-files>"), "{restore_text}");
    // Modified beta and ranged alpha (L50-59) are restored fresh from disk; search-only gamma stays index-only.
    assert!(restore_text.contains("### src/alpha.rs [lines 50-59 of 120]"), "must preserve read offset/limit: {restore_text}");
    assert!(restore_text.contains("alpha_line_050_payload") && !restore_text.contains("alpha_line_001_payload"), "{restore_text}");
    assert!(restore_text.contains("beta_modified_line_01"), "modified file must be restored: {restore_text}");
    assert!(restore_text.contains("`src/gamma.rs`"), "grepped file must appear in exploration index: {restore_text}");
    assert!(!restore_text.contains("### src/gamma.rs"), "search-only hit must stay index-only (no unverified disk dump): {restore_text}");
    // Tail-visible file must NOT be duplicated into `<restored-files>`.
    assert!(!restore_text.contains("### src/tail.rs"), "tail-visible read must not duplicate into restored-files: {restore_text}");
    // Deleted file must be pruned from both restored-files and index.
    assert!(!restore_text.contains("src/deleted.rs"), "deleted file must be pruned: {restore_text}");
    // ACP handoff (`archive_accessible = false`) must still include the restored index and excerpts.
    let acp_handoff = Handoff::from_messages(compacted.messages.clone()).render_body(false);
    assert!(acp_handoff.contains("<compacted-exploration-index>") && acp_handoff.contains("alpha_line_050_payload"), "{acp_handoff}");

    // 5 consecutive compactions must never multiply `CompactFileRestore` rows or grow index lines past `MAX_INDEX_LINES`.
    let mut current = compacted.messages;
    let first_tokens = meter.messages(&current);
    for round in 0..5 {
        current.push(node_message(&json!({
            "role": "assistant",
            "content": "",
            "toolCalls": [{ "id": format!("extra_{round}"), "name": "grep", "arguments": { "pattern": format!("pat_{round}"), "path": "src" } }]
        })));
        current.push(node_message(&json!({
            "role": "tool",
            "toolCallId": format!("extra_{round}"),
            "content": format!("# src/alpha.rs:1 [lines 1-2]\nmatch {round}\n{filler}")
        })));
        current.push(node_message(&json!({
            "role": "assistant",
            "content": "",
            "toolCalls": [{ "id": format!("tail_ls_{round}"), "name": "list", "arguments": { "path": "src" } }]
        })));
        current.push(node_message(&json!({
            "role": "tool",
            "toolCallId": format!("tail_ls_{round}"),
            "content": "alpha.rs\nbeta.rs"
        })));
        let next =
            fresh_context_compact_messages_with_file_restore(&ctx, &current, 80_000, &opts, Some(&restorer)).await.expect("consecutive compact succeeds");
        let count = next.messages.iter().filter(|m| m.source == Some(Source::CompactFileRestore)).count();
        assert_eq!(count, 1, "round {round}: must keep at most one CompactFileRestore message");
        let idx_msg = next.messages.iter().find(|m| m.source == Some(Source::CompactFileRestore)).unwrap().text();
        let bullet_lines = idx_msg
            .split("<compacted-exploration-index>")
            .nth(1)
            .and_then(|s| s.split("</compacted-exploration-index>").next())
            .unwrap_or("")
            .lines()
            .filter(|l| l.starts_with("- "))
            .count();
        assert!(bullet_lines <= MAX_INDEX_LINES, "round {round}: index bullets {bullet_lines} > {MAX_INDEX_LINES}");
        current = next.messages;
    }
    let final_tokens = meter.messages(&current);
    assert!(final_tokens <= first_tokens + 600, "consecutive compactions must stay bounded: first={first_tokens}, final={final_tokens}");
}

#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "test-only: writes temporary fixture files on disk")]
async fn fresh_compaction_file_restore_respects_require_reduction_guard() {
    use mixdog_agent::compact::file_restore::DiskFileRestorer;
    use mixdog_agent::compact::fresh::fresh_context_compact_messages_with_file_restore;
    use mixdog_agent::message::Source;
    use serde_json::json;

    let temp = TestDir::new("guard");
    let big_file: String = (1..=350).map(|i| format!("big_disk_file_line_{i:03}_0123456789abcdef\n")).collect();
    std::fs::write(temp.path().join("big.rs"), &big_file).expect("write big.rs");

    let restorer = DiskFileRestorer::new(Some(temp.path().to_path_buf()), mixdog_rt::testing::tokens().interactive_io);
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let rows = Rows;
    let archive = PreviewArchive { session: "file-restore-guard".into() };
    let ctx = FreshContext {
        tail: TailContext { meter: &meter, rows: &rows, archive: &archive, redactor: &compact_support::NoRedaction, preview: false },
        attachments: &NoAttachments,
    };

    // Case 1: older omitted read of `big.rs` (~2,200 tokens > `tool_budget` 1,500 at `context_window: 30_000`)
    // + small latest group. `reclaimed_cap = (before - after_skills) / 2` fits the index + a shrunk excerpt
    // but NOT the full 350-line file (~3,500 tokens). Verify unconditionally that restore IS emitted,
    // shrunk under `reclaimed_cap`, and `after_tokens < before_tokens`.
    let older_body = "older_read_body_chunk_0123456789 ".repeat(200);
    let messages: Vec<_> = [
        json!({ "role": "user", "content": "Check big.rs" }),
        json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "r_old", "name": "read", "arguments": { "file_path": "big.rs" } }] }),
        json!({ "role": "tool", "toolCallId": "r_old", "content": &older_body }),
        json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "r_last", "name": "list", "arguments": { "path": "." } }] }),
        json!({ "role": "tool", "toolCallId": "r_last", "content": "big.rs" }),
    ]
    .iter()
    .map(node_message)
    .collect();
    let messages = filler_as_step_text(messages, &older_body);

    let before_tokens = meter.messages(&messages);
    let opts = FreshOptions {
        force: true,
        active_turn: true,
        handoff_text: "Short summary.".into(),
        context_window: 30_000,
        require_reduction: true,
        ..Default::default()
    };

    let compacted =
        fresh_context_compact_messages_with_file_restore(&ctx, &messages, 25_000, &opts, Some(&restorer)).await.expect("compacts with reduction guard");
    let after_tokens = meter.messages(&compacted.messages);
    assert!(
        after_tokens < before_tokens,
        "require_reduction must strictly reduce tokens even with a large file on disk: before={before_tokens}, after={after_tokens}"
    );
    let restore =
        compacted.messages.iter().find(|m| m.source == Some(Source::CompactFileRestore)).expect("file restore row must be emitted within reclaimed_cap");
    assert!(restore.text().contains("`big.rs`"), "index must mention big.rs: {}", restore.text());
    assert!(!restore.text().contains("big_disk_file_line_350"), "full 350-line disk file must be shrunk/shed under reclaimed_cap: {}", restore.text());

    // Case 2: even with `require_reduction: false` (forced ACP rollover), when the omitted read is
    // replaced by a larger handoff narrative so `after_skills >= before_tokens` (`reclaimed_cap == 0`),
    // it must NOT inflate with disk excerpts, while still preserving the compact exploration index.
    let forced_rollover_opts = FreshOptions { handoff_text: "Very detailed summary narrative chunk_0123456789 ".repeat(220), require_reduction: false, ..opts };
    let no_gain =
        fresh_context_compact_messages_with_file_restore(&ctx, &messages, 25_000, &forced_rollover_opts, Some(&restorer)).await.expect("compacts cleanly");
    let no_gain_restore = no_gain
        .messages
        .iter()
        .find(|m| m.source == Some(Source::CompactFileRestore))
        .expect("compact exploration index must survive forced rollover within available budget")
        .text();
    assert!(no_gain_restore.contains("`big.rs`"), "index must retain big.rs: {no_gain_restore}");
    assert!(
        !no_gain_restore.contains("<restored-files>") && !no_gain_restore.contains("big_disk_file_line_"),
        "forced rollover with zero reclaimed tokens must NOT inflate with disk excerpts: {no_gain_restore}"
    );

    // Case 3: a forced rollover shortly after compaction 1 (only 1 tiny turn later, where
    // `reclaimed_cap` is smaller than the index itself) must keep the previously persisted
    // exploration index instead of dropping it.
    let mut second_round = compacted.messages.clone();
    second_round.push(node_message(&json!({ "role": "user", "content": "Next tiny step" })));
    second_round.push(node_message(&json!({
        "role": "assistant",
        "content": "",
        "toolCalls": [{ "id": "l_tiny", "name": "list", "arguments": { "path": "." } }]
    })));
    second_round.push(node_message(&json!({ "role": "tool", "toolCallId": "l_tiny", "content": "big.rs" })));
    let short_rollover_opts = FreshOptions {
        force: true,
        active_turn: true,
        handoff_text: "Short summary continued.".into(),
        context_window: 30_000,
        require_reduction: false,
        ..Default::default()
    };
    let round2 = fresh_context_compact_messages_with_file_restore(&ctx, &second_round, 25_000, &short_rollover_opts, Some(&restorer))
        .await
        .expect("second forced rollover");
    let round2_restore = round2
        .messages
        .iter()
        .find(|m| m.source == Some(Source::CompactFileRestore))
        .expect("persisted exploration index must survive forced short rollover")
        .text();
    assert!(round2_restore.contains("`big.rs`"), "persisted big.rs must remain in index: {round2_restore}");
}

#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "test-only: writes temporary fixture files on disk")]
async fn fresh_compaction_file_restore_unifies_abs_rel_paths_keeps_globs_coords_base_path_brackets_redaction_and_determinism() {
    use mixdog_agent::compact::file_restore::DiskFileRestorer;
    use mixdog_agent::compact::fresh::{Handoff, fresh_context_compact_messages_with_file_restore};
    use mixdog_agent::message::Source;
    use mixdog_agent::message_row::{message_of, row_of};
    use serde_json::json;

    let temp = TestDir::new("edges");
    let root = temp.path();
    std::fs::create_dir_all(root.join("src")).expect("mkdir src");
    std::fs::create_dir_all(root.join("nested")).expect("mkdir nested");
    std::fs::create_dir_all(root.join("app/[id]")).expect("mkdir app/[id]");

    let shared_body = "shared_file_content_line\n".repeat(15);
    let coord_body: String = (1..=40).map(|i| format!("coord_line_{i:02}\n")).collect();
    let offset_body: String = (1..=30).map(|i| format!("offset_zero_limit_line_{i:02}\n")).collect();
    let patched_body = "nested_patched_file_body\napi_key = \"sk-ant-supersecretvalue123456789\"\n".repeat(3);
    let bracket_body = "nextjs_dynamic_route_component\n".repeat(8);
    let ranged_body: String = (1..=50).map(|i| format!("ranged_file_line_{i:02}\n")).collect();
    std::fs::write(root.join("src/shared.rs"), &shared_body).expect("write shared");
    std::fs::write(root.join("src/coord.rs"), &coord_body).expect("write coord");
    std::fs::write(root.join("src/offset0.rs"), &offset_body).expect("write offset0");
    std::fs::write(root.join("nested/patched.rs"), &patched_body).expect("write patched");
    std::fs::write(root.join("app/[id]/page.tsx"), &bracket_body).expect("write bracket route");
    std::fs::write(root.join("src/ranged.rs"), &ranged_body).expect("write ranged");

    let restorer = DiskFileRestorer::new(Some(root.to_path_buf()), mixdog_rt::testing::tokens().interactive_io);
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let rows = Rows;
    let archive = PreviewArchive { session: "file-restore-edges".into() };
    let ctx = FreshContext {
        tail: TailContext { meter: &meter, rows: &rows, archive: &archive, redactor: &compact_support::NoRedaction, preview: false },
        attachments: &NoAttachments,
    };

    let abs_shared = root.join("src").join("shared.rs").display().to_string();
    let filler = "older_history_filler_word ".repeat(220);

    let messages: Vec<_> = [
        json!({ "role": "user", "content": "Inspect coordinates, globs, brackets, nested patches, secrets, and bare grep" }),
        json!({
            "role": "assistant",
            "content": "",
            "toolCalls": [
                { "id": "r_shared_old", "name": "read", "arguments": { "file_path": "src/shared.rs" } },
                { "id": "r_single_coord", "name": "read", "arguments": { "file_path": "src/coord.rs#L20" } },
                { "id": "r_off0", "name": "read", "arguments": { "file_path": "src/offset0.rs", "offset": 15, "limit": 0 } },
                { "id": "r_glob", "name": "read", "arguments": { "file_path": "src/*.rs" } },
                { "id": "r_bracket", "name": "read", "arguments": { "file_path": "app/[id]/page.tsx" } },
                { "id": "p_nested", "name": "apply_patch", "arguments": { "base_path": "nested", "patch": "*** Begin Patch\n*** Update File: patched.rs\n@@\n-a\n+b\n*** End Patch" } },
                { "id": "g_bare", "name": "grep", "arguments": { "pattern": "coord_line", "path": "src", "context": 0 } }
            ]
        }),
        json!({ "role": "tool", "toolCallId": "r_shared_old", "content": format!("shared\n{filler}") }),
        json!({ "role": "tool", "toolCallId": "r_single_coord", "content": format!("[lines 20-20]\ncoord_line_20\n{filler}") }),
        json!({ "role": "tool", "toolCallId": "r_off0", "content": format!("off0\n{filler}") }),
        json!({ "role": "tool", "toolCallId": "r_glob", "content": format!("read 1\n\nsrc/coord.rs [ok]\n[lines 1-5]\n{filler}") }),
        json!({ "role": "tool", "toolCallId": "r_bracket", "content": format!("[lines 1-8]\n{bracket_body}\n{filler}") }),
        json!({ "role": "tool", "toolCallId": "p_nested", "content": "Applied patch to nested/patched.rs" }),
        // Bare `context: 0` grep output (no `# path` headers).
        json!({ "role": "tool", "toolCallId": "g_bare", "content": format!("src/coord.rs:20:coord_line_20\nsrc/coord.rs:21:coord_line_21\n{filler}") }),
        // Latest group: verbatim read of `shared.rs` via ABSOLUTE path.
        json!({
            "role": "assistant",
            "content": "",
            "toolCalls": [{ "id": "r_abs_shared", "name": "read", "arguments": { "file_path": abs_shared } }]
        }),
        json!({ "role": "tool", "toolCallId": "r_abs_shared", "content": shared_body }),
    ]
    .iter()
    .map(node_message)
    .collect();
    let messages = filler_as_step_text(messages, &filler);

    let opts = FreshOptions {
        force: true,
        active_turn: true,
        handoff_text: "Working on edge cases.".into(),
        context_window: 100_000,
        require_reduction: false,
        ..Default::default()
    };

    let compacted = fresh_context_compact_messages_with_file_restore(&ctx, &messages, 80_000, &opts, Some(&restorer)).await.expect("compacts cleanly");
    let restore_text = compacted.messages.iter().find(|m| m.source == Some(Source::CompactFileRestore)).expect("file restore emitted").text();

    // 1. Absolute read in tail suppresses restoring relative `src/shared.rs`, and `src/shared.rs` is not duplicated.
    assert!(!restore_text.contains("### src/shared.rs"), "tail absolute read must suppress relative disk restore: {restore_text}");
    assert_eq!(restore_text.matches("`src/shared.rs`").count(), 1, "shared.rs must appear once in index: {restore_text}");
    // 2. Literal Next.js `[id]` route is kept in index AND restored (never dropped as a glob).
    assert!(restore_text.contains("`app/[id]/page.tsx`"), "literal [id] route must stay in index: {restore_text}");
    assert!(restore_text.contains("nextjs_dynamic_route_component"), "literal [id] route must restore from disk: {restore_text}");
    // 3. `apply_patch` with `base_path: "nested"` restores `nested/patched.rs` AND redacts embedded secrets!
    assert!(restore_text.contains("`nested/patched.rs`") && restore_text.contains("nested_patched_file_body"), "{restore_text}");
    assert!(!restore_text.contains("sk-ant-supersecretvalue123456789"), "secret in disk excerpt must be redacted: {restore_text}");
    assert!(restore_text.contains("[redacted]"), "redaction marker must replace secret: {restore_text}");
    // 4. `offset: 15, limit: 0` shows `L15+` in index and restores from line 15.
    assert!(restore_text.contains("`src/offset0.rs` (L15+)"), "offset with limit 0 must format as L15+: {restore_text}");
    // 5. Glob read `src/*.rs` stays in index as a query (never pruned as deleted).
    assert!(restore_text.contains("[read] 'src/*.rs'"), "glob read must remain in index: {restore_text}");
    // 6. Bare `context: 0` grep does NOT report `0 hits`.
    assert!(restore_text.contains("[grep] 'coord_line' in src -> 2 hits"), "bare context:0 grep must count hits: {restore_text}");

    // 7. Single-line coordinate `#L20` restores ONLY line 20 (`[lines 20-20 of 40]`), NOT lines 20..40,
    // and range-aware tail suppression does NOT let a tail read of lines 1-5 suppress omitted lines 30-35!
    let range_msgs: Vec<_> = [
        json!({ "role": "user", "content": "Check single line and disjoint tail range" }),
        json!({
            "role": "assistant",
            "content": "",
            "toolCalls": [
                { "id": "r_c20", "name": "read", "arguments": { "file_path": "src/coord.rs#L20" } },
                { "id": "r_rng_old", "name": "read", "arguments": { "file_path": "src/ranged.rs", "offset": 30, "limit": 6 } }
            ]
        }),
        json!({ "role": "tool", "toolCallId": "r_c20", "content": format!("coord_line_20\n{filler}") }),
        json!({ "role": "tool", "toolCallId": "r_rng_old", "content": format!("ranged_file_line_30\n{filler}") }),
        // Tail reads ONLY lines 1-5 of `src/ranged.rs`: must NOT suppress restoring omitted lines 30-35!
        json!({
            "role": "assistant",
            "content": "",
            "toolCalls": [{ "id": "r_rng_tail", "name": "read", "arguments": { "file_path": "src/ranged.rs", "offset": 1, "limit": 5 } }]
        }),
        json!({ "role": "tool", "toolCallId": "r_rng_tail", "content": "[lines 1-5]\nranged_file_line_01\nranged_file_line_02" }),
    ]
    .iter()
    .map(node_message)
    .collect();
    let range_msgs = filler_as_step_text(range_msgs, &filler);
    let range_out = fresh_context_compact_messages_with_file_restore(&ctx, &range_msgs, 80_000, &opts, Some(&restorer)).await.expect("range compact");
    let range_text = range_out.messages.iter().find(|m| m.source == Some(Source::CompactFileRestore)).unwrap().text();
    assert!(range_text.contains("### src/coord.rs [lines 20-20 of 40]"), "#L20 must restore exactly 1 line: {range_text}");
    assert!(range_text.contains("coord_line_20") && !range_text.contains("coord_line_21"), "{range_text}");
    assert!(range_text.contains("### src/ranged.rs [lines 30-35 of 50]"), "tail L1-5 must not suppress omitted L30-35: {range_text}");
    assert!(range_text.contains("ranged_file_line_30") && !range_text.contains("ranged_file_line_01"), "{range_text}");

    // 7b. A truncated read in the tail covers the rows it delivered, as numbered rows or, in a result stored before them,
    // under a `[lines a-b]` header: an older read of lines 3-4 is not restored again.
    let rows_1_to_5: Vec<String> = (1..=5).map(|i| format!("ranged_file_line_{i:02}")).collect();
    let numbered: Vec<String> = rows_1_to_5.iter().enumerate().map(|(i, row)| format!("{}\t{row}", i + 1)).collect();
    for delivered in [
        format!("{}\n[lines 1-5 of 50; offset:6 for more]", numbered.join("\n")),
        format!("[lines 1-5]\n{}\n[lines 1-5 of 50; offset:6 for more]", rows_1_to_5.join("\n")),
    ] {
        let covered_msgs: Vec<_> = [
            json!({ "role": "user", "content": "Check a delivered window" }),
            json!({
                "role": "assistant",
                "content": "",
                "toolCalls": [{ "id": "r_rng_mid", "name": "read", "arguments": { "file_path": "src/ranged.rs", "offset": 3, "limit": 2 } }]
            }),
            json!({ "role": "tool", "toolCallId": "r_rng_mid", "content": format!("ranged_file_line_03\n{filler}") }),
            json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "r_rng_head", "name": "read", "arguments": { "file_path": "src/ranged.rs" } }] }),
            json!({ "role": "tool", "toolCallId": "r_rng_head", "content": delivered }),
        ]
        .iter()
        .map(node_message)
        .collect();
        let covered_out = fresh_context_compact_messages_with_file_restore(&ctx, &covered_msgs, 80_000, &opts, Some(&restorer)).await.expect("covered compact");
        let covered_text = covered_out.messages.iter().find(|m| m.source == Some(Source::CompactFileRestore)).map(|m| m.text()).unwrap_or_default();
        assert!(!covered_text.contains("### src/ranged.rs"), "a delivered L1-5 covers L3-4: {covered_text}");
    }

    // 8. Stored-row round-trip: `message_of(stored_row) -> compact (supersedes earlier read) -> row_of -> message_of -> render_body(false)`
    // must preserve `meta.compactStub` so archive pointers never leak into archive-inaccessible ACP handoffs!
    let big_read_body = "stored_row_read_content_0123456789abcdef\n".repeat(25);
    let stored_rows = [
        json!({ "role": "user", "content": "Inspect shared twice" }),
        json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "s1", "name": "read", "arguments": { "file_path": "src/shared.rs" } }] }),
        json!({ "role": "tool", "toolCallId": "s1", "content": big_read_body }),
        json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "s2", "name": "read", "arguments": { "file_path": "src/shared.rs" } }] }),
        json!({ "role": "tool", "toolCallId": "s2", "content": big_read_body }),
    ];
    let stored_msgs: Vec<_> = stored_rows.iter().map(|r| message_of(r).expect("stored row")).collect();
    let rt_compacted =
        fresh_context_compact_messages_with_file_restore(&ctx, &stored_msgs, 80_000, &opts, Some(&restorer)).await.expect("stored round-trip compact");
    let reloaded: Vec<_> = rt_compacted.messages.iter().map(row_of).map(|r| message_of(&r).expect("reload")).collect();
    let acp_rendered = Handoff::from_messages(reloaded).render_body(false);
    assert!(
        !acp_rendered.contains("Original tool result:"),
        "stored-row row_of round-trip must preserve compact_stub and strip archive pointers for ACP: {acp_rendered}"
    );
    assert!(
        acp_rendered.contains("[File read of src/shared.rs superseded: a newer read of this file follows.]"),
        "superseded stub text without archive pointer must survive round-trip: {acp_rendered}"
    );

    // 9. Determinism: batch read of 5 files in one tool call produces identical output across repeated runs.
    for name in ["f1.rs", "f2.rs", "f3.rs", "f4.rs", "f5.rs"] {
        std::fs::write(root.join("src").join(name), format!("body of {name}\n")).expect("write batch file");
    }
    let batch_opts = FreshOptions { context_window: 30_000, ..opts };
    let batch_msgs: Vec<_> = [
        json!({ "role": "user", "content": "Batch read" }),
        json!({
            "role": "assistant",
            "content": "",
            "toolCalls": [{ "id": "b1", "name": "read", "arguments": { "file_path": ["src/f1.rs", "src/f2.rs", "src/f3.rs", "src/f4.rs", "src/f5.rs"] } }]
        }),
        json!({ "role": "tool", "toolCallId": "b1", "content": format!("read 5\n{filler}") }),
        json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "l1", "name": "list", "arguments": { "path": "src" } }] }),
        json!({ "role": "tool", "toolCallId": "l1", "content": "f1.rs\nf2.rs\nf3.rs\nf4.rs\nf5.rs" }),
    ]
    .iter()
    .map(node_message)
    .collect();
    let batch_msgs = filler_as_step_text(batch_msgs, &filler);
    let baseline = fresh_context_compact_messages_with_file_restore(&ctx, &batch_msgs, 25_000, &batch_opts, Some(&restorer))
        .await
        .expect("baseline")
        .messages
        .into_iter()
        .find(|m| m.source == Some(Source::CompactFileRestore))
        .expect("restore row")
        .text();
    for run in 0..8 {
        let again = fresh_context_compact_messages_with_file_restore(&ctx, &batch_msgs, 25_000, &batch_opts, Some(&restorer))
            .await
            .expect("repeat")
            .messages
            .into_iter()
            .find(|m| m.source == Some(Source::CompactFileRestore))
            .expect("restore row")
            .text();
        assert_eq!(again, baseline, "run {run} diverged from deterministic baseline");
    }
}

#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "test-only: writes temporary fixture files on disk")]
async fn fresh_compaction_file_restore_suppresses_truncated_tail_reread_and_parses_batch_headers() {
    use mixdog_agent::compact::file_restore::DiskFileRestorer;
    use mixdog_agent::compact::fresh::fresh_context_compact_messages_with_file_restore;
    use mixdog_agent::message::Source;
    use serde_json::json;

    let temp = TestDir::new("tail-dup-batch");
    let root = temp.path();
    std::fs::create_dir_all(root.join("app/[id]")).expect("mkdir app/[id]");
    let big_body: String = (1..=200).map(|i| format!("large_file_line_{i:03}_payload\n")).collect();
    let tail_body: String = (1..=40).map(|i| format!("tail_target_line_{i:02}\n")).collect();
    let route_body = "dynamic_bracket_route_tsx\n".repeat(4);
    std::fs::write(root.join("big.rs"), &big_body).expect("write big.rs");
    std::fs::write(root.join("tail.rs"), &tail_body).expect("write tail.rs");
    std::fs::write(root.join("app/[id]/page.tsx"), &route_body).expect("write route");
    std::fs::write(root.join("app/a.ts"), "export const a = 1;\n").expect("write a.ts");
    std::fs::write(root.join("app/b.ts"), "export const b = 2;\n").expect("write b.ts");

    let restorer = DiskFileRestorer::new(Some(root.to_path_buf()), mixdog_rt::testing::tokens().interactive_io);
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let rows = Rows;
    let archive = PreviewArchive { session: "file-restore-tail-batch".into() };
    let ctx = FreshContext {
        tail: TailContext { meter: &meter, rows: &rows, archive: &archive, redactor: &compact_support::NoRedaction, preview: false },
        attachments: &NoAttachments,
    };
    let opts = FreshOptions {
        force: true,
        active_turn: true,
        handoff_text: "Investigating large file and batch reads.".into(),
        context_window: 30_000,
        require_reduction: false,
        ..Default::default()
    };
    let filler = "older_context_filler_word ".repeat(300);

    // 1. Re-read large file in kept tail (truncated with `[lines 1-120]`): must NOT duplicate line 1..N in `<restored-files>`.
    let reread_msgs: Vec<_> = [
        json!({ "role": "user", "content": "Inspect big.rs" }),
        json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "r1", "name": "read", "arguments": { "file_path": "big.rs" } }] }),
        json!({ "role": "tool", "toolCallId": "r1", "content": format!("[lines 1-120]\nlarge_file_line_001_payload\n[output capped at 40 KB; lines 121-200 of 200 omitted]\n{filler}") }),
        json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "r2", "name": "read", "arguments": { "file_path": "big.rs" } }] }),
        json!({ "role": "tool", "toolCallId": "r2", "content": "[lines 1-120]\nlarge_file_line_001_payload\n[output capped at 40 KB; lines 121-200 of 200 omitted]" }),
    ]
    .iter()
    .map(node_message)
    .collect();
    let reread_msgs = filler_as_step_text(reread_msgs, &filler);
    let reread_out = fresh_context_compact_messages_with_file_restore(&ctx, &reread_msgs, 80_000, &opts, Some(&restorer)).await.expect("reread compact");
    let reread_text = reread_out.messages.iter().find(|m| m.source == Some(Source::CompactFileRestore)).expect("restore row").text();
    assert!(reread_text.contains("`big.rs`"), "big.rs stays in index: {reread_text}");
    assert!(!reread_text.contains("### big.rs"), "truncated tail reread must not duplicate big.rs from line 1: {reread_text}");

    // 2. Truncated tail read WITHOUT `[lines a-b]` header (`[preview truncated; ...]`): also must not duplicate line 1..N.
    let preview_msgs: Vec<_> = [
        json!({ "role": "user", "content": "Inspect big.rs preview" }),
        json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "p1", "name": "read", "arguments": { "file_path": "big.rs" } }] }),
        json!({ "role": "tool", "toolCallId": "p1", "content": format!("large_file_line_001_payload\n[preview truncated; full result saved]\n{filler}") }),
        json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "p2", "name": "read", "arguments": { "file_path": "big.rs" } }] }),
        json!({ "role": "tool", "toolCallId": "p2", "content": "large_file_line_001_payload\n[preview truncated; full result saved]" }),
    ]
    .iter()
    .map(node_message)
    .collect();
    let preview_msgs = filler_as_step_text(preview_msgs, &filler);
    let preview_out = fresh_context_compact_messages_with_file_restore(&ctx, &preview_msgs, 80_000, &opts, Some(&restorer)).await.expect("preview compact");
    let preview_text = preview_out.messages.iter().find(|m| m.source == Some(Source::CompactFileRestore)).expect("restore row").text();
    assert!(!preview_text.contains("### big.rs"), "headerless truncated tail reread must not duplicate big.rs: {preview_text}");

    // 3. Partial-failure batch with tagged (`[tail n=20]`) and truncated (`(truncated 200L/40KB)`) ok entries,
    // plus a batch containing both a brace glob (`app/{a,b}.ts`) and a literal bracket route (`app/[id]/page.tsx`).
    let batch_msgs: Vec<_> = [
        json!({ "role": "user", "content": "Read batch with partial failure and brace glob" }),
        json!({
            "role": "assistant",
            "content": "",
            "toolCalls": [
                { "id": "b_part", "name": "read", "arguments": { "file_path": ["big.rs", { "file_path": "tail.rs", "tail": 20 }, "missing.rs"] } },
                { "id": "b_glob", "name": "read", "arguments": { "file_path": ["app/{a,b}.ts", "app/[id]/page.tsx"] } }
            ]
        }),
        json!({
            "role": "tool",
            "toolCallId": "b_part",
            "content": format!(
                "read 3 (1 failed)\n\nbig.rs [ok] (truncated 200L/40KB)\n[lines 1-50]\nlarge_file_line_001_payload\n\ntail.rs [tail n=20] [ok]\n... [tail of tail.rs]\ntail_target_line_40\n\nmissing.rs [error]\nError: not found\n{filler}"
            )
        }),
        json!({
            "role": "tool",
            "toolCallId": "b_glob",
            "content": format!(
                "read 2\n\napp/{{a,b}}.ts [ok]\nread 2\n\napp/a.ts [ok]\nexport const a = 1;\n\napp/b.ts [ok]\nexport const b = 2;\n\napp/[id]/page.tsx [ok]\n{route_body}\n{filler}"
            )
        }),
        json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "l_end", "name": "list", "arguments": { "path": "." } }] }),
        json!({ "role": "tool", "toolCallId": "l_end", "content": "big.rs\ntail.rs" }),
    ]
    .iter()
    .map(node_message)
    .collect();
    let batch_msgs = filler_as_step_text(batch_msgs, &filler);
    let batch_out = fresh_context_compact_messages_with_file_restore(&ctx, &batch_msgs, 80_000, &opts, Some(&restorer)).await.expect("batch compact");
    let batch_text = batch_out.messages.iter().find(|m| m.source == Some(Source::CompactFileRestore)).expect("restore row").text();
    assert!(batch_text.contains("`big.rs`"), "truncated [ok] batch entry must survive partial failure: {batch_text}");
    assert!(batch_text.contains("`tail.rs`"), "tagged [tail n=20] [ok] batch entry must survive partial failure: {batch_text}");
    assert!(!batch_text.contains("`missing.rs`"), "failed batch entry must be excluded: {batch_text}");
    assert!(batch_text.contains("[read] 'app/{a,b}.ts'"), "expanded brace glob in batch must survive as query: {batch_text}");
    assert!(batch_text.contains("`app/[id]/page.tsx`"), "literal bracket route in batch must stay as file: {batch_text}");
    assert!(batch_text.contains("dynamic_bracket_route_tsx"), "literal bracket route in batch must restore from disk: {batch_text}");
}

#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "test-only: writes temporary fixture files on disk")]
async fn fresh_compaction_index_only_with_cwd_unifies_paths_keeps_bracket_route_and_never_reads_disk() {
    use async_trait::async_trait;
    use mixdog_agent::compact::file_restore::{DiskReadOutcome, FileRestorer, IndexOnlyFileRestorer, LineWindow};
    use mixdog_agent::compact::fresh::fresh_context_compact_messages_with_file_restore;
    use mixdog_agent::message::Source;
    use serde_json::json;

    struct NoDiskSpy(std::path::PathBuf);

    #[async_trait]
    impl FileRestorer for NoDiskSpy {
        fn cwd(&self) -> Option<&std::path::Path> {
            Some(self.0.as_path())
        }

        fn reads_disk(&self) -> bool {
            false
        }

        async fn literal_file_exists(&self, path: &str) -> bool {
            panic!("index-only mode must not check disk for {path}");
        }

        async fn read_slice(&self, path: &str, _window: Option<LineWindow>, _max_chars: usize) -> DiskReadOutcome {
            panic!("index-only mode must not read disk for {path}");
        }
    }

    let temp = TestDir::new("index-only");
    let root = temp.path();
    std::fs::create_dir_all(root.join("src")).expect("mkdir src");
    std::fs::write(root.join("src/app.rs"), "DISK_SENTINEL_MUST_NOT_BE_READ\n").expect("write app.rs");
    // Deliberately do NOT create `app/[id]/page.tsx` on disk: classification must rely on the
    // transcript's batch headers rather than a disk check.

    let index_only = IndexOnlyFileRestorer::new(root.to_path_buf());
    let spy = NoDiskSpy(root.to_path_buf());
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let rows = Rows;
    let archive = PreviewArchive { session: "file-restore-index-only".into() };
    let ctx = FreshContext {
        tail: TailContext { meter: &meter, rows: &rows, archive: &archive, redactor: &compact_support::NoRedaction, preview: false },
        attachments: &NoAttachments,
    };
    let opts = FreshOptions {
        force: true,
        active_turn: true,
        handoff_text: "Index-only compaction with session cwd.".into(),
        context_window: 80_000,
        require_reduction: false,
        ..Default::default()
    };

    let abs_app = root.join("src").join("app.rs").display().to_string();
    let abs_app_slash = abs_app.replace('\\', "/");
    let filler = "older_context_filler_word ".repeat(260);

    let messages: Vec<_> = [
        json!({ "role": "user", "content": "Inspect app.rs and dynamic routes" }),
        json!({
            "role": "assistant",
            "content": "",
            "toolCalls": [
                { "id": "r_rel", "name": "read", "arguments": { "file_path": "src/app.rs" } },
                { "id": "e_abs", "name": "edit", "arguments": { "file_path": abs_app, "old_string": "a", "new_string": "b" } },
                { "id": "r_batch", "name": "read", "arguments": { "file_path": ["app/[id]/page.tsx", "app/{a,b}.ts"] } },
                { "id": "r_single_bracket", "name": "read", "arguments": { "file_path": "app/[slug]/layout.tsx" } }
            ]
        }),
        json!({ "role": "tool", "toolCallId": "r_rel", "content": format!("app body\n{filler}") }),
        json!({ "role": "tool", "toolCallId": "e_abs", "content": "Updated src/app.rs (1 replacement)" }),
        json!({
            "role": "tool",
            "toolCallId": "r_batch",
            "content": format!(
                "read 3\n\napp/[id]/page.tsx [ok]\n[lines 1-4]\nexport default function Page() {{}}\n\napp/a.ts [ok]\nexport const a = 1;\n\napp/b.ts [ok]\nexport const b = 2;\n{filler}"
            )
        }),
        json!({ "role": "tool", "toolCallId": "r_single_bracket", "content": format!("[lines 1-2]\nexport default function Layout() {{}}\n{filler}") }),
        // Keep a bracket-path batch read in the volatile tail as well to cover `tail_visible_read_windows`.
        json!({
            "role": "assistant",
            "content": "",
            "toolCalls": [{ "id": "r_tail_batch", "name": "read", "arguments": { "file_path": ["app/[id]/page.tsx"] } }]
        }),
        json!({ "role": "tool", "toolCallId": "r_tail_batch", "content": "read 1\n\napp/[id]/page.tsx [ok]\nexport default function Page() {}" }),
    ]
    .iter()
    .map(node_message)
    .collect();
    let messages = filler_as_step_text(messages, &filler);

    for restorer in [&index_only as &dyn FileRestorer, &spy as &dyn FileRestorer] {
        let round1 = fresh_context_compact_messages_with_file_restore(&ctx, &messages, 60_000, &opts, Some(restorer)).await.expect("round1 index-only compact");
        let restore_msg = round1.messages.iter().find(|m| m.source == Some(Source::CompactFileRestore)).expect("file index emitted");
        let restore_text = restore_msg.text();

        assert_eq!(restore_text.matches("`src/app.rs`").count(), 1, "relative and absolute spellings must unify into one entry: {restore_text}");
        assert!(restore_text.contains("Modified files:\n- `src/app.rs`"), "unified entry must stay under Modified files: {restore_text}");
        assert!(!restore_text.contains(&abs_app) && !restore_text.contains(&abs_app_slash), "absolute path must not duplicate relative entry: {restore_text}");
        assert!(restore_text.contains("`app/[id]/page.tsx`"), "bracket path in batch read must stay a file entry: {restore_text}");
        assert!(!restore_text.contains("[read] 'app/[id]/page.tsx'"), "bracket path in batch read must not become a glob query: {restore_text}");
        assert!(restore_text.contains("`app/[slug]/layout.tsx`"), "single bracket path read must stay a file entry: {restore_text}");
        assert!(restore_text.contains("[read] 'app/{a,b}.ts'"), "expanded brace glob in batch read must stay a query: {restore_text}");
        assert!(!restore_text.contains("<restored-files>"), "index-only mode must not emit disk excerpts: {restore_text}");
        assert!(!restore_text.contains("DISK_SENTINEL_MUST_NOT_BE_READ"), "index-only mode must not read disk: {restore_text}");

        // Second compaction seeded from the first: touching the absolute path again must not duplicate `src/app.rs`.
        let mut round2_msgs = vec![restore_msg.clone()];
        round2_msgs.extend(
            [
                json!({ "role": "user", "content": "Edit app.rs again" }),
                json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "e_abs2", "name": "edit", "arguments": { "file_path": abs_app, "old_string": "b", "new_string": "c" } }] }),
                json!({ "role": "tool", "toolCallId": "e_abs2", "content": format!("Updated src/app.rs\n{filler}") }),
                json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "l_tail", "name": "list", "arguments": { "path": "src" } }] }),
                json!({ "role": "tool", "toolCallId": "l_tail", "content": "app.rs" }),
            ]
            .iter()
            .map(node_message),
        );
        let round2 =
            fresh_context_compact_messages_with_file_restore(&ctx, &round2_msgs, 60_000, &opts, Some(restorer)).await.expect("round2 index-only compact");
        let round2_text = round2.messages.iter().find(|m| m.source == Some(Source::CompactFileRestore)).expect("round2 file index emitted").text();
        assert_eq!(round2_text.matches("`src/app.rs`").count(), 1, "seeded compaction must keep unified entry without duplicates: {round2_text}");
        assert!(!round2_text.contains(&abs_app) && !round2_text.contains(&abs_app_slash), "seeded compaction must not emit absolute path: {round2_text}");
        assert!(!round2_text.contains("<restored-files>") && !round2_text.contains("DISK_SENTINEL_MUST_NOT_BE_READ"), "{round2_text}");
    }
}

/// A handoff is one more way to a model: it reads the runtime's notes as every other request does.
#[test]
fn a_handoff_carries_the_short_notes() {
    use mixdog_agent::message::{AgentMessage, Source, ToolKind};
    let note = "<task-notification>\n<task-id>task_agent_1</task-id>\n<status>completed</status>\n<summary>Agent \"rev\"</summary>\n<result>\nDone.\n</result>\n</task-notification>";
    let mut start =
        AgentMessage::tool_text("c1", "agent task: t9\nstatus: running\ntype: spawn\ntarget: rev sess_1\nnotification: on completion", ToolKind::Normal);
    start.tool_meta = Some(serde_json::json!({ "code": "agent-view" }));
    let handed =
        mixdog_agent::compact::fresh::Handoff::from_messages(vec![start, AgentMessage::sourced(Source::TaskNotification, note), AgentMessage::user(note)]);
    assert_eq!(
        handed.render_body(true),
        format!("## Tool result\nagent rev: started\n\n## User\n<agent tag=\"rev\" status=\"completed\">\nDone.\n</agent>\n\n## User\n{note}")
    );
}
