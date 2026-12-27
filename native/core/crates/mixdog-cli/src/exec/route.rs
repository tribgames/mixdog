//! The explicit route every exec names (`validateExplicitPristineRoute`): both provider and model,
//! no host fallback.

use mixdog_js::js_trim;

pub(super) const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// `clean(value)`: `String(value ?? '').trim()`.
pub fn clean(value: Option<&str>) -> &str {
    js_trim(value.unwrap_or(""))
}

/// The refusal text of a route that does not name provider and model, or names an unknown effort.
pub fn validate_explicit_route(provider: Option<&str>, model: Option<&str>, effort: Option<&str>) -> Result<(), String> {
    if clean(provider).is_empty() || clean(model).is_empty() {
        return Err("mixdog exec requires both --provider <name> and --model <name>; host route fallback is disabled".into());
    }
    let selected = clean(effort).to_lowercase();
    if !selected.is_empty() && !EFFORTS.contains(&selected.as_str()) {
        let shown = serde_json::to_string(clean(effort)).expect("a string serializes");
        return Err(format!("invalid --effort {shown}; expected low, medium, high, xhigh, or max"));
    }
    Ok(())
}
