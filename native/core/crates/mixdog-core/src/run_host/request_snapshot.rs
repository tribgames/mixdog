//! The provider request snapshot behind `tools/toolsStatus` with `snapshot: true`: what a thread's
//! next send puts on the wire before any credential is added, so a benchmark can hash the surface
//! the model reads (the tool catalog and active tools the session holds, the request's system texts and
//! tools, and the body the route's own codec encodes). It replaces the contract digest that
//! `benchmarks/terminal-bench-2.1/analysis/contract-hash.mjs` took from Node's request builders.

use mixdog_core_api::domain::provider::{Content, ContentPart, ModelRequest, ProviderAdapter, Role, ToolDefinition};
use mixdog_store::schema::record::Header;
use serde_json::{Map, Value, json};

fn tool_json(tool: &ToolDefinition) -> Value {
    let mut out = Map::new();
    out.insert("name".into(), Value::String(tool.name.clone()));
    out.insert("description".into(), Value::String(tool.description.clone()));
    out.insert("inputSchema".into(), tool.input_schema.clone());
    if tool.defer_loading {
        out.insert("deferLoading".into(), Value::Bool(true));
    }
    Value::Object(out)
}

fn text_of(content: &Content) -> String {
    match content {
        Content::Text(text) => text.to_string(),
        Content::Parts(parts) => parts
            .iter()
            .filter_map(|part| match part {
                ContentPart::Text(text, _) => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn docs(header: &Header, key: &str) -> Value {
    Value::Array(header.get(key).and_then(Value::as_array).cloned().unwrap_or_default())
}

/// The snapshot of `request` as `provider`'s codec encodes it, with the session documents of `header`.
/// The headers are the codec's own; the adapter adds the credential header at send time, so none is here.
/// The turn the next send answers is part of `request` already (a codec such as Gemini's refuses a request with nothing
/// to send; Node's builder throws "No messages to send" there too): it is placed before the tail reminder, as a send does.
pub fn snapshot(header: &Header, provider: &dyn ProviderAdapter, request: &ModelRequest) -> Result<Value, String> {
    let wire = provider.codec().encode(request).map_err(|error| format!("the {} request could not be encoded: {}", provider.id().as_str(), error.message))?;
    let body = serde_json::from_slice::<Value>(&wire.body).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&wire.body).into_owned()));
    Ok(json!({
        "provider": provider.id().as_str(),
        "model": request.model,
        "providerMode": header.get("deferredProviderMode").cloned().unwrap_or(Value::Null),
        "transport": format!("{:?}", wire.transport),
        "method": wire.method,
        "url": wire.url,
        "headers": wire.headers.iter().map(|(name, value)| json!([name, value])).collect::<Vec<_>>(),
        "system": request.messages.iter().filter(|message| message.role == Role::System).map(|message| text_of(&message.content)).collect::<Vec<_>>(),
        "tools": request.tools.iter().map(tool_json).collect::<Vec<_>>(),
        "catalog": docs(header, "deferredToolCatalog"),
        "active": docs(header, "tools"),
        "disallowedTools": docs(header, "disallowedTools"),
        "body": body,
    }))
}
