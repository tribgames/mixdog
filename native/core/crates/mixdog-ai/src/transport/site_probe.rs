//! Test support for the call-site layer: a production call site driven through a transport whose every request outlives
//! its exchange's timer, and the checks of what it did against `golden/connect_errors.json` `sites` (the real Node
//! function of the same site, recorded by `connect-errors/record.mjs --only sites`).
//!
//! The transport expires the request with the exchange the site chose, through the same [`deadline_error`] the link
//! uses, so the class (`Surface`), the window and the label each site picks are what the check reads. Time is paused
//! (`#[tokio::test(start_paused = true)]`): nothing waits.

use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::WireRequest;

use super::link::Exchange;
use super::link::HttpResponse;
use super::link::HttpSend;
use super::link::deadline_error;

/// What one expired request told the transport.
#[derive(Clone, Debug)]
pub(crate) struct Seen {
    /// The error text the link gives that exchange.
    pub text: String,
    /// The window the exchange gave the request.
    pub after: Duration,
}

#[derive(Default)]
pub(crate) struct TimingOut {
    seen: Mutex<Vec<Seen>>,
}

impl TimingOut {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

#[async_trait]
impl HttpSend for TimingOut {
    async fn send(&self, _request: WireRequest, exchange: Exchange) -> Result<HttpResponse, ProviderError> {
        let expired = exchange.liveness.bound_head(std::future::pending::<()>()).await.expect_err("the request is never answered");
        let error = deadline_error(expired, DeliveryState::Ambiguous, exchange.surface);
        self.seen.lock().unwrap().push(Seen { text: error.message.clone(), after: expired.after });
        Err(error)
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::keepalive::TransportKind;

    use super::*;
    use crate::transport::deadlines::CURSOR_RUN;

    /// The Cursor stream's connect timer (`cursorConnect`): a request whose head never comes ends 30 s in, as the stream
    /// being aborted, not as a timeout.
    #[tokio::test(start_paused = true)]
    async fn a_cursor_stream_whose_head_never_comes_ends_at_thirty_seconds_as_aborted() {
        let transport = TimingOut::new();
        let request = WireRequest {
            transport: TransportKind::Http2,
            method: "POST".into(),
            url: "https://api2.cursor.sh/run".into(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        let error = transport.send(request, CURSOR_RUN).await.err().expect("never answers");
        let seen = transport.seen();
        assert_eq!(seen[0].after, Duration::from_secs(30));
        assert_eq!((seen[0].text.as_str(), error.message.as_str()), ("Cursor stream was aborted", "Cursor stream was aborted"));
    }
}
