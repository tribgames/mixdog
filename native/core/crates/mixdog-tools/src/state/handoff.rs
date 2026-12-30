//! `handoff_user`: a page or app step only the user can supply. `secret`: the user types a
//! value into a bound field on the desktop (only the fill outcome travels). `takeover`: the user
//! does a step and says done, with the value the step ends in when the agent named one: it is
//! bound before the card and filled as a secret is. Either card may be answered with the user's
//! own instruction instead.

use std::sync::Arc;
use std::time::Duration;

use crate::orch::util::JsStr;
use async_trait::async_trait;
use mixdog_core_api::domain::approval::ApprovalAsk;
use mixdog_core_api::domain::approval::ApprovalKind;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_protocol::ApprovalResolution;
use mixdog_protocol::HumanGateResponse;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ThreadId;
use serde_json::Value;
use serde_json::json;
use url::Url;

use crate::desktop::host::HostCommands;
use crate::orch::ports::CallerFacts;
use crate::orch::util::action_failed;
use crate::orch::util::cancelled;
use crate::orch::util::invalid;
use crate::orch::util::spec_from_def;
use crate::orch::util::text;
use mixdog_core_api::domain::tool::ToolError;

/// How long a generic or computer secret card waits for its answer.
pub const SECRET_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
/// What a browser secret's bound field is: every one is a step of a sign-in.
pub const SIGN_IN_FORMS: [&str; 4] = ["login", "password", "new-password", "otp"];
/// The reason of a secret card's answer that takes its page over instead.
const SELF_REASON: &str = "self";
/// The longest words that answer a card in place of done or cancel (`shared/handoff-answer.ts` `MAX_INSTEAD_LENGTH`).
pub const MAX_INSTEAD_LENGTH: usize = 4_000;
/// What the user's own words follow in the result: whether the step was done is not theirs to have said. Clients read a
/// finished hand-over's words after it (`shared/handoff-answer.ts` `INSTEAD_LEAD`).
const INSTEAD_LEAD: &str = "The user answered this step with an instruction of their own; whether the step was done is not said. Follow it:\n";
/// How the request id of a takeover's value begins, which tells it from a secret card's: a paired phone may hand over this one
/// alone, and its binding outlives the takeover's longer wait.
pub const STEP_VALUE_ID: &str = "secret_step-";
const HANDOFF_OUTCOMES: [&str; 6] = ["entered", "user_skipped", "no_field", "page_changed", "blocked", "expired"];
/// A takeover nobody finishes ends on its own after this long (`TAKEOVER_EXPIRY_MS`, `takeover-gate.ts`).
pub const TAKEOVER_EXPIRY: Duration = Duration::from_secs(15 * 60);
/// The settle reason of a takeover that expired.
const TAKEOVER_EXPIRED_REASON: &str = "expired";
const UNATTENDED_TAKEOVER: &str =
    "Nobody is present in this routine run, so it ends here and the user is told what needs them. Stop; do not retry or work around this step.";
const NO_TAKEOVER: &str =
    "Blocked: nobody can take over in this session, so this step was not done. Stop and tell the user what needs them; do not work around it.";

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LoginPage {
    pub url: String,
    pub origin: String,
}

/// A login takeover's sign-in page: https, or http on loopback only; never embedded
/// credentials.
pub fn login_page_url(value: &str) -> Option<LoginPage> {
    if value.js_trim().is_empty() || value.js_len() > 2048 {
        return None;
    }
    let parsed = Url::parse(value.js_trim()).ok()?;
    let host = parsed.host_str()?.trim_start_matches('[').trim_end_matches(']').to_lowercase();
    let loopback = host == "localhost"
        || host.ends_with(".localhost")
        || host == "::1"
        || (host.starts_with("127.") && host.split('.').count() == 4 && host.split('.').all(|p| p.parse::<u16>().is_ok()));
    let scheme_ok = parsed.scheme() == "https" || (parsed.scheme() == "http" && loopback);
    if !scheme_ok || !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    Some(LoginPage { url: parsed.as_str().to_owned(), origin: parsed.origin().ascii_serialization() })
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Identity {
    pub tab: String,
    pub window_id: String,
    pub app: String,
    pub reference: String,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Handoff {
    pub secret: bool,
    pub surface: String,
    pub target: String,
    pub field: String,
    pub instructions: String,
    pub identity: Identity,
    pub need: String,
    pub login: Option<LoginPage>,
    /// The value a takeover ends in, as the secret it is bound and filled as; `target` is what the card calls it.
    pub value: Option<Box<Handoff>>,
}

fn is_token(value: &str) -> bool {
    !value.is_empty() && value.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '#' | '@' | '-'))
}

type Fields = serde_json::Map<String, Value>;

fn short_text(fields: &Fields, key: &str, limit: usize) -> String {
    fields.get(key).and_then(Value::as_str).map(|s| mixdog_js::slice_utf16(s.js_trim(), limit)).unwrap_or_default()
}

fn token(fields: &Fields, key: &str, limit: usize) -> String {
    let v = fields.get(key).and_then(Value::as_str).map(mixdog_js::js_trim).unwrap_or_default();
    if !v.is_empty() && v.js_len() <= limit && is_token(v) { v.to_owned() } else { String::new() }
}

/// The value a takeover ends in: an app field when it names a `ref`, or when the takeover is an app's and it names no tab;
/// else a page's. Its window or tab is the takeover's unless it names its own.
fn step_value(value: &Fields, surface: &str, identity: &Identity) -> Result<Handoff, String> {
    let name = short_text(value, "name", 80);
    if name.is_empty() {
        return Err("handoff_user value needs a name".to_owned());
    }
    let own = |key: &str, limit: usize, takeovers: &str| Some(token(value, key, limit)).filter(|t| !t.is_empty()).unwrap_or_else(|| takeovers.to_owned());
    let (reference, tab) = (token(value, "ref", 64), token(value, "tab", 64));
    let (surface, identity) = if !reference.is_empty() || (surface == "computer" && tab.is_empty()) {
        let window_id = own("window_id", 128, &identity.window_id);
        if window_id.is_empty() || reference.is_empty() {
            return Err("handoff_user value in an app needs a valid window_id and ref".to_owned());
        }
        ("computer", Identity { window_id, reference, ..Identity::default() })
    } else {
        ("browser", Identity { tab: own("tab", 64, &identity.tab), ..Identity::default() })
    };
    let field = Some(short_text(value, "field", 80)).filter(|field| !field.is_empty()).unwrap_or_else(|| name.clone());
    Ok(Handoff {
        secret: true,
        surface: surface.to_owned(),
        target: name,
        field,
        instructions: String::new(),
        identity,
        need: "action".to_owned(),
        login: None,
        value: None,
    })
}

/// The handoff of a `handoff_user` call, validated with the existing wordings.
pub fn validate(args: &Value) -> Result<Handoff, String> {
    let handoff = match args.get("handoff") {
        None | Some(Value::Null) => return Err("handoff_user needs a handoff".to_owned()),
        Some(Value::Object(o)) => o,
        Some(_) => return Err("handoff_user handoff must be an object".to_owned()),
    };
    let kind = handoff.get("kind").and_then(Value::as_str);
    let secret = match kind {
        Some("secret") => true,
        Some("takeover") => false,
        _ => return Err("handoff_user handoff kind is secret or takeover".to_owned()),
    };
    let surface = match handoff.get("surface").and_then(Value::as_str) {
        Some(s @ ("browser" | "computer")) => s.to_owned(),
        _ => return Err("handoff_user handoff surface is browser or computer".to_owned()),
    };
    let text = |key: &str, limit: usize| short_text(handoff, key, limit);
    if !secret && text("instructions", 2000).is_empty() {
        return Err("handoff_user takeover needs instructions".to_owned());
    }
    let login = match handoff.get("purpose") {
        None | Some(Value::Null) => None,
        Some(p) => {
            if p.as_str() != Some("login") || secret || surface != "browser" {
                return Err("handoff_user purpose login is a browser takeover".to_owned());
            }
            let url = handoff.get("url").and_then(Value::as_str).unwrap_or_default();
            Some(login_page_url(url).ok_or("handoff_user login needs an https url (http only on localhost)")?)
        }
    };
    let need = match handoff.get("need").and_then(Value::as_str) {
        Some(n @ ("sign_in" | "action" | "confirmation")) => n.to_owned(),
        _ if login.is_some() => "sign_in".to_owned(),
        _ => "action".to_owned(),
    };
    let token = |key: &str, limit: usize| token(handoff, key, limit);
    let identity = if surface == "browser" {
        Identity { tab: token("tab", 64), ..Identity::default() }
    } else {
        let app = handoff.get("app").and_then(Value::as_str).map(|a| mixdog_js::slice_utf16(a.replace(['\r', '\n'], " ").js_trim(), 120)).unwrap_or_default();
        Identity { window_id: token("window_id", 128), app, reference: if secret { token("ref", 64) } else { String::new() }, ..Identity::default() }
    };
    if secret && surface == "computer" && (identity.window_id.is_empty() || identity.reference.is_empty()) {
        return Err("handoff_user computer secret needs a valid window_id and ref".to_owned());
    }
    let value = match handoff.get("value") {
        None | Some(Value::Null) => None,
        // The sign-in's own card has no field for it.
        Some(Value::Object(_)) if login.is_some() => {
            return Err("handoff_user login takes no value: hand over the sign-in alone, then ask for the value in a second takeover without purpose, once its field is open"
                .to_owned());
        }
        Some(Value::Object(value)) if !secret => Some(Box::new(step_value(value, &surface, &identity)?)),
        Some(_) => return Err("handoff_user value is an object of a takeover".to_owned()),
    };
    Ok(Handoff {
        secret,
        surface,
        target: text("target", 200),
        field: text("field", 80),
        instructions: text("instructions", 2000),
        identity,
        need,
        login,
        value,
    })
}

