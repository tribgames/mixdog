//! `browser` and `browser_devtools`: argument contract and dispatch over `host/browser/command`.
//! The page is driven by Electron; approvals and grants for submit/post/upload are decided by
//! the core's browser policy (`item/browser/requestApproval`), not here.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;

use async_trait::async_trait;
use mixdog_browser_engine::limits::MAX_CONCURRENT;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolErrorCode;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_protocol::JsonValue;
use serde_json::Map;
use serde_json::Value;

use super::browser_bridge_run::CAPACITY_REFUSAL;
use super::host::BROWSER_UNAVAILABLE;
use super::host::HostCommandError;
use super::host::HostCommands;
use super::host::command_cancelled;
use super::host::command_error;
use super::host::render_browser_output;
use super::mail_links;
use crate::orch::schema::value_error;
use crate::orch::util::JsStr;
use crate::orch::util::invalid;
use crate::orch::util::spec_from_def;

pub const MAX_REQUEST_BYTES: usize = 256 * 1024;

pub const DEVTOOLS_ACTIONS: [&str; 6] = ["emulate", "cookies", "storage", "intercept", "init_script", "performance"];
/// Actions that only observe the page, so a lost answer may be asked again.
pub const OBSERVATION_ACTIONS: [&str; 10] = ["snapshot", "read", "extract", "locate", "status", "console", "network", "list_tabs", "downloads", "wait"];
const SEQUENCE_STEP_ACTIONS: [&str; 8] = ["click", "fill", "type", "select", "hover", "press", "scroll", "wait"];

const PAGE_TARGET: [&str; 2] = ["tab", "background"];
const SNAPSHOT_FILTERS: [&str; 4] = ["query", "viewportOnly", "maxElements", "maxChars"];
const SCREENSHOT_OPTIONS: [&str; 4] = ["fullPage", "format", "quality", "image_output"];
const POST_ACTION: [&str; 4] = ["expect", "settleMs", "brief", "snapshot"];

/// One action's accepted input fields and the alternative groups of which one must be present.
struct Contract {
    action: &'static str,
    fields: Vec<&'static str>,
    required_any: Vec<Vec<&'static str>>,
}

fn post_action_snapshot() -> Vec<&'static str> {
    [&PAGE_TARGET[..], &SNAPSHOT_FILTERS, &["includeScreenshot"], &SCREENSHOT_OPTIONS, &POST_ACTION].concat()
}

