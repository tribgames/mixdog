//! What the request of a session is made of: its fixed parts (the prompt's sections and the tools), each under its own
//! category with its count where one is known, and the figure of every category the gauge shows.

use std::borrow::Cow;
use std::collections::HashSet;

use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::ToolDefinition;
use mixdog_js::token_estimate::estimate_tokens;
use serde_json::Value;
use serde_json::json;

use super::StatusInput;
use super::inspection::TextCounter;
use super::inspection::context_shares;
use super::inspection::prompt_sections;
use super::inspection::sent_skill_body;
use super::num;
use super::status::section_heading;
use crate::compact::tool_schema::RequestTools;
use crate::compact::tool_schema::ToolAnnotations;
use crate::compact::tool_schema::estimate_request_reserve_tokens;
use crate::compact::tool_schema::native_deferred;
use crate::compact::tool_schema::tool_schema_bucket;

/// The categories of the fixed parts, in the order the gauge shows them.
const FIXED_CATEGORIES: [&str; 6] = ["system", "tools", "mcp", "agents", "memory", "skills"];
/// The category that carries what a request pays for having tools at all.
pub const TOOL_OVERHEAD_CATEGORY: &str = "tools";

#[derive(Clone, PartialEq, Debug)]
pub enum FixedContent {
    Text(String),
    Tools(Vec<ToolDefinition>),
    /// Provider-native tools: their wire form is the provider's own, so they are only estimated.
    Native,
}

/// Where the tokens of a counted part come from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CountSource {
    /// The provider's own count.
    Provider,
    /// The model's published vocabulary.
    Tokenizer,
}

impl CountSource {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Tokenizer => "tokenizer",
        }
    }
}

/// One fixed part of the request: the prompt text or the tools of one category, with the bodies of the skills it loaded.
#[derive(Clone, PartialEq, Debug)]
pub struct FixedPart {
    pub category: &'static str,
    pub content: FixedContent,
    pub estimate: f64,
    /// How much of the estimate is of messages, which the estimate of the conversation holds as well.
    pub in_messages: f64,
    /// The part's real size, where a source of one is known.
    pub counted: Option<(f64, CountSource)>,
}

/// The category a section of the system prompt belongs to.
pub(super) fn prompt_category(section: &str) -> &'static str {
    let heading = section_heading(section).map(|heading| mixdog_js::js_trim(&heading).to_lowercase()).unwrap_or_default();
    if heading.contains("core memory") {
        "memory"
    } else if matches!(heading.as_str(), "available-skills" | "skills") {
        "skills"
    } else if heading.starts_with("available agents") {
        "agents"
    } else {
        "system"
    }
}

/// The category a tool belongs to.
pub(super) fn tool_category(name: &str, annotations: &ToolAnnotations) -> &'static str {
    match tool_schema_bucket(mixdog_js::js_trim(name), annotations) {
        bucket @ ("mcp" | "memory" | "skills" | "agents") => bucket,
        _ => TOOL_OVERHEAD_CATEGORY,
    }
}