/// The site a takeover is about: the first host its target (or instructions) names, else the
/// target as the model wrote it.
pub fn handoff_site(handoff: &Handoff) -> String {
    if let Some(login) = &handoff.login {
        return Url::parse(&login.url).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default();
    }
    let host = mixdog_js::JsRegex::new_static(r"\b((?:[a-z0-9-]+\.)+[a-z]{2,})\b", "i");
    for text in [&handoff.target, &handoff.instructions] {
        if let Some(m) = host.captures(text).and_then(|c| c.get(1)) {
            return m.to_lowercase();
        }
    }
    handoff.target.js_trim().to_owned()
}

/// A page address as the agent may see it: origin and path, no query or fragment.
fn fact_url(value: &str) -> String {
    match Url::parse(value) {
        Ok(u) if matches!(u.scheme(), "http" | "https") => {
            format!("{}{}", u.origin().ascii_serialization(), u.path())
        }
        _ => String::new(),
    }
}

/// Where a value bound to a page goes, as its card shows it: the page's address when it is of the origin the fill is held to, else
/// that origin alone.
fn page_destination(bound: &Value) -> String {
    let text = |key: &str| bound.get(key).and_then(Value::as_str).unwrap_or_default();
    let same_origin = Url::parse(text("url")).is_ok_and(|url| url.origin().ascii_serialization() == text("origin"));
    if same_origin { fact_url(text("url")) } else { text("origin").to_owned() }
}

fn expired(resolution: &ApprovalResolution) -> bool {
    match resolution {
        ApprovalResolution::TimedOut { .. } => true,
        ApprovalResolution::Decided { decision, .. } => decision.reason.as_deref() == Some(TAKEOVER_EXPIRED_REASON),
        _ => false,
    }
}

fn decided(resolution: &ApprovalResolution) -> Option<&mixdog_protocol::ToolApprovalDecision> {
    match resolution {
        ApprovalResolution::Decided { decision, .. } if decision.approved && decision.response != Some(HumanGateResponse::Instead) => Some(decision),
        _ => None,
    }
}

/// What the agent is told when the user answered with words of their own; `None` for any other answer.
fn instead_answer(resolution: &ApprovalResolution) -> Option<String> {
    let ApprovalResolution::Decided { decision, .. } = resolution else { return None };
    let words = decision.reply.as_deref().filter(|_| decision.response == Some(HumanGateResponse::Instead))?.js_trim();
    (!words.is_empty()).then(|| format!("{INSTEAD_LEAD}{}", mixdog_js::slice_utf16(words, MAX_INSTEAD_LENGTH)))
}

/// What the agent is told of the value a finished takeover ended in, by its fill's `outcome`; never the value.
fn value_answer(name: &str, outcome: &str) -> String {
    match outcome {
        "entered" => format!("the user gave the {name} and it was filled in; the form was not submitted"),
        // Nothing was handed over: the card's older clients have no field for it.
        "expired" => format!("the user gave no {name}"),
        other => format!("the user gave the {name}, but it was not filled in ({other})"),
    }
}

/// The device that answered (`result?.device`); a timeout has none.
fn device_of(resolution: &ApprovalResolution) -> &str {
    match resolution {
        ApprovalResolution::Decided { device, .. } => device,
        _ => "",
    }
}

/// Result of a takeover: what the user did and where the page is now, never "signed in".
pub fn takeover_outcome(resolution: &ApprovalResolution, page_url: &str) -> String {
    if expired(resolution) {
        return "expired".to_owned();
    }
    if matches!(resolution, ApprovalResolution::Unavailable { .. }) {
        return "blocked".to_owned();
    }
    let Some(decision) = decided(resolution) else {
        return "user_skipped".to_owned();
    };
    let did = if decision.reason.as_deref() == Some("saved_login") { "User chose a saved login; it was filled in" } else { "User pressed Done" };
    match fact_url(page_url).as_str() {
        "" => did.to_owned(),
        url => format!("{did}; page now at {url}"),
    }
}

/// What the agent is told of a secret the page took: what was filled, never a value, and that the page is still to be submitted.
/// `account` is what the fill said of the account name; without it only the outcome is known. It opens as a takeover's answer
/// does, which is how every client reads a finished hand-over.
fn entered_answer(form: &str, account: Option<&str>) -> String {
    let what = match form {
        "otp" => "code",
        "login" | "password" | "new-password" => "password",
        _ => "value",
    };
    let filled = match account {
        Some("filled") => format!("the account name and the {what} were filled in"),
        Some("not_placed") => format!("the {what} was filled in, but the page did not take the account name the user gave"),
        Some("not_given") if what == "password" => format!("only the {what} was filled in, no account name"),
        Some("not_given") => format!("only the {what} was filled in"),
        _ => return "entered".to_owned(),
    };
    format!("User pressed Done; {filled}; the form was not submitted")
}

/// Whether `tab` is a `p14`-style page ID (case-insensitive).
fn is_page_id_ref(tab: &str) -> bool {
    let mut chars = tab.chars();
    matches!(chars.next(), Some('p' | 'P')) && !chars.as_str().is_empty() && chars.all(|c| c.is_ascii_digit())
}

/// Parses a 1-based visible position (`v1`, `V01`, ...), matching `tabs-target.ts`.
fn parse_visible_position(tab: &str) -> Option<usize> {
    let digits = tab.strip_prefix('v').or_else(|| tab.strip_prefix('V'))?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let pos: usize = digits.parse().ok()?;
    (pos > 0).then_some(pos)
}

enum ParsedTabKind<'a> {
    Visible(usize),
    Named(&'a str),
}

struct ParsedTabLine<'a> {
    page_id: String,
    kind: ParsedTabKind<'a>,
}

/// Whether `after_close` starts with the exact `list_tabs` named-tab kind suffix:
/// ` (background): ` or ` (popup from p<digits>): `.
fn is_named_kind_suffix(after_close: &str) -> bool {
    if after_close.starts_with(" (background): ") {
        return true;
    }
    if let Some(rest) = after_close.strip_prefix(" (popup from ")
        && let Some((opener, _)) = rest.split_once("): ")
    {
        return is_page_id_ref(opener);
    }
    false
}

/// Parses one `- p1 [v1]…` or `- p14 ["name"] (background): …` line from `list_tabs` output.
fn parse_tab_list_line(line: &str) -> Option<ParsedTabLine<'_>> {
    let rest = line.strip_prefix("- ")?;
    let (page_id, after) = rest.split_once(' ')?;
    if !is_page_id_ref(page_id) {
        return None;
    }
    let page_id = page_id.to_ascii_lowercase();
    if let Some(vis) = after.strip_prefix("[v") {
        let (digits, tail) = vis.split_once(']')?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        if !tail.starts_with(": ") && !tail.starts_with(" (active): ") {
            return None;
        }
        let pos: usize = digits.parse().ok()?;
        return (pos > 0).then_some(ParsedTabLine { page_id, kind: ParsedTabKind::Visible(pos) });
    }
    if let Some(body) = after.strip_prefix("[\"") {
        let mut search_from = 0;
        while let Some(rel) = body[search_from..].find("\"]") {
            let idx = search_from + rel;
            if is_named_kind_suffix(&body[idx + 2..]) {
                return Some(ParsedTabLine { page_id, kind: ParsedTabKind::Named(&body[..idx]) });
            }
            search_from = idx + 2;
        }
    }
    None
}

