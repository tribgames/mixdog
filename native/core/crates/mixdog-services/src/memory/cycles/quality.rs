//! One `entries` row as the cycle reads it, and the provenance record stored with a recap's root
//! (`makeChunkQuality` of `memory-chunk-quality.mjs`), which recall checks before a recap stands in for its rows.

use mixdog_js::token_estimate::estimate_tokens;
use mixdog_js::{js_trim, json_stringify};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// One `entries` row as cycle1 reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub id: i64,
    pub ts: i64,
    pub role: Option<String>,
    pub content: String,
    pub session_id: Option<String>,
    pub project_id: Option<String>,
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// A recap's member as its record names it: id, session, time, role, content.
pub(crate) type Member<'a> = (i64, Option<&'a str>, i64, Option<&'a str>, &'a str);

/// The fields of a recap's record that tell whether its text and its rows are still the ones it was made of. Node's `pg`
/// returns a BIGINT as a string, so a row's id and time reach the source hash as strings.
pub(crate) fn provenance(summary: &str, mut members: Vec<Member>) -> Value {
    members.sort_by_key(|(id, ..)| *id);
    let source = members.iter().map(|(id, session, ts, role, content)| json!([id.to_string(), session, ts.to_string(), role, content])).collect();
    let mut ids: Vec<String> = members.iter().map(|(id, ..)| id.to_string()).collect();
    ids.sort();
    json!({
        "version": 1,
        "memberIds": ids,
        "sourceHash": sha256_hex(&json_stringify(&Value::Array(source))),
        "summaryHash": sha256_hex(js_trim(summary)),
    })
}

/// `makeChunkQuality`: the structural provenance record stored with a root.
pub fn make_chunk_quality(summary: &str, members: &[Row], verified_at: i64) -> Value {
    let mut record = provenance(summary, members.iter().map(|r| (r.id, r.session_id.as_deref(), r.ts, r.role.as_deref(), r.content.as_str())).collect());
    record["verification"] = json!("structural");
    record["sourceTokens"] = json!(estimate_tokens(&members.iter().map(|r| r.content.as_str()).collect::<Vec<_>>().join("\n")));
    record["summaryTokens"] = json!(estimate_tokens(js_trim(summary)));
    record["verifiedAt"] = json!(verified_at);
    record
}
