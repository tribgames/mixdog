use std::collections::HashSet;

use super::*;
use crate::actions::forms::ASK_BEFORE_ENTER;
use crate::actions::forms::before_last_line_break;
use crate::actions::target::ActionPage;
use crate::actions::target::snapshot_of_ref;
use crate::approval::binding::ObservedTarget;
use crate::approval::binding::Rebind;
use crate::approval::binding::resolve_upload_files;
use crate::approval::binding::verify;
use crate::approval::classify::ApprovalCommand;
use crate::approval::classify::ApprovalError;
use crate::approval::classify::StepDomFacts;
use crate::approval::classify::StepFacts;
use crate::approval::classify::TargetFacts;
use crate::approval::classify::classify;
use crate::approval::classify::has_newline;
use crate::approval::classify::is_enter_key;
use crate::approval::classify::is_space_key;
use crate::approval::classify::sends_text;
use crate::approval::classify::step_kind;
use crate::approval::classify::step_probes_payment;
use crate::approval::inspect::InspectPoint;
use crate::approval::inspect::InspectTarget;
use crate::approval::inspect::approval_inspect_ref_function;
use crate::approval::inspect::element_key;
use crate::approval::inspect::inspect_step_targets;
use crate::approval::inspect::parse_inspected_ref_value;
use crate::approval::inspect::sent_text_key;
use crate::approval::payment::PaymentProbe;
use crate::approval::payment::PaymentRefReader;
use crate::approval::payment::PaymentTarget;
use crate::approval::payment::RefPaymentRead;
use crate::approval::payment::probe_page_payment;
use crate::approval::payment::probe_page_payment_with;
use crate::refs::access::RefError;
use crate::refs::access::RefTarget;
use crate::refs::access::call_ref;
use crate::refs::access::stale_ref_message;
use crate::refs::ref_set::RefSet;
use crate::refs::reply_recovery::RecoveryFailure;
use crate::refs::reply_recovery::RefRecoveryContext;
use crate::refs::reply_recovery::with_ref_recovery;
use crate::refs::target_resolve::TargetSpec;
use crate::types::BrowserApprovalAsk;

fn step_value(step: &Value) -> (Option<String>, bool) {
    if step.get("savedAccount").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty()) {
        return (Some("••••".to_owned()), true);
    }
    if let Some(text) = step.get("text").and_then(Value::as_str) {
        return (Some(text.to_owned()), false);
    }
    if let Some(value) = step.get("value").and_then(Value::as_str) {
        return (Some(value.to_owned()), false);
    }
    if let Some(values) = step.get("values").and_then(Value::as_array) {
        let joined = values.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
        if !joined.is_empty() {
            return (Some(joined), false);
        }
    }
    if let Some(checked) = step.get("checked").and_then(Value::as_bool) {
        return (Some(if checked { "checked" } else { "unchecked" }.to_owned()), false);
    }
    (None, false)
}

fn raw_target_of(step: &Value) -> String {
    if let Some(target) = step.get("target").filter(|target| !target.is_null())
        && let Ok(spec) = TargetSpec::normalize(target)
    {
        return spec.describe();
    }
    if let Some(r) = step.get("ref").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
        return format!("ref={r}");
    }
    if let Some(s) = step.get("snapshotId").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
        return format!("snapshot={s}");
    }
    if let Some(n) = step.get("name").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
        return format!("name={n}");
    }
    String::new()
}

/// One step as the approval policy reads it.
pub(super) fn step_facts(step: &Value, fallback: &str) -> StepFacts {
    let text = |key: &str| step.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let target = step.get("target").filter(|target| !target.is_null());
    let spec = target.and_then(|target| TargetSpec::normalize(target).ok());
    let describe = match &spec {
        Some(spec) => spec.describe(),
        None => {
            let named = ["ref", "snapshotId", "name"].iter().find(|key| truthy(step.get(**key))).map(|key| text_of(step.get(*key)));
            redact_browser_text(&named.unwrap_or_else(|| fallback.to_owned()))
        }
    };
    let (value, value_sensitive) = step_value(step);
    let sensitive = value_sensitive || step.get("sensitive") == Some(&Value::Bool(true));
    StepFacts {
        action: mixdog_js::js_to_lowercase(mixdog_js::js_trim(&text("action"))),
        submit: step.get("submit") == Some(&Value::Bool(true)),
        key: mixdog_js::js_trim(&text("key")).to_owned(),
        button: mixdog_js::js_trim(&text("button")).to_owned(),
        target_name: target.and_then(|t| t.get("name")).and_then(Value::as_str).unwrap_or_default().to_owned(),
        target_role: target.and_then(|t| t.get("role")).and_then(Value::as_str).unwrap_or_default().to_owned(),
        target_selector: target.and_then(|t| t.get("selector")).and_then(Value::as_str).unwrap_or_default().to_owned(),
        value,
        sensitive,
        dom: None,
        describe,
        raw_target: raw_target_of(step),
        posts_text: false,
        asked_at_dispatch: false,
    }
}

pub(super) fn approval_command(thread: &ThreadId, command: &Value, identity: &str) -> ApprovalCommand {
    let listed = |key: &str| command.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
    let unattended = command.get("unattended_run") == Some(&Value::Bool(true));
    let cmd_sensitive = command.get("sensitive") == Some(&Value::Bool(true));
    ApprovalCommand {
        step: step_facts(command, identity),
        steps: listed("steps").iter().map(|step| step_facts(step, identity)).collect(),
        fields: listed("fields")
            .iter()
            .map(|field| {
                let mut facts = step_facts(field, identity);
                if facts.action.is_empty() {
                    facts.action = "fill".to_owned();
                }
                if cmd_sensitive {
                    facts.sensitive = true;
                }
                facts
            })
            .collect(),
        thread_id: Some(thread.clone()),
        session_id: thread.as_str().to_owned(),
        session_life: command.get("session_life").and_then(Value::as_str).unwrap_or_default().to_owned(),
        unattended,
        attended_chat: false,
        unattended_agent: if unattended {
            command.get("unattended_agent").and_then(Value::as_str).unwrap_or_default().trim().to_owned()
        } else {
            String::new()
        },
        paths: listed("paths").iter().map(|path| text_of(Some(path))).collect(),
    }
}

