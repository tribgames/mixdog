use crate::compact_support;

use compact_support::MapVars;
use compact_support::NoVars;
use compact_support::Rows;
use compact_support::replay_owner;
use mixdog_agent::compact::estimate::MediaMeter;
use mixdog_agent::compact::estimate::MessageMeter;
use mixdog_agent::compact::estimate::PartMeter;
use mixdog_agent::compact::pressure::Books;
use mixdog_agent::compact::pressure::CountSource;
use mixdog_agent::compact::pressure::Header;
use mixdog_agent::compact::pressure::HeaderPatch;
use mixdog_agent::compact::pressure::ImageDescriptor;
use mixdog_agent::compact::pressure::ImageIdentities;
use mixdog_agent::compact::pressure::Inspections;
use mixdog_agent::compact::pressure::Route;
use mixdog_agent::compact::pressure::Settled;
use mixdog_agent::compact::pressure::StatusInput;
use mixdog_agent::compact::pressure::TerminalUsage;
use mixdog_agent::compact::pressure::TextCounter;
use mixdog_agent::compact::pressure::TranscriptSigner;
use mixdog_agent::compact::pressure::check_change;
use mixdog_agent::compact::pressure::compaction_plan;
use mixdog_agent::compact::pressure::context_status;
use mixdog_agent::compact::pressure::fixed_parts;
use mixdog_agent::compact::pressure::forced_target_budget;
use mixdog_agent::compact::pressure::iteration_metrics;
use mixdog_agent::compact::pressure::measured_context_tokens;
use mixdog_agent::compact::pressure::pass_change;
use mixdog_agent::compact::pressure::settled_change;
use mixdog_agent::compact::pressure::terminal_usage;
use mixdog_agent::compact::pressure::usage_change;
use mixdog_agent::compact::pressure::with_composition;
use mixdog_agent::compact::pressure::with_prompt_cache_evidence;
use mixdog_agent::compact::tool_schema::RequestTools;
use mixdog_agent::compact::tool_schema::ToolAnnotations;
use mixdog_agent::env::CompactPass;
use mixdog_agent::env::CompactTrigger;
use mixdog_agent::env::PassStage;
use mixdog_agent::message::AgentMessage;
use mixdog_ai::registry::keys::Environment;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::ToolDefinition;
use mixdog_core_api::domain::provider::Usage;
use serde_json::Value;
use serde_json::json;

pub(crate) struct TextOnly;
impl MediaMeter for TextOnly {
    fn part(&self, part: &ContentPart) -> PartMeter {
        panic!("media part in a text-only transcript: {part:?}")
    }
}

pub(crate) struct NoImages;
impl ImageIdentities for NoImages {
    fn images(&self, _: &AgentMessage) -> Vec<ImageDescriptor> {
        Vec::new()
    }
}

static NULL: Value = Value::Null;

macro_rules! books {
    ($meter:ident, $signer:ident) => {
        let owner = replay_owner();
        let $meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
        let $signer = TranscriptSigner { meter: &$meter, images: &NoImages, rows: &Rows };
    };
}

fn header(value: Value) -> Header {
    value.as_object().expect("an object").clone()
}

fn status<'a>(
    session: &'a Header,
    messages: &'a [AgentMessage],
    active: bool,
    tools: &'a [ToolDefinition],
    meter: &'a MessageMeter<'a>,
    signer: &'a TranscriptSigner<'a>,
) -> StatusInput<'a> {
    status_in(&NoVars, session, messages, active, tools, meter, signer)
}

fn status_in<'a>(
    env: &'a dyn Environment,
    session: &'a Header,
    messages: &'a [AgentMessage],
    active: bool,
    tools: &'a [ToolDefinition],
    meter: &'a MessageMeter<'a>,
    signer: &'a TranscriptSigner<'a>,
) -> StatusInput<'a> {
    StatusInput {
        session,
        route: Route { provider: "openai", model: "m", context_window: Value::Null, model_window: None },
        cwd: Value::Null,
        mode: Value::Null,
        messages,
        active,
        request_tools: RequestTools { native: &[], defined: tools },
        session_tools: RequestTools { native: &[], defined: tools },
        tool_breakdown: &NULL,
        agent_mode: false,
        meter,
        signer,
        env,
    }
}

