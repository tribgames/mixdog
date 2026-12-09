//! Payment detection for Browser Use approval steps:
//! returns `true` only when a probed control activates a narrow order-confirming control with or without visible card
//! evidence (`commit_label`), or a card-page pay control (`pay_label`) alongside visible card/processor evidence
//! anywhere on the page (`page_card_evidence`, own form or elsewhere). Card fields in the control's own form alone do
//! not make a non-pay submitter a payment. Entering a checkout flow ("Check out", "Proceed to checkout", "Buy now",
//! "장바구니", "주문서 작성", etc.) is not a payment.
//!
//! Certain payments ask every time, are never rememberable, and are refused unattended. A failed payment check sets
//! `failed: true` so callers fail closed on probed steps by refusing dispatch and reporting the page-read failure.

use std::sync::LazyLock;

use async_trait::async_trait;
use mixdog_app_protocol_host::v2::browser_engine::BrowserChildSession;
use mixdog_app_protocol_host::v2::browser_engine::BrowserEvalWorld;
use mixdog_app_protocol_host::v2::browser_engine::FrameRef;
use mixdog_app_protocol_host::v2::browser_engine::HostBrowserCdpSendParams;
use mixdog_app_protocol_host::v2::browser_engine::HostBrowserPageEvalParams;
use mixdog_rt::CancellationToken;
use serde::Deserialize;
use serde_json::Value;

use super::approval_rules;
use crate::actions::target::snapshot_of_ref;
use crate::port::BrowserHost;
use crate::refs::access::RefTarget;
use crate::refs::access::call_ref;

/// The isolated-world source (`assets/page/payment-evidence.js`) with shared accessible-name helper, processor hosts,
/// and canonical label regexes from `assets/page/approval-rules.json` filled in.
const PAYMENT_EVIDENCE_TEMPLATE: &str = include_str!("../../assets/page/payment-evidence.js");
const ACCESSIBLE_NAME_SOURCE: &str = include_str!("../../assets/page/accessible-name.js");

static PAYMENT_EVIDENCE_SOURCE: LazyLock<String> = LazyLock::new(|| {
    let rules = approval_rules();
    let hosts = serde_json::to_string(&rules.payment_processor_frame_hosts).expect("host names are strings");
    let commit = serde_json::to_string(&rules.commit_control_label).expect("commit regex serializes");
    let card_pay = serde_json::to_string(&rules.card_page_pay_label).expect("card pay regex serializes");
    let checkout_entry = serde_json::to_string(&rules.checkout_entry_label).expect("checkout entry regex serializes");
    PAYMENT_EVIDENCE_TEMPLATE
        .replace("__MIXDOG_ACCNAME__", ACCESSIBLE_NAME_SOURCE)
        .replace("__MIXDOG_HOSTS__", &hosts)
        .replace("__MIXDOG_COMMIT_LABEL__", &commit)
        .replace("__MIXDOG_CARD_PAGE_PAY_LABEL__", &card_pay)
        .replace("__MIXDOG_CHECKOUT_ENTRY_LABEL__", &checkout_entry)
});

/// How long the page may take to answer.
const EVIDENCE_TIMEOUT_MS: u32 = 5_000;

/// The control of a step the payment probe reads.
#[derive(Debug, Clone, PartialEq)]
pub enum PaymentTarget {
    /// The element the ref the step is dispatched on names. `implicit_submit` is true for form-submitting fills/Enter.
    Ref { ref_id: String, implicit_submit: bool },
    /// A control addressed by CSS selector when pre-resolution was skipped (e.g. a mixed sequence).
    Selector { selector: String, nth: Option<u32>, implicit_submit: bool },
    /// A key press: the control that holds focus (`implicit_submit` distinguishes Enter from Space activation).
    Focused { implicit_submit: bool },
    /// A click by viewport coordinates: resolves through same-origin and cross-origin frames to the clicked element.
    Point { x: f64, y: f64 },
    /// A step about to be dispatched with no control to read (fails closed).
    Unresolved,
}