fn inspect_target_of(value: &Value, action: &str, key: &str) -> Option<InspectTarget> {
    let target = value.get("target").filter(|t| !t.is_null());
    let ref_id = value.get("ref").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let selector = target.and_then(|t| t.get("selector")).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let name = target.and_then(|t| t.get("name")).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let role = target.and_then(|t| t.get("role")).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let nth = target.and_then(|t| t.get("nth")).and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok());
    let exact = target.and_then(|t| t.get("exact")) == Some(&Value::Bool(true));
    let use_active =
        action == "press" && (is_enter_key(key) || is_space_key(key)) && ref_id.is_none() && selector.is_none() && name.is_none() && role.is_none();
    let point = if action == "click" && ref_id.is_none() && selector.is_none() && name.is_none() && role.is_none() {
        match (value.get("x").and_then(Value::as_f64), value.get("y").and_then(Value::as_f64)) {
            (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Some(InspectPoint { x, y }),
            _ => None,
        }
    } else {
        None
    };
    if ref_id.is_none() && selector.is_none() && name.is_none() && role.is_none() && !use_active && point.is_none() {
        return None;
    }
    Some(InspectTarget { node_id: None, r#ref: ref_id, selector, nth, name, role, exact, use_active, point })
}

fn scale_point(x: f64, y: f64, grounding: Option<&crate::refs::grounding::VisualGrounding>) -> (f64, f64) {
    if let Some(g) = grounding
        && g.image_width > 0.0
        && g.image_height > 0.0
        && g.viewport_width > 0.0
        && g.viewport_height > 0.0
    {
        return (x * (g.viewport_width / g.image_width), y * (g.viewport_height / g.image_height));
    }
    (x, y)
}

fn step_is_implicit_submit(value: &Value, action: &str, key: &str, submit: bool) -> bool {
    if submit {
        return true;
    }
    if action == "press" {
        return is_enter_key(key);
    }
    if action == "type" {
        return step_value(value).0.as_deref().is_some_and(has_newline);
    }
    false
}

/// The control the payment probe reads for a step: its ref, else its CSS selector when pre-resolution was skipped,
/// else what the action acts on (a key press the focused control, a click by coordinates the element at `(x, y)` in
/// viewport coordinates). A target named only by role or name has no node yet: it is resolved to a ref and read when
/// its step is dispatched.
fn payment_target_of(
    value: &Value,
    action: &str,
    key: &str,
    submit: bool,
    grounding: Option<&crate::refs::grounding::VisualGrounding>,
) -> Option<PaymentTarget> {
    let implicit_submit = step_is_implicit_submit(value, action, key, submit);
    match value.get("ref").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
        Some(ref_id) => Some(PaymentTarget::Ref { ref_id: ref_id.to_owned(), implicit_submit }),
        None if value.get("target").is_some_and(|t| !t.is_null()) => {
            let target = value.get("target");
            if let Some(selector) = target.and_then(|t| t.get("selector")).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                let nth = target.and_then(|t| t.get("nth")).and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).filter(|&n| n > 0);
                Some(PaymentTarget::Selector { selector: selector.to_owned(), nth, implicit_submit })
            } else {
                None
            }
        }
        None if matches!(action, "press" | "type") => Some(PaymentTarget::Focused { implicit_submit }),
        None => match (value.get("x").and_then(Value::as_f64), value.get("y").and_then(Value::as_f64)) {
            (Some(x), Some(y)) if x.is_finite() && y.is_finite() => {
                let (vx, vy) = scale_point(x, y, grounding);
                Some(PaymentTarget::Point { x: vx, y: vy })
            }
            _ => None,
        },
    }
}

fn payment_targets_for_single(value: &Value, facts: &StepFacts, grounding: Option<&crate::refs::grounding::VisualGrounding>) -> Vec<PaymentTarget> {
    if !step_probes_payment(facts) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let has_fields = value.get("fields").and_then(Value::as_array).is_some_and(|fields| !fields.is_empty());
    if !has_fields && let Some(target) = payment_target_of(value, &facts.action, &facts.key, facts.submit, grounding) {
        out.push(target);
    }
    for field in value.get("fields").and_then(Value::as_array).into_iter().flatten() {
        if let Some(target) = payment_target_of(field, "fill", "", facts.submit, grounding) {
            out.push(target);
        }
    }
    out
}

fn payment_targets_for_sequence_step(
    raw_steps: &[Value],
    approval_steps: &[StepFacts],
    index: usize,
    grounding: Option<&crate::refs::grounding::VisualGrounding>,
) -> Vec<PaymentTarget> {
    let Some(raw) = raw_steps.get(index) else { return Vec::new() };
    let Some(facts) = approval_steps.get(index) else { return Vec::new() };
    if !step_probes_payment(facts) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let has_fields = raw.get("fields").and_then(Value::as_array).is_some_and(|fields| !fields.is_empty());
    if !has_fields && let Some(target) = payment_target_of(raw, &facts.action, &facts.key, facts.submit, grounding) {
        // A key press after a fill/click lands on the element that step left focused.
        out.push(match target {
            PaymentTarget::Focused { implicit_submit } => match preceding_focus_target(raw_steps, approval_steps, index) {
                Some(spec) if spec.r#ref.is_some() => PaymentTarget::Ref { ref_id: spec.r#ref.unwrap(), implicit_submit },
                Some(spec) if spec.selector.is_some() => PaymentTarget::Selector { selector: spec.selector.unwrap(), nth: spec.nth, implicit_submit },
                _ => PaymentTarget::Focused { implicit_submit },
            },
            target => target,
        });
    }
    for field in raw.get("fields").and_then(Value::as_array).into_iter().flatten() {
        if let Some(target) = payment_target_of(field, "fill", "", facts.submit, grounding) {
            out.push(target);
        }
    }
    out
}