fn applied(header: &Header, patch: Option<HeaderPatch>) -> Header {
    let mut after = header.clone();
    patch.expect("a change").apply(&mut after);
    after
}

fn small_conversation() -> Vec<AgentMessage> {
    vec![AgentMessage::user("fix the parser"), AgentMessage::assistant("done", Vec::new()), AgentMessage::user("thanks, now the docs")]
}

fn tool() -> ToolDefinition {
    ToolDefinition {
        name: "read".into(),
        description: "Read a file from the workspace".into(),
        input_schema: json!({ "type": "object", "properties": { "path": { "type": "string" } } }),
        defer_loading: false,
        freeform: None,
    }
}

// ---- the gauge --------------------------------------------------------------------------------------------

#[test]
fn a_measured_reading_is_shown_while_it_is_live_and_discarded_once_a_compaction_is_newer() {
    books!(meter, signer);
    let messages = small_conversation();
    let live = header(json!({
        "id": "s1", "provider": "openai", "model": "m", "contextWindow": 200_000,
        "lastContextTokens": 50_000, "lastContextTokensUpdatedAt": 1_000,
        "contextPressureUnanchoredAfterRestart": true
    }));
    let shown = context_status(&status(&live, &messages, true, &[], &meter, &signer));
    assert_eq!((shown["usedTokens"].as_u64(), shown["usedSource"].as_str()), (Some(50_000), Some("provider_resume")));
    assert_eq!(shown["lastApiRequestTokens"], 50_000);
    assert_eq!(shown["lastApiRequestStale"], false);
    assert_eq!(shown["measurement"], json!({ "tokens": 50_000, "source": "last_api_request", "updatedAt": 1_000 }));

    let compacted = header(json!({
        "id": "s1", "provider": "openai", "model": "m", "contextWindow": 200_000,
        "lastContextTokens": 50_000, "lastContextTokensUpdatedAt": 1_000,
        "compaction": { "lastCompactAt": 5_000 }
    }));
    let shown = context_status(&status(&compacted, &messages, true, &[], &meter, &signer));
    assert_eq!(shown["lastApiRequestStale"], true, "the reading predates the compaction");
    assert_eq!(shown["usedSource"], "estimated");
    assert_eq!(shown["usedTokens"], meter.messages(&messages));
    assert_eq!(shown["measurement"]["source"], "pending", "no measured figure until the next send");
}

// ---- the plan of a compaction -------------------------------------------------------------------------------

fn session_with_buffer() -> Header {
    header(json!({ "id": "s1", "provider": "openai", "model": "m", "contextWindow": 100_000, "compaction": { "mainBufferTokens": 30_000 } }))
}

#[test]
fn an_automatic_pass_under_its_trigger_answers_below_threshold_and_changes_nothing() {
    books!(meter, signer);
    let session = session_with_buffer();
    let messages = small_conversation();
    let input = status(&session, &messages, true, &[], &meter, &signer);
    let plan = compaction_plan(&input, true, false).expect("a window exists").expect("three messages are enough");
    // A buffer is never more than a quarter of the boundary, so 30,000 asked is 25,000 kept free.
    assert_eq!((plan.boundary, plan.trigger_tokens, plan.buffer_tokens), (100_000.0, 75_000.0, 25_000.0));
    assert!((plan.buffer_ratio - 0.25).abs() < 1e-9);
    let mut modest = session_with_buffer();
    modest.get_mut("compaction").unwrap()["mainBufferTokens"] = json!(10_000);
    let modest_plan = compaction_plan(&status(&modest, &messages, true, &[], &meter, &signer), true, false).unwrap().unwrap();
    assert_eq!((modest_plan.trigger_tokens, modest_plan.buffer_tokens), (90_000.0, 10_000.0), "a buffer within the cap is kept as asked");
    assert_eq!(plan.budget, 15_000.0, "15% of the boundary is what a compacted conversation may take");
    let answer = plan.below_threshold().expect("pressure is under the trigger");
    assert_eq!(answer["changed"], false);
    assert_eq!(answer["reason"], "below threshold");
    assert_eq!(answer["freshContext"], false);
    assert_eq!((answer["beforeMessages"].as_u64(), answer["afterMessages"].as_u64()), (Some(3), Some(3)));
    assert_eq!(answer["beforeMessageTokens"], meter.messages(&messages));
    assert_eq!(answer["afterMessageTokens"], meter.messages(&messages));
    assert_eq!((answer["triggerTokens"].as_u64(), answer["boundaryTokens"].as_u64()), (Some(75_000), Some(100_000)));
    assert_eq!(forced_target_budget(&input), Some(15_000.0));
}

