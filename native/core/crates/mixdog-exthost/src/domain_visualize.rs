//! The `visualize/command` domain: the visualize panel's tab commands (activate, close, version,
//! restore, network, reopen, render, blocked, history, export, thumbnail), validated exactly as the
//! desktop's `requiredVisualizeTabCommand` did (`ipc-validation.ts`) and forwarded to the host as
//! `host/visualize/command{action, input}`. A paired phone (relay origin) is held to the extra
//! limits and the narrower answer of `remote-visualize.ts`.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::DomainService;
use mixdog_core_api::HostCapability;
use mixdog_core_api::HostChannel;
use mixdog_core_api::Reply;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::service::Admit;
use mixdog_js::js_trim as trim_js;
use mixdog_js::slice_utf16;
use mixdog_js::utf16_len as len16;
use mixdog_protocol::Origin;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::AssetAsk;
use crate::PageAsk;
use crate::PanePages;
use crate::PaneScope;
use crate::TabPane;
use crate::VisualizePanes;
use crate::host_forward::forward;
use crate::visualize_panes::MAX_PANES;

const ACTIONS: &str = "visualize command action must be activate, close, version, restore, network, reopen, render, blocked, history, export, or thumbnail.";
const INLINE_KINDS: [&str; 5] = ["mermaid", "svg", "chart", "html", "markdown"];
const MAX_INLINE_SOURCE: usize = 512 * 1024;
const MAX_SESSION_ID: usize = 256;
/// The most files one `paneAssets` names (`mixdog_workspace::visualize_pane::ASSETS_MAX`).
const ASSETS_MAX: usize = 256;
const THUMBNAIL_PREFIX: &str = "data:image/png;base64,";
const THUMBNAIL_MAX_BYTES: usize = 60 * 1024;

type Checked<T> = Result<T, String>;

/// `Number.isInteger` on a JSON value.
fn integer(value: &Value) -> Option<i64> {
    if let Some(n) = value.as_i64() {
        return Some(n);
    }
    let f = value.as_f64()?;
    (f.is_finite() && f.fract() == 0.0 && f.abs() < 9.0e15).then_some(f as i64)
}

fn required_string(value: Option<&Value>, name: &str, maximum: usize) -> Checked<String> {
    let Some(Value::String(text)) = value else {
        return Err(format!("{name} must be a string."));
    };
    let text = trim_js(text);
    if text.is_empty() || len16(text) > maximum {
        return Err(format!("{name} is invalid."));
    }
    Ok(text.to_owned())
}

pub(crate) fn required_session_id(value: Option<&Value>) -> Checked<String> {
    let Some(Value::String(text)) = value else {
        return Err("session id must be a string.".to_owned());
    };
    let id = trim_js(text);
    let pattern = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if id.is_empty() || len16(id) > MAX_SESSION_ID || !pattern {
        return Err("session id is invalid.".to_owned());
    }
    Ok(id.to_owned())
}

fn pane_index(value: Option<&Value>) -> Checked<i64> {
    value.and_then(integer).filter(|n| (0..=15).contains(n)).ok_or_else(|| "visualize pane index is invalid.".to_owned())
}

fn version_number(value: Option<&Value>) -> Checked<i64> {
    value.and_then(integer).filter(|n| (1..=1_000_000_000).contains(n)).ok_or_else(|| "visualize version must be a positive integer.".to_owned())
}

/// A URL scheme prefix such as `https://`.
fn has_url_scheme(target: &str) -> bool {
    let Some(end) = target.find("://") else { return false };
    let scheme = &target[..end];
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
}

/// The renderer's command, validated: `{ sessionId, tabId, action, ... }` with only the fields the
/// action carries.
pub fn required_tab_command(value: &Value) -> Checked<Map<String, Value>> {
    let empty = Map::new();
    let command = value.as_object().unwrap_or(&empty);
    let action = match command.get("action").and_then(Value::as_str) {
        Some(a @ ("activate" | "close" | "version" | "restore" | "network" | "reopen" | "render" | "blocked" | "history" | "export" | "thumbnail")) => a,
        _ => return Err(ACTIONS.to_owned()),
    };
    let mut out = Map::new();
    let session = required_session_id(command.get("sessionId"))?;
    let tab = if action == "history" { String::new() } else { required_string(command.get("tabId"), "visualize tab id", 64)? };
    out.insert("sessionId".into(), json!(session));
    out.insert("tabId".into(), json!(tab));
    out.insert("action".into(), json!(action));
    match action {
        "history" => {
            out.insert("entry".into(), json!(required_string(command.get("entry"), "visualize history entry", 64)?));
        }
        "export" => {
            let format = command.get("format").and_then(Value::as_str);
            if !matches!(format, Some("png" | "pdf" | "project")) {
                return Err("visualize export format must be png, pdf, or project.".to_owned());
            }
            out.insert("format".into(), json!(format));
            if command.contains_key("pane") {
                out.insert("pane".into(), json!(pane_index(command.get("pane"))?));
            }
        }
        "reopen" => reopen(&mut out, command)?,
        "network" => {
            let Some(Value::Bool(allow)) = command.get("allow") else {
                return Err("visualize network allow must be a boolean.".to_owned());
            };
            out.insert("allow".into(), json!(allow));
        }
        "version" => {
            if command.get("compare").is_some_and(|c| !c.is_boolean()) {
                return Err("visualize compare must be a boolean.".to_owned());
            }
            let version = match command.get("version") {
                Some(Value::Null) => Value::Null,
                other => json!(version_number(other)?),
            };
            out.insert("version".into(), version);
            if command.get("compare") == Some(&Value::Bool(true)) {
                out.insert("compare".into(), json!(true));
            }
        }
        "render" => {
            out.insert("pane".into(), json!(pane_index(command.get("pane"))?));
            let error = command.get("error");
            if error.is_some_and(|e| !e.is_string()) {
                return Err("visualize render error must be text.".to_owned());
            }
            out.insert("renderId".into(), json!(required_string(command.get("renderId"), "visualize render id", 128)?));
            if let Some(text) = error.and_then(Value::as_str).filter(|t| !t.is_empty()) {
                out.insert("error".into(), json!(slice_utf16(text, 4000)));
            }
        }
        "blocked" => {
            out.insert("pane".into(), json!(pane_index(command.get("pane"))?));
            let resource = command.get("resource").and_then(Value::as_str);
            if !resource.is_some_and(|r| (1..=24).contains(&r.len()) && r.chars().all(|c| c.is_ascii_alphabetic())) {
                return Err("visualize blocked resource is invalid.".to_owned());
            }
            out.insert("url".into(), json!(required_string(command.get("url"), "visualize blocked url", 2048)?));
            out.insert("resource".into(), json!(resource));
        }
        "restore" => {
            let assets = command.get("assets");
            let bad =
                |a: &Value| a.as_array().is_none_or(|list| list.len() > 64 || list.iter().any(|r| r.as_str().is_none_or(|s| s.is_empty() || len16(s) > 1024)));
            if assets.is_some_and(bad) {
                return Err("visualize restore assets must be a list of file paths.".to_owned());
            }
            out.insert("version".into(), json!(version_number(command.get("version"))?));
            if let Some(list) = assets.and_then(Value::as_array).filter(|l| !l.is_empty()) {
                out.insert("assets".into(), Value::Array(list.clone()));
            }
        }
        "thumbnail" => {
            let version = command.get("version").and_then(integer).filter(|n| (0..=1_000_000).contains(n));
            out.insert("version".into(), json!(version.ok_or_else(|| "visualize thumbnail version is invalid.".to_owned())?));
        }
        _ => {}
    }
    Ok(out)
}

