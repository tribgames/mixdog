//! Timestamps as the agent tool shows them: `new Date(ms).toISOString()` and the elapsed label
//! of `elapsedFromStamps`.

use mixdog_js::js_trim;
use mixdog_js::time::date_parse;
pub use mixdog_js::time::iso_from_ms;

fn format_elapsed_ms(ms: f64) -> String {
    if !ms.is_finite() || ms < 0.0 {
        return String::new();
    }
    let total = (ms / 1000.0).floor() as u64;
    if total < 60 {
        return format!("{total}s");
    }
    let (min, sec) = (total / 60, total % 60);
    if min < 60 {
        return if sec > 0 { format!("{min}m{sec}s") } else { format!("{min}m") };
    }
    let (hr, rem) = (min / 60, min % 60);
    if rem > 0 { format!("{hr}h{rem}m") } else { format!("{hr}h") }
}

/// `elapsedFromStamps`: `3m12s`, with ` (running)` while unfinished; `None` for no valid start.
pub fn elapsed_from_stamps(started_at: &str, finished_at: &str, now_ms: i64) -> Option<String> {
    let start = date_parse(js_trim(started_at));
    if !start.is_finite() {
        return None;
    }
    let finish = date_parse(js_trim(finished_at));
    let end = if finish.is_finite() { finish } else { now_ms as f64 };
    let label = format_elapsed_ms(end - start);
    if label.is_empty() {
        return None;
    }
    Some(if finish.is_finite() { label } else { format!("{label} (running)") })
}