/// Outcome of a payment check across frames and targets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PaymentProbe {
    pub payment: bool,
    pub failed: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResolvedProbeItem {
    #[serde(default)]
    commit_label: bool,
    #[serde(default)]
    pay_label: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Probe {
    #[serde(default)]
    page_card_evidence: bool,
    #[serde(default)]
    resolved: Vec<ResolvedProbeItem>,
    #[serde(default)]
    in_iframe: bool,
}

fn payment_evidence_source(mode: &str) -> String {
    PAYMENT_EVIDENCE_SOURCE.replace("__MIXDOG_TARGET__", mode)
}

/// The expression read in every frame: the control that holds focus when the step names none (`focused`), else only the
/// frame's own card evidence.
pub fn payment_evidence_expression(focused: bool) -> String {
    payment_evidence_expression_mode(focused, true)
}

/// Focused/page-card expression with explicit `implicit_submit` mode (Enter vs Space activation).
pub fn payment_evidence_expression_mode(focused: bool, implicit_submit: bool) -> String {
    let mode = if focused { if implicit_submit { "null" } else { "'__focused_activate__'" } } else { "'__page_card__'" };
    payment_evidence_source(mode)
}

/// The function called on the element a ref names (click/activate semantics).
pub fn payment_evidence_ref_function() -> String {
    payment_evidence_ref_function_mode(false)
}

/// The function called on the element a ref names, with explicit `implicit_submit` mode.
pub fn payment_evidence_ref_function_mode(implicit_submit: bool) -> String {
    let mode = if implicit_submit { "'__this_submit__'" } else { "'__this__'" };
    format!("function() {{ return {}; }}", payment_evidence_source(mode))
}

/// The expression evaluated in a frame to inspect the control at frame-local viewport coordinates `(x, y)`.
pub fn payment_evidence_point_expression(x: f64, y: f64) -> String {
    let target = serde_json::json!({ "x": x, "y": y }).to_string();
    payment_evidence_source(&target)
}

/// The expression evaluated in a frame to inspect the control addressed by a CSS selector.
pub fn payment_evidence_selector_expression(selector: &str, nth: Option<u32>, implicit_submit: bool) -> String {
    let mut obj = serde_json::Map::new();
    obj.insert("selector".to_owned(), Value::String(selector.to_owned()));
    if let Some(n) = nth.filter(|&n| n > 0) {
        obj.insert("nth".to_owned(), Value::from(n));
    }
    if implicit_submit {
        obj.insert("implicitSubmit".to_owned(), Value::Bool(true));
    }
    payment_evidence_source(&Value::Object(obj).to_string())
}

/// What a frame or a ref answered; `None` for anything but the probe's own record.
fn parse_probe(value: Option<&Value>) -> Option<Probe> {
    let obj = value?.as_object()?;
    if !obj.get("pageCardEvidence").is_some_and(Value::is_boolean) || !obj.get("resolved").is_some_and(Value::is_array) {
        return None;
    }
    serde_json::from_value::<Probe>(value?.clone()).ok()
}

async fn eval_payment_in_frame(host: &dyn BrowserHost, page_id: &str, expression: &str, frame: Option<FrameRef>, cancel: &CancellationToken) -> Option<Probe> {
    let params = HostBrowserPageEvalParams {
        page_id: page_id.to_owned(),
        expression: expression.to_owned(),
        frame,
        await_promise: None,
        return_by_value: Some(true),
        world: Some(BrowserEvalWorld::Utility),
        timeout_ms: EVIDENCE_TIMEOUT_MS,
        expect: None,
        check_unchanged: None,
    };
    match host.page_eval(params, cancel).await {
        Ok(result) if result.exception.is_none() => parse_probe(result.value.as_ref()),
        _ => None,
    }
}

async fn cdp_call(host: &dyn BrowserHost, page_id: &str, method: &str, params: Value, session_id: Option<String>, cancel: &CancellationToken) -> Option<Value> {
    let req = HostBrowserCdpSendParams {
        page_id: page_id.to_owned(),
        method: method.to_owned(),
        params: Some(params),
        session_id,
        timeout_ms: Some(EVIDENCE_TIMEOUT_MS),
        expect: None,
    };
    host.cdp_send(req, cancel).await.ok().map(|r| r.result)
}

fn quad_bounds(box_model: &Value) -> Option<(f64, f64, f64, f64)> {
    let model = box_model.get("model")?;
    let quad = model.get("content").or_else(|| model.get("border"))?.as_array()?;
    if quad.len() < 8 {
        return None;
    }
    let xs = [quad[0].as_f64()?, quad[2].as_f64()?, quad[4].as_f64()?, quad[6].as_f64()?];
    let ys = [quad[1].as_f64()?, quad[3].as_f64()?, quad[5].as_f64()?, quad[7].as_f64()?];
    if !xs.iter().chain(ys.iter()).all(|v| v.is_finite()) {
        return None;
    }
    let min_x = xs.into_iter().fold(f64::INFINITY, f64::min);
    let max_x = xs.into_iter().fold(f64::NEG_INFINITY, f64::max);
    let min_y = ys.into_iter().fold(f64::INFINITY, f64::min);
    let max_y = ys.into_iter().fold(f64::NEG_INFINITY, f64::max);
    Some((min_x, min_y, max_x, max_y))
}

async fn frame_owner_bounds(host: &dyn BrowserHost, page_id: &str, frame_id: &str, cancel: &CancellationToken) -> Option<(i64, (f64, f64, f64, f64))> {
    let owner = cdp_call(host, page_id, "DOM.getFrameOwner", serde_json::json!({ "frameId": frame_id }), None, cancel).await?;
    let backend_node_id = owner.get("backendNodeId").and_then(Value::as_i64)?;
    let box_model = cdp_call(host, page_id, "DOM.getBoxModel", serde_json::json!({ "backendNodeId": backend_node_id }), None, cancel).await?;
    Some((backend_node_id, quad_bounds(&box_model)?))
}

/// Resolves a main-frame viewport point `(x, y)` that landed on a cross-origin iframe into that child frame's
/// [`FrameRef`] and frame-local coordinates `(local_x, local_y)`.
pub(crate) async fn resolve_point_in_child_frame(
    host: &dyn BrowserHost,
    page_id: &str,
    x: f64,
    y: f64,
    child_sessions: &[BrowserChildSession],
    cancel: &CancellationToken,
) -> Option<(FrameRef, f64, f64)> {
    if child_sessions.is_empty() || !x.is_finite() || !y.is_finite() {
        return None;
    }
    let hit = cdp_call(
        host,
        page_id,
        "DOM.getNodeForLocation",
        serde_json::json!({ "x": x.round() as i64, "y": y.round() as i64, "includeUserAgentShadowDOM": true }),
        None,
        cancel,
    )
    .await;

    let mut matched: Option<&BrowserChildSession> = None;
    let mut hit_backend_node_id: Option<i64> = None;
    if let Some(hit) = hit.as_ref() {
        if let Some(fid) = hit.get("frameId").and_then(Value::as_str) {
            matched = child_sessions.iter().find(|c| c.frame_id == fid);
        }
        hit_backend_node_id = hit.get("backendNodeId").and_then(Value::as_i64);
        if matched.is_none()
            && let Some(bnid) = hit_backend_node_id
            && let Some(desc) = cdp_call(host, page_id, "DOM.describeNode", serde_json::json!({ "backendNodeId": bnid }), None, cancel).await
        {
            let node = desc.get("node");
            let candidate_fid = node.and_then(|n| n.get("contentDocument").and_then(|d| d.get("frameId")).or_else(|| n.get("frameId"))).and_then(Value::as_str);
            if let Some(fid) = candidate_fid {
                matched = child_sessions.iter().find(|c| c.frame_id == fid);
            }
        }
    }

    if let Some(child) = matched {
        let (_, (ox, oy, _, _)) = frame_owner_bounds(host, page_id, &child.frame_id, cancel).await?;
        let frame = FrameRef { session_id: Some(child.session_id.clone()), frame_id: Some(child.frame_id.clone()) };
        return Some((frame, x - ox, y - oy));
    }

    let mut box_fallback: Option<(FrameRef, f64, f64)> = None;
    for child in child_sessions {
        let Some((bnid, (min_x, min_y, max_x, max_y))) = frame_owner_bounds(host, page_id, &child.frame_id, cancel).await else {
            continue;
        };
        if hit_backend_node_id == Some(bnid) {
            let frame = FrameRef { session_id: Some(child.session_id.clone()), frame_id: Some(child.frame_id.clone()) };
            return Some((frame, x - min_x, y - min_y));
        }
        if box_fallback.is_none() && x >= min_x && x <= max_x && y >= min_y && y <= max_y {
            let frame = FrameRef { session_id: Some(child.session_id.clone()), frame_id: Some(child.frame_id.clone()) };
            box_fallback = Some((frame, x - min_x, y - min_y));
        }
    }
    box_fallback
}

/// Outcome of reading a single ref target for the payment probe.
#[derive(Debug, Clone, PartialEq)]
pub enum RefPaymentRead {
    /// The probe ran on the element and returned its raw JSON value.
    Value(Value),
    /// The read failed without a definitive ref-recovery refusal (counts as a failed payment check).
    Failed,
    /// Caller aborted the probe early (definitive ref-recovery refusal, blocking dialog, or cancel).
    Abort,
}

/// Reads a single ref target for [`probe_page_payment_with`] (directly, or through stale-ref recovery).
#[async_trait]
pub trait PaymentRefReader: Send {
    async fn read_ref(&mut self, ref_id: &str, declaration: &str) -> RefPaymentRead;
}

struct DirectRefReader<'a> {
    host: &'a dyn BrowserHost,
    page_id: &'a str,
    cancel: &'a CancellationToken,
}

