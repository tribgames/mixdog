//! What the trace writer records for tool failures, cache breaks, watchdog aborts and concurrent flushes, with every
//! input written inline.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test fixture I/O; the flushers run on plain threads")]

use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::Duration;

use mixdog_trace as t;
use mixdog_trace::AgentTrace;
use mixdog_trace::TraceConfig;
use mixdog_trace::flush_probe;
use serde_json::Value;
use serde_json::json;

fn object(value: Value) -> serde_json::Map<String, Value> {
    value.as_object().unwrap().clone()
}

#[test]
fn the_trace_and_failure_files_never_hold_a_credential() {
    let dir = tempfile::tempdir().unwrap();
    let (trace_path, failures_path) = (dir.path().join("trace.jsonl"), dir.path().join("failures.jsonl"));
    let env: BTreeMap<&str, String> = [
        ("MIXDOG_AGENT_TRACE_PATH", trace_path.to_string_lossy().into_owned()),
        ("MIXDOG_TOOL_FAILURE_LOG_PATH", failures_path.to_string_lossy().into_owned()),
    ]
    .into_iter()
    .collect();
    let trace = AgentTrace::new(&TraceConfig::from_env(dir.path(), &|name| env.get(name).cloned(), false));
    let command = "curl -H 'Authorization: Bearer tok-abc' --password hunter2 -p sekret https://user:pw-xyz@host/x?token=qq9";
    let failing = object(json!({
        "sessionId": "s", "iteration": 1, "toolName": "shell", "resultKind": "error",
        "toolArgs": {"command": command, "api_key": "key-777"},
        "resultText": format!("[shell-run-failed] {command}"),
    }));
    trace.tool(&failing, 1000);
    // A session closed under a running call is traced but is not a failure worth auditing.
    let cancelled = object(json!({
        "sessionId": "s", "iteration": 2, "toolName": "read", "resultKind": "error",
        "resultText": "Session \"s\" closed: aborted during call",
    }));
    trace.tool(&cancelled, 1001);
    assert!(trace.flush(1002).is_empty());
    let traced = fs::read_to_string(&trace_path).unwrap();
    let failed = fs::read_to_string(&failures_path).unwrap();
    for secret in ["tok-abc", "hunter2", "sekret", "pw-xyz", "qq9", "key-777"] {
        assert!(!traced.contains(secret), "{secret} reached the trace: {traced}");
        assert!(!failed.contains(secret), "{secret} reached the failure log: {failed}");
    }
    assert!(traced.contains("[redacted]") && failed.contains("[redacted]"));
    assert_eq!(traced.lines().count(), 2, "both calls are traced");
    assert_eq!(failed.lines().count(), 1, "only the real failure is audited");
    let row: Value = serde_json::from_str(failed.lines().next().unwrap()).unwrap();
    assert_eq!(row["category"], "command-exit");
}

fn abort_trace(context: Value, now: i64) -> Option<(Value, Value)> {
    let abort = t::watchdog_abort_records(&object(context), now)?;
    Some((Value::Object(t::build_row(&abort.trace, now)), abort.failure))
}

#[test]
fn a_first_output_abort_is_measured_from_the_model_request() {
    let (_, failure) = abort_trace(
        json!({
            "sessionId": "s", "error": {"message": "agent first semantic response stale (45000ms)"},
            "snapshot": {"waitingForFirstSemantic": true, "modelRequestStartedAt": 2000, "askStartedAt": 1000, "lastProgressAt": 3000},
            "policy": {"idleStaleMs": 1},
        }),
        10_000,
    )
    .unwrap();
    assert_eq!(failure["window"], "first_output");
    assert_eq!(failure["form"], "first_semantic");
    assert_eq!(failure["compared_field"], "model_request_started_at");
    assert_eq!(failure["elapsed_ms"], 8000);
}

/// Failure deadline of every wait: nothing in a passing run waits for it.
const DEADLINE: Duration = Duration::from_secs(60);

enum Event {
    Blocked,
    Writing(String),
}

/// Holds the first flush at its write until the test releases it; reports every write and every flush that waits.
struct Probe {
    events: Mutex<mpsc::Sender<Event>>,
    release: Mutex<mpsc::Receiver<()>>,
    held_first: AtomicBool,
}

impl flush_probe::Probe for Probe {
    fn blocked(&self) {
        self.events.lock().unwrap().send(Event::Blocked).unwrap();
    }

    fn writing(&self, chunk: &str) {
        self.events.lock().unwrap().send(Event::Writing(chunk.to_owned())).unwrap();
        if !self.held_first.swap(true, Ordering::SeqCst) {
            self.release.lock().unwrap().recv_timeout(DEADLINE).expect("the test did not release the first flush from its write");
        }
    }
}

#[test]
fn a_flush_started_while_another_writes_waits_and_keeps_the_rows_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trace").join("agent-trace.jsonl");
    let env: BTreeMap<String, String> =
        [("MIXDOG_DIAGNOSTICS", "1"), ("MIXDOG_AGENT_TRACE_PATH", path.to_str().unwrap())].into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    let trace = AgentTrace::new(&TraceConfig::from_env(dir.path(), &|name| env.get(name).cloned(), false));
    let (events, seen) = mpsc::channel();
    let (release, released) = mpsc::channel();
    flush_probe::install(&path, Arc::new(Probe { events: Mutex::new(events), release: Mutex::new(released), held_first: AtomicBool::new(false) }));
    let now = 1_700_000_000_000;
    let row = |n: i64| object(json!({"kind": "r", "ts": n, "sessionId": "s"}));
    let line = |n: i64| format!("{{\"kind\":\"r\",\"ts\":{n},\"session_id\":\"s\",\"payload\":{{}}}}");
    let next = || seen.recv_timeout(DEADLINE).expect("no flush reached its write or its wait for the first flush");
    std::thread::scope(|scope| {
        // Owned here: a failed assertion drops it, which frees the held flush instead of leaving the scope waiting for it.
        let release = release;
        trace.append(&row(1), now);
        let first = scope.spawn(|| trace.flush(now));
        let Event::Writing(chunk) = next() else { panic!("the first flush did not write first") };
        assert_eq!(chunk.lines().collect::<Vec<_>>(), [line(1)], "the first write holds only the row queued before it");
        trace.append(&row(2), now);
        trace.append(&row(3), now);
        let second = scope.spawn(|| trace.flush(now));
        assert!(matches!(next(), Event::Blocked), "a second flush wrote while the first held its write");
        release.send(()).unwrap();
        let Event::Writing(chunk) = next() else { panic!("the second flush did not write after the first") };
        assert_eq!(chunk.lines().collect::<Vec<_>>(), [line(2), line(3)], "the rows queued meanwhile follow, in order");
        assert!(first.join().unwrap().is_empty());
        assert!(second.join().unwrap().is_empty());
    });
    let written = fs::read_to_string(&path).unwrap();
    assert_eq!(written.lines().collect::<Vec<_>>(), [line(1), line(2), line(3)]);
}
