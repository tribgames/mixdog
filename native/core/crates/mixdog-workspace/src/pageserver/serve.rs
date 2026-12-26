#![allow(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "file reads run only as lane jobs (lanes::run_fallible); the server never touches the disk on an async thread"
)]
//! The page server (`local-page-server.ts`): leases name pages, a loopback listener answers GET/HEAD for them, and every response is read from
//! the one handle opened first, authorized again for the lease it is served under.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Weak};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Empty, Full};
use hyper::body::{Body, Frame};
use hyper::header::{
    ACCEPT_RANGES, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HOST, HeaderMap, HeaderName, HeaderValue, RANGE,
    REFERRER_POLICY, X_CONTENT_TYPE_OPTIONS,
};
use hyper::{Method, Response, StatusCode};
use tokio::sync::{OnceCell, mpsc};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::lease::{LOCAL_PAGE_TTL, Lease, Leases, PageScope, Pinned};
use super::policy::{DENIED_CODE, page_asset_type, page_location};
use super::shim::{with_early_sound, with_sandbox_storage_shim};
use super::virtual_pages::{INDEX, VirtualFile};
use crate::error::{WsError, WsResult};
use crate::lanes::{self, Lanes};
use crate::openedpath::{open_page_file, opened_location};
use crate::pathguard::{comparable, resolve};

const HTML_TYPE: &str = "text/html; charset=utf-8";
/// One read of a streamed file.
const CHUNK: u64 = 256 * 1024;

/// Why a lease's authority refused a response. `Denied` is definite: the lease is revoked. `Transient` is a failed lookup (a timeout, a
/// busy daemon, a path that cannot be resolved right now): this response is refused and the URL stays usable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Denied,
    Transient,
}

/// The permission a lease was granted under, asked again before every response and when a URL is made.
#[async_trait]
pub trait PageAuthority: Send + Sync {
    /// `absolute` is the file about to be served (the lease's page when a URL is made).
    async fn check(&self, scope: &PageScope, absolute: &Path) -> Result<(), Refusal>;
}

pub(super) type PageBody = BoxBody<Bytes, io::Error>;

struct Listening {
    origin: String,
    task: JoinHandle<()>,
    expiry_task: JoinHandle<()>,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.task.abort();
        self.expiry_task.abort();
    }
}

/// The headers every page response carries. A sandboxed lease also gets the CSP that keeps its scripts usable without the project pages'
/// origin, storage or window authority on this server.
fn page_response(body: PageBody, content_type: HeaderValue, length: u64, sandboxed: bool) -> Response<PageBody> {
    let mut response = Response::new(body);
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, content_type);
    headers.insert(CONTENT_LENGTH, HeaderValue::from(length));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    // Lets the embedding pane impose its own policy on the page (`<iframe csp>`): without this answer Chromium refuses to show the frame.
    headers.insert(HeaderName::from_static("allow-csp-from"), HeaderValue::from_static("*"));
    if sandboxed {
        headers.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox allow-scripts"));
    }
    response
}

/// The bytes `[start, end)` a `Range` header asks of a file of `size`: `None` for the whole file, which is also the answer to anything but
/// one well-formed range (RFC 9110, 14.2); an error for a range that holds no byte of it.
fn byte_range(range: Option<&HeaderValue>, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let number = |digits: &str| if digits.bytes().all(|byte| byte.is_ascii_digit()) { digits.parse::<u64>().ok() } else { None };
    let Some((first, last)) = range.and_then(|range| range.to_str().ok()?.strip_prefix("bytes=")?.split_once('-')) else { return Ok(None) };
    let (start, end) = match (number(first), number(last)) {
        (Some(start), Some(last)) if start <= last => (start, last.saturating_add(1).min(size)),
        (Some(start), None) if last.is_empty() => (start, size),
        (None, Some(length)) if first.is_empty() => (size.saturating_sub(length), size),
        _ => return Ok(None),
    };
    if start < end { Ok(Some((start, end))) } else { Err(()) }
}

fn empty_body() -> PageBody {
    Empty::new().map_err(|never| match never {}).boxed()
}

fn full_body(bytes: Bytes) -> PageBody {
    Full::new(bytes).map_err(|never| match never {}).boxed()
}

pub(super) fn refuse(status: StatusCode) -> Response<PageBody> {
    let mut response = Response::new(full_body(Bytes::from(status.as_u16().to_string())));
    *response.status_mut() = status;
    response.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    response.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// A body fed by a task reading the open file on a lane, one chunk at a time. Dropping the body (the client left) ends the task, which
/// drops the file.
struct ChunkBody {
    chunks: mpsc::Receiver<io::Result<Bytes>>,
}

impl Body for ChunkBody {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        self.get_mut().chunks.poll_recv(cx).map(|chunk| chunk.map(|chunk| chunk.map(Frame::data)))
    }
}

