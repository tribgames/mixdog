use std::collections::HashMap;
use std::fs;
use std::path::Path;

use mixdog_rt::DurabilityIo;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::super::catalog::file_has_data;
use super::download::{AssetError, on_durability_lane, sha256_file};
use super::is_valid_sha256;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct ExtractedFileRecord {
    pub(super) path: String,
    pub(super) size: u64,
    pub(super) sha256: String,
}

pub(in crate::local_provider) const RUNTIME_RECEIPT: &str = ".mixdog-runtime-verification.json";

fn runtime_receipt(entry: &Value, version: &str, digest: &str) -> Value {
    json!({
        "version": version,
        "platform": entry["key"],
        "assets": entry["assets"],
        "executable": entry["executable"],
        "executableSha256": digest,
    })
}

/// Outcome of verifying an installed runtime's executable against its stored verification receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::local_provider) enum RuntimeVerification {
    /// Receipt exists and matches the executable (and any expected archive list).
    Verified,
    /// No receipt file exists (e.g. a runtime installed by an earlier release); executable is present.
    NoReceipt,
    /// Executable is missing/empty, or a receipt exists and disagrees with the executable or metadata.
    Mismatch,
}

/// Verifies an installed runtime's executable against its stored verification receipt.
/// When `expected_assets` is `Some`, the receipt's recorded archive list must also match it.
#[allow(clippy::disallowed_methods, reason = "receipt IO runs on the durability lane")]
pub(in crate::local_provider) async fn verify_runtime_receipt(
    lane: DurabilityIo,
    dir: &Path,
    platform_key: &str,
    version: &str,
    executable: &str,
    expected_assets: Option<&Value>,
    cancel: &CancellationToken,
) -> Result<RuntimeVerification, AssetError> {
    let path = dir.join(RUNTIME_RECEIPT);
    let server = dir.join(executable);
    let check_server = server.clone();
    enum ReceiptRead {
        MissingExecutable,
        NoReceipt,
        MalformedReceipt,
        Receipt(Value),
    }
    let read = on_durability_lane(lane, cancel, move || {
        if !file_has_data(&check_server) {
            return Ok(ReceiptRead::MissingExecutable);
        }
        match fs::read(path) {
            Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
                Ok(val) => Ok(ReceiptRead::Receipt(val)),
                Err(_) => Ok(ReceiptRead::MalformedReceipt),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(ReceiptRead::NoReceipt),
            Err(error) => Err(error),
        }
    })
    .await?;
    let receipt = match read {
        ReceiptRead::MissingExecutable | ReceiptRead::MalformedReceipt => return Ok(RuntimeVerification::Mismatch),
        ReceiptRead::NoReceipt => return Ok(RuntimeVerification::NoReceipt),
        ReceiptRead::Receipt(val) => val,
    };
    let Some(digest) = receipt["executableSha256"].as_str().filter(|d| is_valid_sha256(d)) else {
        return Ok(RuntimeVerification::Mismatch);
    };
    let platform_ok = platform_key.is_empty() || receipt["platform"].as_str() == Some(platform_key);
    let assets_ok = expected_assets.is_none_or(|assets| receipt.get("assets") == Some(assets));
    if receipt["version"].as_str() != Some(version) || receipt["executable"].as_str() != Some(executable) || !platform_ok || !assets_ok {
        return Ok(RuntimeVerification::Mismatch);
    }
    if sha256_file(lane, &server, cancel).await?.eq_ignore_ascii_case(digest) { Ok(RuntimeVerification::Verified) } else { Ok(RuntimeVerification::Mismatch) }
}

#[cfg(test)]
pub(super) async fn verified_runtime(
    lane: DurabilityIo,
    dir: &Path,
    platform_key: &str,
    version: &str,
    executable: &str,
    expected_assets: Option<&Value>,
    cancel: &CancellationToken,
) -> Result<bool, AssetError> {
    Ok(verify_runtime_receipt(lane, dir, platform_key, version, executable, expected_assets, cancel).await? == RuntimeVerification::Verified)
}

#[allow(clippy::disallowed_methods, reason = "receipt IO runs on the durability lane")]
pub(super) async fn record_runtime_verification_with_assets(
    lane: DurabilityIo,
    staging: &Path,
    entry: &Value,
    version: &str,
    executable: &str,
    extracted_assets: &HashMap<String, Vec<ExtractedFileRecord>>,
    cancel: &CancellationToken,
) -> Result<(), AssetError> {
    let server = staging.join(executable);
    let check_server = server.clone();
    if !on_durability_lane(lane, cancel, move || Ok(file_has_data(&check_server))).await? {
        return Err(AssetError::Other(format!("[local-provider] runtime archive did not produce a usable {executable}")));
    }
    let digest = sha256_file(lane, &server, cancel).await?;
    let mut receipt = runtime_receipt(entry, version, &digest);
    if !extracted_assets.is_empty()
        && let Some(obj) = receipt.as_object_mut()
    {
        obj.insert("extractedAssets".into(), serde_json::to_value(extracted_assets).unwrap_or(Value::Null));
    }
    let text = receipt.to_string();
    let path = staging.join(RUNTIME_RECEIPT);
    on_durability_lane(lane, cancel, move || fs::write(path, text)).await
}

#[cfg(test)]
pub(super) async fn record_runtime_verification(
    lane: DurabilityIo,
    staging: &Path,
    entry: &Value,
    version: &str,
    executable: &str,
    cancel: &CancellationToken,
) -> Result<(), AssetError> {
    record_runtime_verification_with_assets(lane, staging, entry, version, executable, &HashMap::new(), cancel).await
}
