//! `parseNativeToolSearchPayload` (`session/loop/tool-helpers.mjs`): a tool result of the tool-loading tools that
//! carries `{"nativeToolSearch": ...}` becomes the message's `native_tool_search` (what the OpenAI
//! and Anthropic codecs lower into the deferred tool definitions), and its summary replaces the
//! result text.

use std::collections::HashMap;

use mixdog_core_api::domain::provider::Content;
use mixdog_js::js_trim;
use mixdog_js::value_to_string;
use serde_json::Value;
use serde_json::json;

use crate::message::AgentMessage;

/// The tools whose result may carry a native tool-search payload.
const LOADING_TOOLS: [&str; 4] = ["load_tool", "tool_search", "Skill", "skill_view"];

/// Native schemas owned by the input being assembled, not by the session's discovery flags.
/// Track the last schema for a provider/name so a changed definition can register again.
#[derive(Clone, Default)]
pub struct NativeDefinitions(HashMap<(String, String), Vec<Value>>);

impl NativeDefinitions {
    /// The definitions the payloads of `rows` brought, in order.
    pub fn held<'a>(rows: impl IntoIterator<Item = &'a AgentMessage>) -> Self {
        let mut held = Self::default();
        for payload in rows.into_iter().filter_map(|row| row.message.native_tool_search.as_ref()) {
            held.record(payload);
        }
        held
    }

    pub fn record(&mut self, payload: &Value) {
        self.collect(payload);
    }

    fn collect<'a>(&mut self, payload: &'a Value) -> std::collections::HashSet<&'a str> {
        let provider = payload.get("provider").and_then(Value::as_str).unwrap_or_default().to_ascii_lowercase();
        let refs = payload.get("toolReferences").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        let tools = payload.get("openaiTools").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        let mut new = std::collections::HashSet::new();
        for name in refs.iter().filter_map(Value::as_str).chain(tools.iter().filter_map(|tool| tool.get("name").and_then(Value::as_str))) {
            let key = (provider.clone(), name.to_owned());
            let definitions: Vec<_> = tools.iter().filter(|tool| tool.get("name").and_then(Value::as_str) == Some(name)).cloned().collect();
            if self.0.get(&key) != Some(&definitions) {
                self.0.insert(key, definitions);
                new.insert(name);
            }
        }
        new
    }

    pub fn take_new(&mut self, mut payload: Value) -> Option<Value> {
        let refs = payload.get("toolReferences").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        let tools = payload.get("openaiTools").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        if refs.is_empty() && tools.is_empty() {
            return Some(payload);
        }
        let new = self.collect(&payload);
        if new.is_empty() {
            return None;
        }
        let references = refs.iter().filter(|name| name.as_str().is_some_and(|name| new.contains(name))).cloned().collect();
        let definitions = tools.iter().filter(|tool| tool.get("name").and_then(Value::as_str).is_some_and(|name| new.contains(name))).cloned().collect();
        payload["toolReferences"] = Value::Array(references);
        payload["openaiTools"] = Value::Array(definitions);
        Some(payload)
    }
}

use mixdog_js::truthy;

/// `String(value || '')`.
fn text_of(value: Option<&Value>) -> String {
    value.filter(|value| truthy(value)).map_or_else(String::new, value_to_string)
}

/// A `selected.tools.blocked` entry as the summary names it.
fn blocked_label(entry: &Value) -> String {
    match entry {
        Value::Object(map) => {
            let name = js_trim(&text_of(map.get("name"))).to_owned();
            if name.is_empty() {
                return String::new();
            }
            let reason = js_trim(&text_of(map.get("reason"))).to_owned();
            if reason.is_empty() { name } else { format!("{name} ({reason})") }
        }
        // An array has no `name`; any other value is its own text.
        Value::Array(_) => String::new(),
        other => js_trim(&text_of(Some(other))).to_owned(),
    }
}

/// The payload `{provider, toolReferences, openaiTools, summary}` of `result`, the text the tool
/// `tool` returned, or `None` when it carries none.
pub fn parse_native_tool_search(tool: &str, result: &str) -> Option<Value> {
    if !LOADING_TOOLS.contains(&tool) {
        return None;
    }
    let parsed: Value = serde_json::from_str(result).ok()?;
    let native = parsed.get("nativeToolSearch")?.as_object()?;
    let references: Vec<String> = native
        .get("toolReferences")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|name| js_trim(name).to_owned())
        .filter(|name| !name.is_empty())
        .collect();
    let tools: Vec<Value> = native
        .get("openaiTools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|tool| {
            tool.as_object().is_some_and(|map| {
                map.get("name").and_then(Value::as_str).is_some_and(|name| !js_trim(name).is_empty()) && map.get("type").is_none_or(Value::is_string)
            })
        })
        .cloned()
        .collect();
    let provider = native.get("provider").and_then(Value::as_str).map_or_else(String::new, |p| js_trim(p).to_lowercase());
    if references.is_empty() && tools.is_empty() && provider.is_empty() {
        return None;
    }
    let base = match native.get("summary").and_then(Value::as_str) {
        Some(summary) if !summary.is_empty() => summary.to_owned(),
        _ => {
            let named = if references.is_empty() {
                tools.iter().filter_map(|tool| tool.get("name").and_then(Value::as_str)).filter(|name| !name.is_empty()).collect::<Vec<_>>().join(", ")
            } else {
                references.join(", ")
            };
            if named.is_empty() { String::new() } else { format!("Loaded deferred tools: {named}") }
        }
    };
    let selected = parsed.get("selected").and_then(|selected| selected.get("tools"));
    let listed = |key: &str, label: &dyn Fn(&Value) -> String| -> Vec<String> {
        selected.and_then(|tools| tools.get(key)).and_then(Value::as_array).into_iter().flatten().map(label).filter(|text| !text.is_empty()).collect()
    };
    let missing = listed("missing", &|name| js_trim(&text_of(Some(name))).to_owned());
    let blocked = listed("blocked", &blocked_label);
    let mut extra: Vec<String> = Vec::new();
    if !missing.is_empty() {
        extra.push(format!("missing: {}", missing.join(", ")));
    }
    if !blocked.is_empty() {
        extra.push(format!("blocked: {}", blocked.join(", ")));
    }
    let mut lines: Vec<String> = Vec::new();
    if !base.is_empty() {
        lines.push(base.clone());
    }
    if !extra.is_empty() {
        lines.push(extra.join("; "));
    }
    for key in ["note", "mcpInstructions"] {
        if let Some(text) = parsed.get(key).and_then(Value::as_str).map(js_trim).filter(|text| !text.is_empty())
            && !base.contains(text)
        {
            lines.push(text.to_owned());
        }
    }
    let summary = lines.join("\n");
    Some(json!({ "provider": provider, "toolReferences": references, "openaiTools": tools, "summary": summary }))
}

/// A loading tool's native payload becomes its result message's, and its summary the result text. Done as the call settles:
/// the early notice, an interrupted turn's record and the committed row all state one text, and what that text decides of the
/// call's card (a built-in skill's has none) is the same for each.
pub(crate) fn adopt(tool: &str, message: &mut AgentMessage) {
    let Content::Text(text) = &message.message.content else { return };
    let Some(native) = parse_native_tool_search(tool, text) else { return };
    let Some(summary) = native.get("summary").and_then(Value::as_str).filter(|summary| !summary.is_empty()).map(str::to_owned) else { return };
    message.message.content = Content::Text(summary.into());
    message.message.native_tool_search = Some(native);
}
