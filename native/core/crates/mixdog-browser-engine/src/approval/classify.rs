//! The flow of a step that may ask: [`plan`] (the operator's policy and the command say whether it asks or needs payment
//! probing), then the caller reads what the plan names (upload files through `binding::resolve_upload_files`, the receiving
//! frame, and whether the step commits payment details when [`AskPlan::probes_payment`]), checks [`AskPlan::needs_ask`], then
//! [`classify`] makes the ask and its [`Binding`]; after the answer `binding::verify` is the precondition of the dispatch.

use std::fmt;
use std::sync::LazyLock;

use mixdog_app_protocol_host::v2::browser_engine::BrowserApprovalBox;
use mixdog_app_protocol_host::v2::browser_engine::BrowserApprovalFile;
use mixdog_app_protocol_host::v2::browser_engine::BrowserApprovalFormField;
use mixdog_app_protocol_host::v2::browser_engine::BrowserApprovalRememberKind as Remember;
use mixdog_browser_policy::redaction::redact_browser_text;
use mixdog_browser_policy::suffix::registrable_domain;
use mixdog_js::JsRegex;
use mixdog_js::js_to_lowercase;
use mixdog_js::js_trim;
use mixdog_protocol::ThreadId;

use super::approval_rules;
use super::binding::command_hash;
use crate::types::ApprovalFallbackKind;
use crate::types::ApprovalStepSummary;
use crate::types::ApprovalStepVerb;
use crate::types::ApprovalViewport;
use crate::types::Binding;
use crate::types::BoundFile;
use crate::types::BrowserApprovalAsk;
use crate::types::BrowserApprovalKind;
use crate::types::BrowserApprovalPrompt;
use crate::types::InspectedFormField;
use crate::types::SubmitRisk;

/// Accessible names of non-native controls that send or publish (word match, any case; `\b` is ASCII-only as in V8).
/// Conservative: includes `reply` and `comment`; nothing about the control exempts a send word.
static POST_CONTROL_NAME: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(&approval_rules().post_control_name, "i"));

/// Publishing/posting words that classify even a native form submit control (`<button type="submit">Post comment</button>`)
/// as `Post` rather than an ordinary form `Submit`.
static SUBMIT_POST_CONTROL_NAME: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\b(?:post|publish|tweet|reply|comment)\b", "i"));

/// Field labels/names that hold secrets whose entered values must be masked in step descriptions and details.
static SENSITIVE_FIELD_NAME: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(&approval_rules().sensitive_field_name, "i"));

/// Standalone payment-card number shape (13-19 digits, optionally grouped with spaces/dashes) whose value must always be masked.
static CARD_NUMBER_VALUE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(&approval_rules().card_number_value, ""));

/// Internal snapshot ref or document id shapes that must never appear in user-visible step text.
static INTERNAL_REF_PATTERN: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^(?:p\d+-s\d+-[a-z]\d+|s\d+-[a-z]\d+|p\d+:\d+|[er]\d+)$", "i"));

/// Human-readable attribute values embedded in a CSS selector (e.g. `input[placeholder='Add Tag…']`). Never reads `value`.
static SELECTOR_HUMAN_ATTR: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r#"\[\s*(?:aria-label|placeholder|title|name|alt)\s*=\s*(?:"([^"]+)"|'([^']+)'|([^\]\s]+))\s*\]"#, "i"));

/// CSS attribute selector targeting `value` (must be masked in raw details so locators never echo values).
static SELECTOR_VALUE_ATTR: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(&approval_rules().selector_value_attr, "gi"));

const MASKED_VALUE: &str = "••••";
const MAX_STEP_VALUE_CHARS: usize = 80;
const BROWSER_SITE_LIMIT: usize = 180;

/// Why a step is refused or fails closed before or after the person was asked. [`fmt::Display`] is the text the agent is told
/// (the wording of `action-approval.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalError {
    /// `MIXDOG_BROWSER_DENY_ACTIONS` names the action (or `*`).
    DeniedByPolicy,
    /// A name of an action policy is no Browser Use action.
    InvalidPolicy,
    /// The command cannot be approved as given (upload paths, an unreadable file).
    Invalid(String),
    /// The person did not approve; `reason` is their note.
    NotApproved { reason: String },
    /// The command was cancelled while it waited.
    Cancelled,
    /// The document, its URL, the command or the receiving frame is not what the person was shown.
    TargetChanged,
    /// An approved upload file has another size or modification time, or is gone.
    FileChanged,
    /// The page changed in the last moment before dispatch.
    TargetChangedBeforeDispatch,
    /// Payment probe failed to read the page on a probed step.
    PaymentCheckFailed,
}

/// What the agent is told when a person did not approve a step: the wording of every tool denial, with the person's note as the
/// reason when they gave one.
pub fn browser_not_approved(reason: &str) -> String {
    let why = reason.trim().trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    let why = if why.is_empty() { String::new() } else { format!(": {why}") };
    format!(
        "tool \"browser\" was not approved{why}. Do not retry it or reach the same result another way unless the user asks for it again after this refusal; report it."
    )
}

impl fmt::Display for ApprovalError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DeniedByPolicy => out.write_str("Browser Use action is denied by policy; nothing was dispatched"),
            Self::InvalidPolicy => out.write_str("invalid Browser Use action policy; refusing dispatch"),
            Self::Invalid(message) => out.write_str(message),
            Self::NotApproved { reason } => out.write_str(&browser_not_approved(reason)),
            Self::Cancelled => out.write_str("approval cancelled"),
            Self::TargetChanged => out.write_str("Browser Use approval target changed; nothing was dispatched"),
            Self::FileChanged => out.write_str("approved upload file changed; nothing was dispatched"),
            Self::TargetChangedBeforeDispatch => out.write_str("approval target changed before dispatch"),
            Self::PaymentCheckFailed => out.write_str("Browser Use payment check failed: could not read the page; nothing was dispatched"),
        }
    }
}

/// The operator's policy (`MIXDOG_BROWSER_CONFIRM_ACTIONS`, `MIXDOG_BROWSER_DENY_ACTIONS`, `MIXDOG_BROWSER_CONFIRM_SUBMIT`).
/// The two action lists are checked when a step is planned, not when the policy is made: a bad name refuses dispatch then.
#[derive(Debug, Clone)]
pub struct ActionPolicy {
    confirm_actions: String,
    deny_actions: String,
    confirm_submit: bool,
    is_action: fn(&str) -> bool,
}

impl ActionPolicy {
    /// `is_action` is the registry's rule for a Browser Use action name; `*` is always valid.
    pub fn new(confirm_actions: &str, deny_actions: &str, confirm_submit: bool, is_action: fn(&str) -> bool) -> Self {
        Self { confirm_actions: confirm_actions.to_owned(), deny_actions: deny_actions.to_owned(), confirm_submit, is_action }
    }

    /// From the three environment values (`None` when unset). Submits, posts and uploads ask by default; `0`, `false`, `no` or
    /// `off` (any case) turns that default off.
    pub fn from_env(confirm_actions: Option<&str>, deny_actions: Option<&str>, confirm_submit: Option<&str>, is_action: fn(&str) -> bool) -> Self {
        let off = confirm_submit.map(str::trim).is_some_and(|value| ["0", "false", "no", "off"].iter().any(|word| value.eq_ignore_ascii_case(word)));
        Self::new(confirm_actions.unwrap_or(""), deny_actions.unwrap_or(""), !off, is_action)
    }

    /// Whether default submit/post/upload confirmation is enabled.
    pub fn confirms_submit(&self) -> bool {
        self.confirm_submit
    }

    /// Whether `action` is explicitly listed in `MIXDOG_BROWSER_CONFIRM_ACTIONS` (or `*`).
    pub fn confirms_action(&self, action: &str) -> bool {
        let normalized = normalized_action(action);
        self.names(&self.confirm_actions).is_ok_and(|names| names.iter().any(|name| name == "*" || name == &normalized))
    }

    fn names(&self, raw: &str) -> Result<Vec<String>, ApprovalError> {
        let names: Vec<String> = raw.split(',').map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned).collect();
        if names.iter().any(|name| name != "*" && !(self.is_action)(name)) {
            return Err(ApprovalError::InvalidPolicy);
        }
        Ok(names)
    }
}

/// Live DOM facts read from the page for a target element (or `document.activeElement` for `press`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepDomFacts {
    /// True only when the live DOM probe positively resolved the target element.
    pub resolved: bool,
    /// True when a live DOM probe ran and could not resolve the target (fails closed).
    pub unresolved: bool,
    /// True when focus or target lives inside an iframe that could not be positively cleared.
    pub in_iframe: bool,
    /// Associated `<label>`, `aria-label`, `placeholder`, `title`, visible text, or `name`.
    pub label: String,
    /// Visible text or accessible name of a clickable control.
    pub text: String,
    /// Normalized ARIA role or implicit HTML role.
    pub role: String,
    /// True for password/card/secret inputs whose value must be masked.
    pub sensitive: bool,
    /// True ONLY when the probe positively identified a standard non-secret field (values are masked otherwise).
    pub non_secret: bool,
    /// True for `<button type="submit">`, default `<button>` inside a `<form>`, `<input type="submit|image">`.
    pub is_submit_control: bool,
    /// True for any button-like control (`<button>`, `<input type="button|submit|reset|image">`, `role="button"`,
    /// non-navigating `<a>`, or non-field clickable element with `onclick`) so payment checking runs on every click.
    pub is_button_like: bool,
    /// True ONLY for a real navigating `http(s)` `<a href>` with no button role or inline handler semantics.
    pub is_navigating_link: bool,
    /// True when the inspected control or its owning form contains a visible password input or
    /// `autocomplete` in `current-password | new-password | one-time-code`.
    pub has_credential_field: bool,
    /// True when the inspected form submits with `method="delete"`, submitter `formmethod="delete"`,
    /// or a `_method`/`method` form control whose value is `delete`.
    pub is_delete_form: bool,
    /// Resolved URL receiving data (`formaction`, default submitter `formaction`, `<form action>`, or owning frame URL).
    pub receiver_url: String,
    /// Per-document node identity key binding the exact DOM node shown to the user.
    pub element_key: String,
    /// Top-frame viewport bounding box of the target element (absent for cross-origin/child frames or off-screen).
    pub rect: Option<BrowserApprovalBox>,
    /// Top-frame viewport size when `rect` was measured.
    pub viewport: Option<ApprovalViewport>,
    /// Form field/value rows read from the target control's form (for click-only submit cards).
    pub form_fields: Vec<InspectedFormField>,
}

/// One step as the policy reads it: the top-level command, a `sequence` step, or a batch `fill` field.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepFacts {
    pub action: String,
    pub submit: bool,
    /// The key of a `press`.
    pub key: String,
    /// The mouse button of a `click` (`left`, `right`, `middle`).
    pub button: String,
    /// The accessible name of the target (`target.name`).
    pub target_name: String,
    /// The ARIA role of the target (`target.role`).
    pub target_role: String,
    /// The CSS selector of the target (`target.selector`).
    pub target_selector: String,
    /// The entered or selected value (for `fill`, `type`, `select`), before secret masking.
    pub value: Option<String>,
    /// True when the field is known sensitive (from DOM, snapshot, or saved-login fill).
    pub sensitive: bool,
    /// Optional DOM facts inspected from the live page or snapshot.
    pub dom: Option<StepDomFacts>,
    /// Optional human-readable fallback description (never an internal element ref or raw selector).
    pub describe: String,
    /// Raw target address (ref, selector, or target spec) shown only inside the collapsed details disclosure.
    pub raw_target: String,
}

/// The command an approval is asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApprovalCommand {
    pub step: StepFacts,
    /// A `sequence`'s steps.
    pub steps: Vec<StepFacts>,
    /// A batch `fill`'s fields.
    pub fields: Vec<StepFacts>,
    pub thread_id: Option<ThreadId>,
    pub session_id: String,
    /// Runtime-set life mark of the asking session.
    pub session_life: String,
    /// Runtime-set `unattended_run`: the command belongs to a schedule or webhook run.
    pub unattended: bool,
    /// Runtime-set `unattended_agent`: the bot that owns that run; empty when unknown.
    pub unattended_agent: String,
    /// An upload's paths as given.
    pub paths: Vec<String>,
}

