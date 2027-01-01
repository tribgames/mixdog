//! Inspection of browser approval targets (on the element a ref names, or the focused one): human-readable labels, positive non-secret field
//! identification, button-like / submit / navigating-link semantics, receiver URL (including default submitter
//! `formaction`), and node identity binding across top document and child frames.

use std::collections::HashMap;
use std::sync::LazyLock;

use mixdog_app_protocol_host::v2::browser_engine::BrowserApprovalBox;
use mixdog_app_protocol_host::v2::browser_engine::BrowserChildSession;
use mixdog_app_protocol_host::v2::browser_engine::BrowserEvalWorld;
use mixdog_app_protocol_host::v2::browser_engine::BrowserPageReadKind;
use mixdog_app_protocol_host::v2::browser_engine::FrameRef;
use mixdog_app_protocol_host::v2::browser_engine::HostBrowserPageEvalParams;
use mixdog_app_protocol_host::v2::browser_engine::HostBrowserPageReadParams;
use mixdog_rt::CancellationToken;
use serde::Deserialize;
use serde::Serialize;

use super::approval_rules;
use super::classify::SentText;
use super::classify::StepDomFacts;
use crate::port::BrowserHost;
use crate::refs::access::RefTarget;
use crate::refs::access::call_ref;
use crate::types::ApprovalViewport;
use crate::types::InspectedFormField;

const APPROVAL_INSPECT_TEMPLATE: &str = include_str!("../../assets/page/approval-inspect.js");
const ACCESSIBLE_NAME_SOURCE: &str = include_str!("../../assets/page/accessible-name.js");
const INSPECT_TIMEOUT_MS: u32 = 3_000;
const MAX_SENSITIVE_SCAN_FRAMES: usize = 64;

static APPROVAL_INSPECT_SOURCE: LazyLock<String> = LazyLock::new(|| {
    let rules = approval_rules();
    let secret = serde_json::to_string(&rules.sensitive_field_name).expect("secret regex serializes");
    let card = serde_json::to_string(&rules.card_number_value).expect("card regex serializes");
    APPROVAL_INSPECT_TEMPLATE
        .replace("__MIXDOG_ACCNAME__", ACCESSIBLE_NAME_SOURCE)
        .replace("__MIXDOG_SECRET_FIELD__", &secret)
        .replace("__MIXDOG_CARD_NUMBER__", &card)
});

/// Viewport CSS coordinate passed to `approval-inspect.js` for coordinate clicks.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectPoint {
    pub x: f64,
    pub y: f64,
}

