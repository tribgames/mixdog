//! Managed `agy` binary installation, version resolution, SHA-512 verification,
//! and pure-Rust `.tar.gz` extraction.

use std::collections::HashMap;
use std::collections::HashSet;
use std::io::Cursor;
use std::io::Read;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;

use flate2::read::GzDecoder;
use mixdog_fsio::ReadProof;
use mixdog_fsio::Unlaned;
use mixdog_fsio::WriteProof;
use rand::RngCore;
use serde::Deserialize;
use serde::Serialize;
use sha2::Digest;
use sha2::Sha512;
use tokio::sync::watch;

use crate::oauth::CredentialIo;

use super::credentials::sanitize_diagnostic;

/// Base URL for Antigravity CLI release manifests.
pub const MANIFEST_BASE_URL: &str = "https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests";

/// Interval between background update checks (24 hours).
pub const UPDATE_INTERVAL_MS: u64 = 24 * 60 * 60 * 1000;

/// Per-chunk stall timeout for binary downloads (no total transfer deadline).
pub const DOWNLOAD_STALL_TIMEOUT: Duration = Duration::from_secs(60);

/// Timeout for fetching the small JSON release manifest.
const MANIFEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Environment variable that overrides the managed `agy` binary path.
pub const BIN_ENV_OVERRIDE: &str = "MIXDOG_AGY_BIN";

/// Maximum extracted executable size accepted from a `.tar.gz` archive (512 MiB).
const MAX_TAR_ENTRY_BYTES: u64 = 512 * 1024 * 1024;

/// Maximum size of a release manifest JSON payload (64 KiB).
const MAX_MANIFEST_BYTES: usize = 64 * 1024;

const TAR_BLOCK_SIZE: usize = 512;

type InFlightResult = Result<(PathBuf, String), String>;
type InFlightTx = watch::Sender<Option<InFlightResult>>;

static IN_FLIGHT: LazyLock<Mutex<HashMap<PathBuf, InFlightTx>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Validated release manifest entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseManifest {
    pub version: String,
    pub url: String,
    pub sha512: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct InstallRecord {
    version: String,
    #[serde(rename = "checkedAt")]
    checked_at: u64,
}

/// Environment variables applied exclusively to `agy` subprocesses:
/// - `AGY_CLI_DISABLE_AUTO_UPDATE="true"` prevents detached `--bg-updater` spawning.
/// - `SSH_TTY="mixdog-agy-file-auth"` selects isolated file-only OAuth storage.
pub fn agy_base_env() -> Vec<(&'static str, &'static str)> {
    vec![("AGY_CLI_DISABLE_AUTO_UPDATE", "true"), ("SSH_TTY", "mixdog-agy-file-auth")]
}

/// Root directory for managed `agy` binary versions under `data_dir`.
pub fn agy_bin_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("acp-agents").join("bin").join("antigravity-cli")
}

/// Maps the current host OS, architecture, and Linux libc to the manifest platform key.
pub fn agy_platform_key() -> Result<String, String> {
    agy_platform_key_with_proof(&Unlaned)
}

fn agy_platform_key_with_proof<P: ReadProof>(proof: &P) -> Result<String, String> {
    let musl = detect_linux_musl_with_proof(proof, std::env::consts::OS, std::env::consts::ARCH);
    agy_platform_key_for(std::env::consts::OS, std::env::consts::ARCH, musl)
}

/// Maps an explicit `(os, arch, musl)` tuple to the release manifest platform key.
pub fn agy_platform_key_for(os: &str, arch: &str, musl: bool) -> Result<String, String> {
    let cpu = match arch {
        "x86_64" | "amd64" | "x64" => "amd64",
        "aarch64" | "arm64" => "arm64",
        _ => return Err(format!("Antigravity CLI has no release for {os}/{arch}")),
    };
    match os {
        "windows" | "win32" => Ok(format!("windows_{cpu}")),
        "macos" | "darwin" => Ok(format!("darwin_{cpu}")),
        "linux" => {
            if musl {
                Ok(format!("linux_{cpu}_musl"))
            } else {
                Ok(format!("linux_{cpu}"))
            }
        }
        _ => Err(format!("Antigravity CLI has no release for {os}/{arch}")),
    }
}

fn detect_linux_musl_with_proof<P: ReadProof>(proof: &P, os: &str, arch: &str) -> bool {
    if os != "linux" {
        return false;
    }
    let loader = match arch {
        "x86_64" | "amd64" | "x64" => "/lib/libc.musl-x86_64.so.1",
        "aarch64" | "arm64" => "/lib/libc.musl-aarch64.so.1",
        _ => return false,
    };
    mixdog_fsio::exists(proof, loader).unwrap_or(false)
}

fn binary_filename() -> &'static str {
    if cfg!(windows) { "agy.exe" } else { "agy" }
}

fn release_binary_path(bin_dir: &Path, version: &str) -> PathBuf {
    bin_dir.join(version).join(binary_filename())
}

/// Validates a release version string (`^[0-9][a-zA-Z0-9._-]*$`).
pub fn is_valid_version(version: &str) -> bool {
    let bytes = version.as_bytes();
    let Some((&first, rest)) = bytes.split_first() else {
        return false;
    };
    first.is_ascii_digit() && rest.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Parses and validates a release manifest JSON document.
pub fn validate_manifest(raw: &str) -> Result<ReleaseManifest, String> {
    if raw.len() > MAX_MANIFEST_BYTES {
        return Err("Antigravity CLI manifest payload exceeds size limit".to_owned());
    }
    let manifest: ReleaseManifest = serde_json::from_str(raw).map_err(|e| format!("malformed Antigravity CLI release manifest: {e}"))?;
    if !is_valid_version(&manifest.version) {
        return Err(format!("invalid Antigravity CLI release version: {:?}", manifest.version));
    }
    let parsed_url = url::Url::parse(&manifest.url).map_err(|e| format!("invalid Antigravity CLI release URL: {e}"))?;
    if parsed_url.scheme() != "https"
        || parsed_url.host_str() != Some("storage.googleapis.com")
        || parsed_url.port().is_some()
        || !parsed_url.username().is_empty()
        || parsed_url.password().is_some()
    {
        return Err("Antigravity CLI manifest URL must use HTTPS on storage.googleapis.com".to_owned());
    }
    if manifest.sha512.len() != 128 || !manifest.sha512.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Antigravity CLI manifest sha512 must be 128 hexadecimal characters".to_owned());
    }
    Ok(manifest)
}

