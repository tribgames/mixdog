//! The dual-path `computer` backend: every command goes to the desktop's own computer host as one `host/computer/command`
//! request, the way Node's `computer-bridge/client.mjs` posted it to the loopback bridge, and the reply is shaped the way that
//! client shaped it (`result-canonical.mjs`, `error-recovery.mjs`, `pending-continuation.mjs`). It serves a desktop that still runs
//! the legacy Windows PowerShell host (`desktop.computerBackend = "desktopHost"`); the helper backend is the default.
//!
//! The host admits, queues, gates and runs the command (observation only, the foreground lane, the user's control of the desktop),
//! so none of that is repeated here. What the client did stays here: the tool contract (`validate`, `host_command`), the request
//! bound, the session id, the recovery of a refusal, the continuation of work the person paused, and the abort of the session when
//! the call is cancelled.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crate::state::secrets::ComputerSecretHost;
use async_trait::async_trait;
use mixdog_core_api::CoreError;
use mixdog_core_api::HostCapability;
use mixdog_core_api::HostChannel;
use mixdog_core_api::HostError;
use mixdog_core_api::domain::computer::ComputerBackend;
use mixdog_core_api::domain::computer::ComputerError;
use mixdog_core_api::domain::computer::ComputerRequest;
use mixdog_core_api::domain::computer::ComputerStatus;
use mixdog_core_api::domain::computer::CoordinateSpace;
use mixdog_core_api::domain::computer::DesktopIdentity;
use mixdog_core_api::domain::computer::DisplayId;
use mixdog_core_api::domain::computer::DisplayInfo;
use mixdog_core_api::domain::computer::InputOutcome;
use mixdog_core_api::domain::computer::ScreenInput;
use mixdog_core_api::domain::media::MediaFrameSource;
use mixdog_core_api::domain::tool::ImageData;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_api::ids::Method;
use mixdog_js::js_trim;
use mixdog_js::to_number;
use mixdog_js::utf16_len;
use mixdog_js::value_to_string;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::computer_authority::Authority;
use super::computer_backend::HOST_READ_ACTIONS;
use super::computer_backend::ObserveOnly;
use super::computer_backend::REPORTED_CODE;
use super::computer_backend::SecretsOf;
use super::computer_backend::is_lifecycle;
use super::computer_command::host_command;
use super::computer_command::text;
use super::computer_command::validate;
use super::computer_frames::has;
use super::computer_frames::int;
use super::computer_frames::normalized_to_pixel;
use super::computer_frames::project_box_in_space;
use super::computer_frames::project_point_in_space;
use super::computer_frames::space_mismatch_message;
use super::computer_frames::stale_frame_error;
use super::computer_policy;
use super::computer_recovery::lead_code;
use super::computer_recovery::recapture_window;
use super::computer_recovery::refusal_with_capture;
use super::computer_recovery::tool_error_recovery;
use super::computer_screen::Screen;

/// What the section reports as the backend serving the tool.
pub const BACKEND_NAME: &str = "desktopHost";

const METHOD: &str = "host/computer/command";
const FATE_METHOD: &str = "host/computer/processFate";
/// A host that does not know `host/computer/command` (JSON-RPC "method not found"): the desktop is not running the legacy host.
const METHOD_NOT_FOUND: i64 = -32601;
/// `REQUEST_TIMEOUT_MS`, `SESSION_ABORT_TIMEOUT_MS` of the client.
const REQUEST_TIMEOUT: Duration = Duration::from_millis(150_000);
const SESSION_ABORT_TIMEOUT: Duration = Duration::from_millis(15_000);
const MAX_REQUEST_BYTES: usize = 256 * 1024;
const MAX_TEXT_CHARS: usize = 1_000_000;
const MAX_IMAGE_CHARS: usize = 24 * 1024 * 1024;
/// `BRIDGE_UNAVAILABLE_MESSAGE` of the client.
const BRIDGE_UNAVAILABLE_MESSAGE: &str = "computer use is unavailable; open the Mixdog desktop app and enable Computer Use in settings";
/// The host commands `computerActionHas(name, 'replaySafe')` names: a call that ends without a reply may be asked again.
const REPLAY_SAFE: [&str; 11] =
    ["list_windows", "clipboard_read", "wait", "list_apps", "list_installed_apps", "list_history", "capture", "zoom", "verify", "diagnose", "wait_for_user"];

/// The stored image bytes of a digest the host named in its reply (`imageBlob`), supplied by the core's blob store: the one
/// reading the display captures use.
pub use super::computer_pixels::ComputerBlobs;

/// Structured frame geometry reported alongside a host reply.
#[derive(Clone, Debug, PartialEq, Eq)]
struct HostFrameMeta {
    id: String,
    width: i64,
    height: i64,
    window_id: Option<String>,
}

/// Frame geometry and declared coordinate space remembered from the desktop host.
#[derive(Clone, Debug, PartialEq, Eq)]
struct HostFrame {
    id: String,
    width: i64,
    height: i64,
    space: CoordinateSpace,
    window_id: Option<String>,
}

const MAX_HOST_FRAMES: usize = 32;

#[derive(Default)]
struct HostFrameCache {
    frames: VecDeque<HostFrame>,
    /// True once any frame in this backend was issued in a non-pixel coordinate space.
    seen_non_pixel_space: bool,
}

impl HostFrameCache {
    fn remember(&mut self, frame: HostFrame) {
        if frame.space != CoordinateSpace::FramePixels {
            self.seen_non_pixel_space = true;
        }
        self.frames.retain(|existing| existing.id != frame.id);
        self.frames.push_back(frame);
        while self.frames.len() > MAX_HOST_FRAMES {
            self.frames.pop_front();
        }
    }

    fn forget(&mut self, id: &str, space: CoordinateSpace) {
        if space != CoordinateSpace::FramePixels {
            self.seen_non_pixel_space = true;
        }
        self.frames.retain(|existing| existing.id != id);
    }

    fn get(&self, id: &str) -> Option<HostFrame> {
        self.frames.iter().rev().find(|frame| frame.id == id).cloned()
    }
}

enum OutgoingError {
    Computer(ComputerError),
    StaleFrame { message: String, window_id: Option<String> },
}

/// One reply of the host, validated.
struct HostReply {
    text: String,
    image: Option<(String, Vec<u8>)>,
    frame: Option<HostFrameMeta>,
    is_error: bool,
}

/// What the host answered to one command.
enum Posted {
    Reply(HostReply),
    /// `{ ok: false, error }`: the host refused or failed the command; the text is its own.
    Refused(String),
}

fn reported(message: impl Into<String>) -> ComputerError {
    ComputerError::Failed { code: REPORTED_CODE.into(), message: message.into() }
}

/// What Node's client answers when no desktop publishes the bridge: an error result of its own, with no recovery.
fn bridge_unavailable() -> ComputerError {
    reported(format!("Error: {BRIDGE_UNAVAILABLE_MESSAGE}"))
}

fn host_error(message: &str) -> ComputerError {
    let code = lead_code(message);
    ComputerError::Failed { code: if code.is_empty() { "computer_failed".into() } else { code }, message: message.to_owned() }
}

/// `computerUncertainMutationResult`.
fn uncertain_mutation() -> ComputerError {
    reported("Error: computer command may have executed and was not replayed; inspect fresh state before retrying")
}

/// `computerMutationMayHaveExecuted`: a command that is not replay safe and does not say it only reads.
fn may_have_executed(command: &Map<String, Value>) -> bool {
    !REPLAY_SAFE.contains(&text(command, "action")) && command.get("read_only") != Some(&Value::Bool(true))
}

/// The tool contract's forwarding backend: no helper process of its own, one request per command to the desktop that serves the
/// computer host.
pub struct DesktopHostBackend {
    desktop: Arc<dyn HostChannel>,
    blobs: Arc<dyn ComputerBlobs>,
    session_id: String,
    observe_only: ObserveOnly,
    secrets: SecretsOf,
    /// A command has been sent for this session.
    bound: AtomicBool,
    /// A typed secret's field may hold focus: no read leaves the host until the next action moves on.
    secret_focus: AtomicBool,
    /// The in-process half (phone input, displays, screen frames): the desktop host does not serve it.
    screen: Screen,
    /// The scope the commands are handed over under: checked here, named in every request (the pool hands this backend the scoped
    /// channel), and enforced again by the desktop, which keeps a revocable context per scope.
    authority: Authority,
    /// Recent frames returned by the desktop host with their structured dimensions and declared space,
    /// used to bind coordinate spaces and map non-pixel spaces to/from the host's frame pixels in the core.
    frames: Mutex<HostFrameCache>,
}

/// `result.code` of a reply that says the person's intervention has paused the work.
const PENDING_CODE: &str = "computer_user_intervention_pending";

/// `payload(value)`: the object a reply's text carries, empty when it carries none.
fn payload(text: &str) -> Map<String, Value> {
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(object)) => object,
        _ => Map::new(),
    }
}

/// `isPendingComputerWork`.
fn is_pending(text: &str) -> bool {
    let result = payload(text);
    result.get("status").and_then(Value::as_str) == Some("paused") && result.get("code").and_then(Value::as_str) == Some(PENDING_CODE)
}

/// `/^computer_user_control_active(?::|$)/`.
fn is_user_control_active(message: &str) -> bool {
    message.strip_prefix("computer_user_control_active").is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
}

/// `pendingCaptureTarget`: the exact window the original command named.
fn capture_target(command: &Map<String, Value>) -> Option<Map<String, Value>> {
    ["window_id", "app", "window"].into_iter().find(|key| command.get(*key).is_some_and(truthy)).map(|key| command_of(&[(key, command[key].clone())]))
}

fn command_of(fields: &[(&str, Value)]) -> Map<String, Value> {
    fields.iter().map(|(key, value)| ((*key).to_owned(), value.clone())).collect()
}

/// `{ ...base, ...fields }`: an existing key keeps its place.
fn merged<const N: usize>(base: &Map<String, Value>, fields: [(&str, Value); N]) -> Map<String, Value> {
    let mut out = base.clone();
    for (key, value) in fields {
        out.insert(key.to_owned(), value);
    }
    out
}

/// The reply of a continuation whose read failed.
fn read_failed(progress: &Map<String, Value>) -> Value {
    Value::Object(merged(
        progress,
        [
            ("ok", json!(false)),
            ("status", json!("paused")),
            ("code", json!("computer_pending_read_failed")),
            ("input_replayed", json!(false)),
            ("fresh_capture_required", json!(true)),
            (
                "recovery",
                json!({
                    "next": "wait_for_user",
                    "guidance": "Read-only continuation failed. Pending work is retained. Restore connection/control, then capture fresh state; never replay completed or uncertain input."
                }),
            ),
        ],
    ))
}

use mixdog_js::truthy;

/// A clipboard read's reply is the clipboard text itself, never a result to reshape or judge.
fn is_clipboard_read(action: &str, input: &Value) -> bool {
    action == "clipboard" && input.get("operation").and_then(Value::as_str) == Some("read")
}

/// `canonicalComputerResultText`: the reply text with the call's own action and mode, the act steps in the tool's names, the host's
/// diagnostics left out, elements and OCR text one line each and a recovery for a failure that names a code.
#[cfg_attr(not(test), expect(dead_code, reason = "unit tests cover default frame-pixel canonicalization through canonical_text"))]
fn canonical_text(reply: &str, action: &str, input: &Value) -> String {
    canonical_text_in_space(reply, action, input, CoordinateSpace::FramePixels, None, None, None, None)
}

#[allow(clippy::too_many_arguments)]
fn canonical_text_in_space(
    reply: &str,
    action: &str,
    input: &Value,
    space: CoordinateSpace,
    zoom_region: Option<[i64; 4]>,
    reply_frame: Option<&HostFrameMeta>,
    image_dims: Option<(i64, i64)>,
    frames: Option<&Mutex<HostFrameCache>>,
) -> String {
    if is_clipboard_read(action, input) {
        return reply.to_owned();
    }
    let Ok(Value::Object(mut value)) = serde_json::from_str::<Value>(reply) else {
        return rewrite_plain_frame_text(reply, space, zoom_region, reply_frame, image_dims, frames);
    };
    if !value.get("action").is_some_and(Value::is_string) {
        return reply.to_owned();
    }
    value.insert("action".into(), json!(action));
    let set = set_or_remove;
    match action {
        "list" => set(&mut value, "kind", input.get("kind").cloned()),
        "capture" => {
            let mode = input.get("mode").filter(|mode| truthy(mode)).cloned().unwrap_or(json!("state"));
            value.insert("mode".into(), mode);
        }
        "window" | "clipboard" => set(&mut value, "operation", input.get("operation").cloned()),
        _ => {}
    }
    if action == "act" {
        canonicalize_act(&mut value, input);
    }
    if value.get("capture_after").is_some_and(truthy) && !value.contains_key("observation") {
        let after = value.shift_remove("capture_after").unwrap_or(Value::Null);
        value.insert("observation".into(), after);
    }
    let mut value = Value::Object(value);
    drop_host_diagnostics(&mut value);
    if let Value::Object(fields) = &mut value {
        let fallback_window = input.get("window_id").and_then(Value::as_str).filter(|w| !w.is_empty());
        let has_observation = fields.get("observation").is_some_and(Value::is_object);
        process_frame_object(fields, space, fallback_window, (!has_observation).then_some(reply_frame).flatten(), frames);
        if let Some(Value::Object(observation)) = fields.get_mut("observation") {
            process_frame_object(observation, space, fallback_window, reply_frame, frames);
        }
        render_observation_lines(fields);
        if let Some(Value::Object(observation)) = fields.get_mut("observation") {
            render_observation_lines(observation);
        }
        if let Some(transition) = fields.get_mut("window_transition") {
            *transition = super::computer_settle::trim_transition_windows(transition.take());
        }
        if let Some(Value::Array(rows)) = fields.get_mut("actions") {
            for row in rows.iter_mut().filter_map(Value::as_object_mut) {
                if let Some(transition) = row.get_mut("window_transition") {
                    *transition = super::computer_settle::trim_transition_windows(transition.take());
                }
            }
        }
        if fields.get("ok") == Some(&Value::Bool(false))
            && !fields.contains_key("recovery")
            && let Some(found) = result_recovery(fields, action, input)
        {
            fields.insert("recovery".into(), json!({ "code": found.0, "next": found.1, "guidance": found.2 }));
        }
    }
    value.to_string()
}

