//! `visualize`: previews and exports in the desktop's panel, over `host/visualize/command`.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mixdog_browser_engine::reply::screenshot::MAX_INLINE_IMAGE_BYTES;
use mixdog_core_api::domain::tool::ImageData;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ThreadId;
use mixdog_protocol::TurnId;
use serde_json::Map;
use serde_json::Value;

use crate::orch::util::JsStr;

use super::host::HostCommandError;
use super::host::HostCommands;
use super::host::bridge_error;
use super::host::command_cancelled;
use super::host::visualize_command_error;
use super::pending::PendingWaits;
use crate::orch::util::cancelled;
use crate::orch::util::invalid;
use crate::orch::util::spec_from_def;
use crate::orch::util::text_output;

const ACTIONS: [&str; 8] = ["open", "close", "annotate", "capture", "export", "check", "inspect", "act"];
const ACT_STEP_KINDS: [&str; 6] = ["click", "type", "key", "scroll", "wait", "evaluate"];
const MAX_ACT_STEPS: usize = 25;
const INLINE_KINDS: [&str; 5] = ["mermaid", "svg", "chart", "html", "markdown"];
const MAX_INLINE_BYTES: usize = 512 * 1024;
const UNAVAILABLE: &str = "visualize is unavailable; the Mixdog desktop app must be running";

fn version_ok(input: &Map<String, Value>) -> bool {
    match input.get("version") {
        None | Some(Value::Null) => true,
        // `Number.isInteger(v) && v >= 1`: an integer-valued float (`2.0`) is a version number too.
        Some(v) => v.as_f64().is_some_and(|n| n.fract() == 0.0 && n >= 1.0),
    }
}

fn ends_with_ext(value: Option<&Value>, ext: &str) -> bool {
    value.and_then(Value::as_str).is_some_and(|s| s.js_trim().to_lowercase().ends_with(&format!(".{ext}")))
}

/// `Number.isInteger(value) && min <= value <= max`: an integer-valued float (`375.0`) is a whole pixel count too.
fn sized(value: Option<&Value>, min: u64, max: u64) -> bool {
    let Some(value) = value.and_then(Value::as_f64) else { return false };
    value.fract() == 0.0 && value >= min as f64 && value <= max as f64
}

/// The action and input of a `visualize` call, validated with the existing wordings.
pub fn validate(args: &Value) -> Result<(String, Map<String, Value>), String> {
    let object = args.as_object().ok_or("visualize arguments must be an object")?;
    let action = object.get("action").and_then(Value::as_str).filter(|a| ACTIONS.contains(a));
    let Some(action) = action else {
        return Err("action must be open, close, annotate, capture, export, check, inspect, or act".to_owned());
    };
    let input = match object.get("input") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(o)) => o.clone(),
        Some(_) => return Err("input must be an object".to_owned()),
    };
    match action {
        "open" => validate_open(&input)?,
        "inspect" => validate_inspect(&input)?,
        _ => {}
    }
    if ["annotate", "capture", "export", "check", "inspect", "act"].contains(&action)
        && !input.get("tab").and_then(Value::as_str).is_some_and(|t| !t.is_empty())
    {
        return Err(format!("{action} requires input.tab"));
    }
    match action {
        "capture" if input.get("output").is_some_and(|o| !o.is_null()) && !ends_with_ext(input.get("output"), "png") => {
            return Err("capture input.output must end in .png".to_owned());
        }
        "act" => validate_act(&input)?,
        "export" => validate_export(&input)?,
        _ => {}
    }
    Ok((action.to_owned(), input))
}

fn validate_viewport(action: &str, input: &Map<String, Value>) -> Result<(), String> {
    if let Some(v) = input.get("viewport").filter(|v| !v.is_null()) {
        let ok = v.is_object() && sized(v.get("width"), 200, 3000) && v.get("height").is_none_or(|h| h.is_null() || sized(Some(h), 200, 4000));
        if !ok {
            return Err(format!("{action} input.viewport must be {{ width: 200-3000, height?: 200-4000 }} in whole pixels"));
        }
    }
    Ok(())
}

fn validate_inspect(input: &Map<String, Value>) -> Result<(), String> {
    validate_viewport("inspect", input)?;
    if let Some(s) = input.get("selector").filter(|s| !s.is_null()) {
        let ok = s.as_str().is_some_and(|s| !s.js_trim().is_empty() && s.js_len() <= 500);
        if !ok {
            return Err("inspect input.selector must be a non-empty CSS selector of at most 500 characters".to_owned());
        }
    }
    Ok(())
}