fn normalized_action(raw: &str) -> String {
    js_to_lowercase(js_trim(raw))
}

/// True for Enter or any chord ending in Enter (`Enter`, `Ctrl+Enter`, `Control+Enter`, `Meta+Enter`, `Shift+Enter`,
/// `Alt+Enter`, `Return`, `NumpadEnter`, etc.).
pub fn is_enter_key(raw: &str) -> bool {
    let trimmed = js_trim(raw);
    if trimmed.is_empty() || trimmed.ends_with('+') {
        return false;
    }
    let last = trimmed.split('+').map(js_trim).rfind(|part| !part.is_empty()).unwrap_or("");
    matches!(js_to_lowercase(last).as_str(), "enter" | "return" | "numpadenter")
}

/// True for a plain Space key (`" "`, `"Space"`, `"Spacebar"`) which activates a focused button/control.
pub fn is_space_key(raw: &str) -> bool {
    if raw == " " {
        return true;
    }
    matches!(js_to_lowercase(js_trim(raw)).as_str(), "space" | "spacebar")
}

/// True when typed text contains a newline (`\n` or `\r`) which dispatches Enter.
pub fn has_newline(raw: &str) -> bool {
    raw.contains('\n') || raw.contains('\r')
}

/// A right click opens a context menu and a middle click scrolls or opens a link elsewhere: neither activates a control.
pub fn is_right_click(step: &StepFacts) -> bool {
    let button = step.button.trim();
    normalized_action(&step.action) == "click" && (button.eq_ignore_ascii_case("right") || button.eq_ignore_ascii_case("middle"))
}

/// Classification of one step into its remember kind, if any.
/// - Any `submit: true`, any Enter chord, or `type` text containing a newline always asks (`Submit`).
/// - Clicks on a native submit control ask (`Submit`); clicks on a send-word control ask (`Post`).
/// - Right clicks open a context menu and do not activate a control.
/// - Space on a focused activatable control is judged as a click on that control.
/// - A send word asks whatever the control is, a navigating link included.
pub fn step_kind(step: &StepFacts) -> Option<Remember> {
    if step.submit {
        return Some(Remember::Submit);
    }
    let action = normalized_action(&step.action);
    if action == "press" && is_enter_key(&step.key) {
        return Some(Remember::Submit);
    }
    if action == "type" && step.value.as_deref().is_some_and(has_newline) {
        return Some(Remember::Submit);
    }
    if action == "press" && is_space_key(&step.key) {
        let dom = step.dom.as_ref()?;
        let candidates = [dom.text.as_str(), dom.label.as_str()];
        if dom.resolved && dom.is_submit_control {
            if candidates.iter().any(|text| !text.trim().is_empty() && SUBMIT_POST_CONTROL_NAME.is_match(text)) {
                return Some(Remember::Post);
            }
            return Some(Remember::Submit);
        }
        if dom.resolved
            && (dom.is_button_like || dom.role.eq_ignore_ascii_case("button"))
            && candidates.iter().any(|text| !text.trim().is_empty() && POST_CONTROL_NAME.is_match(text))
        {
            return Some(Remember::Post);
        }
        return None;
    }
    if action == "click" {
        if is_right_click(step) {
            return None;
        }
        let candidates =
            [step.target_name.as_str(), step.dom.as_ref().map_or("", |dom| dom.text.as_str()), step.dom.as_ref().map_or("", |dom| dom.label.as_str())];
        if step.dom.as_ref().is_some_and(|dom| dom.resolved && dom.is_submit_control) {
            if candidates.iter().any(|text| !text.trim().is_empty() && SUBMIT_POST_CONTROL_NAME.is_match(text)) {
                return Some(Remember::Post);
            }
            return Some(Remember::Submit);
        }
        if candidates.iter().any(|text| !text.trim().is_empty() && POST_CONTROL_NAME.is_match(text)) {
            return Some(Remember::Post);
        }
    }
    None
}

/// Whether payment evidence must be probed for this step: every submit/post step AND every activating click (or Space
/// press) on a button-like control (including button-like controls that are neither native submit nor send-word).
pub fn step_probes_payment(step: &StepFacts) -> bool {
    if step_kind(step).is_some() {
        return true;
    }
    let action = normalized_action(&step.action);
    if action == "click" {
        if is_right_click(step) {
            return false;
        }
        if let Some(dom) = step.dom.as_ref() {
            return dom.is_button_like || dom.role.eq_ignore_ascii_case("button") || dom.unresolved || dom.in_iframe;
        }
        return step.target_role.eq_ignore_ascii_case("button");
    }
    if action == "press"
        && is_space_key(&step.key)
        && let Some(dom) = step.dom.as_ref()
    {
        return dom.is_button_like || dom.role.eq_ignore_ascii_case("button") || dom.unresolved || dom.in_iframe;
    }
    false
}

/// Every kind of gated step the command holds, first seen first.
fn submit_kinds(command: &ApprovalCommand) -> Vec<Remember> {
    let mut kinds = Vec::new();
    for kind in std::iter::once(&command.step).chain(command.steps.iter()).filter_map(step_kind) {
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    kinds
}

/// A step that asks (or requires payment probing because the payment floor holds even when `confirm_submit` is off,
/// or because a button-like click/Space must always run the payment check).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskPlan {
    kinds: Vec<Remember>,
    floor_kinds: Vec<Remember>,
    submits: bool,
    sends: bool,
    upload: bool,
    payment_floor_only: bool,
}

impl AskPlan {
    /// The command is an `upload`: its files and receiving frame are read and bound.
    pub fn is_upload(&self) -> bool {
        self.upload
    }

    /// The step submits, posts, or activates a button-like control: payment evidence is read.
    pub fn probes_payment(&self) -> bool {
        self.submits
    }

    /// The command sends (submit, post, or upload), regardless of `confirm_submit`.
    pub fn sends(&self) -> bool {
        self.sends
    }

    /// Whether the step actually asks given whether it commits payment details.
    pub fn needs_ask(&self, payment: bool) -> bool {
        !self.payment_floor_only || payment
    }
}

/// Whether the command asks (or needs payment probing) under the policy: `Ok(None)` when nothing about it is gated.
pub fn plan(policy: &ActionPolicy, command: &ApprovalCommand) -> Result<Option<AskPlan>, ApprovalError> {
    let denied = policy.names(&policy.deny_actions)?;
    let confirmation = policy.names(&policy.confirm_actions)?;
    let top_action = normalized_action(&command.step.action);
    let step_actions: Vec<String> = command.steps.iter().map(|step| normalized_action(&step.action)).collect();
    let names: Vec<&str> = std::iter::once(top_action.as_str()).chain(step_actions.iter().map(String::as_str)).collect();
    if denied.iter().any(|name| name == "*") || names.iter().any(|name| denied.iter().any(|denied| denied == name)) {
        return Err(ApprovalError::DeniedByPolicy);
    }
    let kinds_of_steps = submit_kinds(command);
    let has_submit_steps = !kinds_of_steps.is_empty();
    let probes_payment = std::iter::once(&command.step).chain(command.steps.iter()).any(step_probes_payment);
    let submits = policy.confirm_submit && has_submit_steps;
    let confirmed = confirmation.iter().any(|name| name == "*") || names.iter().any(|name| confirmation.iter().any(|confirmed| confirmed == name));
    let upload = top_action == "upload";
    let uploads = policy.confirm_submit && upload;
    let payment_floor_only = !submits && !uploads && !confirmed && probes_payment;
    if !submits && !uploads && !confirmed && !payment_floor_only {
        return Ok(None);
    }
    let mut kinds = if submits { kinds_of_steps.clone() } else { Vec::new() };
    if uploads {
        kinds.push(Remember::Upload);
    }
    if confirmed {
        kinds.push(Remember::Confirm);
    }
    let floor_kinds = if !kinds_of_steps.is_empty() {
        kinds_of_steps
    } else if probes_payment {
        vec![Remember::Post]
    } else {
        Vec::new()
    };
    Ok(Some(AskPlan { kinds, floor_kinds, submits: probes_payment, sends: has_submit_steps || upload, upload, payment_floor_only }))
}

/// What was read about the target for a planned step.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TargetFacts {
    /// The page's URL and document id now: what the approval is bound to.
    pub url: String,
    pub document_id: String,
    /// The page's title and cached favicon data URL, for the card header.
    pub page_title: String,
    pub favicon: Option<String>,
    /// Bound page id and background flag for ask-time snapshot capture.
    pub page_id: String,
    pub page_background: bool,
    pub child_sessions: Vec<mixdog_app_protocol_host::v2::browser_engine::BrowserChildSession>,
    /// The command as it will be dispatched, serialized after an upload's target is resolved to a ref and its paths made
    /// canonical: its hash is bound.
    pub command_json: String,
    /// An upload's files (`binding::resolve_upload_files`); empty for any other step.
    pub files: Vec<BoundFile>,
    /// The receiving frame document's URL and key; empty when it could not be confirmed.
    pub receiver_url: String,
    pub receiver_key: String,
    /// Whether the probed step commits payment details; read only when [`AskPlan::probes_payment`].
    pub payment: bool,
    /// Bound element keys for every inspected target of the command (all approval kinds).
    pub element_keys: Vec<String>,
}

/// `scheme://host[:port]` of a URL; empty when it has no tuple origin.
pub fn origin_of_url(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(parsed) => match parsed.origin() {
            url::Origin::Opaque(_) => String::new(),
            origin => origin.ascii_serialization(),
        },
        Err(_) => String::new(),
    }
}

/// Registrable origin (`scheme://registrable-domain[:port]`) of an `http`/`https` URL; empty otherwise.
pub fn registrable_origin(raw: &str) -> String {
    let Ok(parsed) = url::Url::parse(raw.trim()) else {
        return String::new();
    };
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return String::new();
    }
    let Some(host) = parsed.host_str() else {
        return String::new();
    };
    let clean = host.trim_end_matches('.').to_ascii_lowercase();
    if clean.is_empty() {
        return String::new();
    }
    let site_host = registrable_domain(&clean).unwrap_or(clean);
    let origin = match parsed.port() {
        Some(port) => format!("{scheme}://{site_host}:{port}"),
        None => format!("{scheme}://{site_host}"),
    };
    if origin.len() <= BROWSER_SITE_LIMIT { origin } else { String::new() }
}