/// Non-blocking disk check returning `(version, binary_path)` when a valid managed
/// installation is already present under `data_dir`.
pub fn installed_agy_binary(data_dir: &Path) -> Option<(String, PathBuf)> {
    let bin_dir = agy_bin_dir(data_dir);
    let (record, binary) = read_installed_record_with_proof(&Unlaned, &bin_dir)?;
    Some((record.version, binary))
}

fn read_install_record_with_proof<P: ReadProof>(proof: &P, bin_dir: &Path) -> Option<InstallRecord> {
    let raw = mixdog_fsio::read_to_string(proof, bin_dir.join("install.json")).ok()?;
    let record: InstallRecord = serde_json::from_str(&raw).ok()?;
    is_valid_version(&record.version).then_some(record)
}

fn read_installed_record_with_proof<P: ReadProof>(proof: &P, bin_dir: &Path) -> Option<(InstallRecord, PathBuf)> {
    let record = read_install_record_with_proof(proof, bin_dir)?;
    let binary = release_binary_path(bin_dir, &record.version);
    mixdog_fsio::is_file(proof, &binary).then_some((record, binary))
}

/// Resolves the `agy` binary path, honoring `MIXDOG_AGY_BIN` or installing/updating the
/// managed release under `<data_dir>/acp-agents/bin/antigravity-cli`.
pub async fn resolve_agy_binary(data_dir: &Path, http: &reqwest::Client) -> Result<PathBuf, String> {
    resolve_agy_binary_with_version_inner(data_dir, http, None).await.map(|(path, _)| path)
}

/// Lane-safe variant of [`resolve_agy_binary`] running all blocking filesystem, archive
/// extraction, `install.json`, and cleanup work on `io`'s read/durability lanes.
pub async fn resolve_agy_binary_on_lane(data_dir: &Path, http: &reqwest::Client, io: CredentialIo) -> Result<PathBuf, String> {
    resolve_agy_binary_with_version_on_lane(data_dir, http, io).await.map(|(path, _)| path)
}

/// Lane-safe resolver returning `(binary_path, managed_version)` where `managed_version` is
/// `None` when `MIXDOG_AGY_BIN` overrides the managed release.
pub async fn resolve_agy_binary_with_version_on_lane(data_dir: &Path, http: &reqwest::Client, io: CredentialIo) -> Result<(PathBuf, Option<String>), String> {
    resolve_agy_binary_with_version_inner(data_dir, http, Some(io)).await
}

async fn resolve_agy_binary_with_version_inner(data_dir: &Path, http: &reqwest::Client, io: Option<CredentialIo>) -> Result<(PathBuf, Option<String>), String> {
    if let Ok(override_path) = std::env::var(BIN_ENV_OVERRIDE) {
        let trimmed = override_path.trim();
        if !trimmed.is_empty() {
            return Ok((PathBuf::from(trimmed), None));
        }
    }
    let (path, version) = resolve_managed_binary(&agy_bin_dir(data_dir), http, MANIFEST_BASE_URL, io).await?;
    Ok((path, Some(version)))
}

async fn resolve_managed_binary(
    bin_dir: &Path,
    http: &reqwest::Client,
    manifest_base_url: &str,
    io: Option<CredentialIo>,
) -> Result<(PathBuf, String), String> {
    let installed = match io {
        Some(io) => {
            let dir = bin_dir.to_path_buf();
            io.read_job(move |lane| Ok(read_installed_record_with_proof(lane, &dir)))
                .await
                .map_err(|e| sanitize_diagnostic(&format!("failed to inspect Antigravity CLI bin directory: {e}")))?
        }
        None => read_installed_record_with_proof(&Unlaned, bin_dir),
    };

    if let Some((record, binary)) = installed {
        let now = mixdog_rt::time::now_ms_u64();
        if now.saturating_sub(record.checked_at) >= UPDATE_INTERVAL_MS {
            spawn_background_update(bin_dir.to_path_buf(), http.clone(), manifest_base_url.to_owned(), io);
        }
        return Ok((binary, record.version));
    }
    coalesced_install(bin_dir.to_path_buf(), http.clone(), manifest_base_url.to_owned(), io).await
}

fn spawn_background_update(bin_dir: PathBuf, http: reqwest::Client, manifest_base_url: String, io: Option<CredentialIo>) {
    let already_running = {
        let map = IN_FLIGHT.lock().unwrap_or_else(PoisonError::into_inner);
        map.contains_key(&bin_dir)
    };
    if already_running {
        return;
    }
    drop(tokio::spawn(async move {
        if let Err(err) = coalesced_install(bin_dir, http, manifest_base_url, io).await {
            tracing::warn!(error = %err, "Antigravity CLI background update failed; retaining installed version");
        }
    }));
}

struct InFlightGuard {
    key: PathBuf,
    tx: InFlightTx,
    completed: bool,
}

impl InFlightGuard {
    fn finish(mut self, result: InFlightResult) -> InFlightResult {
        self.completed = true;
        remove_in_flight(&self.key);
        let _ = self.tx.send(Some(result.clone()));
        result
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if !self.completed {
            remove_in_flight(&self.key);
            let _ = self.tx.send(Some(Err("Antigravity CLI installation cancelled".to_owned())));
        }
    }
}

