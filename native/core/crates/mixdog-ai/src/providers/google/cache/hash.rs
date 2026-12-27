//! `traceHash` and `stableTraceStringify` of `trace-utils.mjs`: the hash a
//! cache prefix is identified by must equal Node's byte for byte, because a
//! session's saved state carries it across the two runtimes.

use sha2::Digest;
use sha2::Sha256;

/// `traceHash(text)`: the first 16 hex digits of SHA-256 over the UTF-8 bytes.
pub fn trace_hash(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// `stableTraceStringify(value)` for parsed JSON: `JSON.stringify` with object keys sorted.
pub use mixdog_js::json_stringify_sorted as stable_stringify;