// ---- the pass and the usage figures -------------------------------------------------------------------------

fn delta(input: u64, cached: u64, written: u64, output: u64, index: u64) -> Value {
    json!({ "deltaInput": input, "deltaOutput": output, "deltaCachedRead": cached, "deltaCacheWrite": written, "iterationIndex": index })
}

#[test]
fn a_calls_usage_adds_to_the_totals_and_sets_the_context_the_same_whether_or_not_the_input_counts_the_cache() {
    let base = header(json!({ "id": "s1" }));
    // The same prompt: 2 fresh + 405,809 cache reads + 1,943 cache writes.
    let excluding = applied(&base, Some(iteration_metrics(&base, &delta(2, 405_809, 1_943, 1_245, 0), true, 1_000.0)));
    let including = applied(&base, Some(iteration_metrics(&base, &delta(407_754, 405_809, 1_943, 1_245, 0), false, 1_000.0)));
    for after in [&excluding, &including] {
        assert_eq!(after["lastContextTokens"], 407_754, "the footprint is the whole prompt");
        assert_eq!(after["lastContextTokensStaleAfterCompact"], false);
        assert_eq!(after["lastContextTokensUpdatedAt"], 1_000);
        assert_eq!(after["totalOutputTokens"], 1_245);
        assert_eq!(after["totalCachedReadTokens"], 405_809);
        assert_eq!(after["totalCacheWriteTokens"], 1_943);
    }
    assert_eq!(
        (excluding["lastUncachedInputTokens"].as_u64(), including["lastUncachedInputTokens"].as_u64()),
        (Some(1_945), Some(2)),
        "uncached input is what neither cache served"
    );
    // A second call adds to the totals and replaces the last reading.
    let second = applied(&excluding, Some(iteration_metrics(&excluding, &delta(5, 400_000, 0, 100, 1), true, 2_000.0)));
    assert_eq!(second["totalOutputTokens"], 1_345);
    assert_eq!(second["totalCachedReadTokens"], 805_809);
    assert_eq!(second["lastContextTokens"], 400_005);
    assert_eq!(second["lastContextTokensUpdatedAt"], 2_000);
}

#[test]
fn a_call_without_a_prompt_count_clears_the_reading_until_the_next_measured_call() {
    let base = header(json!({ "id": "s1", "lastContextTokens": 9_000 }));
    let after = applied(&base, Some(iteration_metrics(&base, &delta(0, 0, 0, 12, 0), false, 3_000.0)));
    assert_eq!(after["lastContextTokens"], Value::Null);
    assert_eq!(after["lastContextTokensStaleAfterCompact"], true);
    assert_eq!(after["totalOutputTokens"], 12, "the output is still counted");
}

