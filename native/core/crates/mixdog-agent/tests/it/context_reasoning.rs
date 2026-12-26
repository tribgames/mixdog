//! What the context breakdown says of the reasoning, the pictures and the loaded tools a request carries.

use crate::compact_status_rules::NoImages;
use crate::compact_status_rules::TextOnly;
use crate::compact_support::NoVars;
use crate::compact_support::Rows;
use mixdog_agent::compact::estimate::MediaMeter;
use mixdog_agent::compact::estimate::MessageMeter;
use mixdog_agent::compact::estimate::PartMeter;
use mixdog_agent::compact::pressure::CountSource;
use mixdog_agent::compact::pressure::Header;
use mixdog_agent::compact::pressure::ImageDescriptor;
use mixdog_agent::compact::pressure::ImageIdentities;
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
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::ToolDefinition;
use mixdog_protocol::ProviderId;
use serde_json::Value;
use serde_json::json;

const PROVIDER: &str = "anthropic-oauth";
const MODEL: &str = "claude-opus-5-6";

fn annotations(_: &str) -> ToolAnnotations {
    ToolAnnotations::default()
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
    shown_with((PROVIDER, MODEL), rows, tools, reading, counted, (&TextOnly, &NoImages))
}

fn shown_with(
    (provider, model): (&str, &str),
    rows: &[Value],
    tools: &[ToolDefinition],
    reading: u64,
    counted: &[(&str, f64)],
    (media, images): (&dyn MediaMeter, &dyn ImageIdentities),
) -> Value {
    let messages: Vec<AgentMessage> = rows.iter().map(|row| message_of(row).expect("a message")).collect();
    let owner = ProviderId::from(provider);
    let meter = MessageMeter { media, replay_owner: &owner };
    let signer = TranscriptSigner { meter: &meter, images, rows: &Rows };
    let session: Header = json!({
        "id": "s1", "provider": provider, "model": model, "contextWindow": 500_000,
        "contextPressureBaselineTokens": reading, "contextPressureBaselineMessageCount": messages.len(),
        "contextPressureBaselinePrefixSignature": signer.exact(&messages),
        "contextPressureBaselineProvider": provider, "contextPressureBaselineModel": model,
    })
    .as_object()
    .expect("an object")
    .clone();
    let input = StatusInput {
        session: &session,
        route: Route { provider, model, context_window: Value::Null, model_window: None },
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
    assert_eq!(tokens, 1_964.0, "0.285 tokens a character of the signature, less 385 a block, and 132 a turn");
    assert_eq!(source, None, "an estimate names no source");
    assert_eq!(total(&status), 4_000.0);

    // The 385 are of every block, the 132 of the turn.
    let mut twice = turn("c1", 7_780, None);
    let items = twice["providerReplay"]["items"].as_array_mut().unwrap();
    items.insert(1, items[0].clone());
    assert_eq!(category(&shown(&rows(twice), &[], 8_000, &[]), "reasoning"), (3_797.0, None));

    // Reasoning another provider signed is left out of the request.
    let mut foreign = turn("c1", 7_780, Some(1_689));
    foreign["providerMetadata"]["servedBy"] = json!({ "provider": "some-gateway", "model": MODEL });
    assert_eq!(category(&shown(&rows(foreign), &[], 4_000, &[]), "reasoning"), (0.0, None));
}

/// One reading after another of a growing turn whose counted parts are 95 to 101 % of the total.
#[test]
fn no_kind_that_holds_something_leaves_the_list_while_the_counts_fill_the_readings_of_a_turn() {
    const KINDS: [&str; 11] = ["system", "user", "assistant", "reasoning", "toolResults", "attachments", "tools", "mcp", "agents", "memory", "skills"];
    let tool = ToolDefinition {
        name: "mcp__jira__search".into(),
        description: "Searches the tracker for the tickets a query names".into(),
        input_schema: json!({ "type": "object", "properties": { "query": { "type": "string" } } }),
        defer_loading: false,
        freeform: None,
    };
    let mut rows = vec![
        json!({ "role": "system", "content": "# Session\nCwd: /w\n\n# available-skills\n- tidy: Clean up code." }),
        json!({ "role": "user", "content": "fix the parser" }),
    ];
    let mut listed: Vec<&str> = Vec::new();
    for (step, filled) in [0.95, 0.99, 1.0, 0.97, 1.01, 0.999, 1.005, 0.96, 1.01].into_iter().enumerate() {
        let id = format!("c{step}");
        rows.extend([turn(&id, 2_000, None), result(&id)]);
        let (system, skills) = (200_000.0, 4_200.0 + 3_000.0 * step as f64);
        let reading = ((system + skills) / filled) as u64;
        let status = shown(&rows, std::slice::from_ref(&tool), reading, &[("system", system), ("skills", skills)]);
        let now: Vec<&str> = KINDS.into_iter().filter(|key| category(&status, key).0 > 0.0).collect();
        assert!(listed.iter().all(|key| now.contains(key)), "{listed:?} then {now:?} at {filled}");
        assert!(["user", "assistant", "reasoning", "toolResults", "mcp"].iter().all(|key| now.contains(key)), "{now:?} at {filled}");
        listed = now;
        assert_eq!(total(&status), reading as f64, "nothing is left unattributed at {filled}");
        // Every other kind stands at its own size beside the one count that carries the excess, and above it where there is room.
        let (carried, source) = category(&status, "system");
        assert!(carried <= system, "{carried} at {filled}");
        for row in status["inspection"]["categories"].as_array().expect("categories").iter().filter(|row| row["key"] != "system") {
            let (tokens, own) = (row["tokens"].as_f64(), row["estimatedTokens"].as_f64());
            assert!(tokens == own || (carried == system && tokens > own), "{row} at {filled}");
        }
        assert_eq!(category(&status, "skills"), measured(skills), "at {filled}");
        let told = (carried / 1_000.0).round() != system / 1_000.0;
        assert_eq!(source.as_deref(), (!told).then_some("provider"), "{carried} at {filled}");
    }
}

/// A conversation that is mostly estimated carries what it was estimated too high itself: the counts beside it stay.
#[test]
fn estimates_larger_than_the_counts_carry_the_excess_themselves() {
    let rows = [
        json!({ "role": "system", "content": "# Session\nCwd: /w" }),
        json!({ "role": "user", "content": "fix the parser" }),
        turn("c1", 7_780, None),
        result("c1"),
    ];
    let status = shown(&rows, &[], 2_000, &[("system", 500.0)]);
    assert_eq!(category(&status, "system"), measured(500.0));
    assert!((900.0..1_964.0).contains(&category(&status, "reasoning").0), "{:?}", category(&status, "reasoning"));
    assert_eq!(total(&status), 2_000.0);
}

/// The provider counts the body of a loaded skill with the list of skills, and both views state the count.
#[test]
fn a_loaded_skills_body_is_counted_with_the_skills() {
    let body = format!("<skill>\n<name>deck</name>\n<base-dir>/skills/deck</base-dir>\n{}\n</skill>", "- One idea a slide.\n".repeat(400));
    let rows = [json!({ "role": "user", "content": body, "meta": { "source": "skill" } }), turn("c1", 960, Some(20)), result("c1")];
    let estimated = shown(&rows, &[], 4_000, &[]);
    assert_eq!(category(&estimated, "skills").1, None);
    let conversation = |status: &Value| row_of(status, "/composition", "messages").0;
    assert!(conversation(&estimated) < row_of(&estimated, "/composition", "skills").0, "the body is no part of the conversation as well");
    let status = shown(&rows, &[], 4_000, &[("skills", 900.0)]);
    assert_eq!(category(&status, "skills"), measured(900.0));
    assert_eq!(row_of(&status, "/composition", "skills"), measured(900.0));
    assert_eq!(total(&status), 4_000.0);
}

/// Every stored picture is 1,400 by 500 pixels: 934 tokens.
struct Pictures;

impl MediaMeter for Pictures {
    fn part(&self, _: &ContentPart) -> PartMeter {
        PartMeter { text: String::new(), tokens: 934 }
    }
}

impl ImageIdentities for Pictures {
    fn images(&self, message: &AgentMessage) -> Vec<ImageDescriptor> {
        let Content::Parts(parts) = &message.message.content else { return Vec::new() };
        let stored = |part: &&ContentPart| matches!(part, ContentPart::File { .. });
        let picture = |_| ImageDescriptor { identity: "shot".into(), width: None, height: None, detail: "auto".into(), stored_size: Some((1_400.0, 500.0)) };
        parts.iter().filter(stored).map(picture).collect()
    }
}

#[test]
fn a_stored_picture_is_counted_once_and_by_its_own_size() {
    let picture = |text: &str| json!([{ "type": "text", "text": text }, { "type": "image", "attachmentRef": "ab", "mimeType": "image/png" }]);
    let captures = json!({ "role": "tool", "toolCallId": "c1", "toolKind": "normal", "content": picture("the capture") });
    let rows = [json!({ "role": "user", "content": picture("what is wrong here?") }), turn("c1", 960, Some(20)), captures];
    let status = shown_with((PROVIDER, MODEL), &rows, &[], 4_000, &[], (&Pictures, &Pictures));
    assert_eq!(category(&status, "attachments").0, 2.0 * 934.0);
    for row in status["inspection"]["categories"].as_array().expect("categories") {
        assert!(row["tokens"].as_f64().is_some_and(|tokens| tokens >= 0.0), "{row}");
    }
    assert!(category(&status, "user").0 > 0.0 && category(&status, "toolResults").0 > 0.0);
    assert_eq!(total(&status), 4_000.0);
    let entries = status["inspection"]["entries"].as_array().expect("entries");
    assert!(entries.iter().any(|entry| entry["kind"] == "attachment" && entry["label"] == "1400×500"), "{entries:?}");
}

/// A checkpoint of a build that knew no stored size is matched against the signature of its transcript.
#[test]
fn the_size_of_a_stored_picture_is_no_part_of_a_transcripts_signature() {
    struct Sizeless;
    impl ImageIdentities for Sizeless {
        fn images(&self, message: &AgentMessage) -> Vec<ImageDescriptor> {
            Pictures.images(message).into_iter().map(|image| ImageDescriptor { stored_size: None, ..image }).collect()
        }
    }
    let picture = json!([{ "type": "text", "text": "what is wrong here?" }, { "type": "image", "attachmentRef": "ab", "mimeType": "image/png" }]);
    let messages = [message_of(&json!({ "role": "user", "content": picture })).expect("a message")];
    // A chain of signatures is kept per owner: under another one the images are described anew.
    let exact = |owner: &str, images: &dyn ImageIdentities| {
        let owner = ProviderId::from(owner);
        let meter = MessageMeter { media: &Pictures, replay_owner: &owner };
        TranscriptSigner { meter: &meter, images, rows: &Rows }.exact(&messages)
    };
    assert_eq!(exact("sized", &Pictures), exact("sizeless", &Sizeless));
}

#[test]
fn a_deferred_tool_a_search_loaded_is_counted_in_its_own_row() {
    let tool = |name: &str, defer_loading: bool| ToolDefinition {
        name: name.into(),
        description: "Reads and writes the scene the editor holds. ".repeat(40),
        input_schema: json!({ "type": "object", "properties": {} }),
        defer_loading,
        freeform: None,
    };
    let tools = [tool("read", false), tool("mcp__unity__scene", true), tool("mcp__unity__other", true)];
    let search = |provider: &str| {
        let mut row = result("c1");
        row["nativeToolSearch"] = json!({ "provider": provider, "toolReferences": ["mcp__unity__scene"], "summary": "loaded" });
        [json!({ "role": "user", "content": "open the scene" }), turn("c1", 960, Some(20)), row]
    };
    let status = shown(&search(PROVIDER), &tools, 6_000, &[]);
    let (loaded, always) = (category(&status, "mcp").0, category(&status, "tools").0);
    assert!(loaded > 100.0 && loaded <= always * 1.05, "one definition of the two that are sent: {loaded} beside {always}");
    let estimated = |key: &str| row_of(&status, "/composition", key).0;
    assert!(estimated("mcp") > 100.0 && estimated("mcp") <= estimated("tools") * 1.05, "the other is in neither reading");
    let entry = |name: &str| status["inspection"]["entries"].as_array().unwrap().iter().find(|entry| entry["label"] == name).cloned().unwrap();
    assert_ne!(entry("mcp__unity__scene")["state"], "deferred");
    assert_eq!((entry("mcp__unity__other")["state"].clone(), entry("mcp__unity__other")["tokens"].clone()), (json!("deferred"), json!(0)));

    // A search of another provider is not sent as a reference: it loaded nothing here.
    assert_eq!(category(&shown(&search("openai-oauth"), &tools, 6_000, &[]), "mcp"), (0.0, None));
}

/// The OpenAI family is sent a loaded definition in the search's answer, no part of the request's own tools.
#[test]
fn a_tool_a_search_of_an_openai_session_loaded_is_counted_with_the_tools() {
    let parameters = json!({ "type": "object", "properties": { "url": { "type": "string", "description": "The page to open. ".repeat(60) } } });
    let mut search = result("c1");
    search["nativeToolSearch"] = json!({ "provider": "openai-oauth", "toolReferences": ["browser"], "summary": "loaded", "openaiTools": [
        { "type": "function", "name": "browser", "description": "Drives a page.", "defer_loading": true, "parameters": parameters },
    ] });
    let sealed = json!({
        "role": "assistant", "content": "", "toolCalls": [{ "id": "c1", "name": "load_tool", "arguments": { "names": ["browser"] } }],
        "providerReplay": { "version": 1, "provider": "openai-responses", "items": [{ "type": "reasoning", "encrypted_content": "A".repeat(5_000) }] },
        "providerMetadata": { "servedBy": { "provider": "openai-oauth", "model": "gpt-6.3" } },
    });
    let rows = [json!({ "role": "user", "content": "open the page" }), sealed, search];
    let status = shown_with(("openai-oauth", "gpt-6.3"), &rows, &[], 2_000, &[], (&TextOnly, &NoImages));
    let entry = |name: &str| status["inspection"]["entries"].as_array().unwrap().iter().find(|entry| entry["label"] == name).cloned();
    let loaded = entry("browser").expect("the loaded tool is listed");
    assert!(loaded["category"] == "tools" && loaded["tokens"].as_f64().is_some_and(|tokens| tokens > 200.0), "{loaded}");
    // 5,000 characters of a sealed GPT turn are 50 tokens, not the 1,458 of its length alone.
    assert_eq!(category(&status, "reasoning"), (50.0, None));
}
