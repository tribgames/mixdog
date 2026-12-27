//! A connection that ends is reported to the core once (`CoreHandle::connection_closed`), whichever way it ended.

use mixdog_core_api::ids::ConnectionId;
use mixdog_protocol::Origin;

use super::Rig;

#[tokio::test]
async fn each_connection_is_reported_closed_once_when_its_handle_drops() {
    let rig = Rig::new();
    let (a, b) = (rig.connect(1, Origin::Local), rig.connect(2, Origin::Local));
    assert!(rig.core.mock.closed_connections().is_empty(), "open connections are not reported");
    drop(a);
    assert_eq!(rig.core.mock.closed_connections(), vec![ConnectionId(1)]);
    drop(b);
    assert_eq!(rig.core.mock.closed_connections(), vec![ConnectionId(1), ConnectionId(2)]);
}