/// Finds the last target-bearing step in `steps[0..index)` whose element will hold focus when a focus-acting step runs.
fn preceding_focus_target(raw_steps: &[Value], steps: &[StepFacts], index: usize) -> Option<InspectTarget> {
    for i in (0..index).rev() {
        let Some(prev) = steps.get(i) else { continue };
        let Some(raw) = raw_steps.get(i) else { continue };
        if !matches!(prev.action.as_str(), "fill" | "type" | "select" | "click") {
            continue;
        }
        if prev.action == "fill"
            && let Some(fields) = raw.get("fields").and_then(Value::as_array)
        {
            for field in fields.iter().rev() {
                if let Some(spec) = inspect_target_of(field, "fill", "")
                    && !spec.use_active
                {
                    return Some(spec);
                }
            }
        }
        if let Some(spec) = inspect_target_of(raw, &prev.action, &prev.key)
            && !spec.use_active
        {
            return Some(spec);
        }
    }
    None
}

fn use_effective_ref(ctx: &RefRecoveryContext, ref_id: &mut String) {
    let effective = ctx.effective_ref(ref_id);
    if effective != ref_id.as_str() {
        *ref_id = effective.to_owned();
    }
}

/// Rewrites sequence step refs to their uniquely recovered replacements so every step runs against the fresh snapshot
/// taken during approval and matches the nodes inspected and bound there.
fn apply_recovered_sequence_refs(command: &mut Value, recovery: Option<&RefRecoveryContext>) {
    let Some(ctx) = recovery.filter(|ctx| !ctx.replacements.is_empty()) else { return };
    let Some(steps) = command.get_mut("steps").and_then(Value::as_array_mut) else { return };
    for step in steps {
        if let Some(obj) = step.as_object_mut()
            && let Some(ref_id) = obj.get("ref").and_then(Value::as_str)
        {
            let effective = ctx.effective_ref(ref_id);
            if effective != ref_id {
                obj.insert("ref".to_owned(), Value::String(effective.to_owned()));
            }
        }
    }
}

/// Calls a read-only ref function on `source_ref`, recovering a stale ref once through `recovery` when the ref belongs
/// to the latest snapshot. A definitive recovery refusal (navigation, ambiguity, missing, blocking dialog) or cancel
/// surfaces as `Err(RunError)`; any other read failure returns `Ok(None)`.
#[allow(clippy::result_large_err, reason = "Keep the canonical structured browser failure and reply by value without boxing or changing this API")]
async fn call_ref_with_recovery(
    page: &PageCtx,
    mut recovery: Option<&mut RefRecoveryContext>,
    source_ref: &str,
    declaration: &str,
    with_expect: bool,
) -> Result<Option<Value>, RunError> {
    let run_once = |candidate: String| {
        let decl = declaration.to_owned();
        async move {
            let expect = with_expect.then(|| page.page_precondition());
            let ref_target = RefTarget { page_id: &page.page_id, snapshot_id: snapshot_of_ref(&candidate), ref_id: &candidate, expect: expect.as_ref() };
            match call_ref(page.host(), &ref_target, &decl, Vec::new(), page.token()).await {
                Ok(value) => {
                    if value.get("stale") == Some(&Value::Bool(true)) {
                        Err(HostCallError::Failed { message: stale_ref_message(&candidate) })
                    } else {
                        Ok(value)
                    }
                }
                Err(RefError::Host(err)) => Err(err),
                Err(RefError::Failed(message) | RefError::Refused { message, .. }) => Err(HostCallError::Failed { message }),
                Err(RefError::Tool(error)) => Err(HostCallError::Failed { message: error.message_for_model }),
            }
        }
    };
    let can_recover = recovery.as_ref().is_some_and(|ctx| ctx.source.as_ref().is_some_and(|set| set.get(source_ref).is_some()));
    if can_recover && let Some(ctx) = recovery.as_deref_mut() {
        return match with_ref_recovery(page.recovery_host(), ctx, source_ref, run_once).await {
            Ok(value) => Ok(Some(value)),
            Err(RecoveryFailure::Message(message)) => Err(RunError::Failed(message)),
            Err(RecoveryFailure::Host(HostCallError::Cancelled)) => Err(RunError::Cancelled(None)),
            Err(RecoveryFailure::Host(err @ HostCallError::DialogBlocking { .. })) => Err(err.into()),
            Err(RecoveryFailure::Host(_)) => Ok(None),
        };
    }
    let effective = recovery.as_ref().map_or(source_ref, |ctx| ctx.effective_ref(source_ref)).to_owned();
    match run_once(effective).await {
        Ok(value) => Ok(Some(value)),
        Err(HostCallError::Cancelled) => Err(RunError::Cancelled(None)),
        Err(err @ HostCallError::DialogBlocking { .. }) => Err(err.into()),
        Err(_) => Ok(None),
    }
}

struct RecoveringRefReader<'a> {
    page: &'a PageCtx,
    recovery: Option<&'a mut RefRecoveryContext>,
    error: Option<RunError>,
}

#[async_trait]
impl PaymentRefReader for RecoveringRefReader<'_> {
    async fn read_ref(&mut self, ref_id: &str, declaration: &str) -> RefPaymentRead {
        match call_ref_with_recovery(self.page, self.recovery.as_deref_mut(), ref_id, declaration, false).await {
            Ok(Some(value)) => RefPaymentRead::Value(value),
            Ok(None) => RefPaymentRead::Failed,
            Err(err) => {
                self.error = Some(err);
                RefPaymentRead::Abort
            }
        }
    }
}

#[allow(clippy::result_large_err, reason = "Keep the canonical structured browser failure and reply by value without boxing or changing this API")]
async fn probe_page_payment_recovering(
    page: &PageCtx,
    recovery: Option<&mut RefRecoveryContext>,
    targets: &[PaymentTarget],
    child_sessions: &[BrowserChildSession],
) -> Result<PaymentProbe, RunError> {
    let mut reader = RecoveringRefReader { page, recovery, error: None };
    match probe_page_payment_with(page.host(), &page.page_id, targets, child_sessions, page.token(), &mut reader).await {
        Some(probe) => Ok(probe),
        None => Err(reader.error.unwrap_or_else(|| ApprovalError::PaymentCheckFailed.into())),
    }
}