/// A provider whose usage is of a whole turn, summed over its model calls (the turn-ended counts of an open run),
/// never anchors the pressure baseline or the meter by that sum, in any shape a turn takes: a turn of several
/// batches, a turn that ends on a tool call with the run going on, and a run cut before its turn ended. Both read the
/// occupancy the provider measured; the totals keep the sum.
#[test]
fn a_turns_summed_usage_never_anchors_the_pressure_baseline_or_the_meter() {
    books!(meter, signer);
    let books = Books { signer: &signer, native: &[], agent_mode: false, env: &NoVars, model_window: None };
    // A batch that handed over a tool call: output only, the checkpoint's occupancy beside it.
    let batch = |occupancy: u64| Usage {
        output_tokens: 134,
        raw: Some(json!({ "input_tokens_known": false, "cache_tokens_known": false, "context_tokens": occupancy, "completion_tokens": 134 })),
        ..Usage::default()
    };
    // The batch that ended the turn: the whole turn's counts, over its five model calls.
    let ended = Usage {
        input_tokens: 37_108,
        cache_read_tokens: 19_933,
        output_tokens: 377,
        raw: Some(json!({
            "input_tokens_known": true, "cache_tokens_known": true, "input_tokens_scope": "turn",
            "context_tokens": 9_000, "completion_tokens": 377,
        })),
        ..Usage::default()
    };
    // One model call's report as the run host records it, the record's own counts as its context fields.
    let call = |header: &Header, reported: &Usage, index: u64| {
        let mut live = delta(reported.input_tokens, reported.cache_read_tokens, reported.cache_write_tokens, reported.output_tokens, index);
        live["source"] = json!("provider_send");
        live["contextInputTokens"] = json!(reported.input_tokens);
        live["contextPromptTokens"] = json!(reported.input_tokens);
        live["contextOutputTokens"] = json!(reported.output_tokens);
        live["contextMeasuredTokens"] = json!(measured_context_tokens(reported));
        let evidence = with_prompt_cache_evidence(header, &live, reported);
        applied(header, usage_change(header, &evidence, &[], &[], Some(&books), false, 100.0, 200.0))
    };
    let settle = |header: &Header, usage: &Usage, last: &Usage| {
        let settled = Settled { transcript: &[], usage, last_turn_usage: last, tool_calls_total: 0, send_tools: &[] };
        applied(header, settled_change(header, &settled, true, Some(&books), false, 300.0))
    };
    let base = header(json!({ "id": "s1", "provider": "cursor-oauth", "contextWindow": 200_000 }));
    let reads = |header: &Header| {
        (header.get("contextPressureBaselineTokens").cloned().unwrap_or_default(), header.get("lastContextTokens").cloned().unwrap_or_default())
    };

    // A turn of several batches: every call, and the settlement, read the occupancy.
    let first = call(&base, &batch(8_000), 1);
    assert_eq!(reads(&first), (json!(8_000), json!(8_000)));
    let last = call(&first, &ended, 2);
    assert_eq!(reads(&last), (json!(9_000), json!(9_000)), "the turn's end");
    let after = settle(&last, &ended, &ended);
    assert_eq!(reads(&after), (json!(9_000), json!(9_000)), "the settled ask");
    assert_eq!(after["totalInputTokens"], json!(37_108), "the totals keep the turn's sum");

    // A turn that ends on a tool call, the run going on: the batch's occupancy.
    let waiting = settle(&call(&base, &batch(8_000), 1), &batch(8_000), &batch(8_000));
    assert_eq!(reads(&waiting), (json!(8_000), json!(8_000)));

    // A run cut before its turn ended reports nothing: the reading of the batch before it stands.
    let cut = call(&first, &Usage::default(), 2);
    assert_eq!(cut["contextPressureBaselineTokens"], json!(8_000));

    // A batch with no prompt count and no checkpoint is the size of nothing: its reply alone anchors no baseline.
    let unmeasured =
        Usage { raw: Some(json!({ "input_tokens_known": false, "cache_tokens_known": false, "context_tokens": null, "completion_tokens": 134 })), ..batch(0) };
    assert_eq!(call(&base, &unmeasured, 1).get("contextPressureBaselineTokens"), None);
    assert_eq!(settle(&base, &unmeasured, &unmeasured).get("contextPressureBaselineTokens"), None);
}

