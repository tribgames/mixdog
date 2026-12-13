//! Socket-level failures as [`TransportFault`]s. The mapping reads error
//! kinds and typed error chains only, never message text.

use std::error::Error;
use std::io;

use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::H2EndDetail;
use mixdog_core_api::domain::provider::H2FrameSender;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::TransportFault;
use tokio_tungstenite::tungstenite;

use super::link::Surface;

/// `connecting` is true while the TCP connection is being established: any
/// OS failure then is a connect failure (including the OS SYN retry
/// timeout), while after connect the same `ETIMEDOUT` is the socket's own
/// keepalive or retransmission failure.
pub fn fault_from_io(err: &io::Error, connecting: bool) -> TransportFault {
    use io::ErrorKind as K;
    let os_code = err.raw_os_error();
    match err.kind() {
        K::ConnectionReset | K::ConnectionAborted if !connecting => TransportFault::Reset,
        K::UnexpectedEof if !connecting => TransportFault::Closed,
        _ if connecting => TransportFault::Connect { os_code },
        _ => TransportFault::Io { os_code },
    }
}

/// A name lookup that gave no address to connect to, as the provider's error: told when the resolver answered that the
/// name does not exist ([`super::tcp::lookup`]); the message is the call site's.
pub fn lookup_error(definite: bool, delivery: DeliveryState) -> ProviderError {
    let mut failure = ProviderError::transport(TransportFault::Dns, delivery);
    failure.lasting = definite;
    failure
}

/// Walks the source chain for the first typed transport fact: an HTTP/2
/// GOAWAY or RST_STREAM, then an I/O error. No evidence means the
/// connection ended without a stated cause.
pub fn fault_from_chain(err: &(dyn Error + 'static), connecting: bool) -> TransportFault {
    let mut cursor: Option<&(dyn Error + 'static)> = Some(err);
    while let Some(current) = cursor {
        if let Some(h2) = current.downcast_ref::<h2::Error>() {
            let code = h2.reason().map_or(0, u32::from);
            if h2.is_go_away() {
                return TransportFault::H2GoAway { code };
            }
            // An error that names a reason without being a received frame (`Kind::Reason`) is still a stream ended with that code.
            if h2.is_reset() || h2.reason().is_some() {
                return TransportFault::H2RstStream { code };
            }
            if let Some(io) = h2.get_io() {
                return fault_from_io(io, connecting);
            }
        }
        if let Some(io) = current.downcast_ref::<io::Error>() {
            return fault_from_io(io, connecting);
        }
        cursor = current.source();
    }
    if connecting { TransportFault::Connect { os_code: None } } else { TransportFault::Closed }
}

/// What ended an HTTP/2 connection, for the daemon log: the GOAWAY or RST_STREAM with its code, or the I/O error (its kind and
/// OS number) the connection died of; an error that states none is a peer that ended without GOAWAY.
pub fn describe_h2_end(err: &h2::Error) -> String {
    let code = err.reason().map(u32::from);
    let io = err.get_io();
    // Who sent the frame: the peer, or this side on a protocol error it detected. h2 keeps a received GOAWAY's last stream id
    // to itself; a stream that fails with the peer's GOAWAY is one above it.
    let by = if err.is_remote() {
        " by=peer"
    } else if err.is_go_away() || err.is_reset() {
        " by=local"
    } else {
        ""
    };
    let cause = if err.is_go_away() {
        format!("goaway code={}{by}", code.unwrap_or(0))
    } else if err.is_reset() {
        format!("reset code={}{by}", code.unwrap_or(0))
    } else if let Some(code) = code {
        format!("reason code={code}")
    } else if let Some(io) = io {
        format!("io error=\"{}\" os={}", io.kind(), io.raw_os_error().map_or_else(|| "none".to_owned(), |os| os.to_string()))
    } else {
        "ended without goaway".to_owned()
    };
    // Never the error's own text: it carries the peer's GOAWAY debug bytes, which are whatever the peer chose to send.
    cause
}

fn sanitize_local_reason(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_graphic() || b == b' ')).then(|| trimmed.to_owned())
}