/// Inspects targets on the live page: ref-addressed targets run in their exact frame/realm via `call_ref` (same node
/// dispatch acts on, recovering stale refs when `recovery` is given); `use_active` targets inspect live focus across
/// frames; unresolved targets stay unresolved.
#[allow(clippy::result_large_err, reason = "Keep the canonical structured browser failure and reply by value without boxing or changing this API")]
async fn inspect_targets_on_page(
    page: &PageCtx,
    mut recovery: Option<&mut RefRecoveryContext>,
    targets: &[InspectTarget],
) -> Result<Vec<Option<StepDomFacts>>, RunError> {
    let mut out: Vec<Option<StepDomFacts>> = vec![None; targets.len()];
    let mut eval_targets: Vec<InspectTarget> = Vec::new();
    let mut eval_indices: Vec<usize> = Vec::new();
    let grounding = page.visual_grounding();
    let inspect_decl = approval_inspect_ref_function();
    for (idx, target) in targets.iter().enumerate() {
        if let Some(ref_id) = target.r#ref.as_deref() {
            let value = call_ref_with_recovery(page, recovery.as_deref_mut(), ref_id, &inspect_decl, true).await?;
            out[idx] = match value.and_then(parse_inspected_ref_value) {
                Some(dom) => Some(dom),
                None => Some(StepDomFacts { resolved: false, unresolved: true, ..StepDomFacts::default() }),
            };
        } else if target.use_active || target.point.is_some() || target.selector.is_some() {
            let mut spec = target.clone();
            if let Some(point) = spec.point {
                let (x, y) = scale_point(point.x, point.y, grounding.as_ref());
                spec.point = Some(InspectPoint { x, y });
            }
            eval_targets.push(spec);
            eval_indices.push(idx);
        } else {
            out[idx] = Some(StepDomFacts { resolved: false, unresolved: true, ..StepDomFacts::default() });
        }
    }
    if !eval_targets.is_empty() {
        let child_sessions = page.page_facts().child_sessions;
        let inspected = inspect_step_targets(page.host(), &page.page_id, &eval_targets, &child_sessions, page.token()).await;
        for (idx, slot) in eval_indices.into_iter().zip(inspected) {
            out[idx] = slot;
        }
    }
    Ok(out)
}

/// Enriches label/role/sensitivity from the snapshot ref table without claiming live-DOM proof (`resolved`/`non_secret`/opener).
fn enrich_from_ref_set(value: &Value, step: &mut StepFacts, refs: &RefSet) {
    let Some(ref_id) = value.get("ref").and_then(Value::as_str) else { return };
    let Some(fp) = refs.get(ref_id) else { return };
    if fp.sensitive {
        step.sensitive = true;
    }
    let dom = step.dom.get_or_insert_with(StepDomFacts::default);
    if dom.label.is_empty() && !fp.name.is_empty() {
        dom.label = fp.name.clone();
    }
    if dom.text.is_empty() && !fp.name.is_empty() {
        dom.text = fp.name.clone();
    }
    if dom.role.is_empty() && !fp.role.is_empty() {
        dom.role = fp.role.clone();
    }
    if fp.sensitive {
        dom.sensitive = true;
    }
}

fn step_is_inspect_candidate(step: &StepFacts) -> bool {
    step.submit
        || (step.action == "click" && !crate::approval::classify::is_right_click(step))
        || step.action == "upload"
        || (step.action == "press" && (is_enter_key(&step.key) || is_space_key(&step.key)))
        || (step.action == "type" && step.value.as_deref().is_some_and(has_newline))
}

fn should_inspect_dom(command: &Value, approval: &ApprovalCommand, confirmed: bool, has_snapshot: bool) -> bool {
    let has_candidate = confirmed || step_is_inspect_candidate(&approval.step) || approval.steps.iter().any(step_is_inspect_candidate);
    if !has_candidate {
        return false;
    }
    if has_snapshot {
        return true;
    }
    let needs_live_dom = |raw: &Value, step: &StepFacts| {
        if step.action == "press" && (is_enter_key(&step.key) || is_space_key(&step.key)) {
            return true;
        }
        if step.action == "type" && step.value.as_deref().is_some_and(has_newline) {
            return true;
        }
        raw.get("target").is_some_and(|t| !t.is_null())
            || raw.get("ref").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty())
            || (step.action == "click" && raw.get("x").and_then(Value::as_f64).is_some() && raw.get("y").and_then(Value::as_f64).is_some())
    };
    if needs_live_dom(command, &approval.step) {
        return true;
    }
    if let Some(steps) = command.get("steps").and_then(Value::as_array)
        && steps.iter().zip(approval.steps.iter()).any(|(raw, step)| needs_live_dom(raw, step))
    {
        return true;
    }
    if let Some(fields) = command.get("fields").and_then(Value::as_array)
        && fields.iter().zip(approval.fields.iter()).any(|(raw, field)| needs_live_dom(raw, field))
    {
        return true;
    }
    false
}

fn merge_inspected(prev: Option<StepDomFacts>, inspected: Option<StepDomFacts>) -> StepDomFacts {
    match (prev, inspected) {
        (Some(prev), Some(mut dom)) if dom.resolved => {
            if !prev.label.trim().is_empty() {
                dom.label = prev.label;
            }
            if dom.text.is_empty() {
                dom.text = prev.text;
            }
            if dom.role.is_empty() {
                dom.role = prev.role;
            }
            if prev.sensitive {
                dom.sensitive = true;
                dom.non_secret = false;
            }
            dom
        }
        (None, Some(dom)) if dom.resolved => dom,
        (Some(prev), Some(dom)) => StepDomFacts {
            resolved: false,
            unresolved: true,
            in_iframe: dom.in_iframe || prev.in_iframe,
            label: if prev.label.is_empty() { dom.label } else { prev.label },
            text: if prev.text.is_empty() { dom.text } else { prev.text },
            role: if prev.role.is_empty() { dom.role } else { prev.role },
            sensitive: prev.sensitive || dom.sensitive,
            non_secret: false,
            frame_focus: dom.frame_focus,
            ..StepDomFacts::default()
        },
        (Some(prev), None) => StepDomFacts {
            resolved: false,
            unresolved: true,
            in_iframe: prev.in_iframe,
            label: prev.label,
            text: prev.text,
            role: prev.role,
            sensitive: prev.sensitive,
            non_secret: false,
            ..StepDomFacts::default()
        },
        (None, Some(dom)) => StepDomFacts {
            resolved: false,
            unresolved: true,
            in_iframe: dom.in_iframe,
            label: dom.label,
            text: dom.text,
            role: dom.role,
            sensitive: dom.sensitive,
            non_secret: false,
            frame_focus: dom.frame_focus,
            ..StepDomFacts::default()
        },
        (None, None) => StepDomFacts { resolved: false, unresolved: true, ..StepDomFacts::default() },
    }
}