fn validate_act(input: &Map<String, Value>) -> Result<(), String> {
    let steps = input.get("steps").and_then(Value::as_array).filter(|s| (1..=MAX_ACT_STEPS).contains(&s.len()));
    let Some(steps) = steps else {
        return Err(format!("act requires input.steps: 1-{MAX_ACT_STEPS} steps"));
    };
    let bad = steps.iter().position(|s| !s.get("do").and_then(Value::as_str).is_some_and(|d| ACT_STEP_KINDS.contains(&d)));
    if let Some(bad) = bad {
        return Err(format!("act input.steps[{bad}].do must be click, type, key, scroll, wait, or evaluate"));
    }
    if input.get("output").is_some_and(|o| !o.is_null()) && !ends_with_ext(input.get("output"), "png") {
        return Err("act input.output must end in .png".to_owned());
    }
    if input.get("capture").is_some_and(|c| !c.is_null() && !c.is_boolean()) {
        return Err("act input.capture must be a boolean".to_owned());
    }
    validate_viewport("act", input)?;
    Ok(())
}

fn validate_export(input: &Map<String, Value>) -> Result<(), String> {
    let format = input.get("format").and_then(Value::as_str).filter(|f| *f == "png" || *f == "pdf");
    let Some(format) = format else {
        return Err("export requires input.format png or pdf".to_owned());
    };
    if !ends_with_ext(input.get("output"), format) {
        return Err(format!("export requires input.output ending in .{format}"));
    }
    if !version_ok(input) {
        return Err("export input.version must be a positive integer (a kept version number)".to_owned());
    }
    if input.get("overwrite").is_some_and(|o| !o.is_null() && !o.is_boolean()) {
        return Err("export input.overwrite must be a boolean".to_owned());
    }
    Ok(())
}

fn validate_open(input: &Map<String, Value>) -> Result<(), String> {
    if input.get("verify").is_some_and(|v| !v.is_null() && !v.is_boolean()) {
        return Err("open input.verify must be a boolean".to_owned());
    }
    const VERSION: &str = "open input.version must be a positive integer (a kept version number)";
    if let Some(content) = input.get("content").filter(|c| !c.is_null()) {
        if input.get("targets").is_some_and(|t| !t.is_null()) {
            return Err("open takes either input.targets or input.content, not both".to_owned());
        }
        let Some(content) = content.as_object() else {
            return Err("open input.content must be { kind, source, title? }".to_owned());
        };
        if !content.get("kind").and_then(Value::as_str).is_some_and(|k| INLINE_KINDS.contains(&k)) {
            return Err(format!("open input.content.kind must be one of {}", INLINE_KINDS.join(", ")));
        }
        let source = content.get("source").and_then(Value::as_str).filter(|s| !s.js_trim().is_empty());
        let Some(source) = source else {
            return Err("open input.content.source must be a non-empty string".to_owned());
        };
        if source.len() > MAX_INLINE_BYTES {
            return Err(format!("open input.content.source must be at most {} KiB", MAX_INLINE_BYTES / 1024));
        }
        if content.get("title").is_some_and(|t| !t.is_null() && !t.is_string()) {
            return Err("open input.content.title must be a string".to_owned());
        }
        if !version_ok(input) {
            return Err(VERSION.to_owned());
        }
        return Ok(());
    }
    let targets = input
        .get("targets")
        .and_then(Value::as_array)
        .filter(|t| (1..=3).contains(&t.len()) && t.iter().all(|x| x.as_str().is_some_and(|s| !s.js_trim().is_empty())));
    let Some(targets) = targets else {
        return Err("open requires input.targets: 1-3 non-empty strings".to_owned());
    };
    let is_url = |t: &Value| {
        let s = t.as_str().unwrap_or_default().js_trim().to_lowercase();
        s.starts_with("http://") || s.starts_with("https://")
    };
    if targets.iter().any(is_url) && targets.len() > 1 {
        return Err("a web URL must be the only target; do not mix it with files or other URLs".to_owned());
    }
    if !version_ok(input) {
        return Err(VERSION.to_owned());
    }
    Ok(())
}

/// The reply: the host's text, then one line per tab, then the saved path.
pub fn format_success(value: &Value) -> String {
    let mut lines = vec![value.get("text").and_then(Value::as_str).unwrap_or_default().to_owned()];
    if let Some(tabs) = value.get("tabs").and_then(Value::as_array) {
        for tab in tabs {
            let part = |k: &str| tab.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
            lines.push(format!("{} {} {} → {}", part("id"), part("kind"), part("label"), part("target")));
        }
    }
    if let Some(path) = value.get("path").and_then(Value::as_str).filter(|p| !p.is_empty()) {
        lines.push(format!("path: {path}"));
    }
    lines.retain(|l| !l.is_empty());
    lines.join("\n")
}