/// Resolves a `handoff_user` tab reference (`p14`/`P14`, `v1`/`V01`, or a background tab name) to
/// its canonical lowercase `p<digits>` page ID by matching parsed `list_tabs` fields exactly.
fn resolve_takeover_tab_from_list(list_text: &str, tab: &str) -> Option<String> {
    let tab = tab.trim();
    if tab.is_empty() {
        return None;
    }
    let wanted_page = is_page_id_ref(tab).then(|| tab.to_ascii_lowercase());
    let wanted_visible = parse_visible_position(tab);
    for line in list_text.lines() {
        let Some(entry) = parse_tab_list_line(line) else { continue };
        if let Some(wanted) = &wanted_page {
            if entry.page_id == *wanted {
                return Some(entry.page_id);
            }
        } else if let Some(pos) = wanted_visible {
            if matches!(entry.kind, ParsedTabKind::Visible(p) if p == pos) {
                return Some(entry.page_id);
            }
        } else if matches!(entry.kind, ParsedTabKind::Named(name) if name == tab) {
            return Some(entry.page_id);
        }
    }
    None
}

/// The address of a page as a card may carry it: http or https, never with embedded credentials.
pub fn safe_browser_page_url(value: Option<&Value>) -> Option<String> {
    let raw = value?.as_str()?.trim();
    if raw.is_empty() || raw.len() > 2048 {
        return None;
    }
    let parsed = Url::parse(raw).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") || !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    Some(parsed.as_str().to_owned())
}

/// Copies optional page-card metadata (`url`, `pageTitle`, `favicon`, `snapshot`)
/// returned by the desktop host onto a `secret` or `takeover` payload without failing
/// or overwriting fields already set.
fn copy_page_card_fields(src: &Value, dst: &mut serde_json::Map<String, Value>, include_url: bool) {
    let Some(obj) = src.as_object() else { return };
    if include_url
        && !dst.contains_key("url")
        && let Some(url) = safe_browser_page_url(obj.get("url"))
    {
        dst.insert("url".to_owned(), json!(url));
    }
    for key in ["pageTitle", "favicon"] {
        if !dst.contains_key(key)
            && let Some(val) = obj.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
        {
            dst.insert(key.to_owned(), json!(val));
        }
    }
    if !dst.contains_key("snapshot")
        && let Some(snapshot) = obj.get("snapshot").filter(|v| v.is_object())
    {
        dst.insert("snapshot".to_owned(), snapshot.clone());
    }
}

/// The takeover card's request: it expires after [`TAKEOVER_EXPIRY`], resolved `timedOut`, which
/// [`takeover_outcome`] answers as `expired`.
fn takeover_ask(call_id: Option<mixdog_protocol::ToolCallId>, takeover: Value) -> ApprovalAsk {
    ApprovalAsk {
        kind: ApprovalKind::Tool,
        call_id,
        tool: Some("handoff_user".to_owned()),
        action_kind: None,
        reason: None,
        payload: json!({"kind": "takeover", "takeover": takeover}),
        remember: Vec::new(),
        expires_after: Some(TAKEOVER_EXPIRY),
    }
}

fn is_browser_sign_in(secret: &Value) -> bool {
    let text = |key: &str| secret.get(key).and_then(Value::as_str).unwrap_or_default();
    text("surface") == "browser" && SIGN_IN_FORMS.contains(&text("form"))
}

/// Whether `resolution` turns the secret card of `payload` into a takeover of its page: the same call asks for one next.
pub fn becomes_takeover(payload: &Value, resolution: &ApprovalResolution) -> bool {
    payload.get("kind").and_then(Value::as_str) == Some("secret")
        && payload.get("secret").is_some_and(is_browser_sign_in)
        && matches!(resolution, ApprovalResolution::Decided { decision, .. } if !decision.approved && decision.reason.as_deref() == Some(SELF_REASON))
}

/// The takeover a browser sign-in secret goes on as: its own page, already chosen to be opened and already notified.
fn takeover_of_secret(h: &Handoff, secret: &Value) -> Value {
    let mut takeover = json!({"surface": h.surface, "instructions": h.instructions, "target": h.target, "opened": true, "suppressNotify": true});
    if let Some(map) = takeover.as_object_mut() {
        if let Some(page) = ["url", "origin"].iter().find_map(|key| secret.get(*key).and_then(Value::as_str).and_then(login_page_url)) {
            map.insert("purpose".to_owned(), json!("login"));
            map.insert("url".to_owned(), json!(page.url));
        }
        if let Some(tab) = secret.get("tab") {
            map.insert("tab".to_owned(), tab.clone());
        }
        copy_page_card_fields(secret, map, false);
    }
    takeover
}

/// How a secret ask ended.
enum SecretEnd {
    Outcome(String),
    /// The user takes the page over: the takeover to ask for.
    TakeOver(Value),
}

/// Drops a secret request's slots and binding when its ask ends, a stopped turn's dropped call included.
struct SecretRequest<'a> {
    env: &'a dyn HandoffEnv,
    id: String,
}

impl Drop for SecretRequest<'_> {
    fn drop(&mut self) {
        self.env.discard_secret(&self.id);
    }
}

/// What the tool layer records about a human decision.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GateRecord {
    pub kind: &'static str,
    pub tool: String,
    pub target: String,
}

/// The services a handoff touches besides the approval gate and the host.
#[async_trait]
pub trait HandoffEnv: Send + Sync {
    /// A schedule or webhook run has nobody to take over: the step ends the run now and the
    /// user is told what needs them. True when that happened.
    async fn human_needed(&self, thread: &ThreadId, outcome: &str, site: &str) -> bool;
    /// `recordHumanDecision(gate, { response, device })`: the audit line of the answer. `Err` is
    /// the store's failure, which fails the call as it did in Node.
    async fn record_decision(&self, thread: &ThreadId, gate: &GateRecord, response: &str, device: &str) -> Result<(), String>;
    /// Computer Use secret: bound to the exact window and field ref. `bound` on success.
    async fn computer_bind(&self, thread: &ThreadId, request_id: &str, window_id: &str, reference: &str) -> String;
    /// The app that owns `window_id` as the desktop names it; empty when it names none.
    async fn computer_app(&self, thread: &ThreadId, window_id: &str) -> String;
    /// Fill the secret the user handed the desktop for `request_id`; a handoff outcome.
    async fn computer_input(&self, thread: &ThreadId, request_id: &str, window_id: &str, reference: &str) -> String;
    /// Drop what is held for secret request `request_id`: its value slots and its binding.
    fn discard_secret(&self, request_id: &str);
}

pub struct HandoffUserTool {
    spec: ToolSpec,
    facts: Arc<dyn CallerFacts>,
    host: Arc<dyn HostCommands>,
    env: Arc<dyn HandoffEnv>,
    ids: Arc<dyn Fn() -> String + Send + Sync>,
}

impl HandoffUserTool {
    /// `ids` mints unique request ids (`secret_<uuid>`).
    pub fn new(facts: Arc<dyn CallerFacts>, host: Arc<dyn HostCommands>, env: Arc<dyn HandoffEnv>, ids: Arc<dyn Fn() -> String + Send + Sync>) -> Self {
        Self { spec: spec_from_def(include_str!("defs/handoff_user.json"), false, &[]), facts, host, env, ids }
    }

    /// A value from the host's page facts, `None` when the desktop is absent or refuses; the refusal's own words go to the log,
    /// at the level the daemon writes with no `RUST_LOG` set.
    async fn page(&self, thread: &ThreadId, action: &str, input: Value, cancel: &mixdog_rt::CancellationToken) -> Option<Value> {
        // The tab list is the tool's own action; every other fact is the core's own to ask.
        let answer = if action == "list_tabs" {
            self.host.browser(thread, action, input, cancel).await
        } else {
            self.host.browser_internal(thread, action, input, cancel).await
        };
        match answer {
            Ok(value) => value.is_object().then_some(value),
            Err(error) => {
                tracing::error!(thread = %thread, action, ?error, "handoff_user: the desktop did not answer for the page");
                None
            }
        }
    }

    #[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
    async fn record(&self, thread: &ThreadId, gate: &GateRecord, response: &str, device: &str) -> Result<(), ToolError> {
        self.env.record_decision(thread, gate, response, device).await.map_err(|message| action_failed("handoff", message))
    }