fn compact_text(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let mut out: String = collapsed.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn looks_like_internal_ref(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.is_empty() || INTERNAL_REF_PATTERN.is_match(trimmed)
}

fn label_from_selector(selector: &str) -> Option<String> {
    if selector.trim().is_empty() {
        return None;
    }
    let captures = SELECTOR_HUMAN_ATTR.captures(selector)?;
    let raw = captures.get(1).or_else(|| captures.get(2)).or_else(|| captures.get(3))?;
    let cleaned = compact_text(raw, MAX_STEP_VALUE_CHARS);
    (!cleaned.is_empty()).then_some(cleaned)
}

fn sanitize_raw_locator(raw: &str, masked_value: Option<&str>) -> String {
    let mut out = SELECTOR_VALUE_ATTR.replace_all_with(raw, |_| "[value=\"••••\"]".to_owned());
    if let Some(secret) = masked_value {
        if !secret.is_empty() {
            out = out.replace(secret, MASKED_VALUE);
        }
        let trimmed = secret.trim();
        if !trimmed.is_empty() && trimmed != secret {
            out = out.replace(trimmed, MASKED_VALUE);
        }
    }
    redact_browser_text(&out)
}

fn resolved_human_label(step: &StepFacts) -> Option<String> {
    if let Some(dom) = step.dom.as_ref() {
        for candidate in [&dom.label, &dom.text] {
            let trimmed = compact_text(candidate, MAX_STEP_VALUE_CHARS);
            if !trimmed.is_empty() && !looks_like_internal_ref(&trimmed) {
                return Some(redact_browser_text(&trimmed));
            }
        }
    }
    let target_name = compact_text(&step.target_name, MAX_STEP_VALUE_CHARS);
    if !target_name.is_empty() && !looks_like_internal_ref(&target_name) {
        return Some(redact_browser_text(&target_name));
    }
    if let Some(attr) = label_from_selector(&step.target_selector) {
        return Some(redact_browser_text(&attr));
    }
    None
}

fn looks_like_card_number(raw: &str) -> bool {
    if !CARD_NUMBER_VALUE.is_match(raw) {
        return false;
    }
    let digits: Vec<u32> = raw.chars().filter_map(|c| c.to_digit(10)).collect();
    if !(13..=19).contains(&digits.len()) {
        return false;
    }
    // Luhn check so ordinary long numeric IDs/timestamps are not false-positived as cards.
    let mut sum = 0u32;
    for (idx, digit) in digits.iter().rev().enumerate() {
        let mut val = *digit;
        if idx % 2 == 1 {
            val *= 2;
            if val > 9 {
                val -= 9;
            }
        }
        sum += val;
    }
    sum.is_multiple_of(10)
}

fn is_step_sensitive(step: &StepFacts, human_label: Option<&str>, raw_value: Option<&str>) -> bool {
    step.sensitive
        || step.dom.as_ref().is_some_and(|dom| dom.sensitive)
        || human_label.is_some_and(|label| SENSITIVE_FIELD_NAME.is_match(label))
        || SENSITIVE_FIELD_NAME.is_match(&step.target_selector)
        || SENSITIVE_FIELD_NAME.is_match(&step.target_name)
        || raw_value.is_some_and(looks_like_card_number)
}

/// An entered value is shown ONLY when the live probe positively identified a non-secret field and no secret heuristic matched.
fn is_value_shown(step: &StepFacts, human_label: Option<&str>, raw: &str) -> bool {
    let positively_non_secret = step.dom.as_ref().is_some_and(|dom| dom.resolved && !dom.unresolved && dom.non_secret && !dom.sensitive);
    positively_non_secret && !is_step_sensitive(step, human_label, Some(raw))
}

fn format_step_value(step: &StepFacts, human_label: Option<&str>, raw: &str) -> (String, bool) {
    if !is_value_shown(step, human_label, raw) {
        return (MASKED_VALUE.to_owned(), true);
    }
    let redacted = redact_browser_text(raw);
    (compact_text(&redacted, MAX_STEP_VALUE_CHARS), false)
}

fn step_verb_of(action: &str) -> ApprovalStepVerb {
    match action {
        "fill" | "type" => ApprovalStepVerb::Fill,
        "select" => ApprovalStepVerb::Select,
        "click" => ApprovalStepVerb::Click,
        "press" => ApprovalStepVerb::Press,
        "upload" => ApprovalStepVerb::Upload,
        "hover" => ApprovalStepVerb::Hover,
        "scroll" => ApprovalStepVerb::Scroll,
        "read" => ApprovalStepVerb::Read,
        "navigate" => ApprovalStepVerb::Navigate,
        _ => ApprovalStepVerb::Other,
    }
}

fn fallback_kind_for(verb: ApprovalStepVerb, step: &StepFacts) -> Option<ApprovalFallbackKind> {
    if verb == ApprovalStepVerb::Upload {
        return Some(ApprovalFallbackKind::Field);
    }
    let raw_role = step.dom.as_ref().map(|dom| dom.role.trim()).filter(|role| !role.is_empty()).unwrap_or_else(|| step.target_role.trim());
    match raw_role.to_ascii_lowercase().as_str() {
        "button" | "submit" | "reset" | "summary" => return Some(ApprovalFallbackKind::Button),
        "link" | "a" => return Some(ApprovalFallbackKind::Link),
        "checkbox" => return Some(ApprovalFallbackKind::Checkbox),
        "radio" => return Some(ApprovalFallbackKind::Radio),
        "switch" => return Some(ApprovalFallbackKind::Switch),
        "tab" => return Some(ApprovalFallbackKind::Tab),
        "menuitem" | "menuitemcheckbox" | "menuitemradio" => return Some(ApprovalFallbackKind::MenuItem),
        "option" => return Some(ApprovalFallbackKind::Option),
        "combobox" | "listbox" | "select" => return Some(ApprovalFallbackKind::Select),
        "textbox" | "searchbox" | "textarea" | "spinbutton" | "file" | "input" => return Some(ApprovalFallbackKind::Field),
        _ => {}
    }
    if let Some(dom) = step.dom.as_ref() {
        if dom.is_submit_control || dom.is_button_like {
            return Some(ApprovalFallbackKind::Button);
        }
        if dom.is_navigating_link {
            return Some(ApprovalFallbackKind::Link);
        }
    }
    match verb {
        ApprovalStepVerb::Fill | ApprovalStepVerb::Select | ApprovalStepVerb::Upload => Some(ApprovalFallbackKind::Field),
        _ => None,
    }
}

fn is_low_risk_step(step: &StepFacts) -> bool {
    if step_kind(step).is_some() {
        return false;
    }
    let action = normalized_action(&step.action);
    approval_rules().low_risk_step_actions.contains(&action)
}

fn summarize_step(step: &StepFacts) -> ApprovalStepSummary {
    let action = normalized_action(&step.action);
    let verb = step_verb_of(&action);
    let fallback = fallback_kind_for(verb, step);
    let human = resolved_human_label(step);
    let (value, masked) = match step.value.as_deref() {
        Some(raw) => {
            let (formatted, is_masked) = format_step_value(step, human.as_deref(), raw);
            (Some(formatted), is_masked)
        }
        None => (None, false),
    };
    let label = match (human, masked, step.value.as_deref()) {
        (Some(lbl), true, Some(raw)) => sanitize_raw_locator(&lbl, Some(raw)),
        (Some(lbl), _, _) => lbl,
        (None, _, _) => String::new(),
    };
    let key = if verb == ApprovalStepVerb::Press { compact_text(&redact_browser_text(js_trim(&step.key)), 40) } else { String::new() };
    ApprovalStepSummary {
        verb,
        action: if verb == ApprovalStepVerb::Other { redact_browser_text(&action) } else { String::new() },
        label,
        fallback,
        key,
        value,
        masked,
        submit: step.submit,
        low_risk: is_low_risk_step(step),
        marked: false,
    }
}

/// Structured step summaries localized by the UI (no English sentences built in the classifier; no raw selectors).
pub fn build_approval_steps(command: &ApprovalCommand) -> Vec<ApprovalStepSummary> {
    let top_action = normalized_action(&command.step.action);
    let mut steps = if top_action == "sequence" && !command.steps.is_empty() {
        command.steps.iter().map(summarize_step).collect()
    } else if top_action == "fill" && !command.fields.is_empty() {
        command
            .fields
            .iter()
            .map(|field| {
                let mut f = field.clone();
                if normalized_action(&f.action).is_empty() {
                    f.action = "fill".to_owned();
                }
                if command.step.sensitive {
                    f.sensitive = true;
                }
                summarize_step(&f)
            })
            .collect()
    } else {
        vec![summarize_step(&command.step)]
    };
    if let Some((_, _, Some(idx))) = primary_target_box_with_step(command)
        && let Some(step) = steps.get_mut(idx)
    {
        step.marked = true;
    }
    steps
}

fn fallback_target_word(kind: ApprovalFallbackKind) -> &'static str {
    match kind {
        ApprovalFallbackKind::Field => "field",
        ApprovalFallbackKind::Button => "button",
        ApprovalFallbackKind::Link => "link",
        ApprovalFallbackKind::Checkbox => "checkbox",
        ApprovalFallbackKind::Radio => "radio button",
        ApprovalFallbackKind::Switch => "switch",
        ApprovalFallbackKind::Tab => "tab",
        ApprovalFallbackKind::MenuItem => "menu item",
        ApprovalFallbackKind::Option => "option",
        ApprovalFallbackKind::Select => "dropdown",
    }
}

/// Compact non-sentence primary target token for legacy/protocol `target` field (never a raw selector or English sentence).
pub fn describe_targets(command: &ApprovalCommand) -> String {
    let steps = build_approval_steps(command);
    if let Some(first) = steps.first() {
        if !first.label.is_empty() {
            return first.label.clone();
        }
        return first.fallback.map(fallback_target_word).unwrap_or("").to_owned();
    }
    String::new()
}

fn format_detail_step(step: &StepFacts) -> String {
    let action = normalized_action(&step.action);
    let human = resolved_human_label(step);
    let (formatted_value, masked) = match step.value.as_deref() {
        Some(raw) => {
            let (v, m) = format_step_value(step, human.as_deref(), raw);
            (Some(v), m)
        }
        None => (None, false),
    };
    let secret_raw = if masked { step.value.as_deref() } else { None };
    let mut parts = vec![format!("{}{}", redact_browser_text(&action), if step.submit { " (submit)" } else { "" })];
    if !step.raw_target.trim().is_empty() {
        parts.push(sanitize_raw_locator(&step.raw_target, secret_raw));
    } else if !step.target_selector.trim().is_empty() {
        parts.push(format!("selector={}", sanitize_raw_locator(&step.target_selector, secret_raw)));
    } else if !step.target_name.trim().is_empty() {
        parts.push(format!("name={}", sanitize_raw_locator(&step.target_name, secret_raw)));
    } else if !step.key.trim().is_empty() {
        parts.push(format!("key={}", redact_browser_text(js_trim(&step.key))));
    }
    if let Some(v) = formatted_value {
        parts.push(format!("value=\"{v}\""));
    }
    parts.join(" ")
}

