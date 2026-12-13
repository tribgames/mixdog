//! Call signatures and the guards keyed by them: the intra-turn duplicate of a read-only call, and the repeat-failure
//! and malformed-argument guards across iterations.

use std::collections::HashMap;

use mixdog_core_api::domain::provider::ToolCall;
use mixdog_protocol::JsonValue;

use super::ToolSet;

/// Consecutive identical-and-failing calls tolerated before the loop refuses
/// to re-execute and steers the model to change approach.
pub const REPEAT_FAIL_LIMIT: u32 = 3;

/// `_intraTurnSig`: the arguments as JSON with their top-level keys sorted; nested objects keep the order they came in.
pub(crate) fn call_signature(name: &str, args: &JsonValue) -> String {
    let body = match args {
        JsonValue::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            let members: Vec<String> = keys
                .into_iter()
                .map(|key| format!("{}:{}", mixdog_js::json_stringify(&JsonValue::String(key.clone())), mixdog_js::json_stringify(&map[key])))
                .collect();
            format!("{{{}}}", members.join(","))
        }
        other => mixdog_js::json_stringify(other),
    };
    format!("{name}:{body}")
}

const FAILURE_PATH_KEYS: [&str; 9] = ["base_path", "cwd", "dir", "dir_path", "directory", "file_path", "files", "path", "paths"];

const MCP_TOOL_PREFIX: &str = "mcp__plugin_mixdog_mixdog__";

pub(crate) fn arg_shape(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "null".into(),
        JsonValue::Array(items) => format!("array[{}]", items.iter().map(arg_shape).collect::<Vec<_>>().join(",")),
        JsonValue::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            format!("{{{}}}", keys.into_iter().map(|k| format!("{k}:{}", arg_shape(&map[k]))).collect::<Vec<_>>().join(","))
        }
        JsonValue::Bool(_) => "boolean".into(),
        JsonValue::Number(_) => "number".into(),
        JsonValue::String(_) => "string".into(),
    }
}

/// The cycle length when `signature` would continue a 1..5-call pattern that
/// already repeated `limit` times in `history` (executed failures only);
/// otherwise 0.
fn pattern_would_continue(history: &[String], signature: &str, limit: u32) -> usize {
    let n = history.len();
    let limit = limit as usize;
    if limit == 0 {
        return 0;
    }
    for cycle_len in 1..=5 {
        let required = cycle_len * limit;
        if n < required {
            continue;
        }
        let start = n - required;
        let cycle = &history[start..start + cycle_len];
        if (0..required).all(|i| history[start + i] == cycle[i % cycle_len]) && signature == cycle[0] {
            return cycle_len;
        }
    }
    0
}

/// Cross-iteration repeat-failure guards. Distinct from the intra-turn dedup:
/// when the model re-issues an identical normalized call that already failed
/// [`REPEAT_FAIL_LIMIT`] times in a row, stop re-executing — the result will
/// not change and each retry burns a full model round trip. Any success clears
/// the chain.
#[derive(Clone, Default, Debug, PartialEq, Eq, Hash)]
pub struct RepeatGuards {
    last: Option<(String, u32)>,
    history: Vec<String>,
    shape: Option<(String, u32)>,
    /// A tool batch has recorded an outcome (or the session record carried the keys): Node's
    /// `session._repeat*` fields exist from then on.
    kept: bool,
}

/// Which guard answers a call ([`RepeatGuards::skip`]).
enum Answer {
    /// The same normalized call failed in a row, or continues a repeated failure pattern of `cycle` calls.
    Repeat { cycle: usize },
    /// Equivalent malformed arguments failed validation `count` times in a row.
    Shape { count: u32 },
}

/// A call of a batch before the one judged, whose outcome is not recorded yet ([`RepeatGuards::could_answer`]).
pub(crate) enum Earlier {
    /// The batch answers it without running it, whatever the guards hold: it records nothing.
    Unrun,
    /// It runs and records its outcome under its guard keys; `guarded` when the repeat guards are asked first and may
    /// answer it instead, `malformed` when it can record a failed validation ([`ToolSet::may_fail_validation`]).
    Runs { sig: String, shape_sig: String, guarded: bool, malformed: bool },
}