/// Judges a step on the control focused inside a frame of the page's own origin, instead of on the frame.
fn adopt_frame_focus(approval: &mut ApprovalCommand, bound: &mut BoundTargets) {
    for (key, index) in bound.element_keys.iter_mut().zip(&bound.step_indices) {
        let step = match index {
            Some(index) => &mut approval.steps[*index],
            None => &mut approval.step,
        };
        if let Some(focus) = step.dom.as_mut().and_then(|dom| dom.frame_focus.take()) {
            *key = focus.element_key.clone();
            step.sensitive |= focus.sensitive;
            step.dom = Some(*focus);
        }
    }
}

/// A fill or type that presses Enter (a typed text's last line break is one) after it wrote into a multi-line editor, into a field
/// beside one, or into a control that could not be read: what Enter sends is known once it is written.
fn submits_after_edit(command: &Value, approval: &ApprovalCommand) -> bool {
    let into_editor = |step: &StepFacts| {
        step.dom.as_ref().is_some_and(|dom| dom.is_multi_line_editor || !dom.resolved || (dom.is_single_line_field && dom.sent_text.is_some()))
    };
    let typed_enter = approval.step.action == "type" && approval.step.value.as_deref().and_then(before_last_line_break).is_some();
    (typed_enter || (approval.step.submit && matches!(approval.step.action.as_str(), "fill" | "type")))
        && !truthy(command.get("savedAccount"))
        && std::iter::once(&approval.step).chain(&approval.fields).any(into_editor)
}

/// The elements an approval binds: the inspected targets, the key each resolved to (empty when unresolved), the sequence step each
/// belongs to, and the sequence steps bound to the focus a preceding step left.
#[derive(Default)]
struct BoundTargets {
    targets: Vec<InspectTarget>,
    element_keys: Vec<String>,
    step_indices: Vec<Option<usize>>,
    focus_steps: HashSet<usize>,
}

impl Inner {
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured browser failure and reply by value without boxing or changing this API")]
    async fn bind_targets(
        &self,
        command: &Value,
        page: &PageCtx,
        approval: &mut ApprovalCommand,
        recovery: Option<&mut RefRecoveryContext>,
    ) -> Result<BoundTargets, RunError> {
        enum Slot {
            Top,
            Step(usize),
            Field(usize),
        }
        let mut bound = BoundTargets::default();
        let refs = page.latest_refs();
        if let Some(refs) = refs.as_ref() {
            enrich_from_ref_set(command, &mut approval.step, refs);
            if let Some(raw_steps) = command.get("steps").and_then(Value::as_array) {
                for (raw, step) in raw_steps.iter().zip(approval.steps.iter_mut()) {
                    enrich_from_ref_set(raw, step, refs);
                }
            }
            if let Some(raw_fields) = command.get("fields").and_then(Value::as_array) {
                for (raw, field) in raw_fields.iter().zip(approval.fields.iter_mut()) {
                    enrich_from_ref_set(raw, field, refs);
                }
            }
        }
        let confirmed = self.ports.approval_policy.confirms_action(&approval.step.action)
            || approval.steps.iter().any(|step| self.ports.approval_policy.confirms_action(&step.action));
        if !should_inspect_dom(command, approval, confirmed, refs.is_some()) {
            return Ok(bound);
        }
        let mut slots = Vec::new();
        let mut targets = Vec::new();
        if let Some(t) = inspect_target_of(command, &approval.step.action, &approval.step.key) {
            slots.push(Slot::Top);
            targets.push(t);
        } else if approval.step.action == "click" {
            approval.step.dom = Some(merge_inspected(approval.step.dom.take(), None));
        }
        if let Some(raw_steps) = command.get("steps").and_then(Value::as_array) {
            for idx in 0..raw_steps.len().min(approval.steps.len()) {
                let raw = &raw_steps[idx];
                let step_action = approval.steps[idx].action.clone();
                let step_key = approval.steps[idx].key.clone();
                let mut spec = inspect_target_of(raw, &step_action, &step_key);
                // A focus-acting step (Enter/Space after fills/clicks) in a sequence binds to the preceding focused target,
                // not to whatever happened to hold focus when the card was shown.
                if spec.as_ref().is_some_and(|s| s.use_active)
                    && let Some(prev_spec) = preceding_focus_target(raw_steps, &approval.steps, idx)
                {
                    spec = Some(prev_spec);
                    bound.focus_steps.insert(idx);
                }
                if let Some(t) = spec {
                    slots.push(Slot::Step(idx));
                    targets.push(t);
                } else if step_action == "click" {
                    approval.steps[idx].dom = Some(merge_inspected(approval.steps[idx].dom.take(), None));
                }
            }
        }
        if let Some(raw_fields) = command.get("fields").and_then(Value::as_array) {
            for (idx, (raw, field)) in raw_fields.iter().zip(approval.fields.iter()).enumerate() {
                if let Some(t) = inspect_target_of(raw, &field.action, &field.key) {
                    slots.push(Slot::Field(idx));
                    targets.push(t);
                }
            }
        }
        if targets.is_empty() {
            return Ok(bound);
        }
        let inspected = inspect_targets_on_page(page, recovery, &targets).await?;
        bound.targets = targets;
        for (slot, dom) in slots.into_iter().zip(inspected) {
            let step_idx = match slot {
                Slot::Step(idx) => Some(idx),
                Slot::Top | Slot::Field(_) => None,
            };
            let target_step = match slot {
                Slot::Top => &mut approval.step,
                Slot::Step(idx) => &mut approval.steps[idx],
                Slot::Field(idx) => &mut approval.fields[idx],
            };
            let merged = merge_inspected(target_step.dom.take(), dom);
            bound.step_indices.push(step_idx);
            bound.element_keys.push(if merged.resolved { merged.element_key.clone() } else { String::new() });
            if merged.sensitive {
                target_step.sensitive = true;
            }
            target_step.dom = Some(merged);
        }
        Ok(bound)
    }

