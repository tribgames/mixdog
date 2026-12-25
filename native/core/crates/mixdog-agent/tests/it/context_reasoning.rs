//! What the context breakdown says of the reasoning a request carries, and of the parts beside it.

use crate::compact_status_rules::NoImages;
use crate::compact_status_rules::TextOnly;
use crate::compact_support::NoVars;
use crate::compact_support::Rows;
use mixdog_agent::compact::estimate::MessageMeter;
use mixdog_agent::compact::pressure::CountSource;
use mixdog_agent::compact::pressure::Header;
use mixdog_agent::compact::pressure::Inspections;
use mixdog_agent::compact::pressure::Route;
use mixdog_agent::compact::pressure::StatusInput;
use mixdog_agent::compact::pressure::TranscriptSigner;
use mixdog_agent::compact::pressure::context_status;
use mixdog_agent::compact::pressure::fixed_parts;
use mixdog_agent::compact::pressure::with_composition;
use mixdog_agent::compact::tool_schema::RequestTools;
use mixdog_agent::compact::tool_schema::ToolAnnotations;
use mixdog_agent::message::AgentMessage;
use mixdog_agent::message_row::message_of;
use mixdog_core_api::domain::provider::ToolDefinition;
use mixdog_protocol::ProviderId;
use serde_json::Value;
use serde_json::json;

const PROVIDER: &str = "anthropic-oauth";
const MODEL: &str = "claude-opus-5-6";

fn annotations(_: &str) -> ToolAnnotations {
    ToolAnnotations::default()
}

fn tool(name: &str) -> ToolDefinition {
    ToolDefinition {
        name: name.into(),
        description: "Searches the tracker for the tickets a query names".into(),
        input_schema: json!({ "type": "object", "properties": { "query": { "type": "string" } } }),
        defer_loading: false,
        freeform: None,
    }
}

/// A stored tool turn whose thinking block holds no text, only `signature` characters, with what the provider reported of it.
fn turn(id: &str, signature: usize, reported: Option<u64>) -> Value {
    let mut row = json!({
        "role": "assistant",
        "content": "looking into the parser",
        "toolCalls": [{ "id": id, "name": "read", "arguments": { "path": "src/parser.rs" } }],
        "providerReplay": { "version": 1, "provider": "anthropic", "items": [
            { "type": "thinking", "thinking": "", "signature": "A".repeat(signature) },
            { "type": "text", "text": "looking into the parser" },
            { "type": "tool_use", "id": id, "name": "read", "input": { "path": "src/parser.rs" } },
        ] },
        "providerMetadata": { "servedBy": { "provider": PROVIDER, "model": MODEL } },
    });
    if let Some(tokens) = reported {
        row["providerMetadata"]["reasoningTokens"] = json!(tokens);
    }
    row
}

fn result(id: &str) -> Value {
    json!({ "role": "tool", "toolCallId": id, "toolKind": "normal", "content": "fn parse() {} ".repeat(200) })
}

/// The status, with its inspection, of a session whose provider read `reading` tokens for all of `rows`. `counted`: the
/// provider's count of a category's fixed parts.
fn shown(rows: &[Value], tools: &[ToolDefinition], reading: u64, counted: &[(&str, f64)]) -> Value {
    let messages: Vec<AgentMessage> = rows.iter().map(|row| message_of(row).expect("a message")).collect();
    let owner = ProviderId::from(PROVIDER);
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let signer = TranscriptSigner { meter: &meter, images: &NoImages, rows: &Rows };
    let session: Header = json!({
        "id": "s1", "provider": PROVIDER, "model": MODEL, "contextWindow": 500_000,
        "contextPressureBaselineTokens": reading, "contextPressureBaselineMessageCount": messages.len(),
        "contextPressureBaselinePrefixSignature": signer.exact(&messages),
        "contextPressureBaselineProvider": PROVIDER, "contextPressureBaselineModel": MODEL,
    })
    .as_object()
    .expect("an object")
    .clone();
    let input = StatusInput {
        session: &session,
        route: Route { provider: PROVIDER, model: MODEL, context_window: Value::Null, model_window: None },
        cwd: Value::Null,
        mode: Value::Null,
        messages: &messages,
        active: true,
        request_tools: RequestTools { native: &[], defined: tools },
        session_tools: RequestTools { native: &[], defined: tools },
        tool_breakdown: &Value::Null,
        agent_mode: false,
        meter: &meter,
        signer: &signer,
        env: &NoVars,
    };
    let mut parts = fixed_parts(&input, &annotations, None);
    for (category, tokens) in counted {
        for part in parts.iter_mut().filter(|part| part.category == *category) {
            part.counted = Some((*tokens, CountSource::Provider));
        }
    }
    let status = with_composition(context_status(&input), &parts);
    Inspections::new().attach(status, &input, &annotations, Some(&json!({ "inspect": true })), None, &parts)
}