/// Extracts `h2`'s own static ASCII debug reason from a locally-detected library GOAWAY error.
/// Never reads peer-supplied debug bytes (`is_remote()` is excluded).
fn h2_library_goaway_reason(err: &h2::Error) -> Option<String> {
    if !err.is_library() || !err.is_go_away() {
        return None;
    }
    let text = err.to_string();
    let rest = text.strip_prefix("connection error detected: ")?;
    let (_, quoted) = rest.rsplit_once(" (b\"")?;
    let raw = quoted.strip_suffix("\")")?;
    sanitize_local_reason(raw)
}

/// Frame-level facts of an HTTP/2 GOAWAY or RST_STREAM failure. `local_reason` is kept only when this side sent the
/// frame; peer debug bytes are never carried.
pub fn h2_end_detail(
    err: &h2::Error,
    connection_id: Option<u64>,
    open_streams: Option<usize>,
    local_reason: Option<String>,
    headers_received: Option<bool>,
) -> Option<H2EndDetail> {
    if !(err.is_go_away() || err.is_reset() || err.reason().is_some()) {
        return None;
    }
    let sender = if err.is_remote() {
        Some(H2FrameSender::Peer)
    } else if err.is_go_away() || err.is_reset() {
        Some(H2FrameSender::Local)
    } else {
        None
    };
    let local_reason = (sender == Some(H2FrameSender::Local))
        .then(|| local_reason.as_deref().and_then(sanitize_local_reason).or_else(|| h2_library_goaway_reason(err)))
        .flatten();
    Some(H2EndDetail { sender, code: err.reason().map_or(0, u32::from), local_reason, connection_id, open_streams, headers_received })
}

/// Walks an error chain for the first `h2::Error` and extracts only the frame-level facts that error proves.
/// Fields unknown to the chain (`connection_id`, `open_streams`, and absent `headers_received`) stay `None`.
pub fn h2_end_detail_from_chain(err: &(dyn Error + 'static), headers_received: Option<bool>) -> Option<H2EndDetail> {
    let mut cursor: Option<&(dyn Error + 'static)> = Some(err);
    while let Some(current) = cursor {
        if let Some(h2) = current.downcast_ref::<h2::Error>() {
            return h2_end_detail(h2, None, None, None, headers_received);
        }
        cursor = current.source();
    }
    None
}

/// A failed `reqwest` exchange. A connect error means no request byte
/// reached the socket; an error while reading the body is after the status;
/// anything else is after the write and before a status.
pub fn fault_from_reqwest(err: &reqwest::Error) -> (TransportFault, DeliveryState) {
    if err.is_connect() {
        (fault_from_chain(err, true), DeliveryState::NotSent)
    } else if err.is_body() || err.is_decode() {
        (fault_from_chain(err, false), DeliveryState::Accepted)
    } else {
        (fault_from_chain(err, false), DeliveryState::Ambiguous)
    }
}

/// Classified kind of a failed `reqwest` exchange for caller-facing diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReqwestErrorKind {
    Timeout,
    Redirect,
    Dns,
    Tls,
    Connect,
    H2GoAway,
    H2Reset,
    ConnectionReset,
    ConnectionClosed,
    BodyDecode,
    Body,
    InvalidRequest,
    Network,
}

/// Secret-free diagnosis of a `reqwest::Error`: a structured kind and a concise sentence naming
/// what failed, never containing URLs, query strings, headers, or untrusted peer debug bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReqwestDiagnosis {
    pub kind: ReqwestErrorKind,
    pub message: String,
    pub timed_out: bool,
}

fn h2_reason_text(reason: Option<h2::Reason>) -> String {
    match reason {
        Some(reason) => format!("{reason:?}, code {}", u32::from(reason)),
        None => "unknown".to_owned(),
    }
}