    /// Verifies that an already-approved sequence step still resolves to the exact bound element and has not
    /// escalated to payment right before dispatch, and answers the key its dispatch checks. A step whose target was
    /// not resolved when the person was asked (an empty key) binds no node: it was shown by what the command names.
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured browser failure and reply by value without boxing or changing this API")]
    pub(super) async fn verify_approved_step_binding(
        &self,
        command: &Value,
        page: &PageCtx,
        expected_key: &str,
        focus_bound: bool,
        approved_payment: Option<bool>,
    ) -> Result<Option<String>, RunError> {
        let action = mixdog_js::js_to_lowercase(mixdog_js::js_trim(command.get("action").and_then(Value::as_str).unwrap_or_default()));
        let key = mixdog_js::js_trim(command.get("key").and_then(Value::as_str).unwrap_or_default());
        let mut live_dom: Option<StepDomFacts> = None;
        if !focus_bound && !expected_key.is_empty() {
            let Some(target) = inspect_target_of(command, &action, key) else {
                return Err(ApprovalError::TargetChanged.into());
            };
            let inspected = inspect_targets_on_page(page, None, &[target]).await?;
            let dom = inspected.into_iter().next().flatten();
            let current = element_key(dom.as_ref());
            if current != expected_key {
                return Err(ApprovalError::TargetChanged.into());
            }
            live_dom = dom;
        } else if !focus_bound && let Some(target) = inspect_target_of(command, &action, key) {
            // The step named a control that did not exist when the person was asked: it is read now, for the payment check below.
            live_dom = inspect_targets_on_page(page, None, &[target]).await?.into_iter().next().flatten();
        }
        if approved_payment == Some(false) {
            let mut step = step_facts(command, "");
            step.dom = live_dom;
            if step_probes_payment(&step) {
                let grounding = page.visual_grounding();
                let mut targets = if focus_bound {
                    vec![PaymentTarget::Focused { implicit_submit: step_is_implicit_submit(command, &action, key, step.submit) }]
                } else {
                    payment_targets_for_single(command, &step, grounding.as_ref())
                };
                // About to be dispatched with nothing to read: the check cannot clear it.
                if targets.is_empty() {
                    targets.push(PaymentTarget::Unresolved);
                }
                let child_sessions = page.page_facts().child_sessions;
                let probe = probe_page_payment(page.host(), &page.page_id, &targets, &child_sessions, page.token()).await;
                if probe.payment {
                    return Err(ApprovalError::TargetChanged.into());
                }
                if probe.failed {
                    return Err(ApprovalError::PaymentCheckFailed.into());
                }
            }
        }
        Ok(Some(expected_key.to_owned()).filter(|key| !key.is_empty()))
    }