#[async_trait]
impl PaymentRefReader for DirectRefReader<'_> {
    async fn read_ref(&mut self, ref_id: &str, declaration: &str) -> RefPaymentRead {
        let ref_target = RefTarget { page_id: self.page_id, snapshot_id: snapshot_of_ref(ref_id), ref_id, expect: None };
        match call_ref(self.host, &ref_target, declaration, Vec::new(), self.cancel).await {
            Ok(value) => RefPaymentRead::Value(value),
            Err(_) => RefPaymentRead::Failed,
        }
    }
}

/// Payment probe across frames and targets: every frame is read for its visible card evidence (and, for a key press, the
/// control that holds focus), every ref target is read on its element, every CSS selector target is read across frames,
/// and every coordinate click resolves through same-origin and cross-origin frames to its clicked element. Returns
/// `PaymentProbe { payment, failed }` where `failed` is true only when a failed read could change the answer.
pub async fn probe_page_payment(
    host: &dyn BrowserHost,
    page_id: &str,
    targets: &[PaymentTarget],
    child_sessions: &[BrowserChildSession],
    cancel: &CancellationToken,
) -> PaymentProbe {
    let mut reader = DirectRefReader { host, page_id, cancel };
    probe_page_payment_with(host, page_id, targets, child_sessions, cancel, &mut reader)
        .await
        .unwrap_or(PaymentProbe { payment: false, failed: true })
}

