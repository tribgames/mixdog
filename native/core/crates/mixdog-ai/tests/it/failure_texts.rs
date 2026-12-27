//! The text of a failed exchange as the caller's kind of call words it: what a refused connection reads as on each
//! surface, while the fault stays typed.

use std::time::Duration;

use mixdog_ai::transport::Exchange;
use mixdog_ai::transport::HttpSend;
use mixdog_ai::transport::Redirect;
use mixdog_ai::transport::ReqwestLink;
use mixdog_ai::transport::Surface;
use mixdog_core_api::domain::keepalive::KeepaliveSchedule;
use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::TransportFault;
use mixdog_core_api::domain::provider::WireRequest;
use mixdog_rt::Liveness;
use tokio::net::TcpListener;

async fn refused(surface: Surface, url: String) -> ProviderError {
    let link = ReqwestLink::new(&KeepaliveSchedule::SPEC, false).unwrap();
    let exchange = Exchange::new(Liveness::unary(Duration::from_secs(60)), Redirect::Follow, surface);
    link.send(WireRequest { transport: TransportKind::Http1, method: "GET".into(), url, headers: Vec::new(), body: Vec::new() }, exchange)
        .await
        .err()
        .expect("nothing listens there")
}

#[tokio::test]
async fn a_refused_connection_is_a_typed_connect_fault_worded_for_the_surface() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    drop(listener);
    let (fetch, sdk) = tokio::join!(refused(Surface::Fetch, url.clone()), refused(Surface::Sdk, url));
    for error in [&fetch, &sdk] {
        assert!(matches!(error.transport, Some(TransportFault::Connect { .. })), "{error:?}");
    }
    assert_eq!(fetch.message, "fetch failed");
    assert_eq!(sdk.message, "Connection error.");
}