#[test]
fn a_finished_ask_adds_its_usage_once_a_call_by_call_ask_has_already_counted_itself() {
    let base = header(json!({ "id": "s1", "totalInputTokens": 100, "totalOutputTokens": 10 }));
    let usage = json!({ "inputTokens": 30, "outputTokens": 5, "cachedTokens": 0, "cacheWriteTokens": 0 });
    let ask =
        |incremental| TerminalUsage { usage: Some(&usage), last_turn: &usage, tool_calls_total: 2.0, incremental, input_excludes_cache: false, now: 500.0 };
    let whole = applied(&base, Some(terminal_usage(&base, &ask(false))));
    assert_eq!((whole["totalInputTokens"].as_u64(), whole["totalOutputTokens"].as_u64(), whole["totalToolCalls"].as_u64()), (Some(130), Some(15), Some(2)));
    assert_eq!(whole["lastContextTokens"], 30);
    let counted = applied(&base, Some(terminal_usage(&base, &ask(true))));
    assert_eq!(counted["totalInputTokens"], 100, "the calls already added their own");
    assert_eq!(counted["totalOutputTokens"], 10);
    assert_eq!(counted["lastInputTokens"], 30);
    assert_eq!(counted["lastContextTokens"], 30, "the last reading is still taken");
}

fn pass(request: &[AgentMessage], stage: PassStage) -> CompactPass {
    CompactPass { request: std::sync::Arc::from(request), tools: Vec::new(), reactive: false, trigger: CompactTrigger::Auto, stage }
}

#[test]
fn a_pass_records_its_stages_and_an_adopted_one_restarts_the_metrics_and_voids_the_old_reading() {
    books!(meter, signer);
    let books = Books { signer: &signer, native: &[], agent_mode: false, env: &NoVars, model_window: None };
    let before = small_conversation();
    let mut session = header(json!({
        "id": "s1", "provider": "openai", "model": "m", "contextWindow": 100_000,
        "lastContextTokens": 60_000, "lastContextTokensUpdatedAt": 100
    }));
    let go = |session: &mut Header, stage: PassStage, now: f64| {
        let patch = pass_change(session, &pass(&before, stage), &books, now);
        patch.expect("the policy compacts").apply(session);
    };
    go(&mut session, PassStage::Started, 1_000.0);
    assert_eq!((session["compaction"]["lastStage"].as_str(), session["compaction"]["lastTrigger"].as_str()), (Some("compacting"), Some("auto")));

    go(&mut session, PassStage::Failed { message: "summary route unavailable".into(), duration_ms: 40 }, 2_000.0);
    assert_eq!(session["compaction"]["lastStage"], "overflow_failed");
    assert_eq!(session["compaction"]["lastError"], "summary route unavailable");
    assert_eq!(session["compaction"]["compactCount"], 0);

    go(&mut session, PassStage::Skipped, 2_500.0);
    assert_eq!(session["compaction"]["lastError"], Value::Null, "a later pass that has nothing to do clears the error");

    let after = vec![AgentMessage::user("summary"), AgentMessage::user("thanks, now the docs")];
    go(&mut session, PassStage::Done { changed: true, handoff_source: "session-local", after_tokens: 1_234, duration_ms: 77, after: after.clone() }, 3_000.0);
    let record = &session["compaction"];
    assert_eq!((record["lastStage"].as_str(), record["lastChanged"].as_bool(), record["compactCount"].as_u64()), (Some("pre_send"), Some(true), Some(1)));
    assert_eq!((record["lastChangedAt"].as_u64(), record["lastDurationMs"].as_u64(), record["lastAfterTokens"].as_u64()), (Some(3_000), Some(77), Some(1_234)));
    assert_eq!(record["lastHandoffSource"], "session-local");
    assert_eq!(session["usageMetricsEpoch"], 1, "the loop's iteration counter restarts with the new transcript");
    assert_eq!(session["lastContextTokensStaleAfterCompact"], true, "the old transcript's reading no longer describes the context");
    assert_eq!(session["contextUsageSnapshot"]["usedTokens"], 1_234);
    assert!(
        session.get("promptFoldPending").is_none() && session.get("compactionFoldPending").is_none(),
        "the run folds the prompt with its compaction: no fold is left owed to a later turn start"
    );

    // Until the next send, the gauge shows what the pass measured.
    let shown = context_status(&status(&session, &after, true, &[], &meter, &signer));
    assert_eq!((shown["usedTokens"].as_u64(), shown["usedSource"].as_str()), (Some(1_234), Some("post_compact")));

    // A no-change Done pass ignores `after` so callers need not clone the unchanged transcript.
    let no_change_empty = pass_change(
        &session,
        &pass(&after, PassStage::Done { changed: false, handoff_source: "rules", after_tokens: 1_234, duration_ms: 12, after: Vec::new() }),
        &books,
        3_500.0,
    );
    let no_change_full = pass_change(
        &session,
        &pass(&after, PassStage::Done { changed: false, handoff_source: "rules", after_tokens: 1_234, duration_ms: 12, after: after.clone() }),
        &books,
        3_500.0,
    );
    assert_eq!(no_change_empty, no_change_full);
}

