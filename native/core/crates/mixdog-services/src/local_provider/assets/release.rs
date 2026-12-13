use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::super::catalog::{Catalog, is_safe_runtime_version, platform_executable_for};
use super::download::{Fetcher, check_asset, probe};
use super::staging::find_reusable_asset_blocking;
use super::{RuntimeAssetSpec, RuntimeReleaseCandidate, RuntimeUpdateError, is_valid_sha256};

const METADATA_FETCH_TIMEOUT: Duration = Duration::from_secs(30);
const METADATA_MAX_BYTES: usize = 2 * 1024 * 1024;
pub const LLAMA_CPP_RELEASES_API_BASE: &str = "https://api.github.com/repos/ggml-org/llama.cpp";

fn is_https_url(url: &str) -> bool {
    url.find("://").is_some_and(|i| url[..i].eq_ignore_ascii_case("https"))
}

fn platform_release_assets(platform_key: &str, version: &str) -> Option<(&'static str, String, Vec<String>)> {
    let executable = platform_executable_for(platform_key, version)?;
    match platform_key {
        "win32-x64-nvidia" => {
            Some(("CUDA 12.4", executable, vec![format!("llama-{version}-bin-win-cuda-12.4-x64.zip"), "cudart-llama-bin-win-cuda-12.4-x64.zip".to_owned()]))
        }
        "darwin-arm64-metal" => Some(("Metal", executable, vec![format!("llama-{version}-bin-macos-arm64.tar.gz")])),
        _ => None,
    }
}

async fn fetch_small_text(fetcher: &dyn Fetcher, url: &str, cancel: &CancellationToken) -> Result<String, RuntimeUpdateError> {
    if !is_https_url(url) {
        return Err(RuntimeUpdateError::download_failed(format!("release URL must use HTTPS: {url}")));
    }
    let fetched = async {
        let mut response = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(RuntimeUpdateError::download_failed("aborted")),
            r = fetcher.get(url, 0) => r.map_err(|e| RuntimeUpdateError::download_failed(format!("request to {url} failed: {e}")))?,
        };
        if !(200..300).contains(&response.status) {
            return Err(RuntimeUpdateError::download_failed(format!("HTTP {} from {url}", response.status)));
        }
        if !response.https {
            return Err(RuntimeUpdateError::download_failed(format!("redirect off HTTPS from {url}")));
        }
        let mut bytes = Vec::new();
        loop {
            let chunk = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(RuntimeUpdateError::download_failed("aborted")),
                c = response.body.next() => c.map_err(|e| RuntimeUpdateError::download_failed(format!("reading response from {url} failed: {e}")))?,
            };
            let Some(chunk) = chunk else { break };
            if bytes.len() + chunk.len() > METADATA_MAX_BYTES {
                return Err(RuntimeUpdateError::download_failed(format!("metadata response from {url} exceeded limit")));
            }
            bytes.extend_from_slice(&chunk);
        }
        String::from_utf8(bytes).map_err(|e| RuntimeUpdateError::download_failed(format!("non-UTF-8 response from {url}: {e}")))
    };
    match mixdog_rt::time::timeout(METADATA_FETCH_TIMEOUT, fetched).await {
        Ok(result) => result,
        Err(_) => Err(RuntimeUpdateError::download_failed("request timed out")),
    }
}

fn parse_release_asset(release_json: &Value, expected_name: &str) -> Result<RuntimeAssetSpec, RuntimeUpdateError> {
    let asset = release_json["assets"]
        .as_array()
        .and_then(|arr| arr.iter().find(|a| a["name"].as_str() == Some(expected_name)))
        .ok_or_else(|| RuntimeUpdateError::no_asset(format!("release does not contain platform asset {expected_name}")))?;
    let url = asset["browser_download_url"]
        .as_str()
        .filter(|u| is_https_url(u))
        .ok_or_else(|| RuntimeUpdateError::no_asset(format!("asset {expected_name} has no valid HTTPS download URL")))?;
    let size =
        asset["size"].as_i64().filter(|s| *s > 0).ok_or_else(|| RuntimeUpdateError::no_asset(format!("asset {expected_name} has no valid byte size")))?;
    let digest = asset["digest"]
        .as_str()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|h| is_valid_sha256(h))
        .ok_or_else(|| RuntimeUpdateError::no_asset(format!("asset {expected_name} is missing a published sha256 digest")))?;
    Ok(RuntimeAssetSpec { name: expected_name.to_owned(), url: url.to_owned(), size, sha256: digest.to_lowercase() })
}

