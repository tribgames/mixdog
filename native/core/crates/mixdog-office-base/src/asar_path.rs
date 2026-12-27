//! `shared/asar-path.mjs`: files that external processes (PowerShell, Office) must open by path cannot live inside an
//! Electron ASAR archive; they map to the unpacked sidecar directory.

use std::sync::LazyLock;

use mixdog_js::JsRegex;

static ASAR_SEGMENT: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"([\\/][^\\/]+\.asar)([\\/])", "i"));

/// `physicalAsarPath(path)`: the first `<name>.asar` directory of the path becomes `<name>.asar.unpacked`.
pub fn physical_asar_path(path: &str) -> String {
    let Some(caps) = ASAR_SEGMENT.captures(path) else { return path.to_owned() };
    let range = caps.range();
    format!("{}{}.unpacked{}{}", &path[..range.start], caps.get(1).unwrap_or_default(), caps.get(2).unwrap_or_default(), &path[range.end..])
}