/// Target locator passed to `approval-inspect.js`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectTarget {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nth: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub exact: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub use_active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub point: Option<InspectPoint>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawViewport {
    width: f64,
    height: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawFormField {
    #[serde(default)]
    label: String,
    #[serde(default)]
    value: String,
    #[serde(default)]
    sensitive: bool,
    #[serde(default)]
    non_secret: bool,
    #[serde(default)]
    masked: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawInspected {
    #[serde(default)]
    resolved: bool,
    #[serde(default)]
    in_iframe: bool,
    #[serde(default)]
    label: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    role: String,
    #[serde(default)]
    sensitive: bool,
    #[serde(default)]
    non_secret: bool,
    #[serde(default)]
    is_submit_control: bool,
    #[serde(default)]
    is_button_like: bool,
    #[serde(default)]
    is_navigating_link: bool,
    #[serde(default)]
    has_credential_field: bool,
    #[serde(default)]
    is_delete_form: bool,
    #[serde(default)]
    receiver_url: String,
    #[serde(default)]
    element_key: String,
    #[serde(default)]
    rect: Option<RawRect>,
    #[serde(default)]
    viewport: Option<RawViewport>,
    #[serde(default)]
    form_fields: Vec<RawFormField>,
    #[serde(default)]
    is_multi_line_editor: bool,
    #[serde(default)]
    is_single_line_field: bool,
    #[serde(default)]
    frame_focus: Option<Box<RawInspected>>,
    #[serde(default)]
    sent_text: Option<RawSentText>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawSentText {
    text: String,
    omitted: usize,
    text_key: String,
    masked: bool,
    enclosed: bool,
    editor_key: String,
    fields: Vec<RawFormField>,
    fields_key: String,
}

fn inspected_fields(raw: Vec<RawFormField>) -> Vec<InspectedFormField> {
    raw.into_iter()
        .take(24)
        .map(|f| InspectedFormField { label: f.label, value: f.value, sensitive: f.sensitive, non_secret: f.non_secret, masked: f.masked })
        .collect()
}

impl From<RawSentText> for SentText {
    fn from(raw: RawSentText) -> Self {
        Self {
            text: raw.text,
            omitted: raw.omitted,
            text_key: raw.text_key,
            masked: raw.masked,
            enclosed: raw.enclosed,
            editor_key: raw.editor_key,
            fields: inspected_fields(raw.fields),
            fields_key: raw.fields_key,
        }
    }
}

fn parse_rect(raw: Option<RawRect>) -> Option<BrowserApprovalBox> {
    let raw = raw?;
    if !(raw.x.is_finite() && raw.y.is_finite() && raw.width.is_finite() && raw.height.is_finite()) {
        return None;
    }
    let width = raw.width.round();
    let height = raw.height.round();
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some(BrowserApprovalBox { x: raw.x.max(0.0).round() as u32, y: raw.y.max(0.0).round() as u32, width: width as u32, height: height as u32 })
}

fn parse_viewport(raw: Option<RawViewport>) -> Option<ApprovalViewport> {
    let raw = raw?;
    if !(raw.width.is_finite() && raw.height.is_finite()) {
        return None;
    }
    let width = raw.width.round();
    let height = raw.height.round();
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some(ApprovalViewport { width: width as u32, height: height as u32 })
}

impl From<RawInspected> for StepDomFacts {
    fn from(raw: RawInspected) -> Self {
        if !raw.resolved || raw.element_key.is_empty() {
            return Self {
                resolved: false,
                unresolved: true,
                in_iframe: raw.in_iframe,
                frame_focus: raw.frame_focus.map(|focus| Box::new(Self::from(*focus))).filter(|focus| focus.resolved),
                ..Self::default()
            };
        }
        let form_fields = inspected_fields(raw.form_fields);
        Self {
            resolved: true,
            unresolved: false,
            in_iframe: false,
            label: raw.label,
            text: raw.text,
            role: raw.role,
            sensitive: raw.sensitive,
            non_secret: raw.non_secret,
            is_submit_control: raw.is_submit_control,
            is_button_like: raw.is_button_like,
            is_navigating_link: raw.is_navigating_link,
            has_credential_field: raw.has_credential_field,
            is_delete_form: raw.is_delete_form,
            receiver_url: raw.receiver_url,
            element_key: raw.element_key,
            rect: parse_rect(raw.rect),
            viewport: parse_viewport(raw.viewport),
            form_fields,
            is_multi_line_editor: raw.is_multi_line_editor,
            is_single_line_field: raw.is_single_line_field,
            frame_focus: None,
            sent_text: raw.sent_text.map(SentText::from),
        }
    }
}

/// The key of the text an inspected target would send; empty when it resolved to nothing or no editor holds any.
pub fn sent_text_key(dom: Option<&StepDomFacts>) -> String {
    dom.map(StepDomFacts::focused).and_then(|dom| dom.sent_text.as_ref()).map(SentText::key).unwrap_or_default()
}

/// The node key of an inspected target, that of the control focused inside a frame included; empty when none was read.
pub fn element_key(dom: Option<&StepDomFacts>) -> &str {
    dom.map(StepDomFacts::focused).filter(|dom| dom.resolved).map_or("", |dom| dom.element_key.as_str())
}

/// The isolated-world expression for `targets`.
pub fn approval_inspect_expression(targets: &[InspectTarget]) -> String {
    let encoded = serde_json::to_string(targets).expect("inspect targets serialize");
    APPROVAL_INSPECT_SOURCE.replace("__MIXDOG_STEPS__", &encoded)
}

/// The isolated-world expression that scans one frame (and its shadow DOM / same-origin iframes) for any
/// visible populated sensitive field using the exact sensitivity rules of `approval-inspect.js`.
pub fn approval_sensitive_scan_expression() -> String {
    APPROVAL_INSPECT_SOURCE.replace("__MIXDOG_STEPS__", "\"__scan_sensitive__\"")
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSensitiveScan {
    has_populated_sensitive: bool,
    #[serde(default)]
    unreadable_frames: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadFrameEntry {
    frame_id: String,
    #[serde(default)]
    session_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct ReadFramesPayload {
    frames: Vec<ReadFrameEntry>,
}

fn eval_params(page_id: &str, expression: &str, frame: Option<FrameRef>, world: BrowserEvalWorld) -> HostBrowserPageEvalParams {
    HostBrowserPageEvalParams {
        page_id: page_id.to_owned(),
        expression: expression.to_owned(),
        frame,
        await_promise: None,
        return_by_value: Some(true),
        world: Some(world),
        timeout_ms: INSPECT_TIMEOUT_MS,
        expect: None,
        check_unchanged: None,
    }
}

async fn eval_sensitive_scan_in_frame(
    host: &dyn BrowserHost,
    page_id: &str,
    expression: &str,
    frame: Option<FrameRef>,
    cancel: &CancellationToken,
) -> Option<RawSensitiveScan> {
    let params = eval_params(page_id, expression, frame, BrowserEvalWorld::Utility);
    let Ok(result) = host.page_eval(params, cancel).await else { return None };
    if result.exception.is_some() {
        return None;
    }
    serde_json::from_value::<RawSensitiveScan>(result.value?).ok()
}

/// Returns `true` when an ask-time snapshot of `page_id` must be withheld: enumerates every frame of the
/// frame tree, evaluates the sensitive-field scan in an isolated world (`BrowserEvalWorld::Utility`) in
/// every frame, and withholds when any frame holds a visible populated sensitive field or cannot be read
/// (on every ask, regardless of payment state).
pub async fn page_has_sensitive_snapshot_risk(
    host: &dyn BrowserHost,
    page_id: &str,
    child_sessions: &[BrowserChildSession],
    _payment: bool,
    cancel: &CancellationToken,
) -> bool {
    let read_params = HostBrowserPageReadParams { page_id: page_id.to_owned(), kind: BrowserPageReadKind::Frames, options: None };
    let Ok(read_result) = host.page_read(read_params, cancel).await else {
        return true;
    };
    let Ok(parsed_frames) = serde_json::from_value::<ReadFramesPayload>(read_result.payload) else {
        return true;
    };
    let mut order: Vec<String> = Vec::new();
    let mut sessions: HashMap<String, Option<String>> = HashMap::new();
    for entry in parsed_frames.frames {
        if entry.frame_id.is_empty() {
            continue;
        }
        match sessions.entry(entry.frame_id) {
            std::collections::hash_map::Entry::Vacant(slot) => {
                order.push(slot.key().clone());
                slot.insert(entry.session_id);
            }
            std::collections::hash_map::Entry::Occupied(mut slot) => {
                if entry.session_id.is_some() {
                    slot.insert(entry.session_id);
                }
            }
        }
    }
    for child in child_sessions {
        if child.frame_id.is_empty() {
            continue;
        }
        if !sessions.contains_key(&child.frame_id) {
            order.push(child.frame_id.clone());
        }
        sessions.insert(child.frame_id.clone(), Some(child.session_id.clone()));
    }
    if order.is_empty() || order.len() > MAX_SENSITIVE_SCAN_FRAMES {
        return true;
    }

    let expression = approval_sensitive_scan_expression();
    let mut total_unreadable: usize = 0;
    for frame_id in &order {
        let session_id = sessions.get(frame_id).cloned().flatten();
        let frame = Some(FrameRef { session_id, frame_id: Some(frame_id.clone()) });
        let Some(scan) = eval_sensitive_scan_in_frame(host, page_id, &expression, frame, cancel).await else {
            return true;
        };
        if scan.has_populated_sensitive {
            return true;
        }
        total_unreadable = total_unreadable.saturating_add(scan.unreadable_frames);
    }
    let read_child_frames = order.len().saturating_sub(1);
    total_unreadable > read_child_frames
}

/// Function declaration that inspects `this` directly via `call_ref` (same realm/frame as dispatch).
pub fn approval_inspect_ref_function() -> String {
    let body = APPROVAL_INSPECT_SOURCE.replace("__MIXDOG_STEPS__", "null");
    format!("function() {{ return {body}; }}")
}

/// Parses a raw `approval-inspect.js` ref-inspection return value into [`StepDomFacts`].
pub fn parse_inspected_ref_value(value: serde_json::Value) -> Option<StepDomFacts> {
    if value.is_null() {
        return None;
    }
    serde_json::from_value::<RawInspected>(value).ok().map(StepDomFacts::from)
}

/// Reads the live isolated-registry node identity (`elementKey`) of a ref's element via `call_ref`.
pub async fn read_ref_node_identity(host: &dyn BrowserHost, target: &RefTarget<'_>, cancel: &CancellationToken) -> Option<String> {
    let value = call_ref(
        host,
        target,
        "function() { const reg = typeof globalThis !== 'undefined' && globalThis[Symbol.for('mixdog.approval.nodes')]; return (this && this.isConnected && reg && reg.ids && reg.ids.get(this)) || ''; }",
        Vec::new(),
        cancel,
    )
    .await
    .ok()?;
    value.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

async fn eval_inspect_in_frame(
    host: &dyn BrowserHost,
    page_id: &str,
    expression: &str,
    frame: Option<FrameRef>,
    len: usize,
    cancel: &CancellationToken,
) -> Option<Vec<Option<StepDomFacts>>> {
    // The page's own world, where a ref call runs: a key minted on a ref is the key read on the focused element.
    let params = eval_params(page_id, expression, frame, BrowserEvalWorld::Main);
    let Ok(result) = host.page_eval(params, cancel).await else { return None };
    if result.exception.is_some() {
        return None;
    }
    let Some(serde_json::Value::Array(items)) = result.value else { return None };
    let mut out = Vec::with_capacity(len);
    for idx in 0..len {
        let parsed =
            items.get(idx).and_then(|v| if v.is_null() { None } else { serde_json::from_value::<RawInspected>(v.clone()).ok().map(StepDomFacts::from) });
        out.push(parsed);
    }
    Some(out)
}

/// Reads DOM facts for `targets` in the top document and, for any unresolved targets (including focus inside an iframe),
/// across child frames. Unresolved or failed slots return `None` (or `StepDomFacts { unresolved: true, .. }`) so the
/// classifier fails closed.
pub async fn inspect_step_targets(
    host: &dyn BrowserHost,
    page_id: &str,
    targets: &[InspectTarget],
    child_sessions: &[BrowserChildSession],
    cancel: &CancellationToken,
) -> Vec<Option<StepDomFacts>> {
    if targets.is_empty() {
        return Vec::new();
    }
    let expression = approval_inspect_expression(targets);
    let mut results = eval_inspect_in_frame(host, page_id, &expression, None, targets.len(), cancel).await.unwrap_or_else(|| vec![None; targets.len()]);
    let needs_child = |target: &InspectTarget, slot: &Option<StepDomFacts>| {
        if target.point.is_some() || slot.as_ref().is_some_and(|dom| dom.resolved) {
            return false;
        }
        !target.use_active || slot.as_ref().is_some_and(|dom| dom.in_iframe)
    };
    if !child_sessions.is_empty() && targets.iter().zip(results.iter()).any(|(target, slot)| needs_child(target, slot)) {
        for child in child_sessions {
            if !targets.iter().zip(results.iter()).any(|(target, slot)| needs_child(target, slot)) {
                break;
            }
            let frame = Some(super::payment::child_frame(child));
            let Some(child_out) = eval_inspect_in_frame(host, page_id, &expression, frame, targets.len(), cancel).await else {
                continue;
            };
            for ((target, slot), candidate) in targets.iter().zip(results.iter_mut()).zip(child_out) {
                if !needs_child(target, slot) {
                    continue;
                }
                if candidate.as_ref().is_some_and(|dom| dom.resolved || (dom.in_iframe && slot.is_none())) {
                    *slot = candidate;
                }
            }
        }
    }
    // Resolve coordinate clicks that landed on a cross-origin iframe into that child frame's inner element.
    if !child_sessions.is_empty() {
        for (target, slot) in targets.iter().zip(results.iter_mut()) {
            let Some(pt) = target.point else { continue };
            if slot.as_ref().is_none_or(|dom| dom.resolved || !dom.in_iframe) {
                continue;
            }
            let Some((frame, lx, ly)) = super::payment::resolve_point_in_child_frame(host, page_id, pt.x, pt.y, child_sessions, cancel).await else {
                continue;
            };
            let inner_target = InspectTarget { point: Some(InspectPoint { x: lx, y: ly }), ..Default::default() };
            let inner_expr = approval_inspect_expression(std::slice::from_ref(&inner_target));
            if let Some(mut inner_out) = eval_inspect_in_frame(host, page_id, &inner_expr, Some(frame), 1, cancel).await
                && let Some(Some(inner_dom)) = inner_out.pop()
                && inner_dom.resolved
            {
                *slot = Some(inner_dom);
            }
        }
    }
    results
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use serde_json::Value;
    use serde_json::json;

    use super::*;
    use crate::error::HostCallError;
    use crate::port::HostWire;

    struct EvalHost {
        replies: Mutex<Vec<(&'static str, Result<Value, HostCallError>)>>,
        seen: Mutex<Vec<(&'static str, Value)>>,
    }

    impl EvalHost {
        fn new(replies: Vec<(&'static str, Result<Value, HostCallError>)>) -> Self {
            Self { replies: Mutex::new(replies), seen: Mutex::new(Vec::new()) }
        }

        fn calls(&self) -> Vec<(&'static str, Value)> {
            self.seen.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl HostWire for EvalHost {
        async fn call(&self, method: &'static str, params: Value, _cancel: &CancellationToken) -> Result<Value, HostCallError> {
            self.seen.lock().unwrap().push((method, params));
            let mut guard = self.replies.lock().unwrap();
            assert!(!guard.is_empty(), "unexpected extra {method} call");
            let (expected, reply) = guard.remove(0);
            assert_eq!(method, expected);
            reply
        }

        fn notify(&self, _method: &'static str, _params: Value) -> Result<(), HostCallError> {
            Ok(())
        }
    }

    fn frames_ok(frames: Value) -> (&'static str, Result<Value, HostCallError>) {
        ("host/browser/page/read", Ok(json!({ "payload": { "frames": frames }, "truncated": false, "facts": crate::fake::page_facts("p1", 1) })))
    }

    fn eval_ok(value: Value) -> (&'static str, Result<Value, HostCallError>) {
        ("host/browser/page/eval", Ok(json!({ "value": value, "facts": crate::fake::page_facts("p1", 1) })))
    }

    #[tokio::test]
    async fn page_has_sensitive_snapshot_risk_scans_every_frame_in_utility_world_and_withholds_unreadable_on_every_ask() {
        let cancel = CancellationToken::new();
        let child = BrowserChildSession { session_id: "cs1".into(), frame_id: "f-oop".into(), url: "https://pay.example".into() };

        // 1. Populated sensitive field in top frame withholds snapshot and MUST run in utility world (A1).
        let top_sensitive = EvalHost::new(vec![
            frames_ok(json!([{ "frameId": "f-top", "url": "https://shop.example/pay" }])),
            eval_ok(json!({ "hasPopulatedSensitive": true, "unreadableFrames": 0 })),
        ]);
        assert!(page_has_sensitive_snapshot_risk(&top_sensitive, "p1", &[], false, &cancel).await);
        let top_eval = top_sensitive.calls().into_iter().find(|(m, _)| *m == "host/browser/page/eval").expect("eval called").1;
        assert_eq!(top_eval["world"], json!("utility"), "sensitive scan must run in isolated utility world");

        // 2. Same-process cross-origin child frame (no child_session) is scanned in utility world and withholds snapshot (A2).
        let same_proc_child_sensitive = EvalHost::new(vec![
            frames_ok(json!([
                { "frameId": "f-top", "url": "https://shop.example/pay" },
                { "frameId": "f-same-proc-xorigin", "parentFrameId": "f-top", "url": "https://other.example/form" }
            ])),
            eval_ok(json!({ "hasPopulatedSensitive": false, "unreadableFrames": 1 })),
            eval_ok(json!({ "hasPopulatedSensitive": true, "unreadableFrames": 0 })),
        ]);
        assert!(page_has_sensitive_snapshot_risk(&same_proc_child_sensitive, "p1", &[], false, &cancel).await);
        let eval_calls: Vec<Value> = same_proc_child_sensitive.calls().into_iter().filter(|(m, _)| *m == "host/browser/page/eval").map(|(_, p)| p).collect();
        assert_eq!(eval_calls.len(), 2);
        assert_eq!(eval_calls[0]["world"], json!("utility"));
        assert_eq!(eval_calls[1]["world"], json!("utility"));
        assert_eq!(eval_calls[1]["frame"]["frameId"], json!("f-same-proc-xorigin"));

        // 3. Unreadable cross-origin frame not covered by scanned frames withholds snapshot on NON-payment asks too (A2).
        let unreadable_non_payment = EvalHost::new(vec![
            frames_ok(json!([{ "frameId": "f-top", "url": "https://shop.example/post" }])),
            eval_ok(json!({ "hasPopulatedSensitive": false, "unreadableFrames": 1 })),
        ]);
        assert!(page_has_sensitive_snapshot_risk(&unreadable_non_payment, "p1", &[], false, &cancel).await);

        // 4. Child frame eval failure fails closed (withholds snapshot).
        let child_failed = EvalHost::new(vec![
            frames_ok(json!([
                { "frameId": "f-top", "url": "https://shop.example/pay" },
                { "frameId": "f-oop", "sessionId": "cs1", "url": "https://pay.example" }
            ])),
            eval_ok(json!({ "hasPopulatedSensitive": false, "unreadableFrames": 1 })),
            ("host/browser/page/eval", Err(HostCallError::Failed { message: "frame detached".into() })),
        ]);
        assert!(page_has_sensitive_snapshot_risk(&child_failed, "p1", &[child.clone()], false, &cancel).await);

        // 5. Failed frame-tree read fails closed (withholds snapshot).
        let read_failed = EvalHost::new(vec![("host/browser/page/read", Err(HostCallError::Failed { message: "gone".into() }))]);
        assert!(page_has_sensitive_snapshot_risk(&read_failed, "p1", &[], false, &cancel).await);

        // 6. Clean top frame and clean child session (accounting for the 1 cross-origin iframe) allows snapshot.
        let all_clean = EvalHost::new(vec![
            frames_ok(json!([
                { "frameId": "f-top", "url": "https://shop.example/pay" },
                { "frameId": "f-oop", "sessionId": "cs1", "url": "https://pay.example" }
            ])),
            eval_ok(json!({ "hasPopulatedSensitive": false, "unreadableFrames": 1 })),
            eval_ok(json!({ "hasPopulatedSensitive": false, "unreadableFrames": 0 })),
        ]);
        assert!(!page_has_sensitive_snapshot_risk(&all_clean, "p1", &[child], true, &cancel).await);
    }

    #[test]
    fn sensitive_scan_expression_substitutes_shared_rules_and_includes_luhn_check() {
        let expr = approval_sensitive_scan_expression();
        assert!(!expr.contains("__MIXDOG_"), "no placeholder may remain in approval-inspect.js");
        assert!(expr.contains("looksLikeCardNumber"));
        assert!(expr.contains("fieldSensitivity"));
        assert!(expr.contains("hasCredentialField"));
        assert!(expr.contains("isDeleteForm"));
        assert!(!expr.contains("__mixdogApprovalNodeIds"));
    }
}
