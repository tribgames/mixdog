pub mod html_document;
pub mod pdf;
pub mod pptx;
pub mod pptx_session;
pub mod script_runtime;
mod system;

use std::future::Future;
use std::path::Path;

use mixdog_js::{is_js_space, js_to_lowercase, js_trim, value_to_string};
use mixdog_office_author::html_browser::RunError;
use mixdog_office_author::source_drift::{HtmlSource, edits_replaced_by_author};
use mixdog_office_base::values::truthy;
use mixdog_rt::CancellationToken;
use serde_json::{Map, Value};

pub use self::pptx_session::AuthorError;
pub use self::system::SystemAuthor;
use crate::session::registry::lock;
use crate::session::{Session, SessionHandle};

/// What one call of the action carries beside its arguments: the folder relative paths are taken against and the call's
/// cancellation (`{ cwd, dataDir, signal }`; the data directory is the host's).
#[derive(Clone, Copy, Debug, Default)]
pub struct AuthorCall<'a> {
    pub cwd: &'a str,
    pub signal: Option<&'a CancellationToken>,
}

/// What staging, landing and the release of a session need: the files of the call and the registry's sessions.
pub trait StageHost {
    /// The file exists.
    fn exists(&self, path: &Path) -> impl Future<Output = bool>;
    fn read_text(&self, path: &Path) -> impl Future<Output = Result<String, String>>;
    /// `mkdir(parent, { recursive: true })` then `mkdtemp(join(parent, prefix))`: a new empty folder of the call's own.
    fn make_directory(&self, parent: &Path, prefix: &str) -> impl Future<Output = Result<std::path::PathBuf, String>>;
    fn copy_file(&self, from: &Path, to: &Path) -> impl Future<Output = Result<(), String>>;
    /// `rm(path, { force: true })`: a file that cannot be removed is left.
    fn remove_file(&self, path: &Path) -> impl Future<Output = ()>;
    /// `rm(path, { recursive: true, force: true })`: a folder that cannot be removed is left.
    fn remove_dir_all(&self, path: &Path) -> impl Future<Output = ()>;
    /// Synchronous best-effort removal used when a call's future is dropped before normal completion.
    fn remove_dir_all_now(&self, path: &Path);

    /// `officeSessionForDocument(target)`.
    fn session_for_document(&self, target: &str) -> Option<SessionHandle>;
    /// `releaseOfficeSession(session)`.
    fn release_session(&self, handle: &SessionHandle);
    /// `closeSession(session, { save: false, signal })`: the Microsoft Office document closed without saving.
    fn close_session(&self, handle: &SessionHandle, signal: Option<&CancellationToken>) -> impl Future<Output = Result<(), String>>;
}

/// What the author action needs of the machine and of the rest of the engine.
pub trait AuthorHost: StageHost {
    /// The call's write ledger (`noteOfficeWrite`): told of a file before it is written.
    fn note_write(&self, path: &Path);
    /// `new Date().toISOString()` of the host's clock.
    fn now_iso(&self) -> String;

    /// `callMicrosoftOffice(request, { signal })`: the host's answer as JSON, its failures in the same shape.
    fn office_call(&self, request: &Value, signal: Option<&CancellationToken>) -> impl Future<Output = Value>;
    /// `createAuthoredSession(args, cwd, dataDir, target)`.
    fn create_authored_session(&self, args: &Value, target: &str, signal: Option<&CancellationToken>) -> impl Future<Output = Result<SessionHandle, String>>;
    /// `registerHtmlPdfSession(args, dataDir, target, { targetExisted, receipt })`.
    fn register_html_pdf_session(&self, args: &Value, target: &str, target_existed: bool, receipt: Value) -> Result<SessionHandle, String>;
    /// `releaseOverwrittenSession(target, true)`.
    fn release_overwritten_session(&self, target: &str) -> impl Future<Output = Result<(), String>>;

    /// `snapshotPortableOoxml(path, 'pptx', {})`: the staged deck read with the portable reader whatever backend holds it.
    fn snapshot_deck(&self, path: &Path) -> impl Future<Output = Result<Value, String>>;
    /// `snapshotPdf(path, { maxChars: 100000, outline: false }).pages`: `{ index, text }` of each page.
    fn snapshot_pdf_pages(&self, path: &Path) -> impl Future<Output = Result<Vec<Value>, String>>;