fn set_or_remove(map: &mut Map<String, Value>, key: &str, found: Option<Value>) {
    match found {
        Some(found) => {
            map.insert(key.into(), found);
        }
        None => {
            map.shift_remove(key);
        }
    }
}

fn canonicalize_act(value: &mut Map<String, Value>, input: &Value) {
    const STATUSES: [&str; 5] = ["succeeded", "failed", "skipped", "pending", "uncertain"];
    for (to, from) in [("completed_actions", "completed_steps"), ("total_actions", "total_steps")] {
        let found = value.get(from).cloned();
        set_or_remove(value, to, found);
    }
    let steps = value.get("steps").cloned();
    let step = |index: usize, row: &Value| {
        let mut normalized = row.as_object().cloned().unwrap_or_default();
        let named = input.get("actions").and_then(|actions| actions.get(index)).and_then(|row| row.get("type")).filter(|kind| truthy(kind));
        let kind = named.or_else(|| normalized.get("action")).cloned();
        set_or_remove(&mut normalized, "type", kind);
        if !normalized.get("status").and_then(Value::as_str).is_some_and(|status| STATUSES.contains(&status)) {
            let status = if normalized.get("ok") == Some(&Value::Bool(false)) { "failed" } else { "succeeded" };
            normalized.insert("status".into(), json!(status));
        }
        normalized.shift_remove("action");
        normalized.shift_remove("ok");
        Value::Object(normalized)
    };
    let actions = match &steps {
        Some(Value::Array(rows)) => Some(Value::Array(rows.iter().enumerate().map(|(index, row)| step(index, row)).collect())),
        other => other.clone(),
    };
    set_or_remove(value, "actions", actions);
    // A single-window act reports the same transition on the act and its step.
    if let Some(transition) = value.get("window_transition").map(Value::to_string)
        && let Some(Value::Array(rows)) = value.get_mut("actions")
    {
        for row in rows.iter_mut().filter_map(Value::as_object_mut) {
            if row.get("window_transition").map(Value::to_string).as_deref() == Some(transition.as_str()) {
                row.shift_remove("window_transition");
            }
        }
    }
    for key in ["completed_steps", "total_steps", "steps"] {
        value.shift_remove(key);
    }
}

/// Host diagnostics stay in the host's run record; the model acts on none of them.
fn drop_host_diagnostics(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(drop_host_diagnostics),
        Value::Object(fields) => {
            for field in ["timings_ms", "capture_attempts"] {
                fields.shift_remove(field);
            }
            fields.values_mut().for_each(drop_host_diagnostics);
        }
        _ => {}
    }
}

const DERIVED_GEOMETRY_FIELDS: [&str; 8] = ["x", "y", "width", "height", "center_x", "center_y", "center", "screen_bounds"];

fn quoted_text(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

/// `bareText`: a token without whitespace or quotes stays bare.
fn bare_text(value: &str) -> String {
    if !value.is_empty() && !value.chars().any(|c| c.is_whitespace() || c == '\u{feff}' || c == '"') { value.to_owned() } else { quoted_text(value) }
}

fn is_unset(field: Option<&Value>) -> bool {
    match field {
        None | Some(Value::Null) | Some(Value::Bool(false)) => true,
        Some(Value::String(text)) => text.is_empty(),
        Some(Value::Array(items)) => items.is_empty(),
        _ => false,
    }
}

/// `boundsText`: `@x,y,width,height` for four finite numbers.
fn bounds_text(edges: &[Option<&Value>]) -> Option<String> {
    let numbers: Vec<String> = edges.iter().map(|edge| edge.filter(|edge| edge.is_number()).map(value_to_string)).collect::<Option<_>>()?;
    (numbers.len() == 4).then(|| format!("@{}", numbers.join(",")))
}

fn extra_field_texts(rest: &Map<String, Value>) -> Vec<String> {
    rest.iter()
        .filter(|(key, field)| !DERIVED_GEOMETRY_FIELDS.contains(&key.as_str()) && !is_unset(Some(field)))
        .map(|(key, field)| match field {
            Value::String(text) => format!("{key}={}", bare_text(text)),
            other => format!("{key}={other}"),
        })
        .collect()
}

pub(super) fn element_line(element: &Value) -> Value {
    let Value::Object(fields) = element else { return element.clone() };
    const NAMED: [&str; 11] = ["mark", "ref", "role", "name", "value", "state", "source", "enabled", "has_keyboard_focus", "bounds", "actions"];
    let field = |key: &str| fields.get(key);
    let rest: Map<String, Value> = fields.iter().filter(|(key, _)| !NAMED.contains(&key.as_str())).map(|(key, value)| (key.clone(), value.clone())).collect();
    let shown = |key: &str| field(key).map(value_to_string).unwrap_or_default();
    let mut parts: Vec<Option<String>> = vec![
        (!is_unset(field("mark"))).then(|| format!("#{}", shown("mark"))),
        (!is_unset(field("ref"))).then(|| format!("[{}]", shown("ref"))),
        Some(bare_text(&field("role").filter(|role| truthy(role)).map(value_to_string).unwrap_or_else(|| "Unknown".into()))),
        Some(quoted_text(&field("name").filter(|name| !name.is_null()).map(value_to_string).unwrap_or_default())),
        (!is_unset(field("value"))).then(|| format!("value={}", quoted_text(&shown("value")))),
        (!is_unset(field("state")) && field("state") != field("source")).then(|| format!("state={}", bare_text(&shown("state")))),
        (!is_unset(field("source")) && field("source") != Some(&json!("uia"))).then(|| format!("source={}", bare_text(&shown("source")))),
        (field("enabled") == Some(&Value::Bool(false))).then(|| "disabled".to_owned()),
        (field("has_keyboard_focus") == Some(&Value::Bool(true))).then(|| "focused".to_owned()),
    ];
    parts.push(match field("bounds") {
        Some(Value::Array(edges)) => bounds_text(&edges.iter().map(Some).collect::<Vec<_>>()),
        _ => bounds_text(&[rest.get("x"), rest.get("y"), rest.get("width"), rest.get("height")]),
    });
    parts.push(match field("actions") {
        Some(Value::Array(actions)) if !actions.is_empty() => Some(value_to_string(&Value::Array(actions.clone()))),
        _ => None,
    });
    let mut line: Vec<String> = parts.into_iter().flatten().filter(|part| !part.is_empty()).collect();
    line.extend(extra_field_texts(&rest));
    Value::String(line.join(" "))
}

fn ocr_text_line(row: &Value) -> Value {
    let Value::Object(fields) = row else { return row.clone() };
    const NAMED: [&str; 7] = ["mark", "text", "line", "x", "y", "width", "height"];
    let field = |key: &str| fields.get(key);
    let rest: Map<String, Value> = fields.iter().filter(|(key, _)| !NAMED.contains(&key.as_str())).map(|(key, value)| (key.clone(), value.clone())).collect();
    let shown = |key: &str| field(key).map(value_to_string).unwrap_or_default();
    let mut line: Vec<String> = [
        (!is_unset(field("mark"))).then(|| format!("#{}", shown("mark"))),
        Some(quoted_text(&field("text").filter(|text| !text.is_null()).map(value_to_string).unwrap_or_default())),
        bounds_text(&[field("x"), field("y"), field("width"), field("height")]),
        (!is_unset(field("line"))).then(|| format!("line={}", shown("line"))),
    ]
    .into_iter()
    .flatten()
    .filter(|part| !part.is_empty())
    .collect();
    line.extend(extra_field_texts(&rest));
    Value::String(line.join(" "))
}

/// `renderObservationLines`: elements and OCR text reach the model one line each.
fn render_observation_lines(frame: &mut Map<String, Value>) {
    if let Some(Value::Array(elements)) = frame.get_mut("elements") {
        *elements = elements.iter().map(element_line).collect();
    }
    if let Some(delta) = frame.get_mut("elements_delta") {
        if let Value::Object(delta) = delta
            && let Some(Value::Array(added)) = delta.get_mut("added")
        {
            *added = added.iter().map(element_line).collect();
        }
        if delta.is_object() || delta.is_array() {
            // The delta already says what changed; the host's count summary repeats it.
            frame.shift_remove("changes");
        }
    }
    if let Some(Value::Object(ocr)) = frame.get_mut("ocr") {
        for key in ["lines", "words"] {
            if let Some(Value::Array(rows)) = ocr.get_mut(key) {
                *rows = rows.iter().map(ocr_text_line).collect();
            }
        }
    }
}

/// `computerResultRecovery`: the recovery of an `ok:false` reply that names its code.
fn result_recovery(result: &Map<String, Value>, action: &str, input: &Value) -> Option<(String, &'static str, String)> {
    let code = result.get("code").filter(|code| truthy(code)).map(value_to_string).unwrap_or_default();
    let flag = |key: &str| result.get(key) == Some(&Value::Bool(true));
    let label = || {
        let named = |key: &str| input.get(key).filter(|value| truthy(value)).map(value_to_string);
        match (named("window_id"), named("app")) {
            (Some(id), _) => format!("window {id}"),
            (None, Some(app)) => format!("app \"{app}\""),
            _ => "the exact target window".to_owned(),
        }
    };
    let found = match code.as_str() {
        "observation_unavailable" => Some(("capture", format!("The action and its observation have separate outcomes. Preserve completed steps and inspect {} with a fresh capture. Do not repeat input merely because the final observation failed.", label()))),
        "background_unsupported" if result.get("delivery_accepted") == Some(&Value::Bool(false)) && !flag("input_may_have_executed") => Some(("select_delivery", "This action was refused before input delivery. Choose a supported semantic action or explicit foreground delivery only within the user-approved scope. Keep the selected app/browser session. Reuse an observation only while it is still valid; do not assume earlier steps in a sequence were also unexecuted.".to_owned())),
        "user_input_active" if flag("yielded") => {
            let resume = if result.get("resume_mode").and_then(Value::as_str) == Some("manual") {
                "Automatic resume is off, so it waits until the user presses Resume on the overlay."
            } else {
                "It continues by itself once the user has been idle for the idle-resume interval."
            };
            Some(("wait_for_user", format!("Computer Use yielded to the user's input for this agent only; other agents continue. {resume} Neither retry now nor give up: call wait_for_user. After status \"resumed\", capture {} again before any input. Never replay the interrupted input, which may have been partly delivered. After \"timeout\" or \"cancelled\" no input is authorized.", label())))
        }
        _ => None,
    };
    if let Some((next, guidance)) = found {
        return Some((code, next, guidance));
    }
    // The remaining categories are the code's own: the same table that words a failed call's recovery (a timeout of a
    // read-only action reads the call's action).
    let recovery = tool_error_recovery(&format!("{}:", code.to_lowercase()), &json!({ "action": action, "input": input }))?;
    Some((recovery.code, recovery.next, recovery.guidance))
}

/// `canonicalComputerResultIsError`.
fn canonical_is_error(reply: &str, action: &str, input: &Value) -> bool {
    if is_clipboard_read(action, input) {
        return false;
    }
    let value = payload(reply);
    value.get("action").and_then(Value::as_str) == Some(action) && value.get("ok") == Some(&Value::Bool(false))
}

/// `computerImageDimensions`: the frame's real size, from the text's `width` and `height` (or its `observation`'s).
fn image_dimensions(reply: &str) -> Option<(u32, u32)> {
    let value: Value = serde_json::from_str(reply).ok()?;
    let size = |frame: Option<&Value>| {
        let frame = frame?;
        let (width, height) = (to_number(frame.get("width")?), to_number(frame.get("height")?));
        (width > 0.0 && height > 0.0 && width.is_finite() && height.is_finite()).then_some((width as u32, height as u32))
    };
    size(Some(&value)).or_else(|| size(value.get("observation")))
}

/// Reads `(width, height)` directly from encoded PNG/JPEG bytes without decoding pixels or parsing prose.
fn decoded_image_dimensions(image: Option<&(String, Vec<u8>)>) -> Option<(i64, i64)> {
    let (_, bytes) = image?;
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let (width, height) = reader.into_dimensions().ok()?;
    (width > 0 && height > 0).then_some((i64::from(width), i64::from(height)))
}

/// `computerToolResult`: the reply as the tool's parts, or the error result it is.
fn tool_result(
    reply: HostReply,
    action: &str,
    input: &Value,
    space: CoordinateSpace,
    zoom_region: Option<[i64; 4]>,
    frames: &Mutex<HostFrameCache>,
) -> Result<Vec<ToolPart>, ComputerError> {
    let image_dims = decoded_image_dimensions(reply.image.as_ref());
    let text = canonical_text_in_space(&reply.text, action, input, space, zoom_region, reply.frame.as_ref(), image_dims, Some(frames));
    if reply.is_error || canonical_is_error(&text, action, input) {
        return Err(reported(text));
    }
    let size = image_dimensions(&text)
        .or_else(|| reply.frame.as_ref().and_then(|f| Some((u32::try_from(f.width).ok()?, u32::try_from(f.height).ok()?))))
        .or_else(|| image_dims.and_then(|(w, h)| Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?))));
    let mut parts = vec![ToolPart::Text(text)];
    if let Some((mime, bytes)) = reply.image {
        parts.push(ToolPart::Image { mime, data: ImageData::Bytes(bytes), width: size.map(|s| s.0), height: size.map(|s| s.1) });
    }
    Ok(parts)
}