/// A closed tab's file targets (1-3 paths, never URLs), or the inline content it showed.
fn reopen(out: &mut Map<String, Value>, command: &Map<String, Value>) -> Checked<()> {
    let label_text = command.get("label").and_then(Value::as_str).filter(|l| !l.is_empty());
    let label_bad = command.get("label").is_some_and(|l| l.as_str().is_none_or(|s| len16(s) > 120));
    if let Some(content) = command.get("content") {
        let empty = Map::new();
        let item = content.as_object().unwrap_or(&empty);
        let kind = item.get("kind").and_then(Value::as_str).filter(|k| INLINE_KINDS.contains(k));
        let source = item.get("source").and_then(Value::as_str).filter(|s| len16(s) <= MAX_INLINE_SOURCE);
        let title_bad = item.get("title").is_some_and(|t| t.as_str().is_none_or(|s| len16(s) > 120));
        let (Some(kind), Some(source), false, false) = (kind, source, title_bad, label_bad) else {
            return Err("visualize reopen content is invalid.".to_owned());
        };
        out.insert("targets".into(), json!([]));
        let mut inline = Map::new();
        inline.insert("kind".into(), json!(kind));
        inline.insert("source".into(), json!(source));
        if let Some(title) = item.get("title").and_then(Value::as_str).filter(|t| !t.is_empty()) {
            inline.insert("title".into(), json!(title));
        }
        out.insert("content".into(), Value::Object(inline));
    } else {
        let targets = command.get("targets").and_then(Value::as_array);
        let valid = targets.is_some_and(|list| {
            (1..=3).contains(&list.len()) && list.iter().all(|t| t.as_str().is_some_and(|s| !trim_js(s).is_empty() && len16(s) <= 4096 && !has_url_scheme(s)))
        });
        if !valid {
            return Err("visualize reopen targets must be 1-3 file paths.".to_owned());
        }
        if label_bad {
            return Err("visualize reopen label is invalid.".to_owned());
        }
        out.insert("targets".into(), Value::Array(targets.cloned().unwrap_or_default()));
    }
    if let Some(label) = label_text {
        out.insert("label".into(), json!(label));
    }
    Ok(())
}

/// `visualizeThumbnail`: the data URL when it is a PNG within the size cap, else empty.
fn thumbnail(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    let data = text.strip_prefix(THUMBNAIL_PREFIX)?;
    let body = data.trim_end_matches('=');
    let padding = data.len() - body.len();
    let valid = !body.is_empty() && padding <= 2 && body.chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/');
    (valid && data.len() * 3 / 4 <= THUMBNAIL_MAX_BYTES).then(|| text.to_owned())
}

pub struct VisualizeService {
    channel: Arc<dyn HostChannel>,
    /// The tabs the desktop published, for a paired phone's reads of them.
    panes: Option<Arc<VisualizePanes>>,
}

impl VisualizeService {
    /// Commands go to the desktop that claimed the host role and declared `visualize`.
    pub fn new(channel: Arc<dyn HostChannel>) -> Self {
        Self { channel, panes: None }
    }

    /// A paired phone's reads of the tabs and their panes (`state`, `paneInline`, `paneFile`, `paneAssets`, `paneRange`, `panePages`).
    pub fn with_panes(mut self, panes: Arc<VisualizePanes>) -> Self {
        self.panes = Some(panes);
        self
    }

    /// A phone's read of the panel (Node's `visualizeState`, `visualizePaneInline`, `visualizePaneFile`, `visualizePaneRange`,
    /// `visualizePanePages` of `remote-visualize.ts`), answered from the core's copy of the tabs. A paired phone is the only caller:
    /// the desktop's own window reads its tabs from the host.
    async fn pane_read(&self, req: &CoreRequest, action: &str) -> Result<Reply, CoreError> {
        let unavailable = || refused("The visualize panel is unavailable on this connection.".to_owned());
        let panes = self.panes.as_ref().ok_or_else(unavailable)?;
        let fields = req.params.get("input").and_then(Value::as_object).cloned().unwrap_or_default();
        // `snapshot()`: no host path leaves the core; the phone's adapter shapes the rest (`remoteVisualizeState`).
        // The page registers or drops the visualize lane (Node's `setRemoteLanes`): it then receives the changes as notifications.
        if action == "lane" {
            let mixdog_core_api::call::Caller::Connection(connection) = &req.ctx.caller else { return Err(unavailable()) };
            let on = fields.get("on").and_then(Value::as_bool).ok_or_else(|| invalid("on"))?;
            panes.set_lane(*connection, on).then_some(()).ok_or_else(unavailable)?;
            return Ok(Reply::Value(json!({})));
        }
        if action == "state" {
            return Ok(Reply::Value(Value::Array(panes.remote_states())));
        }
        let session = required_session_id(fields.get("sessionId")).map_err(invalid)?;
        let tab = required_string(fields.get("tabId"), "visualize tab id", 64).map_err(invalid)?;
        // `tabOf`: the tab must be open before anything else is read.
        panes.scope(&session, &tab, None).map_err(refused)?;
        let index = |value: Option<&Value>| -> Result<usize, CoreError> {
            value.and_then(integer).and_then(|n| usize::try_from(n).ok()).filter(|n| *n < MAX_PANES).ok_or_else(|| invalid("pane index is invalid."))
        };
        // The Office document itself, to be saved on the phone, instead of the PDF it is shown as.
        let original = fields.get("original") == Some(&Value::Bool(true));
        let value = match action {
            "paneInline" => {
                let index = index(fields.get("pane"))?;
                let (mut inline, deferred) = panes.inline(&session, &tab, index).map_err(refused)?;
                if deferred {
                    inline["source"] = json!(self.inline_source(req, &session, &tab, index).await?);
                }
                inline
            }
            "paneFile" => {
                let files = panes.files().ok_or_else(unavailable)?;
                let index = index(fields.get("pane"))?;
                let scope = panes.scope(&session, &tab, None).map_err(refused)?;
                let shown = panes.shown(&session, &tab, index, &scope.panes.get(index).map(|pane| pane.path.clone()).unwrap_or_default());
                let with_page = fields.get("page") == Some(&Value::Bool(true));
                match scope.panes.get(index).filter(|pane| !pane.inline).cloned() {
                    // An Office pane is read as its converted PDF (`remote-visualize.ts:156-165`), still named as the pane it is.
                    Some(pane) if pane.kind == "document" && !original => {
                        let rel = pane
                            .path
                            .strip_prefix(&pane.root)
                            .map_err(|_| refused("This file is not part of the visualize tab.".to_owned()))?
                            .to_string_lossy()
                            .replace('\\', "/");
                        let (converted, _) = converted_scope(panes.pages().ok_or_else(unavailable)?, req, &pane.root, &rel, pane.version).await?;
                        let mut answer = files.file(req, converted, 0, None, shown).await?;
                        answer["kind"] = json!("document");
                        answer["rel"] = json!(rel);
                        answer
                    }
                    Some(pane) if pane.kind == "html" && with_page => {
                        let ask = PageAsk {
                            known: fields.get("known").and_then(Value::as_str).map(str::to_owned),
                            first: fields.get("first").and_then(Value::as_u64),
                            ranges: serde_json::from_value(fields.get("ranges").cloned().unwrap_or_default()).map_err(|_| invalid("ranges is invalid."))?,
                            large: fields.get("large") == Some(&Value::Bool(true)),
                        };
                        files.page(req, scope, index, ask).await?
                    }
                    _ => {
                        let fit = serde_json::from_value(fields.get("fit").cloned().unwrap_or_default()).map_err(|_| invalid("fit is invalid."))?;
                        files.file(req, scope, index, fit, shown).await?
                    }
                }
            }
            "paneAssets" => {
                let files = panes.files().ok_or_else(unavailable)?;
                let index = index(fields.get("pane"))?;
                let scope = panes.scope(&session, &tab, Some(index)).map_err(refused)?;
                let shown = panes.shown(&session, &tab, index, &scope.panes.get(index).map(|pane| pane.path.clone()).unwrap_or_default());
                let room = fields.get("room").and_then(Value::as_u64).ok_or_else(|| invalid("room is invalid."))?;
                files.assets(req, scope, asset_asks(fields.get("assets")).map_err(invalid)?, room, shown).await?
            }
            "paneRange" => {
                let files = panes.files().ok_or_else(unavailable)?;
                // `rawIndex` (newer clients) names the pane whose root `rel` is under; absent: the live cwd.
                let scoped = match fields.get("pane") {
                    None | Some(Value::Null) => None,
                    other => Some(index(other)?),
                };
                let scope = panes.scope(&session, &tab, scoped).map_err(refused)?;
                let rel = required_string(fields.get("rel"), "relPath", 4_096).map_err(invalid)?;
                let offset = fields.get("offset").and_then(Value::as_u64).ok_or_else(|| invalid("offset is invalid."))?;
                let length = fields.get("length").and_then(Value::as_u64).ok_or_else(|| invalid("length is invalid."))?;
                let rel = rel.replace('\\', "/");
                match VisualizePanes::document_pane(&scope, &rel).filter(|_| !original) {
                    Some(pane) => {
                        let (converted, name) = converted_scope(panes.pages().ok_or_else(unavailable)?, req, &scope.root, &rel, pane.version).await?;
                        files.range(req, converted, name, offset, length).await?
                    }
                    None => files.range(req, scope, rel, offset, length).await?,
                }
            }
            "panePages" => {
                let pages = panes.pages().ok_or_else(unavailable)?;
                let (root, rel) = panes.page_target(&session, &tab, index(fields.get("pane"))?).map_err(refused)?;
                let options = fields.get("options").and_then(Value::as_object).cloned().unwrap_or_default();
                let sent = json!({ "pages": options.get("pages").cloned(), "maxWidth": options.get("maxWidth").cloned() });
                pages.pages(req, root, rel, sent).await?
            }
            _ => return Err(invalid(ACTIONS)),
        };
        Ok(Reply::Value(value))
    }