fn remove_in_flight(key: &Path) {
    let mut map = IN_FLIGHT.lock().unwrap_or_else(PoisonError::into_inner);
    map.remove(key);
}

enum CoalesceRole {
    Leader(InFlightGuard),
    Follower(watch::Receiver<Option<InFlightResult>>),
}

fn claim_in_flight(bin_dir: &Path) -> CoalesceRole {
    let mut map = IN_FLIGHT.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(existing) = map.get(bin_dir) {
        CoalesceRole::Follower(existing.subscribe())
    } else {
        let (tx, _rx) = watch::channel(None);
        map.insert(bin_dir.to_path_buf(), tx.clone());
        CoalesceRole::Leader(InFlightGuard { key: bin_dir.to_path_buf(), tx, completed: false })
    }
}

async fn coalesced_install(bin_dir: PathBuf, http: reqwest::Client, manifest_base_url: String, io: Option<CredentialIo>) -> InFlightResult {
    match claim_in_flight(&bin_dir) {
        CoalesceRole::Leader(guard) => {
            let result = install_from_manifest(&bin_dir, &http, &manifest_base_url, io).await;
            guard.finish(result)
        }
        CoalesceRole::Follower(mut rx) => match rx.wait_for(Option::is_some).await {
            Ok(guard) => guard.clone().unwrap_or_else(|| Err("Antigravity CLI installation did not yield a result".to_owned())),
            Err(_) => Err("Antigravity CLI installation ended unexpectedly".to_owned()),
        },
    }
}

async fn install_from_manifest(bin_dir: &Path, http: &reqwest::Client, manifest_base_url: &str, io: Option<CredentialIo>) -> InFlightResult {
    let platform = match io {
        Some(io) => {
            io.read_job(|lane| agy_platform_key_with_proof(lane).map_err(std::io::Error::other)).await.map_err(|e| sanitize_diagnostic(&e.to_string()))?
        }
        None => agy_platform_key()?,
    };
    let manifest_url = format!("{}/{platform}.json", manifest_base_url.trim_end_matches('/'));
    let manifest_raw = fetch_manifest_text(http, &manifest_url).await?;
    let manifest = validate_manifest(&manifest_raw)?;
    let download_url = url::Url::parse(&manifest.url).map_err(|e| format!("invalid Antigravity CLI release URL: {e}"))?;

    let target_binary = release_binary_path(bin_dir, &manifest.version);
    let already_present = match io {
        Some(io) => {
            let check = target_binary.clone();
            io.read_job(move |lane| Ok(mixdog_fsio::is_file(lane, &check))).await.map_err(|e| sanitize_diagnostic(&e.to_string()))?
        }
        None => mixdog_fsio::is_file(&Unlaned, &target_binary),
    };

    let payload = if already_present { None } else { Some(download_verified(http, &manifest.url, &manifest.sha512).await?) };
    let is_tar_gz = download_url.path().ends_with(".tar.gz");
    let version = manifest.version;

    match io {
        Some(io) => {
            let bin_dir = bin_dir.to_path_buf();
            io.write_required(move |lane| {
                finalize_install_with_proof(lane, &bin_dir, &version, &target_binary, payload, is_tar_gz).map_err(std::io::Error::other)
            })
            .await
            .map_err(|e| sanitize_diagnostic(&e.to_string()))
        }
        None => finalize_install_with_proof(&Unlaned, bin_dir, &version, &target_binary, payload, is_tar_gz),
    }
}

fn finalize_install_with_proof<P: WriteProof>(
    proof: &P,
    bin_dir: &Path,
    version: &str,
    target_binary: &Path,
    payload: Option<Vec<u8>>,
    is_tar_gz: bool,
) -> InFlightResult {
    mixdog_fsio::create_dir_all(proof, bin_dir).map_err(|e| format!("failed to create Antigravity CLI bin directory: {e}"))?;
    let previous_version = read_install_record_with_proof(proof, bin_dir).map(|r| r.version).filter(|prev| prev != version);

    if let Some(payload) = payload {
        let binary_bytes = if is_tar_gz { extract_tar_gz_entry(&payload, "antigravity")? } else { payload };
        write_binary_atomic_with_proof(proof, target_binary, &binary_bytes)?;
    }

    let record = InstallRecord { version: version.to_owned(), checked_at: mixdog_rt::time::now_ms_u64() };
    write_install_record_atomic_with_proof(proof, bin_dir, &record)?;
    let _ = cleanup_old_versions_with_proof(proof, bin_dir, previous_version.as_deref());
    Ok((target_binary.to_path_buf(), version.to_owned()))
}

async fn fetch_manifest_text(http: &reqwest::Client, url: &str) -> Result<String, String> {
    let response = mixdog_rt::time::timeout(MANIFEST_TIMEOUT, http.get(url).send())
        .await
        .map_err(|_| "Antigravity CLI manifest request timed out".to_owned())?
        .map_err(|e| format!("Antigravity CLI manifest request failed: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("Antigravity CLI manifest request failed: HTTP {}", status.as_u16()));
    }
    let bytes = mixdog_rt::time::timeout(MANIFEST_TIMEOUT, response.bytes())
        .await
        .map_err(|_| "Antigravity CLI manifest read timed out".to_owned())?
        .map_err(|e| format!("failed to read Antigravity CLI manifest body: {e}"))?;
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err("Antigravity CLI manifest payload exceeds size limit".to_owned());
    }
    String::from_utf8(bytes.to_vec()).map_err(|e| format!("Antigravity CLI manifest is not valid UTF-8: {e}"))
}

