//! Pure rules of the agent: the tail reminder, the model family, and the native tool-search payload.

use mixdog_agent::agent_tool::flow::preset::resolve_agent_spawn_preset;
use mixdog_agent::env::TailReminder;
use mixdog_agent::native_search::parse_native_tool_search;
use mixdog_agent::tail_rules::TailRule;
use serde_json::json;

/// A rule of the shape a built-in one takes, for the matching and the sending of a reminder.
pub(crate) const KOREAN_ON_OPUS: &[TailRule] = &[TailRule {
    id: "test-korean",
    provider: &[],
    model: &["claude-opus-5-5"],
    language: &["ko"],
    role: &["lead", "bot"],
    text: "Write all user-facing text in {language}.",
}];

#[test]
fn a_tool_loading_result_with_a_native_payload_gives_its_references_and_a_summary() {
    let result = json!({ "nativeToolSearch": { "provider": " OpenAI ", "toolReferences": [" read ", "", "grep"] } }).to_string();
    let parsed = parse_native_tool_search("tool_search", &result).unwrap();
    assert_eq!(parsed["provider"], "openai");
    assert_eq!(parsed["toolReferences"], json!(["read", "grep"]));
    assert_eq!(parsed["summary"], "Loaded deferred tools: read, grep");
    // The key order is the wire's.
    assert_eq!(parsed.as_object().unwrap().keys().collect::<Vec<_>>(), ["provider", "toolReferences", "openaiTools", "summary"]);
}

#[test]
fn a_named_preset_is_the_route_a_spawned_worker_runs_on_and_remembers_where_it_came_from() {
    let config = json!({ "presets": [{ "id": "mine", "provider": "openai", "model": "gpt-x" }] });
    let spawn = resolve_agent_spawn_preset(config.as_object().unwrap(), &json!({ "agent": "worker", "preset": "mine" }), &[]).unwrap();
    assert_eq!(spawn.preset_name, json!("mine"));
    assert_eq!((&spawn.preset["provider"], &spawn.preset["model"]), (&json!("openai"), &json!("gpt-x")));
    assert_eq!(spawn.preset["fallbackSource"], json!({ "preset": "mine" }));
}

#[test]
fn a_spawn_that_names_its_model_runs_on_it_directly_with_the_pickers_defaults_under_what_it_asked() {
    let config = json!({});
    let config = config.as_object().unwrap();
    let defaults = json!({ "effort": "high", "fast": true });
    let args = json!({ "agent": "worker", "provider": "openai", "model": "gpt-x", "modelDefaults": defaults });
    let spawn = resolve_agent_spawn_preset(config, &args, &[]).unwrap();
    assert_eq!(spawn.preset_name, json!("__direct__"));
    assert_eq!(spawn.preset["id"], json!("__direct__"));
    assert_eq!((&spawn.preset["provider"], &spawn.preset["model"]), (&json!("openai"), &json!("gpt-x")));
    assert_eq!((&spawn.preset["effort"], &spawn.preset["fast"]), (&json!("high"), &json!(true)));
    assert!(spawn.preset.get("fallbacks").is_none());
    let asked =
        json!({ "agent": "worker", "provider": "openai", "model": "gpt-x", "modelDefaults": defaults, "effort": "low", "fast": false, "effortAuto": false });
    let spawn = resolve_agent_spawn_preset(config, &asked, &[]).unwrap();
    assert_eq!((&spawn.preset["effort"], &spawn.preset["fast"], &spawn.preset["effortAuto"]), (&json!("low"), &json!(false), &json!(false)));
}

#[test]
fn a_workflow_agent_assigned_a_preset_name_resolves_that_preset_instead_of_main() {
    let config = json!({
        "default": "main-preset",
        "presets": [
            { "id": "main-preset", "name": "MAIN", "provider": "anthropic", "model": "opus", "effort": "high" },
            {
                "id": "light",
                "name": "LIGHT",
                "provider": "openai",
                "model": "gpt-mini",
                "effort": "low",
                "fast": true,
                "fallbacks": [{ "provider": "google", "model": "gemini-flash" }]
            },
            { "id": "opus-high", "name": "OPUS HIGH", "provider": "anthropic", "model": "opus", "effort": "high" }
        ]
    });
    let config = config.as_object().unwrap();
    let spawn = resolve_agent_spawn_preset(config, &json!({ "agent": "worker" }), &[json!("light")]).unwrap();
    assert_eq!(spawn.preset_name, json!("AGENT WORKER"));
    assert_eq!(
        (&spawn.preset["provider"], &spawn.preset["model"], &spawn.preset["effort"], &spawn.preset["fast"]),
        (&json!("openai"), &json!("gpt-mini"), &json!("low"), &json!(true))
    );
    assert_eq!(spawn.preset["fallbackSource"], json!({ "preset": "light" }));
    assert_eq!(spawn.preset["fallbacks"][0]["provider"], json!("google"));
    assert_eq!(spawn.preset["fallbacks"][0]["model"], json!("gemini-flash"));

    let alias = resolve_agent_spawn_preset(config, &json!({ "agent": "worker" }), &[json!("opus-xhigh")]).unwrap();
    assert_eq!((&alias.preset["provider"], &alias.preset["model"], &alias.preset["effort"]), (&json!("anthropic"), &json!("opus"), &json!("xhigh")));
    assert_eq!(alias.preset["fallbackSource"], json!({ "preset": "opus-high" }));
}

#[test]
fn a_workflow_agent_assigned_a_shipped_default_preset_resolves_it_instead_of_main() {
    let config = json!({
        "default": "main-preset",
        "presets": [
            { "id": "main-preset", "name": "MAIN", "provider": "openai", "model": "gpt-main", "effort": "low" }
        ]
    });
    let config = config.as_object().unwrap();
    let spawn = resolve_agent_spawn_preset(config, &json!({ "agent": "worker" }), &[json!("sonnet-high")]).unwrap();
    assert_eq!(spawn.preset_name, json!("AGENT WORKER"));
    assert_eq!(spawn.preset["provider"], json!("anthropic-oauth"));
    assert_eq!(spawn.preset["effort"], json!("high"));
    assert_ne!(spawn.preset["model"], json!("gpt-main"));
    assert_eq!(spawn.preset["fallbackSource"], json!({ "preset": "sonnet-high" }));
}