/// Structured tool meta of a result drawn in the panel of the conversation another session works for (a sub-agent, a
/// room member): the desktop names that owner in its answer, and a chat card opens the owner's panel with it. Only an
/// id of 1-128 of `[A-Za-z0-9_.:-]` is a session id (`visualizeOwnerMetaSessionId`); anything else carries no meta.
fn owner_meta(value: &Value) -> Option<Value> {
    let is_session_id = |o: &&str| (1..=128).contains(&o.len()) && o.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b));
    let owner = value.get("ownerSessionId").and_then(Value::as_str).filter(is_session_id)?;
    Some(serde_json::json!({ "code": "visualize_owner", "missing": [], "ownerSessionId": owner }))
}

/// An `open` (not `verify`) the desktop confirmed in the panel of the conversation another session works for: what that
/// conversation's card of it is built from.
#[derive(Clone, Debug, PartialEq)]
pub struct OwnerOpen {
    /// The session that called the tool, the turn it called in and the call.
    pub thread: ThreadId,
    pub turn: TurnId,
    pub call_id: String,
    /// The conversation whose panel holds the tab, as the desktop answered.
    pub owner: String,
    /// The call's arguments, and the reply and meta its own transcript stores.
    pub args: Value,
    pub text: String,
    pub meta: Value,
    /// The tabs the desktop answered it shows (`id`, `kind`, `label`, the resolved `target`).
    pub tabs: Value,
}

/// Where a confirmed [`OwnerOpen`] is recorded for the conversation that holds its tab: answered once the record is
/// stored (or was already), else with why that conversation keeps no card of the open.
#[async_trait]
pub trait OwnerOpens: Send + Sync {
    async fn opened(&self, open: OwnerOpen) -> Result<(), String>;
}

/// What the opener's result adds when the conversation holding the tab could not keep a card of it.
fn uncarded_note(reason: &str) -> String {
    format!("\nThe conversation this tab is in has no card of it ({reason}): tell it what you showed, or open it there again.")
}

#[allow(clippy::result_large_err, reason = "Keep the canonical structured tool error by value, matching browser_media")]
fn inline_image_part(value: &Value) -> Result<Option<ToolPart>, ToolError> {
    let Some(image) = value.get("image").and_then(Value::as_object) else { return Ok(None) };
    let mime = image.get("mimeType").and_then(Value::as_str).unwrap_or_default();
    let data = image.get("data").and_then(Value::as_str).unwrap_or_default();
    if data.is_empty() || mime.is_empty() {
        return Ok(None);
    }
    let bad = || bridge_error("visualize bridge returned an invalid image");
    let padding = if data.ends_with("==") { 2 } else { usize::from(data.ends_with('=')) };
    let estimated = (data.len() / 4 * 3).saturating_sub(padding);
    if !matches!(mime, "image/png" | "image/jpeg") || estimated > MAX_INLINE_IMAGE_BYTES {
        return Err(bad());
    }
    let bytes = STANDARD.decode(data).map_err(|_| bad())?;
    if bytes.len() > MAX_INLINE_IMAGE_BYTES {
        return Err(bad());
    }
    Ok(Some(ToolPart::Image { mime: mime.to_owned(), data: ImageData::Bytes(bytes), width: None, height: None }))
}

pub struct VisualizeTool {
    spec: ToolSpec,
    host: Arc<dyn HostCommands>,
    waits: PendingWaits,
    data_dir: Option<PathBuf>,
    owner_opens: Option<Arc<dyn OwnerOpens>>,
}

impl VisualizeTool {
    /// `waits` is the registry the `ui/newTab/created` notification settles.
    pub fn new(host: Arc<dyn HostCommands>, waits: PendingWaits) -> Self {
        Self { spec: spec_from_def(include_str!("defs/visualize.json"), false, &[]), host, waits, data_dir: None, owner_opens: None }
    }

    /// Hands each confirmed open drawn in another conversation's panel to `opens`.
    pub fn with_owner_opens(mut self, opens: Arc<dyn OwnerOpens>) -> Self {
        self.owner_opens = Some(opens);
        self
    }

