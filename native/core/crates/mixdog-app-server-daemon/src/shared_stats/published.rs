//! The published files: `{ v, signed, sig }`, where `sig` is over the bytes of the text `signed`.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct File {
    v: u32,
    signed: String,
    sig: String,
}

/// The figures of `file`, once its signature by `key` is checked and they are of `period`.
pub fn open(file: &str, key: &str, period: u32) -> Option<Value> {
    let File { v: 1, signed, sig } = serde_json::from_str(file).ok()? else { return None };
    let (key, sig) = (URL_SAFE_NO_PAD.decode(key).ok()?, STANDARD.decode(sig).ok()?);
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key).verify(signed.as_bytes(), &sig).ok()?;
    let figures: Value = serde_json::from_str(&signed).ok()?;
    (figures.get("kind").and_then(Value::as_str) == Some("mixdog-stats") && figures.get("period").and_then(Value::as_u64) == Some(period.into()))
        .then_some(figures)
}