impl RepeatGuards {
    /// The guards a session record carries (`_repeatFailGuard`, `_repeatFailHistory`, `_repeatArgShapeFailGuard`).
    pub fn from_saved(saved: &serde_json::Map<String, serde_json::Value>) -> Self {
        let guard = |key: &str| {
            let value = saved.get(key)?;
            Some((value.get("sig")?.as_str()?.to_owned(), u32::try_from(value.get("count")?.as_u64()?).ok()?))
        };
        let history = saved
            .get("_repeatFailHistory")
            .and_then(serde_json::Value::as_array)
            .map(|items| items.iter().filter_map(|item| item.as_str().map(str::to_owned)).collect())
            .unwrap_or_default();
        let kept = ["_repeatFailGuard", "_repeatFailHistory", "_repeatArgShapeFailGuard"].iter().any(|key| saved.contains_key(*key));
        Self { last: guard("_repeatFailGuard"), history, shape: guard("_repeatArgShapeFailGuard"), kept }
    }

    /// The session record's `_repeat*` fields; empty until a tool batch recorded an outcome.
    pub fn to_saved(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut saved = serde_json::Map::new();
        if !self.kept {
            return saved;
        }
        let guard = |slot: &Option<(String, u32)>| match slot {
            Some((sig, count)) => serde_json::json!({ "sig": sig, "count": count }),
            None => serde_json::Value::Null,
        };
        saved.insert("_repeatFailGuard".into(), guard(&self.last));
        saved.insert("_repeatFailHistory".into(), serde_json::json!(self.history));
        saved.insert("_repeatArgShapeFailGuard".into(), guard(&self.shape));
        saved
    }

    /// Whether a guard could answer the call keyed `(sig, shape_sig)` when its batch reaches it, once `earlier` (the calls
    /// of the batch before it whose outcomes are not recorded yet) have recorded theirs. Every state the guards can then
    /// be in is judged as [`Self::skip`] judges: each earlier call that runs is recorded by [`Self::record`] as a success,
    /// a failure or, when it is malformed, a failed validation, and one the batch answers unrun, or a guard answers in that
    /// state, records nothing.
    pub(crate) fn could_answer(&self, earlier: &[Earlier], sig: &str, shape_sig: &str) -> bool {
        let mut states = std::collections::HashSet::from([self.clone()]);
        for call in earlier {
            let Earlier::Runs { sig: call_sig, shape_sig: call_shape, guarded, malformed } = call else { continue };
            let outcomes: &[(bool, bool)] = if *malformed { &[(false, false), (true, false), (true, true)] } else { &[(false, false), (true, false)] };
            states = states
                .into_iter()
                .flat_map(|state| {
                    if *guarded && state.answer(call_sig, call_shape).is_some() {
                        return vec![state];
                    }
                    outcomes
                        .iter()
                        .map(|&(failed, arg_failure)| {
                            let mut next = state.clone();
                            next.record(failed, call_sig.clone(), call_shape.clone(), arg_failure);
                            next
                        })
                        .collect()
                })
                .collect();
        }
        states.iter().any(|state| state.answer(sig, shape_sig).is_some())
    }

    /// The guard that answers the call keyed `(sig, shape_sig)` in this state, if one does.
    fn answer(&self, sig: &str, shape_sig: &str) -> Option<Answer> {
        let cycle = pattern_would_continue(&self.history, sig, REPEAT_FAIL_LIMIT);
        let same = self.last.as_ref().is_some_and(|(last, count)| last == sig && *count >= REPEAT_FAIL_LIMIT);
        if same || cycle > 0 {
            return Some(Answer::Repeat { cycle });
        }
        self.shape.as_ref().filter(|(s, count)| s == shape_sig && *count >= REPEAT_FAIL_LIMIT).map(|(_, count)| Answer::Shape { count: *count })
    }

    pub(crate) fn skip(&self, name: &str, sig: &str, shape_sig: &str) -> Option<String> {
        Some(match self.answer(sig, shape_sig)? {
            Answer::Repeat { cycle } => {
                let detail = if cycle > 1 {
                    format!("A {cycle}-call normalized failure pattern repeated {REPEAT_FAIL_LIMIT} times")
                } else {
                    format!("Identical normalized `{name}` call failed {} times", self.last.as_ref().map_or(REPEAT_FAIL_LIMIT, |(_, c)| *c))
                };
                format!("[repeat-failure-guard] {detail}; not re-executed. Retry only after its inputs or subject change; otherwise leave it unresolved.")
            }
            Answer::Shape { count } => format!(
                "[repeat-argument-shape-guard] Equivalent malformed `{name}` arguments failed validation {count} times; not re-executed. Correct required fields or types before retrying."
            ),
        })
    }