/// Raw step list (with refs/selectors) for the collapsed "Show details" disclosure. Entered values that are not
/// positively identified as non-secret are masked here too, and raw locators never echo values.
pub fn describe_details(command: &ApprovalCommand) -> String {
    let top_action = normalized_action(&command.step.action);
    if top_action == "sequence" && !command.steps.is_empty() {
        return command.steps.iter().enumerate().map(|(index, step)| format!("{}. {}", index + 1, format_detail_step(step))).collect::<Vec<_>>().join("\n");
    }
    if top_action == "fill" && !command.fields.is_empty() {
        return command
            .fields
            .iter()
            .enumerate()
            .map(|(index, field)| {
                let mut f = field.clone();
                if normalized_action(&f.action).is_empty() {
                    f.action = "fill".to_owned();
                }
                if command.step.sensitive {
                    f.sensitive = true;
                }
                format!("{}. {}", index + 1, format_detail_step(&f))
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    format_detail_step(&command.step)
}

fn resolve_receiver_origin(plan: &AskPlan, command: &ApprovalCommand, facts: &TargetFacts) -> (String, bool) {
    if plan.upload {
        let origin = origin_of_url(&facts.receiver_url);
        return (origin.clone(), origin.is_empty());
    }
    let mut observed: Vec<(String, String)> = Vec::new();
    let mut saw_unresolved_or_opaque = false;
    let mut collect = |step: &StepFacts| {
        if let Some(dom) = step.dom.as_ref() {
            if dom.unresolved || dom.in_iframe {
                saw_unresolved_or_opaque = true;
                return;
            }
            if !dom.receiver_url.trim().is_empty() {
                let exact = origin_of_url(&dom.receiver_url);
                let reg = registrable_origin(&dom.receiver_url);
                if exact.is_empty() || reg.is_empty() {
                    saw_unresolved_or_opaque = true;
                } else {
                    observed.push((exact, reg));
                }
            }
        }
    };
    let top_action = normalized_action(&command.step.action);
    if top_action == "sequence" && !command.steps.is_empty() {
        let mut matched_send = false;
        for step in &command.steps {
            if step_kind(step).is_some() {
                matched_send = true;
                collect(step);
            }
        }
        if !matched_send {
            for step in &command.steps {
                if step_probes_payment(step) {
                    collect(step);
                }
            }
        }
    } else if top_action == "fill" && !command.fields.is_empty() {
        for field in &command.fields {
            collect(field);
        }
    } else {
        collect(&command.step);
    }
    if !facts.receiver_url.trim().is_empty() {
        let exact = origin_of_url(&facts.receiver_url);
        let reg = registrable_origin(&facts.receiver_url);
        if exact.is_empty() || reg.is_empty() {
            saw_unresolved_or_opaque = true;
        } else {
            observed.push((exact, reg));
        }
    }
    if saw_unresolved_or_opaque {
        return (String::new(), true);
    }
    if !observed.is_empty() {
        let first_reg = &observed[0].1;
        if observed.iter().any(|(_, reg)| reg != first_reg) {
            return (String::new(), true);
        }
        let first_exact = &observed[0].0;
        let resolved = if observed.iter().all(|(exact, _)| exact == first_exact) { first_exact.clone() } else { first_reg.clone() };
        return (resolved, false);
    }
    let fallback = origin_of_url(&facts.url);
    (fallback, false)
}

const PAGE_TITLE_MAX_CHARS: usize = 200;
const FAVICON_DATA_URL_MAX_CHARS: usize = 16 * 1024;

fn percent_decode_lossy(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn canonical_host_port(raw_host: &str) -> String {
    let trimmed = raw_host.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let worth_url_parse = trimmed.contains(['.', ':', '[', ']']) || !trimmed.is_ascii() || trimmed.eq_ignore_ascii_case("localhost");
    if worth_url_parse
        && let Ok(parsed) = url::Url::parse(&format!("http://{trimmed}"))
        && let Some(host) = parsed.host_str()
    {
        let host_lower = host.to_ascii_lowercase();
        let port = match parsed.port() {
            Some(p) if p != 80 && p != 443 => format!(":{p}"),
            _ => String::new(),
        };
        return format!("{host_lower}{port}");
    }
    let host_lower = trimmed.to_ascii_lowercase();
    host_lower.strip_suffix(":80").or_else(|| host_lower.strip_suffix(":443")).unwrap_or(&host_lower).to_owned()
}

fn strip_scheme_and_auth(raw: &str) -> &str {
    let trimmed = raw.trim();
    let without_scheme = match trimmed.find("://") {
        Some(idx) if idx > 0 && trimmed[..idx].bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) => &trimmed[idx + 3..],
        _ => trimmed,
    };
    let auth_end = without_scheme.find(['/', '?', '#']).unwrap_or(without_scheme.len());
    match without_scheme[..auth_end].find('@') {
        Some(at) => &without_scheme[at + 1..],
        None => without_scheme,
    }
}

struct NormalizedUrlParts {
    host: String,
    head: String,
    full: String,
}

fn normalize_url_parts(raw: &str) -> NormalizedUrlParts {
    let without_scheme = strip_scheme_and_auth(raw);
    let (head_part, rest_part) = match without_scheme.find(['?', '#']) {
        Some(idx) => (&without_scheme[..idx], &without_scheme[idx..]),
        None => (without_scheme, ""),
    };
    let (raw_host, raw_path) = match head_part.find('/') {
        Some(slash) => (&head_part[..slash], &head_part[slash..]),
        None => (head_part, ""),
    };
    let host = canonical_host_port(raw_host);
    let decoded_path = percent_decode_lossy(raw_path);
    let trimmed_path = decoded_path.trim_end_matches('/');
    let head = format!("{host}{trimmed_path}");
    let full = if rest_part.is_empty() { head.clone() } else { format!("{host}{decoded_path}{}", percent_decode_lossy(rest_part)) };
    NormalizedUrlParts { host, head, full }
}

fn split_truncation(raw: &str) -> Option<(&str, &str)> {
    if let Some(idx) = raw.find('…') {
        return Some((&raw[..idx], &raw[idx + '…'.len_utf8()..]));
    }
    if let Some(idx) = raw.find("...") {
        return Some((&raw[..idx], &raw[idx + 3..]));
    }
    None
}

fn strip_incomplete_percent(value: &str) -> &str {
    let bytes = value.as_bytes();
    if bytes.last() == Some(&b'%') {
        return &value[..value.len() - 1];
    }
    if bytes.len() >= 2 && bytes[bytes.len() - 2] == b'%' && bytes[bytes.len() - 1].is_ascii_hexdigit() {
        return &value[..value.len() - 2];
    }
    value
}

fn looks_like_truncated_url(trimmed: &str, left: &str, right: &str) -> bool {
    if trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    if let Some(idx) = left.find("://")
        && idx > 0
        && left[..idx].bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        && !left[idx + 3..].is_empty()
    {
        return true;
    }
    let no_auth = strip_scheme_and_auth(left);
    let Some(sep) = no_auth.find(['/', '?', '#']) else {
        return false;
    };
    if sep == 0 {
        return false;
    }
    let raw_host = &no_auth[..sep];
    let host_looks_real = raw_host.contains('.') || raw_host.contains(':') || raw_host.eq_ignore_ascii_case("localhost") || raw_host.starts_with('[');
    if !host_looks_real {
        return false;
    }
    left.contains(['?', '&', '#', '=']) || right.contains(['?', '&', '#', '=']) || trimmed.chars().count() >= 64
}

fn title_is_page_url(title: &str, page_url: &str) -> bool {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return false;
    }
    fn strip_www(s: &str) -> &str {
        s.strip_prefix("www.").unwrap_or(s)
    }
    let url_parts = (!page_url.trim().is_empty()).then(|| normalize_url_parts(page_url));
    if let Some(ref url_parts) = url_parts
        && !url_parts.head.is_empty()
    {
        let title_parts = normalize_url_parts(trimmed);
        if !title_parts.head.is_empty() && (title_parts.head == url_parts.head || strip_www(&title_parts.head) == strip_www(&url_parts.head)) {
            return true;
        }
    }
    if let Some((left, right)) = split_truncation(trimmed) {
        let left_clean = strip_incomplete_percent(left);
        if !left_clean.is_empty()
            && let Some(ref url_parts) = url_parts
            && !url_parts.head.is_empty()
        {
            let left_parts = normalize_url_parts(left_clean);
            let has_query_or_hash = left_clean.contains(['?', '#']);
            let long_enough = left_parts.full.len() >= 8 || (!left_parts.host.is_empty() && strip_www(&left_parts.host) == strip_www(&url_parts.host));
            let prefix_matches = long_enough
                && (url_parts.full.starts_with(&left_parts.full)
                    || strip_www(&url_parts.full).starts_with(strip_www(&left_parts.full))
                    || (!has_query_or_hash
                        && (url_parts.head.starts_with(&left_parts.head) || strip_www(&url_parts.head).starts_with(strip_www(&left_parts.head)))));
            if prefix_matches {
                if right.is_empty() || !trimmed.chars().any(char::is_whitespace) {
                    return true;
                }
                if url_parts.full.ends_with(&percent_decode_lossy(right)) {
                    return true;
                }
            }
        }
        if looks_like_truncated_url(trimmed, left, right) {
            return true;
        }
    }
    false
}

pub fn clean_page_title(raw: &str, page_url: &str) -> Option<String> {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() || title_is_page_url(&collapsed, page_url) {
        return None;
    }
    let redacted = redact_browser_text(&collapsed);
    let trimmed = redacted.trim();
    if trimmed.is_empty() || title_is_page_url(trimmed, page_url) {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= PAGE_TITLE_MAX_CHARS {
        Some(trimmed.to_owned())
    } else {
        let mut s: String = chars[..PAGE_TITLE_MAX_CHARS - 1].iter().collect();
        s.push('…');
        Some(s)
    }
}

pub fn safe_data_image_url(raw: &str, max_chars: usize) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_chars {
        return None;
    }
    let rest = trimmed.strip_prefix("data:image/")?;
    let (mime, payload) = rest.split_once(";base64,")?;
    let mime_lower = mime.to_ascii_lowercase();
    if !matches!(mime_lower.as_str(), "png" | "jpeg" | "jpg" | "webp" | "gif" | "svg+xml" | "x-icon" | "vnd.microsoft.icon") {
        return None;
    }
    if payload.is_empty() || !payload.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'\n' | b'\r' | b' ')) {
        return None;
    }
    Some(trimmed.to_owned())
}

/// For a submit/post made only of clicks, extracts the form's visible field/value rows with password/secret
/// values masked identically to step masking (positive non-secret proof, secret field name heuristic, card
/// number Luhn check, and browser text redaction).
pub fn collect_click_only_form_fields(command: &ApprovalCommand) -> Vec<BrowserApprovalFormField> {
    let top_action = normalized_action(&command.step.action);
    let click_steps: Vec<&StepFacts> = if top_action == "click" {
        vec![&command.step]
    } else if top_action == "sequence" && !command.steps.is_empty() {
        if !command.steps.iter().all(|step| normalized_action(&step.action) == "click") {
            return Vec::new();
        }
        command.steps.iter().collect()
    } else {
        return Vec::new();
    };
    let source = click_steps
        .iter()
        .rev()
        .find(|step| step_kind(step).is_some() && step.dom.as_ref().is_some_and(|dom| !dom.form_fields.is_empty()))
        .or_else(|| click_steps.iter().rev().find(|step| step.dom.as_ref().is_some_and(|dom| !dom.form_fields.is_empty())));
    let Some(raw_fields) = source.and_then(|step| step.dom.as_ref()).map(|dom| &dom.form_fields) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for field in raw_fields {
        let cleaned_label = compact_text(&field.label, MAX_STEP_VALUE_CHARS);
        let label = if !cleaned_label.is_empty() && !looks_like_internal_ref(&cleaned_label) { redact_browser_text(&cleaned_label) } else { String::new() };
        let masked = field.masked
            || field.sensitive
            || !field.non_secret
            || (!label.is_empty() && SENSITIVE_FIELD_NAME.is_match(&label))
            || looks_like_card_number(&field.value);
        let value = if masked { MASKED_VALUE.to_owned() } else { compact_text(&redact_browser_text(&field.value), MAX_STEP_VALUE_CHARS) };
        if value.is_empty() {
            continue;
        }
        rows.push(BrowserApprovalFormField { label, value, masked: masked.then_some(true) });
    }
    rows
}

fn primary_target_box_with_step(command: &ApprovalCommand) -> Option<(BrowserApprovalBox, ApprovalViewport, Option<usize>)> {
    let pick_one = |step: &StepFacts, idx: Option<usize>| -> Option<(BrowserApprovalBox, ApprovalViewport, Option<usize>)> {
        let dom = step.dom.as_ref().filter(|dom| dom.resolved)?;
        Some((dom.rect?, dom.viewport?, idx))
    };
    let top_action = normalized_action(&command.step.action);
    if top_action == "sequence" && !command.steps.is_empty() {
        for (idx, step) in command.steps.iter().enumerate().rev() {
            if step_kind(step).is_some()
                && let Some(found) = pick_one(step, Some(idx))
            {
                return Some(found);
            }
        }
        for (idx, step) in command.steps.iter().enumerate().rev() {
            if let Some(found) = pick_one(step, Some(idx)) {
                return Some(found);
            }
        }
        return None;
    }
    if top_action == "fill" && !command.fields.is_empty() {
        for (idx, field) in command.fields.iter().enumerate() {
            if let Some(found) = pick_one(field, Some(idx)) {
                return Some(found);
            }
        }
        return pick_one(&command.step, None);
    }
    pick_one(&command.step, Some(0))
}

/// Primary inspected target bounding box and viewport, for framing the ask-time snapshot.
pub fn primary_target_box(command: &ApprovalCommand) -> Option<(BrowserApprovalBox, ApprovalViewport)> {
    primary_target_box_with_step(command).map(|(rect, viewport, _)| (rect, viewport))
}

fn base_name(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned()
}

fn compute_submit_risk(command: &ApprovalCommand, effective_kinds: &[Remember]) -> SubmitRisk {
    if !effective_kinds.contains(&Remember::Submit) {
        return SubmitRisk::Clear;
    }
    let top_action = normalized_action(&command.step.action);
    let inspected_steps: Vec<&StepFacts> = if top_action == "sequence" && !command.steps.is_empty() {
        command.steps.iter().collect()
    } else if top_action == "fill" && !command.fields.is_empty() {
        command.fields.iter().collect()
    } else {
        vec![&command.step]
    };
    let submit_steps: Vec<&StepFacts> = if top_action == "sequence" && !command.steps.is_empty() {
        command.steps.iter().filter(|step| step_kind(step) == Some(Remember::Submit)).collect()
    } else {
        inspected_steps.clone()
    };
    let mut has_delete = false;
    let mut has_credential = false;
    for step in &inspected_steps {
        if let Some(dom) = step.dom.as_ref().filter(|dom| dom.resolved) {
            has_delete |= dom.is_delete_form;
            has_credential |= dom.has_credential_field;
        }
    }
    if has_delete {
        return SubmitRisk::Delete;
    }
    if has_credential {
        return SubmitRisk::Credential;
    }
    let uncertain = submit_steps.is_empty()
        || submit_steps.iter().any(|step| step.dom.as_ref().is_none_or(|dom| !dom.resolved || dom.unresolved || dom.in_iframe || dom.role == "document"));
    if uncertain {
        return SubmitRisk::Uncertain;
    }
    SubmitRisk::Clear
}

