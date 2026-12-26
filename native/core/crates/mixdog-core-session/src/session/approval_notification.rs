//! A phone notification's Allow / Deny on an approval (`thread/approval/answerNotification`, Node's
//! `answerApprovalNotification`, `remote-session-methods.ts:200-215` at b6f10295a).
//!
//! The rule is the core's, whatever the phone offered: Deny answers as the card's 거절 (`{approved: false}`); Allow answers
//! once with the very decision this PC's card sends for its 한 번만 허용, and only for the approval the thread shows now where
//! that card allows it with a bare Enter (`shared/approval-enter-rule.ts` `approvalAllowOnceDecision`, read by
//! `push-notifier.ts` `approvalAllowDecision`); any other Allow (a payment, a permanent delete, an effect read from a command alone, an Office rollback or discard,
//! a connector widening, an always-only permission, a sign-in, a takeover, a secret, a question) is not taken and answers
//! `open`. The answer goes through the thread's one decision path, stamped with the answering connection's device.

use mixdog_ai::service::admin_route::truthy;
use mixdog_app_protocol::v2::approval::ApprovalNotificationAction;
use mixdog_app_protocol::v2::approval::ApprovalNotificationOutcome;
use mixdog_app_protocol::v2::approval::ThreadApprovalAnswerNotificationParams;
use mixdog_app_protocol::v2::approval::ThreadApprovalAnswerNotificationResponse;
use mixdog_app_protocol::v2::approval::ThreadApprovalAnswerParams;
use mixdog_app_protocol::v2::approval::ThreadApprovalAnswerResponse;
use mixdog_core_api::CoreError;
use mixdog_core_api::Reply;
use mixdog_core_api::call::Caller;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::ServerRequestId;
use mixdog_core_api::thread::Decision;
use mixdog_js::js_trim;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use mixdog_core_api::domain::approval::ApprovalKind;
use mixdog_core_api::domain::approval::ApprovalRequest;
use mixdog_protocol::Origin;

use super::SessionDirectory;
use super::room_approval::effect_unverified;
use super::room_approval::tool_approval;

/// `requiredString(id, 'approval id', 1_024)`.
const APPROVAL_ID_UNITS: usize = 1_024;
const ONCE_KINDS: [&str; 5] = ["allow_once", "once", "allow_session", "session", "allow_scoped"];