/// The tools whose definitions the request puts into the context: the defined ones, and those a tool search of the transcript
/// loaded, which reach it where the search answered. Anthropic is sent every definition a search may name and leaves the
/// deferred ones nothing referenced out; the OpenAI family is sent them in the search's answer.
pub(super) fn with_loaded<'a>(input: &StatusInput<'a>) -> Cow<'a, [ToolDefinition]> {
    let family = |provider: &str| match provider {
        "anthropic" | "anthropic-oauth" => Some("anthropic"),
        "openai" | "openai-oauth" => Some("openai"),
        _ => None,
    };
    let defined = input.request_tools.defined;
    let Some(own) = family(input.route.provider) else { return Cow::Borrowed(defined) };
    let searches: Vec<&Value> = input
        .messages
        .iter()
        .filter_map(|message| message.message.native_tool_search.as_ref())
        .filter(|search| {
            let source = search.get("provider").and_then(Value::as_str).unwrap_or_default();
            source.is_empty() || family(source) == Some(own)
        })
        .collect();
    let list = |key: &'static str| searches.iter().filter_map(move |search| search.get(key).and_then(Value::as_array)).flatten();
    let referenced: HashSet<&str> = list("toolReferences").filter_map(Value::as_str).map(mixdog_js::js_trim).collect();
    if referenced.is_empty() {
        return Cow::Borrowed(defined);
    }
    let mut tools: Vec<ToolDefinition> = defined.to_vec();
    for tool in tools.iter_mut().filter(|tool| referenced.contains(mixdog_js::js_trim(&tool.name))) {
        tool.defer_loading = false;
    }
    if own == "openai" {
        for spec in list("openaiTools") {
            let text = |key: &str| spec.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
            let name = text("name");
            if name.is_empty() || tools.iter().any(|tool| tool.name == name) {
                continue;
            }
            let input_schema = spec.get("parameters").or_else(|| spec.get("format")).cloned().unwrap_or(Value::Null);
            tools.push(ToolDefinition { name, description: text("description"), input_schema, defer_loading: false, freeform: None });
        }
    }
    Cow::Owned(tools)
}

/// The fixed parts of the request, one per category and kind. Text is counted by `counter` where the model's vocabulary is
/// published. Deferred tools nothing loaded are no part: the API leaves them out of the context.
pub fn fixed_parts(input: &StatusInput<'_>, annotations_of: &dyn Fn(&str) -> ToolAnnotations, counter: Option<&TextCounter<'_>>) -> Vec<FixedPart> {
    let mut parts = text_parts(input, counter);
    parts.extend(tool_parts(&RequestTools { native: input.request_tools.native, defined: &with_loaded(input) }, annotations_of));
    parts.sort_by_key(|part| FIXED_CATEGORIES.iter().position(|category| *category == part.category));
    parts
}

fn text_parts(input: &StatusInput<'_>, counter: Option<&TextCounter<'_>>) -> Vec<FixedPart> {
    let mut parts: Vec<FixedPart> = Vec::new();
    let mut add = |category: &'static str, text: String, estimate: f64, in_messages: f64| {
        let counted = counter.and_then(|counter| (counter.count)(&text)).map(|tokens| (tokens as f64, CountSource::Tokenizer));
        match parts.iter_mut().find(|part| part.category == category) {
            Some(part) => {
                if let FixedContent::Text(held) = &mut part.content {
                    held.push_str("\n\n");
                    held.push_str(&text);
                }
                part.estimate += estimate;
                part.in_messages += in_messages;
                part.counted = part.counted.zip(counted).map(|((held, source), (more, _))| (held + more, source));
            }
            None => parts.push(FixedPart { category, content: FixedContent::Text(text), estimate, in_messages, counted }),
        }
    };
    for message in input.messages.iter().filter(|message| message.role() == Role::System) {
        let sections = prompt_sections(&input.meter.estimate_text(message));
        let weights: Vec<f64> = sections.iter().map(|section| estimate_tokens(&section.text) as f64).collect();
        let shares = context_shares(&weights, input.meter.message(message) as f64);
        for (section, share) in sections.into_iter().zip(shares) {
            add(prompt_category(&section.text), section.text, share, 0.0);
        }
    }
    for (index, message) in input.messages.iter().enumerate() {
        if let Some(body) = sent_skill_body(input, index, message) {
            let tokens = input.meter.message(message) as f64;
            add("skills", body, tokens, tokens);
        }
    }
    parts
}