    /// `runPptxAuthoringScript(script, output, { cwd })`: a pptxgenjs script run to `output`. Answers the run as Node's
    /// object (`ok`, `output`, `bytes`, `logs`, `kit`, `elapsedMs`, or `ok: false` with `error`, `logs`, `elapsedMs`); an
    /// `Err` says the script runtime is not available.
    fn run_pptx_script(&self, script: &str, output: &Path, cwd: &Path) -> impl Future<Output = Result<Value, String>>;
    /// `runPptxHtmlAuthoring(html, output, { target, signal, prepare })`; `frame` is a PDF's designed pages (the sheet is the
    /// canvas). Each `run_*_html` writes the browser's page pictures into `pictures`, the call's own folder ([`author`]).
    fn run_pptx_html(
        &self,
        html: &str,
        output: &Path,
        target: &Path,
        pictures: &Path,
        signal: Option<&CancellationToken>,
        frame: bool,
    ) -> impl Future<Output = Result<Value, RunError>>;
    fn run_docx_html(
        &self,
        html: &str,
        output: &Path,
        target: &Path,
        pictures: &Path,
        signal: Option<&CancellationToken>,
    ) -> impl Future<Output = Result<Value, RunError>>;
    fn run_xlsx_html(
        &self,
        html: &str,
        output: &Path,
        target: &Path,
        pictures: &Path,
        signal: Option<&CancellationToken>,
    ) -> impl Future<Output = Result<Value, RunError>>;
    /// `printHtmlPdf(html, output, { sourcePath, properties, frame, signal })`.
    fn print_pdf(
        &self,
        html: &str,
        output: &Path,
        source_path: &Path,
        properties: &Value,
        frame: bool,
        signal: Option<&CancellationToken>,
    ) -> impl Future<Output = Result<Value, RunError>>;

    /// `inlineOfficeAudit(session, { exclude })`: `None` for a format with no package to measure.
    fn inline_audit(&self, handle: &SessionHandle, exclude: &[String]) -> impl Future<Output = Option<Value>>;
    /// `render(session, args, cwd)`.
    fn render(&self, handle: &SessionHandle, args: &Value, cwd: &Path) -> impl Future<Output = Result<Value, String>>;
    /// `readCompositionReceipt(session)`: `None` when the deck cannot be read.
    fn read_composition_receipt(&self, handle: &SessionHandle) -> impl Future<Output = Option<Value>>;
    /// `receiptForDelivery(receipt, session)`: the receipt as the result carries it, the session's memory of what it last sent
    /// updated.
    fn receipt_for_delivery(&self, handle: &SessionHandle, receipt: &Value) -> Value;
    /// `writeHtmlComparisons(target, pictures, htmlShots, renderedImages)`.
    fn write_html_comparisons(
        &self,
        target: &Path,
        pictures: &Path,
        html_shots: &Value,
        rendered_images: &[Value],
    ) -> impl Future<Output = Result<Vec<Value>, String>>;
    /// `measureHtmlDrift(htmlShots, htmlText, renderedImages)`.
    fn measure_html_drift(&self, html_shots: &Value, html_text: &Value, rendered_images: &[Value]) -> impl Future<Output = Result<Value, String>>;
    /// The bytes of a file (a page image).
    fn read_bytes(&self, path: &Path) -> impl Future<Output = Result<Vec<u8>, String>>;
    fn write_bytes(&self, path: &Path, bytes: Vec<u8>) -> impl Future<Output = Result<(), String>>;
    /// The comparison image of one page of a Word or Excel document: the browser's picture on the left, the Office render on
    /// the right ([`html_document::comparison_sheet`], on the compute lane).
    fn compose_comparison(&self, left: Option<Vec<u8>>, right: Option<Vec<u8>>) -> impl Future<Output = Result<Vec<u8>, String>>;
}

/// `String(value || '')`.
pub(crate) fn text_of(value: Option<&Value>) -> String {
    value.filter(|value| truthy(value)).map(value_to_string).unwrap_or_default()
}

/// `String(args.path || args.output || '').trim()`.
pub(crate) fn requested_path(args: &Value) -> String {
    let path = text_of(args.get("path"));
    let chosen = if path.is_empty() { text_of(args.get("output")) } else { path };
    js_trim(&chosen).to_owned()
}