/// `recordOf`: an object (never an array).
fn record(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

/// `String(value || fallback)`.
fn or_text(value: Option<&Value>, fallback: &str) -> String {
    match value {
        Some(value) if truthy(Some(value)) => mixdog_js::value_to_string(value),
        _ => fallback.to_owned(),
    }
}

/// `permissionChoices(permissionScopesOf(request)).once?.id`: the narrowest once-type option, by kind (a scope without one
/// is read by its id), ties to the option listed first.
fn once_scope(request: &Map<String, Value>) -> Option<String> {
    let scopes = record(request.get("permission")).and_then(|permission| permission.get("scopes")).and_then(Value::as_array);
    let list: Vec<(String, String)> = scopes
        .into_iter()
        .flatten()
        .filter_map(|scope| record(Some(scope)))
        .filter(|scope| truthy(scope.get("id")))
        .map(|scope| {
            let kind = match scope.get("kind") {
                Some(kind) if truthy(Some(kind)) => mixdog_js::value_to_string(kind),
                _ => mixdog_js::value_to_string(&scope["id"]),
            };
            (mixdog_js::value_to_string(&scope["id"]), kind.to_lowercase())
        })
        .collect();
    ONCE_KINDS.iter().find_map(|once| list.iter().find(|(_, kind)| kind == once).map(|(id, _)| id.clone()))
}

/// `approvalAllowIsPointerOnly`: a payment, a permanent delete, an Office rollback or recovery discard, a connector widening.
fn pointer_only(request: &Map<String, Value>) -> bool {
    if request.get("kind").and_then(Value::as_str) == Some("connector") {
        return true;
    }
    let category = if request.get("kind").and_then(Value::as_str) == Some("outbound") {
        or_text(record(request.get("outbound")).and_then(|outbound| outbound.get("category")), "")
    } else {
        String::new()
    };
    if category == "payment" || category == "delete" {
        return true;
    }
    let action = or_text(record(request.get("args")).and_then(|args| args.get("action")), "").to_lowercase();
    or_text(request.get("name"), "").to_lowercase() == "office" && (action == "rollback" || action == "discard")
}

/// `approvalAllowOnceDecision(approval)`: what the card's 한 번만 허용 sends for the approval as the thread shows it (Node's
/// `state.toolApproval`); `None` where a bare Enter does not allow it once.
pub fn allow_once_decision(approval: &Value) -> Option<Value> {
    let request = record(Some(approval))?;
    if pointer_only(request) || effect_unverified(request) {
        return None;
    }
    let kind = or_text(request.get("kind"), "approval");
    if kind == "permission" {
        return once_scope(request).map(|scope| json!({ "approved": true, "scope": scope }));
    }
    if kind != "approval" && kind != "outbound" {
        return None;
    }
    if kind == "approval" && request.get("lastingOnly") == Some(&Value::Bool(true)) {
        return None;
    }
    let action = or_text(record(request.get("args")).and_then(|args| args.get("action")), "").to_lowercase();
    if or_text(request.get("name"), "").to_lowercase() == "office" && action == "commit" {
        return Some(json!({ "approved": true, "response": "approve" }));
    }
    Some(json!({ "approved": true }))
}

/// `answer.approved && answer.response === undefined`.
fn bare_allow(result: &Value) -> bool {
    result.get("approved") == Some(&Value::Bool(true)) && result.get("response").is_none_or(Value::is_null)
}

/// Node's remote `resolveToolApprovalForSession` (remote-session-methods.ts:168-183): a bare Allow (`approved` with no `response`) from a
/// device over the relay, for the approval the thread shows now where only a click on its card may allow it (push-notifier.ts
/// `approvalPointerOnly`), is not taken. Checked where every answer is decided (the actor's `Ctl::Decide`), whichever route it came
/// by. An older client's card has no other Allow for a category it does not know, so an unverified effect is not refused here.
/// Remote is the transport the answer was admitted by (`Decision.origin`): the relay. This PC's connections and an SSH tunnel's
/// (a TUI on this PC reached over SSH, which Node served through its local path) answer unchecked, as Node's IPC path does.
pub(super) fn refuses_remote_allow(origin: Origin, shown: Option<&ApprovalRequest>, request: &ServerRequestId, result: &Value) -> bool {
    if origin != Origin::Relay || result.get("approved") != Some(&Value::Bool(true)) {
        return false;
    }
    let Some(shown) = shown.filter(|shown| shown.id.0.to_string() == request.0) else { return false };
    if shown.ask.kind == ApprovalKind::Browser {
        return false;
    }
    let card = tool_approval(shown);
    let Some(card_obj) = record(Some(&card)) else { return false };
    if card_obj.get("kind").and_then(Value::as_str) == Some("approval") && card_obj.get("lastingOnly") == Some(&Value::Bool(true)) {
        return result.get("remember").and_then(Value::as_str) != Some("always");
    }
    bare_allow(result) && pointer_only(card_obj)
}

fn reply(outcome: ApprovalNotificationOutcome) -> Result<Reply, CoreError> {
    Ok(Reply::Value(serde_json::to_value(ThreadApprovalAnswerNotificationResponse { outcome }).expect("protocol types serialize")))
}

/// The params of an approval answer, its trimmed approval id and the answering connection.
fn answer_request<P: serde::de::DeserializeOwned>(req: &CoreRequest, approval_id: impl FnOnce(&P) -> &str) -> Result<(P, String, ConnectionId), CoreError> {
    let params: P =
        serde_json::from_value(req.params.clone()).map_err(|error| CoreError::InvalidParams { path: "params".into(), expected: error.to_string().into() })?;
    let id = js_trim(approval_id(&params)).to_owned();
    if id.is_empty() || mixdog_js::utf16_len(&id) > APPROVAL_ID_UNITS {
        return Err(mixdog_core_base::support::failed("approval", "approval id is invalid."));
    }
    let Caller::Connection(connection) = req.ctx.caller else {
        return Err(CoreError::InvalidParams { path: "caller".into(), expected: "a client connection".into() });
    };
    Ok((params, id, connection))
}

impl SessionDirectory {
    /// `thread/approval/answerNotification`. A thread that is not loaded shows no approval: Allow is `open`, Deny `settled`.
    pub(super) async fn answer_approval_notification(&self, req: &CoreRequest) -> Result<Reply, CoreError> {
        let (params, id, connection) = answer_request(req, |params: &ThreadApprovalAnswerNotificationParams| params.approval_id.as_str())?;
        let handle = self.handle(&params.thread_id);
        // The phone names the approval by the id its card shows (`room_approval::card_id`).
        let shown = handle
            .as_ref()
            .and_then(|handle| handle.cell.shown_approval.load_full())
            .filter(|request| super::room_approval::card_id(&request.id.0.to_string()) == id);
        if req.ctx.origin == Origin::Relay && shown.as_ref().is_some_and(|request| request.ask.kind == ApprovalKind::Browser) {
            return reply(ApprovalNotificationOutcome::Open);
        }
        let decision = match params.action {
            ApprovalNotificationAction::Allow => shown.as_ref().and_then(|request| allow_once_decision(&tool_approval(request))),
            ApprovalNotificationAction::Deny => Some(json!({ "approved": false })),
        };
        let Some(decision) = decision else { return reply(ApprovalNotificationOutcome::Open) };
        let (Some(handle), Some(shown)) = (handle, shown) else { return reply(ApprovalNotificationOutcome::Settled) };
        let device = handle.deps.devices.describe(connection);
        // Answered once the session took it: a decision another connection got in first is `settled`, as Node's `accepted` false
        // (remote-session-methods.ts:207-214).
        let accepted = handle
            .decide_arbitrated(Decision {
                request: ServerRequestId(shown.id.0.to_string()),
                connection,
                device: device.device,
                connection_kind: device.kind,
                origin: req.ctx.origin,
                result: decision,
            })
            .await?;
        reply(if accepted { ApprovalNotificationOutcome::Answered } else { ApprovalNotificationOutcome::Settled })
    }

    /// `thread/approval/answer` (Node's `resolveToolApprovalForSession`, session-host-lifecycle.ts:1086): a card's decision, answered
    /// once the thread took it, or the answer to a question copied to the thread, taken to the session that asked. `accepted` false
    /// for a thread that is not loaded, an approval it does not wait on, or one another decision resolved first.
    pub(super) async fn answer_approval(&self, req: &CoreRequest) -> Result<Reply, CoreError> {
        let (params, id, connection) = answer_request(req, |params: &ThreadApprovalAnswerParams| params.approval_id.as_str())?;
        // An answer that stored a standing grant (`remember` agent/always) tells every client its permissions changed
        // (approval-grant-change.ts): `notifySettingsChanged('permissions')`, issued once the host accepted it and reaching clients
        // after the answer (the reply is queued first, as Node's later-turn operation).
        let remembered = matches!(params.result.get("remember").and_then(Value::as_str), Some("agent" | "always"));
        if let Some(answer) = self.deps().runtime_hooks.handed_question(&params.thread_id, &id) {
            let device = self.deps().devices.describe(connection);
            let decision = Decision {
                request: ServerRequestId(id),
                connection,
                device: device.device,
                connection_kind: device.kind,
                origin: req.ctx.origin,
                result: params.result,
            };
            let accepted = answer(decision).await?;
            return Ok(Reply::Value(serde_json::to_value(ThreadApprovalAnswerResponse { accepted }).expect("protocol types serialize")));
        }
        let accepted = match self.handle(&params.thread_id) {
            None => false,
            Some(handle) => {
                let device = handle.deps.devices.describe(connection);
                let accepted = handle
                    .decide_arbitrated(Decision {
                        request: ServerRequestId(id.to_owned()),
                        connection,
                        device: device.device,
                        connection_kind: device.kind,
                        origin: req.ctx.origin,
                        result: params.result,
                    })
                    .await?;
                if accepted && remembered {
                    let announce = handle.deps.settings_changed.clone();
                    let answered = req.ctx.after_answer.hold();
                    drop(mixdog_rt::spawn("permissions-changed", mixdog_rt::TaskClass::Work, async move {
                        answered.cancelled().await;
                        announce("permissions");
                    }));
                }
                accepted
            }
        };
        Ok(Reply::Value(serde_json::to_value(ThreadApprovalAnswerResponse { accepted }).expect("protocol types serialize")))
    }
}

#[cfg(test)]
#[path = "approval_notification_rule_tests.rs"]
mod rule_tests;
