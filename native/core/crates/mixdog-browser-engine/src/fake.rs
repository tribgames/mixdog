//! A scripted host for the tests of the engine: it answers `host/browser/*` calls in a fixed order, and pushes the facts, events and
//! user-input notes a real host would send between them. Two ways to build one: [`FakeHost::scripted`] from [`Expect`] rows, and
//! [`FakeHost::from_transcript_str`] from a JSONL transcript. Test support only (`cfg(any(test, feature = "test-support"))`).
//!
//! A call that is not the next expected one is answered `Failed` and recorded; [`FakeHost::finish`] reports it, so a test that
//! swallowed the failure still fails. The exception is the sign-in and turn hooks (`host/browser/signIn`, `host/browser/turn`): they are
//! asked around every command and turn, and one the script does not mention is answered with an empty result (a host with no
//! sign-in state).
//!
//! Transcript rows, one JSON object per line (blank lines are skipped):
//! - `{"method": "host/browser/...", "params": {..}?, "result": .., "t": ms?}`: the next call, with `params` matched as a subset
//!   (`t`: the time the recorded host answered it, which is the engine's clock from then on);
//! - `{"method": "...", "params": {..}?, "error": {"code": -32011, "message": "", "data": ..}}`: the same, failing;
//! - `{"push": "events" | "facts" | "userInput", "params": {..}}`: a notification delivered to the sink right before the next
//!   call's answer.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_app_protocol_host::v2::browser_engine::HostBrowserEventsParams;
use mixdog_app_protocol_host::v2::browser_engine::HostBrowserPageFactsParams;
use mixdog_app_protocol_host::v2::browser_engine::HostBrowserUserInputParams;
use mixdog_rt::CancellationToken;
use serde_json::Value;
use serde_json::json;

use crate::error::HostCallError;
use crate::port::EngineSink;
use crate::port::HostWire;

/// The engine's clock while it replays a recording: the time its host answered the call last made (`t` of the row), `0` when no
/// recording is replayed (the engine reads the clock of the machine). A recording's downloads carry the host's times of the day it was
/// made, which the clock of the day it is replayed on would put before every page the replay meets.
pub static REPLAY_NOW_MS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// The questions the engine asks the host around every command and every turn, which a script that does not mention them leaves
/// unanswered.
const HOOKS: [&str; 2] = ["host/browser/signIn", "host/browser/turn"];

/// A notification the host sends.
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::large_enum_variant,
    reason = "The fake forwards canonical host DTOs by value; preserve its public constructors without adding a boxed page-facts payload"
)]
pub enum Push {
    Events(HostBrowserEventsParams),
    Facts(HostBrowserPageFactsParams),
    UserInput(HostBrowserUserInputParams),
}

/// One scripted call: the wire name, optionally a subset the params must contain, the answer, and what is pushed before it.
#[derive(Debug, Clone)]
pub struct Expect {
    method: String,
    params: Option<Value>,
    answer: Result<Value, HostCallError>,
    pushes: Vec<Push>,
    /// When the recording's host answered it (epoch milliseconds): the clock of the engine's replay from then on.
    at: Option<i64>,
}

impl Expect {
    pub fn ok(method: &str, result: Value) -> Self {
        Self { method: method.to_string(), params: None, answer: Ok(result), pushes: Vec::new(), at: None }
    }

    pub fn err(method: &str, error: HostCallError) -> Self {
        Self { method: method.to_string(), params: None, answer: Err(error), pushes: Vec::new(), at: None }
    }

    /// The call's params must contain this (every key of an object, every element of an array position, equal scalars).
    pub fn with_params(mut self, params: Value) -> Self {
        self.params = Some(params);
        self
    }

    /// Delivered to the sink, in order, right before this call is answered.
    pub fn push(mut self, push: Push) -> Self {
        self.pushes.push(push);
        self
    }
}

/// One call the fake host received.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub method: String,
    pub params: Value,
}

#[derive(Default)]
struct State {
    expected: VecDeque<Expect>,
    calls: Vec<Call>,
    notifications: Vec<Call>,
    mismatches: Vec<String>,
}

/// The scripted host. It is a [`HostWire`], so it is a `BrowserHost` too.
pub struct FakeHost {
    state: Mutex<State>,
    sink: Mutex<Option<Arc<dyn EngineSink>>>,
}

fn contains(actual: &Value, wanted: &Value) -> bool {
    match (actual, wanted) {
        (Value::Object(actual), Value::Object(wanted)) => wanted.iter().all(|(key, wanted)| actual.get(key).is_some_and(|actual| contains(actual, wanted))),
        (Value::Array(actual), Value::Array(wanted)) => {
            actual.len() == wanted.len() && actual.iter().zip(wanted).all(|(actual, wanted)| contains(actual, wanted))
        }
        // A number is the same number whether the engine wrote it as `1.0` or the recording (a host that parsed the wire) as `1`.
        (Value::Number(actual), Value::Number(wanted)) => actual == wanted || actual.as_f64() == wanted.as_f64(),
        (actual, wanted) => actual == wanted,
    }
}

impl FakeHost {
    pub fn scripted(expected: Vec<Expect>) -> Self {
        Self { state: Mutex::new(State { expected: expected.into(), ..State::default() }), sink: Mutex::new(None) }
    }