/// `String(args.script || '').trim()`.
pub(crate) fn script_of(args: &Value) -> String {
    js_trim(&text_of(args.get("script"))).to_owned()
}

/// The script the call sent, untrimmed (`String(args.script)`).
pub(crate) fn script_source(args: &Value) -> String {
    text_of(args.get("script"))
}

/// A flag the call names `false` / `true` (`args.audit === false`).
pub(crate) fn flag_is(args: &Value, name: &str, expected: bool) -> bool {
    args.get(name) == Some(&Value::Bool(expected))
}

/// The keys of `source` that are present, in the order given (`{ a: x.a, b: x.b }` with `undefined` left out by the JSON).
pub(crate) fn pick(source: &Value, keys: &[&str]) -> Map<String, Value> {
    let mut picked = Map::new();
    for key in keys {
        if let Some(value) = source.get(*key) {
            picked.insert((*key).to_owned(), value.clone());
        }
    }
    picked
}

/// The arguments a render is given from the call: `{ pages, maxWidth }`.
pub(crate) fn render_args(args: &Value) -> Value {
    Value::Object(pick(args, &["pages", "maxWidth"]))
}

/// HTML opens with markup (a doctype, a comment, an element); a pptxgenjs script never does (`/^\s*</`).
pub(crate) fn opens_with_markup(source: &str) -> bool {
    source.trim_start_matches(is_js_space).starts_with('<')
}

/// `markAuthoredFromHtml(session, sourcePath)`: the session records the HTML its file was just built from and counts edits
/// from here.
pub(crate) fn mark_authored_from_html(handle: &SessionHandle, source_path: &str) {
    let mut session = lock(handle);
    let mut source = HtmlSource { source: session.authored.html_source.clone(), edits: session.authored.html_source_edits as f64 };
    source.mark_authored_from_html(source_path);
    session.authored.html_source = source.source;
    session.authored.html_source_edits = 0;
}

/// `editsReplacedByAuthor(session)`: what the previous session had edited past its HTML.
pub(crate) fn replaced_edits_of(held: Option<&SessionHandle>) -> Option<Value> {
    let source = held.map(|handle| {
        let session = lock(handle);
        HtmlSource { source: session.authored.html_source.clone(), edits: session.authored.html_source_edits as f64 }
    });
    edits_replaced_by_author(source.as_ref())
}

/// The refusal of a target that is already there and was not named for replacement.
fn target_exists(target: &str) -> AuthorError {
    AuthorError::Failed(format!("author target already exists: {target}; pass overwrite:true to replace it"))
}

/// `{ ...args, mode }`: the arguments the authored session is opened with.
fn with_mode(args: &Value, mode: &str) -> Value {
    let mut session_args = args.clone();
    if let Value::Object(fields) = &mut session_args {
        fields.insert("mode".into(), Value::String(mode.to_owned()));
    }
    session_args
}

const HTML_FAILED_NEXT_ACTION: &str = "Fix the HTML the error names and call author again.";

/// The answer of an HTML run that did not finish: nothing landed.
fn html_failed_result(target: &str, html_source: Option<&str>, error: Option<&Value>, elapsed: Option<&Value>) -> Value {
    let mut result = Map::new();
    result.insert("ok".into(), Value::Bool(false));
    result.insert("reason".into(), Value::from("html_failed"));
    result.insert("output".into(), Value::from(target));
    if let Some(source) = html_source {
        result.insert("htmlSource".into(), Value::from(source));
    }
    if let Some(error) = error {
        result.insert("error".into(), error.clone());
    }
    if let Some(elapsed) = elapsed {
        result.insert("elapsedMs".into(), elapsed.clone());
    }
    result.insert("nextAction".into(), Value::from(HTML_FAILED_NEXT_ACTION));
    Value::Object(result)
}

/// The head of a landed document's answer: the session that holds it.
fn session_result(session: &Session) -> Map<String, Value> {
    let mut result = Map::new();
    result.insert("ok".into(), Value::Bool(true));
    result.insert("session".into(), Value::from(session.id.clone()));
    result.insert("mode".into(), Value::from(session.mode.as_str()));
    result.insert("backend".into(), Value::from(session.backend.as_str()));
    result
}

/// The page images of a render, with their pixels (`_images`), as the tool layer attaches them.
fn render_images(rendered: &Value) -> Value {
    match rendered.get("_images") {
        Some(Value::Array(images)) => Value::Array(images.clone()),
        _ => Value::Array(Vec::new()),
    }
}

