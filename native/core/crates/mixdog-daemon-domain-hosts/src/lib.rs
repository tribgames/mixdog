//! Self-contained host implementations of the daemon's domain seams.

pub mod browser_surfaces;
pub mod caches;
pub mod feature_effects;
pub mod git;
pub mod media_status;
pub mod notification_clicks;
pub mod notify_producer;
pub mod office_fonts;
pub mod relay_files;

/// `value` with the scenario folder `root` written `<root>` and backslashes `/` (the recorder's
/// one normalization), so the golden reads the same on every OS.
#[cfg(test)]
pub(crate) fn portable(value: &serde_json::Value, root: &std::path::Path) -> serde_json::Value {
    use serde_json::Value;
    let shown = root.to_string_lossy();
    let swap = |text: &str| text.replace(shown.as_ref(), "<root>").replace(shown.replace('\\', "/").as_str(), "<root>").replace('\\', "/");
    match value {
        Value::String(text) => Value::String(swap(text)),
        Value::Array(items) => Value::Array(items.iter().map(|item| portable(item, root)).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(key, item)| (swap(key), portable(item, root))).collect()),
        other => other.clone(),
    }
}
