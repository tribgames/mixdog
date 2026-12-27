//! The trace writer's files: ship mode, explicit paths and the disable switch, when a flush is due, and what a failed write
//! does, and the row sinks.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test fixture I/O")]

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use mixdog_trace::AgentTrace;
use mixdog_trace::TraceConfig;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

fn config(data_dir: &Path, extra: &[(&str, &str)]) -> TraceConfig {
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in extra {
        env.insert((*k).into(), (*v).into());
    }
    TraceConfig::from_env(data_dir, &|name| env.get(name).cloned(), false)
}

fn object(value: &Value) -> &Map<String, Value> {
    value.as_object().unwrap()
}

#[test]
fn ship_mode_writes_no_local_trace_but_keeps_failures() {
    let dir = tempfile::tempdir().unwrap();
    let trace = AgentTrace::new(&config(dir.path(), &[("MIXDOG_MODE", "ship")]));
    let record = json!({"kind": "loop"});
    assert!(!trace.append(object(&record), 1));
    trace.append_tool_failure(&json!({"tool": "edit"}), 1);
    trace.flush(1);
    let history = dir.path().join("history");
    assert!(!history.join("agent-trace.jsonl").exists());
    assert_eq!(fs::read_to_string(history.join("tool-failures.jsonl")).unwrap(), "{\"tool\":\"edit\"}\n");
}

#[test]
fn row_sink_gets_every_row_even_when_no_file_is_written() {
    use std::sync::Arc;
    use std::sync::Mutex;

    struct Collect(Mutex<Vec<String>>);
    impl mixdog_trace::RowSink for Collect {
        fn row(&self, row: &Map<String, Value>, _now_ms: i64) {
            self.0.lock().unwrap().push(mixdog_trace::stringify(&Value::Object(row.clone())));
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let sink = Arc::new(Collect(Mutex::new(Vec::new())));
    let trace = AgentTrace::with_sink(&config(dir.path(), &[("MIXDOG_MODE", "ship")]), Some(sink.clone()));
    assert!(!trace.append(object(&json!({"kind": "a", "sessionId": "s", "ts": 5})), 1));
    assert_eq!(*sink.0.lock().unwrap(), ["{\"kind\":\"a\",\"ts\":5,\"session_id\":\"s\",\"payload\":{}}"]);
    assert!(!dir.path().join("history").join("agent-trace.jsonl").exists());
}