/// The inline audit failed: its own next step comes before any other.
fn audit_failed(audit: Option<&Value>) -> bool {
    audit.and_then(|audit| audit.get("status")).and_then(Value::as_str) == Some("fail")
}

fn audit_next_action(audit: Option<&Value>) -> String {
    audit.and_then(|audit| audit.get("nextAction")).map(value_to_string).unwrap_or_default()
}

/// The next step of a render whose audit failed.
fn failed_audit_after_render(audit: Option<&Value>) -> String {
    format!("{} The rendered pages are attached; the visual read starts once the audit passes.", audit_next_action(audit))
}

/// Which route a target takes (`authorAction`): by its extension, a PDF, a Word or Excel document from HTML, and anything else
/// a deck.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Pptx,
    Pdf,
    HtmlDocument,
}

impl Route {
    pub fn of(args: &Value) -> Self {
        let path = text_of(args.get("path"));
        let named = if path.is_empty() { text_of(args.get("output")) } else { path };
        let extension = match named.rfind('.') {
            Some(dot) if dot > named.rfind(['/', '\\']).map_or(0, |slash| slash + 1) => js_to_lowercase(&named[dot..]),
            _ => String::new(),
        };
        match extension.as_str() {
            ".pdf" => Self::Pdf,
            ".docx" | ".xlsx" => Self::HtmlDocument,
            _ => Self::Pptx,
        }
    }
}

struct PictureFolderGuard<'a, H: StageHost> {
    host: &'a H,
    path: Option<std::path::PathBuf>,
}

impl<'a, H: StageHost> PictureFolderGuard<'a, H> {
    fn new(host: &'a H, path: std::path::PathBuf) -> Self {
        Self { host, path: Some(path) }
    }

    fn path(&self) -> &Path {
        self.path.as_deref().expect("guard holds path until disarmed")
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl<H: StageHost> Drop for PictureFolderGuard<'_, H> {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            self.host.remove_dir_all_now(&path);
        }
    }
}

/// Replaces any prior compare picture folders held by `handle` with `pictures` so the returned
/// compare paths stay readable until the session is re-authored, closed, or shut down.
pub(crate) async fn retain_session_pictures<H: StageHost>(host: &H, handle: &SessionHandle, pictures: &Path) {
    let previous = {
        let mut session = lock(handle);
        let old = std::mem::take(&mut session.authored.picture_dirs);
        session.authored.picture_dirs.push(pictures.to_path_buf());
        old
    };
    for dir in previous {
        if dir != pictures {
            host.remove_dir_all(&dir).await;
        }
    }
}

fn pid_alive_or_unknown(pid: u32) -> bool {
    if pid == 0 {
        return true;
    }
    #[cfg(unix)]
    {
        // SAFETY: signal 0 only probes the process table.
        let found = unsafe { libc::kill(pid as libc::pid_t, 0) };
        found == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, GetLastError};
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        const STILL_ACTIVE: u32 = 259;
        // SAFETY: plain handle calls; handle is closed before returning.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return GetLastError() != ERROR_INVALID_PARAMETER;
            }
            let mut code = 0u32;
            let known = GetExitCodeProcess(handle, &mut code) != 0;
            CloseHandle(handle);
            !known || code == STILL_ACTIVE
        }
    }
}

/// Removes leftover `mixdog-author-pictures-<pid>-*` folders in `parent` whose owning process has
/// exited (crash recovery), while leaving folders owned by live processes untouched.
pub fn sweep_stale_picture_dirs_in(parent: &Path) {
    let Ok(entries) = mixdog_fsio::read_dir(&mixdog_fsio::Unlaned, parent) else { return };
    let current_pid = std::process::id();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(rest) = name.strip_prefix(CALL_PICTURES_PREFIX) else { continue };
        let stale = match rest.split_once('-').and_then(|(pid, _)| pid.parse::<u32>().ok()) {
            Some(pid) if pid == current_pid => false,
            Some(pid) => !pid_alive_or_unknown(pid),
            None => entry
                .metadata(&mixdog_fsio::Unlaned)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|at| at.elapsed().ok())
                .is_some_and(|age| age > std::time::Duration::from_secs(3600)),
        };
        if stale {
            let _ = mixdog_fsio::remove_dir_all(&mixdog_fsio::Unlaned, &entry.path());
        }
    }
}