/// Downloads `url` with a per-chunk stall timeout (`DOWNLOAD_STALL_TIMEOUT`) and no total
/// transfer deadline, verifying its streaming SHA-512 digest against `expected_sha512`.
pub async fn download_verified(http: &reqwest::Client, url: &str, expected_sha512: &str) -> Result<Vec<u8>, String> {
    let mut response = mixdog_rt::time::timeout(DOWNLOAD_STALL_TIMEOUT, http.get(url).send())
        .await
        .map_err(|_| format!("Antigravity CLI download stalled before response headers ({}s)", DOWNLOAD_STALL_TIMEOUT.as_secs()))?
        .map_err(|e| format!("Antigravity CLI download request failed: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("Antigravity CLI download failed: HTTP {}", status.as_u16()));
    }

    let mut hasher = Sha512::new();
    let mut payload = Vec::new();
    loop {
        let next = mixdog_rt::time::timeout(DOWNLOAD_STALL_TIMEOUT, response.chunk())
            .await
            .map_err(|_| format!("Antigravity CLI download stalled: no data for {}s after {} bytes", DOWNLOAD_STALL_TIMEOUT.as_secs(), payload.len()))?
            .map_err(|e| format!("Antigravity CLI download failed mid-stream: {e}"))?;
        let Some(chunk) = next else {
            break;
        };
        hasher.update(&chunk);
        payload.extend_from_slice(&chunk);
    }

    let actual_hex = encode_hex(&hasher.finalize());
    if !actual_hex.eq_ignore_ascii_case(expected_sha512) {
        return Err("Antigravity CLI download failed SHA-512 verification".to_owned());
    }
    Ok(payload)
}

/// Computes and verifies the SHA-512 digest of `bytes` against `expected_hex`.
pub fn verify_sha512(bytes: &[u8], expected_hex: &str) -> Result<(), String> {
    let actual_hex = encode_hex(&Sha512::digest(bytes));
    if !actual_hex.eq_ignore_ascii_case(expected_hex) {
        return Err("Antigravity CLI payload failed SHA-512 verification".to_owned());
    }
    Ok(())
}

/// Extracts a regular file entry matching `target_name` from a `.tar.gz` archive using
/// a pure-Rust POSIX ustar / PAX / GNU-longname reader.
pub fn extract_tar_gz_entry(archive: &[u8], target_name: &str) -> Result<Vec<u8>, String> {
    let mut decoder = GzDecoder::new(Cursor::new(archive));
    let mut header = [0u8; TAR_BLOCK_SIZE];
    let mut pax_global = PaxAttributes::default();
    let mut pax_next: Option<PaxAttributes> = None;
    let mut gnu_long_name: Option<String> = None;

    while read_tar_block(&mut decoder, &mut header)? {
        if header.iter().all(|&b| b == 0) {
            break;
        }
        verify_tar_checksum(&header)?;

        let typeflag = header[156];
        let header_size = parse_tar_size(&header[124..136])?;
        let entry_size = pax_next.as_ref().and_then(|p| p.size).or(pax_global.size).unwrap_or(header_size);
        let padded_size = pad_tar_size(entry_size)?;

        match typeflag {
            b'x' => {
                let data = read_tar_data(&mut decoder, header_size, pad_tar_size(header_size)?)?;
                pax_next = Some(parse_pax_records(&data)?);
            }
            b'g' => {
                let data = read_tar_data(&mut decoder, header_size, pad_tar_size(header_size)?)?;
                let parsed = parse_pax_records(&data)?;
                if parsed.path.is_some() {
                    pax_global.path = parsed.path;
                }
                if parsed.size.is_some() {
                    pax_global.size = parsed.size;
                }
            }
            b'L' => {
                let data = read_tar_data(&mut decoder, header_size, pad_tar_size(header_size)?)?;
                let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
                let name = String::from_utf8(data[..end].to_vec()).map_err(|e| format!("invalid UTF-8 in GNU tar longname: {e}"))?;
                gnu_long_name = Some(name);
            }
            b'0' | b'\0' => {
                let next_pax = pax_next.take();
                let next_long = gnu_long_name.take();
                let raw_name = next_pax.and_then(|p| p.path).or(next_long).or_else(|| pax_global.path.clone()).unwrap_or_else(|| parse_ustar_name(&header));
                if tar_entry_matches(&raw_name, target_name) {
                    if entry_size > MAX_TAR_ENTRY_BYTES {
                        return Err(format!("archive entry {target_name:?} exceeds size limit"));
                    }
                    return read_tar_data(&mut decoder, entry_size, padded_size);
                }
                skip_tar_bytes(&mut decoder, padded_size)?;
            }
            _ => {
                pax_next = None;
                gnu_long_name = None;
                skip_tar_bytes(&mut decoder, padded_size)?;
            }
        }
    }

    Err(format!("Antigravity CLI archive has no {target_name:?} executable"))
}

#[derive(Default)]
struct PaxAttributes {
    path: Option<String>,
    size: Option<u64>,
}

fn read_tar_block(reader: &mut impl Read, buf: &mut [u8; TAR_BLOCK_SIZE]) -> Result<bool, String> {
    let mut read_total = 0;
    while read_total < TAR_BLOCK_SIZE {
        match reader.read(&mut buf[read_total..]) {
            Ok(0) => {
                if read_total == 0 {
                    return Ok(false);
                }
                return Err("unexpected EOF inside tar header".to_owned());
            }
            Ok(n) => read_total += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("failed to read tar header: {e}")),
        }
    }
    Ok(true)
}

fn verify_tar_checksum(header: &[u8; TAR_BLOCK_SIZE]) -> Result<(), String> {
    let expected = parse_tar_octal(&header[148..156])?;
    let mut unsigned_sum: u64 = 0;
    let mut signed_sum: i64 = 0;
    for (idx, &byte) in header.iter().enumerate() {
        let effective = if (148..156).contains(&idx) { b' ' } else { byte };
        unsigned_sum += u64::from(effective);
        signed_sum += i64::from(effective as i8);
    }
    if unsigned_sum == expected || (signed_sum >= 0 && signed_sum as u64 == expected) { Ok(()) } else { Err("corrupt tar header checksum".to_owned()) }
}