    /// Asks the person about a step that asks (a submit, a post, an upload, payment floor, or one the operator listed), and binds
    /// what they approved to what is dispatched: the document, the URL, the command, every inspected element, payment state, and an
    /// upload's files and receiving frame must be the same after the answer.
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured browser failure and reply by value without boxing or changing this API")]
    pub(super) async fn approve(
        &self,
        thread: &ThreadId,
        command: &mut Value,
        page: Option<&PageCtx>,
        mut recovery: Option<&mut RefRecoveryContext>,
        cancel: &CancelView,
        user_wait: &UserWait,
    ) -> Result<Option<Binding>, RunError> {
        let session = thread.as_str();
        let identity = page.map_or_else(|| session.to_owned(), |page| page.page_facts().document_id);
        let mut approval = approval_command(thread, command, &identity);

        // Enforce deny/invalid policy before touching the page.
        plan(&self.ports.approval_policy, &approval)?;

        let mut bound = match page {
            Some(page) => self.bind_targets(command, page, &mut approval, recovery.as_deref_mut()).await?,
            None => BoundTargets::default(),
        };

        let is_sequence = approval.step.action == "sequence" && !approval.steps.is_empty();
        let Some(mut asked) = plan(&self.ports.approval_policy, &approval)? else {
            if is_sequence {
                apply_recovered_sequence_refs(command, recovery.as_deref());
            }
            return Ok(None);
        };
        approval.attended_chat = page.is_some() && !approval.unattended && self.ports.approvals.attended_chat(thread).await;
        if approval.attended_chat {
            adopt_frame_focus(&mut approval, &mut bound);
            approval.step.posts_text = sends_text(&approval.step);
            // What the session filled as a secret is not shown, whichever step wrote it.
            if let Some(sent) = approval.step.dom.as_mut().and_then(|dom| dom.sent_text.as_mut()) {
                let secret = |value: &str| self.ports.secrets.holds(session, value);
                sent.masked |= secret(&sent.text);
                for field in &mut sent.fields {
                    field.masked |= secret(&field.value);
                }
            }
            asked = plan(&self.ports.approval_policy, &approval)?.unwrap_or(asked);
        }
        let grounding = page.and_then(|page| page.visual_grounding());

        // Probe payment per step in a sequence so each independently actionable payment step is its own occurrence
        // and its own card, and each step's binding records whether that specific step was approved as payment.
        let mut step_probes: Vec<PaymentProbe> = Vec::new();
        let mut step_payment_targets: Vec<Vec<PaymentTarget>> = Vec::new();
        let mut single_payment_targets: Vec<PaymentTarget> = Vec::new();
        let mut single_probe = PaymentProbe::default();

        if asked.probes_payment() {
            if is_sequence {
                let raw_steps = command.get("steps").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
                let child_sessions = page.map(|p| p.page_facts().child_sessions).unwrap_or_default();
                for idx in 0..approval.steps.len() {
                    let targets = payment_targets_for_sequence_step(raw_steps, &approval.steps, idx, grounding.as_ref());
                    let probe = match page {
                        Some(page) if !targets.is_empty() => probe_page_payment_recovering(page, recovery.as_deref_mut(), &targets, &child_sessions).await?,
                        None if !targets.is_empty() => PaymentProbe { payment: false, failed: true },
                        _ => PaymentProbe::default(),
                    };
                    step_payment_targets.push(targets);
                    step_probes.push(probe);
                }
            } else {
                single_payment_targets = payment_targets_for_single(command, &approval.step, grounding.as_ref());
                single_probe = match page {
                    Some(page) if !single_payment_targets.is_empty() => {
                        let child_sessions = page.page_facts().child_sessions;
                        probe_page_payment_recovering(page, recovery.as_deref_mut(), &single_payment_targets, &child_sessions).await?
                    }
                    None if !single_payment_targets.is_empty() => PaymentProbe { payment: false, failed: true },
                    _ => PaymentProbe::default(),
                };
            }
        }

        let step_payment_at = |idx: usize| -> bool { step_probes.get(idx).is_some_and(|probe| probe.payment) };
        let payment_indices: Vec<usize> = (0..approval.steps.len()).filter(|&idx| step_payment_at(idx)).collect();
        let split_sequence = is_sequence && payment_indices.len() > 1;
        let cover_end = if split_sequence { payment_indices[0] } else { approval.steps.len().saturating_sub(1) };

        if is_sequence {
            for (idx, (step, probe)) in approval.steps.iter().zip(step_probes.iter()).enumerate() {
                if idx <= cover_end && step_probes_payment(step) && probe.failed && !probe.payment {
                    return Err(ApprovalError::PaymentCheckFailed.into());
                }
            }
        } else if asked.probes_payment() && single_probe.failed && !single_probe.payment {
            return Err(ApprovalError::PaymentCheckFailed.into());
        }

        let payment = if is_sequence { !payment_indices.is_empty() } else { single_probe.payment };
        if is_sequence {
            apply_recovered_sequence_refs(command, recovery.as_deref());
        }
        if approval.attended_chat {
            let confirms = |step: &StepFacts| self.ports.approval_policy.confirms_action(&step.action);
            let mut deferred = false;
            if is_sequence {
                for (idx, step) in approval.steps.iter_mut().enumerate() {
                    if step_kind(step).is_some() && !step_payment_at(idx) && !confirms(step) {
                        step.asked_at_dispatch = true;
                        deferred = true;
                    }
                }
            } else if !payment && !confirms(&approval.step) && submits_after_edit(command, &approval) {
                command[ASK_BEFORE_ENTER] = Value::Bool(true);
                approval.step.asked_at_dispatch = true;
                deferred = true;
            }
            if deferred {
                let Some(left) = plan(&self.ports.approval_policy, &approval)? else { return Ok(None) };
                asked = left;
            }
        }
        if !asked.needs_ask(payment) {
            return Ok(None);
        }

        let (card_approval, card_plan, mut card_bound_targets, card_bound_keys, mut card_payment_targets) = if split_sequence {
            let mut sliced = approval.clone();
            sliced.steps.truncate(cover_end + 1);
            let sliced_plan = plan(&self.ports.approval_policy, &sliced)?.unwrap_or(asked);
            let mut targets_kept = Vec::new();
            let mut keys_kept = Vec::new();
            for ((target, key), step_idx) in bound.targets.into_iter().zip(bound.element_keys).zip(bound.step_indices) {
                if step_idx.is_none_or(|idx| idx <= cover_end) {
                    targets_kept.push(target);
                    keys_kept.push(key);
                }
            }
            let pay_targets: Vec<PaymentTarget> = step_payment_targets.into_iter().take(cover_end + 1).flatten().collect();
            (sliced, sliced_plan, targets_kept, keys_kept, pay_targets)
        } else {
            let pay_targets = if is_sequence { step_payment_targets.into_iter().flatten().collect() } else { single_payment_targets };
            (approval.clone(), asked, bound.targets, bound.element_keys, pay_targets)
        };
        if let Some(ctx) = recovery.as_deref() {
            for target in &mut card_bound_targets {
                if let Some(ref_id) = target.r#ref.as_mut() {
                    use_effective_ref(ctx, ref_id);
                }
            }
            for target in &mut card_payment_targets {
                if let PaymentTarget::Ref { ref_id, .. } = target {
                    use_effective_ref(ctx, ref_id);
                }
            }
        }

        let mut files = Vec::new();
        let mut receiver = upload::Receiver::default();
        if card_plan.is_upload() {
            files = resolve_upload_files(&*self.ports.files, &card_approval.paths).await?;
            // What is dispatched is exactly what was approved: the canonical files.
            command["paths"] = Value::Array(files.iter().map(|file| Value::String(file.realpath.to_string_lossy().into_owned())).collect());
            if let Some(page) = page {
                receiver = page.upload_receiver(command).await?;
            }
        }
        let (url, document_id, page_title, favicon, page_id, page_background, child_sessions) = match page {
            Some(page) => {
                let facts = page.page_facts();
                (facts.url, facts.document_id, facts.title, facts.favicon, page.page_id.clone(), facts.background, facts.child_sessions)
            }
            None => (String::new(), session.to_owned(), String::new(), None, String::new(), false, Vec::new()),
        };
        let command_json = command.to_string();
        let ask: BrowserApprovalAsk = classify(
            &card_plan,
            &card_approval,
            TargetFacts {
                url,
                document_id,
                page_title,
                favicon,
                page_id,
                page_background,
                child_sessions,
                command_json: command_json.clone(),
                files,
                receiver_url: receiver.url,
                receiver_key: receiver.key,
                payment,
                element_keys: card_bound_keys,
            },
        );
        let binding = ask.binding.clone();
        // The command's clock stands still while the person is asked: the time they take is not the page's slowness.
        let waiting = user_wait.begin();
        let answered = Scope::new().cancel(cancel.token()).run(self.ports.approvals.ask(ask.prompt)).await;
        drop(waiting);
        let answer: ApprovalAnswer = match answered {
            Scoped::Done(answer) => answer.map_err(RunError::Tool)?,
            Scoped::Cancelled | Scoped::DeadlineExceeded => return Err(RunError::Cancelled(cancel.reason())),
        };
        let current: &Value = command;
        match page {
            Some(page) => {
                verify(
                    &binding,
                    &answer,
                    &command_json,
                    &PageRebind {
                        page,
                        command: current,
                        inspect_targets: &card_bound_targets,
                        payment_targets: card_plan.probes_payment().then_some(&card_payment_targets),
                    },
                    &*self.ports.files,
                    cancel.token(),
                )
                .await?
            }
            None => verify(&binding, &answer, &command_json, &SessionRebind { identity }, &*self.ports.files, cancel.token()).await?,
        };
        if is_sequence {
            let covered: Vec<Value> = approval
                .steps
                .iter()
                .enumerate()
                .map(|(idx, step)| {
                    if idx > cover_end {
                        return Value::Null;
                    }
                    let step_payment = step_payment_at(idx);
                    if step_kind(step).is_some() || (step_payment && step_probes_payment(step)) || self.ports.approval_policy.confirms_action(&step.action) {
                        let key = step.dom.as_ref().filter(|dom| dom.resolved).map(|dom| dom.element_key.clone()).unwrap_or_default();
                        let mut obj = serde_json::Map::new();
                        obj.insert("key".to_owned(), Value::String(key));
                        if bound.focus_steps.contains(&idx) {
                            obj.insert("focusBound".to_owned(), Value::Bool(true));
                        }
                        obj.insert("payment".to_owned(), Value::Bool(step_payment));
                        Value::Object(obj)
                    } else {
                        Value::Null
                    }
                })
                .collect();
            if let Some(obj) = command.as_object_mut() {
                obj.insert("_approvedSequenceSteps".to_owned(), Value::Array(covered));
            }
        }
        Ok(Some(binding))
    }
}