/// [`probe_page_payment`] using a caller-supplied [`PaymentRefReader`] so ref targets can run under stale-ref recovery.
/// Returns `None` when `ref_reader` returned [`RefPaymentRead::Abort`].
pub async fn probe_page_payment_with(
    host: &dyn BrowserHost,
    page_id: &str,
    targets: &[PaymentTarget],
    child_sessions: &[BrowserChildSession],
    cancel: &CancellationToken,
    ref_reader: &mut dyn PaymentRefReader,
) -> Option<PaymentProbe> {
    if targets.is_empty() {
        return Some(PaymentProbe::default());
    }
    let has_focused_submit = targets.iter().any(|t| matches!(t, PaymentTarget::Focused { implicit_submit: true }));
    let has_focused_activate = targets.iter().any(|t| matches!(t, PaymentTarget::Focused { implicit_submit: false }));
    let mut focused_expressions: Vec<String> = Vec::new();
    if has_focused_submit {
        focused_expressions.push(payment_evidence_expression_mode(true, true));
    }
    if has_focused_activate {
        focused_expressions.push(payment_evidence_expression_mode(true, false));
    }
    let needs_page_card_pass = focused_expressions.is_empty() && targets.iter().any(|t| matches!(t, PaymentTarget::Ref { .. } | PaymentTarget::Point { .. }));
    let mut frames: Vec<Option<FrameRef>> = Vec::with_capacity(1 + child_sessions.len());
    frames.push(None);
    for child in child_sessions {
        frames.push(Some(FrameRef { session_id: Some(child.session_id.clone()), frame_id: Some(child.frame_id.clone()) }));
    }

    let mut any_page_card = false;
    let mut target_failed = false;
    let mut page_card_failed = false;
    let mut items: Vec<ResolvedProbeItem> = Vec::new();

    for expression in &focused_expressions {
        let mut expr_resolved = false;
        let mut expr_any_failed = false;
        for frame in &frames {
            match eval_payment_in_frame(host, page_id, expression, frame.clone(), cancel).await {
                Some(probe) => {
                    // Focus sits in a frame this document cannot read: unless that frame answers itself, the control is unknown.
                    expr_any_failed |= probe.in_iframe;
                    any_page_card |= probe.page_card_evidence;
                    if !probe.resolved.is_empty() {
                        expr_resolved = true;
                        items.extend(probe.resolved);
                    }
                }
                None => {
                    expr_any_failed = true;
                    page_card_failed = true;
                }
            }
        }
        if !expr_resolved && expr_any_failed {
            target_failed = true;
        }
    }
    if needs_page_card_pass {
        let page_card_expr = payment_evidence_expression(false);
        for frame in &frames {
            match eval_payment_in_frame(host, page_id, &page_card_expr, frame.clone(), cancel).await {
                Some(probe) => {
                    any_page_card |= probe.page_card_evidence;
                    items.extend(probe.resolved);
                }
                None => page_card_failed = true,
            }
        }
    }
    let click_decl = payment_evidence_ref_function_mode(false);
    let submit_decl = payment_evidence_ref_function_mode(true);
    for target in targets {
        match target {
            PaymentTarget::Unresolved => target_failed = true,
            PaymentTarget::Ref { ref_id, implicit_submit } => {
                let decl = if *implicit_submit { &submit_decl } else { &click_decl };
                let read = match ref_reader.read_ref(ref_id, decl).await {
                    RefPaymentRead::Value(value) => Some(value),
                    RefPaymentRead::Failed => None,
                    RefPaymentRead::Abort => return None,
                };
                match parse_probe(read.as_ref()) {
                    Some(probe) if !probe.resolved.is_empty() => {
                        any_page_card |= probe.page_card_evidence;
                        items.extend(probe.resolved);
                    }
                    _ => target_failed = true,
                }
            }
            PaymentTarget::Selector { selector, nth, implicit_submit } => {
                let expr = payment_evidence_selector_expression(selector, *nth, *implicit_submit);
                let mut matched = false;
                for frame in &frames {
                    match eval_payment_in_frame(host, page_id, &expr, frame.clone(), cancel).await {
                        Some(probe) => {
                            any_page_card |= probe.page_card_evidence;
                            if !probe.resolved.is_empty() {
                                matched = true;
                                items.extend(probe.resolved);
                            }
                        }
                        None => page_card_failed = true,
                    }
                }
                if !matched {
                    target_failed = true;
                }
            }
            PaymentTarget::Point { x, y } => {
                if !x.is_finite() || !y.is_finite() {
                    target_failed = true;
                    continue;
                }
                let point_expr = payment_evidence_point_expression(*x, *y);
                match eval_payment_in_frame(host, page_id, &point_expr, None, cancel).await {
                    Some(probe) => {
                        any_page_card |= probe.page_card_evidence;
                        items.extend(probe.resolved.clone());
                        if probe.in_iframe {
                            match resolve_point_in_child_frame(host, page_id, *x, *y, child_sessions, cancel).await {
                                Some((frame, lx, ly)) => {
                                    let inner_expr = payment_evidence_point_expression(lx, ly);
                                    match eval_payment_in_frame(host, page_id, &inner_expr, Some(frame), cancel).await {
                                        Some(inner) if !inner.in_iframe && !inner.resolved.is_empty() => {
                                            any_page_card |= inner.page_card_evidence;
                                            items.extend(inner.resolved);
                                        }
                                        _ => target_failed = true,
                                    }
                                }
                                None => target_failed = true,
                            }
                        } else if probe.resolved.is_empty() {
                            target_failed = true;
                        }
                    }
                    None => target_failed = true,
                }
            }
            PaymentTarget::Focused { .. } => {}
        }
    }

    let payment = items.iter().any(|item| item.commit_label || (item.pay_label && any_page_card));
    let needs_page_card = !payment && !any_page_card && items.iter().any(|item| item.pay_label && !item.commit_label);
    Some(PaymentProbe { payment, failed: !payment && (target_failed || (page_card_failed && needs_page_card)) })
}