/// Runs the crash-recovery sweep on `std::env::temp_dir()` once per process.
pub(crate) fn sweep_stale_picture_dirs_once() {
    static SWEPT: std::sync::Once = std::sync::Once::new();
    SWEPT.call_once(|| sweep_stale_picture_dirs_in(&std::env::temp_dir()));
}

/// The `author` action (`authorAction` of `core/office-sessionless-actions.mjs`): the write receipts of the document and the
/// sidecars kept beside it, then the route its extension names. Answers Node's result object; its `_images` are what the tool
/// layer attaches to the answer.
pub async fn author<H: AuthorHost>(host: &H, args: &Value, call: &AuthorCall<'_>) -> Result<Value, AuthorError> {
    sweep_stale_picture_dirs_once();
    let route = Route::of(args);
    // The authored document and the sidecars kept beside it; per-page images report themselves.
    for name in ["path", "output"] {
        let value = text_of(args.get(name));
        if js_trim(&value).is_empty() {
            continue;
        }
        let target = crate::session::working_copy::full_path(js_trim(&value), call.cwd)?;
        for path in [target.clone(), format!("{target}.mixdog-source.html"), format!("{target}.mixdog-html.pdf")] {
            host.note_write(Path::new(&path));
        }
    }
    // The browser's page pictures and comparison sheets go to a PID-tagged temp folder, never the
    // document's. When the authored result returns compare images for the review step, ownership
    // transfers to the open session (removed on re-author, close, or shutdown; swept on next start
    // after a crash). Every other exit or dropped future removes the folder immediately.
    let prefix = format!("{CALL_PICTURES_PREFIX}{}-", std::process::id());
    let pictures = host.make_directory(&std::env::temp_dir(), &prefix).await?;
    let mut pictures_guard = PictureFolderGuard::new(host, pictures);
    let outcome = match route {
        Route::Pdf => pdf::author_pdf(host, args, call, pictures_guard.path()).await,
        Route::HtmlDocument => html_document::author_html_document(host, args, call, pictures_guard.path()).await,
        Route::Pptx => pptx::author_pptx(host, args, call, pictures_guard.path()).await,
    };
    let retained_by_session = outcome
        .as_ref()
        .ok()
        .and_then(|value| value.get("output").and_then(Value::as_str))
        .and_then(|target| host.session_for_document(target))
        .is_some_and(|session| lock(&session).authored.picture_dirs.iter().any(|dir| dir == pictures_guard.path()));
    if !retained_by_session {
        host.remove_dir_all(pictures_guard.path()).await;
    }
    pictures_guard.disarm();
    outcome
}

/// The prefix of the temporary folder an `author` call keeps its page pictures in.
const CALL_PICTURES_PREFIX: &str = "mixdog-author-pictures-";

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_extension_names_the_route() {
        assert_eq!(Route::of(&json!({ "path": "a/report.PDF" })), Route::Pdf);
        assert_eq!(Route::of(&json!({ "output": "report.docx" })), Route::HtmlDocument);
        assert_eq!(Route::of(&json!({ "path": "report.xlsx" })), Route::HtmlDocument);
        assert_eq!(Route::of(&json!({ "path": "deck.pptx" })), Route::Pptx);
        assert_eq!(Route::of(&json!({ "path": "dir.pdf/deck" })), Route::Pptx);
        assert_eq!(Route::of(&json!({})), Route::Pptx);
    }

    #[test]
    fn html_opens_with_markup_and_a_script_never_does() {
        assert!(opens_with_markup("  \n<!doctype html>"));
        assert!(opens_with_markup("<!-- BRIEF -->"));
        assert!(!opens_with_markup("const pptxgen = require('pptxgenjs');"));
        assert!(!opens_with_markup(""));
    }

    #[test]
    fn the_requested_path_is_the_path_then_the_output() {
        assert_eq!(requested_path(&json!({ "path": " a.pptx ", "output": "b.pptx" })), "a.pptx");
        assert_eq!(requested_path(&json!({ "output": "b.pptx" })), "b.pptx");
        assert_eq!(requested_path(&json!({ "path": "  " })), "");
        assert_eq!(script_of(&json!({ "script": "  <p>  " })), "<p>");
    }
}