    /// What the secret request is bound to (the page's origin and form, empty for a computer field); the
    /// handoff outcome when it cannot be bound.
    async fn bind_secret(&self, ctx: &ToolContext, h: &Handoff, request_id: &str) -> Result<Value, &'static str> {
        let thread = &ctx.thread_id;
        if h.surface != "browser" {
            return match self.env.computer_bind(thread, request_id, &h.identity.window_id, &h.identity.reference).await.as_str() {
                "bound" => Ok(json!({})),
                "no_field" => Err("no_field"),
                _ => Err("blocked"),
            };
        }
        let mut input = json!({"request_id": request_id, "field": h.field});
        if !h.identity.tab.is_empty() {
            input["tab"] = json!(h.identity.tab);
        }
        let facts = self.page(thread, "secret_bind", input, &ctx.cancel).await;
        let origin = facts.as_ref().and_then(|f| f.get("origin")).and_then(Value::as_str).filter(|o| !o.is_empty()).ok_or("blocked")?;
        let form = facts.as_ref().and_then(|f| f.get("form")).and_then(Value::as_str).filter(|o| !o.is_empty()).ok_or("no_field")?;
        let mut bound = json!({"origin": origin, "form": form});
        if let Some(length) = facts.as_ref().and_then(|f| f.get("length")).filter(|l| l.as_u64().is_some_and(|n| n > 0)) {
            bound["length"] = length.clone();
        }
        if let (Some(src), Some(dst)) = (facts.as_ref(), bound.as_object_mut()) {
            if let Some(tab) = src.get("tab").and_then(Value::as_str).filter(|tab| is_page_id_ref(tab)) {
                dst.insert("tab".to_owned(), json!(tab));
            }
            if let Some(page) = src.get("url").and_then(Value::as_str).and_then(login_page_url) {
                dst.insert("url".to_owned(), json!(page.url));
            }
            copy_page_card_fields(src, dst, false);
        }
        Ok(bound)
    }

    /// The outcome of the fill the user handed the desktop for `request_id`, and what a browser's fill said of the account name.
    async fn fill_secret(&self, ctx: &ToolContext, h: &Handoff, request_id: &str) -> (String, Option<String>) {
        let thread = &ctx.thread_id;
        let (filled, account) = if h.surface == "browser" {
            let value = self.page(thread, "secret_input", json!({"request_id": request_id}), &ctx.cancel).await.unwrap_or_default();
            let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
            (text("text").unwrap_or_default(), text("account"))
        } else {
            (self.env.computer_input(thread, request_id, &h.identity.window_id, &h.identity.reference).await, None)
        };
        let known = filled != "user_skipped" && HANDOFF_OUTCOMES.contains(&filled.as_str());
        (if known { filled } else { "blocked".to_owned() }, account)
    }

    #[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
    async fn secret(&self, ctx: &ToolContext, h: &Handoff, gate: &GateRecord) -> Result<SecretEnd, ToolError> {
        let thread = &ctx.thread_id;
        let request = SecretRequest { env: &*self.env, id: (self.ids)() };
        let request_id = request.id.as_str();
        let bound = match self.bind_secret(ctx, h, request_id).await {
            Ok(bound) => bound,
            Err(outcome) => {
                self.record(thread, gate, outcome, "").await?;
                return Ok(SecretEnd::Outcome(outcome.to_owned()));
            }
        };
        let mut secret = json!({"requestId": request_id, "surface": h.surface, "target": h.target, "field": h.field});
        if let (Some(dst), Some(src)) = (secret.as_object_mut(), bound.as_object()) {
            dst.extend(src.clone());
        }
        let expires_after = if is_browser_sign_in(&secret) { TAKEOVER_EXPIRY } else { SECRET_REQUEST_TIMEOUT };
        let payload = json!({"kind": "secret", "secret": secret});
        let resolution = ctx
            .approvals
            .request(ApprovalAsk {
                kind: ApprovalKind::Tool,
                call_id: Some(ctx.call_id.clone()),
                tool: Some("handoff_user".to_owned()),
                action_kind: None,
                reason: None,
                payload: payload.clone(),
                remember: Vec::new(),
                expires_after: Some(expires_after),
            })
            .await;
        if matches!(resolution, ApprovalResolution::Cancelled { .. } | ApprovalResolution::Interrupted { .. }) {
            return Err(cancelled());
        }
        if let Some(answer) = instead_answer(&resolution) {
            self.record(thread, gate, "instead", device_of(&resolution)).await?;
            return Ok(SecretEnd::Outcome(answer));
        }
        if becomes_takeover(&payload, &resolution) {
            return Ok(SecretEnd::TakeOver(takeover_of_secret(h, &payload["secret"])));
        }
        let mut account = None;
        let outcome = if expired(&resolution) {
            "expired".to_owned()
        } else if matches!(resolution, ApprovalResolution::Unavailable { .. }) {
            "blocked".to_owned()
        } else if !matches!(decided(&resolution), Some(d) if d.response == Some(HumanGateResponse::ProvideSecret)) {
            "user_skipped".to_owned()
        } else {
            let (filled, name) = self.fill_secret(ctx, h, request_id).await;
            account = name;
            filled
        };
        self.record(thread, gate, &outcome, device_of(&resolution)).await?;
        if outcome != "entered" {
            return Ok(SecretEnd::Outcome(outcome));
        }
        let form = payload["secret"]["form"].as_str().unwrap_or_default();
        Ok(SecretEnd::Outcome(entered_answer(form, account.as_deref())))
    }

    #[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
    async fn takeover(&self, ctx: &ToolContext, h: &Handoff, gate: &GateRecord) -> Result<String, ToolError> {
        let thread = &ctx.thread_id;
        let value = match h.value.as_deref() {
            None => None,
            Some(value) => {
                let id = (self.ids)();
                let request = SecretRequest { env: &*self.env, id: format!("{STEP_VALUE_ID}{}", id.strip_prefix("secret_").unwrap_or(&id)) };
                let destination = match self.bind_secret(ctx, value, &request.id).await {
                    Ok(bound) if value.surface == "browser" => Ok(page_destination(&bound)),
                    Ok(_) => Ok(self.env.computer_app(thread, &value.identity.window_id).await),
                    Err(outcome) => Err(outcome),
                };
                // Nobody is asked for a value whose place cannot be shown.
                match destination.and_then(|place| if place.is_empty() { Err("blocked") } else { Ok(place) }) {
                    Ok(destination) => Some((value, request, destination)),
                    Err(outcome) => {
                        self.record(thread, gate, outcome, "").await?;
                        return Ok(outcome.to_owned());
                    }
                }
            }
        };
        let fill_id = h.login.as_ref().map(|_| (self.ids)()).unwrap_or_default();
        let login_reply = match &h.login {
            Some(login) => {
                let mut input = json!({"url": login.url, "request_id": fill_id});
                if !h.identity.tab.is_empty() {
                    input["tab"] = json!(h.identity.tab);
                }
                self.page(thread, "login_accounts", input, &ctx.cancel).await
            }
            None => None,
        };
        let accounts = login_reply.as_ref().and_then(|v| v.get("accounts").cloned()).filter(|a| a.as_array().is_some_and(|a| !a.is_empty()));
        let card_tab = if h.surface == "browser" && !h.identity.tab.is_empty() {
            match self.page(thread, "list_tabs", json!({}), &ctx.cancel).await.and_then(|v| v.get("text").and_then(Value::as_str).map(str::to_owned)) {
                Some(list_text) => resolve_takeover_tab_from_list(&list_text, &h.identity.tab)
                    .ok_or_else(|| invalid("handoff", format!("browser tab \"{}\" is not open; call list_tabs", h.identity.tab)))?,
                // The card names a tab only when the browser confirmed it; its Open then shows the browser as it is.
                None => String::new(),
            }
        } else {
            h.identity.tab.clone()
        };
        let mut takeover = json!({"surface": h.surface, "instructions": h.instructions, "target": h.target});
        if let Some(map) = takeover.as_object_mut() {
            for (key, value) in [("tab", &card_tab), ("windowId", &h.identity.window_id), ("app", &h.identity.app)] {
                if !value.is_empty() {
                    map.insert(key.to_owned(), json!(value));
                }
            }
            if let Some((value, request, destination)) = &value {
                map.insert("value".into(), json!({"requestId": request.id, "name": value.target, "destination": destination}));
            }
            if let Some(login) = &h.login {
                map.insert("purpose".into(), json!("login"));
                map.insert("url".into(), json!(login.url));
            }
            if let Some(accounts) = accounts {
                map.insert("accounts".into(), accounts);
                map.insert("fillId".into(), json!(fill_id));
            }
            if let Some(reply) = login_reply.as_ref() {
                copy_page_card_fields(reply, map, false);
            }
            if h.surface == "browser" && !map.contains_key("snapshot") {
                let mut req = json!({});
                if !card_tab.is_empty() {
                    req["tab"] = json!(card_tab);
                } else if !h.identity.tab.is_empty() {
                    req["tab"] = json!(h.identity.tab);
                }
                if let Some(login) = &h.login {
                    req["url"] = json!(login.url);
                }
                if let Some(page_card) = self.page(thread, "page_card", req, &ctx.cancel).await {
                    copy_page_card_fields(&page_card, map, h.login.is_none());
                    // A step that is itself the sign-in expects the page to ask for one.
                    if h.need != "sign_in" && page_card.get("signedOut") == Some(&json!(true)) {
                        map.insert("signedOut".into(), json!(true));
                    }
                }
            }
        }
        let value = value.as_ref().map(|(value, request, _)| (*value, request.id.as_str()));
        self.hand_over(ctx, takeover, &h.identity.tab, value, gate).await
    }

    /// Asks for `takeover` and answers how it ended; `tab` is the page whose address the answer names, `value` what the step
    /// ends in and the request it is bound by.
    #[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
    async fn hand_over(&self, ctx: &ToolContext, takeover: Value, tab: &str, value: Option<(&Handoff, &str)>, gate: &GateRecord) -> Result<String, ToolError> {
        let thread = &ctx.thread_id;
        let browser = takeover.get("surface").and_then(Value::as_str) == Some("browser");
        let resolution = ctx.approvals.request(takeover_ask(Some(ctx.call_id.clone()), takeover)).await;
        if matches!(resolution, ApprovalResolution::Cancelled { .. } | ApprovalResolution::Interrupted { .. }) {
            return Err(cancelled());
        }
        if let Some(answer) = instead_answer(&resolution) {
            self.record(thread, gate, "instead", device_of(&resolution)).await?;
            return Ok(answer);
        }
        let done = decided(&resolution).is_some() && !expired(&resolution);
        let page_url = if done && browser {
            let input = if tab.is_empty() { json!({}) } else { json!({"tab": tab}) };
            self.page(thread, "page_url", input, &ctx.cancel).await.and_then(|v| v.get("url").and_then(Value::as_str).map(str::to_owned)).unwrap_or_default()
        } else {
            String::new()
        };
        let answer = takeover_outcome(&resolution, &page_url);
        self.record(thread, gate, if done { "done" } else { answer.as_str() }, device_of(&resolution)).await?;
        let Some((value, request_id)) = value.filter(|_| done) else { return Ok(answer) };
        let (outcome, _) = self.fill_secret(ctx, value, request_id).await;
        let gate = GateRecord { kind: "secret", tool: format!("handoff_user:{}", value.surface), target: value.target.clone() };
        self.record(thread, &gate, &outcome, device_of(&resolution)).await?;
        Ok(format!("{answer}; {}", value_answer(&value.target, &outcome)))
    }
}