fn parse_tar_octal(field: &[u8]) -> Result<u64, String> {
    let trimmed = field.split(|&b| b == 0).next().unwrap_or(&[]);
    let text = std::str::from_utf8(trimmed).map_err(|_| "non-UTF-8 tar numeric field".to_owned())?.trim();
    if text.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(text, 8).map_err(|_| format!("invalid octal tar field: {text:?}"))
}

fn parse_tar_size(field: &[u8]) -> Result<u64, String> {
    if let Some(&first) = field.first()
        && (first & 0x80) != 0
    {
        // GNU base-256 unsigned size encoding.
        let mut value: u64 = u64::from(first & 0x7f);
        for &byte in &field[1..] {
            value = value.checked_shl(8).and_then(|v| v.checked_add(u64::from(byte))).ok_or_else(|| "tar entry size overflow".to_owned())?;
        }
        return Ok(value);
    }
    parse_tar_octal(field)
}

fn pad_tar_size(size: u64) -> Result<u64, String> {
    let rem = size % (TAR_BLOCK_SIZE as u64);
    if rem == 0 { Ok(size) } else { size.checked_add((TAR_BLOCK_SIZE as u64) - rem).ok_or_else(|| "tar padded size overflow".to_owned()) }
}

fn read_tar_data(reader: &mut impl Read, size: u64, padded_size: u64) -> Result<Vec<u8>, String> {
    let len = usize::try_from(size).map_err(|_| "tar entry too large for host memory".to_owned())?;
    let mut data = vec![0u8; len];
    reader.read_exact(&mut data).map_err(|e| format!("failed to read tar entry payload: {e}"))?;
    let padding = padded_size.saturating_sub(size);
    if padding > 0 {
        skip_tar_bytes(reader, padding)?;
    }
    Ok(data)
}

fn skip_tar_bytes(reader: &mut impl Read, count: u64) -> Result<(), String> {
    let copied = std::io::copy(&mut reader.by_ref().take(count), &mut std::io::sink()).map_err(|e| format!("failed to skip tar entry payload: {e}"))?;
    if copied < count {
        return Err("unexpected EOF while skipping tar entry payload".to_owned());
    }
    Ok(())
}

fn parse_pax_records(data: &[u8]) -> Result<PaxAttributes, String> {
    let mut attrs = PaxAttributes::default();
    let mut rest = data;
    while !rest.is_empty() {
        let Some(space_idx) = rest.iter().position(|&b| b == b' ') else {
            return Err("malformed PAX extended header record".to_owned());
        };
        let len_str = std::str::from_utf8(&rest[..space_idx]).map_err(|_| "invalid PAX record length".to_owned())?;
        let record_len: usize = len_str.parse().map_err(|_| "invalid PAX record length".to_owned())?;
        if record_len <= space_idx + 1 || record_len > rest.len() {
            return Err("out-of-bounds PAX extended header record".to_owned());
        }
        let body = &rest[space_idx + 1..record_len];
        let body = body.strip_suffix(b"\n").unwrap_or(body);
        if let Some(eq_idx) = body.iter().position(|&b| b == b'=') {
            let key = &body[..eq_idx];
            let val = &body[eq_idx + 1..];
            if key == b"path" {
                attrs.path = Some(String::from_utf8(val.to_vec()).map_err(|_| "invalid UTF-8 in PAX path".to_owned())?);
            } else if key == b"size" {
                let s = std::str::from_utf8(val).map_err(|_| "invalid UTF-8 in PAX size".to_owned())?;
                attrs.size = Some(s.parse().map_err(|_| "invalid PAX size value".to_owned())?);
            }
        }
        rest = &rest[record_len..];
    }
    Ok(attrs)
}

fn parse_ustar_name(header: &[u8; TAR_BLOCK_SIZE]) -> String {
    let name_bytes = header[0..100].split(|&b| b == 0).next().unwrap_or(&[]);
    let name = String::from_utf8_lossy(name_bytes);
    if header[257..262] == *b"ustar" {
        let prefix_bytes = header[345..500].split(|&b| b == 0).next().unwrap_or(&[]);
        if !prefix_bytes.is_empty() {
            let prefix = String::from_utf8_lossy(prefix_bytes);
            return format!("{prefix}/{name}");
        }
    }
    name.into_owned()
}

fn tar_entry_matches(raw_name: &str, target_name: &str) -> bool {
    let mut normalized = raw_name.replace('\\', "/");
    while let Some(stripped) = normalized.strip_prefix("./") {
        normalized = stripped.to_owned();
    }
    let normalized = normalized.trim_start_matches('/');
    if normalized.split('/').any(|seg| seg == "..") {
        return false;
    }
    normalized == target_name || (cfg!(windows) && normalized == format!("{target_name}.exe"))
}

fn write_binary_atomic_with_proof<P: WriteProof>(proof: &P, target: &Path, bytes: &[u8]) -> Result<(), String> {
    let Some(parent) = target.parent() else {
        return Err("invalid Antigravity CLI binary destination".to_owned());
    };
    mixdog_fsio::create_dir_all(proof, parent).map_err(|e| format!("failed to create version directory: {e}"))?;
    let staging = parent.join(format!("{}.{}.tmp", binary_filename(), random_hex(8)));
    let write_res = (|| -> std::io::Result<()> {
        let mut file = mixdog_fsio::OpenOptions::new().write(true).create_new(true).open(proof, &staging)?;
        file.write_all(bytes)?;
        file.flush()?;
        file.sync_all(proof)?;
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            mixdog_fsio::set_permissions(proof, &staging, std::fs::Permissions::from_mode(0o755))?;
        }
        mixdog_fsio::rename(proof, &staging, target)?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = mixdog_fsio::remove_file(proof, &staging);
        return Err(format!("failed to write Antigravity CLI binary: {err}"));
    }
    Ok(())
}