    /// A host that replays a JSONL transcript (rows described in the module doc).
    pub fn from_transcript_str(text: &str) -> Result<Self, String> {
        let mut expected = Vec::new();
        let mut pushes = Vec::new();
        for (index, line) in text.lines().enumerate().filter(|(_, line)| !line.trim().is_empty()) {
            let row: Value = serde_json::from_str(line).map_err(|error| format!("line {}: {error}", index + 1))?;
            let params = row.get("params").cloned();
            if let Some(kind) = row.get("push").and_then(Value::as_str) {
                let params = params.ok_or_else(|| format!("line {}: a push has no params", index + 1))?;
                let bad = |error: serde_json::Error| format!("line {}: {error}", index + 1);
                pushes.push(match kind {
                    "events" => Push::Events(serde_json::from_value(params).map_err(bad)?),
                    "facts" => Push::Facts(serde_json::from_value(params).map_err(bad)?),
                    "userInput" => Push::UserInput(serde_json::from_value(params).map_err(bad)?),
                    other => return Err(format!("line {}: unknown push {other:?}", index + 1)),
                });
                continue;
            }
            let method = row.get("method").and_then(Value::as_str).ok_or_else(|| format!("line {}: no method", index + 1))?;
            let answer = match (row.get("result"), row.get("error")) {
                (Some(result), None) => Ok(result.clone()),
                (None, Some(error)) => {
                    let code = error.get("code").and_then(Value::as_i64).ok_or_else(|| format!("line {}: the error has no code", index + 1))?;
                    let message = error.get("message").and_then(Value::as_str).unwrap_or_default();
                    Err(HostCallError::from_rpc(code, message, error.get("data")))
                }
                _ => return Err(format!("line {}: a call row has exactly one of result and error", index + 1)),
            };
            expected.push(Expect { method: method.to_string(), params, answer, pushes: std::mem::take(&mut pushes), at: row.get("t").and_then(Value::as_i64) });
        }
        if !pushes.is_empty() {
            return Err("a push follows the last call".to_string());
        }
        Ok(Self::scripted(expected))
    }

    /// The sink the pushes are delivered to.
    pub fn attach_sink(&self, sink: Arc<dyn EngineSink>) {
        *self.sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(sink);
    }

    /// Every call received, in order.
    pub fn calls(&self) -> Vec<Call> {
        self.state().calls.clone()
    }

    /// Every notification the engine sent the host (lease releases), in order.
    pub fn notifications(&self) -> Vec<Call> {
        self.state().notifications.clone()
    }

    /// `Ok` when every scripted call was made, in order, and none was unexpected.
    pub fn finish(&self) -> Result<(), String> {
        let state = self.state();
        if let Some(first) = state.mismatches.first() {
            return Err(first.clone());
        }
        match state.expected.front() {
            Some(left) => Err(format!("{} scripted call(s) never made, the next {}", state.expected.len(), left.method)),
            None => Ok(()),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn deliver(&self, pushes: &[Push]) {
        let sink = self.sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        let Some(sink) = sink else { return };
        for push in pushes {
            match push {
                Push::Events(params) => sink.events(params.clone()),
                Push::Facts(params) => sink.facts(params.clone()),
                Push::UserInput(params) => sink.user_input(params.clone()),
            }
        }
    }
}

#[async_trait]
impl HostWire for FakeHost {
    async fn call(&self, method: &'static str, params: Value, cancel: &CancellationToken) -> Result<Value, HostCallError> {
        if cancel.is_cancelled() {
            return Err(HostCallError::Cancelled);
        }
        let (answer, pushes) = {
            let mut state = self.state();
            state.calls.push(Call { method: method.to_string(), params: params.clone() });
            if HOOKS.contains(&method) && state.expected.front().is_none_or(|next| next.method != method) {
                return Ok(json!({}));
            }
            let problem = match state.expected.front() {
                None => Some(format!("{method}: no call is scripted")),
                Some(next) if next.method != method => Some(format!("{method}: the script expects {}", next.method)),
                Some(next) if next.params.as_ref().is_some_and(|wanted| !contains(&params, wanted)) => {
                    Some(format!("{method}: the params do not hold what the script expects"))
                }
                Some(_) => None,
            };
            match problem {
                Some(problem) => {
                    state.mismatches.push(problem.clone());
                    (Err(HostCallError::Failed { message: problem }), Vec::new())
                }
                None => {
                    let next = state.expected.pop_front().expect("checked above");
                    if let Some(at) = next.at {
                        REPLAY_NOW_MS.store(at, std::sync::atomic::Ordering::Relaxed);
                    }
                    (next.answer, next.pushes)
                }
            }
        };
        self.deliver(&pushes);
        answer
    }

    fn notify(&self, method: &'static str, params: Value) -> Result<(), HostCallError> {
        self.state().notifications.push(Call { method: method.to_string(), params });
        Ok(())
    }
}

/// The wire form of a page's facts with every required field, for a test that needs a page: `pageId`, `seq` and the document
/// `<pageId>:1` on `https://a.test/`.
pub fn page_facts(page_id: &str, seq: u64) -> Value {
    json!({
        "pageId": page_id, "seq": seq, "documentId": format!("{page_id}:1"), "url": "https://a.test/", "title": "",
        "loading": false, "mainFrameLoading": false, "alive": true, "crashed": false, "background": false, "visible": true,
        "zoom": 1.0, "childSessions": [], "openedPopups": []
    })
}