fn with_post(extra: &[&'static str]) -> Vec<&'static str> {
    [post_action_snapshot(), extra.to_vec()].concat()
}

fn row(action: &'static str, fields: Vec<&'static str>, required_any: &[&[&'static str]]) -> Contract {
    Contract { action, fields, required_any: required_any.iter().map(|g| g.to_vec()).collect() }
}

fn contracts() -> Vec<Contract> {
    let page = PAGE_TARGET.to_vec();
    let pt = |extra: &[&'static str]| [page.clone(), extra.to_vec()].concat();
    vec![
        row("navigate", with_post(&["url", "reload"]), &[&["url"], &["reload"]]),
        row(
            "snapshot",
            pt(&["query", "viewportOnly", "maxElements", "maxChars", "mode", "ref", "target", "fullPage", "format", "quality", "image_output", "settleMs"]),
            &[],
        ),
        row("locate", pt(&["query", "limit"]), &[&["query"]]),
        row("evaluate", with_post(&["script", "ref", "timeoutMs", "maxChars"]), &[&["script"]]),
        row(
            "emulate",
            with_post(&[
                "width",
                "height",
                "deviceScaleFactor",
                "mobile",
                "touch",
                "userAgent",
                "locale",
                "timezone",
                "colorScheme",
                "reducedMotion",
                "networkProfile",
                "cpuThrottlingRate",
                "orientation",
                "latitude",
                "longitude",
                "accuracy",
                "headers",
                "reset",
            ]),
            &[],
        ),
        row("cookies", pt(&["operation", "url", "name", "value", "domain", "path", "secure", "httpOnly", "sameSite", "expirationDate"]), &[]),
        row("storage", pt(&["operation", "storageType", "name", "value"]), &[]),
        row("performance", pt(&["operation", "reload", "saveTrace"]), &[]),
        row(
            "click",
            with_post(&["ref", "target", "snapshotId", "x", "y", "pointer", "button", "modifiers", "doubleClick"]),
            &[&["ref"], &["target"], &["snapshotId", "x", "y"]],
        ),
        row(
            "fill",
            with_post(&["ref", "target", "text", "checked", "fields", "submit", "savedAccount", "sensitive"]),
            &[&["ref", "text"], &["target", "text"], &["ref", "checked"], &["target", "checked"], &["fields"], &["savedAccount"]],
        ),
        row("type", with_post(&["ref", "target", "text", "submit"]), &[&["ref", "text"], &["target", "text"]]),
        row("select", with_post(&["ref", "target", "values"]), &[&["ref"], &["target"]]),
        row("hover", with_post(&["ref", "target", "snapshotId", "x", "y"]), &[&["ref"], &["target"], &["snapshotId", "x", "y"]]),
        row(
            "drag",
            with_post(&["ref", "target", "targetRef", "dropTarget", "snapshotId", "x", "y", "targetX", "targetY", "pointer"]),
            &[&["ref", "targetRef"], &["target", "dropTarget"], &["snapshotId", "x", "y", "targetX", "targetY"]],
        ),
        row("upload", with_post(&["ref", "target", "paths"]), &[&["paths"]]),
        row("handle_dialog", with_post(&["accept", "promptText"]), &[]),
        row("press", with_post(&["key"]), &[&["key"]]),
        row("scroll", with_post(&["ref", "target", "snapshotId", "x", "y", "dx", "dy", "text"]), &[]),
        row("back", post_action_snapshot(), &[]),
        row("sequence", with_post(&["steps"]), &[&["steps"]]),
        row("read", pt(&["query", "maxChars", "offset"]), &[]),
        row("extract", pt(&["selector", "attributes", "limit", "maxChars"]), &[&["selector"]]),
        row("wait", pt(&["query", "viewportOnly", "maxElements", "maxChars", "brief", "snapshot", "text", "textGone", "url", "timeoutMs"]), &[]),
        row("status", page.clone(), &[]),
        row("console", pt(&["level", "query", "limit"]), &[]),
        row("network", pt(&["requestId", "resourceTypes", "limit", "frameLimit", "maxChars", "query"]), &[]),
        row("intercept", pt(&["operation", "url", "resourceTypes", "abort", "body", "ruleId"]), &[]),
        row("init_script", pt(&["operation", "script", "scriptId"]), &[]),
        row("list_tabs", vec![], &[]),
        row("close_tab", vec!["tab", "tabs", "all"], &[]),
        row("downloads", vec!["downloadId", "wait", "attach", "timeoutMs"], &[]),
        row("open", page, &[]),
        row("hide", vec![], &[]),
    ]
}

fn has_value(input: &Map<String, Value>, name: &str) -> bool {
    input.get(name).is_some_and(|v| !v.is_null())
}

/// A parsed `browser` call: the action and its input object.
#[derive(Clone, PartialEq, Debug)]
pub struct BrowserCall {
    pub action: String,
    pub input: Map<String, Value>,
}

/// Whether a `browser` call may change something: every action but the pure observations the engine lets overlap on a page
/// ([`mixdog_browser_engine::limits::is_read_only_action`]), its action read as [`validate`] reads it.
pub fn browser_call_mutates(args: &Value) -> bool {
    !args.get("action").and_then(Value::as_str).map(str::trim).is_some_and(mixdog_browser_engine::limits::is_read_only_action)
}

/// Validates a call of `tool` (`browser` or `browser_devtools`); `schema_fields` is the input
/// schema's `properties` object, whose `maxLength`s bound the string fields.
pub fn validate(tool: &str, args: &Value, schema_fields: &Map<String, Value>) -> Result<BrowserCall, String> {
    let object = args.as_object().ok_or("browser arguments must be an object")?;
    let action = object.get("action").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned();
    let table = contracts();
    let Some(contract) = table.iter().find(|c| c.action == action) else {
        let shown = if action.is_empty() { "(empty)" } else { action.as_str() };
        return Err(format!("unknown browser action \"{shown}\""));
    };
    let owner = if DEVTOOLS_ACTIONS.contains(&action.as_str()) { "browser_devtools" } else { "browser" };
    if !tool.is_empty() && tool != owner {
        return Err(format!("browser action \"{action}\" belongs to the {owner} tool; call {owner} with the same input"));
    }
    let input = resolve_input(&action, object)?;
    let unsupported: Vec<&str> = input.keys().map(String::as_str).filter(|k| !contract.fields.contains(k)).collect();
    if !unsupported.is_empty() {
        return Err(format!("browser action \"{action}\" does not accept input field(s): {}", unsupported.join(", ")));
    }
    bounded_fields(&action, &input, schema_fields)?;
    for field in ["target", "dropTarget"] {
        if let Some(spec) = input.get(field) {
            target_spec(spec, &format!("browser action \"{action}\" input.{field}"))?;
        }
    }
    if ["snapshot", "read", "wait"].contains(&action.as_str())
        && let Some(query) = input.get("query")
    {
        query_syntax(query, &format!("browser action \"{action}\" input.query"))?;
    }
    target_form(&action, contract, &input)?;
    action_rules(&action, &input)?;
    for (name, value) in &input {
        let schema = schema_fields.get(name).cloned().unwrap_or_else(|| Value::Object(Map::new()));
        if let Some(error) = value_error(value, &schema, &format!("browser action \"{action}\" input.{name}")) {
            return Err(error);
        }
    }
    Ok(BrowserCall { action, input })
}

/// The input nested under `input` (a JSON-object string is read as the object), or the root
/// fields of the flat shape. Root fields beside a nested input are refused.
fn resolve_input(action: &str, args: &Map<String, Value>) -> Result<Map<String, Value>, String> {
    let Some(nested) = args.get("input") else {
        return Ok(args.iter().filter(|(k, _)| k.as_str() != "action").map(|(k, v)| (k.clone(), v.clone())).collect());
    };
    let stray: Vec<&str> = args.keys().map(String::as_str).filter(|k| *k != "input" && *k != "action").collect();
    let parsed = match nested {
        Value::String(s) if s.js_trim_start().starts_with('{') => {
            serde_json::from_str::<Value>(s.js_trim()).ok().filter(Value::is_object).unwrap_or_else(|| nested.clone())
        }
        other => other.clone(),
    };
    let input = match parsed {
        Value::Null => Map::new(),
        Value::Object(o) => o,
        _ => return Err(format!("browser action \"{action}\" input must be an object")),
    };
    if !stray.is_empty() {
        return Err(format!("browser action \"{action}\" fields must be inside input: {}", stray.join(", ")));
    }
    Ok(input)
}

fn bounded_fields(action: &str, input: &Map<String, Value>, schema: &Map<String, Value>) -> Result<(), String> {
    for (name, def) in schema {
        if def.get("type").and_then(Value::as_str) != Some("string") {
            continue;
        }
        let Some(max) = def.get("maxLength").and_then(Value::as_u64) else { continue };
        let Some(value) = input.get(name) else { continue };
        let limit = if name == "script" && action == "init_script" { 20_000 } else { max as usize };
        if !value.as_str().is_some_and(|s| mixdog_js::utf16_len(s) <= limit) {
            return Err(format!("browser action \"{action}\" input.{name} must be a string of at most {limit} characters"));
        }
    }
    for (name, count, item) in [("modifiers", 4, 20), ("paths", 10, 32_767), ("resourceTypes", 20, 40), ("values", 100, 4_096), ("tabs", 24, 64)] {
        let Some(value) = input.get(name) else { continue };
        let ok = value.as_array().is_some_and(|a| a.len() <= count && a.iter().all(|v| v.as_str().is_some_and(|s| mixdog_js::utf16_len(s) <= item)));
        if !ok {
            return Err(format!("browser action \"{action}\" input.{name} requires at most {count} strings of at most {item} characters"));
        }
    }
    Ok(())
}

/// Exactly one target form: a second complete form, or a field that belongs only to another
/// form, is a contradiction.
fn target_form(action: &str, c: &Contract, input: &Map<String, Value>) -> Result<(), String> {
    if c.required_any.is_empty() {
        return Ok(());
    }
    let matching: Vec<&Vec<&str>> = c.required_any.iter().filter(|g| g.iter().all(|n| has_value(input, n))).collect();
    let Some(first) = matching.first() else {
        let groups: Vec<String> = c.required_any.iter().map(|g| g.join("+")).collect();
        return Err(format!("browser action \"{action}\" requires input.{}", groups.join(" or input.")));
    };
    let stray = c.required_any.iter().any(|g| !std::ptr::eq(g, *first) && g.iter().any(|n| input.contains_key(*n) && !first.contains(n)));
    if matching.len() > 1 || stray {
        return Err(format!("browser action \"{action}\" accepts only one input target form"));
    }
    Ok(())
}

type Rule = fn(&str, &Map<String, Value>) -> Result<(), String>;

/// Action-specific rules, in the order they are reported.
const RULES: [Rule; 17] = [
    navigate_rule,
    wait_rule,
    fill_fields_rule,
    sensitive_fill_rule,
    scroll_rule,
    screenshot_options_rule,
    snapshot_target_rule,
    screenshot_format_rule,
    snapshot_option_rule,
    close_tab_rule,
    touch_click_rule,
    sequence_rule,
    save_trace_rule,
    extract_rule,
    emulate_rule,
    expect_rule,
    rule_operation,
];

fn action_rules(action: &str, input: &Map<String, Value>) -> Result<(), String> {
    RULES.iter().try_for_each(|rule| rule(action, input))
}

fn navigate_rule(action: &str, input: &Map<String, Value>) -> Result<(), String> {
    if action == "navigate" && !has_value(input, "url") && input.get("reload") != Some(&Value::Bool(true)) {
        return Err("browser action \"navigate\" requires input.url or input.reload=true".to_owned());
    }
    Ok(())
}

fn wait_rule(action: &str, input: &Map<String, Value>) -> Result<(), String> {
    if action != "wait" {
        return Ok(());
    }
    let nonblank = |name: &str| input.get(name).and_then(Value::as_str).is_some_and(|s| !s.js_trim().is_empty());
    if !nonblank("text") && !nonblank("textGone") && !nonblank("url") {
        return Err("browser action \"wait\" requires input.text, input.textGone, or input.url".to_owned());
    }
    Ok(())
}

fn snapshot_option_rule(action: &str, input: &Map<String, Value>) -> Result<(), String> {
    let Some(value) = input.get("snapshot") else { return Ok(()) };
    let Some(mode) = value.as_str().filter(|m| matches!(*m, "none" | "brief" | "full")) else {
        return Err(format!("browser action \"{action}\" input.snapshot must be \"none\", \"brief\", or \"full\""));
    };
    if mode == "none" && input.get("brief") == Some(&Value::Bool(true)) {
        return Err(format!("browser action \"{action}\" cannot combine input.snapshot=\"none\" with input.brief=true"));
    }
    Ok(())
}

fn close_tab_rule(action: &str, input: &Map<String, Value>) -> Result<(), String> {
    if action != "close_tab" {
        return Ok(());
    }
    let has_tab = input.get("tab").and_then(Value::as_str).is_some_and(|s| !s.js_trim().is_empty());
    let has_tabs = match input.get("tabs") {
        None => false,
        Some(Value::Array(items)) if !items.is_empty() && items.iter().all(|v| v.as_str().is_some_and(|s| !s.js_trim().is_empty())) => true,
        Some(_) => return Err("browser action \"close_tab\" input.tabs must be a non-empty array of tab names or page IDs".to_owned()),
    };
    let all = match input.get("all") {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return Err("browser action \"close_tab\" input.all must be a boolean".to_owned()),
    };
    if all && (input.contains_key("tab") || input.contains_key("tabs")) {
        return Err("browser action \"close_tab\" cannot combine input.all=true with input.tab or input.tabs".to_owned());
    }
    if !has_tab && !has_tabs && !all {
        return Err("browser action \"close_tab\" requires input.tab, input.tabs, or input.all=true".to_owned());
    }
    Ok(())
}

fn touch_click_rule(action: &str, input: &Map<String, Value>) -> Result<(), String> {
    if action == "click"
        && input.get("pointer").and_then(Value::as_str) == Some("touch")
        && (input.get("button").is_some() || input.get("modifiers").is_some() || input.get("doubleClick") == Some(&Value::Bool(true)))
    {
        return Err("browser action \"click\" pointer=touch does not accept button, modifiers, or doubleClick".to_owned());
    }
    Ok(())
}

fn save_trace_rule(_: &str, input: &Map<String, Value>) -> Result<(), String> {
    if input.contains_key("saveTrace")
        && !(input.get("saveTrace").is_some_and(Value::is_boolean) && input.get("operation").and_then(Value::as_str) == Some("start"))
    {
        return Err("performance saveTrace requires operation=start and a boolean".to_owned());
    }
    Ok(())
}

fn sequence_rule(action: &str, input: &Map<String, Value>) -> Result<(), String> {
    if action == "sequence" { sequence_steps(input.get("steps")) } else { Ok(()) }
}

/// A target names one element by role and/or accessible name, or by a CSS selector; the host
/// insists on exactly one match at dispatch time.
fn target_spec(spec: &Value, at: &str) -> Result<(), String> {
    let Some(spec) = spec.as_object() else {
        return Err(format!("{at} must be an object with role, name, and/or selector"));
    };
    let unsupported: Vec<&str> = spec.keys().map(String::as_str).filter(|k| !["role", "name", "selector", "exact", "nth"].contains(k)).collect();
    if !unsupported.is_empty() {
        return Err(format!("{at} does not accept field(s): {}", unsupported.join(", ")));
    }
    for (name, limit) in [("role", 60), ("name", 500), ("selector", 4_096)] {
        if let Some(v) = spec.get(name)
            && !v.as_str().is_some_and(|s| mixdog_js::utf16_len(s) <= limit)
        {
            return Err(format!("{at}.{name} must be a string of at most {limit} characters"));
        }
    }
    if spec.get("exact").is_some_and(|v| !v.is_boolean()) {
        return Err(format!("{at}.exact must be a boolean"));
    }
    if spec.get("nth").is_some_and(|v| !v.as_u64().is_some_and(|n| (1..=500).contains(&n))) {
        return Err(format!("{at}.nth must be an integer from 1 to 500"));
    }
    let present = |n: &str| spec.get(n).and_then(Value::as_str).is_some_and(|s| !s.js_trim().is_empty());
    if !present("role") && !present("name") && !present("selector") {
        return Err(format!("{at} requires role, name, and/or selector"));
    }
    if spec.get("exact") == Some(&Value::Bool(true)) && !present("name") {
        return Err(format!("{at}.exact applies to name"));
    }
    Ok(())
}

/// Keywords match with OR; `/pattern/` or `/pattern/i` is a regular expression and must
/// compile as an ECMAScript pattern (V8 reports the error). Other flags change matching semantics the page-side
/// matcher does not implement, so they are refused.
fn query_syntax(query: &Value, at: &str) -> Result<(), String> {
    let Some(q) = query.as_str() else { return Ok(()) };
    let q = q.js_trim();
    let Some(rest) = q.strip_prefix('/') else { return Ok(()) };
    let Some(close) = rest.rfind('/') else { return Ok(()) };
    let (body, flags) = (&rest[..close], &rest[close + 1..]);
    if body.is_empty() || !flags.chars().all(|c| c.is_ascii_lowercase()) {
        return Ok(());
    }
    if !flags.replace('i', "").is_empty() {
        return Err(format!("{at} regular expression accepts only the i flag"));
    }
    let engine_flags = if flags.contains('i') { "i" } else { "" };
    match mixdog_js::js_regex_error(body, engine_flags) {
        Some(message) => Err(format!("{at} regular expression is invalid: {message}")),
        None => Ok(()),
    }
}
fn fill_field_verdict(field: &Value, index: usize) -> Result<bool, String> {
    let at = format!("browser action \"fill\" input.fields[{index}]");
    let Some(field) = field.as_object() else { return Err(format!("{at} must be an object")) };
    let bad: Vec<&str> = field.keys().map(String::as_str).filter(|k| !["ref", "target", "text", "value", "values", "checked"].contains(k)).collect();
    if !bad.is_empty() {
        return Err(format!("{at} does not accept field(s): {}", bad.join(", ")));
    }
    let has_ref = field.get("ref").and_then(Value::as_str).is_some_and(|s| !s.js_trim().is_empty());
    let has_target = field.contains_key("target");
    if has_ref == has_target {
        return Err(format!("{at} requires ref or target, not both"));
    }
    if has_target {
        target_spec(&field["target"], &format!("{at}.target"))?;
    }
    let has_text = field.get("text").is_some_and(Value::is_string);
    let has_value = field.get("value").is_some_and(Value::is_string);
    let values = field.get("values").and_then(Value::as_array).filter(|v| !v.is_empty() && v.len() <= 100 && v.iter().all(Value::is_string));
    let has_checked = field.get("checked").is_some_and(Value::is_boolean);
    let payloads = usize::from(has_text || has_value) + usize::from(values.is_some()) + usize::from(has_checked);
    if payloads != 1 || (has_text && has_value) {
        return Err(format!("{at} requires exactly one of text/value, values, or checked"));
    }
    let long = |v: Option<&Value>, max: usize| v.and_then(Value::as_str).is_some_and(|s| mixdog_js::utf16_len(s) > max);
    if (has_ref && long(field.get("ref"), 128))
        || long(field.get("text"), 100_000)
        || long(field.get("value"), 100_000)
        || values.is_some_and(|v| v.iter().any(|s| long(Some(s), 4_096)))
    {
        return Err(format!("{at} is too large"));
    }
    Ok(has_target)
}

fn fill_fields_rule(action: &str, input: &Map<String, Value>) -> Result<(), String> {
    if action != "fill" || !input.contains_key("fields") {
        return Ok(());
    }
    let fields = input["fields"].as_array().filter(|f| (1..=30).contains(&f.len()));
    let Some(fields) = fields else {
        return Err("browser action \"fill\" input.fields requires 1 to 30 items".to_owned());
    };
    let mut targeted = 0;
    for (i, field) in fields.iter().enumerate() {
        if fill_field_verdict(field, i)? {
            targeted += 1;
        }
    }
    // Targets resolve against one fresh observation that retires the caller's refs, so a batch
    // is addressed one way or the other.
    if targeted != 0 && targeted != fields.len() {
        return Err("browser action \"fill\" input.fields must use ref for every item or target for every item".to_owned());
    }
    Ok(())
}

/// A sensitive fill's text is kept out of every stored transcript at any length; an empty one
/// has nothing to protect and is refused.
fn sensitive_fill_rule(action: &str, input: &Map<String, Value>) -> Result<(), String> {
    if action != "fill" || input.get("sensitive") != Some(&Value::Bool(true)) {
        return Ok(());
    }
    let mut values = vec![input.get("text")];
    for field in input.get("fields").and_then(Value::as_array).into_iter().flatten() {
        values.push(field.get("text"));
        values.push(field.get("value"));
    }
    if values.into_iter().any(|v| v.and_then(Value::as_str).is_some_and(str::is_empty)) {
        return Err("browser action \"fill\" input.sensitive text must not be empty".to_owned());
    }
    Ok(())
}

fn screenshot_options_rule(action: &str, input: &Map<String, Value>) -> Result<(), String> {
    let touched = SCREENSHOT_OPTIONS.iter().any(|n| input.contains_key(*n));
    if action == "snapshot" && touched {
        let mode = input.get("mode").and_then(Value::as_str).unwrap_or("semantic");
        if mode == "semantic" {
            return Err("browser action \"snapshot\" screenshot options require input.mode=visual or input.mode=both".to_owned());
        }
        if input.get("fullPage") == Some(&Value::Bool(true)) && mode == "both" {
            return Err("browser action \"snapshot\" fullPage is inspection-only and requires input.mode=visual".to_owned());
        }
    } else if touched && input.get("includeScreenshot") != Some(&Value::Bool(true)) {
        return Err(format!("browser action \"{action}\" screenshot options require input.includeScreenshot=true"));
    }
    Ok(())
}

/// A snapshot target crops the image to that element; the document-sized and printed forms
/// have no element to crop.
fn snapshot_target_rule(action: &str, input: &Map<String, Value>) -> Result<(), String> {
    if action != "snapshot" || !(input.contains_key("ref") || input.contains_key("target")) {
        return Ok(());
    }
    if input.contains_key("ref") && input.contains_key("target") {
        return Err("browser action \"snapshot\" accepts only one input target form".to_owned());
    }
    if input.get("mode").and_then(Value::as_str).unwrap_or("semantic") != "visual" {
        return Err("browser action \"snapshot\" input.ref or input.target crops the image and requires input.mode=visual".to_owned());
    }
    if input.get("fullPage") == Some(&Value::Bool(true)) {
        return Err("browser action \"snapshot\" input.ref or input.target cannot be combined with fullPage".to_owned());
    }
    if input.get("format").and_then(Value::as_str) == Some("pdf") {
        return Err("browser action \"snapshot\" format=pdf prints the whole page; drop input.ref or input.target".to_owned());
    }
    Ok(())
}

fn screenshot_format_rule(action: &str, input: &Map<String, Value>) -> Result<(), String> {
    let format = input.get("format").and_then(Value::as_str);
    if format != Some("jpeg") && input.contains_key("quality") {
        return Err("browser screenshot input.quality is supported only with input.format=jpeg".to_owned());
    }
    if format == Some("pdf") {
        if action != "snapshot" || input.get("mode").and_then(Value::as_str).unwrap_or("semantic") != "visual" {
            return Err("browser format=pdf requires action \"snapshot\" with input.mode=visual".to_owned());
        }
        if input.contains_key("image_output") && input.get("image_output").and_then(Value::as_str) != Some("file") {
            return Err("browser format=pdf always writes a file; drop input.image_output".to_owned());
        }
    }
    Ok(())
}

fn extract_rule(action: &str, input: &Map<String, Value>) -> Result<(), String> {
    if action != "extract" {
        return Ok(());
    }
    if !input.get("selector").and_then(Value::as_str).is_some_and(|s| !s.js_trim().is_empty()) {
        return Err("browser action \"extract\" requires a non-empty input.selector".to_owned());
    }
    if let Some(names) = input.get("attributes") {
        let ok = names.as_array().is_some_and(|a| {
            !a.is_empty() && a.len() <= 12 && a.iter().all(|n| n.as_str().is_some_and(|n| !n.js_trim().is_empty() && mixdog_js::utf16_len(n) <= 60))
        });
        if !ok {
            return Err("browser action \"extract\" input.attributes requires 1 to 12 attribute names".to_owned());
        }
    }
    Ok(())
}

fn emulate_rule(action: &str, input: &Map<String, Value>) -> Result<(), String> {
    if action != "emulate" {
        return Ok(());
    }
    if has_value(input, "latitude") != has_value(input, "longitude") {
        return Err("browser action \"emulate\" geolocation requires input.latitude and input.longitude together".to_owned());
    }
    if input.contains_key("accuracy") && !has_value(input, "latitude") {
        return Err("browser action \"emulate\" input.accuracy requires latitude and longitude".to_owned());
    }
    if let Some(headers) = input.get("headers") {
        let ok = headers.as_object().is_some_and(|h| !h.is_empty() && h.len() <= 20 && h.values().all(Value::is_string));
        if !ok {
            return Err("browser action \"emulate\" input.headers requires 1 to 20 header names with string values".to_owned());
        }
    }
    Ok(())
}

fn expect_rule(action: &str, input: &Map<String, Value>) -> Result<(), String> {
    let Some(expected) = input.get("expect") else { return Ok(()) };
    let ok = expected.as_object().is_some_and(|e| {
        e.keys().all(|k| ["text", "textGone", "url", "timeoutMs"].contains(&k.as_str()))
            && ["text", "textGone", "url"].iter().all(|n| e.get(*n).is_none_or(|v| v.as_str().is_some_and(|s| mixdog_js::utf16_len(s) <= 10_000)))
    });
    if ok { Ok(()) } else { Err(format!("browser action \"{action}\" input.expect is invalid or too large")) }
}
fn scroll_rule(action: &str, input: &Map<String, Value>) -> Result<(), String> {
    if action != "scroll" {
        return Ok(());
    }
    let forms: [&[&str]; 4] = [&["ref"], &["target"], &["snapshotId", "x", "y"], &["text"]];
    let touched: Vec<&&[&str]> = forms.iter().filter(|f| f.iter().any(|n| input.contains_key(*n))).collect();
    if touched.len() > 1 {
        return Err("browser action \"scroll\" accepts only one input target form".to_owned());
    }
    if let Some(form) = touched.first()
        && !form.iter().all(|n| has_value(input, n))
    {
        return Err(format!("browser action \"scroll\" target requires input.{}", form.join("+")));
    }
    Ok(())
}

fn step_fields(step_action: &str) -> Option<(&'static [&'static str], &'static [&'static [&'static str]])> {
    Some(match step_action {
        "click" => (&["ref", "target"], &[&["ref"], &["target"]]),
        "fill" => (
            &["ref", "target", "text", "checked", "submit", "savedAccount"],
            &[&["ref", "text"], &["target", "text"], &["ref", "checked"], &["target", "checked"], &["savedAccount"]],
        ),
        "type" => (&["ref", "target", "text", "submit"], &[&["ref", "text"], &["target", "text"]]),
        "select" => (&["ref", "target", "values"], &[&["ref", "values"], &["target", "values"]]),
        "hover" => (&["ref", "target"], &[&["ref"], &["target"]]),
        "press" => (&["key"], &[&["key"]]),
        "scroll" => (&["ref", "target", "dx", "dy"], &[]),
        "wait" => (&["text", "textGone", "url", "timeoutMs"], &[&["text"], &["textGone"], &["url"]]),
        _ => return None,
    })
}

fn sequence_steps(steps: Option<&Value>) -> Result<(), String> {
    let steps = steps.and_then(Value::as_array).filter(|s| (2..=6).contains(&s.len()));
    let Some(steps) = steps else {
        return Err("browser action \"sequence\" input.steps requires 2 to 6 steps".to_owned());
    };
    for (index, step) in steps.iter().enumerate() {
        let at = format!("browser action \"sequence\" input.steps[{index}]");
        let Some(step) = step.as_object() else { return Err(format!("{at} must be an object")) };
        let step_action = step.get("action").and_then(Value::as_str).map(str::trim).unwrap_or_default();
        let Some((allowed, required)) = step_fields(step_action) else {
            return Err(format!("{at} action must be one of {}", SEQUENCE_STEP_ACTIONS.join(", ")));
        };
        let bad: Vec<&str> = step.keys().map(String::as_str).filter(|k| *k != "action" && !allowed.contains(k)).collect();
        if !bad.is_empty() {
            return Err(format!("{at} does not accept field(s): {}", bad.join(", ")));
        }
        if !required.is_empty() && !required.iter().any(|g| g.iter().all(|n| has_value(step, n))) {
            let groups: Vec<String> = required.iter().map(|g| g.join("+")).collect();
            return Err(format!("{at} requires {}", groups.join(" or ")));
        }
        if has_value(step, "ref") && has_value(step, "target") {
            return Err(format!("{at} accepts ref or target, not both"));
        }
        if has_value(step, "savedAccount") && ["ref", "target", "text", "checked"].iter().any(|n| has_value(step, n)) {
            return Err(format!("{at} savedAccount fills the whole sign-in form; it takes no ref, target, text, or checked"));
        }
        if let Some(target) = step.get("target") {
            target_spec(target, &format!("{at}.target"))?;
        }
        if step_action == "select"
            && !step.get("values").and_then(Value::as_array).is_some_and(|v| !v.is_empty() && v.len() <= 100 && v.iter().all(Value::is_string))
        {
            return Err(format!("{at} values must be a non-empty array of strings"));
        }
        for (name, limit) in [("ref", 128), ("text", 100_000), ("textGone", 10_000), ("url", 8_192), ("key", 100)] {
            if let Some(v) = step.get(name)
                && !v.as_str().is_some_and(|s| mixdog_js::utf16_len(s) <= limit)
            {
                return Err(format!("{at}.{name} must be a string of at most {limit} characters"));
            }
        }
        if step.get("values").and_then(Value::as_array).is_some_and(|v| v.iter().any(|s| s.as_str().is_some_and(|s| mixdog_js::utf16_len(s) > 4_096))) {
            return Err(format!("{at}.values entries are limited to 4096 characters"));
        }
    }
    Ok(())
}

/// intercept / init_script: add, remove, list, clear over a rule or script.
fn rule_operation(action: &str, input: &Map<String, Value>) -> Result<(), String> {
    if action != "intercept" && action != "init_script" {
        return Ok(());
    }
    let operation = input.get("operation").and_then(Value::as_str).unwrap_or("list").js_trim().to_lowercase();
    if !["add", "remove", "list", "clear"].contains(&operation.as_str()) {
        return Err(format!("browser action \"{action}\" operation must be add, remove, list, or clear"));
    }
    let rule_fields: &[&str] = if action == "intercept" { &["url", "abort", "body", "resourceTypes"] } else { &["script"] };
    if operation != "add" {
        let stray: Vec<&str> = rule_fields.iter().copied().filter(|n| input.contains_key(*n)).collect();
        if !stray.is_empty() {
            return Err(format!("browser action \"{action}\" {operation} does not accept input field(s): {}", stray.join(", ")));
        }
    }
    let handle = if action == "intercept" { "ruleId" } else { "scriptId" };
    let handle_set = input.get(handle).and_then(Value::as_str).is_some_and(|s| !s.js_trim().is_empty());
    if operation == "remove" && !handle_set {
        return Err(format!("browser action \"{action}\" remove requires input.{handle} from an {action} list"));
    }
    if operation != "remove" && input.contains_key(handle) {
        return Err(format!("browser action \"{action}\" input.{handle} belongs to remove"));
    }
    if operation != "add" {
        return Ok(());
    }
    let nonblank = |n: &str| input.get(n).and_then(Value::as_str).is_some_and(|s| !s.js_trim().is_empty());
    if action == "init_script" && !nonblank("script") {
        return Err("browser action \"init_script\" add requires input.script".to_owned());
    }
    if action == "intercept" {
        if !nonblank("url") {
            return Err("browser action \"intercept\" add requires input.url, a wildcard pattern such as \"*/api/*\"".to_owned());
        }
        let abort = input.get("abort") == Some(&Value::Bool(true));
        let body = input.contains_key("body");
        if abort && body {
            return Err("browser action \"intercept\" add takes input.abort or input.body, not both".to_owned());
        }
        if !abort && !body {
            return Err("browser action \"intercept\" add requires input.abort=true or input.body".to_owned());
        }
    }
    Ok(())
}

/// The browser commands of both tools running now in this process, per session: each session's allowance of
/// `MAX_CONCURRENT_BROWSER_COMMANDS`. A command waiting for a person to let go of a page holds its place for that long, so one
/// session's waiting commands never refuse another session's.
struct Running(Mutex<BTreeMap<String, usize>>);

impl Running {
    const fn new() -> Self {
        Self(Mutex::new(BTreeMap::new()))
    }

    fn counts(&self) -> MutexGuard<'_, BTreeMap<String, usize>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[cfg(test)]
    fn of(&self, session: &str) -> usize {
        self.counts().get(session).copied().unwrap_or(0)
    }
}

static RUNNING: Running = Running::new();

/// A place among the commands of a session running at once; given back when dropped.
struct Slot {
    running: &'static Running,
    session: String,
}

impl Slot {
    /// `None` when [`MAX_CONCURRENT`] commands of `session` already run.
    fn take(running: &'static Running, session: &str) -> Option<Self> {
        let mut counts = running.counts();
        let now = counts.entry(session.to_owned()).or_default();
        if *now >= MAX_CONCURRENT {
            return None;
        }
        *now += 1;
        Some(Self { running, session: session.to_owned() })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut counts = self.running.counts();
        if let Some(now) = counts.get_mut(&self.session) {
            *now -= 1;
            if *now == 0 {
                counts.remove(&self.session);
            }
        }
    }
}

pub struct BrowserTool {
    spec: ToolSpec,
    host: Arc<dyn HostCommands>,
    schema_fields: Map<String, Value>,
    running: &'static Running,
}

impl BrowserTool {
    pub fn browser(host: Arc<dyn HostCommands>) -> Self {
        Self::build(include_str!("defs/browser.json"), host)
    }

    pub fn devtools(host: Arc<dyn HostCommands>) -> Self {
        Self::build(include_str!("defs/browser_devtools.json"), host)
    }

    fn build(def: &'static str, host: Arc<dyn HostCommands>) -> Self {
        let spec = spec_from_def(def, false, &["browser"]);
        let schema_fields = spec.input_schema["properties"]["input"]["properties"].as_object().cloned().unwrap_or_default();
        Self { spec, host, schema_fields, running: &RUNNING }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

    use serde_json::json;

    use super::*;

    fn check(tool: &str, args: Value) -> Result<BrowserCall, String> {
        validate(tool, &args, &Map::new())
    }

    #[test]
    fn query_regex_is_compile_checked_like_the_page_engine() {
        assert!(check("browser", json!({"action":"wait","input":{"text":"Ready","query":"/a+(b|c)/i"}})).is_ok());
        assert!(check("browser", json!({"action":"wait","input":{"text":"Ready","query":"/[a-z]+(?=x)/"}})).is_ok());
        let err = check("browser", json!({"action":"wait","input":{"text":"Ready","query":"/(/"}})).unwrap_err();
        assert_eq!(err, "browser action \"wait\" input.query regular expression is invalid: Invalid regular expression: /(/: Unterminated group");
        assert_eq!(
            check("browser", json!({"action":"read","input":{"query":"/a/g"}})).unwrap_err(),
            "browser action \"read\" input.query regular expression accepts only the i flag"
        );
    }

    /// The full action table through the agent's two tools: the core's own and a client's actions are no tool's, however written.
    #[test]
    fn a_tool_takes_no_internal_client_or_unlisted_action() {
        use mixdog_core_api::browser_action;
        for action in browser_action::INTERNAL.iter().chain(&browser_action::CLIENT).chain(&["saved_login_type", "secret_input", "teleport"]) {
            for named in [action.to_string(), format!(" {action} "), action.to_uppercase()] {
                for tool in ["browser", "browser_devtools"] {
                    assert!(check(tool, json!({"action": named, "input": {}})).is_err(), "{tool} {named}");
                }
            }
        }
    }

    #[test]
    fn action_belongs_to_one_tool() {
        assert_eq!(
            check("browser", json!({"action":"cookies"})).unwrap_err(),
            "browser action \"cookies\" belongs to the browser_devtools tool; call browser_devtools with the same input"
        );
        assert_eq!(check("browser", json!({"action":"nope"})).unwrap_err(), "unknown browser action \"nope\"");
    }

    #[test]
    fn target_forms_and_nesting() {
        assert!(check("browser", json!({"action":"click","input":{"ref":"e1"}})).is_ok());
        assert_eq!(
            check("browser", json!({"action":"click","input":{}})).unwrap_err(),
            "browser action \"click\" requires input.ref or input.target or input.snapshotId+x+y"
        );
        assert_eq!(
            check("browser", json!({"action":"click","input":{"ref":"e1","target":{"role":"b"}}})).unwrap_err(),
            "browser action \"click\" accepts only one input target form"
        );
        assert_eq!(
            check("browser", json!({"action":"navigate","url":"https://a","input":{"url":"https://b"}})).unwrap_err(),
            "browser action \"navigate\" fields must be inside input: url"
        );
        assert_eq!(
            check("browser", json!({"action":"press","input":{"key":"A","bogus":1}})).unwrap_err(),
            "browser action \"press\" does not accept input field(s): bogus"
        );
    }

    #[test]
    fn sequence_needs_two_to_six_valid_steps() {
        assert_eq!(
            check("browser", json!({"action":"sequence","input":{"steps":[{"action":"press","key":"a"}]}})).unwrap_err(),
            "browser action \"sequence\" input.steps requires 2 to 6 steps"
        );
        assert_eq!(
            check("browser", json!({"action":"sequence","input":{"steps":[{"action":"press","key":"a"},{"action":"click"}]}})).unwrap_err(),
            "browser action \"sequence\" input.steps[1] requires ref or target"
        );
    }

    #[test]
    fn intercept_rules() {
        assert_eq!(
            check("browser_devtools", json!({"action":"intercept","input":{"operation":"add","url":"*/a"}})).unwrap_err(),
            "browser action \"intercept\" add requires input.abort=true or input.body"
        );
        assert!(check("browser_devtools", json!({"action":"intercept"})).is_ok());
    }

    /// A host that holds every browser command until it is released, counting those that reached it.
    #[derive(Default)]
    struct Held {
        reached: AtomicUsize,
        release: tokio::sync::Notify,
    }

    #[async_trait]
    impl HostCommands for Held {
        async fn browser(&self, _: &mixdog_protocol::ThreadId, _: &str, _: JsonValue, _: &mixdog_rt::CancellationToken) -> Result<JsonValue, HostCommandError> {
            // Create the waiter before publishing arrival, so notify_waiters cannot race past it.
            let released = self.release.notified();
            self.reached.fetch_add(1, Ordering::SeqCst);
            released.await;
            Ok(json!({ "text": "done" }))
        }

        async fn visualize(
            &self,
            _: &mixdog_protocol::ThreadId,
            _: &str,
            _: &str,
            _: JsonValue,
            _: &mixdog_rt::CancellationToken,
        ) -> Result<JsonValue, HostCommandError> {
            unreachable!("a browser call")
        }
    }

    mod ceiling {
        use std::path::Path;
        use std::path::PathBuf;
        use std::time::Duration;

        use bytes::Bytes;
        use mixdog_browser_engine::ApprovalPort;
        use mixdog_browser_engine::BlobPort;
        use mixdog_browser_engine::FilePort;
        use mixdog_browser_engine::HostCallError;
        use mixdog_browser_engine::HostWire;
        use mixdog_browser_engine::TakeoverPort;
        use mixdog_browser_engine::actions::registry::is_action;
        use mixdog_browser_engine::approval::classify::ActionPolicy;
        use mixdog_browser_engine::lane::mirror::Mirror;
        use mixdog_browser_engine::limits::COMMAND_TIMEOUT;
        use mixdog_browser_engine::queue::user_hold::UserHold;
        use mixdog_browser_engine::runner::guard::SecretGuard;
        use mixdog_browser_engine::runner::runner::BrowserEngine;
        use mixdog_browser_engine::runner::runner::EnginePorts;
        use mixdog_browser_engine::types::ApprovalAnswer;
        use mixdog_browser_engine::types::BrowserApprovalPrompt;
        use mixdog_browser_engine::types::FileFacts;
        use mixdog_browser_engine::types::TakeoverGuard;
        use mixdog_browser_policy::url_policy::UrlPolicy;

        use super::*;

        /// A desktop whose host lane never answers a request.
        struct Silent;

        #[async_trait]
        impl HostWire for Silent {
            async fn call(&self, _: &'static str, _: Value, _: &mixdog_rt::CancellationToken) -> Result<Value, HostCallError> {
                std::future::pending().await
            }

            fn notify(&self, _: &'static str, _: Value) -> Result<(), HostCallError> {
                Ok(())
            }
        }

        struct Masks;

        impl SecretGuard for Masks {
            fn redact(&self, _: &str, text: &str) -> String {
                text.to_owned()
            }

            fn remember(&self, _: &str, _: &str) {}
        }

        struct Denies;

        #[async_trait]
        impl ApprovalPort for Denies {
            async fn ask(&self, _: BrowserApprovalPrompt) -> Result<ApprovalAnswer, ToolError> {
                Ok(ApprovalAnswer::Deny { reason: String::new() })
            }
        }

        struct Free;

        impl TakeoverPort for Free {
            fn begin(&self, _: &str) -> Result<TakeoverGuard, String> {
                Ok(TakeoverGuard::new(mixdog_rt::CancellationToken::new(), None))
            }
        }

        struct NoBlobs;

        #[async_trait]
        impl BlobPort for NoBlobs {
            async fn read(&self, _: &str) -> Result<Bytes, String> {
                Err("no blobs".to_owned())
            }
        }

        struct NoFiles;

        #[async_trait]
        impl FilePort for NoFiles {
            async fn stat(&self, _: &Path) -> FileFacts {
                FileFacts::default()
            }

            async fn write_frame(&self, run_dir: &Path, _: Bytes, _: &str) -> std::io::Result<PathBuf> {
                Ok(run_dir.to_path_buf())
            }
        }

        /// A command of the engine's lane whose host never answers ends with the ceiling's own error inside the 42 seconds (the
        /// old byte clock of the bridge client is gone; this ceiling is what bounds the command now).
        #[tokio::test(start_paused = true)]
        async fn a_host_that_never_answers_ends_an_engine_command_within_the_ceiling() {
            assert_eq!(COMMAND_TIMEOUT, Duration::from_secs(42));
            let engine = BrowserEngine::new(
                Arc::new(Silent),
                EnginePorts {
                    mirror: Arc::new(Mirror::new()),
                    hold: Arc::new(UserHold::new()),
                    approvals: Arc::new(Denies),
                    takeover: Arc::new(Free),
                    blobs: Arc::new(NoBlobs),
                    files: Arc::new(NoFiles),
                    secrets: Arc::new(Masks),
                    approval_policy: ActionPolicy::from_env(None, None, None, is_action),
                    urls: UrlPolicy::default(),
                    frame_dir: PathBuf::from("frames"),
                },
            );
            let started = tokio::time::Instant::now();
            let thread = mixdog_protocol::ThreadId::from("s1");
            let input = Map::new();
            let cancel = mixdog_rt::CancellationToken::new();
            let command = engine.run(&thread, "snapshot", &input, &cancel);
            let outcome = mixdog_rt::time::timeout(COMMAND_TIMEOUT + Duration::from_secs(1), command).await.expect("the command ended by itself");
            let failure = outcome.err().expect("the command failed");
            assert!(failure.error.message_for_model.contains("timed out after 42000ms"), "{}", failure.error.message_for_model);
            assert!(started.elapsed() <= COMMAND_TIMEOUT + Duration::from_millis(500), "{:?}", started.elapsed());
        }
    }

    /// The agent tool path holds at most `MAX_CONCURRENT` commands of a session at once: the next is refused with the bridge's
    /// words and never reaches the host, another session's still goes through, and a finished command gives its place back.
    #[tokio::test]
    async fn a_thirty_third_browser_command_is_refused_and_a_finished_one_frees_its_place() {
        static COUNT: Running = Running::new();
        let host = Arc::new(Held::default());
        let mut tool = BrowserTool::browser(host.clone());
        tool.running = &COUNT;
        let tool = Arc::new(tool);
        let mut running = Vec::new();
        for _ in 0..MAX_CONCURRENT {
            let tool = tool.clone();
            running.push(tokio::spawn(async move { tool.call(&crate::orch::tests::ctx(), json!({ "action": "list_tabs" })).await }));
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while host.reached.load(Ordering::SeqCst) < MAX_CONCURRENT {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("all admitted commands reached the host");
        let refused = tool.call(&crate::orch::tests::ctx(), json!({ "action": "list_tabs" })).await.expect_err("the 33rd is refused");
        assert_eq!(refused.message_for_model, "Error: too many concurrent browser commands");
        assert_eq!(host.reached.load(Ordering::SeqCst), MAX_CONCURRENT, "the refused command was not sent");
        // Those 32 may be waiting for a person to let go of a page: another session's command is not refused for them.
        let mut other = crate::orch::tests::ctx();
        other.thread_id = mixdog_protocol::ThreadId::from("sess_other");
        let elsewhere = tokio::spawn({
            let tool = tool.clone();
            async move { tool.call(&other, json!({ "action": "list_tabs" })).await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while host.reached.load(Ordering::SeqCst) <= MAX_CONCURRENT {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("another session's command reached the host");
        host.release.notify_waiters();
        for task in running {
            assert!(task.await.unwrap().is_ok());
        }
        assert!(elsewhere.await.unwrap().is_ok());
        assert_eq!(COUNT.of("sess_lead1"), 0);
        let again = tokio::spawn({
            let tool = tool.clone();
            async move { tool.call(&crate::orch::tests::ctx(), json!({ "action": "list_tabs" })).await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while host.reached.load(Ordering::SeqCst) <= MAX_CONCURRENT + 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the newly admitted command reached the host");
        host.release.notify_waiters();
        assert!(again.await.unwrap().is_ok(), "a place was free again");
    }
    #[tokio::test]
    async fn an_aborted_browser_call_releases_its_admission_slot() {
        static COUNT: Running = Running::new();
        let host = Arc::new(Held::default());
        let mut tool = BrowserTool::browser(host.clone());
        tool.running = &COUNT;
        let task = tokio::spawn(async move { tool.call(&crate::orch::tests::ctx(), json!({ "action": "list_tabs" })).await });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while host.reached.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the command reached the host");
        assert_eq!(COUNT.of("sess_lead1"), 1);
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert_eq!(COUNT.of("sess_lead1"), 0);
    }

    /// What the model reads when a browser call is malformed: the exact refusal for each rule.
    #[test]
    fn a_malformed_browser_call_is_refused_with_the_rule_it_broke() {
        let fields = |def: &'static str| {
            let spec = spec_from_def(def, false, &[]);
            spec.input_schema["properties"]["input"]["properties"].as_object().cloned().unwrap_or_default()
        };
        let browser = fields(include_str!("defs/browser.json"));
        let devtools = fields(include_str!("defs/browser_devtools.json"));
        let refused = |tool: &str, args: Value| {
            let schema = if tool == "browser" { &browser } else { &devtools };
            validate(tool, &args, schema).err().unwrap_or_else(|| panic!("{tool} {args} was accepted"))
        };
        for (tool, args, want) in [
            ("browser", json!({"action": "click", "input": {}}), "browser action \"click\" requires input.ref or input.target or input.snapshotId+x+y"),
            (
                "browser",
                json!({"action": "click", "input": {"ref": "e1", "target": {"role": "button"}}}),
                "browser action \"click\" accepts only one input target form",
            ),
            (
                "browser",
                json!({"action": "click", "input": {"target": {"nth": 0, "role": "x"}}}),
                "browser action \"click\" input.target.nth must be an integer from 1 to 500",
            ),
            (
                "browser",
                json!({"action": "click", "input": {"target": "x"}}),
                "browser action \"click\" input.target must be an object with role, name, and/or selector",
            ),
            ("browser", json!({"action": "click", "input": {"target": {"foo": 1}}}), "browser action \"click\" input.target does not accept field(s): foo"),
            ("browser", json!({"action": "navigate", "input": {}}), "browser action \"navigate\" requires input.url or input.reload"),
            ("browser", json!({"action": "navigate", "url": "x", "input": {"url": "y"}}), "browser action \"navigate\" fields must be inside input: url"),
            ("browser", json!({"action": "nope"}), "unknown browser action \"nope\""),
            (
                "browser",
                json!({"action": "cookies", "input": {}}),
                "browser action \"cookies\" belongs to the browser_devtools tool; call browser_devtools with the same input",
            ),
            (
                "browser_devtools",
                json!({"action": "click", "input": {"ref": "e"}}),
                "browser action \"click\" belongs to the browser tool; call browser with the same input",
            ),
            (
                "browser",
                json!({"action": "snapshot", "input": {"fullPage": true}}),
                "browser action \"snapshot\" screenshot options require input.mode=visual or input.mode=both",
            ),
        ] {
            assert_eq!(refused(tool, args.clone()), want, "{tool} {args}");
        }
        assert!(validate("browser", &json!({"action": "click", "input": {"ref": "e1"}}), &browser).is_ok());
    }

    #[test]
    fn snapshot_close_tab_wait_and_schema_wording_contracts() {
        let browser_spec = spec_from_def(include_str!("defs/browser.json"), false, &[]);
        let browser = browser_spec.input_schema["properties"]["input"]["properties"].as_object().cloned().unwrap_or_default();

        for args in [
            json!({"action": "click", "input": {"ref": "p1-s1-e1", "snapshot": "none"}}),
            json!({"action": "click", "input": {"ref": "p1-s1-e1", "snapshot": "brief"}}),
            json!({"action": "click", "input": {"ref": "p1-s1-e1", "snapshot": "full"}}),
            json!({"action": "evaluate", "input": {"script": "1", "snapshot": "none"}}),
            json!({"action": "wait", "input": {"text": "Ready", "brief": true}}),
            json!({"action": "wait", "input": {"text": "Ready", "snapshot": "none"}}),
        ] {
            assert!(validate("browser", &args, &browser).is_ok(), "{args}");
        }
        assert_eq!(
            validate("browser", &json!({"action": "click", "input": {"ref": "p1-s1-e1", "snapshot": "minimal"}}), &browser).unwrap_err(),
            "browser action \"click\" input.snapshot must be \"none\", \"brief\", or \"full\""
        );
        assert_eq!(
            validate("browser", &json!({"action": "click", "input": {"ref": "p1-s1-e1", "snapshot": "none", "brief": true}}), &browser).unwrap_err(),
            "browser action \"click\" cannot combine input.snapshot=\"none\" with input.brief=true"
        );

        for args in [
            json!({"action": "close_tab", "input": {"tab": "alpha"}}),
            json!({"action": "close_tab", "input": {"tabs": ["alpha", "beta"]}}),
            json!({"action": "close_tab", "input": {"all": true}}),
        ] {
            assert!(validate("browser", &args, &browser).is_ok(), "{args}");
        }
        assert!(validate("browser", &json!({"action": "close_tab", "input": {}}), &browser).is_err());
        assert!(validate("browser", &json!({"action": "close_tab", "input": {"tabs": []}}), &browser).is_err());
        assert!(validate("browser", &json!({"action": "close_tab", "input": {"all": true, "tab": "alpha"}}), &browser).is_err());

        assert_eq!(
            validate("browser", &json!({"action": "navigate", "input": {"url": "https://example.test", "mode": "visual"}}), &browser).unwrap_err(),
            "browser action \"navigate\" does not accept input field(s): mode"
        );
        assert!(validate("browser", &json!({"action": "navigate", "input": {"url": "https://example.test", "includeScreenshot": true}}), &browser).is_ok());
        assert!(validate("browser", &json!({"action": "wait", "input": {}}), &browser).is_err());
        for args in [
            json!({"action": "wait", "input": {"text": "Ready"}}),
            json!({"action": "wait", "input": {"textGone": "Loading"}}),
            json!({"action": "wait", "input": {"url": "/done"}}),
            json!({"action": "scroll", "input": {"text": "Pricing"}}),
        ] {
            assert!(validate("browser", &args, &browser).is_ok(), "{args}");
        }
    }
}

#[async_trait]
impl Tool for BrowserTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let call = validate(&self.spec.name, &args, &self.schema_fields).map_err(|m| invalid("input", m))?;
        let mut input = call.input;
        // Runtime-set, never from the model's arguments (validation refused a `mail_link` of its own): this exact URL is a link of a
        // mail the core read for this session, which the desktop may open although it carries a token.
        if call.action == "navigate" {
            let url = input.get("url").and_then(Value::as_str).unwrap_or_default();
            if let Some(link) = mail_links::link_for(ctx.thread_id.as_str(), url, mail_links::now_ms()) {
                input.insert("mail_link".to_owned(), link.to_json());
            }
        }
        let input = Value::Object(input);
        if input.to_string().len() > MAX_REQUEST_BYTES {
            return Err(invalid("input", format!("browser command exceeds {MAX_REQUEST_BYTES} bytes")));
        }
        // A session's 33rd command at once is refused as the bridge refuses it (its 429), before anything is sent.
        let Some(_slot) = Slot::take(self.running, ctx.thread_id.as_str()) else {
            return Err(ToolError::new(ToolErrorCode::Failed { reason: CAPACITY_REFUSAL.to_owned() }, format!("Error: {CAPACITY_REFUSAL}")));
        };
        // A Browser Use card the engine raises for this call asks through the call's own gate (s4-tool-adapter).
        let approvals = crate::orch::service::CallApprovals { gate: ctx.approvals.clone(), call_id: ctx.call_id.clone() };
        match crate::orch::service::with_call_approvals(approvals, self.host.browser_for_tool(&ctx.thread_id, &call.action, input, &ctx.cancel)).await {
            Ok(reply) => render_browser_output(&reply.value, reply.screenshot),
            // An observation can be asked again; a state-changing action may already have run.
            Err(HostCommandError::Cancelled) => Err(command_cancelled("browser", !OBSERVATION_ACTIONS.contains(&&*call.action))),
            Err(error) => Err(command_error(BROWSER_UNAVAILABLE, error)),
        }
    }
}
