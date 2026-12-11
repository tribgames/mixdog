//! The production [`PublicFetch`] of the media downloads: the guarded, no-redirect GET of the web
//! tools ([`PublicGet`]) over the daemon's single `RoutedClients`, with Node's wording for a
//! refused address and the abort message for a cancelled request.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_ai::netproxy::RoutedClients;
use mixdog_tools::web::PublicError;
use mixdog_tools::web::PublicGet;
use mixdog_tools::web::PublicReply;
use mixdog_tools::web::WebLanes;
use tokio_util::sync::CancellationToken;

use super::adapter_http::http_failure_from_diagnosis;
use super::download::AdapterError;
use super::download::PublicFetch;
use super::download::PublicResponse;

pub struct RoutedPublicFetch {
    get: PublicGet,
}

impl RoutedPublicFetch {
    /// `clients` is the daemon's one `RoutedClients`; `lanes` the web tools' (its `dns` lane runs
    /// the guard's name lookups).
    pub fn new(clients: Arc<RoutedClients>, lanes: WebLanes) -> Self {
        Self { get: PublicGet::new(clients, lanes) }
    }
}

/// Maps failures of the guarded GET to [`AdapterError`]: URL/SSRF guard refusals and resolver
/// errors keep Node's wording, while transport/body failures carry the secret-free diagnosis and
/// `MEDIA_*` code from [`http_failure_from_diagnosis`].
fn adapter_error(error: PublicError) -> AdapterError {
    match error {
        PublicError::InvalidUrl => AdapterError {
            message: "Invalid URL".to_owned(),
            code: Some("ERR_INVALID_URL".to_owned()),
            status: None,
            usage: None,
            resets_at: None,
            refusal: None,
            wait: None,
        },
        PublicError::Refused(words) => AdapterError::plain(words),
        PublicError::Client(_) => AdapterError {
            message: "Could not build HTTP client".to_owned(),
            code: Some("MEDIA_CLIENT_ERROR".to_owned()),
            status: None,
            usage: None,
            resets_at: None,
            refusal: None,
            wait: None,
        },
        PublicError::Lookup { code, host } => AdapterError {
            message: format!("getaddrinfo {code} {host}"),
            code: Some("MEDIA_DNS_ERROR".to_owned()),
            status: None,
            usage: None,
            resets_at: None,
            refusal: None,
            wait: None,
        },
        PublicError::FetchFailed(diagnosis) | PublicError::Terminated(diagnosis) => AdapterError::from_http(http_failure_from_diagnosis(diagnosis)),
    }
}

struct Reply(PublicReply);

#[async_trait]
impl PublicResponse for Reply {
    fn status(&self) -> u16 {
        self.0.status()
    }

    fn header(&self, name: &str) -> Option<String> {
        self.0.header(name)
    }

    fn has_body(&self) -> bool {
        self.0.has_body()
    }

    async fn chunk(&mut self) -> Result<Option<Vec<u8>>, AdapterError> {
        self.0.chunk().await.map_err(adapter_error)
    }
}

#[async_trait]
impl PublicFetch for RoutedPublicFetch {
    async fn get(&self, url: &str, headers: &[(String, String)], cancel: &CancellationToken) -> Result<Box<dyn PublicResponse>, AdapterError> {
        let reply = tokio::select! {
            () = cancel.cancelled() => return Err(AdapterError {
                message: "This operation was aborted".to_owned(),
                code: Some("MEDIA_CANCELED".to_owned()),
                status: None,
                usage: None,
                resets_at: None,
                refusal: None,
                wait: None,
            }),
            reply = self.get.get(url, headers) => reply.map_err(adapter_error)?,
        };
        Ok(Box::new(Reply(reply)))
    }
}

#[cfg(test)]
mod tests {
    use mixdog_ai::netproxy::NetworkProxy;
    use mixdog_ai::netproxy::ProcessEnv;
    use mixdog_ai::netproxy::SystemProxy;
    use mixdog_ai::transport::fault::{ReqwestDiagnosis, ReqwestErrorKind};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::super::download::{Limits, download_public_media};
    use super::*;

    fn fetch() -> RoutedPublicFetch {
        let tokens = mixdog_rt::testing::tokens();
        let lanes = WebLanes { extract: tokens.cpu_interactive, dns: tokens.interactive_io };
        let policy = NetworkProxy::new(Arc::new(ProcessEnv), SystemProxy::default());
        RoutedPublicFetch::new(Arc::new(RoutedClients::new(policy, |_| reqwest::Client::builder().build())), lanes)
    }