/// What an approval is bound to read again: the page's document and URL, its inspected target elements, payment state,
/// and for uploads the frame that would receive the files.
struct PageRebind<'a> {
    page: &'a PageCtx,
    command: &'a Value,
    inspect_targets: &'a [InspectTarget],
    payment_targets: Option<&'a [PaymentTarget]>,
}

#[async_trait]
impl Rebind for PageRebind<'_> {
    fn target(&self) -> ObservedTarget {
        let facts = self.page.page_facts();
        ObservedTarget { url: facts.url, document_id: facts.document_id }
    }

    async fn receiver_key(&self) -> String {
        self.page.upload_receiver(self.command).await.map(|receiver| receiver.key).unwrap_or_default()
    }

    async fn element_keys(&self) -> Vec<String> {
        if self.inspect_targets.is_empty() {
            return Vec::new();
        }
        let Ok(inspected) = inspect_targets_on_page(self.page, None, self.inspect_targets).await else {
            return Vec::new();
        };
        inspected.iter().map(|slot| element_key(slot.as_ref()).to_owned()).collect()
    }

    async fn sent_text_key(&self) -> String {
        let Some(target) = self.inspect_targets.first() else { return String::new() };
        let inspected = inspect_targets_on_page(self.page, None, std::slice::from_ref(target)).await.unwrap_or_default();
        sent_text_key(inspected.first().and_then(Option::as_ref))
    }

    async fn payment_probe(&self) -> Option<PaymentProbe> {
        let targets = self.payment_targets?;
        let child_sessions = self.page.page_facts().child_sessions;
        Some(probe_page_payment(self.page.host(), &self.page.page_id, targets, &child_sessions, self.page.token()).await)
    }
}

/// A step of the session itself: the identity is the session, there is no page to read again.
struct SessionRebind {
    identity: String,
}

#[async_trait]
impl Rebind for SessionRebind {
    fn target(&self) -> ObservedTarget {
        ObservedTarget { url: String::new(), document_id: self.identity.clone() }
    }

    async fn receiver_key(&self) -> String {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_named_by_role_is_read_at_its_dispatch_and_enter_after_a_point_click_reads_the_focus() {
        let named = serde_json::json!({"action": "click", "target": {"name": "Next", "role": "button"}});
        assert_eq!(payment_target_of(&named, "click", "", false, None), None);

        let raw = [
            serde_json::json!({"action": "click", "x": 100, "y": 40}),
            serde_json::json!({"action": "type", "text": "shoes"}),
            serde_json::json!({"action": "press", "key": "Enter"}),
        ];
        let facts: Vec<StepFacts> = raw.iter().map(|step| step_facts(step, "")).collect();
        assert_eq!(payment_targets_for_sequence_step(&raw, &facts, 2, None), vec![PaymentTarget::Focused { implicit_submit: true }]);
    }

    #[test]
    fn merge_inspected_keeps_known_good_snapshot_label() {
        let prev = StepDomFacts { label: "Close".into(), text: "Close".into(), role: "button".into(), ..StepDomFacts::default() };
        let live = StepDomFacts {
            resolved: true,
            label: "internal_btn_name".into(),
            text: "Publish".into(),
            role: "button".into(),
            is_button_like: true,
            ..StepDomFacts::default()
        };
        let merged = merge_inspected(Some(prev), Some(live));
        assert_eq!(merged.label, "Close", "known-good snapshot label must not be overridden");
        assert_eq!(merged.text, "Publish", "live DOM text stays available for submit/post checks");

        let empty_prev = StepDomFacts { label: String::new(), ..StepDomFacts::default() };
        let live_named = StepDomFacts { resolved: true, label: "Continue".into(), ..StepDomFacts::default() };
        assert_eq!(merge_inspected(Some(empty_prev), Some(live_named)).label, "Continue");
    }

    #[test]
    fn merge_inspected_preserves_snapshot_name_on_failed_live_inspection() {
        let prev = StepDomFacts { label: "Send".into(), text: "Send".into(), role: "button".into(), ..StepDomFacts::default() };
        let failed = StepDomFacts { resolved: false, unresolved: true, ..StepDomFacts::default() };
        let merged = merge_inspected(Some(prev.clone()), Some(failed));
        assert!(!merged.resolved && merged.unresolved);
        assert_eq!(merged.label, "Send");
        assert_eq!(merged.text, "Send");
        assert_eq!(merged.role, "button");

        // Also when enriched facts arrive on the inspected side without prev (matching TS mergeInspected).
        let enriched_failed =
            StepDomFacts { resolved: false, unresolved: true, label: "Send".into(), text: "Send".into(), role: "button".into(), ..StepDomFacts::default() };
        let merged_no_prev = merge_inspected(None, Some(enriched_failed));
        assert_eq!(merged_no_prev.label, "Send");
        assert_eq!(merged_no_prev.text, "Send");
        assert_eq!(
            step_kind(&StepFacts { action: "click".into(), dom: Some(merged_no_prev), ..StepFacts::default() }),
            Some(mixdog_app_protocol_host::v2::browser_engine::BrowserApprovalRememberKind::Post)
        );
    }
}