/// Boolean convenience wrapper returning [`probe_page_payment`]'s `.payment`.
pub async fn page_is_payment_for(
    host: &dyn BrowserHost,
    page_id: &str,
    targets: &[PaymentTarget],
    child_sessions: &[BrowserChildSession],
    cancel: &CancellationToken,
) -> bool {
    probe_page_payment(host, page_id, targets, child_sessions, cancel).await.payment
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::error::HostCallError;
    use crate::fake::Expect;
    use crate::fake::FakeHost;
    use crate::fake::page_facts;

    fn eval(value: serde_json::Value) -> Expect {
        Expect::ok("host/browser/page/eval", json!({"value": value, "facts": page_facts("p", 3)}))
    }

    #[test]
    fn the_expression_names_the_processor_hosts_and_boolean_payment() {
        let expression = payment_evidence_expression(true);
        let hosts = &approval_rules().payment_processor_frame_hosts;
        assert!(!expression.contains("__MIXDOG_"), "a placeholder is left");
        for host in hosts {
            assert!(expression.contains(&format!("\"{host}\"")), "{host}");
        }
        assert!(expression.contains("cc-(number|exp|exp-month|exp-year|csc|name)"));
        assert!(expression.contains("cardnum|ccnum|cardexp|ccexp"));
        assert!(expression.contains("commitControlLabel"));
        assert!(expression.contains("cardPagePayLabel"));
        assert!(expression.contains("checkoutEntryLabel"));
        assert!(!expression.contains("'uncertain'"));
    }

    #[tokio::test]
    async fn commit_label_returns_payment_without_card_evidence_while_checkout_entry_does_not() {
        let cancel = CancellationToken::new();
        let targets = vec![PaymentTarget::Ref { ref_id: "p-s1-e1".into(), implicit_submit: false }];
        let commit_only = json!([{ "index": 0, "commitLabel": true, "payLabel": true }]);
        let checkout_entry = json!([{ "index": 0, "commitLabel": false, "payLabel": false }]);

        // Saved-card page with no card evidence anywhere: commitLabel alone returns payment: true.
        let host = FakeHost::scripted(vec![eval(probe(false, json!([]))), on_ref(probe(false, commit_only))]);
        assert_eq!(probe_page_payment(&host, "p", &targets, &[], &cancel).await, PaymentProbe { payment: true, failed: false });
        host.finish().expect("commitLabel probe");

        // Cart page with visible PayPal/Stripe frame (pageCardEvidence: true) + checkout-entry button: payment: false.
        let host = FakeHost::scripted(vec![eval(probe(true, json!([]))), on_ref(probe(true, checkout_entry))]);
        assert_eq!(probe_page_payment(&host, "p", &targets, &[], &cancel).await, PaymentProbe { payment: false, failed: false });
        host.finish().expect("checkout-entry probe");
    }

    #[test]
    fn the_ref_function_reads_the_element_it_is_called_on() {
        let declaration = payment_evidence_ref_function();
        assert!(!declaration.contains("__MIXDOG_"));
        assert!(declaration.starts_with("function() { return (() => {"));
        assert!(declaration.contains("const mode = '__this__';"));
        assert!(payment_evidence_expression(false).contains("const mode = '__page_card__';"));
    }

    #[tokio::test]
    async fn unreadable_or_malformed_probes_return_false() {
        let cancel = CancellationToken::new();
        let focused_submit = PaymentTarget::Focused { implicit_submit: true };
        for answer in [json!("clear"), json!(false), json!(null), json!(1), json!({"payment": true})] {
            let host = FakeHost::scripted(vec![eval(answer.clone())]);
            let res = probe_page_payment(&host, "p", std::slice::from_ref(&focused_submit), &[], &cancel).await;
            assert_eq!(res, PaymentProbe { payment: false, failed: true }, "{answer}");
            host.finish().expect("one eval");
        }
        let failing = FakeHost::scripted(vec![Expect::err("host/browser/page/eval", HostCallError::Failed { message: "boom".into() })]);
        assert_eq!(probe_page_payment(&failing, "p", std::slice::from_ref(&focused_submit), &[], &cancel).await, PaymentProbe { payment: false, failed: true });
        let gone = FakeHost::scripted(vec![Expect::err("host/browser/page/eval", HostCallError::PageGone)]);
        assert_eq!(probe_page_payment(&gone, "p", std::slice::from_ref(&focused_submit), &[], &cancel).await, PaymentProbe { payment: false, failed: true });
        let focused = probe(true, json!([{ "index": 0, "commitLabel": true, "payLabel": true }]));
        let threw =
            FakeHost::scripted(vec![Expect::ok("host/browser/page/eval", json!({"exception": {"text": "x"}, "value": focused, "facts": page_facts("p", 3)}))]);
        assert_eq!(probe_page_payment(&threw, "p", std::slice::from_ref(&focused_submit), &[], &cancel).await, PaymentProbe { payment: false, failed: true });
        // Empty target list returns default without evaluating frames.
        let idle = FakeHost::scripted(vec![]);
        assert_eq!(probe_page_payment(&idle, "p", &[], &[], &cancel).await, PaymentProbe { payment: false, failed: false });
        idle.finish().expect("no eval for empty targets");
    }

    fn probe(card: bool, items: serde_json::Value) -> serde_json::Value {
        json!({ "pageCardEvidence": card, "resolved": items })
    }

    fn on_ref(value: serde_json::Value) -> Expect {
        Expect::ok("host/browser/ref/call", json!({"value": value, "facts": page_facts("p", 4)}))
    }

    #[tokio::test]
    async fn a_target_is_read_on_its_ref_and_only_certain_payment_returns_true() {
        let child = BrowserChildSession { session_id: "s-child".into(), frame_id: "f-child".into(), url: "https://js.stripe.com/card".into() };
        let children = std::slice::from_ref(&child);
        let targets = vec![PaymentTarget::Ref { ref_id: "p-s1-e1".into(), implicit_submit: false }];
        let cancel = CancellationToken::new();
        let plain = || json!([{ "index": 0, "commitLabel": false, "payLabel": false }]);
        let pay = || json!([{ "index": 0, "commitLabel": false, "payLabel": true }]);
        let commit = || json!([{ "index": 0, "commitLabel": true, "payLabel": true }]);

        // No card evidence and plain control -> false.
        let host = FakeHost::scripted(vec![
            eval(probe(false, json!([]))).with_params(json!({"pageId": "p", "world": "utility"})),
            eval(probe(false, json!([]))),
            on_ref(probe(false, plain())).with_params(json!({"pageId": "p", "snapshotId": "p-s1", "ref": "p-s1-e1"})),
        ]);
        assert!(!page_is_payment_for(&host, "p", &targets, children, &cancel).await);
        host.finish().expect("two frames and the ref");

        // Card evidence in a child frame leaves a plain control false, but elevates a pay-labelled control to true.
        let host = FakeHost::scripted(vec![eval(probe(false, json!([]))), eval(probe(true, json!([]))), on_ref(probe(false, plain()))]);
        assert!(!page_is_payment_for(&host, "p", &targets, children, &cancel).await);
        let host = FakeHost::scripted(vec![eval(probe(false, json!([]))), eval(probe(true, json!([]))), on_ref(probe(false, pay()))]);
        assert!(page_is_payment_for(&host, "p", &targets, children, &cancel).await);

        // Pay label without card evidence anywhere -> false; card evidence alone on non-pay control -> false; commitLabel -> true.
        let host = FakeHost::scripted(vec![eval(probe(false, json!([]))), eval(probe(false, json!([]))), on_ref(probe(false, pay()))]);
        assert!(!page_is_payment_for(&host, "p", &targets, children, &cancel).await);
        let host = FakeHost::scripted(vec![eval(probe(false, json!([]))), eval(probe(false, json!([]))), on_ref(probe(true, plain()))]);
        assert!(!page_is_payment_for(&host, "p", &targets, children, &cancel).await);
        let host = FakeHost::scripted(vec![eval(probe(false, json!([]))), eval(probe(false, json!([]))), on_ref(probe(false, commit()))]);
        assert!(page_is_payment_for(&host, "p", &targets, children, &cancel).await);

        // Unreadable child frame does not fail a plain control whose result does not depend on pageCardEvidence;
        // stale or disconnected ref still fails closed.
        let host = FakeHost::scripted(vec![
            eval(probe(false, json!([]))),
            Expect::err("host/browser/page/eval", HostCallError::Failed { message: "frame gone".into() }),
            on_ref(probe(false, plain())),
        ]);
        assert_eq!(probe_page_payment(&host, "p", &targets, children, &cancel).await, PaymentProbe { payment: false, failed: false });
        let host = FakeHost::scripted(vec![
            eval(probe(false, json!([]))),
            eval(probe(false, json!([]))),
            Expect::err("host/browser/ref/call", HostCallError::Failed { message: "stale".into() }),
        ]);
        assert_eq!(probe_page_payment(&host, "p", &targets, children, &cancel).await, PaymentProbe { payment: false, failed: true });
        let host = FakeHost::scripted(vec![eval(probe(false, json!([]))), eval(probe(false, json!([]))), on_ref(probe(false, json!([])))]);
        assert_eq!(probe_page_payment(&host, "p", &targets, children, &cancel).await, PaymentProbe { payment: false, failed: true });
    }

    #[tokio::test]
    async fn failing_child_frame_only_fails_probe_when_result_depends_on_it() {
        let child = BrowserChildSession { session_id: "s-ad".into(), frame_id: "f-ad".into(), url: "https://ads.example/banner".into() };
        let children = std::slice::from_ref(&child);
        let cancel = CancellationToken::new();
        let plain = || json!([{ "index": 0, "commitLabel": false, "payLabel": false }]);
        let pay = || json!([{ "index": 0, "commitLabel": false, "payLabel": true }]);
        let commit = || json!([{ "index": 0, "commitLabel": true, "payLabel": true }]);
        let child_err = || Expect::err("host/browser/page/eval", HostCallError::Failed { message: "ad frame detached".into() });

        // Enter on "Search" in top frame beside a detaching ad frame -> not a payment, not failed.
        let focused_submit = [PaymentTarget::Focused { implicit_submit: true }];
        let host = FakeHost::scripted(vec![eval(probe(false, plain())), child_err()]);
        assert_eq!(probe_page_payment(&host, "p", &focused_submit, children, &cancel).await, PaymentProbe { payment: false, failed: false });
        host.finish().expect("Enter on Search beside detaching ad frame");

        // Generic "Pay" ref (payLabel=true, no card in top frame) beside a failing child frame -> fails closed.
        let ref_target = [PaymentTarget::Ref { ref_id: "p-s1-e1".into(), implicit_submit: false }];
        let host = FakeHost::scripted(vec![eval(probe(false, json!([]))), child_err(), on_ref(probe(false, pay()))]);
        assert_eq!(probe_page_payment(&host, "p", &ref_target, children, &cancel).await, PaymentProbe { payment: false, failed: true });
        host.finish().expect("payLabel ref depends on child pageCardEvidence");

        // Order-commit ref (commitLabel=true) beside a failing child frame -> certain payment.
        let host = FakeHost::scripted(vec![eval(probe(false, json!([]))), child_err(), on_ref(probe(false, commit()))]);
        assert_eq!(probe_page_payment(&host, "p", &ref_target, children, &cancel).await, PaymentProbe { payment: true, failed: false });
        host.finish().expect("commitLabel ref does not need child frame");

        // Enter when focus is inside a failing cross-origin child frame (top frame resolves nothing) -> fails closed.
        let host = FakeHost::scripted(vec![eval(probe(false, json!([]))), child_err()]);
        assert_eq!(probe_page_payment(&host, "p", &focused_submit, children, &cancel).await, PaymentProbe { payment: false, failed: true });
        host.finish().expect("focus in failing cross-origin frame fails closed");
    }

    #[tokio::test]
    async fn selector_and_unresolved_payment_targets_probe_or_fail_closed() {
        let cancel = CancellationToken::new();
        let commit = json!([{ "index": 0, "commitLabel": true, "payLabel": true }]);
        let sel_target = [PaymentTarget::Selector { selector: "#place-order".into(), nth: None, implicit_submit: false }];
        assert!(!payment_evidence_selector_expression("#place-order", None, false).contains("__MIXDOG_"));
        assert!(payment_evidence_selector_expression("#cvc", Some(2), true).contains("\"implicitSubmit\":true"));

        let host = FakeHost::scripted(vec![eval(probe(false, commit))]);
        assert_eq!(probe_page_payment(&host, "p", &sel_target, &[], &cancel).await, PaymentProbe { payment: true, failed: false });
        host.finish().expect("selector matched");

        let unmatched = FakeHost::scripted(vec![eval(probe(false, json!([])))]);
        assert_eq!(probe_page_payment(&unmatched, "p", &sel_target, &[], &cancel).await, PaymentProbe { payment: false, failed: true });
        unmatched.finish().expect("unmatched selector fails closed");

        let unresolved = FakeHost::scripted(vec![]);
        assert_eq!(probe_page_payment(&unresolved, "p", &[PaymentTarget::Unresolved], &[], &cancel).await, PaymentProbe { payment: false, failed: true });
        unresolved.finish().expect("unresolved target fails closed without eval");
    }

    #[test]
    fn shared_payment_label_corpus_matches_approval_rules_and_script_embeds_rules() {
        let rules = approval_rules();
        let commit_re = mixdog_js::JsRegex::new_static(&rules.commit_control_label, "i");
        let card_pay_re = mixdog_js::JsRegex::new_static(&rules.card_page_pay_label, "i");
        let checkout_entry_re = mixdog_js::JsRegex::new_static(&rules.checkout_entry_label, "i");

        // Verify the rendered page script embeds the exact shared rules and shared accessible-name helper.
        let expr = payment_evidence_expression(true);
        assert!(!expr.contains("__MIXDOG_"), "no placeholder left in payment-evidence.js");
        assert!(expr.contains("labelledBy"), "shared accessible-name.js must be embedded");
        assert!(expr.contains("aria-labelledby"), "aria-labelledby must be handled in payment-evidence.js");
        assert!(expr.contains(&serde_json::to_string(&rules.commit_control_label).unwrap()));
        assert!(expr.contains(&serde_json::to_string(&rules.card_page_pay_label).unwrap()));
        assert!(expr.contains(&serde_json::to_string(&rules.checkout_entry_label).unwrap()));

        // Evaluate the exact shared label corpus against the compiled rules from approval-rules.json.
        let raw = include_str!("../../../../../../apps/desktop/src/main/browser/fixtures/approval-classification.json");
        let corpus: Value = serde_json::from_str(raw).expect("valid fixture json");
        let cases = corpus["paymentLabelCases"].as_array().expect("paymentLabelCases array");
        assert!(cases.len() >= 20);
        let commit_roles = ["button", "menuitem", "menuitemcheckbox", "menuitemradio"];
        for entry in cases {
            let name = entry["name"].as_str().expect("case name");
            let label = entry["label"].as_str().expect("label");
            let tag = entry.get("tag").and_then(Value::as_str).unwrap_or("button");
            let role = entry.get("role").and_then(Value::as_str).unwrap_or("");
            let same_form_card = entry.get("sameFormCard").and_then(Value::as_bool).unwrap_or(false);
            let page_card = entry.get("pageCard").and_then(Value::as_bool).unwrap_or(false) || same_form_card;
            let activatable = tag == "button" || commit_roles.contains(&role);
            let text = if activatable { mixdog_js::js_to_lowercase(mixdog_js::js_trim(label)) } else { String::new() };
            let commit_label = !text.is_empty() && commit_re.is_match(&text);
            let is_checkout_entry = !commit_label && !text.is_empty() && checkout_entry_re.is_match(&text);
            let pay_label = commit_label || (!text.is_empty() && !is_checkout_entry && card_pay_re.is_match(&text));
            let payment = commit_label || (pay_label && page_card);
            assert_eq!(commit_label, entry["expectCommitLabel"].as_bool().expect("expectCommitLabel"), "{name}: commitLabel");
            assert_eq!(payment, entry["expectPayment"].as_bool().expect("expectPayment"), "{name}: payment");
        }
    }

    #[tokio::test]
    async fn a_key_press_reads_the_focused_control_of_whichever_frame_holds_it() {
        let child = BrowserChildSession { session_id: "s-child".into(), frame_id: "f-child".into(), url: "https://a.test/frame".into() };
        let children = std::slice::from_ref(&child);
        let cancel = CancellationToken::new();
        let focused_submit = PaymentTarget::Focused { implicit_submit: true };
        let focused_activate = PaymentTarget::Focused { implicit_submit: false };
        let focused = json!([{ "index": 0, "commitLabel": false, "payLabel": false }]);
        let focused_pay = json!([{ "index": 0, "commitLabel": false, "payLabel": true }]);
        let host = FakeHost::scripted(vec![eval(probe(false, json!([]))), eval(probe(false, focused.clone()))]);
        assert!(!page_is_payment_for(&host, "p", std::slice::from_ref(&focused_submit), children, &cancel).await);
        host.finish().expect("no ref call");
        // Card evidence elsewhere or in the same frame does not make a non-pay focused control a payment.
        let host = FakeHost::scripted(vec![eval(probe(true, json!([]))), eval(probe(false, focused.clone()))]);
        assert!(!page_is_payment_for(&host, "p", std::slice::from_ref(&focused_submit), children, &cancel).await);
        let host = FakeHost::scripted(vec![eval(probe(false, json!([]))), eval(probe(true, focused))]);
        assert!(!page_is_payment_for(&host, "p", std::slice::from_ref(&focused_submit), children, &cancel).await);
        // Focused pay-labelled submitter alongside card evidence -> true.
        let host = FakeHost::scripted(vec![eval(probe(false, json!([]))), eval(probe(true, focused_pay))]);
        assert!(page_is_payment_for(&host, "p", std::slice::from_ref(&focused_submit), children, &cancel).await);
        // Space activation uses `'__focused_activate__'`.
        assert!(payment_evidence_expression_mode(true, false).contains("const mode = '__focused_activate__';"));
        let host = FakeHost::scripted(vec![eval(probe(false, json!([]))), eval(probe(false, json!([])))]);
        assert!(!page_is_payment_for(&host, "p", std::slice::from_ref(&focused_activate), children, &cancel).await);
    }

    #[tokio::test]
    async fn a_click_by_coordinates_resolves_through_cross_origin_frames_identically_to_a_ref() {
        let child = BrowserChildSession { session_id: "s-child".into(), frame_id: "f-child".into(), url: "https://checkout.stripe.com/pay".into() };
        let children = std::slice::from_ref(&child);
        let cancel = CancellationToken::new();
        let pt = PaymentTarget::Point { x: 225.0, y: 115.0 };
        let plain = || json!([{ "index": 0, "commitLabel": false, "payLabel": false }]);
        let pay = || json!([{ "index": 0, "commitLabel": false, "payLabel": true }]);
        let commit = || json!([{ "index": 0, "commitLabel": true, "payLabel": true }]);
        let in_iframe = || json!({ "pageCardEvidence": true, "resolved": [], "inIframe": true });
        let cdp_ok = |result: serde_json::Value| Expect::ok("host/browser/cdp/send", json!({"result": result, "facts": page_facts("p", 5)}));

        assert!(payment_evidence_point_expression(120.0, 240.0).contains(r#"{"x":120.0,"y":240.0}"#));

        // Plain button at (225, 115) with no card evidence anywhere -> false.
        let host = FakeHost::scripted(vec![eval(probe(false, json!([]))), eval(probe(false, plain()))]);
        assert!(!page_is_payment_for(&host, "p", std::slice::from_ref(&pt), &[], &cancel).await);
        host.finish().expect("page card + point eval");

        // Cross-origin checkout frame: point resolves through DOM.getNodeForLocation + DOM.getFrameOwner + DOM.getBoxModel
        // to the inner control at frame-local (25, 15) and decides identically to a ref on the same inner control.
        let point_pay_host = FakeHost::scripted(vec![
            eval(probe(true, json!([]))),
            eval(probe(true, json!([]))),
            eval(in_iframe()),
            cdp_ok(json!({"frameId": "f-child", "backendNodeId": 77})),
            cdp_ok(json!({"backendNodeId": 77})),
            cdp_ok(json!({"model": {"content": [200.0, 100.0, 600.0, 100.0, 600.0, 400.0, 200.0, 400.0]}})),
            eval(probe(true, commit())).with_params(json!({"pageId": "p", "frame": {"sessionId": "s-child", "frameId": "f-child"}})),
        ]);
        let ref_pay_host = FakeHost::scripted(vec![eval(probe(true, json!([]))), eval(probe(true, json!([]))), on_ref(probe(true, commit()))]);
        let by_point_pay = probe_page_payment(&point_pay_host, "p", std::slice::from_ref(&pt), children, &cancel).await;
        let by_ref_pay =
            probe_page_payment(&ref_pay_host, "p", &[PaymentTarget::Ref { ref_id: "p-s1-e9".into(), implicit_submit: false }], children, &cancel).await;
        assert_eq!(by_point_pay, PaymentProbe { payment: true, failed: false });
        assert_eq!(by_point_pay, by_ref_pay);
        point_pay_host.finish().expect("cross-origin point resolved into child frame");
        ref_pay_host.finish().expect("ref probe");

        // Focusing a card input inside a processor frame by point resolves to the inner input (not a submitter/pay button) -> false.
        let point_field_host = FakeHost::scripted(vec![
            eval(probe(true, json!([]))),
            eval(probe(true, json!([]))),
            eval(in_iframe()),
            cdp_ok(json!({"frameId": "f-child", "backendNodeId": 77})),
            cdp_ok(json!({"backendNodeId": 77})),
            cdp_ok(json!({"model": {"content": [200.0, 100.0, 600.0, 100.0, 600.0, 400.0, 200.0, 400.0]}})),
            eval(probe(true, plain())),
        ]);
        let ref_field_host = FakeHost::scripted(vec![eval(probe(true, json!([]))), eval(probe(true, json!([]))), on_ref(probe(true, plain()))]);
        let by_point_field = probe_page_payment(&point_field_host, "p", std::slice::from_ref(&pt), children, &cancel).await;
        let by_ref_field =
            probe_page_payment(&ref_field_host, "p", &[PaymentTarget::Ref { ref_id: "p-s1-e8".into(), implicit_submit: false }], children, &cancel).await;
        assert_eq!(by_point_field, PaymentProbe { payment: false, failed: false });
        assert_eq!(by_point_field, by_ref_field);
        point_field_host.finish().expect("processor field click is not payment");

        // Pay-labelled button at (225, 115) with card evidence in a child frame -> true.
        let host = FakeHost::scripted(vec![eval(probe(false, json!([]))), eval(probe(true, json!([]))), eval(probe(false, pay()))]);
        assert!(page_is_payment_for(&host, "p", std::slice::from_ref(&pt), children, &cancel).await);
        host.finish().expect("two frames + point eval");

        // Unresolvable cross-origin iframe point sets failed: true.
        let host = FakeHost::scripted(vec![eval(probe(false, json!([]))), eval(in_iframe())]);
        assert_eq!(probe_page_payment(&host, "p", std::slice::from_ref(&pt), &[], &cancel).await, PaymentProbe { payment: false, failed: true });
        host.finish().expect("unresolvable iframe point fails probe");

        // Non-finite coordinate -> false without evaluating point expression.
        let host = FakeHost::scripted(vec![eval(probe(false, json!([])))]);
        assert!(!page_is_payment_for(&host, "p", &[PaymentTarget::Point { x: f64::NAN, y: 10.0 }], &[], &cancel).await);
        host.finish().expect("non-finite point skipped");

        // A sequence's key press is read beside its other targets: payLabel + pageCard from another target -> true.
        let focused = json!([{ "index": 0, "commitLabel": false, "payLabel": true }]);
        let host = FakeHost::scripted(vec![eval(probe(false, focused)), on_ref(probe(true, plain()))]);
        let targets = [PaymentTarget::Ref { ref_id: "p-s1-e1".into(), implicit_submit: false }, PaymentTarget::Focused { implicit_submit: true }];
        assert!(page_is_payment_for(&host, "p", &targets, &[], &cancel).await);
        host.finish().expect("the frame and the ref");
    }
}