/// Resolves the current stable llama.cpp build from GitHub (`ggml-org/llama.cpp` `/releases/latest`
/// -> `nightly-tag.txt` -> `/releases/tags/{tag}`) for `platform_key`.
pub async fn check_stable_runtime_release_from(
    api_base: &str,
    catalog: &Arc<Catalog>,
    fetcher: &dyn Fetcher,
    platform_key: &str,
    cancel: &CancellationToken,
) -> Result<RuntimeReleaseCandidate, RuntimeUpdateError> {
    if platform_release_assets(platform_key, "b0").is_none() {
        return Err(RuntimeUpdateError::no_asset(format!(
            "No llama.cpp runtime asset is published for platform '{}'.",
            if platform_key.is_empty() { "unsupported" } else { platform_key }
        )));
    }
    let latest_url = format!("{}/releases/latest", api_base.trim_end_matches('/'));
    let latest_text = fetch_small_text(fetcher, &latest_url, cancel).await?;
    let latest_json: Value =
        serde_json::from_str(&latest_text).map_err(|e| RuntimeUpdateError::download_failed(format!("invalid release metadata from {latest_url}: {e}")))?;
    let release_tag = latest_json["tag_name"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RuntimeUpdateError::download_failed("latest release metadata is missing tag_name"))?
        .to_owned();

    let (build_tag, build_release_json) = if let Some(nightly_url) = latest_json["assets"]
        .as_array()
        .and_then(|arr| arr.iter().find(|a| a["name"].as_str() == Some("nightly-tag.txt")))
        .and_then(|a| a["browser_download_url"].as_str())
    {
        let tag_text = fetch_small_text(fetcher, nightly_url, cancel).await?;
        let tag = tag_text.trim().to_owned();
        if !is_safe_runtime_version(&tag) {
            return Err(RuntimeUpdateError::download_failed(format!("nightly-tag.txt returned an invalid build tag: '{tag}'")));
        }
        let tag_url = format!("{}/releases/tags/{tag}", api_base.trim_end_matches('/'));
        let tag_json_text = fetch_small_text(fetcher, &tag_url, cancel).await?;
        let tag_json: Value =
            serde_json::from_str(&tag_json_text).map_err(|e| RuntimeUpdateError::download_failed(format!("invalid release metadata from {tag_url}: {e}")))?;
        (tag, tag_json)
    } else {
        if !is_safe_runtime_version(&release_tag) {
            return Err(RuntimeUpdateError::download_failed(format!("latest release has an invalid tag: '{release_tag}'")));
        }
        (release_tag.clone(), latest_json)
    };

    let (backend, executable, expected_names) =
        platform_release_assets(platform_key, &build_tag).ok_or_else(|| RuntimeUpdateError::no_asset("unsupported host platform"))?;
    let mut assets = Vec::with_capacity(expected_names.len());
    for name in expected_names {
        assets.push(parse_release_asset(&build_release_json, &name)?);
    }
    let (total_bytes, download_bytes, reused_assets) = reuse_counts(catalog, &assets).await;
    Ok(RuntimeReleaseCandidate {
        version: build_tag,
        release: Some(release_tag),
        platform_key: platform_key.to_owned(),
        executable,
        backend: backend.to_owned(),
        assets,
        total_bytes,
        download_bytes,
        reused_assets,
    })
}

/// Builds a [`RuntimeReleaseCandidate`] from the bundled pinned manifest for `platform_key`.
pub async fn pinned_runtime_candidate(catalog: &Arc<Catalog>, platform_key: &str) -> Result<RuntimeReleaseCandidate, RuntimeUpdateError> {
    let entry = catalog
        .runtime_platform_entry(platform_key)
        .ok_or_else(|| RuntimeUpdateError::no_asset("Windows x64 with a compatible NVIDIA RTX GPU, or an Apple Silicon Mac with enough memory, is required"))?;
    let executable =
        entry["executable"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| RuntimeUpdateError::no_asset("runtime manifest has no executable"))?.to_owned();
    let backend = entry["backend"].as_str().unwrap_or("").to_owned();
    let raw_assets =
        entry["assets"].as_array().filter(|a| !a.is_empty()).ok_or_else(|| RuntimeUpdateError::no_asset("runtime manifest has no pinned assets"))?;
    let mut assets = Vec::with_capacity(raw_assets.len());
    for raw in raw_assets {
        let (size, url, sha256) = check_asset(raw).map_err(|e| RuntimeUpdateError::no_asset(e.to_string()))?;
        let name = raw["name"].as_str().unwrap_or("asset").to_owned();
        assets.push(RuntimeAssetSpec { name, url, size, sha256 });
    }
    let (total_bytes, download_bytes, reused_assets) = reuse_counts(catalog, &assets).await;
    Ok(RuntimeReleaseCandidate {
        version: catalog.runtime_version().to_owned(),
        release: catalog.runtime_release().map(str::to_owned),
        platform_key: platform_key.to_owned(),
        executable,
        backend,
        assets,
        total_bytes,
        download_bytes,
        reused_assets,
    })
}

/// The bytes of `assets`, the bytes still to download, and the names of the assets an installed runtime already holds.
async fn reuse_counts(catalog: &Catalog, assets: &[RuntimeAssetSpec]) -> (i64, i64, Vec<String>) {
    let total_bytes: i64 = assets.iter().map(|a| a.size).sum();
    let runtime_root = catalog.runtime_root();
    let check_assets = assets.to_vec();
    let reused_assets = probe(catalog.lane(), move || {
        check_assets.iter().filter(|a| find_reusable_asset_blocking(&runtime_root, &a.sha256, false).is_some()).map(|a| a.name.clone()).collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    let download_bytes: i64 = assets.iter().filter(|a| !reused_assets.contains(&a.name)).map(|a| a.size).sum();
    (total_bytes, download_bytes, reused_assets)
}