fn write_install_record_atomic_with_proof<P: WriteProof>(proof: &P, bin_dir: &Path, record: &InstallRecord) -> Result<(), String> {
    let payload = serde_json::to_vec(record).map_err(|e| format!("failed to serialize install record: {e}"))?;
    let staging = bin_dir.join(format!("install.{}.tmp", random_hex(8)));
    let target = bin_dir.join("install.json");
    let write_res = (|| -> std::io::Result<()> {
        let mut file = mixdog_fsio::OpenOptions::new().write(true).create_new(true).open(proof, &staging)?;
        file.write_all(&payload)?;
        file.flush()?;
        file.sync_all(proof)?;
        drop(file);
        mixdog_fsio::rename(proof, &staging, &target)?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = mixdog_fsio::remove_file(proof, &staging);
        return Err(format!("failed to write Antigravity CLI install.json: {err}"));
    }
    Ok(())
}

/// Parses a recognized managed-version directory name (`<major>.<minor>[.<patch>...][-<pre>]`)
/// into a sortable key `(numeric_segments, is_stable_release, prerelease_suffix)`.
fn parse_managed_version(name: &str) -> Option<(Vec<u64>, bool, String)> {
    if !is_valid_version(name) || name.contains("..") {
        return None;
    }
    let split_idx = name.find(['-', '_']);
    let (core, suffix) = match split_idx {
        Some(idx) => (&name[..idx], Some(&name[idx + 1..])),
        None => (name, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() < 2 {
        return None;
    }
    let mut nums = Vec::with_capacity(parts.len());
    for part in parts {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        nums.push(part.parse::<u64>().ok()?);
    }
    Some((nums, suffix.is_none(), suffix.unwrap_or_default().to_owned()))
}

/// Returns `true` if `name` is a recognized managed release version directory name.
pub fn is_managed_version_dir_name(name: &str) -> bool {
    parse_managed_version(name).is_some()
}

/// Safely cleans up stale staging artifacts and old managed version directories under `bin_dir`.
///
/// Old version directories are removed ONLY when `install.json` is readable, valid, and its active
/// version binary exists on disk, and cleanup ALWAYS retains at least the active version and the
/// previous active version (at least the 2 newest managed versions). Unrecognized sibling
/// directories are never deleted or modified.
pub fn cleanup_old_versions(bin_dir: &Path) -> Result<usize, String> {
    cleanup_old_versions_with_proof(&Unlaned, bin_dir, None)
}

fn cleanup_old_versions_with_proof<P: WriteProof>(proof: &P, bin_dir: &Path, previous_active: Option<&str>) -> Result<usize, String> {
    let entries = match mixdog_fsio::read_dir(proof, bin_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(format!("failed to read Antigravity CLI bin directory: {e}")),
    };

    let active_version = read_install_record_with_proof(proof, bin_dir).and_then(|record| {
        let binary = release_binary_path(bin_dir, &record.version);
        mixdog_fsio::is_file(proof, &binary).then_some(record.version)
    });

    let mut removed = 0usize;
    let mut managed_dirs = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let Ok(file_type) = entry.file_type(proof) else {
            continue;
        };

        if file_type.is_file() {
            if name_str.ends_with(".tmp") && mixdog_fsio::remove_file(proof, &path).is_ok() {
                removed += 1;
            }
            continue;
        }

        if file_type.is_dir()
            && let Some(ver_key) = parse_managed_version(&name_str)
        {
            managed_dirs.push((name_str.into_owned(), path, ver_key));
        }
    }

    // Sort managed versions newest first so we always keep at least the 2 newest versions.
    managed_dirs.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.0.cmp(&a.0)));

    let retained: Option<HashSet<String>> = active_version.map(|active| {
        let mut keep = HashSet::new();
        keep.insert(active);
        if let Some(prev) = previous_active
            && is_managed_version_dir_name(prev)
        {
            keep.insert(prev.to_owned());
        }
        for (name, _, _) in managed_dirs.iter().take(2) {
            keep.insert(name.clone());
        }
        keep
    });

    for (name, path, _) in managed_dirs {
        if let Some(ref keep) = retained
            && !keep.contains(&name)
        {
            if mixdog_fsio::remove_dir_all(proof, &path).is_ok() {
                removed += 1;
            }
            continue;
        }

        // Retained managed version dir (or unreadable install.json): remove only stray `.tmp` files inside.
        if let Ok(sub_entries) = mixdog_fsio::read_dir(proof, &path) {
            for sub in sub_entries.flatten() {
                let sub_name = sub.file_name();
                if sub_name.to_string_lossy().ends_with(".tmp")
                    && sub.file_type(proof).is_ok_and(|t| t.is_file())
                    && mixdog_fsio::remove_file(proof, sub.path()).is_ok()
                {
                    removed += 1;
                }
            }
        }
    }

    Ok(removed)
}