    /// Configures the runtime data directory so `capture` and `act` permit paths inside the session scratch folder.
    pub fn with_data_dir(mut self, data_dir: impl Into<PathBuf>) -> Self {
        let dir = data_dir.into();
        self.data_dir = (!dir.as_os_str().is_empty()).then_some(dir);
        self
    }
}

/// An `open` of one web URL: the pane creates a tab for it and reports the tab's page.
fn opens_web_url(input: &Map<String, Value>) -> bool {
    static SCHEME: std::sync::OnceLock<mixdog_js::JsRegex> = std::sync::OnceLock::new();
    let scheme = SCHEME.get_or_init(|| mixdog_js::JsRegex::new_static("^[a-z][a-z0-9+.-]*://", "i"));
    match input.get("targets").and_then(Value::as_array).map(Vec::as_slice) {
        Some([Value::String(target)]) => scheme.is_match(target),
        _ => false,
    }
}

/// The reply to an open of a web URL, from the page id the pane reported (if it did).
fn opened_text(url: &str, page: Option<&str>) -> String {
    match page {
        Some(page) => format!("Opened {url} in the session's browser panel as page {page}; pass tab:\"{page}\" to the browser tool."),
        None => format!("Opened {url} in the session's browser panel; its page id (p…) is not known yet, so find it with the browser tool's list_tabs."),
    }
}