/// `decodeURIComponent`: `%XX` escapes that form UTF-8; anything else is an error.
fn percent_decode(part: &str) -> Option<String> {
    let bytes = part.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let hex = bytes.get(at + 1..at + 3)?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            out.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `encodeURIComponent`: everything but letters, digits and `- _ . ! ~ * ' ( )` is escaped, as UTF-8.
fn percent_encode(part: &str) -> String {
    let mut out = String::with_capacity(part.len());
    for byte in part.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::sync::Notify;

    use super::*;
    use crate::pageserver::lease::MAX_LOCAL_PAGE_LEASES;
    use crate::pageserver::shim::{EARLY_SOUND_SOURCE, SHIM_SOURCE};

    struct Gate {
        entered: Notify,
        release: Notify,
        outcome: Mutex<Option<Refusal>>,
    }

    /// The authority a test drives: a standing refusal, a hook that runs inside the check, a gate that holds one check until released.
    #[derive(Default)]
    struct Mock {
        refusal: Mutex<Option<Refusal>>,
        gate: Mutex<Option<Arc<Gate>>>,
        hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        calls: AtomicUsize,
    }

    #[async_trait]
    impl PageAuthority for Mock {
        async fn check(&self, _scope: &PageScope, _absolute: &Path) -> Result<(), Refusal> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let hook = self.hook.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
            let gate = self.gate.lock().unwrap().take();
            if let Some(gate) = gate {
                gate.entered.notify_one();
                gate.release.notified().await;
                let outcome = *gate.outcome.lock().unwrap();
                return outcome.map_or(Ok(()), Err);
            }
            let refusal = *self.refusal.lock().unwrap();
            refusal.map_or(Ok(()), Err)
        }
    }

    impl Mock {
        fn refuse_with(&self, refusal: Option<Refusal>) {
            *self.refusal.lock().unwrap() = refusal;
        }
        fn gate(&self) -> Arc<Gate> {
            let gate = Arc::new(Gate { entered: Notify::new(), release: Notify::new(), outcome: Mutex::new(None) });
            *self.gate.lock().unwrap() = Some(gate.clone());
            gate
        }
    }

    struct Reply {
        status: u16,
        headers: HashMap<String, String>,
        body: Vec<u8>,
    }

    impl Reply {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.body).into_owned()
        }
        fn header(&self, name: &str) -> Option<&str> {
            self.headers.get(name).map(String::as_str)
        }
    }

    /// One request over a plain socket, so a malformed path or a foreign Host reaches the server as written.
    async fn request(port: u16, method: &str, path: &str, host: Option<&str>) -> Reply {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let host = host.map(|host| format!("Host: {host}\r\n")).unwrap_or_default();
        stream.write_all(format!("{method} {path} HTTP/1.1\r\n{host}Connection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let split = raw.windows(4).position(|window| window == b"\r\n\r\n").expect("a response head");
        let head = String::from_utf8_lossy(&raw[..split]).into_owned();
        let mut lines = head.lines();
        let status = lines.next().unwrap().split(' ').nth(1).unwrap().parse().unwrap();
        let headers = lines.filter_map(|line| line.split_once(':')).map(|(name, value)| (name.trim().to_lowercase(), value.trim().to_string())).collect();
        Reply { status, headers, body: raw[split + 4..].to_vec() }
    }

    /// The path of `url` with its last segment replaced by `rel`.
    fn sibling(url: &str, rel: &str) -> String {
        let path = &url[url.find("//").unwrap() + 2..];
        let path = &path[path.find('/').unwrap()..];
        format!("{}/{rel}", &path[..path.rfind('/').unwrap()])
    }

    fn link_dir(link: &Path, target: &Path) -> bool {
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(target, link).is_ok()
                || std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output().map(|o| o.status.success()).unwrap_or(false)
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
    }

    fn unlink_dir(link: &Path) {
        #[cfg(windows)]
        std::fs::remove_dir(link).unwrap();
        #[cfg(unix)]
        std::fs::remove_file(link).unwrap();
    }

    fn file_scope() -> PageScope {
        PageScope::File { grant_token: Some("granted".into()) }
    }

    #[test]
    fn percent_codecs_follow_the_uri_component_functions() {
        assert_eq!(percent_decode("a%20b%ED%95%9C"), Some("a b한".into()));
        assert_eq!(percent_decode("..%2fx"), Some("../x".into()));
        for bad in ["%zz", "%", "%2", "%+1", "%C3", "%ED%A0%80"] {
            assert_eq!(percent_decode(bad), None, "{bad}");
        }
        assert_eq!(percent_encode("my page(1)!~*'.-_한.html"), "my%20page(1)!~*'.-_%ED%95%9C.html");
        assert_eq!(percent_encode("a/b?c#d%"), "a%2Fb%3Fc%23d%25");
    }

    fn lanes() -> Lanes {
        let tokens = mixdog_rt::testing::tokens();
        Lanes { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io, cpu_bulk: tokens.cpu_bulk }
    }
    struct Fx {
        _dir: tempfile::TempDir,
        root: PathBuf,
        server: Arc<PageServer>,
        mock: Arc<Mock>,
        port: u16,
    }
    impl Fx {
        async fn new() -> Self {
            Self::with_ttl(LOCAL_PAGE_TTL).await
        }

        async fn with_ttl(ttl: Duration) -> Self {
            Self::build(ttl, None).await
        }

        async fn with_manual_clock(ttl: Duration) -> (Self, Arc<ManualClock>) {
            let clock = ManualClock::new();
            let fx = Self::build(ttl, Some(clock.clone())).await;
            (fx, clock)
        }

        async fn build(ttl: Duration, manual: Option<Arc<ManualClock>>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = crate::pathguard::canonical(dir.path()).unwrap().join("site");
            std::fs::create_dir_all(root.join("assets")).unwrap();
            std::fs::create_dir_all(root.join(".git")).unwrap();
            for (name, body) in [
                ("page.html", "<p>한글 페이지</p>"),
                ("other.htm", "<p>another</p>"),
                ("assets/style.css", "p{color:red}"),
                (".env", "SECRET=1"),
                (".git/config.json", "{}"),
                ("app.ts", "export {}"),
                ("private.csv", "private,data"),
                (".hidden.html", "hidden"),
            ] {
                std::fs::write(root.join(name), body).unwrap();
            }
            let mock = Arc::new(Mock::default());
            let server = match manual {
                Some(clock) => PageServer::with_manual_clock(dir.path().join("state").join("page.port"), mock.clone(), lanes(), ttl, clock, None),
                None => PageServer::with_ttl(dir.path().join("state").join("page.port"), mock.clone(), lanes(), ttl),
            };
            let port = server.origin().await.unwrap().rsplit(':').next().unwrap().parse().unwrap();
            Self { _dir: dir, root, server, mock, port }
        }

        async fn url(&self, rel: &str, scope: PageScope) -> String {
            self.server.lease_url(&self.root, rel, scope, None).await.unwrap()
        }

        async fn project(&self) -> String {
            self.url("page.html", PageScope::Project).await
        }

        async fn file(&self) -> String {
            self.url("page.html", file_scope()).await
        }

        fn host(&self) -> String {
            format!("127.0.0.1:{}", self.port)
        }

        /// The path part of one of this server's URLs.
        fn path_of(&self, url: &str) -> String {
            url.strip_prefix(&format!("http://127.0.0.1:{}", self.port)).unwrap().to_string()
        }

        /// A GET of `path` (default: the URL's own path).
        async fn get(&self, url: &str, path: Option<&str>) -> Reply {
            self.send("GET", url, path, Some(&self.host())).await
        }

        async fn send(&self, method: &str, url: &str, path: Option<&str>, host: Option<&str>) -> Reply {
            request(self.port, method, &path.map_or_else(|| self.path_of(url), str::to_string), host).await
        }
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn a_page_and_its_relative_assets_are_served_from_an_unguessable_loopback_prefix() {
        let fx = Fx::new().await;
        let url = fx.project().await;
        let rest = url.strip_prefix(&format!("http://127.0.0.1:{}/", fx.port)).unwrap();
        let (token, tail) = rest.split_once('/').unwrap();
        assert_eq!(token.len(), 32);
        assert_eq!(tail, "page.html");
        let page = fx.get(&url, None).await;
        assert_eq!(page.status, 200);
        assert_eq!(page.header("content-type"), Some("text/html; charset=utf-8"));
        assert_eq!(page.text(), "<p>한글 페이지</p>");
        assert_eq!(page.header("content-length"), Some(page.body.len().to_string().as_str()));
        assert_eq!(page.header("cache-control"), Some("no-store"));
        assert_eq!(page.header("x-content-type-options"), Some("nosniff"));
        assert_eq!(page.header("referrer-policy"), Some("no-referrer"));
        assert_eq!(page.header("content-security-policy"), None);
        assert_eq!(fx.get(&url, Some(&sibling(&url, "assets/style.css"))).await.status, 200);
        // A fresh invocation gets independent authority, even for the same page.
        let another = fx.url("assets/../page.html", PageScope::Project).await;
        assert_ne!(another, url);
        assert!(another.ends_with("/page.html"));
        assert_eq!(fx.get(&another, None).await.text(), page.text());
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn newly_supported_web_asset_types_carry_their_content_type() {
        let fx = Fx::new().await;
        for (name, body) in [("app.webmanifest", "{}"), ("notes.md", "# hi"), ("model.glb", "glb"), ("model.bin", "buffers")] {
            std::fs::write(fx.root.join(name), body).unwrap();
        }
        let url = fx.project().await;
        for (name, mime) in [
            ("app.webmanifest", "application/manifest+json; charset=utf-8"),
            ("notes.md", "text/markdown; charset=utf-8"),
            ("model.glb", "model/gltf-binary"),
            ("model.bin", "application/octet-stream"),
        ] {
            assert_eq!(fx.get(&url, Some(&sibling(&url, name))).await.header("content-type"), Some(mime), "{name}");
        }
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn nothing_hidden_outside_or_not_web_is_served_and_a_foreign_host_is_refused() {
        let fx = Fx::new().await;
        let url = fx.project().await;
        for rel in [".env", ".git/config.json", "app.ts", "..%2f..%2fpage.html", "missing.html", "%2fetc%2fpasswd", ".hidden.html"] {
            assert_eq!(fx.get(&url, Some(&sibling(&url, rel))).await.status, 404, "{rel}");
        }
        assert_eq!(fx.get(&url, Some("/wrong-token/page.html")).await.status, 404);
        assert_eq!(fx.get(&url, Some("/")).await.status, 404);
        assert_eq!(fx.get(&url, None).await.status, 200);
        // A DNS-rebound name pointing at loopback never reaches the files.
        for host in [Some("evil.example"), Some("127.0.0.1"), Some("localhost:1")] {
            assert_eq!(fx.send("GET", &url, None, host).await.status, 403, "{host:?}");
        }
        // No Host header at all (hyper may refuse such a request before it gets here): the server's own answer is a refusal too.
        assert_eq!(fx.server.respond(&Method::GET, &HeaderMap::new(), &fx.path_of(&url), fx.port).await.status(), StatusCode::FORBIDDEN);
        let error = fx.server.lease_url(&fx.root.join("assets"), "../page.html", PageScope::Project, None).await.unwrap_err();
        assert!(error.message.contains("inside its folder"), "{}", error.message);
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn directory_links_cannot_expose_hidden_or_outside_files_but_public_assets_load() {
        let fx = Fx::new().await;
        let outside = fx._dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("page.html"), "OUTSIDE").unwrap();
        let links = [("hidden-link", fx.root.join(".git")), ("outside-link", outside), ("assets-link", fx.root.join("assets"))];
        for (name, target) in &links {
            if !link_dir(&fx.root.join(name), target) {
                return;
            }
        }
        let url = fx.project().await;
        assert_eq!(fx.get(&url, Some(&sibling(&url, "hidden-link/config.json"))).await.status, 404);
        assert_eq!(fx.get(&url, Some(&sibling(&url, "outside-link/page.html"))).await.status, 404);
        let asset = fx.get(&url, Some(&sibling(&url, "assets-link/style.css"))).await;
        assert_eq!(asset.status, 200);
        assert_eq!(asset.header("content-type"), Some("text/css; charset=utf-8"));
        assert_eq!(asset.text(), "p{color:red}");
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn a_selected_page_serves_only_that_page_never_its_neighbours() {
        let fx = Fx::new().await;
        std::fs::write(fx.root.join("data.json"), "{\"a\":1}").unwrap();
        let url = fx.file().await;
        assert_eq!(fx.get(&url, None).await.status, 200);
        for rel in ["data.json", "assets/style.css", "other.htm", "../shared/style.css", "..%2fprivate.csv", "assets%2fstyle.css", "%2ehidden.html"] {
            assert_eq!(fx.get(&url, Some(&sibling(&url, rel))).await.status, 404, "{rel}");
        }
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn a_service_worker_script_request_is_refused_while_the_same_file_is_a_plain_script() {
        let fx = Fx::new().await;
        std::fs::write(fx.root.join("sw.js"), "self.onfetch = () => {}").unwrap();
        let path = fx.path_of(&fx.project().await).replace("page.html", "sw.js");
        let mut headers = HeaderMap::new();
        headers.insert(HOST, HeaderValue::from_str(&fx.host()).unwrap());
        assert_eq!(fx.server.respond(&Method::GET, &headers, &path, fx.port).await.status(), StatusCode::OK);
        headers.insert("service-worker", HeaderValue::from_static("script"));
        assert_eq!(fx.server.respond(&Method::GET, &headers, &path, fx.port).await.status(), StatusCode::FORBIDDEN);
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn a_page_in_a_frame_notes_its_early_sounds_before_its_own_scripts_and_no_other_response_changes() {
        let fx = Fx::new().await;
        std::fs::write(fx.root.join("tune.html"), "<!doctype html><script>run()</script>").unwrap();
        let path = fx.path_of(&fx.url("tune.html", PageScope::Project).await);
        let ask = async |path: &str, dest: &'static str| {
            let mut headers = HeaderMap::new();
            headers.insert(HOST, HeaderValue::from_str(&fx.host()).unwrap());
            headers.insert("sec-fetch-dest", HeaderValue::from_static(dest));
            let response = fx.server.respond(&Method::GET, &headers, path, fx.port).await;
            let length: usize = response.headers()[CONTENT_LENGTH].to_str().unwrap().parse().unwrap();
            let body = response.into_body().collect().await.unwrap().to_bytes();
            assert_eq!(length, body.len());
            String::from_utf8(body.to_vec()).unwrap()
        };
        assert_eq!(ask(&path, "iframe").await, format!("<!doctype html><script>{EARLY_SOUND_SOURCE}</script><script>run()</script>"));
        assert_eq!(ask(&path, "document").await, "<!doctype html><script>run()</script>");
        assert_eq!(ask(&path.replace("tune.html", "assets/style.css"), "iframe").await, "p{color:red}");
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn a_player_can_seek_a_streamed_file_answers_one_byte_range_and_a_rewritten_page_none() {
        let fx = Fx::new().await;
        let clip: Vec<u8> = (0..2 * CHUNK as usize + 7).map(|at| (at % 251) as u8).collect();
        std::fs::write(fx.root.join("clip.mp4"), &clip).unwrap();
        std::fs::write(fx.root.join("empty.mp4"), "").unwrap();
        let path = fx.path_of(&fx.project().await);
        let ask = async |method: Method, name: &str, range: Option<&str>| {
            let mut headers = HeaderMap::new();
            headers.insert(HOST, HeaderValue::from_str(&fx.host()).unwrap());
            headers.insert("sec-fetch-dest", HeaderValue::from_static("iframe"));
            if let Some(range) = range {
                headers.insert("range", HeaderValue::from_str(range).unwrap());
            }
            let response = fx.server.respond(&method, &headers, &path.replace("page.html", name), fx.port).await;
            let header = |name: &str| response.headers().get(name).map(|value| value.to_str().unwrap().to_string());
            let told = (response.status().as_u16(), header("accept-ranges"), header("content-range"), header("content-length"));
            (told, response.into_body().collect().await.unwrap().to_bytes())
        };
        let size = clip.len();
        let bytes = || Some("bytes".to_string());
        let whole = (200, bytes(), None, Some(size.to_string()));
        let (told, body) = ask(Method::GET, "clip.mp4", None).await;
        assert_eq!(told, whole);
        assert!(body == clip);
        let from = CHUNK as usize - 3;
        for (range, start, end) in [
            ("bytes=0-", 0, size - 1),
            (&format!("bytes={from}-"), from, size - 1),
            ("bytes=5-9", 5, 9),
            ("bytes=5-99999999", 5, size - 1),
            ("bytes=-4", size - 4, size - 1),
            ("bytes=-99999999", 0, size - 1),
        ] {
            let told = (206, bytes(), Some(format!("bytes {start}-{end}/{size}")), Some((end - start + 1).to_string()));
            let (answer, body) = ask(Method::GET, "clip.mp4", Some(range)).await;
            assert_eq!(answer, told, "{range}");
            assert!(body == clip[start..=end], "{range}");
        }
        // What is no single range is no range: the whole file is the right answer to it.
        for range in ["bytes=9-5", "bytes=-", "bytes=0-1,4-5", "bytes=x-", "lines=0-1"] {
            assert_eq!(ask(Method::GET, "clip.mp4", Some(range)).await.0, whole, "{range}");
        }
        assert_eq!(ask(Method::HEAD, "clip.mp4", Some("bytes=5-9")).await, (whole, Bytes::new()));
        for (name, range, size) in [("clip.mp4", format!("bytes={size}-"), size), ("clip.mp4", "bytes=-0".into(), size), ("empty.mp4", "bytes=0-".into(), 0)] {
            let (told, _) = ask(Method::GET, name, Some(&range)).await;
            assert_eq!((told.0, told.2), (416, Some(format!("bytes */{size}"))), "{name} {range}");
        }
        // Its length is not the file's.
        let (told, page) = ask(Method::GET, "page.html", Some("bytes=0-3")).await;
        assert_eq!(told, (200, None, None, Some(page.len().to_string())));
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn a_sandboxed_page_carries_the_storage_shim_first_with_a_matching_length() {
        let fx = Fx::new().await;
        std::fs::write(fx.root.join("tabs.html"), "<!doctype html><html><head><title>탭</title></head><body><script>run()</script></body></html>").unwrap();
        let url = fx.url("tabs.html", file_scope()).await;
        let page = fx.get(&url, None).await;
        assert_eq!(page.status, 200);
        assert_eq!(page.header("content-security-policy"), Some("sandbox allow-scripts"));
        assert_eq!(page.header("allow-csp-from"), Some("*"));
        let text = page.text();
        assert!(text.find(SHIM_SOURCE).unwrap() < text.find("run()").unwrap());
        assert!(text.contains("<title>탭</title>"));
        assert_eq!(page.header("content-length").unwrap().parse::<usize>().unwrap(), page.body.len());
        let head = fx.send("HEAD", &url, None, Some(&fx.host())).await;
        assert_eq!(head.header("content-length").unwrap().parse::<usize>().unwrap(), page.body.len());
        assert!(head.body.is_empty());
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn a_folder_swapped_for_a_link_while_authorizing_cannot_serve_an_outside_file() {
        let fx = Fx::new().await;
        let outside = fx._dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.css"), "OUTSIDE").unwrap();
        std::fs::create_dir_all(fx.root.join("docs")).unwrap();
        std::fs::write(fx.root.join("docs/secret.css"), "INSIDE").unwrap();
        let url = fx.project().await;
        let docs = fx.root.join("docs");
        *fx.mock.hook.lock().unwrap() = Some(Box::new(move || {
            // Windows refuses to rename a folder holding an open file, which also stops the swap; elsewhere the swap happens.
            // Either way the file served is the one already open.
            if std::fs::rename(&docs, docs.with_file_name("docs-moved")).is_ok() {
                link_dir(&docs, &outside);
            }
        }));
        let asset = fx.get(&url, Some(&sibling(&url, "docs/secret.css"))).await;
        assert_eq!(asset.status, 200);
        assert_eq!(asset.text(), "INSIDE");
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn a_sandboxed_page_is_rewritten_from_the_file_it_opened_not_from_what_later_sits_at_its_path() {
        let fx = Fx::new().await;
        let url = fx.file().await;
        let root = fx.root.clone();
        *fx.mock.hook.lock().unwrap() = Some(Box::new(move || {
            if std::fs::rename(root.join("page.html"), root.join("page-moved.html")).is_ok() {
                std::fs::write(root.join("page.html"), "<p>REPLACED</p>").unwrap();
            }
        }));
        let page = fx.get(&url, None).await;
        assert_eq!(page.status, 200);
        assert!(page.text().contains("한글 페이지"));
        assert!(!page.text().contains("REPLACED"));
        assert_eq!(page.header("content-length").unwrap().parse::<usize>().unwrap(), page.body.len());
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn a_large_file_streams_whole_and_a_vanished_client_releases_the_handle() {
        let fx = Fx::new().await;
        let big = vec![b'a'; 3 * CHUNK as usize + 5];
        std::fs::write(fx.root.join("big.css"), &big).unwrap();
        let url = fx.project().await;
        let reply = fx.get(&url, Some(&sibling(&url, "big.css"))).await;
        assert_eq!(reply.status, 200);
        assert_eq!(reply.body, big);
        // The task that feeds a body ends, and drops the file, when the body is dropped.
        let file = Arc::new(File::open(fx.root.join("big.css")).unwrap());
        let (send, receive) = mpsc::channel(2);
        let task = tokio::spawn(pump(lanes(), file.clone(), 0, big.len() as u64, send));
        drop(receive);
        task.await.unwrap();
        assert_eq!(Arc::strong_count(&file), 1);
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_that_shrank_fails_its_body() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("short.css");
        std::fs::write(&path, "abc").unwrap();
        let (send, mut receive) = mpsc::channel(4);
        tokio::spawn(pump(lanes(), Arc::new(File::open(&path).unwrap()), 0, 10, send));
        assert_eq!(receive.recv().await.unwrap().unwrap(), Bytes::from("abc"));
        assert_eq!(receive.recv().await.unwrap().unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        assert!(receive.recv().await.is_none());
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn lease_expiry_is_absolute_rather_than_extended_by_traffic() {
        let (fx, clock) = Fx::with_manual_clock(Duration::from_secs(10)).await;
        let url = fx.project().await;
        assert_eq!(fx.get(&url, None).await.status, 200);
        clock.advance(Duration::from_secs(5));
        assert_eq!(fx.get(&url, None).await.status, 200);
        clock.advance(Duration::from_secs(5));
        assert_eq!(fx.get(&url, None).await.status, 404);
        let fresh = fx.project().await;
        assert_eq!(fx.get(&fresh, None).await.status, 200);
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn the_bounded_table_refreshes_on_an_authorized_get_or_head_not_on_issuance_order() {
        for method in ["GET", "HEAD"] {
            let fx = Fx::new().await;
            let mut urls = Vec::new();
            for _ in 0..MAX_LOCAL_PAGE_LEASES {
                urls.push(fx.file().await);
            }
            assert_eq!(fx.send(method, &urls[0], None, Some(&fx.host())).await.status, 200);
            let newest = fx.file().await;
            assert_eq!(fx.get(&urls[0], None).await.status, 200, "a recently used old URL survives ({method})");
            assert_eq!(fx.get(&urls[1], None).await.status, 404, "the least recently used URL is evicted ({method})");
            assert_eq!(fx.get(&newest, None).await.status, 200);
            assert_eq!(fx.get(&newest, Some(&sibling(&newest, "private.csv"))).await.status, 404);
        }
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn denied_paths_and_transient_authorization_errors_cannot_refresh_lru() {
        let fx = Fx::new().await;
        let oldest = fx.file().await;
        for _ in 1..MAX_LOCAL_PAGE_LEASES {
            fx.file().await;
        }
        assert_eq!(fx.get(&oldest, Some(&sibling(&oldest, "private.csv"))).await.status, 404);
        assert_eq!(fx.get(&oldest, Some(&sibling(&oldest, "%zz"))).await.status, 400);
        assert_eq!(fx.send("POST", &oldest, None, Some(&fx.host())).await.status, 405);
        assert_eq!(fx.send("GET", &oldest, None, Some("evil.example")).await.status, 403);
        fx.mock.refuse_with(Some(Refusal::Transient));
        assert_eq!(fx.get(&oldest, None).await.status, 503);
        fx.mock.refuse_with(None);
        fx.file().await;
        assert_eq!(fx.get(&oldest, None).await.status, 404);
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn authorization_after_expiry_owner_closure_or_eviction_cannot_revive_the_lease() {
        for cause in ["expiry", "owner closure", "capacity eviction"] {
            for fails in [false, true] {
                let (fx, clock) = Fx::with_manual_clock(Duration::from_secs(10)).await;
                let url = fx.server.lease_url(&fx.root, "page.html", file_scope(), Some("w1".into())).await.unwrap();
                let gate = fx.mock.gate();
                *gate.outcome.lock().unwrap() = fails.then_some(Refusal::Transient);
                let (port, path, host) = (fx.port, fx.path_of(&url), fx.host());
                let pending = tokio::spawn(async move { request(port, "GET", &path, Some(&host)).await });
                gate.entered.notified().await;
                match cause {
                    "expiry" => clock.advance(Duration::from_secs(11)),
                    "owner closure" => fx.server.revoke_owner("w1"),
                    _ => {
                        for _ in 0..MAX_LOCAL_PAGE_LEASES {
                            fx.server.lease_url(&fx.root, "page.html", file_scope(), None).await.unwrap();
                        }
                    }
                }
                gate.release.notify_one();
                assert_eq!(pending.await.unwrap().status, 404, "{cause} {fails}");
                assert_eq!(fx.get(&url, None).await.status, 404, "{cause} {fails}");
            }
        }
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn a_parallel_definite_denial_wins_over_an_older_successful_authorization() {
        let fx = Fx::new().await;
        let url = fx.file().await;
        let gate = fx.mock.gate();
        let (port, path, host) = (fx.port, fx.path_of(&url), fx.host());
        let pending = tokio::spawn(async move { request(port, "GET", &path, Some(&host)).await });
        gate.entered.notified().await;
        fx.mock.refuse_with(Some(Refusal::Denied));
        assert_eq!(fx.get(&url, None).await.status, 404);
        gate.release.notify_one();
        assert_eq!(pending.await.unwrap().status, 404);
        fx.mock.refuse_with(None);
        assert_eq!(fx.get(&url, None).await.status, 404);
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn head_malformed_encoding_and_methods_keep_the_same_boundary() {
        let fx = Fx::new().await;
        let url = fx.file().await;
        let head = fx.send("HEAD", &url, None, Some(&fx.host())).await;
        assert_eq!(head.status, 200);
        assert!(head.body.is_empty());
        assert!(head.header("content-length").unwrap().parse::<usize>().unwrap() > 0);
        assert_eq!(fx.send("HEAD", &url, Some(&sibling(&url, "private.csv")), Some(&fx.host())).await.status, 404);
        assert_eq!(fx.get(&url, Some(&sibling(&url, "%zz"))).await.status, 400);
        for method in ["POST", "PUT", "DELETE", "OPTIONS"] {
            assert_eq!(fx.send(method, &url, None, Some(&fx.host())).await.status, 405, "{method}");
        }
        assert_eq!(fx.get(&url, Some(&format!("{}?a=1#b", fx.path_of(&url)))).await.status, 200);
        assert_eq!(fx.get(&url, Some(&sibling(&url, "other.htm"))).await.status, 404);
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn a_failed_lookup_is_503_and_keeps_the_url_a_denial_does_not() {
        let fx = Fx::new().await;
        let url = fx.file().await;
        fx.mock.refuse_with(Some(Refusal::Transient));
        let busy = fx.get(&url, None).await;
        assert_eq!(busy.status, 503);
        assert_eq!(busy.text(), "503");
        assert_eq!(busy.header("cache-control"), Some("no-store"));
        assert_eq!(busy.header("content-type"), Some("text/plain; charset=utf-8"));
        fx.mock.refuse_with(None);
        assert_eq!(fx.get(&url, None).await.status, 200, "recovery must not need a new URL");
        fx.mock.refuse_with(Some(Refusal::Denied));
        assert_eq!(fx.get(&url, None).await.status, 404);
        fx.mock.refuse_with(None);
        assert_eq!(fx.get(&url, None).await.status, 404, "a definite denial stays revoked after recovery");
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn a_retargeted_alias_invalidates_the_pinned_url_and_a_transient_failure_keeps_it() {
        let fx = Fx::new().await;
        let other = fx._dir.path().join("other-site");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("page.html"), "<p>other</p>").unwrap();
        let alias = fx._dir.path().join("alias");
        if !link_dir(&alias, &other) {
            return;
        }
        let url = fx.server.lease_url(&alias, "page.html", file_scope(), None).await.unwrap();
        assert_eq!(fx.get(&url, None).await.status, 200);
        unlink_dir(&alias);
        assert_eq!(fx.get(&url, None).await.status, 503, "the canonical file exists but cannot be resolved through its alias");
        assert!(link_dir(&alias, &other));
        assert_eq!(fx.get(&url, None).await.status, 200);
        unlink_dir(&alias);
        assert!(link_dir(&alias, &fx.root));
        assert_eq!(fx.get(&url, None).await.status, 404);
        unlink_dir(&alias);
        assert!(link_dir(&alias, &other));
        assert_eq!(fx.get(&url, None).await.status, 404, "restoring a denied alias must not revive its old URL");
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn a_page_replaced_in_place_stays_served() {
        let fx = Fx::new().await;
        let url = fx.file().await;
        std::fs::write(fx.root.join("replacement.tmp"), "<p>updated</p>").unwrap();
        std::fs::rename(fx.root.join("replacement.tmp"), fx.root.join("page.html")).unwrap();
        assert!(fx.get(&url, None).await.text().contains("<p>updated</p>"));
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn only_visible_html_inside_the_folder_gets_a_lease_and_the_authority_decides_the_rest() {
        let fx = Fx::new().await;
        for rel in [".hidden.html", "private.csv", "assets/style.css", "../site/../x.html"] {
            let error = fx.server.lease_url(&fx.root, rel, PageScope::Project, None).await.unwrap_err();
            assert!(error.message.contains("visible HTML"), "{rel}: {}", error.message);
        }
        std::fs::create_dir_all(fx.root.join(".private")).unwrap();
        std::fs::write(fx.root.join(".private/page.html"), "secret").unwrap();
        if link_dir(&fx.root.join("alias"), &fx.root.join(".private")) {
            let error = fx.server.lease_url(&fx.root, "alias/page.html", PageScope::Project, None).await.unwrap_err();
            assert!(error.message.contains("visible HTML"));
        }
        let calls = fx.mock.calls.load(Ordering::SeqCst);
        fx.mock.refuse_with(Some(Refusal::Denied));
        let error = fx.server.lease_url(&fx.root, "page.html", PageScope::Project, None).await.unwrap_err();
        assert_eq!(error.reason.code(), DENIED_CODE);
        fx.mock.refuse_with(Some(Refusal::Transient));
        assert!(fx.server.lease_url(&fx.root, "page.html", PageScope::Project, None).await.is_err());
        assert_eq!(fx.mock.calls.load(Ordering::SeqCst), calls + 2);
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn closing_a_window_revokes_only_its_urls() {
        let fx = Fx::new().await;
        let first = fx.server.lease_url(&fx.root, "page.html", file_scope(), Some("w1".into())).await.unwrap();
        let second = fx.server.lease_url(&fx.root, "page.html", file_scope(), Some("w2".into())).await.unwrap();
        let third = fx.server.lease_url(&fx.root, "page.html", file_scope(), Some("w1".into())).await.unwrap();
        fx.server.revoke_owner("w1");
        assert_eq!(fx.get(&first, None).await.status, 404);
        assert_eq!(fx.get(&third, None).await.status, 404);
        assert_eq!(fx.get(&second, None).await.status, 200);
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn a_url_encodes_each_segment_and_the_port_is_remembered() {
        let fx = Fx::new().await;
        std::fs::create_dir_all(fx.root.join("my dir")).unwrap();
        std::fs::write(fx.root.join("my dir/한 page#1.html"), "<p>x</p>").unwrap();
        let url = fx.url("my dir\\한 page#1.html", PageScope::Project).await;
        assert!(url.ends_with("/my%20dir/%ED%95%9C%20page%231.html"), "{url}");
        assert_eq!(fx.get(&url, None).await.status, 200);
        let port_file = fx._dir.path().join("state").join("page.port");
        assert_eq!(crate::pageserver::ports::read_port_file(&port_file), Some(fx.port));
        assert_eq!(fx.server.origin().await.unwrap(), format!("http://127.0.0.1:{}", fx.port));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn virtual_page_buffers_drop_promptly_at_ttl_expiry_and_pins_are_pruned() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("site");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("page.html"), "<p>hi</p>").unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let lanes =
            Lanes { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io, cpu_bulk: tokens.cpu_bulk };
        let manual = ManualClock::new();
        let swept = Arc::new(tokio::sync::Notify::new());
        let server = PageServer::with_manual_clock(
            dir.path().join("page.port"),
            Arc::new(Mock::default()),
            lanes,
            Duration::from_secs(60),
            manual.clone(),
            Some(swept.clone()),
        );

        let files =
            Arc::new(BTreeMap::from([(INDEX.to_owned(), VirtualFile { bytes: b"<p>virtual</p>".to_vec().into(), content_type: HTML_TYPE.to_owned() })]));
        let weak_files = Arc::downgrade(&files);
        let _virtual_url = server.lease_virtual(files, Some("w1".into())).await.unwrap();
        let _file_url = server.lease_url(&root, "page.html", PageScope::Project, Some("w1".into())).await.unwrap();
        assert_eq!(server.leases.pin_count(), 1);
        assert_eq!(server.leases.len(), 2);

        // Wait for the background expiry sweeper to park after seeing both leases,
        // then advance past TTL with no further requests or inserts.
        manual.parked_with_leases(2).await;
        manual.advance(Duration::from_secs(60));
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let done = swept.notified();
                tokio::pin!(done);
                done.as_mut().enable();
                if weak_files.upgrade().is_none() && server.leases.pin_count() == 0 && server.leases.len() == 0 {
                    return;
                }
                done.await;
            }
        })
        .await
        .expect("expiry sweeper ran after clock advance");
        assert!(weak_files.upgrade().is_none(), "virtual buffer Arc dropped promptly on TTL expiry");
        assert_eq!(server.leases.len(), 0, "expired leases swept");
        assert_eq!(server.leases.pin_count(), 0, "expired pins pruned");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn revoke_owner_prunes_pins_immediately() {
        let fx = Fx::new().await;
        let _first = fx.server.lease_url(&fx.root, "page.html", file_scope(), Some("w1".into())).await.unwrap();
        let _second = fx.server.lease_url(&fx.root, "page.html", file_scope(), Some("w2".into())).await.unwrap();
        assert_eq!(fx.server.leases.pin_count(), 2);
        fx.server.revoke_owner("w1");
        assert_eq!(fx.server.leases.pin_count(), 1, "revoked owner's pin pruned immediately");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn lazy_expiry_prunes_pin_before_background_sweeper_runs() {
        let fx = Fx::with_ttl(Duration::from_secs(60)).await;
        let url = fx.server.lease_url(&fx.root, "page.html", file_scope(), Some("w1".into())).await.unwrap();
        let path = fx.path_of(&url);
        let token = path.split('/').nth(1).unwrap();
        assert_eq!(fx.server.leases.len(), 1);
        assert_eq!(fx.server.leases.pin_count(), 1);

        // Lazy expiry via Leases::active before expiry_task fires must drop both the lease and its pin.
        assert!(fx.server.leases.active(token, Instant::now() + Duration::from_secs(120)).is_none());
        assert_eq!(fx.server.leases.len(), 0);
        assert_eq!(fx.server.leases.pin_count(), 0, "lazy expiry leaves no orphan pin");

        // An HTTP request hitting an already-expired lease also leaves no orphan pin.
        let zero = Fx::with_ttl(Duration::ZERO).await;
        let expired_url = zero.server.lease_url(&zero.root, "page.html", file_scope(), Some("w1".into())).await.unwrap();
        assert_eq!(zero.get(&expired_url, None).await.status, 404);
        assert_eq!(zero.server.leases.len(), 0);
        assert_eq!(zero.server.leases.pin_count(), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_lease_insert_and_revoke_owner_leave_no_orphan_pins() {
        let fx = Fx::new().await;
        let server = fx.server.clone();
        let root = fx.root.clone();

        let inserters: Vec<_> = (0..4)
            .map(|_| {
                let server = server.clone();
                let root = root.clone();
                tokio::spawn(async move {
                    for _ in 0..40 {
                        let _ = server.lease_url(&root, "page.html", file_scope(), Some("w1".into())).await.unwrap();
                    }
                })
            })
            .collect();
        let revoker = {
            let server = server.clone();
            tokio::spawn(async move {
                for _ in 0..160 {
                    server.revoke_owner("w1");
                    tokio::task::yield_now().await;
                }
            })
        };

        for task in inserters {
            task.await.unwrap();
        }
        revoker.await.unwrap();
        server.revoke_owner("w1");
        assert_eq!(server.leases.len(), 0);
        assert_eq!(server.leases.pin_count(), 0, "concurrent revoke_owner and lease_url never orphan pins");
    }
}

#[cfg(test)]
pub(super) struct ManualClock {
    base: Instant,
    offset_ms: std::sync::atomic::AtomicU64,
    moved: tokio::sync::watch::Sender<u64>,
    parked_leases: tokio::sync::watch::Sender<usize>,
}

#[cfg(test)]
impl ManualClock {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            base: Instant::now(),
            offset_ms: std::sync::atomic::AtomicU64::new(0),
            moved: tokio::sync::watch::Sender::new(0),
            parked_leases: tokio::sync::watch::Sender::new(0),
        })
    }

    pub(super) fn now(&self) -> Instant {
        self.base + Duration::from_millis(self.offset_ms.load(std::sync::atomic::Ordering::SeqCst))
    }

    fn offset_of(&self, at: Instant) -> u64 {
        at.saturating_duration_since(self.base).as_millis() as u64
    }

    pub(super) fn advance(&self, delta: Duration) {
        let add = delta.as_millis() as u64;
        let now = self.offset_ms.fetch_add(add, std::sync::atomic::Ordering::SeqCst) + add;
        self.moved.send_replace(now);
    }

    pub(super) async fn parked_with_leases(&self, n: usize) {
        let mut rx = self.parked_leases.subscribe();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if *rx.borrow_and_update() >= n {
                    return;
                }
                rx.changed().await.expect("manual clock parked_leases channel open");
            }
        })
        .await
        .unwrap_or_else(|_| panic!("expiry sweeper did not park with {n} leases"));
    }

    /// Sleeps until `from_ms + ms`, anchored to the clock reading from `expire_due` so a concurrent
    /// `advance` between `expire_due` and `sleep` cannot push the target past the deadline.
    fn sleep_from(&self, from_ms: u64, ms: u64, leases: usize) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        let target = from_ms.saturating_add(ms);
        let mut moved = self.moved.subscribe();
        self.parked_leases.send_replace(leases);
        Box::pin(async move {
            loop {
                if *moved.borrow_and_update() >= target {
                    return;
                }
                if moved.changed().await.is_err() {
                    return;
                }
            }
        })
    }
}

pub struct PageServer {
    me: Weak<PageServer>,
    port_file: PathBuf,
    authority: Arc<dyn PageAuthority>,
    lanes: Lanes,
    ttl: Duration,
    #[cfg(test)]
    manual: Option<Arc<ManualClock>>,
    #[cfg(test)]
    swept: Option<Arc<tokio::sync::Notify>>,
    leases: Leases,
    listening: OnceCell<Listening>,
}
impl PageServer {
    pub fn new(port_file: PathBuf, authority: Arc<dyn PageAuthority>, lanes: Lanes) -> Arc<Self> {
        Self::with_ttl(port_file, authority, lanes, LOCAL_PAGE_TTL)
    }

    pub(super) fn with_ttl(port_file: PathBuf, authority: Arc<dyn PageAuthority>, lanes: Lanes, ttl: Duration) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            port_file,
            authority,
            lanes,
            ttl,
            #[cfg(test)]
            manual: None,
            #[cfg(test)]
            swept: None,
            leases: Leases::new(),
            listening: OnceCell::new(),
        })
    }

    #[cfg(test)]
    pub(super) fn with_manual_clock(
        port_file: PathBuf,
        authority: Arc<dyn PageAuthority>,
        lanes: Lanes,
        ttl: Duration,
        manual: Arc<ManualClock>,
        swept: Option<Arc<tokio::sync::Notify>>,
    ) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            port_file,
            authority,
            lanes,
            ttl,
            manual: Some(manual),
            swept,
            leases: Leases::new(),
            listening: OnceCell::new(),
        })
    }

    fn now(&self) -> Instant {
        #[cfg(test)]
        if let Some(manual) = &self.manual {
            return manual.now();
        }
        Instant::now()
    }

    /// `http://127.0.0.1:<port>`: the app frames visualize pages from this origin only, so its CSP names it exactly. Starts the listener.
    pub async fn origin(&self) -> WsResult<String> {
        let listening = self
            .listening
            .get_or_try_init(|| async {
                let port_file = self.port_file.clone();
                let (listener, port) = lanes::run_fallible(self.lanes.interactive, &CancellationToken::new(), move || super::http::bind(&port_file)).await?;
                let task = super::http::spawn_accept_loop(listener, self.me.clone(), port)?;
                let changed = self.leases.changed();
                let server = self.me.clone();
                #[cfg(test)]
                let manual = self.manual.clone();
                let expiry_task = mixdog_rt::spawn("pageserver-lease-expiry", mixdog_rt::TaskClass::Work, async move {
                    #[cfg(test)]
                    let last_sweep = std::sync::atomic::AtomicU64::new(0);
                    #[cfg(test)]
                    let last_len = std::sync::atomic::AtomicUsize::new(0);
                    crate::lease_end::run_deadlines(
                        &changed,
                        |ms| -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
                            #[cfg(test)]
                            if let Some(clock) = &manual {
                                return clock.sleep_from(
                                    last_sweep.load(std::sync::atomic::Ordering::SeqCst),
                                    ms,
                                    last_len.load(std::sync::atomic::Ordering::SeqCst),
                                );
                            }
                            Box::pin(mixdog_rt::time::sleep(Duration::from_millis(ms)))
                        },
                        || {
                            let server = server.upgrade()?;
                            let now = server.now();
                            #[cfg(test)]
                            if let Some(clock) = &server.manual {
                                last_sweep.store(clock.offset_of(now), std::sync::atomic::Ordering::SeqCst);
                            }
                            let next = server.leases.expire_due(now);
                            #[cfg(test)]
                            {
                                last_len.store(server.leases.len(), std::sync::atomic::Ordering::SeqCst);
                                if let Some(swept) = &server.swept {
                                    swept.notify_waiters();
                                }
                            }
                            next
                        },
                    )
                    .await;
                });
                Ok::<_, WsError>(Listening { origin: format!("http://127.0.0.1:{port}"), task, expiry_task })
            })
            .await?;
        Ok(listening.origin.clone())
    }

    /// A URL for the page `rel` under `root`, served under `scope`. The caller chooses the scope from verified authority, not from
    /// renderer input; a single-file lease never inherits a project's wider reach for the same root.
    pub async fn lease_url(&self, root: &Path, rel: &str, scope: PageScope, owner_id: Option<String>) -> WsResult<String> {
        let (location_root, page) = {
            let (root, rel) = (root.to_path_buf(), rel.to_string());
            lanes::run_fallible(self.lanes.interactive, &CancellationToken::new(), move || page_location(&root, &rel)).await?
        };
        let origin = self.origin().await?;
        self.check_scope(&scope, &page).await?;
        let path: Vec<String> =
            page.components().skip(location_root.components().count()).map(|part| percent_encode(&part.as_os_str().to_string_lossy())).collect();
        let now = self.now();
        let token = self.leases.insert_at(
            Lease {
                root: location_root,
                page,
                scope,
                owner_id,
                expires_at: now + self.ttl,
                pin: Some(Pinned { root: root.to_path_buf(), rel: rel.to_string() }),
            },
            now,
        );
        Ok(format!("{origin}/{token}/{}", path.join("/")))
    }

    /// A URL for an in-memory page: `files` (which must hold `index.html`) are all it serves, scripts run in an opaque origin as for a one-file
    /// lease, and nothing is read from disk. The lease has the same lifetime, capacity and owner revocation as any other.
    pub async fn lease_virtual(&self, files: Arc<BTreeMap<String, VirtualFile>>, owner_id: Option<String>) -> WsResult<String> {
        if !files.contains_key(INDEX) {
            return Err(WsError::invalid("A virtual page needs an index.html."));
        }
        let scope = PageScope::Virtual { files };
        self.check_scope(&scope, Path::new(INDEX)).await?;
        let origin = self.origin().await?;
        let now = self.now();
        let token =
            self.leases.insert_at(Lease { root: PathBuf::new(), page: PathBuf::from(INDEX), scope, owner_id, expires_at: now + self.ttl, pin: None }, now);
        Ok(format!("{origin}/{token}/{INDEX}"))
    }

    async fn check_scope(&self, scope: &PageScope, page: &Path) -> WsResult<()> {
        self.authority.check(scope, page).await.map_err(|refusal| match refusal {
            Refusal::Denied => WsError::coded(DENIED_CODE, "The page is not available."),
            Refusal::Transient => WsError::plain("The page permission could not be checked."),
        })
    }

    /// A closed window leaves no usable preview URL behind.
    pub fn revoke_owner(&self, owner_id: &str) {
        self.leases.revoke_owner(owner_id);
    }

    fn is_active(&self, token: &str) -> bool {
        self.leases.active(token, self.now()).is_some()
    }

    /// The answer to one request.
    pub(super) async fn respond(&self, method: &Method, headers: &HeaderMap, path: &str, port: u16) -> Response<PageBody> {
        // A browser names a service worker's script fetch with this header (a page's own script cannot set it): no page served here may
        // ever register one, whatever the tab's network policy, so nothing has to be cleared when the network is switched off.
        if headers.contains_key("service-worker") {
            return refuse(StatusCode::FORBIDDEN);
        }
        // The browser's own word, which no page can set.
        let framed = headers.get("sec-fetch-dest").is_some_and(|dest| dest.as_bytes() == b"iframe");
        match self.serve(method, headers, path, port, framed).await {
            Ok(response) => response,
            Err(status) => refuse(status),
        }
    }

    async fn serve(&self, method: &Method, headers: &HeaderMap, path: &str, port: u16, framed: bool) -> Result<Response<PageBody>, StatusCode> {
        let head = *method == Method::HEAD;
        if !head && *method != Method::GET {
            return Err(StatusCode::METHOD_NOT_ALLOWED);
        }
        // Only this loopback origin: a rebound DNS name never reaches the files.
        if headers.get(HOST).map(HeaderValue::as_bytes) != Some(format!("127.0.0.1:{port}").as_bytes()) {
            return Err(StatusCode::FORBIDDEN);
        }
        let mut parts = path.split('/').skip(1);
        let token = parts.next().unwrap_or_default();
        let lease = self.leases.active(token, self.now()).ok_or(StatusCode::NOT_FOUND)?;
        let segments = parts.map(percent_decode).collect::<Option<Vec<String>>>().ok_or(StatusCode::BAD_REQUEST)?;
        if let PageScope::Virtual { files } = &lease.scope {
            return self.serve_virtual(head, token, &lease, files.get(&segments.join("/")), framed).await;
        }
        let is_file_scope = matches!(lease.scope, PageScope::File { .. });
        let (file, location, size, mime) = self.open_leased_page(&lease, &segments).await?;
        self.authorize(token, &lease, &location).await?;
        // Successful GET/HEAD makes this lease most recently used. A bad path or a failed authorization never reaches this line.
        self.leases.touch(token);
        // Only a page document of a sandboxed lease or in a frame is rewritten; the rest streams.
        let page = if (is_file_scope || framed) && mime == HTML_TYPE {
            let file = file.try_clone().map_err(|_| StatusCode::NOT_FOUND)?;
            let bytes = lanes::run_fallible(self.lanes.interactive, &CancellationToken::new(), move || {
                let mut bytes = Vec::new();
                (&file).read_to_end(&mut bytes)?;
                Ok(bytes)
            })
            .await
            .map_err(|_| StatusCode::NOT_FOUND)?;
            // Expiry or owner closure during the read must not still return the page.
            if !self.is_active(token) {
                return Err(StatusCode::NOT_FOUND);
            }
            let bytes = if framed { with_early_sound(&bytes) } else { bytes };
            Some(Bytes::from(if is_file_scope { with_sandbox_storage_shim(&bytes) } else { bytes }))
        } else {
            None
        };
        let mime = HeaderValue::from_static(mime);
        if let Some(page) = page {
            let length = page.len() as u64;
            return Ok(page_response(if head { empty_body() } else { full_body(page) }, mime, length, is_file_scope));
        }
        // A player seeks only in what answers ranges.
        let Ok(range) = byte_range(headers.get(RANGE).filter(|_| !head), size) else {
            let mut response = refuse(StatusCode::RANGE_NOT_SATISFIABLE);
            response.headers_mut().insert(CONTENT_RANGE, HeaderValue::from_str(&format!("bytes */{size}")).map_err(|_| StatusCode::NOT_FOUND)?);
            return Ok(response);
        };
        let (start, end) = range.unwrap_or((0, size));
        let body = if head { empty_body() } else { ChunkBody::stream(self.lanes, file, start, end - start) };
        let mut response = page_response(body, mime, end - start, is_file_scope);
        response.headers_mut().insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        if range.is_some() {
            *response.status_mut() = StatusCode::PARTIAL_CONTENT;
            let told = HeaderValue::from_str(&format!("bytes {start}-{}/{size}", end - 1)).map_err(|_| StatusCode::NOT_FOUND)?;
            response.headers_mut().insert(CONTENT_RANGE, told);
        }
        Ok(response)
    }

    async fn open_leased_page(&self, lease: &Lease, segments: &[String]) -> Result<(File, PathBuf, u64, &'static str), StatusCode> {
        let mut target = lease.root.clone();
        target.extend(segments);
        let target = resolve(&target);
        let is_file_scope = matches!(lease.scope, PageScope::File { .. });
        if page_asset_type(&lease.root, &target, None).is_none() || (is_file_scope && comparable(&target) != comparable(&lease.page)) {
            return Err(StatusCode::NOT_FOUND);
        }
        let (file, location, size) = {
            let root = lease.root.clone();
            lanes::run_fallible(self.lanes.interactive, &CancellationToken::new(), move || {
                let opened = open_page_file(&target, &root)?;
                // A platform that cannot name an open file's location has only the path the open was made on.
                let location = opened_location(&opened.file).unwrap_or_else(|_| opened.path.clone());
                let size = opened.file.metadata()?.len();
                Ok((opened.file, location, size))
            })
            .await
            .map_err(|_| StatusCode::NOT_FOUND)?
        };
        // A link must obey the same boundary, hidden-path and file-type rules as the requested path.
        let mime = page_asset_type(&lease.root, &location, None).ok_or(StatusCode::NOT_FOUND)?;
        if is_file_scope && comparable(&location) != comparable(&lease.page) {
            return Err(StatusCode::NOT_FOUND);
        }
        Ok((file, location, size, mime))
    }

    /// One file of a virtual lease: only the names it was made with, the same authorization and lease bookkeeping as a file, and the shim
    /// on its HTML document.
    async fn serve_virtual(&self, head: bool, token: &str, lease: &Lease, file: Option<&VirtualFile>, framed: bool) -> Result<Response<PageBody>, StatusCode> {
        let file = file.ok_or(StatusCode::NOT_FOUND)?;
        let content_type = HeaderValue::from_str(&file.content_type).map_err(|_| StatusCode::NOT_FOUND)?;
        self.authorize(token, lease, Path::new(INDEX)).await?;
        self.leases.touch(token);
        let body = match (file.is_html(), framed) {
            (true, true) => Bytes::from(with_sandbox_storage_shim(&with_early_sound(&file.bytes))),
            (true, false) => Bytes::from(with_sandbox_storage_shim(&file.bytes)),
            (false, _) => Bytes::copy_from_slice(&file.bytes),
        };
        let length = body.len() as u64;
        let body = if head { empty_body() } else { full_body(body) };
        Ok(page_response(body, content_type, length, true))
    }

    /// The lease's authority and its pinned page, then the lease itself: expiry, eviction or owner closure while those awaited win over a
    /// late success, and a definite denial revokes.
    async fn authorize(&self, token: &str, lease: &Lease, file: &Path) -> Result<(), StatusCode> {
        let verdict = match self.authority.check(&lease.scope, file).await {
            Ok(()) => self.recheck_pin(lease).await,
            Err(refusal) => Err(refusal),
        };
        match verdict {
            Ok(()) => {}
            Err(Refusal::Denied) => {
                self.leases.revoke(token);
                return Err(StatusCode::NOT_FOUND);
            }
            // A timeout or failed lookup denies this response, not future attempts; expiry still wins over it.
            Err(Refusal::Transient) => return Err(if self.is_active(token) { StatusCode::SERVICE_UNAVAILABLE } else { StatusCode::NOT_FOUND }),
        }
        if self.is_active(token) { Ok(()) } else { Err(StatusCode::NOT_FOUND) }
    }

    /// The page the lease was made for must still be the real file at its path: a retargeted folder link or page alias is a denial, a
    /// path that cannot be resolved just now is not.
    async fn recheck_pin(&self, lease: &Lease) -> Result<(), Refusal> {
        let Some(pin) = lease.pin.clone() else { return Ok(()) };
        let current = lanes::run_fallible(self.lanes.interactive, &CancellationToken::new(), move || page_location(&pin.root, &pin.rel)).await;
        match current {
            Ok((root, page)) if root == lease.root && page == lease.page => Ok(()),
            Ok(_) => Err(Refusal::Denied),
            Err(error) if error.reason.code() == DENIED_CODE => Err(Refusal::Denied),
            Err(_) => Err(Refusal::Transient),
        }
    }
}
impl ChunkBody {
    fn stream(lanes: Lanes, file: File, start: u64, length: u64) -> PageBody {
        let (send, chunks) = mpsc::channel(2);
        tokio::spawn(pump(lanes, Arc::new(file), start, length, send));
        ChunkBody { chunks }.boxed()
    }
}
/// Sends `length` bytes of `file` from `start` as chunks. A file that ends early fails the body, so the client sees a truncated response, not
/// a short one passed off as whole.
async fn pump(lanes: Lanes, file: Arc<File>, start: u64, length: u64, send: mpsc::Sender<io::Result<Bytes>>) {
    let cancel = CancellationToken::new();
    let mut remaining = length;
    while remaining > 0 {
        let (file, at, want) = (file.clone(), start + (length - remaining), remaining.min(CHUNK) as usize);
        let read = lanes::run(lanes.interactive, &cancel, move || {
            let mut buffer = vec![0u8; want];
            (&*file).seek(SeekFrom::Start(at))?;
            let read = (&*file).read(&mut buffer)?;
            buffer.truncate(read);
            Ok::<_, io::Error>(Bytes::from(buffer))
        })
        .await;
        let chunk = match read {
            Ok(Ok(chunk)) if chunk.is_empty() => Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
            Ok(result) => result,
            Err(error) => Err(io::Error::other(error.message)),
        };
        let failed = chunk.is_err();
        remaining = remaining.saturating_sub(chunk.as_ref().map_or(0, |chunk| chunk.len() as u64));
        if send.send(chunk).await.is_err() || failed {
            return;
        }
    }
}