/// The ask for a planned step: its class, what the person is shown, and what an approval binds. Certain payment is its own
/// class (`kind` is [`BrowserApprovalKind::Payment`] when `payment` is true): every time, no standing allow of any kind
/// covers it, and unattended runs refuse it. Everything else follows ordinary structural submit-risk and kind rules.
pub fn classify(plan: &AskPlan, command: &ApprovalCommand, facts: TargetFacts) -> BrowserApprovalAsk {
    let payment = plan.probes_payment() && facts.payment;
    let effective_kinds = if plan.kinds.is_empty() { plan.floor_kinds.clone() } else { plan.kinds.clone() };
    let submit_risk = compute_submit_risk(command, &effective_kinds);
    let kind = if payment {
        BrowserApprovalKind::Payment
    } else {
        match effective_kinds.first().copied().unwrap_or(Remember::Submit) {
            Remember::Submit => BrowserApprovalKind::Submit,
            Remember::Post => BrowserApprovalKind::Post,
            Remember::Upload => BrowserApprovalKind::Upload,
            Remember::Confirm => BrowserApprovalKind::Confirm,
        }
    };
    let paths = if plan.upload { facts.files.iter().map(|file| file.path.clone()).collect() } else { command.paths.clone() };
    let files = facts
        .files
        .iter()
        .map(|file| BrowserApprovalFile {
            name: base_name(&file.path),
            path: file.path.clone(),
            size: i64::try_from(file.size).unwrap_or(i64::MAX),
            outside: false,
            thumbnail: None,
        })
        .collect();
    let (receiver_origin, receiver_unconfirmed) = resolve_receiver_origin(plan, command, &facts);
    let steps = build_approval_steps(command);
    let form_fields = collect_click_only_form_fields(command);
    let target_box = primary_target_box(command);
    let target = if let Some(first) = steps.first() {
        if !first.label.is_empty() { first.label.clone() } else { first.fallback.map(fallback_target_word).unwrap_or("").to_owned() }
    } else {
        String::new()
    };
    let prompt = BrowserApprovalPrompt {
        thread_id: command.thread_id.clone(),
        action: normalized_action(&command.step.action),
        url: facts.url.clone(),
        session_id: command.session_id.clone(),
        target,
        steps,
        details: describe_details(command),
        page_title: clean_page_title(&facts.page_title, &facts.url),
        favicon: facts.favicon.as_deref().and_then(|raw| safe_data_image_url(raw, FAVICON_DATA_URL_MAX_CHARS)),
        snapshot: None,
        form_fields,
        page_id: facts.page_id,
        page_background: facts.page_background,
        document_id: facts.document_id.clone(),
        child_sessions: facts.child_sessions,
        target_rect: target_box.map(|(rect, _)| rect),
        viewport: target_box.map(|(_, vp)| vp),
        paths,
        kinds: effective_kinds,
        files,
        receiver_origin,
        receiver_unconfirmed,
        unattended: command.unattended,
        unattended_agent: if command.unattended { command.unattended_agent.trim().to_owned() } else { String::new() },
        session_life: command.session_life.clone(),
        payment,
        submit_risk,
    };
    let binding = Binding {
        url: facts.url,
        document_id: facts.document_id,
        command_hash: command_hash(&facts.command_json),
        files: facts.files,
        receiver_key: facts.receiver_key,
        element_keys: facts.element_keys,
        payment,
        unattended: command.unattended,
        sends: plan.sends(),
    };
    BrowserApprovalAsk { kind, prompt, binding }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    fn known(name: &str) -> bool {
        ["click", "fill", "press", "upload", "sequence", "navigate", "snapshot", "type", "read", "hover", "evaluate"].contains(&name)
    }

    fn policy() -> ActionPolicy {
        ActionPolicy::from_env(None, None, None, known)
    }

    fn click(name: &str) -> ApprovalCommand {
        ApprovalCommand { step: StepFacts { action: "click".into(), target_name: name.into(), ..Default::default() }, ..Default::default() }
    }

    fn kinds_of(command: &ApprovalCommand) -> Option<Vec<Remember>> {
        plan(&policy(), command).expect("plan").map(|plan| plan.kinds)
    }

    #[test]
    fn conservative_triggers_keep_reply_comment_and_require_positive_opener_or_link_evidence() {
        for name in ["Send", "submit", "Post comment", "Publish now", "Tweet", "Please send.", "Comment", "Reply", "Add comment", "New post", "Write post"] {
            assert_eq!(kinds_of(&click(name)), Some(vec![Remember::Post]), "{name}");
        }
        for name in ["Resend", "Sender", "Compost", "Open", ""] {
            assert_eq!(kinds_of(&click(name)), None, "{name}");
        }
        // `\b` is ASCII-only as in V8: a letter of another script is no word character.
        assert_eq!(kinds_of(&click("send\u{ACBD}")), Some(vec![Remember::Post]));
        // A send word asks even on a real navigating http(s) link; a link without one does not.
        let mut nav_link = click("Send");
        nav_link.step.target_role = "link".into();
        nav_link.step.dom = Some(StepDomFacts { resolved: true, is_navigating_link: true, ..Default::default() });
        assert_eq!(kinds_of(&nav_link), Some(vec![Remember::Post]));
        let mut plain_link = click("Pricing");
        plain_link.step.dom = Some(StepDomFacts { resolved: true, is_navigating_link: true, ..Default::default() });
        assert_eq!(kinds_of(&plain_link), None);
        // Without positive DOM proof, a role=link click on a send word still asks.
        let mut unproven_link = click("Send");
        unproven_link.step.target_role = "link".into();
        assert_eq!(kinds_of(&unproven_link), Some(vec![Remember::Post]));
        let unresolved = ApprovalCommand {
            step: StepFacts {
                action: "click".into(),
                target_name: "Open".into(),
                dom: Some(StepDomFacts { unresolved: true, ..Default::default() }),
                ..Default::default()
            },
            ..Default::default()
        };
        // An unresolved click that names no send word is read for payment and asks only when that finds one.
        let unresolved_plan = plan(&policy(), &unresolved).expect("plan").expect("payment is read");
        assert!(unresolved_plan.probes_payment() && !unresolved_plan.needs_ask(false) && unresolved_plan.needs_ask(true));
        // Language-independent DOM submit controls ask as submit regardless of label language.
        let korean_submit = ApprovalCommand {
            step: StepFacts {
                action: "click".into(),
                dom: Some(StepDomFacts { resolved: true, label: "제출".into(), text: "제출".into(), is_submit_control: true, ..Default::default() }),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(kinds_of(&korean_submit), Some(vec![Remember::Submit]));
        // Every button-like click probes payment; a non-send click asks only on certain payment (attended and unattended alike).
        let neutral_button = ApprovalCommand {
            step: StepFacts {
                action: "click".into(),
                dom: Some(StepDomFacts { resolved: true, text: "Continue".into(), is_button_like: true, ..Default::default() }),
                ..Default::default()
            },
            ..Default::default()
        };
        let planned_btn = plan(&policy(), &neutral_button).unwrap().expect("button-like click probes payment");
        assert!(planned_btn.probes_payment());
        assert!(!planned_btn.needs_ask(false));
        assert!(planned_btn.needs_ask(true));
        let unattended_btn = ApprovalCommand { unattended: true, ..neutral_button };
        let planned_unattended = plan(&policy(), &unattended_btn).unwrap().expect("unattended button-like click probes payment");
        assert!(!planned_unattended.needs_ask(false));
        assert!(planned_unattended.needs_ask(true));
    }

    #[test]
    fn enter_chords_and_typed_newlines_always_ask() {
        let mut fill = click("");
        fill.step.action = "fill".into();
        fill.step.submit = true;
        assert_eq!(kinds_of(&fill), Some(vec![Remember::Submit]));

        // Every Enter key or chord always asks as submit (rule 1: no cannot_send_on_enter exemption).
        for key in ["Enter", "ENTER", "Ctrl+Enter", "Control+Enter", "Meta+Enter", "Shift+Enter", "Alt+Enter", "Return", "NumpadEnter"] {
            let enter = ApprovalCommand {
                step: StepFacts {
                    action: "press".into(),
                    key: key.into(),
                    dom: Some(StepDomFacts { resolved: true, role: "textarea".into(), ..Default::default() }),
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(kinds_of(&enter), Some(vec![Remember::Submit]), "{key}");
        }

        // Typed text containing a newline (\n or \r) always asks as submit (rule 1).
        for text in ["hello\n", "line1\r\nline2", "\r"] {
            let typed = ApprovalCommand { step: StepFacts { action: "type".into(), value: Some(text.into()), ..Default::default() }, ..Default::default() };
            assert_eq!(kinds_of(&typed), Some(vec![Remember::Submit]), "{text:?}");
        }
        let plain_type =
            ApprovalCommand { step: StepFacts { action: "type".into(), value: Some("hello world".into()), ..Default::default() }, ..Default::default() };
        assert_eq!(kinds_of(&plain_type), None);

        let tab = ApprovalCommand {
            step: StepFacts {
                action: "press".into(),
                key: "Tab".into(),
                dom: Some(StepDomFacts { resolved: true, ..Default::default() }),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(kinds_of(&tab), None);
    }

    #[test]
    fn a_command_names_its_kinds_apart_in_first_seen_order() {
        let mut sequence = ApprovalCommand { step: StepFacts { action: "sequence".into(), ..Default::default() }, ..Default::default() };
        sequence.steps = vec![click("Send").step, StepFacts { action: "fill".into(), submit: true, ..Default::default() }, click("Post").step];
        assert_eq!(kinds_of(&sequence), Some(vec![Remember::Post, Remember::Submit]));
        let confirm = ActionPolicy::from_env(Some("click"), None, None, known);
        let both = plan(&confirm, &click("Send")).unwrap().unwrap();
        assert_eq!(both.kinds, vec![Remember::Post, Remember::Confirm]);
    }

    #[test]
    fn nothing_else_asks_by_default() {
        for action in ["snapshot", "navigate", "type", "fill"] {
            let command = ApprovalCommand { step: StepFacts { action: action.into(), ..Default::default() }, ..Default::default() };
            assert_eq!(kinds_of(&command), None, "{action}");
        }
    }

    #[test]
    fn the_opt_out_turns_defaults_off_but_certain_payment_still_asks() {
        for value in ["0", "false", "No", " OFF "] {
            let off = ActionPolicy::from_env(None, None, Some(value), known);
            let planned = plan(&off, &click("Send")).unwrap().expect("payment floor probes even with confirmSubmit=0");
            assert!(planned.probes_payment(), "{value}");
            assert!(!planned.needs_ask(false), "{value}");
            assert!(planned.needs_ask(true), "{value}");
            let unattended = ApprovalCommand { unattended: true, ..click("Send") };
            let planned_run = plan(&off, &unattended).unwrap().expect("unattended probes even with confirmSubmit=0");
            assert!(!planned_run.needs_ask(false), "{value}");
            assert!(planned_run.needs_ask(true), "{value}");
        }
        let on = ActionPolicy::from_env(None, None, Some("1"), known);
        assert!(plan(&on, &click("Send")).unwrap().unwrap().needs_ask(false));
        let named = ActionPolicy::from_env(Some("click"), None, Some("0"), known);
        assert_eq!(plan(&named, &click("Open")).unwrap().unwrap().kinds, vec![Remember::Confirm]);
        let upload = ApprovalCommand { step: StepFacts { action: "upload".into(), ..Default::default() }, ..Default::default() };
        let off = ActionPolicy::from_env(None, None, Some("off"), known);
        assert_eq!(plan(&off, &upload).unwrap(), None);
        assert_eq!(kinds_of(&upload), Some(vec![Remember::Upload]));
    }

    #[test]
    fn the_deny_policy_refuses_before_asking_and_a_bad_name_refuses_dispatch() {
        let deny = ActionPolicy::from_env(None, Some("click"), None, known);
        assert_eq!(plan(&deny, &click("Open")), Err(ApprovalError::DeniedByPolicy));
        let mut sequence = ApprovalCommand { step: StepFacts { action: "sequence".into(), ..Default::default() }, ..Default::default() };
        sequence.steps = vec![click("Open").step];
        assert_eq!(plan(&deny, &sequence), Err(ApprovalError::DeniedByPolicy));
        let all = ActionPolicy::from_env(None, Some("*"), None, known);
        assert_eq!(plan(&all, &sequence), Err(ApprovalError::DeniedByPolicy));
        let bad = ActionPolicy::from_env(Some("click, nope"), None, None, known);
        assert_eq!(plan(&bad, &click("Open")), Err(ApprovalError::InvalidPolicy));
        assert_eq!(ApprovalError::InvalidPolicy.to_string(), "invalid Browser Use action policy; refusing dispatch");
        assert_eq!(ApprovalError::DeniedByPolicy.to_string(), "Browser Use action is denied by policy; nothing was dispatched");
        let star = ActionPolicy::from_env(Some("*"), None, None, known);
        assert_eq!(plan(&star, &ApprovalCommand::default()).unwrap().unwrap().kinds, vec![Remember::Confirm]);
    }

    #[test]
    fn a_denial_is_worded_as_every_tool_denial_with_the_persons_note() {
        assert_eq!(
            browser_not_approved(""),
            "tool \"browser\" was not approved. Do not retry it or reach the same result another way unless the user asks for it again after this refusal; report it."
        );
        assert_eq!(
            browser_not_approved("  not now. "),
            "tool \"browser\" was not approved: not now. Do not retry it or reach the same result another way unless the user asks for it again after this refusal; report it."
        );
    }

    #[test]
    fn structured_steps_mask_unproven_or_secret_values_and_never_echo_values_in_details() {
        let mut sequence =
            ApprovalCommand { step: StepFacts { action: "sequence".into(), describe: "p17:1".into(), ..Default::default() }, ..Default::default() };
        sequence.steps = vec![
            StepFacts {
                action: "fill".into(),
                dom: Some(StepDomFacts { resolved: true, non_secret: true, label: "Title".into(), ..Default::default() }),
                value: Some("My Story".into()),
                describe: "p17-s670-e93".into(),
                raw_target: "ref=p17-s670-e93".into(),
                ..Default::default()
            },
            StepFacts {
                action: "fill".into(),
                dom: Some(StepDomFacts { resolved: true, label: "Password".into(), sensitive: true, ..Default::default() }),
                value: Some("super-secret-pass".into()),
                describe: "p17-s670-e94".into(),
                raw_target: "selector \"input[value='super-secret-pass']\"".into(),
                ..Default::default()
            },
            StepFacts {
                action: "click".into(),
                dom: Some(StepDomFacts { resolved: true, text: "Technology".into(), ..Default::default() }),
                target_selector: ".category-pill".into(),
                raw_target: "selector \".category-pill\" #2".into(),
                ..Default::default()
            },
            StepFacts { action: "click".into(), describe: "p17-s670-e95".into(), raw_target: "ref=p17-s670-e95".into(), ..Default::default() },
            StepFacts {
                action: "fill".into(),
                submit: true,
                target_selector: "input[placeholder='Add Tag…']".into(),
                raw_target: "selector \"input[placeholder='Add Tag…']\"".into(),
                value: Some("unproven-value".into()),
                ..Default::default()
            },
        ];
        let steps = build_approval_steps(&sequence);
        assert_eq!(steps.len(), 5);
        assert_eq!(
            (steps[0].verb, steps[0].label.as_str(), steps[0].value.as_deref(), steps[0].masked),
            (ApprovalStepVerb::Fill, "Title", Some("My Story"), false)
        );
        assert_eq!(
            (steps[1].verb, steps[1].label.as_str(), steps[1].value.as_deref(), steps[1].masked),
            (ApprovalStepVerb::Fill, "Password", Some("••••"), true)
        );
        assert_eq!((steps[2].verb, steps[2].label.as_str(), steps[2].low_risk), (ApprovalStepVerb::Click, "Technology", false));
        assert_eq!((steps[3].verb, steps[3].label.as_str(), steps[3].fallback), (ApprovalStepVerb::Click, "", None));
        // Without positive non_secret proof, value is masked even for non-secret-looking placeholder.
        assert_eq!(
            (steps[4].verb, steps[4].label.as_str(), steps[4].value.as_deref(), steps[4].masked, steps[4].submit),
            (ApprovalStepVerb::Fill, "Add Tag…", Some("••••"), true, true)
        );
        assert_eq!(describe_targets(&sequence), "Title");

        let details = describe_details(&sequence);
        assert!(details.contains("ref=p17-s670-e93"), "raw refs belong in details: {details}");
        assert!(!details.contains("super-secret-pass"), "secrets must be masked in details and locators too: {details}");
        assert!(!details.contains("unproven-value"), "unproven values must be masked in details too: {details}");
        assert!(details.contains("[value=\"••••\"]"), "locator value attribute masked: {details}");
        assert!(details.contains("value=\"••••\""), "masked placeholder in details: {details}");

        // Card numbers are masked by value shape even when probe reports non_secret.
        let fill = ApprovalCommand {
            step: StepFacts { action: "fill".into(), submit: true, ..Default::default() },
            fields: vec![
                StepFacts {
                    action: "fill".into(),
                    target_name: "Email".into(),
                    value: Some("a@b.test".into()),
                    dom: Some(StepDomFacts { resolved: true, non_secret: true, label: "Email".into(), ..Default::default() }),
                    ..Default::default()
                },
                StepFacts {
                    action: "fill".into(),
                    target_name: "Number".into(),
                    value: Some("4111 1111 1111 1111".into()),
                    dom: Some(StepDomFacts { resolved: true, non_secret: true, label: "Number".into(), ..Default::default() }),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let fill_steps = build_approval_steps(&fill);
        assert_eq!((fill_steps[0].value.as_deref(), fill_steps[0].masked), (Some("a@b.test"), false));
        assert_eq!((fill_steps[1].value.as_deref(), fill_steps[1].masked), (Some("••••"), true));
        assert!(!describe_details(&fill).contains("4111"), "card number masked in details too");
    }

    #[test]
    fn the_ask_carries_the_prompt_and_the_binding_of_the_step() {
        let mut command = click("Send");
        command.session_id = "sess_home_ann".into();
        command.session_life = "life-1".into();
        command.unattended = true;
        command.unattended_agent = "  ann ".into();
        let step = plan(&policy(), &command).unwrap().unwrap();
        assert!(step.probes_payment() && !step.is_upload());
        let facts =
            TargetFacts { url: "https://a.test/x".into(), document_id: "p:1".into(), command_json: "{\"a\":1}".into(), payment: true, ..Default::default() };
        let ask = classify(&step, &command, facts);
        assert_eq!(ask.kind, BrowserApprovalKind::Payment);
        assert!(ask.prompt.payment && ask.prompt.unattended);
        assert_eq!((ask.prompt.unattended_agent.as_str(), ask.prompt.session_life.as_str()), ("ann", "life-1"));
        assert_eq!(ask.prompt.kinds, vec![Remember::Post]);
        assert_eq!((ask.binding.url.as_str(), ask.binding.document_id.as_str()), ("https://a.test/x", "p:1"));
        assert_eq!(ask.binding.command_hash, command_hash("{\"a\":1}"));
        assert_ne!(ask.binding.command_hash, command_hash("{\"a\":2}"));
    }

    #[test]
    fn payment_evidence_counts_only_for_a_step_that_submits_or_posts() {
        let confirm = ActionPolicy::from_env(Some("click"), None, None, known);
        let step = plan(&confirm, &click("Open")).unwrap().unwrap();
        assert!(!step.probes_payment());
        let ask = classify(&step, &click("Open"), TargetFacts { payment: true, ..Default::default() });
        assert_eq!((ask.kind, ask.prompt.payment), (BrowserApprovalKind::Confirm, false));
    }

    #[test]
    fn an_upload_ask_lists_its_files_and_the_receiving_origin() {
        let command = ApprovalCommand { step: StepFacts { action: "upload".into(), ..Default::default() }, paths: vec!["/raw".into()], ..Default::default() };
        let step = plan(&policy(), &command).unwrap().unwrap();
        assert!(step.is_upload() && !step.probes_payment());
        let file = BoundFile { path: "C:\\tmp\\a b.txt".into(), size: 7, mtime: None, realpath: "C:\\tmp\\a b.txt".into() };
        let ask = classify(
            &step,
            &command,
            TargetFacts { files: vec![file], receiver_url: "https://up.test:8443/form?x=1".into(), receiver_key: "k".into(), ..Default::default() },
        );
        assert_eq!(ask.kind, BrowserApprovalKind::Upload);
        assert_eq!(ask.prompt.paths, vec!["C:\\tmp\\a b.txt".to_string()]);
        assert_eq!((ask.prompt.files[0].name.as_str(), ask.prompt.files[0].size), ("a b.txt", 7));
        assert_eq!(ask.prompt.receiver_origin, "https://up.test:8443");
        assert!(!ask.prompt.receiver_unconfirmed);
        let unconfirmed = classify(&step, &command, TargetFacts::default());
        assert_eq!(unconfirmed.prompt.receiver_origin, "");
        assert!(unconfirmed.prompt.receiver_unconfirmed);
    }

    #[test]
    fn an_origin_is_the_tuple_origin_or_empty() {
        assert_eq!(origin_of_url("https://a.test/x?y"), "https://a.test");
        assert_eq!(origin_of_url("http://a.test:81/"), "http://a.test:81");
        for opaque in ["file:///C:/x", "about:blank", "data:text/html,hi", "not a url", ""] {
            assert_eq!(origin_of_url(opaque), "", "{opaque}");
        }
    }

    fn parse_dom(value: Option<&Value>) -> Option<StepDomFacts> {
        let obj = value?.as_object()?;
        Some(StepDomFacts {
            resolved: obj.get("resolved").and_then(Value::as_bool).unwrap_or(false),
            unresolved: obj.get("unresolved").and_then(Value::as_bool).unwrap_or(false),
            in_iframe: obj.get("inIframe").and_then(Value::as_bool).unwrap_or(false),
            label: obj.get("label").and_then(Value::as_str).unwrap_or_default().to_owned(),
            text: obj.get("text").and_then(Value::as_str).unwrap_or_default().to_owned(),
            role: obj.get("role").and_then(Value::as_str).unwrap_or_default().to_owned(),
            sensitive: obj.get("sensitive").and_then(Value::as_bool).unwrap_or(false),
            non_secret: obj.get("nonSecret").and_then(Value::as_bool).unwrap_or(false),
            is_submit_control: obj.get("isSubmitControl").and_then(Value::as_bool).unwrap_or(false),
            is_button_like: obj.get("isButtonLike").and_then(Value::as_bool).unwrap_or(false),
            is_navigating_link: obj.get("isNavigatingLink").and_then(Value::as_bool).unwrap_or(false),
            has_credential_field: obj.get("hasCredentialField").and_then(Value::as_bool).unwrap_or(false),
            is_delete_form: obj.get("isDeleteForm").and_then(Value::as_bool).unwrap_or(false),
            receiver_url: obj.get("receiverUrl").and_then(Value::as_str).unwrap_or_default().to_owned(),
            element_key: obj.get("elementKey").and_then(Value::as_str).unwrap_or_default().to_owned(),
            ..Default::default()
        })
    }

    fn parse_step(value: &Value) -> StepFacts {
        let target = value.get("target").and_then(Value::as_object);
        let text_val = value.get("text").or_else(|| value.get("value")).and_then(Value::as_str).map(str::to_owned);
        StepFacts {
            action: value.get("action").and_then(Value::as_str).unwrap_or_default().to_owned(),
            submit: value.get("submit") == Some(&Value::Bool(true)),
            key: value.get("key").and_then(Value::as_str).unwrap_or_default().to_owned(),
            button: value.get("button").and_then(Value::as_str).unwrap_or_default().to_owned(),
            target_name: target.and_then(|t| t.get("name")).and_then(Value::as_str).unwrap_or_default().to_owned(),
            target_role: target.and_then(|t| t.get("role")).and_then(Value::as_str).unwrap_or_default().to_owned(),
            target_selector: target.and_then(|t| t.get("selector")).and_then(Value::as_str).unwrap_or_default().to_owned(),
            value: text_val,
            sensitive: value.get("sensitive") == Some(&Value::Bool(true)),
            dom: parse_dom(value.get("dom")),
            ..Default::default()
        }
    }

    fn parse_payment_fixture(value: &Value) -> bool {
        value == &Value::Bool(true)
    }

    #[test]
    fn shared_classification_corpus_matches_desktop() {
        let raw = include_str!("../../../../../../apps/desktop/src/main/browser/fixtures/approval-classification.json");
        let corpus: Value = serde_json::from_str(raw).expect("valid fixture json");
        for entry in corpus["cases"].as_array().expect("cases array") {
            let name = entry["name"].as_str().expect("case name");
            let pol = &entry["policy"];
            let confirm_submit = match pol.get("confirmSubmit").and_then(Value::as_bool) {
                Some(false) => Some("0"),
                _ => None,
            };
            let policy = ActionPolicy::from_env(
                pol.get("confirmActions").and_then(Value::as_str),
                pol.get("denyActions").and_then(Value::as_str),
                confirm_submit,
                known,
            );
            let cmd = &entry["command"];
            let steps = cmd.get("steps").and_then(Value::as_array).map(|arr| arr.iter().map(parse_step).collect()).unwrap_or_default();
            let fields = cmd
                .get("fields")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|f| {
                            let mut s = parse_step(f);
                            if normalized_action(&s.action).is_empty() {
                                s.action = "fill".to_owned();
                            }
                            s
                        })
                        .collect()
                })
                .unwrap_or_default();
            let unattended = cmd.get("unattended_run") == Some(&Value::Bool(true));
            let command = ApprovalCommand { step: parse_step(cmd), steps, fields, unattended, ..Default::default() };
            let outcome = entry["expect"]["outcome"].as_str().expect("outcome");
            let payment = parse_payment_fixture(&entry["paymentEvidence"]);
            match plan(&policy, &command) {
                Err(error) => {
                    assert_eq!(outcome, "refused", "{name}: unexpected error {error}");
                    let expected = entry["expect"]["error"].as_str().unwrap_or_default();
                    if expected == "denied" {
                        assert_eq!(error, ApprovalError::DeniedByPolicy, "{name}");
                    } else {
                        assert_eq!(error, ApprovalError::InvalidPolicy, "{name}");
                    }
                }
                Ok(None) => assert_eq!(outcome, "none", "{name}"),
                Ok(Some(planned)) => {
                    if !planned.needs_ask(payment) {
                        assert_eq!(outcome, "none", "{name}");
                        continue;
                    }
                    assert_eq!(outcome, "ask", "{name}");
                    let is_upload = planned.is_upload();
                    let ask = classify(
                        &planned,
                        &command,
                        TargetFacts {
                            url: "https://fixture.example/".to_owned(),
                            receiver_url: if is_upload { "https://fixture.example/f".to_owned() } else { String::new() },
                            payment,
                            ..Default::default()
                        },
                    );
                    let got_kinds: Vec<&str> = ask
                        .prompt
                        .kinds
                        .iter()
                        .map(|k| match k {
                            Remember::Submit => "submit",
                            Remember::Post => "post",
                            Remember::Upload => "upload",
                            Remember::Confirm => "confirm",
                        })
                        .collect();
                    let want_kinds: Vec<&str> = entry["expect"]["kinds"].as_array().expect("kinds").iter().map(|v| v.as_str().unwrap()).collect();
                    assert_eq!(got_kinds, want_kinds, "{name}");
                    assert_eq!(ask.prompt.payment, entry["expect"]["payment"].as_bool().unwrap_or(false), "{name}");
                    if let Some(want_risk) = entry["expect"].get("submitRisk").and_then(Value::as_str) {
                        let got_risk = match ask.prompt.submit_risk {
                            SubmitRisk::Clear => "clear",
                            SubmitRisk::Credential => "credential",
                            SubmitRisk::Delete => "delete",
                            SubmitRisk::Uncertain => "uncertain",
                        };
                        assert_eq!(got_risk, want_risk, "{name}");
                    }
                    if let Some(want_target) = entry["expect"].get("target").and_then(Value::as_str) {
                        assert_eq!(ask.prompt.target, want_target, "{name}");
                    }
                    if let Some(want_steps) = entry["expect"].get("steps") {
                        let got_steps = serde_json::to_value(&ask.prompt.steps).expect("serialize steps");
                        assert_eq!(&got_steps, want_steps, "{name}");
                    }
                    if let Some(contains) = entry["expect"].get("detailsContains").and_then(Value::as_array) {
                        for needle in contains.iter().filter_map(Value::as_str) {
                            assert!(ask.prompt.details.contains(needle), "{name}: details missing {needle:?}: {}", ask.prompt.details);
                        }
                    }
                    if let Some(excludes) = entry["expect"].get("detailsExcludes").and_then(Value::as_array) {
                        for needle in excludes.iter().filter_map(Value::as_str) {
                            assert!(!ask.prompt.details.contains(needle), "{name}: details leaked {needle:?}: {}", ask.prompt.details);
                        }
                    }
                    if let Some(want_origin) = entry["expect"].get("receiverOrigin").and_then(Value::as_str) {
                        assert_eq!(ask.prompt.receiver_origin, want_origin, "{name}");
                    }
                    if let Some(want_unconfirmed) = entry["expect"].get("receiverUnconfirmed").and_then(Value::as_bool) {
                        assert_eq!(ask.prompt.receiver_unconfirmed, want_unconfirmed, "{name}");
                    }
                }
            }
        }
    }

    #[test]
    fn click_only_submit_populates_metadata_target_box_and_masked_form_fields() {
        let mut command = click("Submit");
        command.step.dom = Some(StepDomFacts {
            resolved: true,
            label: "Submit".into(),
            text: "Submit".into(),
            is_submit_control: true,
            element_key: "el-1".into(),
            rect: Some(BrowserApprovalBox { x: 100, y: 200, width: 120, height: 40 }),
            viewport: Some(ApprovalViewport { width: 1280, height: 720 }),
            form_fields: vec![
                InspectedFormField { label: "Subject".into(), value: "Hello".into(), sensitive: false, non_secret: true, masked: false },
                InspectedFormField { label: "Password".into(), value: "s3cr3t".into(), sensitive: true, non_secret: false, masked: true },
                InspectedFormField { label: "API Key".into(), value: "sk-123".into(), sensitive: false, non_secret: true, masked: false },
                InspectedFormField { label: "Notes".into(), value: "4111 1111 1111 1111".into(), sensitive: false, non_secret: true, masked: false },
                InspectedFormField { label: "Unknown".into(), value: "unconfirmed".into(), sensitive: false, non_secret: false, masked: false },
            ],
            ..Default::default()
        });
        let planned = plan(&policy(), &command).unwrap().unwrap();
        let favicon = "data:image/png;base64,iVBORw0KGgo=";
        let ask = classify(
            &planned,
            &command,
            TargetFacts {
                url: "https://example.test/contact".into(),
                document_id: "p1:1".into(),
                page_title: "  Contact   Us  ".into(),
                favicon: Some(favicon.into()),
                page_id: "p1".into(),
                page_background: true,
                ..Default::default()
            },
        );
        assert_eq!(ask.prompt.page_title.as_deref(), Some("Contact Us"));
        assert_eq!(ask.prompt.favicon.as_deref(), Some(favicon));
        assert_eq!(ask.prompt.page_id, "p1");
        assert!(ask.prompt.page_background);
        assert_eq!(ask.prompt.target_rect, Some(BrowserApprovalBox { x: 100, y: 200, width: 120, height: 40 }));
        assert_eq!(ask.prompt.viewport, Some(ApprovalViewport { width: 1280, height: 720 }));
        assert_eq!(
            ask.prompt.form_fields,
            vec![
                BrowserApprovalFormField { label: "Subject".into(), value: "Hello".into(), masked: None },
                BrowserApprovalFormField { label: "Password".into(), value: MASKED_VALUE.into(), masked: Some(true) },
                BrowserApprovalFormField { label: "API Key".into(), value: MASKED_VALUE.into(), masked: Some(true) },
                BrowserApprovalFormField { label: "Notes".into(), value: MASKED_VALUE.into(), masked: Some(true) },
                BrowserApprovalFormField { label: "Unknown".into(), value: MASKED_VALUE.into(), masked: Some(true) },
            ]
        );
        // Unsafe favicon URLs are dropped rather than forwarded.
        let bad = classify(
            &planned,
            &command,
            TargetFacts { url: "https://example.test/contact".into(), favicon: Some("https://evil.test/x.png".into()), ..Default::default() },
        );
        assert_eq!(bad.prompt.favicon, None);
    }

    #[test]
    fn post_labelled_native_submit_control_is_classified_as_post() {
        for label in ["Post comment", "Publish", "Reply", "Comment", "Tweet"] {
            let cmd = ApprovalCommand {
                step: StepFacts {
                    action: "click".into(),
                    dom: Some(StepDomFacts { resolved: true, label: label.into(), text: label.into(), is_submit_control: true, ..Default::default() }),
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(kinds_of(&cmd), Some(vec![Remember::Post]), "{label}");
        }
        for label in ["Submit", "Create account", "Search", "제출"] {
            let cmd = ApprovalCommand {
                step: StepFacts {
                    action: "click".into(),
                    dom: Some(StepDomFacts { resolved: true, label: label.into(), text: label.into(), is_submit_control: true, ..Default::default() }),
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(kinds_of(&cmd), Some(vec![Remember::Submit]), "{label}");
        }
    }

    #[test]
    fn submit_risk_comes_strictly_from_structural_dom_evidence() {
        let submit_click = |dom: Option<StepDomFacts>| {
            let mut cmd = click("Continue");
            cmd.step.submit = true;
            cmd.step.dom = dom;
            let planned = plan(&policy(), &cmd).unwrap().unwrap();
            classify(&planned, &cmd, TargetFacts { url: "https://app.test/settings".into(), document_id: "p:1".into(), ..Default::default() })
                .prompt
                .submit_risk
        };
        assert_eq!(
            submit_click(Some(StepDomFacts { resolved: true, role: "button".into(), is_submit_control: true, ..Default::default() })),
            SubmitRisk::Clear
        );
        assert_eq!(
            submit_click(Some(StepDomFacts {
                resolved: true,
                role: "button".into(),
                is_submit_control: true,
                has_credential_field: true,
                ..Default::default()
            })),
            SubmitRisk::Credential
        );
        assert_eq!(
            submit_click(Some(StepDomFacts { resolved: true, role: "button".into(), is_submit_control: true, is_delete_form: true, ..Default::default() })),
            SubmitRisk::Delete
        );
        assert_eq!(
            submit_click(Some(StepDomFacts {
                resolved: true,
                role: "button".into(),
                is_submit_control: true,
                has_credential_field: true,
                is_delete_form: true,
                ..Default::default()
            })),
            SubmitRisk::Delete,
            "delete method wins over credential when both are present"
        );
        assert_eq!(submit_click(None), SubmitRisk::Uncertain);
        assert_eq!(submit_click(Some(StepDomFacts { unresolved: true, ..Default::default() })), SubmitRisk::Uncertain);
        assert_eq!(submit_click(Some(StepDomFacts { resolved: true, role: "document".into(), ..Default::default() })), SubmitRisk::Uncertain);
    }

    #[test]
    fn named_button_label_reaches_card_and_unlabeled_elements_use_specific_fallbacks() {
        let mut named = click("");
        named.step.dom = Some(StepDomFacts {
            resolved: true,
            role: "button".into(),
            label: "계속".into(),
            text: "계속".into(),
            is_submit_control: true,
            is_button_like: true,
            ..Default::default()
        });
        let planned = plan(&policy(), &named).unwrap().unwrap();
        let ask = classify(
            &planned,
            &named,
            TargetFacts { url: "https://accounts.google.com/signin/oauth/id".into(), document_id: "p:1".into(), ..Default::default() },
        );
        assert_eq!(ask.prompt.target, "계속");
        assert_eq!(ask.prompt.steps.len(), 1);
        assert_eq!(ask.prompt.steps[0].label, "계속");
        assert_eq!(ask.prompt.steps[0].fallback, Some(ApprovalFallbackKind::Button));

        let mut seq = ApprovalCommand { step: StepFacts { action: "sequence".into(), ..Default::default() }, ..Default::default() };
        seq.steps = vec![
            StepFacts {
                action: "click".into(),
                dom: Some(StepDomFacts { resolved: true, role: "button".into(), is_button_like: true, ..Default::default() }),
                ..Default::default()
            },
            StepFacts {
                action: "click".into(),
                dom: Some(StepDomFacts { resolved: true, role: "link".into(), is_navigating_link: true, ..Default::default() }),
                ..Default::default()
            },
            StepFacts {
                action: "click".into(),
                dom: Some(StepDomFacts { resolved: true, role: "checkbox".into(), ..Default::default() }),
                ..Default::default()
            },
            StepFacts { action: "click".into(), dom: Some(StepDomFacts { resolved: true, role: "radio".into(), ..Default::default() }), ..Default::default() },
            StepFacts { action: "click".into(), dom: Some(StepDomFacts { resolved: true, role: "switch".into(), ..Default::default() }), ..Default::default() },
            StepFacts { action: "click".into(), dom: Some(StepDomFacts { resolved: true, role: "tab".into(), ..Default::default() }), ..Default::default() },
            StepFacts {
                action: "click".into(),
                dom: Some(StepDomFacts { resolved: true, role: "menuitem".into(), ..Default::default() }),
                ..Default::default()
            },
            StepFacts {
                action: "click".into(),
                dom: Some(StepDomFacts { resolved: true, role: "combobox".into(), ..Default::default() }),
                ..Default::default()
            },
            StepFacts { action: "click".into(), dom: Some(StepDomFacts { resolved: true, role: "div".into(), ..Default::default() }), ..Default::default() },
            StepFacts { action: "click".into(), dom: Some(StepDomFacts { resolved: true, role: "img".into(), ..Default::default() }), ..Default::default() },
            StepFacts { action: "click".into(), dom: Some(StepDomFacts { resolved: false, unresolved: true, ..Default::default() }), ..Default::default() },
        ];
        let fallbacks: Vec<Option<ApprovalFallbackKind>> = build_approval_steps(&seq).into_iter().map(|s| s.fallback).collect();
        assert_eq!(
            fallbacks,
            vec![
                Some(ApprovalFallbackKind::Button),
                Some(ApprovalFallbackKind::Link),
                Some(ApprovalFallbackKind::Checkbox),
                Some(ApprovalFallbackKind::Radio),
                Some(ApprovalFallbackKind::Switch),
                Some(ApprovalFallbackKind::Tab),
                Some(ApprovalFallbackKind::MenuItem),
                Some(ApprovalFallbackKind::Select),
                None,
                None,
                None,
            ]
        );
    }

    #[test]
    fn clean_page_title_drops_titles_matching_the_page_url() {
        let callback = "http://127.0.0.1:55322/signin/callback?email=a%40b.com&code=secret123#frag";
        assert_eq!(clean_page_title("127.0.0.1:55322/signin/callback?email=a%40b.com&code=secret123#frag", callback), None);
        assert_eq!(clean_page_title(callback, callback), None);
        assert_eq!(clean_page_title("127.0.0.1:55322/signin/callback", callback), None);
        assert_eq!(clean_page_title("Sign in - Callback", callback).as_deref(), Some("Sign in - Callback"));
        assert_eq!(clean_page_title("example.com - Home", "https://example.com/").as_deref(), Some("example.com - Home"));
        assert_eq!(clean_page_title("example.com/?token=abc#h", "https://www.example.com/?token=abc#h"), None);

        // IDN host: Unicode title vs punycode URL (and vice versa).
        let idn_url = "http://xn--bcher-kva.localhost:55322/p?email=a%40b.com&code=secret#frag";
        assert_eq!(clean_page_title("bücher.localhost:55322/p?email=a%40b.com&code=secret#frag", idn_url), None);
        assert_eq!(clean_page_title("http://bücher.localhost:55322/p?email=a%40b.com", idn_url), None);
        assert_eq!(clean_page_title("xn--bcher-kva.localhost:55322/p", "http://bücher.localhost:55322/p?x=1"), None);
        assert_eq!(clean_page_title("Bücher — Online Shop", idn_url).as_deref(), Some("Bücher — Online Shop"));

        // Middle-truncated >4096-char URLs (with query tail or elided `?`, plus IDN).
        let a5000 = "a".repeat(5000);
        let a2000 = "a".repeat(2000);
        let a2500 = "a".repeat(2500);
        let b2500 = "b".repeat(2500);
        let b2000 = "b".repeat(2000);
        let long_path_url = format!("http://127.0.0.1:55322/{a5000}?email=a%40b.com&code=secret#frag");
        let middle_trunc_path = format!("127.0.0.1:55322/{a2000}…{a2000}?email=a%40b.com&code=secret#frag");
        assert_eq!(clean_page_title(&middle_trunc_path, &long_path_url), None);
        let middle_trunc_dots = format!("127.0.0.1:55322/{a2000}...{a2000}?email=a%40b.com");
        assert_eq!(clean_page_title(&middle_trunc_dots, &long_path_url), None);
        let long_split_url = format!("http://127.0.0.1:55322/{a2500}?{b2500}&email=a%40b.com");
        let middle_elided_q = format!("127.0.0.1:55322/{a2000}…{b2000}&email=a%40b.com");
        assert_eq!(clean_page_title(&middle_elided_q, &long_split_url), None);
        let long_idn_url = format!("http://xn--bcher-kva.localhost:55322/{a5000}?email=a%40b.com");
        let middle_trunc_idn = format!("bücher.localhost:55322/{a2000}…{a2000}?email=a%40b.com");
        assert_eq!(clean_page_title(&middle_trunc_idn, &long_idn_url), None);
        assert_eq!(clean_page_title("Loading… please wait", &long_path_url).as_deref(), Some("Loading… please wait"));
        assert_eq!(clean_page_title("example.com/docs… Read more", "https://example.com/docs/intro").as_deref(), Some("example.com/docs… Read more"));

        let cmd = click("Submit");
        let planned = plan(&policy(), &cmd).unwrap().unwrap();
        let ask = classify(
            &planned,
            &cmd,
            TargetFacts {
                url: callback.into(),
                page_title: "127.0.0.1:55322/signin/callback?email=a%40b.com&code=secret123#frag".into(),
                ..Default::default()
            },
        );
        assert_eq!(ask.prompt.page_title, None, "URL-as-title must not enter prompt.page_title");
    }

    #[test]
    fn build_approval_steps_marks_only_the_step_whose_box_is_drawn() {
        let vp = Some(ApprovalViewport { width: 1280, height: 720 });
        let box_a = Some(BrowserApprovalBox { x: 10, y: 10, width: 40, height: 20 });
        let box_b = Some(BrowserApprovalBox { x: 100, y: 200, width: 80, height: 32 });
        let mut seq = ApprovalCommand::default();
        seq.step.action = "sequence".into();
        seq.steps = vec![
            StepFacts {
                action: "click".into(),
                dom: Some(StepDomFacts { resolved: true, role: "div".into(), rect: box_a, viewport: vp, ..Default::default() }),
                ..Default::default()
            },
            StepFacts {
                action: "click".into(),
                submit: true,
                dom: Some(StepDomFacts { resolved: true, role: "div".into(), rect: box_b, viewport: vp, ..Default::default() }),
                ..Default::default()
            },
        ];
        assert_eq!(primary_target_box(&seq), Some((box_b.unwrap(), vp.unwrap())));
        let steps = build_approval_steps(&seq);
        assert_eq!(steps.iter().map(|s| s.marked).collect::<Vec<_>>(), vec![false, true]);

        // When the gated step has no box, primary_target_box falls back to the earlier step and marks only it.
        seq.steps[1].dom = Some(StepDomFacts { resolved: false, unresolved: true, ..Default::default() });
        assert_eq!(primary_target_box(&seq), Some((box_a.unwrap(), vp.unwrap())));
        let fallback_steps = build_approval_steps(&seq);
        assert_eq!(fallback_steps.iter().map(|s| s.marked).collect::<Vec<_>>(), vec![true, false]);
    }

    #[test]
    fn space_press_activates_focused_button_like_a_click_and_ignores_textboxes() {
        assert!(is_space_key(" "));
        assert!(is_space_key("Space"));
        assert!(is_space_key("spacebar"));
        assert!(!is_space_key("Shift+Space"));
        assert!(!is_space_key("Enter"));

        let space_with = |dom: Option<StepDomFacts>| StepFacts { action: "press".into(), key: "Space".into(), dom, ..Default::default() };
        let pay_submit = space_with(Some(StepDomFacts {
            resolved: true,
            role: "button".into(),
            label: "Pay $50".into(),
            text: "Pay $50".into(),
            is_submit_control: true,
            is_button_like: true,
            ..Default::default()
        }));
        assert_eq!(step_kind(&pay_submit), Some(Remember::Submit));
        assert!(step_probes_payment(&pay_submit));

        let send_btn = space_with(Some(StepDomFacts {
            resolved: true,
            role: "button".into(),
            label: "Send".into(),
            text: "Send".into(),
            is_button_like: true,
            ..Default::default()
        }));
        assert_eq!(step_kind(&send_btn), Some(Remember::Post));
        assert!(step_probes_payment(&send_btn));

        let coupon_btn = space_with(Some(StepDomFacts {
            resolved: true,
            role: "button".into(),
            label: "Apply coupon".into(),
            text: "Apply coupon".into(),
            is_button_like: true,
            ..Default::default()
        }));
        assert_eq!(step_kind(&coupon_btn), None);
        assert!(step_probes_payment(&coupon_btn));

        let textbox = space_with(Some(StepDomFacts { resolved: true, role: "textbox".into(), label: "Card number".into(), ..Default::default() }));
        assert_eq!(step_kind(&textbox), None);
        assert!(!step_probes_payment(&textbox));

        let doc_root = space_with(Some(StepDomFacts { resolved: true, role: "document".into(), ..Default::default() }));
        assert_eq!(step_kind(&doc_root), None);
        assert!(!step_probes_payment(&doc_root));
    }

    #[test]
    fn iframe_and_unresolved_non_send_clicks_and_space_do_not_ask_as_post() {
        let cookie_iframe = ApprovalCommand {
            step: StepFacts {
                action: "click".into(),
                target_name: "Accept all cookies".into(),
                dom: Some(StepDomFacts { resolved: false, in_iframe: true, ..Default::default() }),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(step_kind(&cookie_iframe.step), None);
        assert!(step_probes_payment(&cookie_iframe.step));
        let cookie_plan = plan(&policy(), &cookie_iframe).unwrap().unwrap();
        assert!(!cookie_plan.needs_ask(false), "non-payment iframe click must not ask");

        let unresolved_menu = ApprovalCommand {
            step: StepFacts {
                action: "click".into(),
                target_name: "Open menu".into(),
                dom: Some(StepDomFacts { resolved: false, unresolved: true, ..Default::default() }),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(step_kind(&unresolved_menu.step), None);
        assert!(!plan(&policy(), &unresolved_menu).unwrap().unwrap().needs_ask(false));

        let iframe_space = ApprovalCommand {
            step: StepFacts {
                action: "press".into(),
                key: "Space".into(),
                dom: Some(StepDomFacts { resolved: false, in_iframe: true, ..Default::default() }),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(step_kind(&iframe_space.step), None);
        assert!(!plan(&policy(), &iframe_space).unwrap().unwrap().needs_ask(false));

        let iframe_send = ApprovalCommand {
            step: StepFacts {
                action: "click".into(),
                target_name: "Send".into(),
                dom: Some(StepDomFacts { resolved: false, in_iframe: true, ..Default::default() }),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(step_kind(&iframe_send.step), Some(Remember::Post));
        let send_plan = plan(&policy(), &iframe_send).unwrap().unwrap();
        assert!(send_plan.needs_ask(false));
        let ask = classify(&send_plan, &iframe_send, TargetFacts { url: "https://example.test/chat".into(), ..Default::default() });
        assert_eq!(ask.prompt.kinds, vec![Remember::Post]);
        assert!(ask.prompt.receiver_unconfirmed);
    }
}

impl std::error::Error for ApprovalError {}