#[async_trait]
impl Tool for VisualizeTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let (action, mut input) = validate(&args).map_err(|m| invalid("input", m))?;
        // A web URL lives in the browser panel, which keeps no card of it.
        let carded = action == "open" && input.get("verify").and_then(Value::as_bool) != Some(true) && !opens_web_url(&input);
        // The wait starts before the open is published, and the request id names the tab the
        // pane creates, so no other tab (an older page, the user's "+") answers for it.
        let mut watch = None;
        if action == "open" && opens_web_url(&input) {
            let request_id = uuid::Uuid::new_v4().to_string();
            watch = Some(self.waits.watch_new_tab(ctx.thread_id.as_str(), &request_id));
            input.insert("openRequestId".to_owned(), Value::String(request_id));
        }
        // The open's tool call id: the host keeps it with the tab it reveals, so the turn's end names an open whose tab is gone.
        if action == "open" {
            input.insert("callId".to_owned(), Value::String(ctx.call_id.as_str().to_owned()));
        }
        // Only the trusted runtime may supply the session's scratch directory.
        input.shift_remove("scratchDir");
        if matches!(action.as_str(), "capture" | "act")
            && let Some(scratch) = self.data_dir.as_deref().and_then(|dir| crate::exec::session_scratch_dir(dir, ctx.thread_id.as_str()))
        {
            input.insert("scratchDir".to_owned(), Value::String(scratch.to_string_lossy().into_owned()));
        }
        let cwd = ctx.cwd.as_path().to_string_lossy().into_owned();
        let mut value = match self.host.visualize(&ctx.thread_id, &cwd, &action, Value::Object(input), &ctx.cancel).await {
            Ok(value) => value,
            Err(HostCommandError::Cancelled) => return Err(command_cancelled("visualize", false)),
            Err(error) => return Err(visualize_command_error(UNAVAILABLE, error)),
        };
        if let Some(mut watch) = watch {
            let page = watch.wait_or_cancel(&ctx.cancel).await;
            if ctx.cancel.is_cancelled() {
                return Err(cancelled());
            }
            let url = value
                .pointer("/tabs/0")
                .filter(|tab| tab.get("kind").and_then(Value::as_str) == Some("url"))
                .and_then(|tab| tab.get("target").and_then(Value::as_str))
                .map(|url| opened_text(url, page.as_deref()));
            if let (Some(opened), Some(object)) = (url, value.as_object_mut()) {
                object.insert("text".to_owned(), Value::String(opened));
            }
        }
        let mut text = format_success(&value);
        let image = inline_image_part(&value)?;
        let meta = owner_meta(&value);
        if carded
            && let (Some(opens), Some(meta)) = (&self.owner_opens, &meta)
            && let Some(owner) = meta.get("ownerSessionId").and_then(Value::as_str)
            && let Some(tabs) = value.get("tabs").filter(|tabs| tabs.as_array().is_some_and(|tabs| !tabs.is_empty()))
        {
            let open = OwnerOpen {
                thread: ctx.thread_id.clone(),
                turn: ctx.turn_id.clone(),
                call_id: ctx.call_id.as_str().to_owned(),
                owner: owner.to_owned(),
                args,
                text: text.clone(),
                meta: meta.clone(),
                tabs: tabs.clone(),
            };
            if let Err(reason) = opens.opened(open).await {
                text.push_str(&uncarded_note(&reason));
            }
        }
        let mut output = text_output(text);
        output.parts.extend(image);
        output.meta = meta;
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use mixdog_protocol::ThreadId;
    use serde_json::json;

    use super::*;

    #[test]
    fn open_without_targets_is_refused() {
        assert_eq!(validate(&json!({"action":"open","input":{}})).unwrap_err(), "open requires input.targets: 1-3 non-empty strings");
    }

    #[test]
    fn a_web_url_may_not_be_mixed_with_other_targets() {
        assert_eq!(
            validate(&json!({"action":"open","input":{"targets":["https://a.com","b.md"]}})).unwrap_err(),
            "a web URL must be the only target; do not mix it with files or other URLs"
        );
    }

    #[test]
    fn export_output_must_match_the_format() {
        assert_eq!(
            validate(&json!({"action":"export","input":{"tab":"t1","format":"pdf","output":"a.png"}})).unwrap_err(),
            "export requires input.output ending in .pdf"
        );
    }

    #[test]
    fn close_needs_no_input() {
        assert_eq!(validate(&json!({"action":"close"})).map(|r| r.0), Ok("close".to_owned()));
    }

    /// A host that opens the URL tab and, like the pane, reports the page it made (or not).
    struct Pane {
        waits: PendingWaits,
        report: Option<&'static str>,
        seen: std::sync::Mutex<Vec<Value>>,
    }

    #[test]
    fn only_one_url_target_is_a_web_open() {
        let open = |v: Value| opens_web_url(v.as_object().unwrap());
        assert!(open(json!({"targets":["HTTP://a.com"]})));
        assert!(!open(json!({"targets":["a.md"]})));
        assert!(!open(json!({"targets":[" https://a.com"]})));
        assert!(!open(json!({"content":{"kind":"svg","source":"x"}})));
    }

    #[test]
    fn inspect_viewport_sizes_may_be_integer_valued_floats() {
        let inspect = |viewport: Value| validate(&json!({"action":"inspect","input":{"tab":"t1","viewport":viewport}})).map(|_| ());
        assert_eq!(inspect(json!({"width": 375.0, "height": 812.0})), Ok(()));
        assert!(inspect(json!({"width": 375.5})).is_err());
        assert!(inspect(json!({"width": 199.0})).is_err());
        assert!(inspect(json!({"width": 3000, "height": 4001.0})).is_err());
        assert!(inspect(json!({"width": "375"})).is_err());
    }

    #[test]
    fn version_may_be_an_integer_valued_float() {
        let export = |version: Value| validate(&json!({"action":"export","input":{"tab":"t1","format":"pdf","output":"a.pdf","version":version}})).map(|_| ());
        assert_eq!(export(json!(2.0)), Ok(()));
        assert_eq!(export(json!(2)), Ok(()));
        assert!(export(json!(2.5)).is_err());
        assert!(export(json!(0.0)).is_err());
        assert!(export(json!("2")).is_err());
    }

    /// A host that answers every command with the panel of another session, and keeps what it was sent.
    struct Owned {
        answer: Value,
        seen: std::sync::Mutex<Vec<Value>>,
    }

    #[async_trait]
    impl HostCommands for Owned {
        async fn browser(
            &self,
            _: &ThreadId,
            _: &str,
            _: JsonValue,
            _: &mixdog_rt::CancellationToken,
        ) -> Result<JsonValue, super::super::host::HostCommandError> {
            unreachable!()
        }

        async fn visualize(
            &self,
            _: &ThreadId,
            _: &str,
            _: &str,
            input: JsonValue,
            _: &mixdog_rt::CancellationToken,
        ) -> Result<JsonValue, super::super::host::HostCommandError> {
            self.seen.lock().unwrap().push(input);
            Ok(self.answer.clone())
        }
    }

    #[test]
    fn success_lists_tabs_and_path() {
        let v = json!({"text":"opened","tabs":[{"id":"t1","kind":"file","label":"a.md","target":"/x/a.md"}],"path":"/x/out.png"});
        assert_eq!(format_success(&v), "opened\nt1 file a.md → /x/a.md\npath: /x/out.png");
    }

    #[tokio::test]
    async fn a_result_drawn_for_another_sessions_panel_carries_the_owner_as_tool_meta() {
        let call = |answer: Value| async move {
            let host = Arc::new(Owned { answer, seen: Default::default() });
            let waits = crate::desktop::pending::tests::waits(40);
            let out =
                VisualizeTool::new(host.clone(), waits).call(&crate::orch::tests::ctx(), json!({"action":"open","input":{"targets":["a.md"]}})).await.unwrap();
            (out.meta, host.seen.lock().unwrap()[0].clone())
        };
        let (meta, seen) = call(json!({"text": "shown", "ownerSessionId": "sess_lead1x"})).await;
        assert_eq!(meta, Some(json!({"code": "visualize_owner", "missing": [], "ownerSessionId": "sess_lead1x"})));
        assert_eq!(seen["callId"], "c");
        assert_eq!(call(json!({"text": "shown"})).await.0, None);
        assert_eq!(call(json!({"text": "shown", "ownerSessionId": ""})).await.0, None);
        assert_eq!(call(json!({"text": "shown", "ownerSessionId": "../evil"})).await.0, None);
        assert_eq!(call(json!({"text": "shown", "ownerSessionId": "a".repeat(129)})).await.0, None);
    }

    /// A host that gives every command the same answer.
    struct Answering(Result<Value, HostCommandError>);

    #[async_trait]
    impl HostCommands for Answering {
        async fn browser(&self, _: &ThreadId, _: &str, _: JsonValue, _: &mixdog_rt::CancellationToken) -> Result<JsonValue, HostCommandError> {
            unreachable!()
        }

        async fn visualize(&self, _: &ThreadId, _: &str, _: &str, _: JsonValue, _: &mixdog_rt::CancellationToken) -> Result<JsonValue, HostCommandError> {
            self.0.clone()
        }
    }

    #[derive(Default)]
    struct Recorded(std::sync::Mutex<Vec<OwnerOpen>>);

    #[async_trait]
    impl OwnerOpens for Recorded {
        async fn opened(&self, open: OwnerOpen) -> Result<(), String> {
            self.0.lock().unwrap().push(open);
            Ok(())
        }
    }

    /// A conversation that could not store its card of an open.
    struct Unstored;

    #[async_trait]
    impl OwnerOpens for Unstored {
        async fn opened(&self, _: OwnerOpen) -> Result<(), String> {
            Err("its store refused the write".to_owned())
        }
    }

    /// An open shown in another conversation's panel whose card that conversation could not store still succeeds, and its
    /// result says the tab has no card there; one whose card is stored says nothing of it.
    #[tokio::test]
    async fn an_open_whose_owner_could_not_store_its_card_says_so_in_its_result() {
        let tabs = json!([{"id": "v2", "kind": "html", "label": "A", "target": "/w/site/a.html"}]);
        let answer = json!({"text": "Showing a.html as tab v2 (version 1).", "tabs": tabs, "ownerSessionId": "sess_lead1x"});
        let open = json!({"action": "open", "input": {"targets": ["site/a.html"], "label": "A"}});
        let text = |opens: Arc<dyn OwnerOpens>| {
            let (answer, open) = (answer.clone(), open.clone());
            async move {
                let tool = VisualizeTool::new(Arc::new(Answering(Ok(answer))), crate::desktop::pending::tests::waits(40)).with_owner_opens(opens);
                let out = tool.call(&crate::orch::tests::ctx(), open).await.expect("the open itself succeeded");
                out.parts
                    .iter()
                    .filter_map(|part| match part {
                        ToolPart::Text(text) => Some(text.clone()),
                        _ => None,
                    })
                    .collect::<String>()
            }
        };
        let stored = text(Arc::new(Recorded::default())).await;
        assert_eq!(stored, "Showing a.html as tab v2 (version 1).\nv2 html A → /w/site/a.html");
        let unstored = text(Arc::new(Unstored)).await;
        assert_eq!(unstored, format!("{stored}{}", uncarded_note("its store refused the write")));
    }

    /// The conversation that holds a tab another session opened is told of the open the desktop confirmed: not of a `verify`
    /// open, a failed one, a session's own one, or a web page (the browser panel's).
    #[tokio::test]
    async fn a_confirmed_open_in_another_conversations_panel_is_told_to_that_conversation_only() {
        let opened = |answer: Result<Value, HostCommandError>, args: Value| async move {
            let opens = Arc::new(Recorded::default());
            let tool = VisualizeTool::new(Arc::new(Answering(answer)), crate::desktop::pending::tests::waits(40)).with_owner_opens(opens.clone());
            let _ = tool.call(&crate::orch::tests::ctx(), args).await;
            opens.0.lock().unwrap().clone()
        };
        let tabs = json!([{"id": "v2", "kind": "html", "label": "A", "target": "/w/site/a.html"}]);
        let shown = || Ok(json!({"text": "Showing a.html as tab v2 (version 1).", "tabs": tabs, "ownerSessionId": "sess_lead1x"}));
        let open = json!({"action": "open", "input": {"targets": ["site/a.html"], "label": "A"}});
        assert_eq!(
            opened(shown(), open.clone()).await,
            [OwnerOpen {
                thread: ThreadId::from("sess_lead1"),
                turn: TurnId::from("r"),
                call_id: "c".to_owned(),
                owner: "sess_lead1x".to_owned(),
                args: open.clone(),
                text: "Showing a.html as tab v2 (version 1).\nv2 html A → /w/site/a.html".to_owned(),
                meta: json!({"code": "visualize_owner", "missing": [], "ownerSessionId": "sess_lead1x"}),
                tabs: tabs.clone(),
            }]
        );
        let verify = json!({"action": "open", "input": {"targets": ["site/a.html"], "verify": true}});
        assert_eq!(opened(shown(), verify).await, []);
        let failed = Err(HostCommandError::Rpc { code: -32000, message: "site/a.html does not exist".into(), timing: None });
        assert_eq!(opened(failed, open.clone()).await, []);
        assert_eq!(opened(Ok(json!({"text": "Showing a.html as tab v2 (version 1).", "tabs": tabs})), open.clone()).await, []);
        let untabbed = Ok(json!({"text": "Checked a.html.", "ownerSessionId": "sess_lead1x"}));
        assert_eq!(opened(untabbed, open).await, []);
        let page = json!({"action": "open", "input": {"targets": ["https://example.com"]}});
        assert_eq!(opened(shown(), page).await, []);
    }

    #[async_trait]
    impl HostCommands for Pane {
        async fn browser(
            &self,
            _: &ThreadId,
            _: &str,
            _: JsonValue,
            _: &mixdog_rt::CancellationToken,
        ) -> Result<JsonValue, super::super::host::HostCommandError> {
            unreachable!()
        }

        async fn visualize(
            &self,
            thread: &ThreadId,
            _: &str,
            _: &str,
            input: JsonValue,
            _: &mixdog_rt::CancellationToken,
        ) -> Result<JsonValue, super::super::host::HostCommandError> {
            if let Some(page) = self.report {
                self.waits.new_tab_created(thread.as_str(), input["openRequestId"].as_str().unwrap(), page);
            }
            self.seen.lock().unwrap().push(input);
            // The shape of Node's reply (`VisualizeResult`): the tab record of the open.
            Ok(json!({"text": "host text", "tabs": [{"id": "v1", "label": "127.0.0.1:8765/index.html", "kind": "url", "target": URL}]}))
        }
    }
    async fn open_url(report: Option<&'static str>, wait_ms: u64) -> (String, Value) {
        let waits = crate::desktop::pending::tests::waits(wait_ms);
        let pane = Arc::new(Pane { waits: waits.clone(), report, seen: Default::default() });
        let tool = VisualizeTool::new(pane.clone(), waits);
        let target = json!(URL);
        let out = tool.call(&crate::orch::tests::ctx(), json!({"action":"open","input":{"targets":[target]}})).await.unwrap();
        let mixdog_core_api::domain::tool::ToolPart::Text(reply) = &out.parts[0] else { panic!("text expected") };
        let sent = pane.seen.lock().unwrap()[0].clone();
        (reply.clone(), sent)
    }
    const URL: &str = "http://127.0.0.1:8765/index.html";
    const TAB_ROW: &str = "v1 url 127.0.0.1:8765/index.html → http://127.0.0.1:8765/index.html";
    const UNKNOWN_PAGE: &str = "Opened http://127.0.0.1:8765/index.html in the session's browser panel; its page id (p…) is not known yet, so find it with the browser tool's list_tabs.";
    #[tokio::test]
    async fn a_web_url_open_answers_with_the_page_the_pane_made() {
        let (reply, sent) = open_url(Some("p7"), 1000).await;
        assert_eq!(reply, format!("Opened {URL} in the session's browser panel as page p7; pass tab:\"p7\" to the browser tool.\n{TAB_ROW}"));
        assert!(uuid::Uuid::parse_str(sent["openRequestId"].as_str().unwrap()).is_ok());
    }
    #[tokio::test]
    async fn a_web_url_open_with_an_empty_page_id_points_to_list_tabs() {
        let (reply, _) = open_url(Some(""), 1000).await;
        assert_eq!(reply, format!("{UNKNOWN_PAGE}\n{TAB_ROW}"));
    }
    #[tokio::test]
    async fn a_web_url_open_with_no_report_points_to_list_tabs() {
        let (reply, _) = open_url(None, 40).await;
        assert_eq!(reply, format!("{UNKNOWN_PAGE}\n{TAB_ROW}"));
    }

    #[test]
    fn capture_allows_optional_output_and_act_accepts_capture_and_viewport() {
        assert!(validate(&json!({"action": "capture", "input": {"tab": "v1"}})).is_ok());
        assert!(validate(&json!({"action": "capture", "input": {"tab": "v1", "output": "shot.png"}})).is_ok());
        assert_eq!(validate(&json!({"action": "capture", "input": {"tab": "v1", "output": "shot.jpg"}})).unwrap_err(), "capture input.output must end in .png");
        assert!(
            validate(&json!({
                "action": "act",
                "input": {"tab": "v1", "capture": true, "viewport": {"width": 375, "height": 812}, "steps": [{"do": "wait", "ms": 1}]}
            }))
            .is_ok()
        );
        assert_eq!(
            validate(&json!({"action": "act", "input": {"tab": "v1", "capture": "yes", "steps": [{"do": "wait", "ms": 1}]}})).unwrap_err(),
            "act input.capture must be a boolean"
        );
        assert!(validate(&json!({"action": "act", "input": {"tab": "v1", "viewport": {"width": 100}, "steps": [{"do": "wait", "ms": 1}]}})).is_err());
    }

    #[tokio::test]
    async fn capture_injects_session_scratch_dir_and_decodes_bounded_inline_image() {
        let png = b"fake-png-bytes";
        let host = Arc::new(Owned {
            answer: json!({
                "text": "Captured tab v1.",
                "image": { "mimeType": "image/png", "data": STANDARD.encode(png) }
            }),
            seen: Default::default(),
        });
        let waits = crate::desktop::pending::tests::waits(40);
        let dir = tempfile::tempdir().unwrap();
        let tool = VisualizeTool::new(host.clone(), waits).with_data_dir(dir.path());
        let ctx = crate::orch::tests::ctx();
        let out = tool.call(&ctx, json!({"action": "capture", "input": {"tab": "v1", "scratchDir": "/untrusted"}})).await.unwrap();
        let seen = host.seen.lock().unwrap()[0].clone();
        let expected_scratch = crate::exec::session_scratch_dir(dir.path(), ctx.thread_id.as_str()).unwrap();
        assert_eq!(seen["scratchDir"].as_str(), Some(expected_scratch.to_string_lossy().as_ref()));
        assert_eq!(out.parts.len(), 2);
        assert_eq!(out.parts[1], ToolPart::Image { mime: "image/png".to_owned(), data: ImageData::Bytes(png.to_vec()), width: None, height: None });

        let bad_host = Arc::new(Owned {
            answer: json!({"text": "Captured tab v1.", "image": {"mimeType": "image/svg+xml", "data": STANDARD.encode(b"<svg/>")}}),
            seen: Default::default(),
        });
        let bad_tool = VisualizeTool::new(bad_host, crate::desktop::pending::tests::waits(40));
        assert!(bad_tool.call(&ctx, json!({"action": "capture", "input": {"tab": "v1"}})).await.is_err());

        let huge_b64 = "A".repeat(((MAX_INLINE_IMAGE_BYTES / 3) + 4) * 4);
        let huge_host =
            Arc::new(Owned { answer: json!({"text": "Captured tab v1.", "image": {"mimeType": "image/png", "data": huge_b64}}), seen: Default::default() });
        let huge_tool = VisualizeTool::new(huge_host, crate::desktop::pending::tests::waits(40));
        assert!(huge_tool.call(&ctx, json!({"action": "capture", "input": {"tab": "v1"}})).await.is_err());
    }

    #[test]
    fn visualize_schema_exposes_capture_and_act_viewport_without_duplicate_skill_prose() {
        let host = Arc::new(Owned { answer: json!({}), seen: Default::default() });
        let tool = VisualizeTool::new(host, crate::desktop::pending::tests::waits(40));
        let spec = tool.spec();
        let props = &spec.input_schema["properties"]["input"]["properties"];
        assert!(props.get("capture").is_some(), "schema exposes act input.capture");
        assert!(props["viewport"]["description"].as_str().unwrap().contains("act"));
        assert!(!spec.description.contains("mx-tweaks"));
    }
}