fn checks_under(auto_header: Option<bool>, agent_mode: bool, vars: &MapVars) -> bool {
    books!(meter, signer);
    let books = Books { signer: &signer, native: &[], agent_mode, env: vars, model_window: None };
    let mut session = header(json!({ "id": "s1", "provider": "openai", "model": "m", "contextWindow": 100_000 }));
    if let Some(auto) = auto_header {
        session.insert("compaction".into(), json!({ "auto": auto }));
    }
    check_change(&session, &small_conversation(), &[], false, &books, 1.0).is_some()
}

#[test]
fn automatic_compaction_runs_only_when_neither_the_header_nor_the_switch_variable_turns_it_off() {
    let switch = |value| MapVars(vec![("MIXDOG_AGENT_COMPACT_AUTO", value)]);
    // The header's own setting, with the variable absent.
    assert!(checks_under(None, false, &MapVars(Vec::new())));
    assert!(checks_under(Some(true), false, &MapVars(Vec::new())));
    assert!(!checks_under(Some(false), false, &MapVars(Vec::new())));
    // Off by the variable, whatever spelling and case.
    for off in ["0", "false", "off", "no", "OFF", " False "] {
        assert!(!checks_under(None, false, &switch(off)), "{off:?}");
        assert!(!checks_under(Some(true), false, &switch(off)), "{off:?}");
    }
    // On, or not a switch value at all: the default is on, and the header still decides.
    for on in ["1", "true", "yes", "on", "ON", "junk", ""] {
        assert!(checks_under(None, false, &switch(on)), "{on:?}");
        assert!(!checks_under(Some(false), false, &switch(on)), "{on:?}: the header's off is kept");
    }
}

fn annotations(_: &str) -> ToolAnnotations {
    ToolAnnotations::default()
}

fn inspected(input: &StatusInput<'_>, counter: Option<&TextCounter<'_>>) -> Value {
    Inspections::new().attach(context_status(input), input, &annotations, Some(&json!({ "inspect": true })), counter, &[])
}

/// A session whose provider read 400 tokens for the first three of `messages`.
fn read_at_400(signer: &TranscriptSigner<'_>, messages: &[AgentMessage]) -> Header {
    header(json!({
        "id": "s1", "provider": "openai", "model": "m",
        "contextPressureBaselineTokens": 400, "contextPressureBaselineMessageCount": 3, "contextPressureBaselinePrefixSignature": signer.exact(&messages[..3]),
        "contextPressureBaselineProvider": "openai", "contextPressureBaselineModel": "m",
    }))
}

fn row(id: &str, category: &str, group: &str, label: &str) -> (String, String, String, String) {
    (id.into(), category.into(), group.into(), label.into())
}

const PROMPT: &str = "# Session\nCwd: /w\n\n# available-skills\nSelection triggers.\n<available_skills>\n- tidy: Clean up code.\n</available_skills>\n\n\
# Core Memory\n- prefers tabs\n\n# Available Agents\n- reviewer: Reads a diff.\n\n# Agent Role Catalog\n\nRoles.";