fn row_of(status: &Value, list: &str, key: &str) -> (f64, Option<String>) {
    let rows = status.pointer(list).and_then(Value::as_array).expect("a list");
    let row = rows.iter().find(|row| row["key"] == key).unwrap_or_else(|| panic!("{key}"));
    (row["tokens"].as_f64().expect("a figure"), row["tokenSource"].as_str().map(str::to_owned))
}

fn category(status: &Value, key: &str) -> (f64, Option<String>) {
    row_of(status, "/inspection/categories", key)
}

fn total(status: &Value) -> f64 {
    status["inspection"]["categories"].as_array().expect("categories").iter().filter_map(|row| row["tokens"].as_f64()).sum()
}

fn measured(tokens: f64) -> (f64, Option<String>) {
    (tokens, Some("provider".to_owned()))
}

#[test]
fn reasoning_is_what_the_provider_reported_for_the_turns_in_the_context_and_no_part_of_the_assistants_messages() {
    let with = |first: Value, second: Value| [json!({ "role": "user", "content": "fix the parser" }), first, result("c1"), second, result("c2")];
    let status = shown(&with(turn("c1", 7_780, Some(1_689)), turn("c2", 960, Some(20))), &[], 4_000, &[]);
    assert_eq!(category(&status, "reasoning"), measured(1_709.0));
    assert_eq!(total(&status), 4_000.0);
    let entries = status["inspection"]["entries"].as_array().unwrap();
    let of = |id: &str| entries.iter().find(|entry| entry["id"] == id).unwrap_or_else(|| panic!("{id}"))["tokens"].as_f64();
    assert_eq!((of("reasoning:1"), of("reasoning:3")), (Some(1_689.0), Some(20.0)));
    assert_eq!(row_of(&status, "/composition", "reasoning"), measured(1_709.0), "the breakdown without an inspection says the same");
    // The two turns say the same beside their reasoning, so their own figures are the same.
    assert!((of("message:1").unwrap() - of("message:3").unwrap()).abs() <= 1.0, "{entries:?}");

    // A compaction leaves the turn without its thinking: what was reported of it is no longer in the context.
    let mut stripped = turn("c1", 7_780, Some(1_689));
    stripped["providerReplay"]["items"].as_array_mut().unwrap().remove(0);
    let status = shown(&with(stripped, turn("c2", 960, Some(20))), &[], 4_000, &[]);
    assert_eq!(category(&status, "reasoning"), measured(20.0));
    assert_eq!(total(&status), 4_000.0);
}

#[test]
fn reasoning_nobody_measured_is_estimated_from_what_the_request_carries_of_it() {
    let rows = |first: Value| [json!({ "role": "user", "content": "fix the parser" }), first, result("c1")];
    let status = shown(&rows(turn("c1", 7_780, None)), &[], 4_000, &[]);
    let (tokens, source) = category(&status, "reasoning");
    assert!(tokens > 1_000.0, "a signature of 7,780 characters is no small thing: {tokens}");
    assert_eq!(source, None, "an estimate names no source");
    assert_eq!(total(&status), 4_000.0);

    // Reasoning another provider signed is left out of the request.
    let mut foreign = turn("c1", 7_780, Some(1_689));
    foreign["providerMetadata"]["servedBy"] = json!({ "provider": "some-gateway", "model": MODEL });
    assert_eq!(category(&shown(&rows(foreign), &[], 4_000, &[]), "reasoning"), (0.0, None));
}

#[test]
fn a_part_that_holds_something_is_not_pressed_into_what_the_counts_leave_over() {
    let rows = [
        json!({ "role": "system", "content": "# Session\nCwd: /w" }),
        json!({ "role": "user", "content": "fix the parser" }),
        turn("c1", 7_780, None),
        result("c1"),
    ];
    let tools = [tool("read"), tool("mcp__jira__search")];
    let estimated = shown(&rows, &tools, 4_000, &[]);
    // The counts take the whole reading but for 4 tokens, which are not what the other parts hold.
    let pressed = shown(&rows, &tools, 4_000, &[("system", 3_996.0)]);
    for key in ["reasoning", "mcp", "tools", "assistant", "toolResults"] {
        let (before, now) = (category(&estimated, key).0, category(&pressed, key).0);
        assert!(now > before / 4.0, "{key}: {before} estimated, {now} beside the count");
    }
    assert_eq!(total(&pressed), 4_000.0);
}