#[async_trait]
impl Tool for HandoffUserTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let h = validate(&args).map_err(|m| invalid("handoff", m))?;
        let gate = GateRecord {
            kind: if h.secret { "secret" } else { "takeover" },
            tool: format!("handoff_user:{}", h.surface),
            target: if h.target.is_empty() { h.field.clone() } else { h.target.clone() },
        };
        if !h.secret {
            let outcome = match h.need.as_str() {
                "sign_in" => "login_required",
                "confirmation" => "sensitive_confirmation_required",
                _ => "human_action_required",
            };
            if self.env.human_needed(&ctx.thread_id, outcome, &handoff_site(&h)).await {
                return text(UNATTENDED_TAKEOVER);
            }
        }
        if !self.facts.user_available(&ctx.thread_id).await {
            // Nobody can take over or type here: blocked, never "proceed".
            if !h.secret {
                return text(NO_TAKEOVER);
            }
            self.record(&ctx.thread_id, &gate, "blocked", "").await?;
            return text("blocked");
        }
        let answer = if h.secret {
            match self.secret(ctx, &h, &gate).await? {
                SecretEnd::Outcome(outcome) => outcome,
                SecretEnd::TakeOver(takeover) => {
                    let tab = takeover.get("tab").and_then(Value::as_str).unwrap_or(&h.identity.tab).to_owned();
                    self.hand_over(ctx, takeover, &tab, None, &GateRecord { kind: "takeover", ..gate }).await?
                }
            }
        } else {
            self.takeover(ctx, &h, &gate).await?
        };
        text(answer)
    }
}

#[cfg(test)]
mod tests {
    use mixdog_protocol::ConnectionKind;
    use mixdog_protocol::ToolApprovalDecision;

    use super::*;

    fn decision(approved: bool, reason: Option<&str>, response: Option<HumanGateResponse>) -> ApprovalResolution {
        ApprovalResolution::Decided {
            decision: ToolApprovalDecision {
                approved,
                reason: reason.map(str::to_owned),
                answers: None,
                reply: None,
                response,
                edited_args: None,
                remember: None,
                scope: None,
            },
            device: "d".into(),
            connection_kind: ConnectionKind::Desktop,
            at: 0,
        }
    }

    #[test]
    fn login_urls_are_https_or_loopback_without_credentials() {
        assert!(login_page_url("https://example.com/login?x=1").is_some());
        assert!(login_page_url("http://localhost:3000/in").is_some());
        assert!(login_page_url("http://example.com/").is_none());
        assert!(login_page_url("https://u:p@example.com/").is_none());
        assert_eq!(login_page_url("https://Example.com/a").unwrap().origin, "https://example.com");
    }

    #[test]
    fn takeover_outcomes_are_facts_without_query() {
        assert_eq!(takeover_outcome(&ApprovalResolution::Unavailable { at: 0 }, ""), "blocked");
        let done = decision(true, None, Some(HumanGateResponse::Done));
        assert_eq!(takeover_outcome(&done, "https://a.com/home?token=1#x"), "User pressed Done; page now at https://a.com/home");
        assert_eq!(takeover_outcome(&done, "about:blank"), "User pressed Done");
        assert_eq!(takeover_outcome(&decision(false, None, None), ""), "user_skipped");
        assert_eq!(takeover_outcome(&ApprovalResolution::TimedOut { at: 1 }, ""), "expired");
        assert_eq!(takeover_outcome(&decision(true, Some("expired"), None), ""), "expired");
    }

    #[test]
    fn a_takeover_card_expires_after_fifteen_minutes_and_a_secret_card_keeps_its_own_limit() {
        let card = takeover_ask(None, json!({"surface": "computer"}));
        assert_eq!(card.expires_after, Some(Duration::from_secs(900)));
        assert_eq!(card.payload, json!({"kind": "takeover", "takeover": {"surface": "computer"}}));
        assert_eq!(SECRET_REQUEST_TIMEOUT, Duration::from_secs(120));
        // The expiry ends the wait as Node's expiry settle does: reason `expired`.
        assert_eq!(takeover_outcome(&ApprovalResolution::TimedOut { at: 900_000 }, "https://a.com/x"), "expired");
    }

    struct Present;

    #[async_trait]
    impl CallerFacts for Present {
        async fn is_heartbeat(&self, _: &ThreadId) -> bool {
            false
        }
        async fn is_unattended(&self, _: &ThreadId) -> bool {
            false
        }
        async fn user_available(&self, _: &ThreadId) -> bool {
            true
        }
    }