fn prompted_conversation() -> (Vec<AgentMessage>, Vec<ToolDefinition>) {
    let messages = vec![
        AgentMessage::new(Message::new(Role::System, Content::Text(PROMPT.into()))),
        AgentMessage::user("fix the parser"),
        AgentMessage::assistant("fixed it", Vec::new()),
        AgentMessage::user("and the lexer, please"),
    ];
    let mut tools: Vec<ToolDefinition> =
        ["read", "mcp__jira__search", "recall", "Skill", "agent"].into_iter().map(|name| ToolDefinition { name: name.into(), ..tool() }).collect();
    tools.push(ToolDefinition { name: "mcp__jira__later".into(), defer_loading: true, ..tool() });
    (messages, tools)
}

#[test]
fn the_providers_counts_stand_in_their_categories_and_the_categories_sum_to_its_reading() {
    books!(meter, signer);
    let (messages, tools) = prompted_conversation();
    let session = read_at_400(&signer, &messages);
    let input = status(&session, &messages, true, &tools, &meter, &signer);
    let mut parts = fixed_parts(&input, &annotations, None);
    let inspected = |parts: &[_]| {
        let status = with_composition(context_status(&input), parts);
        Inspections::new().attach(status, &input, &annotations, Some(&json!({ "inspect": true })), None, parts)
    };
    let of = |shown: &Value, list: &str, key: &str| {
        let list = shown.pointer(list).and_then(Value::as_array).expect("a list");
        list.iter().find(|row| row["key"] == key).unwrap_or_else(|| panic!("{key}")).clone()
    };
    let sum = |shown: &Value| shown["inspection"]["categories"].as_array().unwrap().iter().filter_map(|row| row["tokens"].as_f64()).sum::<f64>();

    let estimated = inspected(&parts);
    assert_eq!(estimated["inspection"]["calibration"]["source"], "provider", "{}", estimated["inspection"]["calibration"]);
    assert_eq!(sum(&estimated), 400.0, "what joined after the reading is not in it");
    assert_eq!(of(&estimated, "/composition", "skills").get("tokenSource"), None, "an estimate names no source");
    assert_eq!(of(&estimated, "/composition", "skills")["countedTokens"], 0);

    // One part of the skills is counted, then both: only then is the category measured.
    for (at, part) in parts.iter_mut().filter(|part| part.category == "skills").enumerate() {
        part.counted = (at == 0).then_some((31.0, CountSource::Provider));
    }
    let partly = inspected(&parts);
    assert_eq!(of(&partly, "/composition", "skills")["countedTokens"], 31);
    assert_eq!(of(&partly, "/composition", "skills").get("tokenSource"), None);
    for part in parts.iter_mut().filter(|part| part.category == "skills") {
        part.counted = part.counted.or(Some((12.0, CountSource::Provider)));
    }
    let measured = inspected(&parts);
    let skills = of(&measured, "/composition", "skills");
    assert_eq!((skills["tokens"].as_f64(), skills["countedTokens"].as_f64(), skills["tokenSource"].as_str()), (Some(43.0), Some(43.0), Some("provider")));
    let skills = of(&measured, "/inspection/categories", "skills");
    assert_eq!((skills["tokens"].as_f64(), skills["tokenSource"].as_str()), (Some(43.0), Some("provider")));
    assert_eq!(sum(&measured), 400.0);
    let entries = measured["inspection"]["entries"].as_array().unwrap();
    let pending: Vec<&str> = entries.iter().filter(|entry| entry["pending"] == true).filter_map(|entry| entry["id"].as_str()).collect();
    assert_eq!(pending, ["message:3"]);
    assert_groups_sum_to_their_categories(&measured);
}

/// The entries of a category that the reading covers sum to the category.
fn assert_groups_sum_to_their_categories(shown: &Value) {
    let entries = shown["inspection"]["entries"].as_array().unwrap();
    for category in shown["inspection"]["categories"].as_array().unwrap() {
        let own = entries.iter().filter(|entry| entry["category"] == category["key"] && entry["pending"] != true);
        assert_eq!(own.filter_map(|entry| entry["tokens"].as_f64()).sum::<f64>(), category["tokens"].as_f64().unwrap(), "{}", category["key"]);
    }
}