    pub(crate) fn record(&mut self, failed: bool, sig: String, shape_sig: String, arg_failure: bool) {
        fn bump(slot: &Option<(String, u32)>, sig: &str) -> (String, u32) {
            match slot {
                Some((s, c)) if s == sig => (s.clone(), c + 1),
                _ => (sig.to_owned(), 1),
            }
        }
        self.kept = true;
        if failed {
            self.last = Some(bump(&self.last, &sig));
            self.history.push(sig);
            if self.history.len() > 25 {
                let excess = self.history.len() - 25;
                self.history.drain(..excess);
            }
        } else {
            self.last = None;
            self.history.clear();
        }
        self.shape = (failed && arg_failure).then(|| bump(&self.shape, &shape_sig));
    }
}

/// Records one call into the incremental intra-turn duplicate tracker (`first_by_sig`).
/// Returns the first call's id when `call` is an identical read-only twin; a non-eligible call
/// between them clears `first_by_sig` and breaks the run.
pub(crate) fn record_intra_turn_duplicate(first_by_sig: &mut HashMap<String, String>, call: &ToolCall, tools: &ToolSet) -> Option<String> {
    if call.id.is_empty() {
        return None;
    }
    if !tools.dedup_eligible(&call.name, &call.arguments) {
        first_by_sig.clear();
        return None;
    }
    let sig = call_signature(&call.name, &call.arguments);
    match first_by_sig.get(&sig) {
        None => {
            first_by_sig.insert(sig, call.id.clone());
            None
        }
        Some(first) => Some(first.clone()),
    }
}

/// Lexical `normalize`/`resolve` of a path value against `cwd`, lowercased on
/// Windows and with `/` separators, so two spellings of one path agree.
fn normalize_failure_path(value: &str, cwd: &std::path::Path) -> String {
    let has_scheme = value.split_once("://").is_some_and(|(scheme, _)| {
        let mut chars = scheme.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    });
    if value.is_empty() || has_scheme {
        return value.to_owned();
    }
    // An absolute value (on Windows also one rooted without a drive, `/x`) is normalized where it stands, not placed under `cwd`.
    let mut out = if mixdog_js::nodepath::is_absolute_host(value) {
        mixdog_js::nodepath::normalize_host(value)
    } else {
        mixdog_js::nodepath::resolve_host(&[&cwd.to_string_lossy(), value])
    };
    if cfg!(windows) {
        out = out.to_lowercase();
    }
    out.replace('\\', "/")
}
fn canonical_failure(value: &JsonValue, key: &str, cwd: &std::path::Path, out: &mut String) {
    match value {
        JsonValue::String(s) if FAILURE_PATH_KEYS.contains(&key.to_lowercase().as_str()) => {
            out.push_str(&JsonValue::String(normalize_failure_path(s, cwd)).to_string());
        }
        JsonValue::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical_failure(item, key, cwd, out);
            }
            out.push(']');
        }
        JsonValue::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            out.push('{');
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&JsonValue::String(k.clone()).to_string());
                out.push(':');
                canonical_failure(&map[k], k, cwd, out);
            }
            out.push('}');
        }
        other => out.push_str(&mixdog_js::json_stringify(other)),
    }
}
/// The repeat-failure signature: the call with path-valued arguments
/// normalized against `cwd`.
pub(crate) fn failure_signature(name: &str, args: &JsonValue, cwd: &std::path::Path) -> String {
    let bare = name.strip_prefix(MCP_TOOL_PREFIX).unwrap_or(name);
    let mut out = format!("{bare}:");
    canonical_failure(args, "", cwd, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeat_failure_cycles_are_detected() {
        let h = |items: &[&str]| items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(pattern_would_continue(&h(&["a", "a", "a"]), "a", 3), 1);
        assert_eq!(pattern_would_continue(&h(&["a", "a"]), "a", 3), 0);
        let cycle = h(&["a", "b", "a", "b", "a", "b"]);
        assert_eq!(pattern_would_continue(&cycle, "a", 3), 2);
        assert_eq!(pattern_would_continue(&cycle, "b", 3), 0);
    }

    #[test]
    fn a_success_clears_the_failure_chain() {
        let mut guards = RepeatGuards::default();
        for _ in 0..3 {
            guards.record(true, "read:{}".into(), "read:{}".into(), false);
        }
        assert!(guards.skip("read", "read:{}", "read:{}").is_some());
        guards.record(false, "grep:{}".into(), "grep:{}".into(), false);
        assert!(guards.skip("read", "read:{}", "read:{}").is_none());
    }

    #[test]
    fn signatures_ignore_top_level_key_order() {
        let a = serde_json::json!({"b": 1, "a": [1, {"y": 2, "x": 3}]});
        let b = serde_json::json!({"a": [1, {"y": 2, "x": 3}], "b": 1});
        assert_eq!(call_signature("t", &a), call_signature("t", &b));
        assert_eq!(arg_shape(&a), "{a:array[number,{x:number,y:number}],b:number}");
    }
}
