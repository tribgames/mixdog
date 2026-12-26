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

/// The figures of `file`, once its signature by one of `keys` is checked and they are of `period`.
pub fn open(file: &str, keys: &[String], period: u32) -> Option<Value> {
    let File { v: 1, signed, sig } = serde_json::from_str(file).ok()? else { return None };
    let sig = STANDARD.decode(sig).ok()?;
    let signs = |key: Vec<u8>| ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key).verify(signed.as_bytes(), &sig).is_ok();
    if !keys.iter().any(|key| URL_SAFE_NO_PAD.decode(key).is_ok_and(signs)) {
        return None;
    }
    let figures: Value = serde_json::from_str(&signed).ok()?;
    (figures.get("kind").and_then(Value::as_str) == Some("mixdog-stats") && figures.get("period").and_then(Value::as_u64) == Some(period.into()))
        .then_some(figures)
}

/// The public models the server came to know lately.
pub fn new_models(figures: &Value) -> impl Iterator<Item = &str> {
    figures["newModels"].as_array().into_iter().flatten().filter_map(|row| row["model"].as_str())
}