    /// An inline pane's source, which the desktop publishes without its text: read from it a piece at a time, each within a host
    /// frame.
    async fn inline_source(&self, req: &CoreRequest, session: &str, tab: &str, index: usize) -> Result<String, CoreError> {
        let mut source = String::new();
        loop {
            let input = json!({ "sessionId": session, "tabId": tab, "pane": index, "offset": len16(&source) });
            let sent = json!({ "action": "paneInline", "input": input });
            let piece = forward(&*self.channel, HostCapability::Visualize, "visualize", "host/visualize/command", sent, &req.ctx.cancel).await?;
            let text = piece.get("source").and_then(Value::as_str).unwrap_or_default();
            source.push_str(text);
            if text.is_empty() || piece.get("more") != Some(&Value::Bool(true)) {
                return Ok(source);
            }
        }
    }
}

/// `paneAssets`' files: each a path under the pane's root, up to how many bytes it is wanted whole and the version the phone holds.
fn asset_asks(value: Option<&Value>) -> Checked<Vec<AssetAsk>> {
    let asks = value.and_then(Value::as_array).filter(|asks| asks.len() <= ASSETS_MAX).ok_or_else(|| "assets is invalid.".to_owned())?;
    asks.iter()
        .map(|ask| {
            Ok(AssetAsk {
                rel: required_string(ask.get("rel"), "relPath", 4_096)?.replace('\\', "/"),
                most: ask.get("most").and_then(Value::as_u64).unwrap_or(0),
                known: ask.get("known").and_then(Value::as_str).map(str::to_owned),
            })
        })
        .collect()
}

/// The scope a converted document is read under: its PDF as the one pane of its own folder, and the name to read it by.
async fn converted_scope(
    pages: &Arc<dyn PanePages>,
    req: &CoreRequest,
    root: &Path,
    rel: &str,
    version: Option<i64>,
) -> Result<(PaneScope, String), CoreError> {
    let pdf = pages.converted(req, root.to_string_lossy().into_owned(), rel.to_owned()).await?;
    let folder = pdf.parent().map(Path::to_path_buf).ok_or_else(|| refused("The document preview is unavailable.".to_owned()))?;
    let name = pdf.file_name().map(|name| name.to_string_lossy().into_owned()).ok_or_else(|| refused("The document preview is unavailable.".to_owned()))?;
    let pane = TabPane { kind: "pdf".to_owned(), path: pdf, root: folder.clone(), inline: false, version };
    Ok((PaneScope { root: folder, panes: vec![pane] }, name))
}

/// The actions only a paired phone sends: reads of the panel that are not tab commands.
const PANE_ACTIONS: [&str; 7] = ["state", "lane", "paneInline", "paneFile", "paneAssets", "paneRange", "panePages"];

/// Node's plain `Error` as a phone reads it: a message and no code.
fn refused(message: String) -> CoreError {
    CoreError::DomainError { domain: "visualize".into(), code: None, message: Some(message.into()), detail: None }
}

fn invalid(message: impl Into<Arc<str>>) -> CoreError {
    CoreError::InvalidParams { path: "params".into(), expected: message.into() }
}