fn diagnose_cert_error(cert: &rustls::CertificateError) -> &'static str {
    use rustls::CertificateError as C;
    #[allow(deprecated)]
    match cert {
        C::BadEncoding => "TLS certificate error (bad encoding)",
        C::Expired | C::ExpiredContext { .. } => "TLS certificate error (expired)",
        C::NotValidYet | C::NotValidYetContext { .. } => "TLS certificate error (not valid yet)",
        C::Revoked => "TLS certificate error (revoked)",
        C::UnhandledCriticalExtension => "TLS certificate error (unhandled critical extension)",
        C::UnknownIssuer => "TLS certificate error (unknown issuer)",
        C::UnknownRevocationStatus => "TLS certificate error (unknown revocation status)",
        C::ExpiredRevocationList | C::ExpiredRevocationListContext { .. } => "TLS certificate error (expired revocation list)",
        C::BadSignature => "TLS certificate error (bad signature)",
        C::UnsupportedSignatureAlgorithm | C::UnsupportedSignatureAlgorithmContext { .. } | C::UnsupportedSignatureAlgorithmForPublicKeyContext { .. } => {
            "TLS certificate error (unsupported signature algorithm)"
        }
        C::NotValidForName | C::NotValidForNameContext { .. } => "TLS certificate error (hostname mismatch)",
        C::InvalidPurpose | C::InvalidPurposeContext { .. } => "TLS certificate error (invalid purpose)",
        C::InvalidOcspResponse => "TLS certificate error (invalid OCSP response)",
        C::ApplicationVerificationFailure => "TLS certificate error (verification failed)",
        _ => "TLS certificate error",
    }
}

fn diagnose_tls(tls: &rustls::Error) -> ReqwestDiagnosis {
    use rustls::Error as E;
    let message = match tls {
        E::InvalidCertificate(cert) => diagnose_cert_error(cert).to_owned(),
        E::AlertReceived(alert) => format!("TLS handshake alert ({alert:?})"),
        E::NoCertificatesPresented => "TLS handshake failed (no certificates presented)".to_owned(),
        E::UnsupportedNameType => "TLS handshake failed (unsupported server name)".to_owned(),
        E::DecryptError => "TLS decryption error".to_owned(),
        E::EncryptError => "TLS encryption error".to_owned(),
        E::PeerIncompatible(_) => "TLS handshake failed (incompatible peer)".to_owned(),
        E::PeerMisbehaved(_) => "TLS handshake failed (peer protocol error)".to_owned(),
        E::InappropriateMessage { .. } | E::InappropriateHandshakeMessage { .. } => "TLS handshake failed (unexpected message)".to_owned(),
        E::InvalidMessage(_) => "TLS handshake failed (invalid message)".to_owned(),
        E::InvalidEncryptedClientHello(_) => "TLS handshake failed (invalid encrypted client hello)".to_owned(),
        E::InvalidCertRevocationList(_) => "TLS certificate error (invalid revocation list)".to_owned(),
        E::PeerSentOversizedRecord => "TLS handshake failed (oversized record)".to_owned(),
        E::NoApplicationProtocol => "TLS handshake failed (no common application protocol)".to_owned(),
        E::HandshakeNotComplete => "TLS handshake not complete".to_owned(),
        E::BadMaxFragmentSize => "TLS configuration error (bad max fragment size)".to_owned(),
        E::InconsistentKeys(_) => "TLS configuration error (inconsistent keys)".to_owned(),
        E::FailedToGetCurrentTime => "TLS handshake failed (system clock unavailable)".to_owned(),
        E::FailedToGetRandomBytes => "TLS handshake failed (random source unavailable)".to_owned(),
        _ => "TLS handshake failed".to_owned(),
    };
    ReqwestDiagnosis { kind: ReqwestErrorKind::Tls, message, timed_out: false }
}

fn is_generic_other(io: &io::Error) -> bool {
    io.kind() == io::ErrorKind::Other && io.raw_os_error().is_none()
}

