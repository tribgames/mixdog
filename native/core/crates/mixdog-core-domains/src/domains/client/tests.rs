use std::sync::Mutex;

use mixdog_core_api::ids::ConnectionId;
use serde_json::json;

use super::*;
use mixdog_core_base::support::testing::request;

#[derive(Default)]
struct Recorder {
    inputs: Mutex<Vec<i64>>,
    lines: Mutex<Vec<String>>,
    draft_syncs: Mutex<Vec<Vec<String>>>,
}

impl AppInputSink for Recorder {
    fn note_user_input(&self, at_ms: i64) {
        self.inputs.lock().unwrap().push(at_ms);
    }
}

impl PerfSink for Recorder {
    fn line(&self, line: &str) {
        self.lines.lock().unwrap().push(line.to_owned());
    }
}

impl DraftRouteSink for Recorder {
    fn sync_providers(&self, providers: &[String]) {
        self.draft_syncs.lock().unwrap().push(providers.to_vec());
    }
}

fn rig() -> (Arc<ClientService>, Arc<Recorder>) {
    let recorder = Arc::new(Recorder::default());
    (ClientService::new(recorder.clone(), recorder.clone(), recorder.clone()), recorder)
}

fn send(service: &ClientService, method: &'static str, params: Value) -> Admit {
    service.notify(Method(method), params, ConnectionId(1))
}

fn send_from(service: &ClientService, method: &'static str, params: Value, connection: u64) -> Admit {
    service.notify(Method(method), params, ConnectionId(connection))
}

#[test]
fn activity_reaches_the_heartbeat_and_perf_lines_reach_the_sink() {
    let (service, recorder) = rig();
    assert!(matches!(send(&service, "client/activity", json!({ "at": 1_793_306_570_000i64 })), Admit::Accepted));
    assert!(matches!(send(&service, "client/perfLog", json!({ "line": "boot 120ms" })), Admit::Accepted));
    assert_eq!(*recorder.inputs.lock().unwrap(), vec![1_793_306_570_000]);
    assert_eq!(*recorder.lines.lock().unwrap(), vec!["boot 120ms".to_owned()]);
}

#[test]
fn a_time_that_is_not_positive_and_params_that_do_not_decode_are_dropped() {
    let (service, recorder) = rig();
    for params in [json!({ "at": 0 }), json!({ "at": -5 }), json!({ "at": "now" }), json!({}), json!(null)] {
        assert!(matches!(send(&service, "client/activity", params), Admit::Accepted));
    }
    assert!(matches!(send(&service, "client/perfLog", json!({ "line": 5 })), Admit::Accepted));
    assert!(recorder.inputs.lock().unwrap().is_empty());
    assert!(recorder.lines.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_namespace_has_no_requests() {
    let (service, _) = rig();
    assert!(matches!(service.call(request("client/activity", json!({ "at": 1 }), None)).await, Err(CoreError::InvalidParams { .. })));
}

#[test]
fn draft_route_tracks_per_connection_demand_and_releases_on_disconnect() {
    let (service, recorder) = rig();

    // Connection 1 demands `acp-antigravity`; non-empty notifications always forward (idempotent in `warm_standby`)
    // so a consumed or pre-ready standby is warmed when a client selects the provider again.
    assert!(matches!(send_from(&service, "client/draftRoute", json!({ "providers": [" acp-antigravity ", ""] }), 1), Admit::Accepted));
    assert_eq!(*recorder.draft_syncs.lock().unwrap(), vec![vec!["acp-antigravity".to_owned()]]);

    // Connection 2 also demands `acp-antigravity`: non-empty update still forwards so a consumed standby warms.
    assert!(matches!(send_from(&service, "client/draftRoute", json!({ "providers": ["acp-antigravity"] }), 2), Admit::Accepted));
    assert_eq!(*recorder.draft_syncs.lock().unwrap(), vec![vec!["acp-antigravity".to_owned()], vec!["acp-antigravity".to_owned()]]);

    // Disconnecting connection 1 keeps demand alive because connection 2 still holds it (no extra sync).
    service.connection_closed(ConnectionId(1));
    assert_eq!(recorder.draft_syncs.lock().unwrap().len(), 2);

    // Disconnecting connection 2 drops the last demand and syncs empty set to release standby.
    service.connection_closed(ConnectionId(2));
    assert_eq!(*recorder.draft_syncs.lock().unwrap(), vec![vec!["acp-antigravity".to_owned()], vec!["acp-antigravity".to_owned()], Vec::<String>::new()]);

    // Repeated empty update, disconnecting an unknown connection, or malformed params are no-ops.
    assert!(matches!(send_from(&service, "client/draftRoute", json!({ "providers": [] }), 3), Admit::Accepted));
    service.connection_closed(ConnectionId(99));
    assert!(matches!(send_from(&service, "client/draftRoute", json!({ "providers": 123 }), 3), Admit::Accepted));
    assert_eq!(recorder.draft_syncs.lock().unwrap().len(), 3);
}
