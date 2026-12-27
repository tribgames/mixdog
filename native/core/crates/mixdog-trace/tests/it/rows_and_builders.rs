//! The rows the trace builds: the common row, usage and compaction records, tool rows with their summarised arguments,
//! the record builders of the call sites, and the rotation of the trace file.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test fixture I/O")]

use std::collections::BTreeMap;
use std::fs;

use mixdog_trace as t;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

fn object(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn keys(map: &Map<String, Value>) -> Vec<&str> {
    map.keys().map(String::as_str).collect()
}

#[test]
fn a_usage_record_is_stamped_and_marked_as_maintenance_when_it_is() {
    let entry = object(json!({"provider": "p", "payload": null}));
    let record = t::usage_record(&entry, true, 5);
    assert_eq!(keys(&record), ["ts", "kind", "provider", "payload", "maintenanceLog"]);
    assert_eq!((record["ts"].clone(), record["kind"].clone(), record["payload"].clone()), (json!(5), json!("usage"), json!({})));
    assert_eq!(record["maintenanceLog"], true);
    let own = t::usage_record(&object(json!({"ts": 9})), false, 5);
    assert_eq!(own["ts"], 9);
    assert!(!own.contains_key("maintenanceLog"));
}

#[test]
fn a_compaction_record_keeps_zero_counts_nulls_the_blank_and_cuts_a_long_recovered_error() {
    let long = "m".repeat(400);
    let record = t::compact_meta_record(&object(json!({
        "sessionId": "s", "stage": "x", "compact_changed": 1, "before_count": 0, "error": "",
        "recovered_error": {"code": "E", "message": long}, "details": 5,
    })));
    assert_eq!(record["kind"], "compact_meta");
    assert_eq!((record["stage"].clone(), record["trigger"].clone()), (json!("x"), Value::Null));
    assert_eq!(record["compact_changed"], true);
    assert_eq!((record["before_count"].clone(), record["after_count"].clone()), (json!(0), Value::Null));
    assert_eq!(record["error"], Value::Null);
    assert_eq!(record["details"], Value::Null, "only an object or a list is kept");
    let message = record["recovered_error"]["message"].as_str().unwrap();
    assert_eq!(message, format!("{}\u{2026}", "m".repeat(299)));
    assert_eq!(record["recovered_error"]["code"], "E");
}

#[test]
fn tool_arguments_are_summarised_by_the_tools_own_keys_and_secrets_never_survive() {
    let read = t::summarize_tool_args("read", Some(&json!({"file_path": "a.rs", "offset": 5, "bogus": 1}))).unwrap();
    assert_eq!(read, json!({"file_path": "a.rs", "offset": 5}));
    let custom = t::summarize_tool_args("custom", Some(&json!({"password": "p", "a": 1, "content": "x".repeat(100), "note": "y".repeat(200)}))).unwrap();
    assert_eq!(custom["password"], "[redacted]");
    assert_eq!(custom["content"], format!("{}...", "x".repeat(60)), "a body is cut at 60 units");
    assert_eq!(custom["note"], format!("{}...", "y".repeat(180)), "other text at 180");
    let shell = t::summarize_tool_args("shell", Some(&json!({"command": "curl --password hunter2 http://x"}))).unwrap();
    assert_eq!(shell["command"], "curl --password [redacted] http://x");
    // A command is summarised alike under every name a model calls the shell by, without what the model says of it.
    let described = json!({"command": "curl --password hunter2 http://x", "description": "Log in with hunter2"});
    for name in ["shell", "Shell", "Bash", "run", "RunCommand", "terminal", "run_terminal_cmd"] {
        assert_eq!(t::summarize_tool_args(name, Some(&described)).unwrap(), shell, "{name}");
    }
    let terminal = json!({"action": "run", "command": "npm login"});
    assert_eq!(t::summarize_tool_args("terminal", Some(&terminal)).unwrap(), terminal, "the side terminal is no shell");
    let many = t::summarize_tool_args("edit_many", Some(&json!({"edits": [{"a": 1}, {"a": 2}]}))).unwrap();
    assert_eq!(many["edits_count"], 2);
    assert_eq!(t::summarize_tool_args("read", Some(&json!({}))), None);
    assert_eq!(t::summarize_tool_args("read", Some(&json!("text"))), None);
    assert_eq!(t::summarize_tool_args("read", None), None);
}

#[test]
fn usage_rows_take_the_cache_out_of_the_input_only_for_providers_that_count_it_in() {
    let usage = |provider: &str| {
        let a = object(json!({"inputTokens": 100, "cachedTokens": 40, "cacheWriteTokens": 10, "outputTokens": 5, "provider": provider}));
        t::usage_raw_record(&a, None)
    };
    let inclusive = usage("openai");
    assert_eq!((inclusive["uncached_input_tokens"].clone(), inclusive["prompt_tokens"].clone()), (json!(50), json!(100)));
    let exclusive = usage("anthropic");
    assert_eq!((exclusive["uncached_input_tokens"].clone(), exclusive["prompt_tokens"].clone()), (json!(100), json!(150)));
    assert_eq!(exclusive["kind"], "usage_raw");
    assert_eq!(exclusive["payload"]["provider"], "anthropic");
    let none = t::usage_raw_record(&object(json!({"inputTokens": 1})), None);
    assert_eq!(none["cache_write_tokens"], 0);
    let identity = object(json!({"provider": "anthropic", "sessionId": "from-identity"}));
    let by_identity = t::usage_raw_record(&object(json!({"inputTokens": 100, "cachedTokens": 40, "provider": "openai"})), Some(&identity));
    assert_eq!(by_identity["sessionId"], "from-identity");
    assert_eq!(by_identity["prompt_tokens"], 140, "the send's own provider decides how the input counts");
}

#[test]
fn reasoning_tokens_are_read_from_the_usage_shapes_providers_send() {
    assert_eq!(t::reasoning_tokens(Some(&json!({"reasoningTokens": 3}))), 3);
    assert_eq!(t::reasoning_tokens(Some(&json!({"output_tokens_details": {"reasoning_tokens": 7}}))), 7);
    assert_eq!(t::reasoning_tokens(Some(&json!({"raw": {"thoughtsTokenCount": 9}}))), 9);
    assert_eq!(t::reasoning_tokens(Some(&json!({"reasoningTokens": -1}))), Value::Null);
    assert_eq!(t::reasoning_tokens(Some(&json!({"reasoningTokens": 1.5}))), Value::Null);
    assert_eq!(t::reasoning_tokens(None), Value::Null);
}

#[test]
fn the_trace_file_moves_aside_once_it_is_over_ten_mebibytes() {
    let dir = tempfile::tempdir().unwrap();
    let env: BTreeMap<&str, &str> = [("MIXDOG_DIAGNOSTICS", "1"), ("MIXDOG_AGENT_TRACE_ROTATE_CHECK_MS", "1")].into_iter().collect();
    let trace = t::AgentTrace::new(&t::TraceConfig::from_env(dir.path(), &|name| env.get(name).map(|v| (*v).to_owned()), false));
    let live = dir.path().join("history").join("agent-trace.jsonl");
    fs::create_dir_all(live.parent().unwrap()).unwrap();
    fs::write(&live, vec![b'x'; 10 * 1024 * 1024]).unwrap();
    trace.append(&object(json!({"kind": "a"})), 10);
    assert!(trace.flush(10).is_empty());
    assert!(!dir.path().join("history").join("agent-trace.jsonl.1").exists(), "exactly 10 MiB stays");
    trace.append(&object(json!({"kind": "b"})), 100);
    assert!(trace.flush(100).is_empty());
    assert!(dir.path().join("history").join("agent-trace.jsonl.1").exists());
    assert_eq!(fs::read_to_string(&live).unwrap().lines().count(), 1, "the live file starts again");
}
