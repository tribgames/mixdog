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
    let out = build_execution_tail(&ctx, &messages, &TailOptions { context_window: 40_000, preserve_conversation: false }).await.expect("tail");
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
    let options = TailOptions { context_window: 40_000, preserve_conversation: false };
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

/// Regression (#371): the open round's only signed step is omitted from the tail (its arguments do
/// not fit the budget); the unsigned newest step survives, and the round is still ended.
#[tokio::test]
async fn an_omitted_signed_step_ends_the_open_round() {
    let mut rows = signed_round();
    let wide = "x".repeat(40_000);
    rows[1]["toolCalls"][0]["arguments"]["path"] = serde_json::json!(wide);
    rows[1]["providerReplay"]["items"][1]["input"]["path"] = serde_json::json!(wide);
    let compacted = compact_active_turn(&rows, 40_000).await;
    assert!(compacted.iter().all(|m| m.tool_calls().iter().all(|c| c.id != "a")), "the signed step is omitted");
    let body = wire_of(&compacted);
    assert!(!body.to_string().contains("signature"), "{body}");
    let sent = body["messages"].as_array().unwrap();
    assert_eq!(sent[sent.len() - 2]["content"][0]["text"], ".", "the round is ended: {body}");
    assert_pairs(&body);
}

/// Regression (#343): in a 4,096-token window the recovery reminder and a reference to the latest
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
    let out = build_execution_tail(&ctx, &messages, &TailOptions { context_window: 4_096, preserve_conversation: false })
        .await
        .expect("a wide latest group must compact in any window");
    assert!(out.tool_tokens <= tool_history_budget(4_096), "{} tokens", out.tool_tokens);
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
    let out = build_execution_tail(&ctx, &messages, &TailOptions { context_window: 200_000, preserve_conversation: false }).await.expect("tail");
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
        serde_json::json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "a", "name": "read", "arguments": { "path": wide } }] }),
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
        serde_json::json!({ "role": "assistant", "content": "reading large file", "toolCalls": [{ "id": "c1", "name": "read", "arguments": { "path": wide } }] }),
        serde_json::json!({ "role": "tool", "toolCallId": "c1", "content": "large result" }),
        serde_json::json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "c2", "name": "read", "arguments": { "path": "b.txt" } }] }),
        serde_json::json!({ "role": "tool", "toolCallId": "c2", "content": "ok" }),
    ]
    .iter()
    .map(node_message)
    .collect();
    let options = TailOptions { context_window: 40_000, preserve_conversation: false };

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

    let with_ref_prefix = format!(
        "## User\n<system-reminder>\n# Reference files\n- README.md\n</system-reminder>\n\n## User\n{SUMMARY_PREFIX}\nmessages=2 sha256=abcdef0123456789 roles=user:1, assistant:1\n\nBody."
    );
    let from_ref = handoff_lead(&with_ref_prefix);
    assert_eq!(from_ref, with_ref_prefix);
    assert_eq!(from_ref.matches(SUMMARY_PREFIX).count(), 1);

    let bare = handoff_lead("## User\nearlier talk");
    assert_eq!(bare, format!("{SUMMARY_PREFIX}\n\n## User\nearlier talk"));
    assert_eq!(handoff_lead("   "), SUMMARY_PREFIX);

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
    assert!(without_archive.contains("A plan is not evidence that a tool succeeded; use the recorded outcomes."), "{without_archive}");
    assert!(without_archive.contains("Continue from that state without repeating progress messages or completed tool calls."), "{without_archive}");
    assert!(without_archive.contains("Use tools only for incomplete or failed work."), "{without_archive}");
    assert!(!without_archive.contains("execution archive"), "archive clause must be omitted when archive is unreachable: {without_archive}");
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
/// its other recent reads stay verbatim; archived stubs never invite re-reading.
#[tokio::test]
async fn execution_tail_keeps_recent_reads_verbatim_skips_older_stubs_and_never_invites_reread() {
    use mixdog_agent::compact::execution_tail::{TailOptions, build_execution_tail};
    use mixdog_agent::compact::fresh::Handoff;

    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let written = Written(std::sync::Mutex::new(Vec::new()));
    let ctx = TailContext { meter: &meter, rows: &Rows, archive: &written, redactor: &compact_support::NoRedaction, preview: false };

    // Older group: a large read (~2,100 tokens) that cannot fit verbatim in the 2,000-token budget.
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
    // but neither huge_read verbatim nor old_read verbatim.
    let out = build_execution_tail(&ctx, &messages, &TailOptions { context_window: 40_000, preserve_conversation: false }).await.expect("tail builds");
    assert_eq!(out.retained_groups, 1, "older non-fitting group must be omitted, not stubbed");
    assert_eq!(out.omitted_groups, 1);

    let tool_rows: Vec<(&str, String)> = out.messages.iter().filter_map(|m| m.tool_call_id().map(|id| (id, m.text()))).collect();
    assert!(!tool_rows.iter().any(|(id, _)| *id == "old1"), "older group must not enter tail as a stub: {tool_rows:?}");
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