/// Recursively unwraps nested `io::Error::get_ref()` layers (such as `hyper-rustls` wrapping
/// `TlsConnector::connect` in `io::Error::other(io::Error(InvalidData, rustls::Error))` or
/// `io::Error::other(io::Error(ConnectionReset))`), returning the first `rustls::Error` found and
/// preferring a specific inner `io::Error` over a generic `ErrorKind::Other` wrapper.
fn inspect_io<'a>(root: &'a io::Error) -> (Option<&'a rustls::Error>, &'a io::Error) {
    let mut tls: Option<&'a rustls::Error> = None;
    let mut best_io: &'a io::Error = root;
    let mut cur_io: Option<&'a io::Error> = Some(root);
    while let Some(io) = cur_io {
        if is_generic_other(best_io) && !is_generic_other(io) {
            best_io = io;
        }
        cur_io = None;
        let mut inner: Option<&'a (dyn Error + 'static)> = io.get_ref().map(|e| e as &(dyn Error + 'static));
        while let Some(err) = inner {
            if tls.is_none()
                && let Some(t) = err.downcast_ref::<rustls::Error>()
            {
                tls = Some(t);
            }
            if let Some(nested_io) = err.downcast_ref::<io::Error>() {
                cur_io = Some(nested_io);
                break;
            }
            inner = err.source();
        }
    }
    (tls, best_io)
}

fn contains_dns_connect_error(root: &(dyn Error + 'static)) -> bool {
    let mut cur: Option<&(dyn Error + 'static)> = Some(root);
    while let Some(err) = cur {
        if err.to_string() == "dns error" {
            return true;
        }
        if let Some(io) = err.downcast_ref::<io::Error>()
            && let Some(inner) = io.get_ref()
            && contains_dns_connect_error(inner)
        {
            return true;
        }
        cur = err.source();
    }
    false
}

fn is_dns_io_error(io: &io::Error) -> bool {
    #[cfg(windows)]
    if matches!(io.raw_os_error(), Some(11001..=11004)) {
        return true;
    }
    let _ = io;
    false
}

fn os_suffix(io: &io::Error) -> String {
    io.raw_os_error().map_or_else(String::new, |code| format!(", os error {code}"))
}

fn diagnose_io(io: &io::Error, is_connect: bool, phase: &str) -> ReqwestDiagnosis {
    use io::ErrorKind as K;
    match io.kind() {
        K::ConnectionRefused => {
            ReqwestDiagnosis { kind: ReqwestErrorKind::Connect, message: "Could not connect to server (connection refused)".to_owned(), timed_out: false }
        }
        K::HostUnreachable | K::NetworkUnreachable => ReqwestDiagnosis {
            kind: ReqwestErrorKind::Connect,
            message: "Could not connect to server (network or host unreachable)".to_owned(),
            timed_out: false,
        },
        K::TimedOut if is_connect => {
            ReqwestDiagnosis { kind: ReqwestErrorKind::Connect, message: "Could not connect to server (connection timed out)".to_owned(), timed_out: true }
        }
        K::TimedOut => ReqwestDiagnosis { kind: ReqwestErrorKind::Timeout, message: format!("Connection timed out{phase}"), timed_out: true },
        K::ConnectionReset | K::ConnectionAborted => {
            ReqwestDiagnosis { kind: ReqwestErrorKind::ConnectionReset, message: format!("Connection reset by peer{phase}"), timed_out: false }
        }
        K::UnexpectedEof => ReqwestDiagnosis {
            kind: ReqwestErrorKind::ConnectionClosed,
            message: format!("Server closed the connection unexpectedly{phase}"),
            timed_out: false,
        },
        K::BrokenPipe => {
            ReqwestDiagnosis { kind: ReqwestErrorKind::ConnectionClosed, message: "Connection closed while sending request".to_owned(), timed_out: false }
        }
        kind if is_connect => {
            ReqwestDiagnosis { kind: ReqwestErrorKind::Connect, message: format!("Could not connect to server ({kind}{})", os_suffix(io)), timed_out: false }
        }
        kind => ReqwestDiagnosis { kind: ReqwestErrorKind::Network, message: format!("Network I/O error ({kind}{}){phase}", os_suffix(io)), timed_out: false },
    }
}

/// An HTTP/2 error's verdict: the GOAWAY or stream reset with its reason and sender, else the I/O (or TLS) failure under it,
/// else a connection that ended without GOAWAY.
fn diagnose_h2(h2: &h2::Error, is_connect: bool, phase: &str) -> ReqwestDiagnosis {
    let who = if h2.is_library() {
        " locally"
    } else if h2.is_remote() {
        " by server"
    } else {
        ""
    };
    let reason = h2_reason_text(h2.reason());
    if h2.is_go_away() {
        return ReqwestDiagnosis {
            kind: ReqwestErrorKind::H2GoAway,
            message: format!("HTTP/2 connection closed{who} (GOAWAY {reason}){phase}"),
            timed_out: false,
        };
    }
    if h2.is_reset() || h2.reason().is_some() {
        return ReqwestDiagnosis { kind: ReqwestErrorKind::H2Reset, message: format!("HTTP/2 stream reset{who} ({reason}){phase}"), timed_out: false };
    }
    if let Some(io) = h2.get_io() {
        let (inner_tls, specific_io) = inspect_io(io);
        if let Some(tls) = inner_tls {
            return diagnose_tls(tls);
        }
        return diagnose_io(specific_io, is_connect, phase);
    }
    ReqwestDiagnosis { kind: ReqwestErrorKind::ConnectionClosed, message: format!("HTTP/2 connection ended without GOAWAY{phase}"), timed_out: false }
}

/// Walks a typed error chain with `reqwest`'s coarse classification flags to produce a
/// secret-free [`ReqwestDiagnosis`]. Never formats the outer `reqwest::Error` (which embeds URLs).
pub fn diagnose_error_chain(
    err: &(dyn Error + 'static),
    is_connect: bool,
    is_body: bool,
    is_decode: bool,
    is_redirect: bool,
    is_builder: bool,
) -> ReqwestDiagnosis {
    let phase = if is_body || is_decode { " while reading response body" } else { "" };
    let mut h2_err: Option<&h2::Error> = None;
    let mut tls_err: Option<&rustls::Error> = None;
    let mut saw_dns_connect = false;
    let mut hyper_err: Option<&hyper::Error> = None;
    let mut io_err: Option<&io::Error> = None;

    let mut cursor: Option<&(dyn Error + 'static)> = Some(err);
    while let Some(current) = cursor {
        if h2_err.is_none()
            && let Some(h2) = current.downcast_ref::<h2::Error>()
        {
            h2_err = Some(h2);
        }
        if tls_err.is_none()
            && let Some(tls) = current.downcast_ref::<rustls::Error>()
        {
            tls_err = Some(tls);
        }
        if is_connect && !saw_dns_connect {
            // `hyper_util::client::legacy::connect::http::ConnectError` is private; its Display is
            // the static string `"dns error"` when DNS resolution failed. Walk nested sources so
            // proxy wrappers (`TunnelError::ConnectFailed` -> `ConnectError("dns error")`) match too.
            if let Some(legacy) = current.downcast_ref::<hyper_util::client::legacy::Error>()
                && legacy.is_connect()
                && legacy.source().is_some_and(contains_dns_connect_error)
            {
                saw_dns_connect = true;
            }
        }
        if hyper_err.is_none()
            && let Some(hyper) = current.downcast_ref::<hyper::Error>()
        {
            hyper_err = Some(hyper);
        }
        if let Some(io) = current.downcast_ref::<io::Error>() {
            let (inner_tls, specific_io) = inspect_io(io);
            if tls_err.is_none() {
                tls_err = inner_tls;
            }
            match io_err {
                None => io_err = Some(specific_io),
                Some(existing) if is_generic_other(existing) && !is_generic_other(specific_io) => {
                    io_err = Some(specific_io);
                }
                _ => {}
            }
        }
        cursor = current.source();
    }

    if let Some(h2) = h2_err {
        return diagnose_h2(h2, is_connect, phase);
    }

    if let Some(tls) = tls_err {
        return diagnose_tls(tls);
    }

    if saw_dns_connect || (is_connect && io_err.is_some_and(is_dns_io_error)) {
        return ReqwestDiagnosis { kind: ReqwestErrorKind::Dns, message: "DNS lookup failed: could not resolve host name".to_owned(), timed_out: false };
    }

    if let Some(io) = io_err {
        if is_decode && hyper_err.is_none() && io.kind() == io::ErrorKind::InvalidData {
            return ReqwestDiagnosis { kind: ReqwestErrorKind::BodyDecode, message: "Failed to decode compressed response body".to_owned(), timed_out: false };
        }
        return diagnose_io(io, is_connect, phase);
    }

    if let Some(hyper) = hyper_err {
        if hyper.is_incomplete_message() || hyper.is_closed() {
            return ReqwestDiagnosis {
                kind: ReqwestErrorKind::ConnectionClosed,
                message: format!("Server closed the connection unexpectedly{phase}"),
                timed_out: false,
            };
        }
        if hyper.is_body_write_aborted() {
            return ReqwestDiagnosis {
                kind: ReqwestErrorKind::ConnectionClosed,
                message: "Connection closed while sending request body".to_owned(),
                timed_out: false,
            };
        }
        if hyper.is_parse() || hyper.is_parse_status() || hyper.is_parse_too_large() {
            return ReqwestDiagnosis { kind: ReqwestErrorKind::Network, message: "Malformed HTTP response from server".to_owned(), timed_out: false };
        }
    }

    if is_redirect {
        ReqwestDiagnosis {
            kind: ReqwestErrorKind::Redirect,
            message: "Redirect refused: redirects are not followed for authenticated requests".to_owned(),
            timed_out: false,
        }
    } else if is_decode {
        ReqwestDiagnosis { kind: ReqwestErrorKind::BodyDecode, message: "Failed to decode response body".to_owned(), timed_out: false }
    } else if is_body {
        ReqwestDiagnosis { kind: ReqwestErrorKind::Body, message: "Failed while reading response body".to_owned(), timed_out: false }
    } else if is_connect {
        ReqwestDiagnosis { kind: ReqwestErrorKind::Connect, message: "Could not connect to server".to_owned(), timed_out: false }
    } else if is_builder {
        ReqwestDiagnosis { kind: ReqwestErrorKind::InvalidRequest, message: "Invalid HTTP request".to_owned(), timed_out: false }
    } else {
        ReqwestDiagnosis { kind: ReqwestErrorKind::Network, message: "HTTP request failed".to_owned(), timed_out: false }
    }
}

/// Classifies a `reqwest::Error` into a secret-free [`ReqwestDiagnosis`].
pub fn diagnose_reqwest_error(err: &reqwest::Error) -> ReqwestDiagnosis {
    if err.is_timeout() {
        return ReqwestDiagnosis { kind: ReqwestErrorKind::Timeout, message: super::link::SIGNAL_TIMED_OUT.to_owned(), timed_out: true };
    }
    diagnose_error_chain(err, err.is_connect(), err.is_body(), err.is_decode(), err.is_redirect(), err.is_builder())
}

/// [`fault_from_reqwest`] as a classified error (kind `Transient`). The message is the call site's
/// text ([`Surface`]); the fault stays typed for logic.
pub fn provider_error_from_reqwest(err: &reqwest::Error, surface: Surface) -> ProviderError {
    let (fault, delivery) = fault_from_reqwest(err);
    let message = surface.text(|| fault.to_string());
    let mut error = ProviderError::transport(fault, delivery);
    error.message = message;
    error.h2_end = h2_end_detail_from_chain(err, (err.is_body() || err.is_decode()).then_some(true)).map(Box::new);
    error
}

pub fn fault_from_ws_error(err: &tungstenite::Error) -> TransportFault {
    match err {
        tungstenite::Error::Io(io) => fault_from_io(io, false),
        tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed => TransportFault::Closed,
        tungstenite::Error::Tls(_) => TransportFault::Tls,
        tungstenite::Error::Protocol(tungstenite::error::ProtocolError::ResetWithoutClosingHandshake) => TransportFault::Reset,
        _ => TransportFault::Io { os_code: None },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A connection-level error reaches the chain as what it was: an OS reset, a peer that ended without GOAWAY (an EOF
    /// wrapped by `h2`), a stream reset with its code. Each names a Node code through the fault.
    #[test]
    fn a_connection_level_error_keeps_its_identity() {
        #[derive(Debug)]
        struct Wrapped(io::Error);
        impl std::fmt::Display for Wrapped {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "wrapped: {}", self.0)
            }
        }
        impl Error for Wrapped {
            fn source(&self) -> Option<&(dyn Error + 'static)> {
                Some(&self.0)
            }
        }
        let reset = Wrapped(io::Error::from(io::ErrorKind::ConnectionReset));
        assert_eq!(fault_from_chain(&reset, false), TransportFault::Reset);
        let eof = Wrapped(io::Error::from(io::ErrorKind::UnexpectedEof));
        assert_eq!(fault_from_chain(&eof, false), TransportFault::Closed);
        let refused = h2::Error::from(h2::Reason::REFUSED_STREAM);
        assert_eq!(fault_from_chain(&refused, false), TransportFault::H2RstStream { code: 7 });
        assert!(describe_h2_end(&refused).starts_with("reason code=7"));
        assert_eq!(TransportFault::H2GoAway { code: 11 }.errno_name(), Some("ERR_HTTP2_GOAWAY_SESSION"));
        assert_eq!(TransportFault::H2RstStream { code: 7 }.errno_name(), Some("ERR_HTTP2_STREAM_ERROR"));
    }

    #[test]
    fn diagnose_error_chain_names_typed_causes_without_leaking_outer_url_text() {
        #[derive(Debug)]
        struct WithSecretUrl<E>(E);
        impl<E: Error + 'static> std::fmt::Display for WithSecretUrl<E> {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "error sending request for url (https://generativelanguage.googleapis.com/v1beta?key=SECRET_KEY_123)")
            }
        }
        impl<E: Error + 'static> Error for WithSecretUrl<E> {
            fn source(&self) -> Option<&(dyn Error + 'static)> {
                Some(&self.0)
            }
        }

        let refused = WithSecretUrl(io::Error::from(io::ErrorKind::ConnectionRefused));
        let d = diagnose_error_chain(&refused, true, false, false, false, false);
        assert_eq!(d.kind, ReqwestErrorKind::Connect);
        assert!(d.message.contains("connection refused"), "{}", d.message);
        assert!(!d.message.contains("SECRET_KEY_123") && !d.message.contains("googleapis"), "{}", d.message);

        let tls_in_io = WithSecretUrl(io::Error::new(io::ErrorKind::InvalidData, rustls::Error::InvalidCertificate(rustls::CertificateError::Expired)));
        let d = diagnose_error_chain(&tls_in_io, true, false, false, false, false);
        assert_eq!(d.kind, ReqwestErrorKind::Tls);
        assert!(d.message.contains("TLS certificate error"), "{}", d.message);
        assert!(!d.message.contains("SECRET_KEY_123"), "{}", d.message);

        let alert = WithSecretUrl(rustls::Error::AlertReceived(rustls::AlertDescription::HandshakeFailure));
        let d = diagnose_error_chain(&alert, true, false, false, false, false);
        assert_eq!(d.kind, ReqwestErrorKind::Tls);
        assert!(d.message.contains("TLS handshake alert"), "{}", d.message);

        let reset = WithSecretUrl(io::Error::from(io::ErrorKind::ConnectionReset));
        let d = diagnose_error_chain(&reset, false, true, false, false, false);
        assert_eq!(d.kind, ReqwestErrorKind::ConnectionReset);
        assert!(d.message.contains("Connection reset by peer while reading response body"), "{}", d.message);

        let eof = WithSecretUrl(io::Error::from(io::ErrorKind::UnexpectedEof));
        let d = diagnose_error_chain(&eof, false, true, false, false, false);
        assert_eq!(d.kind, ReqwestErrorKind::ConnectionClosed);
        assert!(d.message.contains("while reading response body"), "{}", d.message);

        let h2_refused = WithSecretUrl(h2::Error::from(h2::Reason::REFUSED_STREAM));
        let d = diagnose_error_chain(&h2_refused, false, false, true, false, false);
        assert_eq!(d.kind, ReqwestErrorKind::H2Reset);
        assert!(d.message.contains("REFUSED_STREAM, code 7") && d.message.contains("while reading response body"), "{}", d.message);

        let bad_gzip = WithSecretUrl(io::Error::new(io::ErrorKind::InvalidData, "corrupt deflate stream"));
        let d = diagnose_error_chain(&bad_gzip, false, false, true, false, false);
        assert_eq!(d.kind, ReqwestErrorKind::BodyDecode);
        assert!(d.message.contains("decode compressed response body"), "{}", d.message);

        // CertificateError::NotValidForNameContext & ExpiredContext must never echo expected hostname or SAN URIs.
        let name_mismatch = WithSecretUrl(rustls::Error::InvalidCertificate(rustls::CertificateError::NotValidForNameContext {
            expected: rustls::pki_types::ServerName::try_from("secret-target.internal").unwrap(),
            presented: vec!["https://peer.example/cb?token=LEAKED_SAN_TOKEN".to_owned()],
        }));
        let d = diagnose_error_chain(&name_mismatch, true, false, false, false, false);
        assert_eq!(d.kind, ReqwestErrorKind::Tls);
        assert_eq!(d.message, "TLS certificate error (hostname mismatch)");
        assert!(
            !d.message.contains("secret-target.internal") && !d.message.contains("LEAKED_SAN_TOKEN") && !d.message.contains("peer.example"),
            "{}",
            d.message
        );

        let expired_ctx = WithSecretUrl(rustls::Error::InvalidCertificate(rustls::CertificateError::ExpiredContext {
            time: rustls::pki_types::UnixTime::since_unix_epoch(std::time::Duration::from_secs(200)),
            not_after: rustls::pki_types::UnixTime::since_unix_epoch(std::time::Duration::from_secs(100)),
        }));
        let d = diagnose_error_chain(&expired_ctx, true, false, false, false, false);
        assert_eq!(d.kind, ReqwestErrorKind::Tls);
        assert_eq!(d.message, "TLS certificate error (expired)");

        let general_tls = WithSecretUrl(rustls::Error::General("SECRET_TLS_DETAIL".to_owned()));
        let d = diagnose_error_chain(&general_tls, true, false, false, false, false);
        assert_eq!(d.kind, ReqwestErrorKind::Tls);
        assert_eq!(d.message, "TLS handshake failed");
        assert!(!d.message.contains("SECRET_TLS_DETAIL"), "{}", d.message);

        // Double-wrapped io::Error::other(io::Error(...)) as produced by hyper-rustls.
        let double_tls = WithSecretUrl(io::Error::other(io::Error::new(
            io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer),
        )));
        let d = diagnose_error_chain(&double_tls, true, false, false, false, false);
        assert_eq!(d.kind, ReqwestErrorKind::Tls);
        assert_eq!(d.message, "TLS certificate error (unknown issuer)");

        let double_reset = WithSecretUrl(io::Error::other(io::Error::from(io::ErrorKind::ConnectionReset)));
        let d = diagnose_error_chain(&double_reset, false, true, false, false, false);
        assert_eq!(d.kind, ReqwestErrorKind::ConnectionReset);
        assert_eq!(d.message, "Connection reset by peer while reading response body");

        // Proxy tunnel wrapper around ConnectError("dns error") is detected across nested sources.
        #[derive(Debug)]
        struct FakeDnsConnectError;
        impl std::fmt::Display for FakeDnsConnectError {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("dns error")
            }
        }
        impl Error for FakeDnsConnectError {}
        #[derive(Debug)]
        struct FakeTunnelConnectFailed(FakeDnsConnectError);
        impl std::fmt::Display for FakeTunnelConnectFailed {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("tunnel error: failed to create underlying connection")
            }
        }
        impl Error for FakeTunnelConnectFailed {
            fn source(&self) -> Option<&(dyn Error + 'static)> {
                Some(&self.0)
            }
        }
        assert!(contains_dns_connect_error(&FakeTunnelConnectFailed(FakeDnsConnectError)));
    }

    #[tokio::test]
    async fn diagnose_error_chain_unwraps_tls_inside_h2_io_error() {
        use std::pin::Pin;
        use std::task::{Context, Poll};
        use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

        struct FailingTlsIo;
        impl AsyncRead for FailingTlsIo {
            fn poll_read(self: Pin<&mut Self>, _cx: &mut Context<'_>, _buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
                Poll::Pending
            }
        }
        impl AsyncWrite for FailingTlsIo {
            fn poll_write(self: Pin<&mut Self>, _cx: &mut Context<'_>, _buf: &[u8]) -> Poll<io::Result<usize>> {
                Poll::Ready(Err(io::Error::other(io::Error::new(
                    io::ErrorKind::InvalidData,
                    rustls::Error::InvalidCertificate(rustls::CertificateError::Revoked),
                ))))
            }
            fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Poll::Ready(Ok(()))
            }
            fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Poll::Ready(Ok(()))
            }
        }

        let h2_err = match h2::client::handshake(FailingTlsIo).await {
            Ok(_) => panic!("client handshake must fail with TLS io error"),
            Err(err) => err,
        };
        assert!(h2_err.get_io().is_some(), "expected h2 io error: {h2_err:?}");
        assert!(h2_err.source().is_none(), "h2::Error::source() is None");
        let d = diagnose_error_chain(&h2_err, false, true, false, false, false);
        assert_eq!(d.kind, ReqwestErrorKind::Tls);
        assert_eq!(d.message, "TLS certificate error (revoked)");
    }
}
