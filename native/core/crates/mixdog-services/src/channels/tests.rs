use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::tools::{ACTIVATE_TOOL, error_result, text_result};
use super::*;

#[derive(Default)]
struct Echo {
    calls: AtomicUsize,
    gate: Option<Arc<Notify>>,
    soft_error: Mutex<bool>,
}

#[async_trait]
impl ChannelCallHandler for Echo {
    async fn call(&self, name: &str, args: &Value, _c: &ChannelClient) -> Result<Value, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let (Some(gate), Some("slow")) = (&self.gate, args["mode"].as_str()) {
            gate.notified().await;
        }
        if *self.soft_error.lock().unwrap() {
            return Ok(error_result("nope"));
        }
        Ok(text_result(format!("{name}:{}", args["n"])))
    }
}

fn client(token: &str, pid: Option<u32>) -> ChannelClient {
    ChannelClient { token: token.into(), lead_pid: pid }
}

fn req(name: &str, args: Value, call_id: Option<&str>) -> CallRequest {
    CallRequest { name: name.into(), args, call_id: call_id.map(String::from) }
}

fn dispatch(handler: Echo) -> (Arc<CallDispatch>, Arc<Echo>, RunningWork) {
    let handler = Arc::new(handler);
    let work = RunningWork::new();
    (CallDispatch::with_ttl(handler.clone(), work.clone(), Duration::from_secs(60)), handler, work)
}

#[tokio::test]
async fn retried_call_id_runs_once_and_conflicting_payload_is_refused() {
    let (d, h, _) = dispatch(Echo::default());
    let a = d.dispatch(client("t1", Some(7)), req("reply", json!({"n":1}), Some("c1"))).await.unwrap();
    // The same process reconnected under a new token keeps its retry identity.
    let b = d.dispatch(client("t2", Some(7)), req("reply", json!({"n":1}), Some("c1"))).await.unwrap();
    assert_eq!(a, b);
    assert_eq!(h.calls.load(Ordering::SeqCst), 1);
    let conflict = d.dispatch(client("t1", Some(7)), req("reply", json!({"n":2}), Some("c1"))).await;
    assert_eq!(conflict, Err(CallError::CallIdConflict("c1".into())));
    assert_eq!(conflict.unwrap_err().code(), Some("ECALLIDCONFLICT"));
    // Without a callId every call runs.
    d.dispatch(client("t1", None), req("reply", json!({"n":1}), None)).await.unwrap();
    d.dispatch(client("t1", None), req("reply", json!({"n":1}), None)).await.unwrap();
    assert_eq!(h.calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn a_slow_call_never_blocks_another_clients_call_and_counts_as_work() {
    let gate = Arc::new(Notify::new());
    let (d, h, work) = dispatch(Echo { gate: Some(gate.clone()), ..Default::default() });
    let slow = tokio::spawn({
        let d = d.clone();
        async move { d.dispatch(client("a", None), req("reply", json!({"mode":"slow"}), None)).await }
    });
    while h.calls.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    assert_eq!(work.count(), 1);
    d.dispatch(client("b", None), req("reply", json!({"n":1}), None)).await.unwrap();
    gate.notify_one();
    slow.await.unwrap().unwrap();
    assert!(work.is_idle());
}

#[tokio::test]
async fn binding_claims_need_a_named_session_and_release_needs_the_pin() {
    let (d, _, _) = dispatch(Echo::default());
    let c = client("t", None);
    let claim = d.dispatch(c.clone(), req(ACTIVATE_TOOL, json!({"active":true}), None)).await.unwrap();
    assert_eq!(claim["claimSkipped"], true);
    let release = d.dispatch(c.clone(), req(ACTIVATE_TOOL, json!({"active":false,"sessionId":"s1"}), None)).await.unwrap();
    assert_eq!(release["releaseSkipped"], true);
    d.dispatch(c.clone(), req(ACTIVATE_TOOL, json!({"active":true,"sessionId":"s1"}), None)).await.unwrap();
    let off = d.dispatch(c.clone(), req(ACTIVATE_TOOL, json!({"active":false,"sessionId":"s1"}), None)).await.unwrap();
    assert!(off.get("releaseSkipped").is_none());
    let again = d.dispatch(c, req(ACTIVATE_TOOL, json!({"active":false,"sessionId":"s1"}), None)).await.unwrap();
    assert_eq!(again["releaseSkipped"], true);
}
