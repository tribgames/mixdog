//! Call sites whose request is never answered: each gives up when the window its exchange names has passed (time is
//! paused, nothing waits) and reports it the way its caller reads it.

use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_ai::registry::vertex_metadata::probe_project;
use mixdog_ai::transport::Exchange;
use mixdog_ai::transport::HttpResponse;
use mixdog_ai::transport::HttpSend;
use mixdog_ai::transport::link::deadline_error;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::WireRequest;

/// A transport whose every request outlives its exchange's window; it remembers the windows it was given.
#[derive(Default)]
struct Unanswered {
    windows: Mutex<Vec<Duration>>,
}

#[async_trait]
impl HttpSend for Unanswered {
    async fn send(&self, _request: WireRequest, exchange: Exchange) -> Result<HttpResponse, ProviderError> {
        let expired = exchange.liveness.bound_head(std::future::pending::<()>()).await.expect_err("never answered");
        self.windows.lock().unwrap().push(expired.after);
        Err(deadline_error(expired, DeliveryState::Ambiguous, exchange.surface))
    }
}

#[tokio::test(start_paused = true)]
async fn a_metadata_server_that_does_not_answer_within_a_second_is_no_server() {
    let transport = Arc::new(Unanswered::default());
    let http: Arc<dyn HttpSend> = transport.clone();
    assert_eq!(probe_project(&http).await, None);
    assert_eq!(*transport.windows.lock().unwrap(), [Duration::from_secs(1)]);
}