fn tool_parts(tools: &RequestTools<'_>, annotations_of: &dyn Fn(&str) -> ToolAnnotations) -> Vec<FixedPart> {
    let native = tools.native.iter().filter(|tool| !native_deferred(tool)).map(|tool| {
        let name = tool.get("name").and_then(Value::as_str).unwrap_or_default();
        let alone = RequestTools { native: std::slice::from_ref(tool), defined: &[] };
        (tool_category(name, &ToolAnnotations::of_native(tool)), None, estimate_request_reserve_tokens(&alone) as f64)
    });
    let defined = tools.defined.iter().filter(|tool| !tool.defer_loading).map(|tool| {
        let alone = RequestTools { native: &[], defined: std::slice::from_ref(tool) };
        (tool_category(&tool.name, &annotations_of(&tool.name)), Some(tool), estimate_request_reserve_tokens(&alone) as f64)
    });
    let listed: Vec<(&'static str, Option<&ToolDefinition>, f64)> = native.chain(defined).collect();
    let shares = context_shares(&listed.iter().map(|(_, _, weight)| *weight).collect::<Vec<_>>(), estimate_request_reserve_tokens(tools) as f64);
    let mut parts: Vec<FixedPart> = Vec::new();
    for ((category, tool, _), share) in listed.into_iter().zip(shares) {
        let held = parts.iter_mut().find(|part| part.category == category && matches!(part.content, FixedContent::Tools(_)) == tool.is_some());
        match (held, tool) {
            (Some(part), tool) => {
                part.estimate += share;
                if let (FixedContent::Tools(tools), Some(tool)) = (&mut part.content, tool) {
                    tools.push(tool.clone());
                }
            }
            (None, tool) => {
                let content = tool.map_or(FixedContent::Native, |tool| FixedContent::Tools(vec![tool.clone()]));
                parts.push(FixedPart { category, content, estimate: share, in_messages: 0.0, counted: None });
            }
        }
    }
    parts
}

/// `status` with its `composition`: per category the tokens it is known or estimated to take (`tokens`), how many of them
/// are counted (`countedTokens`), and the source of a category that is counted whole (`tokenSource`). The conversation is
/// what the measured total leaves beside the counted parts, which only the reader of the total can say: its own figure here
/// is an estimate.
pub fn with_composition(mut status: Value, parts: &[FixedPart]) -> Value {
    let semantic = |key: &str| status.pointer(&format!("/messages/semantic/{key}/tokens")).and_then(Value::as_f64).unwrap_or(0.0);
    let developer = status.pointer("/messages/roles/other/tokens").and_then(Value::as_f64).unwrap_or(0.0);
    let filed: f64 = parts.iter().map(|part| part.in_messages).sum();
    let conversation = (["chat", "assistant", "toolResults", "reminders"].into_iter().map(semantic).sum::<f64>() + developer - filed).max(0.0);
    let estimate = |key: &str, tokens: f64| json!({ "key": key, "tokens": num(tokens), "countedTokens": 0 });
    let mut rows: Vec<Value> = FIXED_CATEGORIES
        .iter()
        .map(|category| {
            let own: Vec<&FixedPart> = parts.iter().filter(|part| part.category == *category).collect();
            let counted: f64 = own.iter().filter_map(|part| part.counted).map(|(tokens, _)| tokens).sum();
            let estimated: f64 = own.iter().filter(|part| part.counted.is_none()).map(|part| part.estimate).sum();
            let mut row = json!({ "key": category, "tokens": num(counted + estimated), "countedTokens": num(counted) });
            let sources: Option<Vec<CountSource>> = own.iter().map(|part| part.counted.map(|(_, source)| source)).collect();
            if let Some(sources) = sources.filter(|sources| !sources.is_empty()) {
                let source = if sources.contains(&CountSource::Provider) { CountSource::Provider } else { CountSource::Tokenizer };
                row["tokenSource"] = json!(source.name());
            }
            row
        })
        .collect();
    rows.push(estimate("messages", conversation));
    let reported = status.pointer("/messages/semantic/reasoning/countedTokens").and_then(Value::as_f64).unwrap_or(0.0);
    let mut reasoning = json!({ "key": "reasoning", "tokens": num(semantic("reasoning")), "countedTokens": num(reported) });
    if reported > 0.0 && reported == semantic("reasoning") {
        reasoning["tokenSource"] = json!(CountSource::Provider.name());
    }
    rows.push(reasoning);
    if let Some(map) = status.as_object_mut() {
        map.insert("composition".into(), Value::Array(rows));
    }
    status
}
