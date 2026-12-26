//! One request to the statistics server.

use std::sync::Arc;
use std::time::Duration;

use mixdog_ai::transport::Exchange;
use mixdog_ai::transport::HttpSend;
use mixdog_ai::transport::Redirect;
use mixdog_ai::transport::Surface;
use mixdog_ai::transport::TransportKind;
use mixdog_core_api::domain::provider::WireRequest;
use mixdog_rt::Liveness;

/// Well under the time a lease of the ledger lasts.
const TIMEOUT: Duration = Duration::from_secs(20);
/// The published files are some tens of KB.
const MAX_ANSWER: usize = 1024 * 1024;

pub struct Server {
    pub address: String,
    pub http: Arc<dyn HttpSend>,
}

pub struct Answer {
    pub status: u16,
    headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }

    /// The server's clock, in epoch ms.
    pub fn date(&self) -> Option<i64> {
        chrono::DateTime::parse_from_rfc2822(self.header("date")?).ok().map(|at| at.timestamp_millis())
    }

    pub fn retry_after_ms(&self) -> i64 {
        const LONGEST_S: i64 = 86_400;
        self.header("retry-after").and_then(|value| value.trim().parse::<i64>().ok()).map_or(0, |seconds| seconds.clamp(0, LONGEST_S) * 1000)
    }
}

impl Server {
    /// `None` when no whole answer came.
    pub async fn ask(&self, method: &str, path: &str, headers: Vec<(String, String)>, body: Vec<u8>) -> Option<Answer> {
        let request = WireRequest { transport: TransportKind::Http1, method: method.to_owned(), url: format!("{}{path}", self.address), headers, body };
        let exchange = Exchange::new(Liveness::unary(TIMEOUT), Redirect::Error, Surface::FetchSignal);
        let mut response = self.http.send(request, exchange).await.ok()?;
        let mut body = Vec::new();
        while let Some(chunk) = response.body.next().await {
            body.extend_from_slice(&chunk.ok()?);
            if body.len() > MAX_ANSWER {
                return None;
            }
        }
        Some(Answer { status: response.status, headers: response.headers, body })
    }
}