fn remember_host_frame(frames: Option<&Mutex<HostFrameCache>>, id: &str, width: i64, height: i64, space: CoordinateSpace, window_id: Option<&str>) {
    if let Some(slot) = frames
        && !id.is_empty()
        && width > 0
        && height > 0
    {
        slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remember(HostFrame {
            id: id.to_owned(),
            width,
            height,
            space,
            window_id: window_id.filter(|w| !w.is_empty()).map(str::to_owned),
        });
    }
}

fn forget_host_frame(frames: Option<&Mutex<HostFrameCache>>, id: &str, space: CoordinateSpace) {
    if let Some(slot) = frames {
        slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).forget(id, space);
    }
}

/// Rewrites a zoom's `region`, given in normalized 0..999 with exclusive far edges up to 1000, as `frame`'s pixels for the host;
/// the answer is the region as the model gave it, which the reply's text is written back in.
fn zoom_region_in_pixels(command: &mut Map<String, Value>, frame: &HostFrame) -> Result<[i64; 4], OutgoingError> {
    const MIN_REGION_EDGE: i64 = 8;
    let invalid = || {
        OutgoingError::Computer(ComputerError::InvalidInput {
            reason: "zoom requires region [x0,y0,x1,y1] in normalized 0..999 coordinates (exclusive far edges x1,y1 up to 1000)".into(),
        })
    };
    let items = command.get("region").and_then(Value::as_array).filter(|items| items.len() == 4).ok_or_else(invalid)?;
    let mut region = [0i64; 4];
    for (slot, item) in region.iter_mut().zip(items) {
        *slot = int(Some(item)).ok_or_else(invalid)?;
    }
    let [x0, y0, x1, y1] = region;
    let bad_region = || {
        OutgoingError::Computer(ComputerError::InvalidInput {
            reason: format!(
                "zoom region [x0,y0,x1,y1] must use normalized 0..999 near edges with exclusive far edges up to 1000 (at least 8x8 frame pixels); received [{x0},{y0},{x1},{y1}]"
            ),
        })
    };
    if x0 < 0 || y0 < 0 || x0 >= 1000 || y0 >= 1000 || x1 > 1000 || y1 > 1000 || x0 >= x1 || y0 >= y1 {
        return Err(bad_region());
    }
    let scaled = |v: i64, size: i64| {
        let value = (2 * i128::from(v) * i128::from(size) + 1000).div_euclid(2000);
        i64::try_from(value).unwrap_or(i64::MAX)
    };
    let (fx0, fy0, fx1, fy1) = (scaled(x0, frame.width), scaled(y0, frame.height), scaled(x1, frame.width), scaled(y1, frame.height));
    if fx1 - fx0 < MIN_REGION_EDGE || fy1 - fy0 < MIN_REGION_EDGE {
        return Err(bad_region());
    }
    command.insert("region".into(), json!([fx0, fy0, fx1, fy1]));
    Ok(region)
}

fn project_host_element_bounds(row: &mut Value, frame_w: i64, frame_h: i64) {
    let Some(fields) = row.as_object_mut() else { return };
    if let Some(edges) = fields.get("bounds").and_then(Value::as_array).filter(|edges| edges.len() == 4)
        && let (Some(x), Some(y), Some(w), Some(h)) = (
            edges[0].as_f64().filter(|n| n.is_finite()),
            edges[1].as_f64().filter(|n| n.is_finite()),
            edges[2].as_f64().filter(|n| n.is_finite()),
            edges[3].as_f64().filter(|n| n.is_finite()),
        )
        && let Some(projected) = project_box_in_space(x, y, w, h, 0, 0, frame_w, frame_h, frame_w, frame_h, CoordinateSpace::Normalized1000)
    {
        fields.insert("bounds".into(), json!(projected));
        return;
    }
    let num = |key: &str| fields.get(key).and_then(Value::as_f64).filter(|n| n.is_finite());
    if let (Some(x), Some(y), Some(w), Some(h)) = (num("x"), num("y"), num("width"), num("height"))
        && let Some(projected) = project_box_in_space(x, y, w, h, 0, 0, frame_w, frame_h, frame_w, frame_h, CoordinateSpace::Normalized1000)
    {
        fields.insert("bounds".into(), json!(projected));
    }
}

fn project_host_ocr_rows(ocr: &mut Map<String, Value>, frame_w: i64, frame_h: i64) {
    let field_num = |row: &Map<String, Value>, k: &str| row.get(k).and_then(Value::as_f64).filter(|n| n.is_finite());
    for key in ["lines", "words"] {
        let Some(Value::Array(rows)) = ocr.get_mut(key) else { continue };
        for row in rows.iter_mut().filter_map(Value::as_object_mut) {
            let rect = (field_num(row, "x"), field_num(row, "y"), field_num(row, "width"), field_num(row, "height"));
            let center = (field_num(row, "center_x"), field_num(row, "center_y"));
            if let (Some(x), Some(y), Some(w), Some(h)) = rect
                && let Some([nx, ny, nw, nh]) = project_box_in_space(x, y, w, h, 0, 0, frame_w, frame_h, frame_w, frame_h, CoordinateSpace::Normalized1000)
            {
                row.insert("x".into(), json!(nx));
                row.insert("y".into(), json!(ny));
                row.insert("width".into(), json!(nw));
                row.insert("height".into(), json!(nh));
            }
            if let (Some(cx), Some(cy)) = center {
                let (nx, ny) = project_point_in_space(cx.round() as i64, cy.round() as i64, frame_w, frame_h, CoordinateSpace::Normalized1000);
                row.insert("center_x".into(), json!(nx));
                row.insert("center_y".into(), json!(ny));
            }
        }
    }
}