#[async_trait]
impl DomainService for VisualizeService {
    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        if req.method.as_str() != "visualize/command" {
            return Err(CoreError::InvalidParams { path: "method".into(), expected: "visualize/command".into() });
        }
        let action =
            req.params.get("action").and_then(Value::as_str).ok_or_else(|| CoreError::InvalidParams { path: "action".into(), expected: "a string".into() })?;
        if req.ctx.origin == Origin::Relay && PANE_ACTIONS.contains(&action) {
            return self.pane_read(&req, action).await;
        }
        let mut fields = req.params.get("input").and_then(Value::as_object).cloned().unwrap_or_default();
        fields.insert("action".into(), json!(action));
        let valid = required_tab_command(&Value::Object(fields)).map_err(invalid)?;
        let relay = req.ctx.origin == Origin::Relay;
        // Outside network for a page is the desktop user's decision alone.
        if relay && action == "network" {
            return Err(invalid("Outside network can only be allowed on the desktop."));
        }
        // PNG / PDF exports use the desktop's save dialog; saving into the project stays on the host.
        if relay && action == "export" && valid.get("format") != Some(&json!("project")) {
            return Err(invalid("This export is only available in the desktop window."));
        }
        let mut input = valid.clone();
        input.shift_remove("action");
        let sent = json!({ "action": action, "input": input });
        let result = forward(&*self.channel, HostCapability::Visualize, "visualize", "host/visualize/command", sent, &req.ctx.cancel).await?;
        if !relay {
            return Ok(Reply::Value(result));
        }
        // A phone gets only the outcome it may use: a thumbnail, or an export's project path.
        let answer = match action {
            "thumbnail" => match thumbnail(result.get("thumbnail")) {
                // Drawn without the page's network: the phone shows it but does not save it.
                Some(t) if result.get("thumbnailOffline") == Some(&Value::Bool(true)) => {
                    json!({ "thumbnail": t, "thumbnailOffline": true })
                }
                Some(t) => json!({ "thumbnail": t }),
                None => Value::Null,
            },
            "export" => match result.get("path").and_then(Value::as_str) {
                Some(path) if result.get("openable") == Some(&Value::Bool(true)) => {
                    json!({ "path": path, "openable": true })
                }
                Some(path) => json!({ "path": path }),
                None => Value::Null,
            },
            _ => Value::Null,
        };
        Ok(Reply::Value(answer))
    }

    fn methods(&self) -> &'static [&'static str] {
        &["visualize/command"]
    }

    fn notify(&self, _method: Method, _params: Value, _from: ConnectionId) -> Admit {
        Admit::Accepted
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::mock::MockHostChannel;
    use tokio_util::sync::CancellationToken;

    use super::*;

    fn check(command: Value) -> Result<Value, String> {
        required_tab_command(&command).map(Value::Object)
    }

    fn base(extra: Value) -> Value {
        let mut command = json!({ "sessionId": "session-1", "tabId": "v2" });
        command.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        command
    }

    #[test]
    fn each_action_keeps_only_its_own_fields() {
        assert_eq!(check(base(json!({ "action": "close", "stray": 1 }))).unwrap(), json!({ "sessionId": "session-1", "tabId": "v2", "action": "close" }));
        assert_eq!(
            check(json!({ "sessionId": "s", "action": "history", "entry": " e ", "tabId": "ignored" })).unwrap(),
            json!({ "sessionId": "s", "tabId": "", "action": "history", "entry": "e" })
        );
        assert_eq!(check(base(json!({ "action": "version", "version": null, "compare": true }))).unwrap()["compare"], json!(true));
        assert_eq!(check(base(json!({ "action": "version", "version": 3 }))).unwrap()["version"], json!(3));
        assert_eq!(
            check(base(json!({ "action": "render", "pane": 2, "renderId": "r", "error": "x".repeat(5000) }))).unwrap()["error"].as_str().unwrap().len(),
            4000
        );
        assert_eq!(check(base(json!({ "action": "reopen", "targets": ["a/b.md"], "label": "L" }))).unwrap()["targets"], json!(["a/b.md"]));
        assert_eq!(check(base(json!({ "action": "restore", "version": 2, "assets": [] }))).unwrap().get("assets"), None);
    }

    #[test]
    fn refusals_carry_the_desktops_own_wording() {
        let say = |c: Value| check(c).unwrap_err();
        assert_eq!(say(json!({ "action": "open" })), ACTIONS);
        assert_eq!(say(json!({ "action": "close", "sessionId": 1 })), "session id must be a string.");
        assert_eq!(say(json!({ "action": "close", "sessionId": "a b" })), "session id is invalid.");
        assert_eq!(say(json!({ "action": "close", "sessionId": "s" })), "visualize tab id must be a string.");
        assert_eq!(say(base(json!({ "action": "close", "tabId": "  " }))), "visualize tab id is invalid.");
        assert_eq!(say(base(json!({ "action": "network" }))), "visualize network allow must be a boolean.");
        assert_eq!(say(base(json!({ "action": "export", "format": "gif" }))), "visualize export format must be png, pdf, or project.");
        assert_eq!(say(base(json!({ "action": "export", "format": "png", "pane": 16 }))), "visualize pane index is invalid.");
        assert_eq!(say(base(json!({ "action": "version", "version": 0 }))), "visualize version must be a positive integer.");
        assert_eq!(say(base(json!({ "action": "version", "version": 1, "compare": "y" }))), "visualize compare must be a boolean.");
        assert_eq!(say(base(json!({ "action": "thumbnail", "version": -1 }))), "visualize thumbnail version is invalid.");
        assert_eq!(say(base(json!({ "action": "blocked", "pane": 0, "url": "u", "resource": "a-b" }))), "visualize blocked resource is invalid.");
        assert_eq!(say(base(json!({ "action": "render", "pane": 0, "renderId": "r", "error": 5 }))), "visualize render error must be text.");
        assert_eq!(say(base(json!({ "action": "reopen", "targets": ["https://x.test/a"] }))), "visualize reopen targets must be 1-3 file paths.");
        assert_eq!(say(base(json!({ "action": "reopen", "targets": ["a"], "label": 5 }))), "visualize reopen label is invalid.");
        assert_eq!(say(base(json!({ "action": "reopen", "content": { "kind": "pdf", "source": "x" } }))), "visualize reopen content is invalid.");
        assert_eq!(say(base(json!({ "action": "restore", "version": 1, "assets": [1] }))), "visualize restore assets must be a list of file paths.");
    }

    #[test]
    fn trimming_follows_javascript_not_rust() {
        let say = |c: Value| check(c).unwrap_err();
        // U+0085 is Rust whitespace but not JavaScript's, so it is not trimmed away.
        assert_eq!(say(json!({ "action": "close", "sessionId": "\u{85}s\u{85}" })), "session id is invalid.");
        assert_eq!(check(json!({ "action": "close", "sessionId": "\u{feff}s\u{a0}", "tabId": "\u{85}t" })).unwrap()["tabId"], "\u{85}t");
        assert_eq!(check(json!({ "action": "close", "sessionId": "\u{feff}s\u{a0}", "tabId": "t" })).unwrap()["sessionId"], "s");
    }

    fn request(origin: Origin, params: Value) -> CoreRequest {
        let mut ctx = CallContext::connection(ConnectionId(1), origin, CancellationToken::new());
        ctx.origin = origin;
        CoreRequest { method: Method("visualize/command"), params, op: None, ctx }
    }

    fn rig(reply: Value) -> (VisualizeService, Arc<MockHostChannel>) {
        let channel = Arc::new(MockHostChannel::default());
        channel.claim(HostCapability::Visualize);
        channel.reply(Method("host/visualize/command"), reply);
        (VisualizeService::new(channel.clone()), channel)
    }

    async fn value(service: &VisualizeService, origin: Origin, params: Value) -> Result<Value, CoreError> {
        match service.call(request(origin, params)).await? {
            Reply::Value(v) => Ok(v),
            Reply::Subscribe(_) => panic!("a value reply"),
        }
    }

    #[tokio::test]
    async fn the_desktop_gets_the_validated_command_and_its_raw_answer() {
        let (service, channel) = rig(json!({ "anything": true }));
        let params = json!({ "action": "close", "input": { "sessionId": "s", "tabId": "t", "stray": 1 } });
        assert_eq!(value(&service, Origin::Local, params).await.unwrap(), json!({ "anything": true }));
        assert_eq!(channel.sent()[0].2, json!({ "action": "close", "input": { "sessionId": "s", "tabId": "t" } }));
        let bad = json!({ "action": "close", "input": { "sessionId": "s" } });
        assert!(matches!(value(&service, Origin::Local, bad).await, Err(CoreError::InvalidParams { .. })));
        assert_eq!(channel.sent().len(), 1, "an invalid command never reaches the host");
    }

    #[tokio::test]
    async fn a_phone_cannot_allow_network_or_export_outside_the_project_and_sees_a_narrow_answer() {
        let (service, channel) = rig(json!({}));
        let input = json!({ "sessionId": "s", "tabId": "t" });
        let network = json!({ "action": "network", "input": { "sessionId": "s", "tabId": "t", "allow": true } });
        let CoreError::InvalidParams { expected, .. } = value(&service, Origin::Relay, network.clone()).await.unwrap_err() else { panic!("invalid params") };
        assert_eq!(&*expected, "Outside network can only be allowed on the desktop.");
        assert!(value(&service, Origin::Local, network).await.is_ok(), "the desktop may");

        let mut png = input.clone();
        png.as_object_mut().unwrap().insert("format".into(), json!("png"));
        let refused = value(&service, Origin::Relay, json!({ "action": "export", "input": png })).await;
        assert!(matches!(refused, Err(CoreError::InvalidParams { .. })));
        assert_eq!(channel.sent().len(), 1, "refused before the host");

        channel.reply(Method("host/visualize/command"), json!({ "path": "out/x.vis", "openable": true, "extra": 1 }));
        let mut project = input.clone();
        project.as_object_mut().unwrap().insert("format".into(), json!("project"));
        assert_eq!(
            value(&service, Origin::Relay, json!({ "action": "export", "input": project })).await.unwrap(),
            json!({ "path": "out/x.vis", "openable": true })
        );

        let png_data = format!("{THUMBNAIL_PREFIX}iVBORw0KGgo=");
        channel.reply(Method("host/visualize/command"), json!({ "thumbnail": png_data, "extra": 1 }));
        let mut thumb = input.clone();
        thumb.as_object_mut().unwrap().insert("version".into(), json!(1));
        assert_eq!(value(&service, Origin::Relay, json!({ "action": "thumbnail", "input": thumb.clone() })).await.unwrap(), json!({ "thumbnail": png_data }));
        channel.reply(Method("host/visualize/command"), json!({ "thumbnail": png_data, "thumbnailOffline": true }));
        assert_eq!(
            value(&service, Origin::Relay, json!({ "action": "thumbnail", "input": thumb.clone() })).await.unwrap(),
            json!({ "thumbnail": png_data, "thumbnailOffline": true })
        );
        channel.reply(Method("host/visualize/command"), json!({ "thumbnail": "data:image/jpeg;base64,AAAA" }));
        assert_eq!(value(&service, Origin::Relay, json!({ "action": "thumbnail", "input": thumb })).await.unwrap(), Value::Null);
        channel.reply(Method("host/visualize/command"), json!({ "x": 1 }));
        assert_eq!(value(&service, Origin::Relay, json!({ "action": "close", "input": input })).await.unwrap(), Value::Null);
    }

    /// A desktop window's socket carries `Local` (or `Ssh` through a forward), so it is not narrowed as a phone: it may allow the
    /// outside network and export to a file, and gets the host's raw answer.
    #[tokio::test]
    async fn a_window_gets_the_desktops_rule() {
        use mixdog_core_api::call::WindowRole;
        use mixdog_core_api::call::WindowScope;
        let (service, channel) = rig(json!({ "anything": true }));
        let windowed = |origin: Origin, role: WindowRole, params: Value| {
            let mut req = request(origin, params);
            req.ctx = req.ctx.with_window(Some(WindowScope { id: "w1".into(), role }));
            req
        };
        let network = json!({ "action": "network", "input": { "sessionId": "s", "tabId": "t", "allow": true } });
        let export = json!({ "action": "export", "input": { "sessionId": "s", "tabId": "t", "format": "png" } });
        for role in [WindowRole::Main, WindowRole::Server { connection_id: "c1".into() }] {
            for params in [network.clone(), export.clone()] {
                let Reply::Value(answer) = service.call(windowed(Origin::Local, role.clone(), params.clone())).await.unwrap() else { panic!("a value reply") };
                assert_eq!(answer, json!({ "anything": true }), "{role:?} {params}");
            }
        }
        assert_eq!(channel.sent().len(), 4, "every window command reached the host");
    }

    fn phone_rig() -> (VisualizeService, Arc<MockHostChannel>) {
        let (service, channel) = rig(json!({}));
        let panes = Arc::new(VisualizePanes::default());
        let state = json!({
            "sessionId": "s1", "active": "t1",
            "tabs": [{
                "id": "t1", "label": "A", "remoteLabel": "A", "revision": 1, "cwd": "/work/proj",
                "panes": [
                    { "kind": "html", "label": "a.html", "target": "/work/proj/a.html", "path": "/work/proj/a.html", "remoteTarget": "a.html", "url": "http://127.0.0.1:1/x" },
                    { "kind": "inline", "label": "m", "target": "", "path": "", "remoteTarget": "", "inline": { "kind": "mermaid", "source": "graph TD", "title": "T" } }
                ]
            }]
        });
        panes.fold(&json!([state]));
        (service.with_panes(panes), channel)
    }

    fn phone(action: &str, input: Value) -> CoreRequest {
        request(Origin::Relay, json!({ "action": action, "input": input }))
    }

    #[tokio::test]
    async fn a_phone_reads_the_tab_state_without_a_host_path() {
        let (service, _) = phone_rig();
        let Reply::Value(states) = service.call(phone("state", json!({}))).await.unwrap() else { panic!("a value reply") };
        let text = states.to_string();
        for host_path in ["/work/proj", "cwd", "\"path\"", "\"root\"", "\"target\""] {
            assert!(!text.contains(host_path), "{host_path} left the core: {text}");
        }
        assert_eq!(states[0]["tabs"][0]["panes"][0]["remoteTarget"], "a.html");
    }

    #[tokio::test]
    async fn a_phone_reads_an_inline_pane_and_is_refused_a_closed_tab_a_bad_index_and_a_pane_without_content() {
        let (service, _) = phone_rig();
        let Reply::Value(inline) = service.call(phone("paneInline", json!({ "sessionId": "s1", "tabId": "t1", "pane": 1 }))).await.unwrap() else {
            panic!("a value reply")
        };
        assert_eq!(inline, json!({ "kind": "mermaid", "source": "graph TD", "title": "T" }));
        let message = |error: CoreError| match error {
            CoreError::DomainError { message, .. } => message.map(|m| m.to_string()).unwrap_or_default(),
            CoreError::InvalidParams { expected, .. } => expected.to_string(),
            other => format!("{other:?}"),
        };
        let refused = |params: Value| {
            let call = service.call(phone("paneInline", params));
            async move { message(call.await.unwrap_err()) }
        };
        assert_eq!(refused(json!({ "sessionId": "s1", "tabId": "gone", "pane": 0 })).await, "This visualize tab is closed.");
        assert_eq!(refused(json!({ "sessionId": "s1", "tabId": "t1", "pane": 0 })).await, "This visualize pane has no inline content.");
        assert_eq!(refused(json!({ "sessionId": "s1", "tabId": "t1", "pane": 6 })).await, "pane index is invalid.");
    }

    #[tokio::test]
    async fn a_phone_cannot_read_pane_files_until_the_workspace_reads_are_bound() {
        let (service, _) = phone_rig();
        let error = service.call(phone("paneFile", json!({ "sessionId": "s1", "tabId": "t1", "pane": 0 }))).await.unwrap_err();
        let CoreError::DomainError { message, .. } = error else { panic!("a domain error") };
        assert_eq!(message.map(|m| m.to_string()).unwrap_or_default(), "The visualize panel is unavailable on this connection.");
    }

    #[tokio::test]
    async fn a_desktop_window_is_not_served_the_phone_reads() {
        let (service, channel) = phone_rig();
        assert!(service.call(request(Origin::Local, json!({ "action": "state", "input": {} }))).await.is_err());
        assert!(channel.sent().is_empty(), "no read reached the desktop host");
    }

    /// Records what the workspace was asked to read, and stands in for the conversion of an Office file.
    #[derive(Default)]
    struct Recorder {
        seen: std::sync::Mutex<Vec<(PaneScope, String)>>,
        shown: std::sync::Mutex<Vec<crate::PaneShown>>,
    }

    #[async_trait]
    impl crate::PaneFiles for Recorder {
        async fn range(&self, _: &CoreRequest, scope: PaneScope, rel: String, _: u64, _: u64) -> Result<Value, CoreError> {
            self.seen.lock().unwrap().push((scope, rel));
            Ok(json!({ "mime": "application/pdf" }))
        }
        async fn file(&self, _: &CoreRequest, scope: PaneScope, index: usize, fit: Option<crate::FitAsk>, shown: crate::PaneShown) -> Result<Value, CoreError> {
            self.seen.lock().unwrap().push((scope, fit.map_or_else(|| index.to_string(), |fit| format!("{index} {fit:?}"))));
            self.shown.lock().unwrap().push(shown);
            Ok(json!({ "kind": "pdf", "mime": "application/pdf", "rel": "converted.pdf" }))
        }
        async fn page(&self, _: &CoreRequest, scope: PaneScope, index: usize, ask: PageAsk) -> Result<Value, CoreError> {
            self.seen.lock().unwrap().push((scope, format!("page {index} {ask:?}")));
            Ok(json!({ "kind": "html" }))
        }
        async fn assets(&self, _: &CoreRequest, scope: PaneScope, asks: Vec<AssetAsk>, room: u64, _: crate::PaneShown) -> Result<Value, CoreError> {
            self.seen.lock().unwrap().push((scope, format!("{asks:?} in {room}")));
            Ok(json!({ "assets": [] }))
        }
    }

    /// A phone that takes the page with its pane gets the page read; one that does not name it (an older phone) gets the file's
    /// metadata as before. Many files of the page are read under the asked pane's own root, and a malformed list is refused.
    #[tokio::test]
    async fn a_phone_may_take_the_page_with_its_pane_and_many_of_its_files_at_once() {
        let (service, _) = rig(json!({}));
        let panes = Arc::new(VisualizePanes::default());
        panes.fold(&json!([{ "sessionId": "s1", "active": "t1", "tabs": [{ "id": "t1", "label": "A", "remoteLabel": "A", "revision": 1, "cwd": "/work/proj",
            "panes": [{ "kind": "html", "label": "a", "target": "/kept/a.html", "path": "/kept/a.html", "root": "/kept", "remoteTarget": "a.html" }] }] }]));
        let recorder = Arc::new(Recorder::default());
        panes.bind_files(recorder.clone());
        let service = service.with_panes(panes);
        let call = |action: &str, more: Value| {
            let mut input = json!({ "sessionId": "s1", "tabId": "t1", "pane": 0 });
            input.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            service.call(phone(action, input))
        };
        call("paneFile", json!({})).await.unwrap();
        call("paneFile", json!({ "page": true, "known": "live:abc", "first": 7, "large": true })).await.unwrap();
        call("paneFile", json!({ "page": true, "ranges": [[7, 2], [20, 1]] })).await.unwrap();
        assert!(call("paneFile", json!({ "page": true, "ranges": [[7]] })).await.is_err());
        call("paneAssets", json!({ "assets": [{ "rel": "css\\a.css", "most": 50, "known": "v1" }, { "rel": "b.png" }], "room": 9 })).await.unwrap();
        assert!(call("paneAssets", json!({ "assets": [{ "most": 1 }], "room": 9 })).await.is_err());
        assert!(call("paneAssets", json!({ "assets": "a.css", "room": 9 })).await.is_err());
        let seen = recorder.seen.lock().unwrap();
        let start = PageAsk { known: Some("live:abc".into()), first: Some(7), ranges: None, large: true };
        let rest = PageAsk { known: None, first: None, ranges: Some(vec![(7, 2), (20, 1)]), large: false };
        assert_eq!(
            seen.iter().map(|(_, asked)| asked.clone()).take(3).collect::<Vec<_>>(),
            ["0".to_owned(), format!("page 0 {start:?}"), format!("page 0 {rest:?}")]
        );
        let asks = [AssetAsk { rel: "css/a.css".into(), most: 50, known: Some("v1".into()) }, AssetAsk { rel: "b.png".into(), most: 0, known: None }];
        assert_eq!((seen[3].0.root.clone(), seen[3].1.clone()), (std::path::PathBuf::from("/kept"), format!("{:?} in 9", asks)));
        assert_eq!(seen.len(), 4, "a refused list reads nothing");
    }

    /// The desktop publishes an inline pane without its source: a phone's read of it asks the desktop, piece after piece.
    #[tokio::test]
    async fn a_phone_reads_an_inline_source_the_desktop_kept_back() {
        let (service, channel) = rig(json!({ "source": "graph TD" }));
        let panes = Arc::new(VisualizePanes::default());
        panes.fold(&json!([{ "sessionId": "s1", "active": "t1", "tabs": [{ "id": "t1", "label": "A", "remoteLabel": "A", "revision": 1, "cwd": "/work",
            "panes": [{ "kind": "inline", "label": "m", "target": "", "path": "", "remoteTarget": "",
                "inline": { "kind": "mermaid", "source": "", "title": "T", "deferred": true } }] }] }]));
        let service = service.with_panes(panes);
        let read = value(&service, Origin::Relay, json!({ "action": "paneInline", "input": { "sessionId": "s1", "tabId": "t1", "pane": 0 } })).await.unwrap();
        assert_eq!(read, json!({ "kind": "mermaid", "source": "graph TD", "title": "T" }));
        assert_eq!(channel.sent()[0].2, json!({ "action": "paneInline", "input": { "sessionId": "s1", "tabId": "t1", "pane": 0, "offset": 0 } }));
    }

    /// What a pane's file read hands on to outlive it (a media lease) holds while that pane shows that file: no longer once the
    /// pane shows another file, the tab closed or the session left the mirror; again once that pane shows the file again.
    #[tokio::test]
    async fn a_pane_files_read_holds_only_while_the_pane_shows_that_file() {
        let (service, _) = rig(json!({}));
        let panes = Arc::new(VisualizePanes::default());
        let state = |tabs: Value| json!([{ "sessionId": "s1", "active": "t1", "tabs": tabs }]);
        let tab = |id: &str, file: &str| {
            json!({ "id": id, "label": "A", "remoteLabel": "A", "revision": 1, "cwd": "/work/proj",
                "panes": [{ "kind": "video", "label": "v", "target": file, "path": file, "remoteTarget": "clip" }] })
        };
        panes.fold(&state(json!([tab("t1", "/work/proj/clip.mp4"), tab("t2", "/work/proj/clip.mp4")])));
        let recorder = Arc::new(Recorder::default());
        panes.bind_files(recorder.clone());
        let service = service.with_panes(panes.clone());
        let read = |tab: &str| request(Origin::Relay, json!({ "action": "paneFile", "input": { "sessionId": "s1", "tabId": tab, "pane": 0 } }));
        service.call(read("t1")).await.unwrap();
        service.call(read("t2")).await.unwrap();
        let mut fitted = read("t1");
        fitted.params["input"]["fit"] = json!({ "width": 9, "height": 8, "known": "v" });
        service.call(fitted).await.unwrap();
        let fit = crate::FitAsk { width: 9, height: 8, known: Some("v".into()) };
        assert_eq!(recorder.seen.lock().unwrap()[2].1, format!("0 {fit:?}"), "the screen a picture is asked for reaches the workspace");
        let shown = recorder.shown.lock().unwrap().clone();
        assert!(shown.iter().all(|shown| (shown.shown)()), "both panes show the file");
        assert_ne!(shown[0].pane, shown[1].pane, "each pane is named apart");

        panes.fold(&state(json!([tab("t1", "/work/proj/other.mp4"), tab("t2", "/work/proj/clip.mp4")])));
        assert!(!(shown[0].shown)(), "the pane shows another file");
        assert!((shown[1].shown)(), "another tab's pane of the file is its own");
        panes.fold(&state(json!([tab("t1", "/work/proj/clip.mp4")])));
        assert!((shown[0].shown)(), "the pane shows the file again");
        assert!(!(shown[1].shown)(), "its tab closed");
        panes.fold(&json!([]));
        assert!(!(shown[0].shown)(), "the session left the mirror");
    }

    /// The workspace's pane reads as the relay host binds them (`relay_files::WorkspacePaneFiles`).
    struct WorkspaceFiles(Arc<mixdog_workspace::service::WorkspaceService>);

    #[async_trait]
    impl crate::PaneFiles for WorkspaceFiles {
        async fn range(&self, _: &CoreRequest, _: PaneScope, _: String, _: u64, _: u64) -> Result<Value, CoreError> {
            unreachable!("no range read")
        }
        async fn file(&self, req: &CoreRequest, scope: PaneScope, index: usize, _: Option<crate::FitAsk>, shown: crate::PaneShown) -> Result<Value, CoreError> {
            use mixdog_workspace::visualize_pane as ws;
            let panes = scope
                .panes
                .into_iter()
                .map(|pane| ws::TabPane { kind: pane.kind, path: pane.path, root: pane.root, inline: pane.inline, version: pane.version })
                .collect();
            let shown = mixdog_workspace::media_lease::PaneHold { pane: shown.pane, shown: shown.shown };
            self.0.visualize_pane_file(req, ws::PaneScope { root: scope.root, panes }, index, None, shown).await
        }
        async fn page(&self, _: &CoreRequest, _: PaneScope, _: usize, _: PageAsk) -> Result<Value, CoreError> {
            unreachable!("no page read")
        }
        async fn assets(&self, _: &CoreRequest, _: PaneScope, _: Vec<AssetAsk>, _: u64, _: crate::PaneShown) -> Result<Value, CoreError> {
            unreachable!("no asset read")
        }
    }

    struct NoGit;

    #[async_trait]
    impl mixdog_workspace::zip::TrackedFiles for NoGit {
        async fn files(&self, _: &std::path::Path, _: &CancellationToken) -> Option<Vec<String>> {
            None
        }
        async fn ignored(&self, _: &std::path::Path, _: &CancellationToken) -> Option<u64> {
            None
        }
    }

    struct EveryConversation;

    #[async_trait]
    impl mixdog_workspace::grants::SessionCatalog for EveryConversation {
        async fn has(&self, _: &str) -> mixdog_workspace::error::WsResult<bool> {
            Ok(true)
        }
    }

    /// A paired phone (`phone-1`, connection 1) reading video panes through the real pane mirror and the workspace's leases, in a
    /// project holding `clip.mp4` and `other.mp4`.
    struct Leased {
        _dir: tempfile::TempDir,
        work: std::path::PathBuf,
        workspace: Arc<mixdog_workspace::service::WorkspaceService>,
        service: VisualizeService,
        panes: Arc<VisualizePanes>,
    }

    impl Leased {
        fn new() -> Self {
            use mixdog_workspace::service::Deps;
            let tokens = mixdog_rt::testing::tokens();
            let dir = tempfile::tempdir().unwrap();
            let base = mixdog_workspace::pathguard::canonical(dir.path()).unwrap();
            let work = base.join("proj");
            std::fs::create_dir_all(&work).unwrap();
            std::fs::write(work.join("clip.mp4"), b"clip-bytes").unwrap();
            std::fs::write(work.join("other.mp4"), b"other").unwrap();
            let (state, _) = mixdog_store::state::CoreState::open(tokens.sqlite_writer_thread, tokens.interactive_io, &base.join("core.sqlite")).unwrap();
            let workspace = mixdog_workspace::service::WorkspaceService::new(Deps {
                lanes: mixdog_workspace::lanes::Lanes {
                    interactive: tokens.interactive_io,
                    durability: tokens.durability_io,
                    maintenance: tokens.maintenance_io,
                    cpu_bulk: tokens.cpu_bulk,
                },
                feeds: Arc::new(mixdog_core_api::mock::MockScopedFeeds::new(mixdog_core_api::mock::MockLimits::default())),
                processes: Arc::new(mixdog_core_api::domain::mock::MockProcessManager::default()),
                tracked: Arc::new(NoGit),
                state,
                recovery_dir: base.join("recovery"),
                user_data_dir: base.join("userData"),
                sources: Vec::new(),
                code_graph: None,
                turn_review: None,
                releases: mixdog_workspace::release::FolderReleases::new(),
                upload_chunk_bytes: mixdog_app_protocol::limits::Limits::default().max_blob_put_chunk_bytes,
                secret_folders: Vec::new(),
            })
            .unwrap();
            workspace.set_phone_grants(
                Arc::new(mixdog_workspace::grants::GrantStore::new(Arc::new(mixdog_workspace::transfer::SystemClock), Arc::new(EveryConversation))),
                Arc::new(|connection: ConnectionId| (connection.0 == 1).then(|| "phone-1".to_owned())),
            );
            let (service, _) = rig(json!({}));
            let panes = Arc::new(VisualizePanes::default());
            panes.bind_files(Arc::new(WorkspaceFiles(workspace.clone())));
            let service = service.with_panes(panes.clone());
            Self { _dir: dir, work, workspace, service, panes }
        }

        /// Session `s1` with one tab per `(tab id, file)`, each a single video pane of that file.
        fn show(&self, tabs: &[(&str, &str)]) {
            let cwd = self.work.to_string_lossy().into_owned();
            let tabs: Vec<Value> = tabs
                .iter()
                .map(|(id, name)| {
                    let file = self.work.join(name).to_string_lossy().into_owned();
                    json!({ "id": id, "label": "A", "remoteLabel": "A", "revision": 1, "cwd": cwd,
                        "panes": [{ "kind": "video", "label": "v", "target": file, "path": file, "remoteTarget": name }] })
                })
                .collect();
            self.panes.fold(&json!([{ "sessionId": "s1", "active": "t1", "tabs": tabs }]));
        }

        /// The lease id the phone's `paneFile` of tab `tab`'s pane is answered with.
        async fn lease(&self, tab: &str) -> String {
            let file =
                value(&self.service, Origin::Relay, json!({ "action": "paneFile", "input": { "sessionId": "s1", "tabId": tab, "pane": 0 } })).await.unwrap();
            file["mediaAssetId"].as_str().expect("the paired phone's video pane is leased").to_owned()
        }
    }

    /// A paired phone's lease of a video pane, through the real pane mirror and the workspace's lease: it opens, reads and
    /// delivers while the pane shows the file. Once the pane shows another file, its tab closed or the session left the mirror,
    /// a delivery already read is not committed, the open stream's next read is refused and the lease opens no more; once the
    /// pane shows the file again, all of it works again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_pane_lease_opens_reads_and_delivers_only_while_the_mirror_shows_its_pane_the_file() {
        let rig = Leased::new();
        let shows = || rig.show(&[("t1", "clip.mp4"), ("t2", "other.mp4")]);
        shows();
        let asset = rig.lease("t1").await;
        let leases = rig.workspace.project_leases();
        let stream = leases.open(&asset, "phone-1").await.expect("the pane shows the file");
        let commit = stream.lease().expect("a lease").commit;
        let delivered = std::sync::atomic::AtomicUsize::new(0);
        let deliver = || {
            commit(&mut || {
                delivered.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            })
        };
        assert_eq!(stream.read(0, 4).await.unwrap(), b"clip");
        assert!(deliver(), "delivered while the pane shows the file");

        let gone: [(&str, &dyn Fn()); 3] = [
            ("the pane shows another file", &|| rig.show(&[("t1", "other.mp4"), ("t2", "other.mp4")])),
            ("its tab closed", &|| rig.show(&[("t2", "other.mp4")])),
            ("the session left the mirror", &|| rig.panes.fold(&json!([]))),
        ];
        for (why, leave) in gone {
            let read = stream.read(4, 4).await.unwrap();
            leave();
            assert!(!deliver(), "{why}: bytes read while it showed the file are not delivered");
            assert_eq!(stream.read(4, 4).await.unwrap_err().kind(), std::io::ErrorKind::NotFound, "{why}: the open stream reads no more");
            assert!(leases.open(&asset, "phone-1").await.is_none(), "{why}: the lease opens no more");

            shows();
            assert!(leases.open(&asset, "phone-1").await.is_some(), "{why}, then shown again: the lease opens");
            assert_eq!(stream.read(4, 4).await.unwrap(), read, "{why}, then shown again: the stream reads on");
            assert!(deliver(), "{why}, then shown again: it delivers");
        }
        assert_eq!(delivered.load(std::sync::atomic::Ordering::SeqCst), 4);
    }

    /// One phone showing the same video in two tabs holds one lease per pane, through the real mint: closing or switching one
    /// pane leaves the other's lease opening, reading and delivering, and neither id passes on the other pane's showing (open,
    /// read and commit). A pane resolved again keeps its own lease.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_panes_showing_one_file_hold_their_own_leases_and_one_closing_or_switching_leaves_the_other() {
        let rig = Leased::new();
        let leases = rig.workspace.project_leases();
        rig.show(&[("t1", "clip.mp4"), ("t2", "clip.mp4")]);
        let (a, b) = (rig.lease("t1").await, rig.lease("t2").await);
        let stream_a = leases.open(&a, "phone-1").await.expect("pane A shows the file");
        let stream_b = leases.open(&b, "phone-1").await.expect("pane B shows the file");
        let (commit_a, commit_b) = (stream_a.lease().expect("a lease").commit, stream_b.lease().expect("a lease").commit);

        rig.show(&[("t1", "clip.mp4")]);
        assert!(leases.open(&a, "phone-1").await.is_some(), "B's tab closing leaves A's lease opening");
        assert_eq!(stream_a.read(0, 4).await.unwrap(), b"clip", "B's tab closing leaves A's stream reading");
        assert!(commit_a(&mut || ()), "B's tab closing leaves A's deliveries");
        assert!(leases.open(&b, "phone-1").await.is_none(), "B's id does not pass on A's showing");
        assert!(stream_b.read(0, 4).await.is_err(), "B's stream does not read on A's showing");
        assert!(!commit_b(&mut || ()), "B's deliveries are not committed on A's showing");

        rig.show(&[("t1", "other.mp4"), ("t2", "clip.mp4")]);
        assert_eq!(rig.lease("t2").await, b, "B resolved again keeps its lease");
        assert!(leases.open(&a, "phone-1").await.is_none(), "A's id does not pass on B's showing");
        assert!(stream_a.read(0, 4).await.is_err(), "A's stream does not read on B's showing");
        assert!(!commit_a(&mut || ()), "A's deliveries are not committed on B's showing");
        assert!(leases.open(&b, "phone-1").await.is_some(), "A switching leaves B's lease opening");
        assert_eq!(stream_b.read(4, 6).await.unwrap(), b"-bytes", "A switching leaves B's stream reading");
        assert!(commit_b(&mut || ()), "A switching leaves B's deliveries");

        rig.show(&[("t1", "clip.mp4"), ("t2", "clip.mp4")]);
        assert_ne!(a, b, "each pane holds its own lease");
        assert_eq!(rig.lease("t1").await, a, "A resolved again keeps its lease");
        assert!(leases.open(&a, "phone-1").await.is_some() && leases.open(&b, "phone-1").await.is_some(), "both show the file again");
    }

    struct Converts;

    #[async_trait]
    impl PanePages for Converts {
        async fn pages(&self, _: &CoreRequest, _: String, _: String, _: Value) -> Result<Value, CoreError> {
            Ok(json!({}))
        }
        async fn converted(&self, _: &CoreRequest, root: String, rel: String) -> Result<std::path::PathBuf, CoreError> {
            assert_eq!((root.as_str(), rel.as_str()), ("/work/proj", "deck.pptx"), "the conversion is of the pane's own file");
            Ok(std::path::PathBuf::from("/cache/converted.pdf"))
        }
    }

    /// An Office pane is served as its converted PDF (`remote-visualize.ts:156-165`), read from the conversion cache, and still
    /// answers as the document pane it is; a pane that is not an Office file is read where it is.
    #[tokio::test]
    async fn an_office_pane_is_read_as_its_converted_pdf() {
        let (service, _) = rig(json!({}));
        let panes = Arc::new(VisualizePanes::default());
        panes.fold(&json!([{
            "sessionId": "s1", "active": "t1",
            "tabs": [{ "id": "t1", "label": "A", "remoteLabel": "A", "revision": 1, "cwd": "/work/proj",
                "panes": [{ "kind": "document", "label": "d", "target": "/work/proj/deck.pptx", "path": "/work/proj/deck.pptx", "remoteTarget": "deck.pptx" }] }]
        }]));
        let recorder = Arc::new(Recorder::default());
        panes.bind_files(recorder.clone());
        panes.bind_pages(Arc::new(Converts));
        let service = service.with_panes(panes);
        let phone = |action: &str, input: Value| request(Origin::Relay, json!({ "action": action, "input": input }));

        let Reply::Value(file) = service.call(phone("paneFile", json!({ "sessionId": "s1", "tabId": "t1", "pane": 0 }))).await.unwrap() else {
            panic!("a value")
        };
        assert_eq!((file["kind"].clone(), file["rel"].clone()), (json!("document"), json!("deck.pptx")));
        service.call(phone("paneRange", json!({ "sessionId": "s1", "tabId": "t1", "rel": "deck.pptx", "offset": 0, "length": 10 }))).await.unwrap();
        let seen = recorder.seen.lock().unwrap();
        for (scope, _) in seen.iter() {
            assert_eq!(scope.root, std::path::PathBuf::from("/cache"), "read in the conversion's folder");
            assert_eq!((scope.panes[0].kind.as_str(), scope.panes[0].path.clone()), ("pdf", std::path::PathBuf::from("/cache/converted.pdf")));
        }
        assert_eq!(seen[1].1, "converted.pdf", "the range is of the converted file");
        drop(seen);

        let saved = json!({ "sessionId": "s1", "tabId": "t1", "pane": 0, "rel": "deck.pptx", "offset": 0, "length": 10, "original": true });
        service.call(phone("paneFile", saved.clone())).await.unwrap();
        service.call(phone("paneRange", saved)).await.unwrap();
        for (scope, _) in &recorder.seen.lock().unwrap()[2..] {
            assert_eq!((&*scope.panes[0].kind, &*scope.panes[0].path), ("document", Path::new("/work/proj/deck.pptx")), "the document itself");
        }
    }

    #[test]
    fn thumbnails_need_the_png_data_url_shape_and_the_size_cap() {
        assert!(thumbnail(Some(&json!(format!("{THUMBNAIL_PREFIX}AAAA==")))).is_some());
        assert!(thumbnail(Some(&json!(format!("{THUMBNAIL_PREFIX}AA=A")))).is_none());
        assert!(thumbnail(Some(&json!(format!("{THUMBNAIL_PREFIX}")))).is_none());
        assert!(thumbnail(Some(&json!(format!("{THUMBNAIL_PREFIX}{}", "A".repeat(90_000))))).is_none());
        assert!(thumbnail(Some(&json!(5))).is_none());
    }
}
