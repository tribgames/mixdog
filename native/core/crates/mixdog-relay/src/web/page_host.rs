//! The second host name of the relay (`PAGE_HOST`), where the phone shows a localhost page of the PC as a real page
//! (`docs/remote-web-page.md` §6). It serves the four files of `assets/web-page` and nothing else; the page itself comes over the
//! phone's encrypted session. On the main host it adds what keeps scripts of that page out: no request from their origin, and
//! its cookies read by one a neighbouring host cannot set.

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};
use url::Url;

use super::device_route::parse_device_route;
use super::gate::GateStore;
use super::headers::{DEVICE_COOKIE_NAME, HOST_DEVICE_COOKIE_NAME, PAIRING_COOKIE_NAME, cookie_credential_allowed, cookie_values, device_cookie_headers};
use crate::http1::util::{end_text, request_url};
use crate::http1::{HeaderError, HeaderValue, Headers, Request, ResponseWriter, fail_request};

const PREFIX: &str = "page.";
const BOOT_PATH: &str = "/__mx/boot.html";
/// Chrome lets a worker read the cookies of those addresses only that begin with its own.
const WORKER_PATH: &str = "/";

const BOOT: &str = include_str!("../../assets/web-page/boot.html");
const WORKER: &str = include_str!("../../assets/web-page/worker.js");
const PAGE_SCRIPT: &str = include_str!("../../assets/web-page/page.js");
const UNSERVED: &str = include_str!("../../assets/web-page/unserved.html");

/// The policy of an answer nothing may run or frame.
const CLOSED: &str = "sandbox; default-src 'none'; frame-ancestors 'none'";
/// The part of the shell's policy that names the frames it may hold.
const FRAME_SOURCES: &str = "frame-src 'self'";

/// The page host this relay offers.
pub struct PageHost {
    host: String,
    store: Arc<dyn GateStore>,
}

/// `Host` without its port, and the port as an origin writes it (`:8443`, or nothing).
fn authority(headers: &Headers) -> (String, String) {
    let text = headers.get("host").unwrap_or_default();
    let (name, port) = match text.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.len() <= 5 && port.bytes().all(|b| b.is_ascii_digit()) => (name, format!(":{port}")),
        _ => (text, String::new()),
    };
    (host_name(name), port)
}

fn host_name(name: &str) -> String {
    name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase()
}

/// The `script-src` source of a page's one inline script.
fn script_source(page: &str) -> String {
    let script = page.split_once("<script>").and_then(|(_, rest)| rest.split_once("</script>")).map_or("", |(script, _)| script);
    format!("'sha256-{}'", STANDARD.encode(Sha256::digest(script.as_bytes())))
}

struct Reply {
    status: u16,
    content_type: &'static str,
    policy: String,
    body: String,
}

fn closed(status: u16) -> Reply {
    Reply { status, content_type: "text/plain; charset=utf-8", policy: CLOSED.to_owned(), body: String::new() }
}

