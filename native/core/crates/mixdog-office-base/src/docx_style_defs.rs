//! `docxStyleDefinitions` of `portable/portable-docx-operations.mjs`: the styles a `define_styles` operation asks for,
//! checked before anything is written. The contract engine of the office crate refuses a misspelt field with it, and
//! the docx engine reads the same entries to write them.

use mixdog_js::js_object_keys;
use serde_json::{Map, Value};

/// `DOCX_STYLE_FIELDS`: what one style takes in `define_styles`, its face, size, weight, ink and its paragraph's flow.
pub const DOCX_STYLE_FIELDS: [&str; 13] = [
    "name",
    "nameEastAsia",
    "size",
    "bold",
    "italic",
    "color",
    "alignment",
    "spacingBefore",
    "spacingAfter",
    "lineSpacing",
    "lineSpacingRule",
    "keepWithNext",
    "keepTogether",
];

/// `docxStyleDefinitions(op)`: the `(style name, fields)` entries in the order `Object.entries` lists them, or the
/// message Node throws, which lists every fault at once.
pub fn docx_style_definitions(op: &Map<String, Value>) -> Result<Vec<(&str, &Value)>, String> {
    let styles = match op.get("styles") {
        Some(Value::Object(styles)) if !styles.is_empty() => styles,
        _ => {
            return Err(format!(
                "define_styles needs styles: {{ \"<style name>\": {{ {} }} }}, e.g. {{ \"Heading 1\": {{ size: 15, bold: true }} }}",
                DOCX_STYLE_FIELDS.join(", ")
            ));
        }
    };
    let mut faults: Vec<String> = Vec::new();
    let mut entries: Vec<(&str, &Value)> = Vec::new();
    for style in js_object_keys(styles) {
        let fields = &styles[style];
        entries.push((style.as_str(), fields));
        let Value::Object(fields) = fields else {
            faults.push(format!("{style}: needs an object of fields"));
            continue;
        };
        let unknown: Vec<&str> = js_object_keys(fields).into_iter().map(String::as_str).filter(|field| !DOCX_STYLE_FIELDS.contains(field)).collect();
        if !unknown.is_empty() {
            faults.push(format!("{style}: unknown fields {}", unknown.join(", ")));
        }
    }
    if !faults.is_empty() {
        return Err(format!("define_styles: {}. Fields: {}.", faults.join("; "), DOCX_STYLE_FIELDS.join(", ")));
    }
    Ok(entries)
}