fn random_hex(num_bytes: usize) -> String {
    let mut buf = vec![0u8; num_bytes];
    rand::rng().fill_bytes(&mut buf);
    encode_hex(&buf)
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;

    fn build_tar_header(name: &str, size: u64, typeflag: u8) -> [u8; TAR_BLOCK_SIZE] {
        let mut header = [0u8; TAR_BLOCK_SIZE];
        let name_bytes = name.as_bytes();
        let copy_len = name_bytes.len().min(100);
        header[..copy_len].copy_from_slice(&name_bytes[..copy_len]);
        header[100..108].copy_from_slice(b"0000755\0");
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        let size_octal = format!("{size:011o}\0");
        header[124..136].copy_from_slice(size_octal.as_bytes());
        header[136..148].copy_from_slice(b"00000000000\0");
        header[148..156].fill(b' ');
        header[156] = typeflag;
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        let sum: u64 = header.iter().map(|&b| u64::from(b)).sum();
        let chk = format!("{sum:06o}\0 ");
        header[148..156].copy_from_slice(chk.as_bytes());
        header
    }

    fn append_tar_entry(tar: &mut Vec<u8>, name: &str, typeflag: u8, data: &[u8]) {
        tar.extend_from_slice(&build_tar_header(name, data.len() as u64, typeflag));
        tar.extend_from_slice(data);
        let rem = data.len() % TAR_BLOCK_SIZE;
        if rem != 0 {
            tar.resize(tar.len() + (TAR_BLOCK_SIZE - rem), 0);
        }
    }

    fn gzip_bytes(raw: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(raw).expect("gzip write");
        encoder.finish().expect("gzip finish")
    }

    #[test]
    fn platform_key_formatting_covers_os_arch_and_musl() {
        assert_eq!(agy_platform_key_for("windows", "x86_64", false).unwrap(), "windows_amd64");
        assert_eq!(agy_platform_key_for("windows", "aarch64", false).unwrap(), "windows_arm64");
        assert_eq!(agy_platform_key_for("macos", "aarch64", false).unwrap(), "darwin_arm64");
        assert_eq!(agy_platform_key_for("macos", "x86_64", false).unwrap(), "darwin_amd64");
        assert_eq!(agy_platform_key_for("linux", "x86_64", false).unwrap(), "linux_amd64");
        assert_eq!(agy_platform_key_for("linux", "aarch64", false).unwrap(), "linux_arm64");
        assert_eq!(agy_platform_key_for("linux", "x86_64", true).unwrap(), "linux_amd64_musl");
        assert_eq!(agy_platform_key_for("linux", "aarch64", true).unwrap(), "linux_arm64_musl");
        assert!(agy_platform_key_for("freebsd", "x86_64", false).is_err());
        assert!(agy_platform_key_for("linux", "riscv64", false).is_err());
    }

    #[test]
    fn base_env_disables_auto_update_and_sets_file_auth_marker() {
        assert_eq!(agy_base_env(), vec![("AGY_CLI_DISABLE_AUTO_UPDATE", "true"), ("SSH_TTY", "mixdog-agy-file-auth")]);
    }

    #[test]
    fn manifest_validation_accepts_valid_and_rejects_untrusted() {
        let sha = "a".repeat(128);
        let valid = serde_json::json!({
            "version": "1.5.9-rc.1",
            "url": "https://storage.googleapis.com/antigravity-releases/1.5.9/agy.tar.gz",
            "sha512": sha,
        })
        .to_string();
        let parsed = validate_manifest(&valid).expect("valid manifest");
        assert_eq!(parsed.version, "1.5.9-rc.1");

        // Reject bad version (path traversal or non-digit prefix)
        let bad_ver = serde_json::json!({
            "version": "../1.5.9",
            "url": "https://storage.googleapis.com/antigravity-releases/agy.tar.gz",
            "sha512": sha,
        })
        .to_string();
        assert!(validate_manifest(&bad_ver).is_err());

        // Reject HTTP or non-Google storage host
        let bad_host = serde_json::json!({
            "version": "1.5.9",
            "url": "https://evil.example.com/agy.tar.gz",
            "sha512": sha,
        })
        .to_string();
        assert!(validate_manifest(&bad_host).is_err());

        let bad_scheme = serde_json::json!({
            "version": "1.5.9",
            "url": "http://storage.googleapis.com/antigravity-releases/agy.tar.gz",
            "sha512": sha,
        })
        .to_string();
        assert!(validate_manifest(&bad_scheme).is_err());

        // Reject malformed SHA-512
        let bad_sha = serde_json::json!({
            "version": "1.5.9",
            "url": "https://storage.googleapis.com/antigravity-releases/agy.tar.gz",
            "sha512": "deadbeef",
        })
        .to_string();
        assert!(validate_manifest(&bad_sha).is_err());
    }

    #[test]
    fn sha512_verification_detects_match_and_mismatch() {
        let payload = b"antigravity-cli-binary-payload";
        let expected = encode_hex(&Sha512::digest(payload));
        assert!(verify_sha512(payload, &expected).is_ok());
        assert!(verify_sha512(payload, &expected.to_uppercase()).is_ok());
        assert!(verify_sha512(b"tampered", &expected).is_err());
    }

    #[test]
    fn pure_rust_tar_gz_extraction_handles_ustar_and_pax_headers() {
        let mut tar = Vec::new();
        append_tar_entry(&mut tar, "README.txt", b'0', b"ignore me");
        let pax_record = {
            let kv = "path=./antigravity\n";
            // Length includes digits + space + kv.
            let mut len = kv.len() + 2;
            loop {
                let candidate = format!("{len} {kv}");
                if candidate.len() == len {
                    break candidate;
                }
                len = candidate.len();
            }
        };
        append_tar_entry(&mut tar, "PaxHeader", b'x', pax_record.as_bytes());
        append_tar_entry(&mut tar, "placeholder", b'0', b"\x7fELF-antigravity-bin");
        tar.resize(tar.len() + TAR_BLOCK_SIZE * 2, 0);

        let gz = gzip_bytes(&tar);
        let extracted = extract_tar_gz_entry(&gz, "antigravity").expect("extract antigravity");
        assert_eq!(extracted, b"\x7fELF-antigravity-bin");
        assert!(extract_tar_gz_entry(&gz, "missing").is_err());
    }

    #[test]
    fn safe_cleanup_retains_active_and_previous_versions_and_skips_unrecognized_dirs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let bin_dir = agy_bin_dir(tmp.path());
        let oldest_dir = bin_dir.join("0.9.0");
        let prev_dir = bin_dir.join("1.5.9");
        let cur_dir = bin_dir.join("1.5.10");
        let user_dir = bin_dir.join("custom-notes");
        let year_dir = bin_dir.join("2026-backup");
        for dir in [&oldest_dir, &prev_dir, &cur_dir, &user_dir, &year_dir] {
            mixdog_fsio::create_dir_all(&Unlaned, dir).unwrap();
        }

        let oldest_bin = release_binary_path(&bin_dir, "0.9.0");
        let prev_bin = release_binary_path(&bin_dir, "1.5.9");
        let cur_bin = release_binary_path(&bin_dir, "1.5.10");
        mixdog_fsio::write(&Unlaned, &oldest_bin, b"oldest").unwrap();
        mixdog_fsio::write(&Unlaned, &prev_bin, b"prev").unwrap();
        mixdog_fsio::write(&Unlaned, &cur_bin, b"cur").unwrap();

        let user_tmp = user_dir.join("keep.tmp");
        mixdog_fsio::write(&Unlaned, &user_tmp, b"user-file").unwrap();
        let stray_top_tmp = bin_dir.join("install.abc.tmp");
        let stray_inner_tmp = cur_dir.join("agy.abc.tmp");
        mixdog_fsio::write(&Unlaned, &stray_top_tmp, b"tmp").unwrap();
        mixdog_fsio::write(&Unlaned, &stray_inner_tmp, b"tmp").unwrap();

        // Corrupt install.json: must NOT delete any version directories, only managed `.tmp` files.
        mixdog_fsio::write(&Unlaned, bin_dir.join("install.json"), b"{not valid json").unwrap();
        let removed_corrupt = cleanup_old_versions(&bin_dir).expect("cleanup with corrupt install.json");
        assert_eq!(removed_corrupt, 2);
        assert!(!mixdog_fsio::exists(&Unlaned, &stray_top_tmp).unwrap());
        assert!(!mixdog_fsio::exists(&Unlaned, &stray_inner_tmp).unwrap());
        assert!(mixdog_fsio::is_dir(&Unlaned, &oldest_dir));
        assert!(mixdog_fsio::is_dir(&Unlaned, &prev_dir));
        assert!(mixdog_fsio::is_dir(&Unlaned, &cur_dir));
        assert!(mixdog_fsio::is_file(&Unlaned, &user_tmp));
        assert!(installed_agy_binary(tmp.path()).is_none());

        // Valid install.json: removes oldest (0.9.0), keeps active (1.5.10) + previous (1.5.9),
        // and never touches unrecognized sibling directories.
        write_install_record_atomic_with_proof(&Unlaned, &bin_dir, &InstallRecord { version: "1.5.10".to_owned(), checked_at: 1_700_000_000_000 }).unwrap();
        let (ver, path) = installed_agy_binary(tmp.path()).expect("installed binary");
        assert_eq!(ver, "1.5.10");
        assert_eq!(path, cur_bin);

        let removed_valid = cleanup_old_versions(&bin_dir).expect("cleanup with valid install.json");
        assert_eq!(removed_valid, 1);
        assert!(!mixdog_fsio::exists(&Unlaned, &oldest_dir).unwrap());
        assert!(mixdog_fsio::is_file(&Unlaned, &prev_bin), "previous active version must be retained");
        assert!(mixdog_fsio::is_file(&Unlaned, &cur_bin), "active version must be retained");
        assert!(mixdog_fsio::is_dir(&Unlaned, &user_dir), "arbitrary sibling dir must never be deleted");
        assert!(mixdog_fsio::is_file(&Unlaned, &user_tmp), "files inside arbitrary sibling dir must remain intact");
        assert!(mixdog_fsio::is_dir(&Unlaned, &year_dir), "non-version dir must never be deleted");
    }

    #[test]
    fn cleanup_retains_explicit_previous_active_version_during_rollback() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let bin_dir = agy_bin_dir(tmp.path());
        for ver in ["1.0.0", "1.5.8", "1.5.9", "1.6.0"] {
            let dir = bin_dir.join(ver);
            mixdog_fsio::create_dir_all(&Unlaned, &dir).unwrap();
            mixdog_fsio::write(&Unlaned, release_binary_path(&bin_dir, ver), ver.as_bytes()).unwrap();
        }
        write_install_record_atomic_with_proof(&Unlaned, &bin_dir, &InstallRecord { version: "1.5.8".to_owned(), checked_at: 1_700_000_000_000 }).unwrap();

        let removed = cleanup_old_versions_with_proof(&Unlaned, &bin_dir, Some("1.5.9")).expect("cleanup rollback");
        assert_eq!(removed, 1);
        assert!(!mixdog_fsio::exists(&Unlaned, bin_dir.join("1.0.0")).unwrap());
        assert!(mixdog_fsio::is_dir(&Unlaned, bin_dir.join("1.5.8")));
        assert!(mixdog_fsio::is_dir(&Unlaned, bin_dir.join("1.5.9")));
        assert!(mixdog_fsio::is_dir(&Unlaned, bin_dir.join("1.6.0")));
    }

    #[tokio::test]
    async fn resolve_agy_binary_with_version_on_lane_returns_installed_version() {
        let tokens = mixdog_rt::testing::tokens();
        let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let tmp = tempfile::tempdir().expect("tempdir");
        let bin_dir = agy_bin_dir(tmp.path());
        let ver_dir = bin_dir.join("1.5.9");
        mixdog_fsio::create_dir_all(&Unlaned, &ver_dir).unwrap();
        let bin_path = release_binary_path(&bin_dir, "1.5.9");
        mixdog_fsio::write(&Unlaned, &bin_path, b"fake-agy").unwrap();
        write_install_record_atomic_with_proof(&Unlaned, &bin_dir, &InstallRecord { version: "1.5.9".to_owned(), checked_at: mixdog_rt::time::now_ms_u64() })
            .unwrap();

        let http = reqwest::Client::new();
        let (resolved, version) = resolve_agy_binary_with_version_on_lane(tmp.path(), &http, io).await.expect("resolve on lane");
        assert_eq!(resolved, bin_path);
        assert_eq!(version.as_deref(), Some("1.5.9"));

        let resolved_only = resolve_agy_binary_on_lane(tmp.path(), &http, io).await.expect("resolve path on lane");
        assert_eq!(resolved_only, bin_path);
    }
}