impl PageHost {
    /// The page host `host`, or why it is not offered. `covered`: whether the relay's certificate names a host.
    pub fn new(host: &str, covered: impl Fn(&str) -> bool, store: Arc<dyn GateStore>) -> Result<Self, &'static str> {
        let host = host.to_ascii_lowercase();
        let plain = host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
        let Some(main) = host.strip_prefix(PREFIX).filter(|main| plain && !main.is_empty()) else {
            return Err("it is not page.<relay host>");
        };
        if !covered(&host) || !covered(main) {
            return Err("the certificate does not cover it and the relay host");
        }
        Ok(Self { host, store })
    }

    fn main_host(&self) -> &str {
        &self.host[PREFIX.len()..]
    }

    /// Whether a request or upgrade was sent to the page host.
    pub fn is_asked(&self, headers: &Headers) -> bool {
        authority(headers).0 == self.host
    }

    /// Whether a request or upgrade comes from a script or form of the page host.
    pub fn is_origin_of(&self, headers: &Headers) -> bool {
        headers
            .get("origin")
            .and_then(|origin| Url::parse(origin).ok())
            .and_then(|origin| origin.host_str().map(host_name))
            .is_some_and(|host| host == self.host)
    }

    /// Answers a request to the page host. Its body is never read, and nothing of it is logged.
    pub fn answer(&self, request: &Request, response: &mut ResponseWriter) {
        let reply = self.reply(request);
        let headers = [
            ("Content-Type", reply.content_type),
            ("Cache-Control", "no-store"),
            ("Content-Security-Policy", reply.policy.as_str()),
            ("X-Content-Type-Options", "nosniff"),
            ("Referrer-Policy", "no-referrer"),
            ("Origin-Agent-Cluster", "?1"),
            ("Connection", "close"),
        ];
        match response.write_head(reply.status, &headers) {
            Ok(()) => response.end(Some(reply.body.as_bytes())),
            Err(error) => fail_request("request", &error.to_string(), response),
        }
    }

    fn reply(&self, request: &Request) -> Reply {
        let (_, port) = authority(&request.headers);
        let main = format!("https://{}{port}", self.main_host());
        let filled = |text: &str| text.replace("__MAIN__", &main);
        let header = |name: &str| request.headers.get(name).unwrap_or_default();
        let framed = header("sec-fetch-dest") == "iframe";
        let read = matches!(request.method.as_str(), "GET" | "HEAD");
        let path = request.url.split('?').next().unwrap_or_default();
        // A frame the page itself steers there comes as `same-origin`: only the parent on the main host, or another neighbour its
        // `frame-ancestors` keeps out, is answered.
        if read && request.url == BOOT_PATH && framed && header("sec-fetch-site") == "same-site" {
            let body = filled(BOOT);
            let script = script_source(&body);
            let policy = format!("default-src 'none'; script-src {script}; connect-src 'self'; worker-src 'self'; frame-ancestors {main}");
            return Reply { status: 200, content_type: "text/html; charset=utf-8", policy, body };
        }
        if read && request.url == WORKER_PATH && header("sec-fetch-dest") == "serviceworker" {
            let text = |text: &str| serde_json::Value::from(text).to_string();
            let body = filled(&WORKER.replace("'__PAGE_SCRIPT__'", &text(PAGE_SCRIPT)).replace("'__UNSERVED__'", &text(UNSERVED)));
            // The worker's own policy: it loads nothing itself.
            let policy = "default-src 'none'; frame-ancestors 'none'".to_owned();
            return Reply { status: 200, content_type: "text/javascript; charset=utf-8", policy, body };
        }
        if (path == "/__mx" || path.starts_with("/__mx/")) && !path.starts_with("/__mx/enter/") {
            return closed(403);
        }
        if framed {
            let body = filled(UNSERVED);
            let script = script_source(&body);
            let policy = format!("default-src 'none'; script-src {script}; frame-ancestors {main} https://{}{port}", self.host);
            return Reply { status: 200, content_type: "text/html; charset=utf-8", policy, body };
        }
        closed(404)
    }

    /// The PC the shell itself named when it asked for `/web-page?device=<id>`; no other site can make a `same-origin` request.
    fn asked_device(&self, request: &Request) -> Option<String> {
        if request.headers.get("sec-fetch-site") != Some("same-origin") {
            return None;
        }
        let url = request_url(&request.url).filter(|url| url.path() == "/web-page")?;
        let device = url.query_pairs().find(|(name, _)| name == "device").map(|(_, value)| value.into_owned())?;
        self.store.is_known(&device).then_some(device)
    }

    /// The PC of the cookie only this host can set, while this relay knows it.
    fn host_device(&self, headers: &Headers) -> Option<String> {
        cookie_values(headers.get("cookie")?, HOST_DEVICE_COOKIE_NAME).next().filter(|device| self.store.is_known(device))
    }

    /// Readies the answer to a request of the main host: the shell may frame the page host and runs apart from it, and the device
    /// cookie gets its twin only this host can set. Only for a PC that no neighbour can have named: by a route the browser was on or
    /// went to, by the twin itself, or by the shell.
    pub fn ready_answer(&self, request: &Request, response: &mut ResponseWriter) -> Result<(), HeaderError> {
        let (_, port) = authority(&request.headers);
        let sources = format!("{FRAME_SOURCES} https://{}{port}", self.host);
        let route = request.url.split('?').next().and_then(parse_device_route).map(|route| route.device_id);
        let own = cookie_credential_allowed(&request.headers);
        let named: Vec<String> = [route, self.host_device(&request.headers), self.asked_device(request)].into_iter().flatten().filter(|_| own).collect();
        response.map_headers(Arc::new(move |name, values| match name {
            "content-security-policy" => {
                for value in values {
                    *value = value.replacen(FRAME_SOURCES, &sources, 1);
                }
            }
            "set-cookie" => {
                let is_named = |cookie: &&str| named.iter().any(|device| cookie.split(';').next() == Some(device));
                let device = values.iter().find_map(|cookie| cookie.strip_prefix(DEVICE_COOKIE_NAME)?.strip_prefix('=').filter(is_named));
                values.extend(device.map(|cookie| format!("{HOST_DEVICE_COOKIE_NAME}={cookie}")));
            }
            _ => {}
        }));
        response.set_header("Origin-Agent-Cluster", "?1")
    }

    /// Reads the relay's cookies by the device cookie only this host can set, as soon as there is one: that PC, and of the pairing
    /// cookies the one that is of a phone of that PC. A neighbour can plant a pairing cookie, but holds none for it. So no order of
    /// pages, relay releases and pairings loses the cookie of a paired phone.
    pub fn read_cookies(&self, headers: &mut Headers) {
        let Some(device) = self.host_device(headers) else { return };
        let mut cookies = format!("{DEVICE_COOKIE_NAME}={device}");
        let sent = headers.get("cookie").unwrap_or_default();
        if let Some(token) = cookie_values(sent, PAIRING_COOKIE_NAME).find(|token| self.store.device_id_for_client_token(token).as_ref() == Some(&device)) {
            cookies.push_str(&format!("; {PAIRING_COOKIE_NAME}={token}"));
        }
        let mut read = Headers::default();
        for (name, value) in headers.iter() {
            match value {
                HeaderValue::One(_) if name == "cookie" => read.add(name, cookies.clone()),
                HeaderValue::One(value) => read.add(name, value.clone()),
                HeaderValue::Many(values) => values.iter().for_each(|value| read.add(name, value.clone())),
            }
        }
        *headers = read;
    }

    /// `GET /web-page?device=<id>`: that this relay has a page host, and where. The shell names its PC, so that its cookies are read by
    /// it before a script of the page host first runs.
    pub fn offer(&self, request: &Request, response: &mut ResponseWriter) -> Result<(), HeaderError> {
        if !matches!(request.method.as_str(), "GET" | "HEAD") {
            return end_text(response, 405, "", &[]);
        }
        if let Some(device) = self.asked_device(request) {
            for (name, values) in device_cookie_headers(&device, true).iter() {
                response.set_header_values(name, &values.iter().map(String::as_str).collect::<Vec<_>>())?;
            }
        }
        let body = serde_json::json!({ "v": 1, "host": self.host }).to_string();
        response.write_head(200, &[("Content-Type", "application/json"), ("Cache-Control", "no-store")])?;
        response.end(Some(body.as_bytes()));
        Ok(())
    }
}