fn process_frame_object(
    frame: &mut Map<String, Value>,
    space: CoordinateSpace,
    fallback_window: Option<&str>,
    reply_frame: Option<&HostFrameMeta>,
    frames: Option<&Mutex<HostFrameCache>>,
) {
    if frame.get("coordinate_space").and_then(Value::as_str) == Some("screen") {
        return;
    }
    let frame_id = frame
        .get("frame_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .or_else(|| reply_frame.map(|f| f.id.as_str()).filter(|id| !id.is_empty()))
        .unwrap_or_default();
    if frame_id.is_empty() && frame.get("coordinate_space").and_then(Value::as_str) != Some("frame") {
        return;
    }
    let width = int(frame.get("width")).filter(|w| *w > 0).or_else(|| reply_frame.map(|f| f.width).filter(|w| *w > 0));
    let height = int(frame.get("height")).filter(|h| *h > 0).or_else(|| reply_frame.map(|f| f.height).filter(|h| *h > 0));
    let (Some(width), Some(height)) = (width, height) else {
        if !frame_id.is_empty() {
            forget_host_frame(frames, frame_id, space);
        }
        return;
    };
    let window_id = frame
        .get("window_id")
        .and_then(Value::as_str)
        .filter(|w| !w.is_empty())
        .or_else(|| reply_frame.and_then(|f| f.window_id.as_deref()))
        .or(fallback_window);
    remember_host_frame(frames, frame_id, width, height, space, window_id);
    if space != CoordinateSpace::Normalized1000 {
        return;
    }
    frame.insert("coordinate_space".into(), json!(CoordinateSpace::Normalized1000.wire_name()));
    if let Some(Value::String(description)) = frame.get_mut("description") {
        *description = description.replace(CoordinateSpace::FramePixels.description_clause(), CoordinateSpace::Normalized1000.description_clause());
    }
    if let Some(Value::Array(elements)) = frame.get_mut("elements") {
        for element in elements.iter_mut() {
            project_host_element_bounds(element, width, height);
        }
    }
    if let Some(Value::Object(delta)) = frame.get_mut("elements_delta")
        && let Some(Value::Array(added)) = delta.get_mut("added")
    {
        for element in added.iter_mut() {
            project_host_element_bounds(element, width, height);
        }
    }
    if let Some(Value::Object(ocr)) = frame.get_mut("ocr") {
        project_host_ocr_rows(ocr, width, height);
    }
}

/// Reads `frame_id` and optional `window_id` from the host's trailing `; frame_id=...` suffix.
/// Frame dimensions are never read out of prose: they come only from structured host metadata or image bytes.
fn plain_frame_ids(text: &str) -> (Option<&str>, Option<&str>) {
    let first = text.lines().next().unwrap_or(text);
    let Some((_, tail)) = first.rsplit_once("; frame_id=") else {
        return (None, None);
    };
    let segment = tail.split(';').next().unwrap_or(tail);
    let mut parts = segment.split_whitespace();
    let frame_id = parts.next().filter(|id| !id.is_empty());
    let window_id = parts.find_map(|token| token.strip_prefix("window_id=")).filter(|id| !id.is_empty());
    (frame_id, window_id)
}

fn rewrite_plain_frame_text(
    reply: &str,
    space: CoordinateSpace,
    zoom_region: Option<[i64; 4]>,
    reply_frame: Option<&HostFrameMeta>,
    image_dims: Option<(i64, i64)>,
    frames: Option<&Mutex<HostFrameCache>>,
) -> String {
    let (plain_id, plain_window) = plain_frame_ids(reply);
    let frame_id = reply_frame.map(|f| f.id.as_str()).filter(|id| !id.is_empty()).or(plain_id);
    let window_id = reply_frame.and_then(|f| f.window_id.as_deref()).or(plain_window);
    let dims = reply_frame.map(|f| (f.width, f.height)).filter(|(w, h)| *w > 0 && *h > 0).or(image_dims);
    if let (Some(id), Some((w, h))) = (frame_id, dims) {
        remember_host_frame(frames, id, w, h, space, window_id);
    } else if let Some(id) = frame_id {
        // A new frame arrived without structured dimensions; remove any stale entry for this id so its size is never reused.
        forget_host_frame(frames, id, space);
    }
    if space != CoordinateSpace::Normalized1000 {
        return reply.to_owned();
    }
    let mut out = reply.replace(CoordinateSpace::FramePixels.description_clause(), CoordinateSpace::Normalized1000.description_clause());
    if let Some([x0, y0, x1, y1]) = zoom_region
        && let Some(start) = out.find(" region (")
        && let Some(mid) = out[start..].find(")-(")
        && let Some(end) = out[start + mid + 3..].find(')')
    {
        let replace_end = start + mid + 3 + end + 1;
        out.replace_range(start..replace_end, &format!(" region ({x0},{y0})-({x1},{y1})"));
    }
    const OCR_BOXES_MARKER: &str = "; boxes are pixels in this frame:\n";
    if let (Some((w, h)), Some((head, tail))) = (dims, out.split_once(OCR_BOXES_MARKER)) {
        let projected: Vec<String> = tail
            .lines()
            .map(|line| {
                let Some(rest) = line.strip_prefix('[') else { return line.to_owned() };
                let Some((coords, label)) = rest.split_once("] ") else { return line.to_owned() };
                let Some((xy, wh)) = coords.split_once(' ') else { return line.to_owned() };
                let Some((x, y)) = xy.split_once(',') else { return line.to_owned() };
                let Some((bw, bh)) = wh.split_once('x') else { return line.to_owned() };
                if let (Ok(x), Ok(y), Ok(bw), Ok(bh)) = (x.parse::<f64>(), y.parse::<f64>(), bw.parse::<f64>(), bh.parse::<f64>())
                    && let Some([nx, ny, nw, nh]) = project_box_in_space(x, y, bw, bh, 0, 0, w, h, w, h, CoordinateSpace::Normalized1000)
                {
                    return format!("[{nx},{ny} {nw}x{nh}] {label}");
                }
                line.to_owned()
            })
            .collect();
        out = format!("{head}; boxes are normalized 0..999 in this frame:\n{}", projected.join("\n"));
    }
    out
}

/// A handed-off secret is typed through the desktop host's router as a helper command (`computerSecretInput`): the `find` of its
/// bound window and the `type` of the secret, the host admitting them (observation only, the lane, the person's control).
#[async_trait]
impl ComputerSecretHost for DesktopHostBackend {
    async fn execute(&self, mut command: Map<String, Value>) -> Result<Map<String, Value>, String> {
        let message = |error: ComputerError| match error {
            ComputerError::Failed { message, .. } => message,
            ComputerError::Unavailable { reason } | ComputerError::InvalidInput { reason } => reason,
            ComputerError::Denied => "denied".to_owned(),
            ComputerError::Cancelled => "cancelled".to_owned(),
        };
        // Off is reported as off, whatever else would also refuse; `post` looks again where it sends.
        self.authority.check().map_err(message)?;
        if !self.desktop.serves(HostCapability::Computer) {
            return Err(message(bridge_unavailable()));
        }
        // The owner's pid proof is no command of a session: the desktop reads the process through its own method, so the public
        // command policy never sees it.
        if text(&command, "action") == "process_fate" {
            return self.process_fate(&command).await;
        }
        self.hold_for_secret(&command).map_err(message)?;
        if !js_trim(&self.session_id).is_empty() {
            command.insert("session_id".into(), json!(self.session_id));
        }
        self.bound.store(true, Ordering::SeqCst);
        match self.post(command, &CancellationToken::new(), REQUEST_TIMEOUT).await {
            Ok(Posted::Reply(reply)) if reply.is_error => Err(reply.text),
            Ok(Posted::Reply(reply)) => Ok(payload(&reply.text)),
            Ok(Posted::Refused(refusal)) => Err(refusal),
            Err(error) => Err(message(error)),
        }
    }

    fn arm_focus(&self) {
        self.secret_focus.store(true, Ordering::SeqCst);
    }
}

#[async_trait]
impl ComputerBackend for DesktopHostBackend {
    async fn run(&self, request: ComputerRequest, cancel: CancellationToken) -> Result<Vec<ToolPart>, ComputerError> {
        self.run_in_space(request, CoordinateSpace::FramePixels, cancel).await
    }

    async fn run_in_space(&self, request: ComputerRequest, space: CoordinateSpace, cancel: CancellationToken) -> Result<Vec<ToolPart>, ComputerError> {
        // Node's client reads the bridge's discovery before it validates or dispatches anything.
        if !self.desktop.serves(HostCapability::Computer) {
            return Err(bridge_unavailable());
        }
        let Some(input) = request.input.as_object() else {
            return Err(ComputerError::InvalidInput { reason: format!("Computer Use action \"{}\" input must be an object", request.action.wire_name()) });
        };
        validate(request.action, input).map_err(|reason| ComputerError::InvalidInput { reason })?;
        let mut command = host_command(request.action, input)?;
        let request_window = request.input.get("window_id").and_then(Value::as_str).filter(|w| !w.is_empty());
        let zoom_region = match self.translate_outgoing(&mut command, space, request_window) {
            Ok(region) => region,
            Err(OutgoingError::Computer(err)) => return Err(err),
            Err(OutgoingError::StaleFrame { message, window_id }) => {
                return self.refused_stale(message, window_id, space, &cancel).await;
            }
        };
        if !js_trim(&self.session_id).is_empty() {
            command.insert("session_id".into(), json!(self.session_id));
        }
        if matches!(
            text(&command, "action"),
            "capture" | "sequence" | "focus_window" | "move_window" | "window_state" | "close_window" | "terminate_process" | "launch" | "invoke_menu"
        ) {
            command.insert("coordinate_space".into(), json!(space.wire_name()));
        }
        if Value::Object(command.clone()).to_string().len() > MAX_REQUEST_BYTES {
            return Err(reported("Error: computer request exceeds byte limit; no input was dispatched"));
        }
        self.hold_for_secret(&command)?;
        self.bound.store(true, Ordering::SeqCst);
        let posted = self.post(command.clone(), &cancel, REQUEST_TIMEOUT).await;
        // A call cancelled while its request was out ends as aborted, whatever came back (`readComputerBridgeBody`).
        if cancel.is_cancelled() {
            return Err(self.aborted(&command).await);
        }
        let posted = posted?;
        let action = request.action.wire_name();
        match posted {
            Posted::Refused(message) => self.refused(message, &request, space, &cancel).await,
            Posted::Reply(reply) => {
                let reply = if is_pending(&reply.text) { self.settle_pending(reply, &command, &cancel).await? } else { reply };
                tool_result(reply, action, &request.input, space, zoom_region, &self.frames)
            }
        }
    }

    fn inject(&self, input: ScreenInput) -> Result<InputOutcome, ComputerError> {
        computer_policy::admit_screen_input((self.observe_only)())?;
        self.screen.inject(input)
    }

    fn release_input(&self) -> Result<u32, ComputerError> {
        self.screen.release()
    }

    fn input_desktop(&self) -> Option<DesktopIdentity> {
        self.screen.input_desktop()
    }

    fn displays(&self) -> Result<Vec<DisplayInfo>, ComputerError> {
        self.screen.displays()
    }

    fn screen_source(&self, display: DisplayId) -> Result<Box<dyn MediaFrameSource>, ComputerError> {
        self.screen.source(display)
    }

    fn status(&self) -> ComputerStatus {
        ComputerStatus { active: self.bound.load(Ordering::SeqCst), observe_only: (self.observe_only)(), controller: None }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use mixdog_core_api::domain::computer::ComputerAction;

    use super::*;

    enum Answer {
        Reply(Value),
        Rpc(i64, &'static str),
        Unavailable(&'static str),
        Hang,
    }

    struct FakeHost {
        serving: bool,
        script: Mutex<VecDeque<Answer>>,
        seen: Mutex<Vec<Value>>,
    }

    impl FakeHost {
        fn new(answers: Vec<Answer>) -> Arc<Self> {
            Arc::new(Self { serving: true, script: Mutex::new(answers.into()), seen: Mutex::default() })
        }

        fn commands(&self) -> Vec<Value> {
            self.seen.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl HostChannel for FakeHost {
        async fn request(&self, capability: HostCapability, method: Method, params: Value) -> Result<Value, HostError> {
            assert!(capability == HostCapability::Computer && [METHOD, FATE_METHOD].contains(&method.as_str()));
            self.seen.lock().unwrap().push(params);
            let answer = self.script.lock().unwrap().pop_front();
            match answer {
                Some(Answer::Reply(value)) => Ok(value),
                Some(Answer::Rpc(code, message)) => Err(HostError::Rpc { code, message: message.into(), data: None }),
                Some(Answer::Unavailable(detail)) => {
                    Err(HostError::Core(CoreError::CapabilityUnavailable { capability: "desktopHost".into(), detail: detail.into() }))
                }
                Some(Answer::Hang) => std::future::pending().await,
                None => Err(HostError::Core(CoreError::CapabilityUnavailable { capability: "desktopHost".into(), detail: "noClaimant".into() })),
            }
        }

        fn serves(&self, _: HostCapability) -> bool {
            self.serving
        }

        fn notify(&self, _: HostCapability, _: Method, _: Value) -> Result<(), CoreError> {
            unreachable!("a computer command is a request")
        }
    }

    #[derive(Default)]
    struct Blobs(HashMap<String, Vec<u8>>);

    #[async_trait]
    impl ComputerBlobs for Blobs {
        async fn read(&self, digest: &str) -> Result<Vec<u8>, ComputerError> {
            self.0.get(digest).cloned().ok_or(ComputerError::Unavailable { reason: "no blob".into() })
        }
    }

    fn backend(host: &Arc<FakeHost>) -> DesktopHostBackend {
        let blobs = Blobs(HashMap::from([("d1".to_owned(), vec![1, 2, 3])]));
        DesktopHostBackend::new(host.clone(), Arc::new(blobs), "thread-1", Arc::new(|| false))
    }

    fn ok(text: &str) -> Answer {
        Answer::Reply(json!({ "ok": true, "text": text }))
    }

    fn capture() -> ComputerRequest {
        ComputerRequest { action: ComputerAction::Capture, input: json!({ "window_id": "hwnd:0x2" }) }
    }

    fn failure(error: ComputerError) -> (String, String) {
        match error {
            ComputerError::Failed { code, message } => (code, message),
            other => panic!("{other:?}"),
        }
    }

    /// The owner's pid proof is the desktop's own method with the process alone: never a session's command.
    #[tokio::test]
    async fn a_process_read_goes_to_its_own_method_and_not_as_a_command() {
        let host = FakeHost::new(vec![Answer::Reply(json!({ "state": "running", "created": "133" })), Answer::Rpc(-32000, "no host")]);
        let read = |pid: u64| {
            let mut command = Map::new();
            command.insert("action".into(), json!("process_fate"));
            command.insert("pid".into(), json!(pid));
            command.insert("created".into(), json!(""));
            command
        };
        let answer = ComputerSecretHost::execute(&backend(&host), read(4321)).await.unwrap();
        assert_eq!((answer["state"].clone(), answer["created"].clone()), (json!("running"), json!("133")));
        assert_eq!(ComputerSecretHost::execute(&backend(&host), read(1)).await, Err("no host".to_owned()));
        assert_eq!(host.commands(), vec![json!({ "pid": 4321, "created": "" }), json!({ "pid": 1, "created": "" })]);
    }

    #[tokio::test]
    async fn a_reply_is_the_canonical_text_and_its_image_read_from_the_blob_store() {
        let text = json!({
            "ok": true, "action": "snapshot", "width": 640, "height": 480, "timings_ms": { "x": 1 },
            "elements": [{ "mark": 3, "ref": "e1", "role": "Button", "name": "Save", "bounds": [1, 2, 30, 40], "actions": ["click"] }]
        })
        .to_string();
        let host = FakeHost::new(vec![Answer::Reply(json!({
            "ok": true, "text": text, "imageBlob": { "digest": "d1", "byteLength": 3, "mimeType": "image/png" }
        }))]);
        let parts = backend(&host).run(capture(), CancellationToken::new()).await.unwrap();
        let ToolPart::Text(shown) = &parts[0] else { panic!("text first") };
        let shown: Value = serde_json::from_str(shown).unwrap();
        assert_eq!(shown["action"], "capture");
        assert_eq!(shown["mode"], "state");
        assert!(shown.get("timings_ms").is_none());
        assert_eq!(shown["elements"][0], "#3 [e1] Button \"Save\" @1,2,30,40 click");
        assert_eq!(parts[1], ToolPart::Image { mime: "image/png".into(), data: ImageData::Bytes(vec![1, 2, 3]), width: Some(640), height: Some(480) });
        // The request is the bridge command and names the session both ways.
        let sent = &host.commands()[0];
        assert_eq!(sent["sessionThreadId"], "thread-1");
        assert_eq!((sent["command"]["action"].clone(), sent["command"]["session_id"].clone()), (json!("capture"), json!("thread-1")));
        assert_eq!(sent["command"]["window_id"], "hwnd:0x2");
    }

    /// Every command names what the host hides for the session, and nothing where there is nothing to hide.
    #[tokio::test]
    async fn a_command_names_the_secrets_of_its_session_to_the_host() {
        let secrets: SecretsOf = Arc::new(|session: &str| if session == "thread-1" { vec![("Tr0ub4dor&3".to_owned(), "[redacted]")] } else { Vec::new() });
        let host = FakeHost::new(vec![ok("OK"), ok("OK"), ok("OK")]);
        let held = backend(&host).with_secrets(secrets.clone());
        held.run(capture(), CancellationToken::new()).await.unwrap();
        assert!(held.session_control("execution_end", Map::new(), REQUEST_TIMEOUT).await);
        let other = DesktopHostBackend::new(host.clone(), Arc::new(Blobs::default()), "thread-2", Arc::new(|| false)).with_secrets(secrets);
        other.run(capture(), CancellationToken::new()).await.unwrap();
        let sent: Vec<_> = host.commands().iter().map(|sent| sent["command"].get("secrets").cloned()).collect();
        let named = Some(json!([["Tr0ub4dor&3", "[redacted]"]]));
        assert_eq!(sent, [named.clone(), named, None]);
    }

    #[tokio::test]
    async fn an_image_that_is_not_what_the_reply_says_is_refused() {
        for blob in [
            json!({ "digest": "d1", "byteLength": 4, "mimeType": "image/png" }),
            json!({ "digest": "d1", "byteLength": 3, "mimeType": "image/gif" }),
            json!({ "digest": "missing", "byteLength": 3, "mimeType": "image/png" }),
        ] {
            let host = FakeHost::new(vec![Answer::Reply(json!({ "ok": true, "text": "OK", "imageBlob": blob }))]);
            let (code, message) = failure(backend(&host).run(capture(), CancellationToken::new()).await.unwrap_err());
            assert_eq!(code, REPORTED_CODE);
            assert!(message.starts_with("Error: computer bridge returned an invalid or oversized image"));
        }
    }

    #[tokio::test]
    async fn an_error_reply_and_a_failed_payload_are_error_results() {
        let host = FakeHost::new(vec![Answer::Reply(json!({ "ok": true, "text": "boom", "isError": true }))]);
        let (code, message) = failure(backend(&host).run(capture(), CancellationToken::new()).await.unwrap_err());
        assert_eq!((code.as_str(), message.as_str()), (REPORTED_CODE, "boom"));
        let failed = json!({ "ok": false, "action": "capture", "code": "pixel_unavailable" }).to_string();
        let host = FakeHost::new(vec![ok(&failed)]);
        let (_, message) = failure(backend(&host).run(capture(), CancellationToken::new()).await.unwrap_err());
        let message: Value = serde_json::from_str(&message).unwrap();
        assert_eq!(message["recovery"]["next"], "capture");
    }

    #[tokio::test]
    async fn a_refusal_keeps_the_hosts_text_and_its_code() {
        let host = FakeHost::new(vec![Answer::Reply(json!({ "ok": false, "error": "computer_user_takeover: the user has the desktop" }))]);
        let (code, message) = failure(backend(&host).run(capture(), CancellationToken::new()).await.unwrap_err());
        assert_eq!((code.as_str(), message.as_str()), ("computer_user_takeover", "computer_user_takeover: the user has the desktop"));
    }

    #[tokio::test]
    async fn a_stale_target_is_captured_again_with_the_refusal_and_its_image() {
        let fresh = Answer::Reply(json!({ "ok": true, "text": "fresh", "imageBlob": { "digest": "d1", "byteLength": 3, "mimeType": "image/png" } }));
        let host = FakeHost::new(vec![Answer::Reply(json!({ "ok": false, "error": "stale_target: moved" })), fresh]);
        let act = ComputerRequest { action: ComputerAction::Window, input: json!({ "window_id": "hwnd:0x2", "operation": "focus" }) };
        let parts = backend(&host).run(act, CancellationToken::new()).await.unwrap();
        assert_eq!(parts.len(), 3, "{parts:?}");
        let ToolPart::Text(refusal) = &parts[0] else { panic!("the refusal first") };
        assert!(refusal.starts_with("Error: stale_target: moved\nRecovery: no input was sent; window hwnd:0x2 was captured again below."));
        assert_eq!(parts[1], ToolPart::Text("fresh".into()));
        assert_eq!(parts[2], ToolPart::Image { mime: "image/png".into(), data: ImageData::Bytes(vec![1, 2, 3]), width: None, height: None });
        assert_eq!(host.commands()[1]["command"]["action"], "capture");
    }

    #[tokio::test]
    async fn a_failed_recapture_leaves_the_stale_refusal_as_the_hosts_text() {
        let host = FakeHost::new(vec![
            Answer::Reply(json!({ "ok": false, "error": "stale_target: moved" })),
            Answer::Reply(json!({ "ok": false, "error": "window_target_not_found: hwnd:0x2 is closed" })),
        ]);
        let act = ComputerRequest { action: ComputerAction::Window, input: json!({ "window_id": "hwnd:0x2", "operation": "focus" }) };
        let (code, message) = failure(backend(&host).run(act, CancellationToken::new()).await.unwrap_err());
        assert_eq!((code.as_str(), message.as_str()), ("stale_target", "stale_target: moved"));
        assert_eq!(host.commands().len(), 2);
    }

    #[tokio::test]
    async fn a_host_that_does_not_know_the_method_makes_computer_unavailable() {
        let host = FakeHost::new(vec![Answer::Rpc(METHOD_NOT_FOUND, "method not found")]);
        let (code, message) = failure(backend(&host).run(capture(), CancellationToken::new()).await.unwrap_err());
        assert_eq!(
            (code.as_str(), message.as_str()),
            (REPORTED_CODE, "Error: computer use is unavailable; open the Mixdog desktop app and enable Computer Use in settings")
        );
        // Another JSON-RPC error is the host's own failure text.
        let host = FakeHost::new(vec![Answer::Rpc(-32000, "capture_failed: no display")]);
        let (code, message) = failure(backend(&host).run(capture(), CancellationToken::new()).await.unwrap_err());
        assert_eq!((code.as_str(), message.as_str()), ("capture_failed", "capture_failed: no display"));
    }

    #[tokio::test]
    async fn no_claimant_is_unavailable_and_sends_nothing() {
        let host = Arc::new(FakeHost { serving: false, script: Mutex::default(), seen: Mutex::default() });
        let (_, message) = failure(backend(&host).run(capture(), CancellationToken::new()).await.unwrap_err());
        assert!(message.contains("computer use is unavailable"));
        assert!(host.commands().is_empty());
        // A claimant that closes before it answers: a read is unavailable, an input may have executed.
        let host = FakeHost::new(vec![]);
        let (_, message) = failure(backend(&host).run(capture(), CancellationToken::new()).await.unwrap_err());
        assert!(message.contains("computer use is unavailable"));
        let host = FakeHost::new(vec![]);
        let click = ComputerRequest { action: ComputerAction::Window, input: json!({ "window_id": "hwnd:0x2", "operation": "focus" }) };
        let (_, message) = failure(backend(&host).run(click, CancellationToken::new()).await.unwrap_err());
        assert!(message.contains("may have executed and was not replayed"));
    }

    #[tokio::test]
    async fn the_channels_deadline_is_the_clients_timeout() {
        let host = FakeHost::new(vec![Answer::Unavailable("timedOut")]);
        let (_, message) = failure(backend(&host).run(capture(), CancellationToken::new()).await.unwrap_err());
        assert_eq!(message, "Error: computer bridge timed out");
        let host = FakeHost::new(vec![Answer::Unavailable("timedOut")]);
        let focus = ComputerRequest { action: ComputerAction::Window, input: json!({ "window_id": "hwnd:0x2", "operation": "focus" }) };
        let (_, message) = failure(backend(&host).run(focus, CancellationToken::new()).await.unwrap_err());
        assert!(message.contains("may have executed and was not replayed"));
    }

    #[tokio::test]
    async fn an_input_that_breaks_the_contract_is_refused_before_the_host_is_asked() {
        let host = FakeHost::new(vec![]);
        let bad = ComputerRequest { action: ComputerAction::Act, input: json!({ "window_id": "hwnd:0x2" }) };
        assert!(matches!(backend(&host).run(bad, CancellationToken::new()).await, Err(ComputerError::InvalidInput { .. })));
        assert!(host.commands().is_empty());
    }

    /// A secret typed through the dual path is a helper command the host answers; once its field may hold focus a read is refused,
    /// and the next input lifts the hold.
    #[tokio::test]
    async fn a_secret_is_typed_through_the_host_and_holds_the_reads() {
        let host = FakeHost::new(vec![ok(r#"{"found":true}"#), ok(r#"{"typed":true}"#), ok("{}")]);
        let backend = backend(&host);
        let found = ComputerSecretHost::execute(&backend, command_of(&[("action", json!("find"))])).await.unwrap();
        assert_eq!(found["found"], json!(true));
        backend.arm_focus();
        assert!(ComputerSecretHost::execute(&backend, command_of(&[("action", json!("find"))])).await.unwrap_err().starts_with("capture_withheld"));
        let typed = ComputerSecretHost::execute(&backend, command_of(&[("action", json!("type")), ("text", json!("x"))])).await.unwrap();
        assert_eq!(typed["typed"], json!(true));
        assert!(ComputerSecretHost::execute(&backend, command_of(&[("action", json!("find"))])).await.is_ok(), "the hold was lifted by the input");
        assert_eq!(host.commands().iter().map(|command| command["command"]["session_id"].clone()).collect::<Vec<_>>(), vec![json!("thread-1"); 3]);
    }

    #[tokio::test]
    async fn a_pause_by_the_person_is_waited_out_and_ends_with_a_fresh_capture() {
        let paused = json!({ "ok": false, "status": "paused", "code": PENDING_CODE, "completed_steps": 1, "total_steps": 2 }).to_string();
        let resumed = json!({ "status": "resumed", "resumed": true }).to_string();
        let fresh = json!({ "ok": true, "action": "capture" }).to_string();
        let host = FakeHost::new(vec![ok(&paused), ok(&resumed), ok(&fresh)]);
        let parts = backend(&host).run(capture(), CancellationToken::new()).await.unwrap();
        let ToolPart::Text(shown) = &parts[0] else { panic!("text") };
        let shown: Value = serde_json::from_str(shown).unwrap();
        assert_eq!((shown["status"].clone(), shown["ok"].clone(), shown["input_replayed"].clone()), (json!("resumed"), json!(true), json!(false)));
        assert_eq!(shown["observation"]["ok"], true);
        // Only reads were sent after the original command.
        let sent: Vec<Value> = host.commands().iter().map(|c| c["command"]["action"].clone()).collect();
        assert_eq!(sent, [json!("capture"), json!("wait_for_user"), json!("capture")]);
        assert_eq!(host.commands()[1]["command"]["timeout_ms"], 60_000);
    }

    #[tokio::test]
    async fn a_resume_that_is_not_confirmed_ends_the_wait_without_replaying_input() {
        let paused = json!({ "ok": false, "status": "paused", "code": PENDING_CODE }).to_string();
        let host = FakeHost::new(vec![ok(&paused), ok(&json!({ "status": "cancelled", "reason": "stopped" }).to_string())]);
        let parts = backend(&host).run(capture(), CancellationToken::new()).await.unwrap();
        let ToolPart::Text(shown) = &parts[0] else { panic!("text") };
        let shown: Value = serde_json::from_str(shown).unwrap();
        assert_eq!((shown["status"].clone(), shown["reason"].clone(), shown["input_replayed"].clone()), (json!("cancelled"), json!("stopped"), json!(false)));
    }

    #[test]
    fn the_act_steps_read_in_the_tools_names() {
        let reply = json!({
            "ok": true, "action": "sequence", "completed_steps": 2, "total_steps": 2,
            "window_transition": { "to": "w2" },
            "steps": [
                { "action": "click", "ok": true, "window_transition": { "to": "w2" } },
                { "action": "type_text", "ok": false, "status": "weird" }
            ],
            "capture_after": { "ok": true, "capture_attempts": 2 }
        })
        .to_string();
        let input = json!({ "window_id": "w", "actions": [{ "type": "left_click" }, {}] });
        let shown: Value = serde_json::from_str(&canonical_text(&reply, "act", &input)).unwrap();
        assert_eq!(shown["action"], "act");
        assert_eq!((shown["completed_actions"].clone(), shown["total_actions"].clone()), (json!(2), json!(2)));
        assert_eq!(shown["actions"][0], json!({ "type": "left_click", "status": "succeeded" }));
        assert_eq!(shown["actions"][1], json!({ "type": "type_text", "status": "failed" }));
        assert_eq!(shown["observation"], json!({ "ok": true }));
        for gone in ["steps", "completed_steps", "total_steps", "capture_after"] {
            assert!(shown.get(gone).is_none(), "{gone}");
        }
    }

    #[test]
    fn text_that_is_not_a_result_and_a_clipboard_read_stay_as_they_are() {
        let input = json!({ "operation": "read" });
        assert_eq!(canonical_text("plain", "list", &json!({})), "plain");
        assert_eq!(canonical_text("{\"action\":\"x\",\"ok\":false}", "clipboard", &input), "{\"action\":\"x\",\"ok\":false}");
        assert!(!canonical_is_error("{\"action\":\"clipboard\",\"ok\":false}", "clipboard", &input));
        assert!(canonical_is_error("{\"action\":\"list\",\"ok\":false}", "list", &json!({})));
        assert_eq!(canonical_text("{\"x\":1}", "list", &json!({})), "{\"x\":1}");
    }

    #[test]
    fn ocr_lines_and_the_delta_summary_are_rendered() {
        let reply = json!({
            "action": "capture", "ok": true,
            "ocr": { "lines": [{ "mark": 1, "text": "Hello world", "x": 1, "y": 2, "width": 3, "height": 4, "line": 2 }] },
            "elements_delta": { "added": [{ "role": "Edit", "name": "", "source": "ocr", "state": "ocr", "enabled": false }] },
            "changes": { "added": 1 }
        })
        .to_string();
        let shown: Value = serde_json::from_str(&canonical_text(&reply, "capture", &json!({ "mode": "zoom" }))).unwrap();
        assert_eq!(shown["mode"], "zoom");
        assert_eq!(shown["ocr"]["lines"][0], "#1 \"Hello world\" @1,2,3,4 line=2");
        assert_eq!(shown["elements_delta"]["added"][0], "Edit \"\" source=ocr disabled");
        assert!(shown.get("changes").is_none());
    }

    #[test]
    fn only_reads_may_be_asked_again() {
        let command = |action: &str| command_of(&[("action", json!(action))]);
        assert!(!may_have_executed(&command("capture")));
        assert!(may_have_executed(&command("sequence")));
        let mut read_only = command("sequence");
        read_only.insert("read_only".into(), json!(true));
        assert!(!may_have_executed(&read_only));
    }

    #[tokio::test(start_paused = true)]
    async fn a_cancelled_call_abandons_the_request_and_aborts_the_session() {
        let host = FakeHost::new(vec![Answer::Hang, ok("OK")]);
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            stop.cancel();
        });
        let click = ComputerRequest { action: ComputerAction::Window, input: json!({ "window_id": "hwnd:0x2", "operation": "focus" }) };
        let (code, message) = failure(backend(&host).run(click, cancel).await.unwrap_err());
        assert_eq!(code, REPORTED_CODE);
        assert_eq!(
            message,
            "Error: computer command aborted; input state and session resources were released; input may have partially executed; inspect fresh state before retrying"
        );
        let abort = &host.commands()[1]["command"];
        assert_eq!((abort["action"].clone(), abort["session_id"].clone()), (json!("session_abort"), json!("thread-1")));
    }

    fn png_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let img = image::RgbImage::new(width, height);
        img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).expect("encode test png");
        out
    }

    #[tokio::test]
    async fn normalized_1000_desktop_host_rewrites_captures_and_maps_outgoing_commands_to_frame_pixels() {
        let capture_reply = json!({
            "action": "capture",
            "ok": true,
            "frame_id": "frame-host-1",
            "width": 400,
            "height": 200,
            "coordinate_space": "frame",
            "description": "Window capture (400x200); frame_id=frame-host-1; coordinates are pixels in this frame",
            "elements": [{ "mark": 1, "ref": "e1", "role": "Button", "name": "Go", "bounds": [100, 50, 80, 40], "actions": ["click"] }],
            "ocr": {
                "lines": [{ "text": "Go", "x": 100, "y": 50, "width": 80, "height": 40, "line": 0 }],
                "words": [{ "text": "Go", "x": 160, "y": 80, "width": 80, "height": 40, "center_x": 200, "center_y": 100 }]
            }
        })
        .to_string();
        let zoom_png = png_bytes(300, 100);
        let zoom_reply = "Zoom of frame-host-1 region (100,100)-(400,200) (300x100, 99 bytes, PNG); frame_id=frame-host-2; coordinates are pixels in this frame\nOCR 1 lines, language en; boxes are pixels in this frame:\n[150,50 60x20] Save";
        let host = FakeHost::new(vec![
            ok(&capture_reply),
            ok("{\"action\":\"act\",\"ok\":true}"),
            Answer::Reply(json!({
                "ok": true,
                "text": zoom_reply,
                "imageBlob": { "digest": "zoom-png", "byteLength": zoom_png.len(), "mimeType": "image/png" }
            })),
        ]);
        let blobs = Blobs(HashMap::from([("zoom-png".to_owned(), zoom_png)]));
        let desktop = DesktopHostBackend::new(host.clone(), Arc::new(blobs), "thread-1", Arc::new(|| false));

        let captured = desktop
            .run_in_space(
                ComputerRequest { action: ComputerAction::Capture, input: json!({ "window_id": "hwnd:0x2", "mode": "state" }) },
                CoordinateSpace::Normalized1000,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let ToolPart::Text(text) = &captured[0] else { panic!("capture text") };
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["coordinate_space"], json!("normalized_1000"));
        assert!(parsed["description"].as_str().unwrap().contains(CoordinateSpace::Normalized1000.description_clause()));
        assert!(parsed["elements"][0].as_str().unwrap().contains("@250,250,200,200"), "{}", parsed["elements"][0]);
        assert!(parsed["ocr"]["lines"][0].as_str().unwrap().contains("@250,250,200,200"), "{}", parsed["ocr"]["lines"][0]);
        assert!(parsed["ocr"]["words"][0].as_str().unwrap().contains("@400,400,200,200"), "{}", parsed["ocr"]["words"][0]);

        // Clicking normalized (999, 500) on the 400x200 frame floors to frame pixel (399, 100) for the host.
        desktop
            .run_in_space(
                ComputerRequest {
                    action: ComputerAction::Act,
                    input: json!({ "window_id": "hwnd:0x2", "frame_id": "frame-host-1", "actions": [{ "type": "click", "x": 999, "y": 500 }] }),
                },
                CoordinateSpace::Normalized1000,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let sent_step = &host.commands()[1]["command"]["steps"][0];
        assert_eq!((sent_step["x"].clone(), sent_step["y"].clone()), (json!(399), json!(100)));

        // Out-of-range pointer coordinates are refused before hitting the host.
        let bad = desktop
            .run_in_space(
                ComputerRequest {
                    action: ComputerAction::Act,
                    input: json!({ "window_id": "hwnd:0x2", "frame_id": "frame-host-1", "actions": [{ "type": "click", "x": 1000, "y": 500 }] }),
                },
                CoordinateSpace::Normalized1000,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        let (_, bad_msg) = failure(bad);
        assert!(bad_msg.contains("normalized 0..999"), "{bad_msg}");
        assert_eq!(host.commands().len(), 2);

        // Zoom with exclusive far edge 1000 maps [250, 500, 1000, 1000] -> [100, 100, 400, 200] for the host and rewrites plain OCR boxes.
        let zoomed = desktop
            .run_in_space(
                ComputerRequest {
                    action: ComputerAction::Capture,
                    input: json!({ "mode": "zoom", "frame_id": "frame-host-1", "region": [250, 500, 1000, 1000], "include_ocr": true }),
                },
                CoordinateSpace::Normalized1000,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(host.commands()[2]["command"]["region"], json!([100, 100, 400, 200]));
        let ToolPart::Text(zoom_text) = &zoomed[0] else { panic!("zoom text") };
        assert!(zoom_text.contains("region (250,500)-(1000,1000)"), "{zoom_text}");
        assert!(zoom_text.contains(CoordinateSpace::Normalized1000.description_clause()), "{zoom_text}");
        assert!(zoom_text.contains("boxes are normalized 0..999 in this frame:\n[500,500 200x200] Save"), "{zoom_text}");
    }

    #[tokio::test]
    async fn desktop_host_reads_structured_image_dimensions_and_ignores_dimensions_in_window_title() {
        let shot_png = png_bytes(1200, 800);
        // Window title contains "(1920x1080)" before the actual capture size; geometry must come from the image bytes, not prose.
        let reply_text = "Screenshot of window \"clip (1920x1080).mp4 - Player\" (1200x800, 99 bytes, PNG); frame_id=frame-title-1 window_id=hwnd:0x2; coordinates are pixels in this frame";
        let host = FakeHost::new(vec![
            Answer::Reply(json!({
                "ok": true,
                "text": reply_text,
                "imageBlob": { "digest": "shot-1200x800", "byteLength": shot_png.len(), "mimeType": "image/png" }
            })),
            ok("{\"action\":\"act\",\"ok\":true}"),
        ]);
        let blobs = Blobs(HashMap::from([("shot-1200x800".to_owned(), shot_png)]));
        let desktop = DesktopHostBackend::new(host.clone(), Arc::new(blobs), "thread-1", Arc::new(|| false));

        desktop
            .run_in_space(
                ComputerRequest { action: ComputerAction::Capture, input: json!({ "window_id": "hwnd:0x2", "mode": "vision" }) },
                CoordinateSpace::Normalized1000,
                CancellationToken::new(),
            )
            .await
            .unwrap();

        // Normalized (500, 500) on 1200x800 maps to (600, 400), never (960, 540) from the window title.
        desktop
            .run_in_space(
                ComputerRequest {
                    action: ComputerAction::Act,
                    input: json!({ "window_id": "hwnd:0x2", "frame_id": "frame-title-1", "actions": [{ "type": "click", "x": 500, "y": 500 }] }),
                },
                CoordinateSpace::Normalized1000,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let sent_step = &host.commands()[1]["command"]["steps"][0];
        assert_eq!((sent_step["x"].clone(), sent_step["y"].clone()), (json!(600), json!(400)));
    }

    #[tokio::test]
    async fn desktop_host_refuses_unknown_frame_geometry_and_space_mismatch_with_fresh_capture_while_allowing_refs() {
        // 1) A frame without structured geometry (no imageBlob, no frame metadata) must refuse coordinate input rather than passing grid values on.
        let no_dims_text = "Screenshot of window \"clip (1920x1080).mp4 - Player\" (1200x800, 99 bytes, PNG); frame_id=frame-no-dims window_id=hwnd:0x2; coordinates are pixels in this frame";
        let fresh_px_png = png_bytes(1200, 800);
        let fresh_px_text =
            "Screenshot of window \"App\" (1200x800, 99 bytes, PNG); frame_id=frame-fresh-px window_id=hwnd:0x2; coordinates are pixels in this frame";
        let host = FakeHost::new(vec![
            ok(no_dims_text),
            Answer::Reply(json!({
                "ok": true,
                "text": fresh_px_text,
                "imageBlob": { "digest": "fresh-px", "byteLength": fresh_px_png.len(), "mimeType": "image/png" }
            })),
        ]);
        let blobs = Blobs(HashMap::from([("fresh-px".to_owned(), fresh_px_png.clone())]));
        let desktop = DesktopHostBackend::new(host.clone(), Arc::new(blobs), "thread-1", Arc::new(|| false));

        desktop
            .run_in_space(
                ComputerRequest { action: ComputerAction::Capture, input: json!({ "window_id": "hwnd:0x2", "mode": "vision" }) },
                CoordinateSpace::Normalized1000,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let refused_unknown = desktop
            .run_in_space(
                ComputerRequest {
                    action: ComputerAction::Act,
                    input: json!({ "window_id": "hwnd:0x2", "frame_id": "frame-no-dims", "actions": [{ "type": "click", "x": 500, "y": 500 }] }),
                },
                CoordinateSpace::Normalized1000,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let ToolPart::Text(refusal_msg) = &refused_unknown[0] else { panic!("expected refusal text, got {refused_unknown:?}") };
        assert!(refusal_msg.starts_with("Error: stale_frame: unknown frame_id frame-no-dims"), "{refusal_msg}");
        assert!(host.commands().iter().all(|c| c["command"]["action"] != "sequence"), "must never dispatch sequence on unknown geometry");

        // 2) Switching from Normalized1000 (frame-fresh-px was just captured in Normalized1000) to FramePixels refuses coordinate input
        //    and recaptures the window in FramePixels, while an element-ref action passes without refusal.
        let norm_png = png_bytes(1200, 800);
        let host2 = FakeHost::new(vec![
            Answer::Reply(json!({
                "ok": true,
                "text": "Screenshot of window \"App\" (1200x800, 99 bytes, PNG); frame_id=frame-norm window_id=hwnd:0x2; coordinates are pixels in this frame",
                "imageBlob": { "digest": "norm", "byteLength": norm_png.len(), "mimeType": "image/png" }
            })),
            Answer::Reply(json!({
                "ok": true,
                "text": fresh_px_text,
                "imageBlob": { "digest": "fresh-px", "byteLength": fresh_px_png.len(), "mimeType": "image/png" }
            })),
            ok("{\"action\":\"act\",\"ok\":true}"),
        ]);
        let blobs2 = Blobs(HashMap::from([("norm".to_owned(), norm_png), ("fresh-px".to_owned(), fresh_px_png)]));
        let desktop2 = DesktopHostBackend::new(host2.clone(), Arc::new(blobs2), "thread-1", Arc::new(|| false));

        desktop2
            .run_in_space(
                ComputerRequest { action: ComputerAction::Capture, input: json!({ "window_id": "hwnd:0x2", "mode": "vision" }) },
                CoordinateSpace::Normalized1000,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let mismatch = desktop2
            .run_in_space(
                ComputerRequest {
                    action: ComputerAction::Act,
                    input: json!({ "window_id": "hwnd:0x2", "frame_id": "frame-norm", "actions": [{ "type": "click", "x": 750, "y": 200 }] }),
                },
                CoordinateSpace::FramePixels,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let ToolPart::Text(mismatch_msg) = &mismatch[0] else { panic!("expected mismatch refusal text") };
        assert!(
            mismatch_msg.starts_with("Error: stale_frame:")
                && mismatch_msg.contains("normalized_1000")
                && mismatch_msg.contains("window hwnd:0x2 was captured again below"),
            "{mismatch_msg}"
        );
        let ToolPart::Text(recaptured_text) = &mismatch[1] else { panic!("expected fresh capture text") };
        assert!(recaptured_text.contains(CoordinateSpace::FramePixels.description_clause()), "{recaptured_text}");
        assert_eq!(host2.commands().len(), 2, "click must not have been sent to host");
        assert_eq!(host2.commands()[1]["command"]["action"], json!("capture"));

        // Element-ref action against the frame passes through without refusal.
        desktop2
            .run_in_space(
                ComputerRequest {
                    action: ComputerAction::Act,
                    input: json!({ "window_id": "hwnd:0x2", "frame_id": "frame-norm", "actions": [{ "type": "click", "ref": "e1" }] }),
                },
                CoordinateSpace::FramePixels,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(host2.commands()[2]["command"]["action"], json!("sequence"));
        assert_eq!(host2.commands()[2]["command"]["coordinate_space"], json!("frame"));
    }

    #[tokio::test]
    async fn desktop_host_file_output_frames_work_for_window_and_screen_on_frame_and_grid_models() {
        // 1. Frame-pixel model: window zoom and screen screenshot/zoom with image_output: "file" (no imageBlob)
        //    carry structured `frame` metadata and succeed on coordinate clicks; even an older host reply lacking
        //    `frame` never refuses a frame-pixel model that has never switched coordinate spaces.
        let host_px = FakeHost::new(vec![
            Answer::Reply(json!({
                "ok": true,
                "text": "Zoom of frame-0 region (0,0)-(400,300) (400x300, 99 bytes, JPEG quality 55); frame_id=frame-win-file; coordinates are pixels in this frame; frame written to /tmp/win.jpg (99 bytes)",
                "frame": { "id": "frame-win-file", "width": 400, "height": 300, "kind": "window", "sourceId": "window:2", "windowId": "hwnd:0x2" }
            })),
            ok("{\"action\":\"act\",\"ok\":true}"),
            Answer::Reply(json!({
                "ok": true,
                "text": "Screenshot of Display 1 (1200x800, 99 bytes, JPEG quality 55); frame_id=frame-scr-file; coordinates are pixels in this frame; frame written to /tmp/scr.jpg (99 bytes)",
                "frame": { "id": "frame-scr-file", "width": 1200, "height": 800, "kind": "screen", "sourceId": "screen:0", "displayId": "0" }
            })),
            Answer::Reply(json!({
                "ok": true,
                "text": "Zoom of frame-scr-file region (0,0)-(600,400) (600x400, 99 bytes, JPEG quality 55); frame_id=frame-scr-zoom; coordinates are pixels in this frame; frame written to /tmp/scr-zoom.jpg (99 bytes)",
                "frame": { "id": "frame-scr-zoom", "width": 600, "height": 400, "kind": "screen", "sourceId": "screen:0", "displayId": "0" }
            })),
            ok("{\"action\":\"act\",\"ok\":true}"),
            // Legacy file-output reply with neither imageBlob nor frame: frame-pixel model that never changed space is not refused.
            Answer::Reply(json!({
                "ok": true,
                "text": "Screenshot of Display 1 (1200x800, 99 bytes, JPEG quality 55); frame_id=frame-legacy; coordinates are pixels in this frame; frame written to /tmp/legacy.jpg (99 bytes)"
            })),
            ok("{\"action\":\"act\",\"ok\":true}"),
        ]);
        let desktop_px = DesktopHostBackend::new(host_px.clone(), Arc::new(Blobs::default()), "thread-px", Arc::new(|| false));
        desktop_px
            .run_in_space(
                ComputerRequest {
                    action: ComputerAction::Capture,
                    input: json!({ "mode": "zoom", "frame_id": "frame-0", "region": [0, 0, 400, 300], "image_output": "file" }),
                },
                CoordinateSpace::FramePixels,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        desktop_px
            .run_in_space(
                ComputerRequest {
                    action: ComputerAction::Act,
                    input: json!({ "window_id": "hwnd:0x2", "frame_id": "frame-win-file", "actions": [{ "type": "click", "x": 200, "y": 150 }] }),
                },
                CoordinateSpace::FramePixels,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        desktop_px
            .run_in_space(
                ComputerRequest { action: ComputerAction::Capture, input: json!({ "mode": "vision", "screen": 0, "image_output": "file" }) },
                CoordinateSpace::FramePixels,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        desktop_px
            .run_in_space(
                ComputerRequest {
                    action: ComputerAction::Capture,
                    input: json!({ "mode": "zoom", "frame_id": "frame-scr-file", "region": [0, 0, 600, 400], "image_output": "file" }),
                },
                CoordinateSpace::FramePixels,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        desktop_px
            .run_in_space(
                ComputerRequest {
                    action: ComputerAction::Act,
                    input: json!({ "window_id": "hwnd:0x2", "frame_id": "frame-scr-zoom", "actions": [{ "type": "click", "x": 300, "y": 200 }] }),
                },
                CoordinateSpace::FramePixels,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        desktop_px
            .run_in_space(
                ComputerRequest { action: ComputerAction::Capture, input: json!({ "mode": "vision", "screen": 0, "image_output": "file" }) },
                CoordinateSpace::FramePixels,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        desktop_px
            .run_in_space(
                ComputerRequest {
                    action: ComputerAction::Act,
                    input: json!({ "window_id": "hwnd:0x2", "frame_id": "frame-legacy", "actions": [{ "type": "click", "x": 100, "y": 100 }] }),
                },
                CoordinateSpace::FramePixels,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(host_px.commands().len(), 7);
        assert_eq!(host_px.commands()[1]["command"]["steps"][0]["x"], json!(200));
        assert_eq!(host_px.commands()[4]["command"]["steps"][0]["x"], json!(300));
        assert_eq!(host_px.commands()[6]["command"]["steps"][0]["x"], json!(100));

        // 2. Grid model (Normalized1000): window and screen file-output frames map coordinates accurately from structured `frame`.
        let host_norm = FakeHost::new(vec![
            Answer::Reply(json!({
                "ok": true,
                "text": "Screenshot of window \"clip (1920x1080).mp4\" (400x300, 99 bytes, JPEG quality 55); frame_id=frame-w-norm window_id=hwnd:0x2; coordinates are pixels in this frame; frame written to /tmp/w.jpg (99 bytes)",
                "frame": { "id": "frame-w-norm", "width": 400, "height": 300, "kind": "window", "sourceId": "window:2", "windowId": "hwnd:0x2" }
            })),
            ok("{\"action\":\"act\",\"ok\":true}"),
            Answer::Reply(json!({
                "ok": true,
                "text": "Screenshot of Display 1 (1200x800, 99 bytes, JPEG quality 55); frame_id=frame-s-norm; coordinates are pixels in this frame; frame written to /tmp/s.jpg (99 bytes)",
                "frame": { "id": "frame-s-norm", "width": 1200, "height": 800, "kind": "screen", "sourceId": "screen:0", "displayId": "0" }
            })),
            Answer::Reply(json!({
                "ok": true,
                "text": "Zoom of frame-s-norm region (300,400)-(1200,800) (900x400, 99 bytes, JPEG quality 55); frame_id=frame-sz-norm; coordinates are pixels in this frame; frame written to /tmp/sz.jpg (99 bytes)",
                "frame": { "id": "frame-sz-norm", "width": 900, "height": 400, "kind": "screen", "sourceId": "screen:0", "displayId": "0" }
            })),
            ok("{\"action\":\"act\",\"ok\":true}"),
        ]);
        let desktop_norm = DesktopHostBackend::new(host_norm.clone(), Arc::new(Blobs::default()), "thread-norm", Arc::new(|| false));
        desktop_norm
            .run_in_space(
                ComputerRequest { action: ComputerAction::Capture, input: json!({ "window_id": "hwnd:0x2", "mode": "vision", "image_output": "file" }) },
                CoordinateSpace::Normalized1000,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        desktop_norm
            .run_in_space(
                ComputerRequest {
                    action: ComputerAction::Act,
                    input: json!({ "window_id": "hwnd:0x2", "frame_id": "frame-w-norm", "actions": [{ "type": "click", "x": 500, "y": 500 }] }),
                },
                CoordinateSpace::Normalized1000,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(host_norm.commands()[1]["command"]["coordinate_space"], json!("normalized_1000"));
        assert_eq!(host_norm.commands()[1]["command"]["steps"][0]["x"], json!(200));
        assert_eq!(host_norm.commands()[1]["command"]["steps"][0]["y"], json!(150));

        desktop_norm
            .run_in_space(
                ComputerRequest { action: ComputerAction::Capture, input: json!({ "mode": "vision", "screen": 0, "image_output": "file" }) },
                CoordinateSpace::Normalized1000,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        desktop_norm
            .run_in_space(
                ComputerRequest {
                    action: ComputerAction::Capture,
                    input: json!({ "mode": "zoom", "frame_id": "frame-s-norm", "region": [250, 500, 1000, 1000], "image_output": "file" }),
                },
                CoordinateSpace::Normalized1000,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(host_norm.commands()[3]["command"]["region"], json!([300, 400, 1200, 800]));
        desktop_norm
            .run_in_space(
                ComputerRequest {
                    action: ComputerAction::Act,
                    input: json!({ "window_id": "hwnd:0x2", "frame_id": "frame-sz-norm", "actions": [{ "type": "click", "x": 500, "y": 500 }] }),
                },
                CoordinateSpace::Normalized1000,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(host_norm.commands()[4]["command"]["steps"][0]["x"], json!(450));
        assert_eq!(host_norm.commands()[4]["command"]["steps"][0]["y"], json!(200));
    }
}

impl DesktopHostBackend {
    pub fn new(desktop: Arc<dyn HostChannel>, blobs: Arc<dyn ComputerBlobs>, session_id: impl Into<String>, observe_only: ObserveOnly) -> Self {
        Self {
            desktop,
            blobs,
            session_id: session_id.into(),
            observe_only,
            secrets: Arc::new(|_: &str| Vec::new()),
            bound: AtomicBool::new(false),
            secret_focus: AtomicBool::new(false),
            screen: Default::default(),
            authority: Authority::default(),
            frames: Mutex::default(),
        }
    }

    fn known_frame(&self, frame_id: Option<&str>) -> Option<HostFrame> {
        let frame_id = frame_id.filter(|id| !id.is_empty())?;
        self.frames.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(frame_id)
    }

    fn has_seen_non_pixel_space(&self) -> bool {
        self.frames.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).seen_non_pixel_space
    }

    /// Checks that coordinate actions target a frame with known structured dimensions issued in `space`,
    /// and maps `Normalized1000` pointer coordinates and zoom regions into frame pixels for the desktop host.
    /// Element-ref and non-coordinate steps pass through without refusal. A frame-pixel model that has never
    /// changed to another space is not refused when a frame is not cached locally.
    fn translate_outgoing(
        &self,
        command: &mut Map<String, Value>,
        space: CoordinateSpace,
        request_window: Option<&str>,
    ) -> Result<Option<[i64; 4]>, OutgoingError> {
        let refused_point = || {
            OutgoingError::Computer(ComputerError::Failed {
                code: "computer_failed".into(),
                message: "normalized 0..999 coordinates must be inside 0..999,0..999".into(),
            })
        };
        let check_point = |value: Option<&Value>| int(value).filter(|v| (0..1000).contains(v)).ok_or_else(refused_point);
        match text(command, "action") {
            "zoom" => {
                let frame_id = command.get("frame_id").and_then(Value::as_str);
                let required = "stale_frame: frame_id is required for zoom; capture with pixels first";
                let Some(frame) = self.mapping_frame(frame_id, space, request_window, required)? else { return Ok(None) };
                zoom_region_in_pixels(command, &frame).map(Some)
            }
            "sequence" => {
                let fallback_frame = command.get("frame_id").and_then(Value::as_str).map(str::to_owned);
                let Some(Value::Array(steps)) = command.get_mut("steps") else { return Ok(None) };
                for step in steps.iter_mut().filter_map(Value::as_object_mut) {
                    let action = step.get("action").and_then(Value::as_str).unwrap_or_default().to_owned();
                    let has_waypoints = action == "drag" && step.get("waypoints").and_then(Value::as_array).is_some();
                    let has_source = !has(step, "ref") && !has(step, "element") && (has(step, "x") || has(step, "y"));
                    let has_dest = action == "drag" && !has(step, "to") && !has(step, "to_element") && (has(step, "to_x") || has(step, "to_y"));
                    if !has_waypoints && !has_source && !has_dest {
                        continue;
                    }
                    let frame_id = step.get("frame_id").and_then(Value::as_str).or(fallback_frame.as_deref());
                    let required = "stale_frame: frame_id is required for pixel coordinates; capture with pixels (state, som, or vision) first";
                    let Some(frame) = self.mapping_frame(frame_id, space, request_window, required)? else { continue };
                    if has_waypoints && let Some(Value::Array(points)) = step.get_mut("waypoints") {
                        for point in points.iter_mut().filter_map(Value::as_object_mut) {
                            let x = check_point(point.get("x"))?;
                            let y = check_point(point.get("y"))?;
                            point.insert("x".into(), json!(normalized_to_pixel(x, frame.width)));
                            point.insert("y".into(), json!(normalized_to_pixel(y, frame.height)));
                        }
                        continue;
                    }
                    if has_source {
                        let x = check_point(step.get("x"))?;
                        let y = check_point(step.get("y"))?;
                        step.insert("x".into(), json!(normalized_to_pixel(x, frame.width)));
                        step.insert("y".into(), json!(normalized_to_pixel(y, frame.height)));
                    }
                    if has_dest {
                        let tx = check_point(step.get("to_x"))?;
                        let ty = check_point(step.get("to_y"))?;
                        step.insert("to_x".into(), json!(normalized_to_pixel(tx, frame.width)));
                        step.insert("to_y".into(), json!(normalized_to_pixel(ty, frame.height)));
                    }
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    /// The cached frame `frame_id` names, for `Normalized1000` coordinates to be mapped into; `None` when nothing is mapped (a
    /// frame-pixel space, or a frame-pixel model that never changed space naming a frame not cached here). An unknown frame, or one
    /// issued in another space, is a stale frame; `required` is the refusal when no frame is named.
    fn mapping_frame(
        &self,
        frame_id: Option<&str>,
        space: CoordinateSpace,
        request_window: Option<&str>,
        required: &str,
    ) -> Result<Option<HostFrame>, OutgoingError> {
        let Some(frame) = self.known_frame(frame_id) else {
            if space == CoordinateSpace::FramePixels && !self.has_seen_non_pixel_space() {
                return Ok(None);
            }
            let message = match frame_id.filter(|id| !id.is_empty()) {
                Some(id) => format!("stale_frame: unknown frame_id {id} in this session"),
                None => required.to_owned(),
            };
            return Err(OutgoingError::StaleFrame { message, window_id: request_window.map(str::to_owned) });
        };
        if frame.space != space {
            return Err(OutgoingError::StaleFrame {
                message: space_mismatch_message(&frame.id, frame.space, space),
                window_id: request_window.map(str::to_owned).or(frame.window_id),
            });
        }
        Ok((space == CoordinateSpace::Normalized1000).then_some(frame))
    }

    async fn refused_stale(
        &self,
        message: String,
        window_id: Option<String>,
        space: CoordinateSpace,
        cancel: &CancellationToken,
    ) -> Result<Vec<ToolPart>, ComputerError> {
        if let Some(window) = window_id.filter(|w| !w.is_empty())
            && let Some(parts) = self.recaptured(&message, &window, space, cancel).await
        {
            return Ok(parts);
        }
        Err(stale_frame_error(message))
    }

    /// The refusal with a fresh capture of `window` (`refusalWithRecapture`), or `None` when that capture fails.
    async fn recaptured(&self, message: &str, window: &str, space: CoordinateSpace, cancel: &CancellationToken) -> Option<Vec<ToolPart>> {
        let capture = ComputerRequest { action: mixdog_core_api::domain::computer::ComputerAction::Capture, input: json!({ "window_id": window }) };
        let parts = self.run_in_space(capture, space, cancel.clone()).await.ok()?;
        Some(refusal_with_capture(message, window, parts))
    }

    /// Names the session's `secrets` in every command, for the host to hide before it cuts a text.
    pub fn with_secrets(mut self, secrets: SecretsOf) -> Self {
        self.secrets = secrets;
        self
    }

    /// Hands commands to the desktop's host only under `authority`.
    pub fn with_authority(mut self, authority: Authority) -> Self {
        self.authority = authority;
        self
    }

    /// The scope the commands are handed over under.
    pub fn authority(&self) -> &Authority {
        &self.authority
    }

    /// `applySecretFocusHold`: while a typed secret's field may hold focus a read is refused, and the next action (which moves on)
    /// lifts the hold; a lifecycle control leaves it as it is.
    fn hold_for_secret(&self, command: &Map<String, Value>) -> Result<(), ComputerError> {
        if !self.secret_focus.load(Ordering::SeqCst) {
            return Ok(());
        }
        let action = text(command, "action");
        if HOST_READ_ACTIONS.contains(&action) {
            return Err(reported("capture_withheld: a secret field may be focused; move focus (Tab or a click elsewhere) first"));
        }
        if !matches!(action, "execution_end" | "session_release" | "session_abort" | "turn_settle") {
            self.secret_focus.store(false, Ordering::SeqCst);
        }
        Ok(())
    }

    /// The backend the section reports.
    pub fn backend_name(&self) -> &'static str {
        BACKEND_NAME
    }

    /// One session-level command of the host (`session_abort`, `execution_end`, `session_release`, `turn_settle`): whether the host
    /// confirmed it (`sendComputerSessionControl`). Nothing is sent without a desktop serving the host or a session.
    pub async fn session_control(&self, action: &str, extra: Map<String, Value>, timeout: Duration) -> bool {
        let id = js_trim(&self.session_id);
        if id.is_empty() || !self.desktop.serves(HostCapability::Computer) {
            return false;
        }
        let mut command = Map::new();
        command.insert("action".into(), json!(action));
        command.insert("session_id".into(), json!(id));
        command.extend(extra);
        matches!(self.post(command, &CancellationToken::new(), timeout).await, Ok(Posted::Reply(_)))
    }

    /// `host/computer/processFate`: the desktop's own reading of `pid` (and its creation time `created`, when given).
    async fn process_fate(&self, command: &Map<String, Value>) -> Result<Map<String, Value>, String> {
        let params = json!({ "pid": command.get("pid").cloned().unwrap_or(Value::Null), "created": text(command, "created") });
        let asked = mixdog_rt::time::timeout(REQUEST_TIMEOUT, self.desktop.request(HostCapability::Computer, Method(FATE_METHOD), params)).await;
        match asked {
            Ok(Ok(Value::Object(answer))) => Ok(answer),
            Ok(Ok(_)) => Err("the desktop answered the process read with a malformed value".to_owned()),
            Ok(Err(HostError::Rpc { message, .. })) => Err(message),
            Ok(Err(HostError::Core(_))) => Err(format!("Error: {BRIDGE_UNAVAILABLE_MESSAGE}")),
            Err(_) => Err("the desktop did not answer the process read in time".to_owned()),
        }
    }

    /// One `host/computer/command` request and the host's answer, with the failures worded as the client worded them.
    /// `ComputerError::Cancelled` here only says the caller's token fired; the caller decides what that means.
    async fn post(&self, mut command: Map<String, Value>, cancel: &CancellationToken, timeout: Duration) -> Result<Posted, ComputerError> {
        // Every command of the session, a secret fill's included, is handed over here: refused once the switch is off or the backend revoked,
        // whatever it waited for before. A session-level end (abort, release) still reaches a host that holds something.
        // A revoked scope sends nothing, a session-level end included: the desktop revokes its context of the scope instead.
        if !is_lifecycle(text(&command, "action")) {
            self.authority.check()?;
        } else if self.authority.is_revoked() {
            return Err(bridge_unavailable());
        }
        let uncertain = may_have_executed(&command);
        let secrets = (self.secrets)(&self.session_id);
        if !secrets.is_empty() {
            command.insert("secrets".into(), json!(secrets));
        }
        let params = json!({ "sessionThreadId": self.session_id, "command": command });
        let timed_out = || if uncertain { uncertain_mutation() } else { reported("Error: computer bridge timed out") };
        let asked = mixdog_rt::time::timeout(timeout, self.desktop.request_scoped(HostCapability::Computer, Method(METHOD), params, cancel)).await;
        let Ok(answer) = asked else { return Err(timed_out()) };
        match answer {
            Ok(body) => self.read_body(&body, uncertain).await,
            Err(_) if cancel.is_cancelled() => Err(ComputerError::Cancelled),
            Err(HostError::Rpc { code: METHOD_NOT_FOUND, .. }) => Err(bridge_unavailable()),
            Err(HostError::Rpc { message, .. }) => Ok(Posted::Refused(message)),
            // The channel's own deadline for the computer capability is the client's request timeout.
            Err(HostError::Core(CoreError::CapabilityUnavailable { detail, .. })) if &*detail == "timedOut" => Err(timed_out()),
            Err(HostError::Core(_)) => Err(if uncertain { uncertain_mutation() } else { bridge_unavailable() }),
        }
    }

    /// The host's result object: its refusal, or its reply (`readComputerBridgeBody`, `validateComputerReply`).
    async fn read_body(&self, body: &Value, uncertain: bool) -> Result<Posted, ComputerError> {
        let Some(body) = body.as_object() else {
            return Err(reported(if uncertain {
                "Error: computer command may have executed but the bridge returned an invalid response; inspect fresh state before retrying"
            } else {
                "Error: computer bridge returned an invalid response"
            }));
        };
        if body.get("ok") != Some(&Value::Bool(true)) {
            let message = match body.get("error") {
                Some(Value::String(error)) if !error.is_empty() => error.clone(),
                _ => "computer bridge request failed".to_owned(),
            };
            return Ok(Posted::Refused(message));
        }
        let invalid = |what: &str| reported(format!("Error: computer bridge returned {what}; input may have executed and was not replayed"));
        let Some(Value::String(reply_text)) = body.get("text") else { return Err(invalid("invalid or oversized text")) };
        if utf16_len(reply_text) > MAX_TEXT_CHARS {
            return Err(invalid("invalid or oversized text"));
        }
        let image = match body.get("imageBlob") {
            None | Some(Value::Null) => None,
            Some(blob) => Some(self.read_image(blob).await.ok_or_else(|| invalid("an invalid or oversized image"))?),
        };
        let frame = body.get("frame").and_then(Value::as_object).and_then(|meta| {
            let id = meta.get("id").or_else(|| meta.get("frameId")).or_else(|| meta.get("frame_id")).and_then(Value::as_str).filter(|id| !id.is_empty())?;
            let width = int(meta.get("width").or_else(|| meta.get("captureWidth")).or_else(|| meta.get("capture_width"))).filter(|w| *w > 0)?;
            let height = int(meta.get("height").or_else(|| meta.get("captureHeight")).or_else(|| meta.get("capture_height"))).filter(|h| *h > 0)?;
            let window_id = meta.get("windowId").or_else(|| meta.get("window_id")).and_then(Value::as_str).filter(|w| !w.is_empty()).map(str::to_owned);
            Some(HostFrameMeta { id: id.to_owned(), width, height, window_id })
        });
        Ok(Posted::Reply(HostReply {
            // `String(value.text || 'OK')`.
            text: if reply_text.is_empty() { "OK".into() } else { reply_text.clone() },
            image,
            frame,
            is_error: body.get("isError") == Some(&Value::Bool(true)),
        }))
    }

    /// An `imageBlob` `{ digest, byteLength, mimeType }`: the stored bytes when they are the size and type it says, bounded as
    /// the client bounded a base64 image.
    async fn read_image(&self, blob: &Value) -> Option<(String, Vec<u8>)> {
        let mime = blob.get("mimeType")?.as_str().filter(|mime| matches!(*mime, "image/png" | "image/jpeg"))?;
        let digest = blob.get("digest")?.as_str().filter(|digest| !digest.is_empty())?;
        let length = usize::try_from(blob.get("byteLength")?.as_u64()?).ok()?;
        if length.div_ceil(3) * 4 > MAX_IMAGE_CHARS {
            return None;
        }
        let bytes = self.blobs.read(digest).await.ok()?;
        (bytes.len() == length).then(|| (mime.to_owned(), bytes))
    }

    /// `cancelledComputerResult`: the session is aborted on the host, and the call ends with what is known about its input.
    async fn aborted(&self, command: &Map<String, Value>) -> ComputerError {
        let confirmed = self.session_control("session_abort", Map::new(), SESSION_ABORT_TIMEOUT).await;
        let cleanup = if confirmed { "input state and session resources were released" } else { "host cleanup could not be confirmed" };
        let partial = if may_have_executed(command) { "; input may have partially executed; inspect fresh state before retrying" } else { "" };
        reported(format!("Error: computer command aborted; {cleanup}{partial}"))
    }

    /// A refusal of the host: for a stale target the exact window is captured again and returned with it (`refusalWithRecapture`:
    /// the refusal text, the capture's text and its image), any other is the host's text with its code.
    async fn refused(
        &self,
        message: String,
        request: &ComputerRequest,
        space: CoordinateSpace,
        cancel: &CancellationToken,
    ) -> Result<Vec<ToolPart>, ComputerError> {
        if let Some(window) = recapture_window(request.action.wire_name(), &request.input, &message)
            && let Some(parts) = self.recaptured(&message, &window, space, cancel).await
        {
            return Ok(parts);
        }
        Err(host_error(&message))
    }

    /// A read-only command of a pending wait (`pendingWorkReader`); `Err` is a connection that is lost or a reply that is refused.
    async fn read_only(&self, mut command: Map<String, Value>, cancel: &CancellationToken) -> Result<HostReply, ()> {
        if !js_trim(&self.session_id).is_empty() {
            command.insert("session_id".into(), json!(self.session_id));
        }
        let capture = text(&command, "action") == "capture";
        match self.post(command, cancel, REQUEST_TIMEOUT).await {
            Ok(Posted::Reply(reply)) => Ok(reply),
            // The capture of a session the person still holds: the work is still pending.
            Ok(Posted::Refused(message)) if capture && is_user_control_active(&message) => {
                Ok(HostReply { text: json!({ "ok": false, "status": "paused", "code": PENDING_CODE }).to_string(), image: None, frame: None, is_error: false })
            }
            _ => Err(()),
        }
    }

    /// `continuePendingComputerWork`: the call stays pending while the person has the desktop; only read-only waits and captures are
    /// sent, and the original command is never sent again.
    async fn settle_pending(&self, initial: HostReply, command: &Map<String, Value>, cancel: &CancellationToken) -> Result<HostReply, ComputerError> {
        let interrupted = || async {
            self.session_control("session_abort", Map::new(), SESSION_ABORT_TIMEOUT).await;
            reported("Error: pending computer work was interrupted; no input was replayed. Inspect fresh state before continuing.")
        };
        let progress = payload(&initial.text);
        let finish = |text: Value| HostReply { text: text.to_string(), image: None, frame: None, is_error: false };
        loop {
            if cancel.is_cancelled() {
                return Err(interrupted().await);
            }
            let waited = match self.read_only(command_of(&[("action", json!("wait_for_user")), ("timeout_ms", json!(60_000))]), cancel).await {
                Ok(reply) => payload(&reply.text),
                Err(()) if cancel.is_cancelled() => return Err(interrupted().await),
                Err(()) => return Ok(finish(read_failed(&progress))),
            };
            if cancel.is_cancelled() {
                return Err(interrupted().await);
            }
            let status = waited.get("status").and_then(Value::as_str);
            if status == Some("timeout") && waited.get("reason").and_then(Value::as_str) == Some("user_pause") {
                continue;
            }
            if status != Some("resumed") || waited.get("resumed") != Some(&Value::Bool(true)) {
                let reason = waited.get("reason").filter(|reason| truthy(reason)).cloned().unwrap_or(json!("resume_unconfirmed"));
                return Ok(finish(Value::Object(merged(
                    &progress,
                    [
                        ("ok", json!(false)),
                        ("status", json!(if status == Some("cancelled") { "cancelled" } else { "paused" })),
                        ("reason", reason),
                        ("input_replayed", json!(false)),
                        (
                            "recovery",
                            json!({ "next": "wait_for_user", "guidance": "Work has not completed. Resume was not confirmed; no input was replayed." }),
                        ),
                    ],
                ))));
            }
            let completed = progress.get("total_steps").is_some_and(Value::is_number)
                && progress.get("completed_steps") == progress.get("total_steps")
                && progress.get("pending_work").and_then(|work| work.get("uncertain_step")).is_none();
            let mut resumed = progress.clone();
            resumed.shift_remove("code");
            resumed.shift_remove("error");
            let resumed = merged(&resumed, [("status", json!("resumed")), ("reason", json!("")), ("completed", json!(completed))]);
            let Some(target) = capture_target(command) else {
                return Ok(finish(Value::Object(merged(
                    &resumed,
                    [
                        ("fresh_capture_required", json!(true)),
                        ("verdict", json!({ "decision": "escalate", "recommended": "recapture" })),
                        (
                            "recovery",
                            json!({
                                "next": "capture",
                                "guidance": "User control ended. Capture the intended target, then continue remaining intent without replaying completed or uncertain input."
                            }),
                        ),
                    ],
                ))));
            };
            let mut read = command_of(&[("action", json!("capture"))]);
            read.extend(target);
            let captured = match self.read_only(read, cancel).await {
                Ok(reply) => reply,
                Err(()) if cancel.is_cancelled() => return Err(interrupted().await),
                Err(()) => return Ok(finish(read_failed(&progress))),
            };
            if is_pending(&captured.text) {
                continue;
            }
            let observation = payload(&captured.text);
            let fresh = observation.get("ok") == Some(&Value::Bool(true));
            let (decision, recommended, next, guidance) = if fresh {
                (
                    "verify_fresh_state",
                    "continue_pending_work",
                    "continue_pending_work",
                    "Continue the remaining intent from this fresh observation. Completed or uncertain input must not be replayed blindly.",
                )
            } else {
                (
                    "escalate",
                    "recapture",
                    "capture",
                    "User control ended, but fresh observation is unavailable. Capture the target before continuing; never replay completed or uncertain input blindly.",
                )
            };
            let body = merged(
                &resumed,
                [
                    ("ok", json!(fresh)),
                    ("observation", Value::Object(observation)),
                    ("input_replayed", json!(false)),
                    ("fresh_capture_required", json!(!fresh)),
                    ("verdict", json!({ "decision": decision, "recommended": recommended })),
                    ("recovery", json!({ "next": next, "guidance": guidance })),
                ],
            );
            return Ok(HostReply { text: Value::Object(body).to_string(), ..captured });
        }
    }
}
