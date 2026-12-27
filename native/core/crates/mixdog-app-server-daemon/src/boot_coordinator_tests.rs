//! A client's handshake starts goal recovery and the quota resumption, and later clients do not start them again.

use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_core_goal::goal::recovery::RecoverySummary;
use serde_json::Value;

use crate::boot_coordinator::BootCoordinator;
use crate::boot_coordinator::BootHook;
use crate::boot_coordinator::BootSteps;

type Trace = Arc<Mutex<Vec<String>>>;

fn push(trace: &Trace, line: impl Into<String>) {
    trace.lock().unwrap().push(line.into());
}

/// The steps of the lane, counted.
struct Counting(Trace);

#[async_trait]
impl BootSteps for Counting {
    async fn recover_goals(&self) -> Result<RecoverySummary, String> {
        push(&self.0, "recover");
        Ok(RecoverySummary::default())
    }

    fn start_quota_resume(&self) -> Result<(), String> {
        push(&self.0, "quota-start");
        Ok(())
    }
}

/// One connection of the real app server over the mock core, as the transport would hand it in.
struct Wire {
    handle: mixdog_app_server::ConnectionHandle,
    wire: Arc<mixdog_core_api::mock::MockConnection>,
}

impl Wire {
    fn request(&self, id: i64, method: &str, params: Value) {
        let message = serde_json::from_value(serde_json::json!({ "id": id, "method": method, "params": params })).expect("a request");
        let _ = self.handle.on_message(message);
    }

    fn initialize(&self, kind: &str) {
        self.request(
            0,
            "initialize",
            serde_json::json!({
                "clientInfo": { "name": "test", "version": mixdog_rt::app_version(), "kind": kind },
                "capabilities": {},
            }),
        );
    }

    /// Waits until the response of request `id` is written.
    async fn response(&self, id: i64) {
        for _ in 0..5_000 {
            for written in self.wire.drain() {
                let frame: Value = serde_json::from_slice(&written.frame).unwrap_or(Value::Null);
                if frame["id"] == serde_json::json!(id) {
                    assert!(frame.get("result").is_some(), "request {id} failed: {frame}");
                    return;
                }
            }
            pause().await;
        }
        panic!("no response to {id}");
    }
}

async fn pause() {
    tokio::task::yield_now().await;
    mixdog_rt::time::sleep(std::time::Duration::from_millis(1)).await;
}

/// Lets the spawned request tasks and the lane run to their end.
async fn quiesce(coordinator: &BootCoordinator) {
    for _ in 0..20 {
        pause().await;
    }
    coordinator.settled().await;
}

#[tokio::test(start_paused = true)]
async fn a_handshake_starts_goal_recovery_and_quota_resumption_exactly_once() {
    use mixdog_core_api::ids::ConnectionId;
    use mixdog_core_api::mock::MockConnection;
    use mixdog_core_api::mock::MockCore;
    use mixdog_core_api::mock::MockLimits;

    mixdog_rt::testing::tokens();
    let outgoing = mixdog_app_server::Outgoing::new();
    let trace: Trace = Arc::default();
    let coordinator = BootCoordinator::new(Arc::new(Counting(trace.clone())), Arc::new(|_: &str| {}));
    assert!(outgoing.set_client_hook(Arc::new(BootHook(coordinator.clone()))).is_ok());
    let server = mixdog_app_server::AppServer::new(
        Arc::new(MockCore::new(&[], MockLimits::default())),
        outgoing,
        Arc::new(|_| Some(mixdog_protocol::Origin::Local)),
        crate::server::server_config(mixdog_app_protocol::limits::Limits::default(), Default::default()),
    )
    .expect("the default limits are valid");
    let connect = async |id: u64| {
        let wire = Arc::new(MockConnection::new(ConnectionId(id), MockLimits::default()));
        let client = Wire { handle: server.open(ConnectionId(id), wire.clone()), wire };
        client.initialize("cli");
        client.response(0).await;
        client
    };
    let _first = connect(1).await;
    for _ in 0..5_000 {
        if trace.lock().unwrap().len() == 2 {
            break;
        }
        pause().await;
    }
    quiesce(&coordinator).await;
    assert_eq!(*trace.lock().unwrap(), ["recover", "quota-start"]);

    let _second = connect(2).await;
    quiesce(&coordinator).await;
    assert_eq!(*trace.lock().unwrap(), ["recover", "quota-start"], "once, however many clients arrive");
}