    struct Page(std::collections::HashMap<&'static str, Value>);

    #[async_trait]
    impl HostCommands for Page {
        async fn browser(
            &self,
            _: &ThreadId,
            action: &str,
            _: JsonValue,
            _: &mixdog_rt::CancellationToken,
        ) -> Result<JsonValue, crate::desktop::host::HostCommandError> {
            self.0.get(action).cloned().ok_or(crate::desktop::host::HostCommandError::NoHost)
        }
        async fn visualize(
            &self,
            _: &ThreadId,
            _: &str,
            _: &str,
            _: JsonValue,
            _: &mixdog_rt::CancellationToken,
        ) -> Result<JsonValue, crate::desktop::host::HostCommandError> {
            unreachable!()
        }
    }

    struct Desk {
        bind: &'static str,
        input: &'static str,
        recorded: std::sync::Mutex<Vec<String>>,
        gate: Arc<mixdog_core_api::domain::mock::MockApprovalGate>,
        /// Each discarded request, with how many cards had been asked by then.
        discarded: std::sync::Mutex<Vec<(String, usize)>>,
    }

    #[async_trait]
    impl HandoffEnv for Desk {
        async fn human_needed(&self, _: &ThreadId, _: &str, _: &str) -> bool {
            false
        }
        async fn record_decision(&self, _: &ThreadId, _: &GateRecord, response: &str, _: &str) -> Result<(), String> {
            self.recorded.lock().unwrap().push(response.to_owned());
            Ok(())
        }
        async fn computer_bind(&self, _: &ThreadId, _: &str, _: &str, _: &str) -> String {
            self.bind.to_owned()
        }
        async fn computer_app(&self, _: &ThreadId, window_id: &str) -> String {
            if window_id == "w1" { "notepad".to_owned() } else { String::new() }
        }
        async fn computer_input(&self, _: &ThreadId, _: &str, _: &str, _: &str) -> String {
            self.input.to_owned()
        }
        fn discard_secret(&self, request_id: &str) {
            let asked = self.gate.asks.lock().unwrap().len();
            self.discarded.lock().unwrap().push((request_id.to_owned(), asked));
        }
    }

    struct Run {
        answer: String,
        recorded: Vec<String>,
        asks: Vec<ApprovalAsk>,
        discarded: Vec<(String, usize)>,
    }

    async fn handoff(args: Value, page: &[(&'static str, Value)], bind: &'static str, input: &'static str, answers: Vec<ApprovalResolution>) -> Run {
        let gate = Arc::new(mixdog_core_api::domain::mock::MockApprovalGate::default());
        gate.script.lock().unwrap().extend(answers);
        let env = Arc::new(Desk { bind, input, recorded: Default::default(), gate: gate.clone(), discarded: Default::default() });
        let tool = HandoffUserTool::new(Arc::new(Present), Arc::new(Page(page.iter().cloned().collect())), env.clone(), Arc::new(|| "req_1".to_owned()));
        let ctx = ToolContext { approvals: gate.clone(), ..crate::orch::tests::ctx() };
        let out = tool.call(&ctx, args).await.expect("handoff answers");
        let mixdog_core_api::domain::tool::ToolPart::Text(answer) = out.parts[0].clone() else { panic!("text") };
        let asks = gate.asks.lock().unwrap().clone();
        let recorded = env.recorded.lock().unwrap().clone();
        let discarded = env.discarded.lock().unwrap().clone();
        Run { answer, recorded, asks, discarded }
    }

    fn secret_args(surface: &str) -> Value {
        match surface {
            "browser" => json!({"handoff": {"kind": "secret", "surface": "browser", "field": "password", "target": "shop"}}),
            _ => json!({"handoff": {"kind": "secret", "surface": "computer", "field": "pin", "window_id": "w1", "ref": "r1"}}),
        }
    }

    #[tokio::test]
    async fn a_browser_secret_is_bound_to_its_origin_and_form_then_filled() {
        let page = [("secret_bind", json!({"origin": "https://a.com", "form": "f1", "length": 8})), ("secret_input", json!({"text": "entered"}))];
        let provided = decision(true, None, Some(HumanGateResponse::ProvideSecret));
        let run = handoff(secret_args("browser"), &page, "", "", vec![provided]).await;
        assert_eq!((run.answer.as_str(), run.recorded), ("entered", vec!["entered".to_owned()]));
        assert_eq!(
            run.asks[0].payload,
            json!({"kind": "secret", "secret": {"requestId": "req_1", "surface": "browser", "target": "shop", "field": "password", "origin": "https://a.com", "form": "f1", "length": 8}})
        );
    }

    /// The agent hears what was filled and that nothing was submitted; the record keeps the outcome alone.
    #[tokio::test]
    async fn an_entered_browser_secret_answers_what_was_filled_and_records_entered() {
        for (form, account, want) in [
            ("login", json!("filled"), "User pressed Done; the account name and the password were filled in; the form was not submitted"),
            ("login", json!("not_given"), "User pressed Done; only the password was filled in, no account name; the form was not submitted"),
            (
                "login",
                json!("not_placed"),
                "User pressed Done; the password was filled in, but the page did not take the account name the user gave; the form was not submitted",
            ),
            ("otp", json!("not_given"), "User pressed Done; only the code was filled in; the form was not submitted"),
            ("login", Value::Null, "entered"),
        ] {
            let page = [("secret_bind", json!({"origin": "https://a.com", "form": form})), ("secret_input", json!({"text": "entered", "account": account}))];
            let provided = decision(true, None, Some(HumanGateResponse::ProvideSecret));
            let run = handoff(secret_args("browser"), &page, "", "", vec![provided]).await;
            assert_eq!((run.answer.as_str(), run.recorded), (want, vec!["entered".to_owned()]));
        }
        let refused = [("secret_bind", bound_page()), ("secret_input", json!({"text": "no_field"}))];
        let run = handoff(secret_args("browser"), &refused, "", "", vec![decision(true, None, Some(HumanGateResponse::ProvideSecret))]).await;
        assert_eq!((run.answer.as_str(), run.recorded), ("no_field", vec!["no_field".to_owned()]));
    }

    fn bound_page() -> Value {
        json!({"origin": "https://a.com", "form": "login", "tab": "p3", "url": "https://a.com/in?next=1", "pageTitle": "Sign in"})
    }

    fn self_answer() -> ApprovalResolution {
        decision(false, Some("self"), Some(HumanGateResponse::Skip))
    }

    #[tokio::test]
    async fn a_browser_secret_answered_self_goes_on_as_the_takeover_of_its_page_in_the_same_call() {
        let page = [("secret_bind", bound_page()), ("page_url", json!({"url": "https://a.com/home?token=1"}))];
        let run = handoff(secret_args("browser"), &page, "", "", vec![self_answer(), decision(true, None, Some(HumanGateResponse::Done))]).await;
        assert_eq!(run.answer, "User pressed Done; page now at https://a.com/home");
        assert_eq!(run.recorded, vec!["done".to_owned()], "the secret card leaves no outcome of its own");
        assert_eq!(run.discarded, vec![("req_1".to_owned(), 1)], "dropped before the takeover is asked for");
        let [secret, takeover] = run.asks.as_slice() else { panic!("two cards: {:?}", run.asks) };
        assert_eq!((&secret.payload["secret"]["tab"], &secret.payload["secret"]["url"]), (&json!("p3"), &json!("https://a.com/in?next=1")));
        assert_eq!(takeover.call_id, secret.call_id);
        assert_eq!(takeover.expires_after, Some(TAKEOVER_EXPIRY));
        assert_eq!(
            takeover.payload,
            json!({"kind": "takeover", "takeover": {
                "surface": "browser", "instructions": "", "target": "shop", "opened": true, "suppressNotify": true,
                "purpose": "login", "url": "https://a.com/in?next=1", "tab": "p3", "pageTitle": "Sign in"
            }})
        );
    }

    #[tokio::test]
    async fn a_page_address_with_credentials_is_in_no_card() {
        let page = json!({"origin": "https://a.com", "form": "login", "url": "https://user:hunter2@a.com/in"});
        let run = handoff(secret_args("browser"), &[("secret_bind", page)], "", "", vec![self_answer(), decision(false, None, None)]).await;
        assert_eq!(run.asks.len(), 2);
        assert!(run.asks.iter().all(|ask| !ask.payload.to_string().contains("hunter2")), "{:?}", run.asks);
        assert!(run.asks[0].payload["secret"].get("url").is_none());
        assert_eq!(run.asks[1].payload["takeover"]["url"], "https://a.com/");

        let args = json!({"handoff": {"kind": "takeover", "surface": "browser", "instructions": "Complete captcha"}});
        let card = |url: &str| [("page_card", json!({"url": url, "pageTitle": "Verify"}))];
        let run = handoff(args.clone(), &card("https://user:hunter2@a.com/in"), "", "", vec![decision(false, None, None)]).await;
        assert!(!run.asks[0].payload.to_string().contains("hunter2"), "{:?}", run.asks);
        assert_eq!((run.asks[0].payload["takeover"].get("url"), &run.asks[0].payload["takeover"]["pageTitle"]), (None, &json!("Verify")));
        let run = handoff(args, &card("http://a.com/in"), "", "", vec![decision(false, None, None)]).await;
        assert_eq!(run.asks[0].payload["takeover"]["url"], "http://a.com/in", "a plain address stays on the card");
    }

    #[tokio::test]
    async fn the_takeover_of_a_secret_ends_as_any_takeover_does() {
        for (end, want) in [(decision(false, None, None), "user_skipped"), (ApprovalResolution::TimedOut { at: 1 }, "expired")] {
            let run = handoff(secret_args("browser"), &[("secret_bind", bound_page())], "", "", vec![self_answer(), end]).await;
            assert_eq!((run.answer.as_str(), run.recorded), (want, vec![want.to_owned()]));
        }
    }

    #[tokio::test]
    async fn a_computer_secret_answered_self_is_skipped_and_never_becomes_a_takeover() {
        let run = handoff(secret_args("computer"), &[], "bound", "entered", vec![self_answer()]).await;
        assert_eq!((run.answer.as_str(), run.asks.len()), ("user_skipped", 1));
        assert_eq!(run.discarded, vec![("req_1".to_owned(), 1)]);
    }

    #[tokio::test]
    async fn a_sign_in_form_waits_as_long_as_a_takeover_and_any_other_secret_keeps_its_limit() {
        for form in SIGN_IN_FORMS {
            let page = [("secret_bind", json!({"origin": "https://a.com", "form": form}))];
            let run = handoff(secret_args("browser"), &page, "", "", vec![decision(false, None, None)]).await;
            assert_eq!(run.asks[0].expires_after, Some(TAKEOVER_EXPIRY), "{form}");
        }
        let generic = [("secret_bind", json!({"origin": "https://a.com", "form": "api-key"}))];
        let run = handoff(secret_args("browser"), &generic, "", "", vec![decision(false, None, None)]).await;
        assert_eq!(run.asks[0].expires_after, Some(SECRET_REQUEST_TIMEOUT));
        let run = handoff(secret_args("computer"), &[], "bound", "", vec![decision(false, None, None)]).await;
        assert_eq!(run.asks[0].expires_after, Some(SECRET_REQUEST_TIMEOUT));
    }

    fn instead(words: &str) -> ApprovalResolution {
        let mut resolution = decision(false, Some("denied by user"), Some(HumanGateResponse::Instead));
        if let ApprovalResolution::Decided { decision, .. } = &mut resolution {
            decision.reply = Some(words.to_owned());
        }
        resolution
    }

    fn step(value: Value) -> Value {
        json!({"handoff": {"kind": "takeover", "surface": "browser", "instructions": "make a token", "value": value}})
    }

    #[tokio::test]
    async fn the_users_own_words_end_a_step_of_either_kind_as_their_instruction() {
        let page = [("secret_bind", bound_page()), ("secret_input", json!({"text": "entered"}))];
        // The words clients read back by (`shared/handoff-answer.ts`).
        let lead = "The user answered this step with an instruction of their own; whether the step was done is not said. Follow it:\n";
        let want = format!("{lead}keep the price");
        for args in [secret_args("browser"), secret_args("computer"), step(json!({"name": "token"})), step(Value::Null)] {
            let run = handoff(args.clone(), &page, "bound", "entered", vec![instead("  keep the price ")]).await;
            assert_eq!((run.answer.as_str(), run.recorded, run.asks.len()), (want.as_str(), vec!["instead".to_owned()], 1), "{args}");
        }
        let long = handoff(step(Value::Null), &[], "", "", vec![instead(&"가".repeat(4_100))]).await;
        assert_eq!(long.answer.chars().count(), INSTEAD_LEAD.len() + MAX_INSTEAD_LENGTH);
        let silent = handoff(step(Value::Null), &[], "", "", vec![instead(" ")]).await;
        assert_eq!(silent.answer, "user_skipped");
    }

    #[tokio::test]
    async fn a_takeover_binds_the_value_it_ends_in_before_its_card_and_fills_it_when_done() {
        let filled =
            |outcome: &str| [("secret_bind", bound_page()), ("page_url", json!({"url": "https://a.com/x"})), ("secret_input", json!({"text": outcome}))];
        let done = || vec![decision(true, None, Some(HumanGateResponse::Done))];
        for (outcome, want) in [
            ("entered", "the user gave the GitHub token and it was filled in; the form was not submitted"),
            ("expired", "the user gave no GitHub token"),
            ("page_changed", "the user gave the GitHub token, but it was not filled in (page_changed)"),
        ] {
            let run = handoff(step(json!({"name": "GitHub token", "field": "Token"})), &filled(outcome), "", "", done()).await;
            assert_eq!(run.answer, format!("User pressed Done; page now at https://a.com/x; {want}"));
            assert_eq!(run.recorded, vec!["done".to_owned(), outcome.to_owned()]);
            assert_eq!(
                run.asks[0].payload["takeover"]["value"],
                json!({"requestId": "secret_step-req_1", "name": "GitHub token", "destination": "https://a.com/in"})
            );
            assert_eq!(run.discarded, vec![("secret_step-req_1".to_owned(), 1)]);
        }
        let app = step(json!({"name": "token", "window_id": "w1", "ref": "r1"}));
        let run = handoff(app, &[], "bound", "entered", done()).await;
        assert_eq!(run.asks[0].payload["takeover"]["value"]["destination"], "notepad");
        assert_eq!(run.answer, "User pressed Done; the user gave the token and it was filled in; the form was not submitted");

        let unnamed = handoff(step(json!({"name": "token", "window_id": "w2", "ref": "r1"})), &[], "bound", "entered", vec![]).await;
        assert_eq!((unnamed.answer.as_str(), unnamed.asks.len()), ("blocked", 0), "a place nobody can name is not asked for");
        assert_eq!(page_destination(&json!({"origin": "https://b.com", "url": "https://a.com/in"})), "https://b.com");

        let cancelled = handoff(step(json!({"name": "token"})), &filled("entered"), "", "", vec![decision(false, None, None)]).await;
        assert_eq!((cancelled.answer.as_str(), cancelled.recorded), ("user_skipped", vec!["user_skipped".to_owned()]));
        assert_eq!(cancelled.discarded.len(), 1);
        let unbound = handoff(step(json!({"name": "token"})), &[("secret_bind", json!({"origin": "https://a.com"}))], "", "", vec![]).await;
        assert_eq!((unbound.answer.as_str(), unbound.asks.len()), ("no_field", 0), "nobody is asked for a value with nowhere to go");
    }

    #[test]
    fn a_value_goes_into_the_field_it_names_or_the_takeovers_own_place() {
        let of = |args: Value| validate(&json!({"handoff": args})).map(|h| h.value.map(|v| (v.surface, v.field, v.identity)));
        let page = of(json!({"kind": "takeover", "surface": "browser", "instructions": "x", "tab": "p1", "value": {"name": "token"}}));
        assert_eq!(page.unwrap().unwrap(), ("browser".into(), "token".into(), Identity { tab: "p1".into(), ..Identity::default() }));
        let app = of(json!({"kind": "takeover", "surface": "computer", "instructions": "x", "window_id": "w1", "value": {"name": "t", "ref": "r2"}}));
        let in_app = Identity { window_id: "w1".into(), reference: "r2".into(), ..Identity::default() };
        assert_eq!(app.unwrap().unwrap(), ("computer".into(), "t".into(), in_app));
        assert!(of(json!({"kind": "takeover", "surface": "computer", "instructions": "x", "window_id": "w1", "value": {"name": "t"}})).is_err());
        assert!(of(json!({"kind": "takeover", "surface": "browser", "instructions": "x", "value": {}})).is_err());
        assert!(of(json!({"kind": "secret", "surface": "browser", "value": {"name": "t"}})).is_err());
        let sign_in =
            json!({"kind": "takeover", "surface": "browser", "instructions": "x", "purpose": "login", "url": "https://a.com/in", "value": {"name": "t"}});
        assert!(of(sign_in).unwrap_err().contains("without purpose"), "a sign-in's card has no field for a value");
    }

    #[tokio::test]
    async fn a_page_that_asks_for_a_sign_in_is_signed_out_unless_the_step_is_that_sign_in() {
        for (need, asks, want) in [("action", true, Some(&json!(true))), ("action", false, None), ("sign_in", true, None)] {
            let args = json!({"handoff": {"kind": "takeover", "surface": "browser", "instructions": "x", "need": need}});
            let run = handoff(args, &[("page_card", json!({"signedOut": asks}))], "", "", vec![decision(false, None, None)]).await;
            assert_eq!(run.asks[0].payload["takeover"].get("signedOut"), want, "{need} {asks}");
        }
    }

    /// Shows the card and waits for good.
    #[derive(Default)]
    struct Unanswered(tokio::sync::Notify);

    #[async_trait]
    impl mixdog_core_api::domain::approval::ApprovalGate for Unanswered {
        async fn request(&self, _: ApprovalAsk) -> ApprovalResolution {
            self.0.notify_one();
            std::future::pending().await
        }
    }

    #[tokio::test]
    async fn a_stopped_call_drops_what_its_secret_request_held() {
        let env = Arc::new(Desk { bind: "", input: "", recorded: Default::default(), gate: Arc::default(), discarded: Default::default() });
        let page = Arc::new(Page([("secret_bind", bound_page())].into_iter().collect()));
        let tool = HandoffUserTool::new(Arc::new(Present), page, env.clone(), Arc::new(|| "req_1".to_owned()));
        let gate = Arc::new(Unanswered::default());
        let ctx = ToolContext { approvals: gate.clone(), ..crate::orch::tests::ctx() };
        tokio::select! {
            _ = tool.call(&ctx, secret_args("browser")) => panic!("nobody answered"),
            () = gate.0.notified() => {}
        }
        assert_eq!(*env.discarded.lock().unwrap(), [("req_1".to_owned(), 0)]);
    }

    #[tokio::test]
    async fn a_browser_secret_without_an_origin_is_blocked_and_without_a_form_has_no_field() {
        let blocked = handoff(secret_args("browser"), &[("secret_bind", json!({"form": "f1"}))], "", "", vec![]).await;
        assert_eq!((blocked.answer.as_str(), blocked.recorded, blocked.asks.len()), ("blocked", vec!["blocked".to_owned()], 0));
        let no_field = handoff(secret_args("browser"), &[("secret_bind", json!({"origin": "https://a.com"}))], "", "", vec![]).await;
        assert_eq!((no_field.answer.as_str(), no_field.recorded, no_field.asks.len()), ("no_field", vec!["no_field".to_owned()], 0));
    }

    #[tokio::test]
    async fn a_computer_secret_ends_as_its_bind_or_the_users_answer_says() {
        let no_field = handoff(secret_args("computer"), &[], "no_field", "", vec![]).await;
        assert_eq!((no_field.answer.as_str(), no_field.asks.len()), ("no_field", 0));
        let refused = handoff(secret_args("computer"), &[], "weird", "", vec![]).await;
        assert_eq!(refused.answer, "blocked");
        let skipped = handoff(secret_args("computer"), &[], "bound", "entered", vec![decision(false, None, None)]).await;
        assert_eq!((skipped.answer.as_str(), skipped.recorded), ("user_skipped", vec!["user_skipped".to_owned()]));
        let provided = decision(true, None, Some(HumanGateResponse::ProvideSecret));
        let filled = handoff(secret_args("computer"), &[], "bound", "entered", vec![provided.clone()]).await;
        assert_eq!(filled.answer, "entered");
        let unknown = handoff(secret_args("computer"), &[], "bound", "garbage", vec![provided]).await;
        assert_eq!(unknown.answer, "blocked");
    }

    #[tokio::test]
    async fn a_finished_takeover_records_done_and_answers_with_the_page() {
        let args = json!({"handoff": {"kind": "takeover", "surface": "browser", "instructions": "sign in"}});
        let page = [("page_url", json!({"url": "https://a.com/home?x=1"}))];
        let run = handoff(args, &page, "", "", vec![decision(true, None, Some(HumanGateResponse::Done))]).await;
        assert_eq!(run.answer, "User pressed Done; page now at https://a.com/home");
        assert_eq!(run.recorded, vec!["done".to_owned()]);
    }

    #[tokio::test]
    async fn a_timed_out_takeover_records_the_outcome_itself() {
        let args = json!({"handoff": {"kind": "takeover", "surface": "browser", "instructions": "sign in"}});
        let run = handoff(args, &[], "", "", vec![ApprovalResolution::TimedOut { at: 1 }]).await;
        assert_eq!((run.answer.as_str(), run.recorded), ("expired", vec!["expired".to_owned()]));
    }

    #[test]
    fn resolve_takeover_tab_resolves_names_visible_positions_zero_padding_and_checks_existence() {
        let list = "Tabs:\n- p1 [v1] (active): Home — https://example.com/\n- p14 [\"qiita\"] (background): Qiita Sign Up — https://qiita.com/signup";
        assert_eq!(resolve_takeover_tab_from_list(list, "qiita").as_deref(), Some("p14"));
        assert_eq!(resolve_takeover_tab_from_list(list, "v1").as_deref(), Some("p1"));
        assert_eq!(resolve_takeover_tab_from_list(list, "V1").as_deref(), Some("p1"));
        assert_eq!(resolve_takeover_tab_from_list(list, "V01").as_deref(), Some("p1"));
        assert_eq!(resolve_takeover_tab_from_list(list, "v001").as_deref(), Some("p1"));
        assert_eq!(resolve_takeover_tab_from_list(list, "v0"), None);
        assert_eq!(resolve_takeover_tab_from_list(list, "P14").as_deref(), Some("p14"));
        assert_eq!(resolve_takeover_tab_from_list(list, "p999"), None);
        assert_eq!(resolve_takeover_tab_from_list(list, "missing"), None);
    }

    #[test]
    fn resolve_takeover_tab_matches_parsed_fields_not_prefixes() {
        let with_tricky_only = "Tabs:\n- p14 [\"foo\"] bar\"] (background): Title — https://example.com/";
        assert_eq!(resolve_takeover_tab_from_list(with_tricky_only, "foo"), None);
        assert_eq!(resolve_takeover_tab_from_list(with_tricky_only, "foo\"] bar").as_deref(), Some("p14"));

        let with_both =
            "Tabs:\n- p14 [\"foo\"] bar\"] (background): Title — https://example.com/\n- p15 [\"foo\"] (popup from p1): Popup — https://example.com/pop";
        assert_eq!(resolve_takeover_tab_from_list(with_both, "foo").as_deref(), Some("p15"));
        assert_eq!(resolve_takeover_tab_from_list(with_both, "foo\"] bar").as_deref(), Some("p14"));
    }

    #[tokio::test]
    async fn a_browser_takeover_resolves_a_named_tab_to_its_page_id() {
        let args = json!({"handoff": {"kind": "takeover", "surface": "browser", "instructions": "complete reCAPTCHA", "tab": "qiita"}});
        let list = "Tabs:\n- p1 [v1] (active): Home — https://example.com/\n- p14 [\"qiita\"] (background): Qiita — https://qiita.com/signup";
        let page = [("list_tabs", json!({"text": list})), ("page_url", json!({"url": "https://qiita.com/home"}))];
        let run = handoff(args, &page, "", "", vec![decision(true, None, Some(HumanGateResponse::Done))]).await;
        assert_eq!(run.asks[0].payload["takeover"]["tab"], "p14");
        assert_eq!(run.answer, "User pressed Done; page now at https://qiita.com/home");
    }

    #[tokio::test]
    async fn a_browser_takeover_rejects_a_well_formed_page_id_missing_from_list_tabs() {
        let args = json!({"handoff": {"kind": "takeover", "surface": "browser", "instructions": "complete reCAPTCHA", "tab": "p999"}});
        let list = "Tabs:\n- p1 [v1] (active): Home — https://example.com/\n- p14 [\"qiita\"] (background): Qiita — https://qiita.com/signup";
        let gate = Arc::new(mixdog_core_api::domain::mock::MockApprovalGate::default());
        let env = Arc::new(Desk { bind: "", input: "", recorded: Default::default(), gate: gate.clone(), discarded: Default::default() });
        let page = [("list_tabs", json!({"text": list}))];
        let tool = HandoffUserTool::new(Arc::new(Present), Arc::new(Page(page.into_iter().collect())), env, Arc::new(|| "req_1".to_owned()));
        let ctx = ToolContext { approvals: gate.clone(), ..crate::orch::tests::ctx() };
        let err = tool.call(&ctx, args).await.expect_err("nonexistent p999 must be rejected");
        assert!(err.message_for_model.contains("p999"), "unexpected error: {}", err.message_for_model);
        assert!(gate.asks.lock().unwrap().is_empty(), "must not send a card for a nonexistent tab");
    }

    #[test]
    fn validation_wordings_and_defaults() {
        assert_eq!(validate(&json!({})).unwrap_err(), "handoff_user needs a handoff");
        assert_eq!(validate(&json!({"handoff":{"kind":"takeover","surface":"browser"}})).unwrap_err(), "handoff_user takeover needs instructions");
        let h = validate(&json!({"handoff":{"kind":"takeover","surface":"browser","instructions":"do it on shop.example.com","tab":"p1"}})).unwrap();
        assert_eq!((h.need.as_str(), h.identity.tab.as_str()), ("action", "p1"));
        assert_eq!(handoff_site(&h), "shop.example.com");
    }
}