    fn loopback_fetch() -> RoutedPublicFetch {
        let tokens = mixdog_rt::testing::tokens();
        let lanes = WebLanes { extract: tokens.cpu_interactive, dns: tokens.interactive_io };
        let policy = NetworkProxy::new(Arc::new(ProcessEnv), SystemProxy::default());
        let clients = Arc::new(RoutedClients::new(policy, |_| reqwest::Client::builder().no_proxy().build()));
        RoutedPublicFetch { get: PublicGet::loopback_for_test(clients, lanes) }
    }

    #[tokio::test]
    async fn a_refused_address_is_the_adapters_error_in_nodes_words() {
        let fetch = fetch();
        let cancel = CancellationToken::new();
        let cases = [
            ("not a url", "Invalid URL", Some("ERR_INVALID_URL")),
            ("ftp://example.com/a", "Blocked non-HTTP protocol: ftp:", None),
            ("http://10.0.0.1/a", "Blocked request to private address: 10.0.0.1", None),
            ("http://u:p@example.com/", "Blocked URL with userinfo credentials: example.com", None),
            ("http://[::ffff:7f00:1]/", "Blocked request to private address: 127.0.0.1", None),
        ];
        for (url, message, code) in cases {
            let error = fetch.get(url, &[], &cancel).await.err().unwrap();
            assert_eq!((error.message.as_str(), error.code.as_deref(), error.status), (message, code, None), "{url}");
        }
    }

    #[test]
    fn a_failed_name_lookup_reads_as_nodes_media_path() {
        // The guard's own words when the name has no addresses are passed through unchanged.
        let refused = adapter_error(PublicError::Refused("getaddrinfo ENOTFOUND h.example".to_owned()));
        assert_eq!((refused.message.as_str(), refused.code), ("getaddrinfo ENOTFOUND h.example", None));
        let again = adapter_error(PublicError::Lookup { code: "EAI_AGAIN".to_owned(), host: "h.example".to_owned() });
        assert_eq!((again.message.as_str(), again.code.as_deref()), ("getaddrinfo EAI_AGAIN h.example", Some("MEDIA_DNS_ERROR")));
        let connect_diag =
            ReqwestDiagnosis { kind: ReqwestErrorKind::Connect, message: "Could not connect to server (connection refused)".to_owned(), timed_out: false };
        let cut_diag = ReqwestDiagnosis {
            kind: ReqwestErrorKind::ConnectionClosed,
            message: "Server closed the connection unexpectedly while reading response body".to_owned(),
            timed_out: false,
        };
        let kinds = [
            (PublicError::InvalidUrl, "Invalid URL", Some("ERR_INVALID_URL")),
            (PublicError::FetchFailed(connect_diag), "Could not connect to server (connection refused)", Some("MEDIA_CONNECT_ERROR")),
            (PublicError::Terminated(cut_diag), "Server closed the connection unexpectedly while reading response body", Some("MEDIA_CONNECTION_CLOSED")),
            (PublicError::Client("builder failed".to_owned()), "Could not build HTTP client", Some("MEDIA_CLIENT_ERROR")),
        ];
        for (error, message, code) in kinds {
            let mapped = adapter_error(error);
            assert_eq!((mapped.message.as_str(), mapped.code.as_deref()), (message, code));
        }
    }

    #[tokio::test]
    async fn download_transport_and_truncation_failures_report_codes_without_leaking_url_keys() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let truncated_server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = socket.read(&mut buf).await;
            socket.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\nabc").await.unwrap();
            let _ = socket.shutdown().await;
        });

        let fetch = loopback_fetch();
        let cancel = CancellationToken::new();
        let url = format!("http://{addr}/media.png?key=SECRET_DOWNLOAD_KEY");
        let cut = download_public_media(&fetch, &url, &Limits::default(), &cancel).await.unwrap_err();
        truncated_server.await.unwrap();
        assert_eq!(cut.code.as_deref(), Some("MEDIA_CONNECTION_CLOSED"), "{}", cut.message);
        assert!(cut.message.contains("while reading response body") && cut.message != "terminated", "{}", cut.message);
        assert!(!cut.message.contains("SECRET_DOWNLOAD_KEY") && !cut.message.contains("127.0.0.1"), "{}", cut.message);

        // Listener is dropped: connecting to the closed port fails with MEDIA_CONNECT_ERROR.
        let refused = download_public_media(&fetch, &url, &Limits::default(), &cancel).await.unwrap_err();
        assert_eq!(refused.code.as_deref(), Some("MEDIA_CONNECT_ERROR"), "{}", refused.message);
        assert!(refused.message.contains("Could not connect") && refused.message != "fetch failed", "{}", refused.message);
        assert!(!refused.message.contains("SECRET_DOWNLOAD_KEY") && !refused.message.contains("127.0.0.1"), "{}", refused.message);
    }
}
