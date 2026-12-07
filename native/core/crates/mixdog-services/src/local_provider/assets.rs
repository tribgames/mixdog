use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use mixdog_rt::{DurabilityIo, LaneToken};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use super::catalog::{
    Catalog, RuntimeInstallState, RuntimeSlot, ensure_disk_space, exact_file, file_has_data, is_newer_runtime_version, is_safe_runtime_version,
    partial_asset_bytes, platform_executable_for,
};
pub use super::catalog::{PendingRuntimeDownload, RuntimeAssetSpec, RuntimeReleaseCandidate};
use super::installations::{IN_PROGRESS_PERCENT_CAP, Progress, progress_percent, runtime_progress};
use super::server_process::smoke_check_binary;
use crate::tidy::process::{Processes, RunOptions};

const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(6 * 60 * 60);
const METADATA_FETCH_TIMEOUT: Duration = Duration::from_secs(30);
const METADATA_MAX_BYTES: usize = 2 * 1024 * 1024;
pub const LLAMA_CPP_RELEASES_API_BASE: &str = "https://api.github.com/repos/ggml-org/llama.cpp";
static NEXT_STAGING_ID: AtomicU64 = AtomicU64::new(0);

/// Legacy pre-receipt fallback for `cudart-llama-bin-win-cuda-12.4-x64.zip` (identical across
/// llama.cpp CUDA 12.4 builds including b10621 and b12977), so existing installations never
/// re-download the 391 MB CUDA runtime zip.
const KNOWN_CUDART_WIN_CUDA_12_4_SHA256: &str = "8c79a9b226de4b3cacfd1f83d24f962d0773be79f1e7b75c6af4ded7e32ae1d6";
const KNOWN_CUDART_WIN_CUDA_12_4_FILES: &[(&str, u64, &str)] = &[
    ("cublas64_12.dll", 100_033_536, "e40202fe4223c1cd2d2dce7beec59e1ed61c7801bd827309183be9b50e358f4c"),
    ("cublasLt64_12.dll", 473_551_360, "2a896460bef60ed57ef32b0875812f355a6984e671d638bb632f5e8c1d7a831f"),
    ("cudart64_12.dll", 553_984, "d28e42265da7462162a54da6b7a99ea4fa2caf8139d862bb500db875d0b32dfc"),
];

/// Closed set of runtime update/revert error codes rendered as one short line per code in the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeUpdateErrorCode {
    NoAssetForPlatform,
    HashMismatch,
    ExtractFailed,
    SmokeCheckFailed,
    DownloadFailed,
    Busy,
    NothingToRevert,
}

impl RuntimeUpdateErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoAssetForPlatform => "no_asset_for_platform",
            Self::HashMismatch => "hash_mismatch",
            Self::ExtractFailed => "extract_failed",
            Self::SmokeCheckFailed => "smoke_check_failed",
            Self::DownloadFailed => "download_failed",
            Self::Busy => "busy",
            Self::NothingToRevert => "nothing_to_revert",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeUpdateError {
    pub code: RuntimeUpdateErrorCode,
    pub detail: String,
}

impl RuntimeUpdateError {
    pub fn new(code: RuntimeUpdateErrorCode, detail: impl Into<String>) -> Self {
        Self { code, detail: detail.into() }
    }

    pub fn no_asset(detail: impl Into<String>) -> Self {
        Self::new(RuntimeUpdateErrorCode::NoAssetForPlatform, detail)
    }

    pub fn hash_mismatch(detail: impl Into<String>) -> Self {
        Self::new(RuntimeUpdateErrorCode::HashMismatch, detail)
    }

    pub fn extract_failed(detail: impl Into<String>) -> Self {
        Self::new(RuntimeUpdateErrorCode::ExtractFailed, detail)
    }

    pub fn smoke_failed(detail: impl Into<String>) -> Self {
        Self::new(RuntimeUpdateErrorCode::SmokeCheckFailed, detail)
    }

    pub fn download_failed(detail: impl Into<String>) -> Self {
        Self::new(RuntimeUpdateErrorCode::DownloadFailed, detail)
    }

    pub fn busy(detail: impl Into<String>) -> Self {
        Self::new(RuntimeUpdateErrorCode::Busy, detail)
    }

    pub fn nothing_to_revert(detail: impl Into<String>) -> Self {
        Self::new(RuntimeUpdateErrorCode::NothingToRevert, detail)
    }
}

impl std::fmt::Display for RuntimeUpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[local-provider] {}: {}", self.code.as_str(), self.detail)
    }
}

impl std::error::Error for RuntimeUpdateError {}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ExtractedFileRecord {
    path: String,
    size: u64,
    sha256: String,
}

pub struct StagedRuntime {
    pub staging: PathBuf,
    pub candidate: RuntimeReleaseCandidate,
    pub smoke_output: String,
}

#[derive(Debug, thiserror::Error)]
pub enum AssetError {
    #[error("[local-provider] invalid asset URL")]
    InvalidUrl,
    #[error("[local-provider] asset URL must use HTTPS")]
    NotHttps,
    #[error("[local-provider] asset is missing a valid SHA-256")]
    NoDigest,
    #[error("[local-provider] asset is missing a valid byte size")]
    NoSize,
    #[error("[local-provider] download failed: HTTP {0} ({1})")]
    Http(u16, String),
    #[error("[local-provider] asset redirect must use HTTPS")]
    RedirectNotHttps,
    #[error("[local-provider] download exceeded declared size for {0}")]
    Oversize(String),
    #[error("[local-provider] incomplete download for {0}: {1}/{2}")]
    Incomplete(String, i64, i64),
    #[error("[local-provider] SHA-256 mismatch for {0}")]
    DigestMismatch(String),
    #[error("aborted")]
    Aborted,
    #[error("{0}")]
    Other(String),
}

impl From<std::io::Error> for AssetError {
    fn from(e: std::io::Error) -> Self {
        Self::Other(e.to_string())
    }
}

/// The bytes of one HTTP response.
#[async_trait]
pub trait Body: Send {
    async fn next(&mut self) -> Result<Option<Vec<u8>>, String>;
}

pub struct Fetched {
    pub status: u16,
    /// Size of the body being sent, when the server declared it.
    pub content_length: Option<i64>,
    pub https: bool,
    pub body: Box<dyn Body>,
}

#[async_trait]
pub trait Fetcher: Send + Sync {
    /// GET following redirects, with `Range: bytes=<from>-` when `from > 0`.
    async fn get(&self, url: &str, from: i64) -> Result<Fetched, String>;
}

pub struct ReqwestFetcher(reqwest::Client);

impl Default for ReqwestFetcher {
    fn default() -> Self {
        Self(reqwest::Client::builder().user_agent("mixdog").build().expect("reqwest client builds"))
    }
}

struct ReqwestBody(reqwest::Response);

#[async_trait]
impl Body for ReqwestBody {
    async fn next(&mut self) -> Result<Option<Vec<u8>>, String> {
        self.0.chunk().await.map(|c| c.map(|b| b.to_vec())).map_err(|e| e.to_string())
    }
}

#[async_trait]
impl Fetcher for ReqwestFetcher {
    async fn get(&self, url: &str, from: i64) -> Result<Fetched, String> {
        let mut request = self.0.get(url);
        if url.starts_with("https://api.github.com/") {
            request = request.header("Accept", "application/vnd.github+json");
        }
        if from > 0 {
            request = request.header("Range", format!("bytes={from}-"));
        }
        let response = request.send().await.map_err(|e| e.to_string())?;
        Ok(Fetched {
            status: response.status().as_u16(),
            content_length: response.content_length().map(|n| n as i64),
            https: response.url().scheme() == "https",
            body: Box::new(ReqwestBody(response)),
        })
    }
}

fn check_asset(asset: &Value) -> Result<(i64, String, String), AssetError> {
    let url = asset["url"].as_str().ok_or(AssetError::InvalidUrl)?;
    let scheme_end = url.find("://").ok_or(AssetError::InvalidUrl)?;
    if url[..scheme_end].to_lowercase() != "https" {
        return Err(AssetError::NotHttps);
    }
    let sha = asset["sha256"].as_str().filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())).ok_or(AssetError::NoDigest)?;
    let size = asset["size"].as_i64().filter(|s| *s > 0).ok_or(AssetError::NoSize)?;
    Ok((size, url.to_owned(), sha.to_lowercase()))
}

/// Hashes `path` as one job on the durability lane (the lane its partial files are written on);
/// a cancel ends the wait at once and stops the read at its next 1 MiB block.
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "the file is read inside a durability-lane job")]
pub async fn sha256_file(lane: DurabilityIo, path: &Path, cancel: &CancellationToken) -> Result<String, AssetError> {
    let path = path.to_owned();
    let job_cancel = cancel.clone();
    let hashed = on_durability_lane(lane, cancel, move || {
        use std::io::Read;
        let mut file = fs::File::open(&path)?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 1024 * 1024];
        loop {
            if job_cancel.is_cancelled() {
                return Ok(None);
            }
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(Some(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>()))
    })
    .await?;
    hashed.ok_or(AssetError::Aborted)
}

fn part_path(destination: &Path) -> PathBuf {
    let mut name = destination.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

fn report(on_progress: &Option<Progress>, stage: Option<&str>, received: i64, total: i64, percent: Option<i64>) {
    if let Some(cb) = on_progress {
        let mut m = Map::new();
        if let Some(stage) = stage {
            m.insert("stage".into(), json!(stage));
        }
        m.insert("receivedBytes".into(), json!(received));
        m.insert("totalBytes".into(), json!(total));
        m.insert("percent".into(), json!(percent));
        cb(m);
    }
}

/// Received bytes are written and flushed in batches of this size, one lane job per batch.
const WRITE_BATCH: usize = 1024 * 1024;

pub struct DownloadOptions {
    pub on_progress: Option<Progress>,
    pub cancel: CancellationToken,
    pub force: bool,
    pub timeout: Duration,
    pub check_disk: bool,
    /// The lane the partial file is created, written and fsynced on.
    pub durability: DurabilityIo,
    /// Received bytes collected before each write job.
    pub write_batch: usize,
    /// Runs at the start of every write job, on the lane thread.
    #[cfg(test)]
    pub write_gate: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
}

impl DownloadOptions {
    pub fn new(durability: DurabilityIo) -> Self {
        Self {
            on_progress: None,
            cancel: CancellationToken::new(),
            force: false,
            timeout: DOWNLOAD_TIMEOUT,
            check_disk: true,
            durability,
            write_batch: WRITE_BATCH,
            #[cfg(test)]
            write_gate: None,
        }
    }
}

/// Runs blocking file work on the durability lane and waits for it to settle. Cancelling `cancel`
/// stops a job still waiting for lane room or queued; a job already running is always awaited, so
/// `Aborted` is only returned once nothing of this call is still touching the file.
async fn on_durability_lane<T: Send + 'static>(
    lane: DurabilityIo,
    cancel: &CancellationToken,
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, AssetError> {
    let aborted = |e: &dyn std::fmt::Display| if cancel.is_cancelled() { AssetError::Aborted } else { AssetError::Other(e.to_string()) };
    let job = lane.submit_wait(cancel, move |_| work()).await.map_err(|e| aborted(&e))?;
    let done = job.await.map_err(|e| aborted(&e))?;
    Ok(done?)
}

/// Quick file work that must finish even when the download was cancelled (cleanup, the final
/// rename): it never observes a cancel.
async fn settled<T: Send + 'static>(lane: DurabilityIo, work: impl FnOnce() -> std::io::Result<T> + Send + 'static) -> Result<T, AssetError> {
    on_durability_lane(lane, &CancellationToken::new(), work).await
}

#[allow(clippy::disallowed_methods, reason = "the call is a durability-lane job")]
async fn create_dir_all(lane: DurabilityIo, path: &Path) -> Result<(), AssetError> {
    let path = path.to_owned();
    settled(lane, move || fs::create_dir_all(path)).await
}

/// Length of `path`, 0 when it does not exist.
#[allow(clippy::disallowed_methods, reason = "the call is a durability-lane job")]
async fn file_len(lane: DurabilityIo, path: &Path) -> Result<i64, AssetError> {
    let path = path.to_owned();
    settled(lane, move || Ok(fs::metadata(path).map_or(0, |m| m.len() as i64))).await
}

#[allow(clippy::disallowed_methods, reason = "the call is a durability-lane job")]
async fn remove_file(lane: DurabilityIo, path: &Path) -> Result<(), AssetError> {
    let path = path.to_owned();
    settled(lane, move || remove_forced(&path, false)).await
}

/// `rmSync(path, { force: true })` (`{ recursive: true, force: true }` for a directory), as
/// `asset-installer.mjs` lets it throw: the shared forced removals of `mixdog-core-base`.
fn remove_forced(path: &Path, directory: bool) -> std::io::Result<()> {
    use mixdog_core_base::support::{remove_dir_all_forced, remove_file_forced};
    if directory { remove_dir_all_forced(path) } else { remove_file_forced(path) }.map_err(|failure| failure.error)
}

#[allow(clippy::disallowed_methods, reason = "the call is a durability-lane job")]
async fn remove_dir_all(lane: DurabilityIo, path: &Path) -> Result<(), AssetError> {
    let path = path.to_owned();
    settled(lane, move || remove_forced(&path, true)).await
}

#[allow(clippy::disallowed_methods, reason = "the call is a durability-lane job")]
async fn rename(lane: DurabilityIo, from: &Path, to: &Path) -> Result<(), AssetError> {
    let (from, to) = (from.to_owned(), to.to_owned());
    settled(lane, move || fs::rename(from, to)).await
}

/// Runs any blocking job (a probe, a read, a short write) of the provider on the lane; it never
/// observes a cancel. Every file-system call of the provider's async paths goes through here.
pub(super) async fn probe<T: Send + 'static>(lane: DurabilityIo, work: impl FnOnce() -> T + Send + 'static) -> Result<T, AssetError> {
    settled(lane, move || Ok(work())).await
}

async fn check_disk(lane: DurabilityIo, enabled: bool, dir: &Path, need: i64) -> Result<(), AssetError> {
    if !enabled {
        return Ok(());
    }
    let dir = dir.to_owned();
    probe(lane, move || ensure_disk_space(&dir, need).map_err(AssetError::Other)).await?
}

/// One owner per partial file: a download holds its destination's lock from its first file
/// operation until its last write has settled, so a resume waits for the download it follows.
/// An entry lives while it has a holder or a waiter, so the map holds only active destinations.
struct Owner {
    lock: Arc<tokio::sync::Semaphore>,
    users: usize,
}

fn owners() -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, Owner>> {
    static OWNERS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<PathBuf, Owner>>> = std::sync::OnceLock::new();
    OWNERS.get_or_init(Default::default)
}

/// A waiter's or holder's claim on the registry entry; the last one out removes it.
struct Registration(PathBuf);

impl Drop for Registration {
    fn drop(&mut self) {
        let mut map = owners().lock().unwrap();
        if let Some(owner) = map.get_mut(&self.0) {
            owner.users -= 1;
            if owner.users == 0 {
                map.remove(&self.0);
            }
        }
    }
}

/// Ownership of a destination. The guard is released before the registration, so a waiter that
/// takes over finds the entry still there.
struct Ownership {
    _guard: tokio::sync::OwnedSemaphorePermit,
    _registration: Registration,
}

/// Waits until this caller owns `partial`; a cancel while waiting gives up with `None`.
async fn own(partial: &Path, cancel: &CancellationToken) -> Option<Ownership> {
    let lock = {
        let mut map = owners().lock().unwrap();
        let owner = map.entry(partial.to_owned()).or_insert_with(|| Owner { lock: Arc::new(tokio::sync::Semaphore::new(1)), users: 0 });
        owner.users += 1;
        owner.lock.clone()
    };
    let registration = Registration(partial.to_owned());
    tokio::select! {
        // The semaphore is never closed, so the permit is always granted.
        guard = lock.acquire_owned() => guard.ok().map(|guard| Ownership { _guard: guard, _registration: registration }),
        () = cancel.cancelled() => None,
    }
}

/// How many callers hold or wait for `partial`.
#[cfg(test)]
fn users_of(partial: &Path) -> usize {
    owners().lock().unwrap().get(partial).map_or(0, |o| o.users)
}

enum Existing {
    Complete,
    ResumeFrom(i64),
}

async fn settle_existing(
    options: &DownloadOptions,
    destination: &Path,
    partial: &Path,
    size: i64,
    sha256: &str,
    deadline: &CancellationToken,
) -> Result<Existing, AssetError> {
    let lane = options.durability;
    if !options.force {
        let (path, expected) = (destination.to_owned(), size);
        if probe(lane, move || exact_file(&path, expected)).await? && sha256_file(lane, destination, deadline).await? == sha256 {
            report(&options.on_progress, None, size, size, Some(100));
            return Ok(Existing::Complete);
        }
    }
    let mut received = file_len(lane, partial).await?;
    if received > size {
        remove_file(lane, partial).await?;
        received = 0;
    }
    if received == size {
        if sha256_file(lane, partial, deadline).await? == sha256 {
            rename(lane, partial, destination).await?;
            report(&options.on_progress, None, size, size, Some(100));
            return Ok(Existing::Complete);
        }
        remove_file(lane, partial).await?;
        received = 0;
    }
    Ok(Existing::ResumeFrom(received))
}

/// Downloads `asset` (`url`, `size`, `sha256`, optional `name`) to `destination`.
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "the file calls are durability-lane jobs")]
pub async fn download_verified_asset(fetcher: &dyn Fetcher, asset: &Value, destination: &Path, options: DownloadOptions) -> Result<PathBuf, AssetError> {
    let (size, url, sha256) = check_asset(asset)?;
    let name = asset["name"].as_str().map_or_else(|| destination.display().to_string(), str::to_owned);
    let deadline = options.cancel.child_token();
    {
        let deadline = deadline.clone();
        let timeout = options.timeout;
        tokio::spawn(async move {
            mixdog_rt::time::sleep(timeout).await;
            deadline.cancel();
        });
    }
    if deadline.is_cancelled() {
        return Err(AssetError::Aborted);
    }
    let lane = options.durability;
    let partial = part_path(destination);
    let Some(_owner) = own(&partial, &deadline).await else { return Err(AssetError::Aborted) };
    let dir = destination.parent().expect("destination has a parent");
    create_dir_all(lane, dir).await?;
    let mut received = match settle_existing(&options, destination, &partial, size, &sha256, &deadline).await? {
        Existing::Complete => return Ok(destination.to_owned()),
        Existing::ResumeFrom(received) => received,
    };
    check_disk(lane, options.check_disk, dir, size - received).await?;
    let mut response = tokio::select! {
        r = fetcher.get(&url, received) => r.map_err(AssetError::Other)?,
        _ = deadline.cancelled() => return Err(AssetError::Aborted),
    };
    if !(200..300).contains(&response.status) {
        return Err(AssetError::Http(response.status, url));
    }
    if !response.https {
        return Err(AssetError::RedirectNotHttps);
    }
    let resumed = received > 0 && response.status == 206;
    if received > 0 && !resumed {
        remove_file(lane, &partial).await?;
        received = 0;
        check_disk(lane, options.check_disk, dir, size).await?;
    }
    let opened = {
        let partial = partial.clone();
        on_durability_lane(lane, &deadline, move || fs::OpenOptions::new().create(true).write(true).append(resumed).truncate(!resumed).open(&partial)).await?
    };
    let mut file = Some(opened);
    let mut total = received;
    let mut pending: Vec<u8> = Vec::new();
    // Every exit from the stream settles its last write job before the file is released.
    let streamed: Result<(), AssetError> = async {
        loop {
            let chunk = tokio::select! {
                biased;
                _ = deadline.cancelled() => return Err(AssetError::Aborted),
                c = response.body.next() => c.map_err(AssetError::Other)?,
            };
            let Some(chunk) = chunk else { break };
            total += chunk.len() as i64;
            if total > size {
                return Err(AssetError::Oversize(name.clone()));
            }
            pending.extend_from_slice(&chunk);
            report(&options.on_progress, Some("downloading"), total, size, progress_percent(total, size));
            if pending.len() >= options.write_batch {
                let batch = std::mem::take(&mut pending);
                let mut open = file.take().expect("file is open while streaming");
                #[cfg(test)]
                let gate = options.write_gate.clone();
                file = Some(
                    on_durability_lane(lane, &deadline, move || {
                        #[cfg(test)]
                        if let Some(gate) = gate {
                            gate();
                        }
                        open.write_all(&batch).map(|()| open)
                    })
                    .await?,
                );
            }
        }
        let mut open = file.take().expect("file is open while streaming");
        let last = std::mem::take(&mut pending);
        #[cfg(test)]
        let gate = options.write_gate.clone();
        on_durability_lane(lane, &deadline, move || {
            #[cfg(test)]
            if let Some(gate) = gate {
                gate();
            }
            open.write_all(&last)?;
            open.sync_all()
        })
        .await
    }
    .await;
    if let Some(open) = file.take() {
        let _ = settled(lane, move || {
            drop(open);
            Ok(())
        })
        .await;
    }
    streamed?;
    if total != size {
        return Err(AssetError::Incomplete(name, total, size));
    }
    report(&options.on_progress, Some("verifying"), total, size, Some(IN_PROGRESS_PERCENT_CAP));
    if sha256_file(lane, &partial, &deadline).await? != sha256 {
        remove_file(lane, &partial).await?;
        return Err(AssetError::DigestMismatch(name));
    }
    if deadline.is_cancelled() {
        return Err(AssetError::Aborted);
    }
    rename(lane, &partial, destination).await?;
    report(&options.on_progress, Some("complete"), total, size, Some(100));
    Ok(destination.to_owned())
}

/// Windows builds ship as zips (PowerShell's `Expand-Archive`); the macOS build is a gzipped
/// tarball the system `tar` unpacks.
pub(super) async fn extract_archive(processes: &Processes, archive: &Path, destination: &Path, cancel: &CancellationToken) -> Result<(), AssetError> {
    if cancel.is_cancelled() {
        return Err(AssetError::Aborted);
    }
    // The manager starts a child with exactly the environment it is given.
    let mut env: HashMap<String, String> = std::env::vars().collect();
    let (program, args) = if archive.extension().is_some_and(|e| e == "zip") {
        env.insert("MIXDOG_LOCAL_ARCHIVE".into(), archive.to_string_lossy().into_owned());
        env.insert("MIXDOG_LOCAL_DESTINATION".into(), destination.to_string_lossy().into_owned());
        (
            "powershell",
            [
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$ErrorActionPreference = 'Stop'; Expand-Archive -LiteralPath $env:MIXDOG_LOCAL_ARCHIVE -DestinationPath $env:MIXDOG_LOCAL_DESTINATION -Force",
            ]
            .map(str::to_owned)
            .to_vec(),
        )
    } else {
        ("tar", vec!["-xzf".to_owned(), archive.to_string_lossy().into_owned(), "-C".to_owned(), destination.to_string_lossy().into_owned()])
    };
    let mut options = RunOptions::new(destination);
    options.env = Some(&env);
    options.cancel = Some(cancel);
    options.timeout = Duration::ZERO;
    let output = processes.run(program, &args, options).await;
    if cancel.is_cancelled() {
        return Err(AssetError::Aborted);
    }
    if output.code == 0 {
        return Ok(());
    }
    if output.code == -1 && !output.error.is_empty() {
        return Err(AssetError::Other(format!("[local-provider] runtime extraction failed: {}", output.error)));
    }
    let tail = log_tail(&output.combined);
    Err(AssetError::Other(format!(
        "[local-provider] runtime extraction failed: {}",
        if tail.is_empty() { format!("status {}", output.code) } else { tail.to_owned() }
    )))
}

/// `log.slice(-16384)`: the last 16384 UTF-16 units; a pair cut in half is dropped whole.
fn log_tail(log: &str) -> &str {
    let (mut units, mut from) = (0, log.len());
    for (at, c) in log.char_indices().rev() {
        units += c.len_utf16();
        if units > 16_384 {
            break;
        }
        from = at;
    }
    &log[from..]
}

pub(super) const RUNTIME_RECEIPT: &str = ".mixdog-runtime-verification.json";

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
pub(super) enum RuntimeVerification {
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
pub(super) async fn verify_runtime_receipt(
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
async fn verified_runtime(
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
async fn record_runtime_verification_with_assets(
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
async fn record_runtime_verification(
    lane: DurabilityIo,
    staging: &Path,
    entry: &Value,
    version: &str,
    executable: &str,
    cancel: &CancellationToken,
) -> Result<(), AssetError> {
    record_runtime_verification_with_assets(lane, staging, entry, version, executable, &HashMap::new(), cancel).await
}

fn is_valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_https_url(url: &str) -> bool {
    url.find("://").is_some_and(|i| url[..i].eq_ignore_ascii_case("https"))
}

fn is_safe_relative_path(rel: &str) -> bool {
    let path = Path::new(rel);
    !rel.is_empty() && !path.is_absolute() && path.components().all(|c| matches!(c, Component::Normal(_)))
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

#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "runs as a durability-lane job")]
fn sha256_file_blocking(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn installed_runtime_dirs_blocking(runtime_root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(runtime_root) else { return Vec::new() };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| e.file_name().to_str().is_some_and(is_safe_runtime_version))
        .map(|e| e.path())
        .collect();
    dirs.sort();
    dirs
}

/// Finds a sibling installed runtime directory that already contains every extracted file of
/// `asset_sha256`. When `verify_hashes` is false, checks only file existence and exact byte size
/// (fast path for update checks); when true, cryptographically verifies every file's SHA-256.
#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn find_reusable_asset_blocking(runtime_root: &Path, asset_sha256: &str, verify_hashes: bool) -> Option<(PathBuf, Vec<ExtractedFileRecord>)> {
    let sha = asset_sha256.to_lowercase();
    for dir in installed_runtime_dirs_blocking(runtime_root) {
        if let Ok(bytes) = fs::read(dir.join(RUNTIME_RECEIPT))
            && let Ok(receipt) = serde_json::from_slice::<Value>(&bytes)
            && let Some(records_val) = receipt.pointer(&format!("/extractedAssets/{sha}"))
            && let Ok(records) = serde_json::from_value::<Vec<ExtractedFileRecord>>(records_val.clone())
            && !records.is_empty()
        {
            let all_ok = records.iter().all(|rec| {
                if !is_safe_relative_path(&rec.path) || !is_valid_sha256(&rec.sha256) {
                    return false;
                }
                let path = dir.join(&rec.path);
                let Ok(meta) = fs::metadata(&path) else { return false };
                if !meta.is_file() || meta.len() != rec.size {
                    return false;
                }
                if !verify_hashes {
                    return true;
                }
                sha256_file_blocking(&path).is_ok_and(|h| h == rec.sha256.to_lowercase())
            });
            if all_ok {
                return Some((dir, records));
            }
        }
        if sha == KNOWN_CUDART_WIN_CUDA_12_4_SHA256 {
            let mut records = Vec::with_capacity(KNOWN_CUDART_WIN_CUDA_12_4_FILES.len());
            let mut all_ok = true;
            for (name, size, expected_sha) in KNOWN_CUDART_WIN_CUDA_12_4_FILES {
                let path = dir.join(name);
                let Ok(meta) = fs::metadata(&path) else {
                    all_ok = false;
                    break;
                };
                if !meta.is_file() || meta.len() != *size {
                    all_ok = false;
                    break;
                }
                if verify_hashes && !sha256_file_blocking(&path).is_ok_and(|h| h == *expected_sha) {
                    all_ok = false;
                    break;
                }
                records.push(ExtractedFileRecord { path: (*name).to_owned(), size: *size, sha256: (*expected_sha).to_owned() });
            }
            if all_ok {
                return Some((dir, records));
            }
        }
    }
    None
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn copy_or_hardlink_reused_files_blocking(source_dir: &Path, staging: &Path, records: &[ExtractedFileRecord]) -> std::io::Result<()> {
    for rec in records {
        let src = source_dir.join(&rec.path);
        let dst = staging.join(&rec.path);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        if dst.exists() {
            let _ = fs::remove_file(&dst);
        }
        if fs::hard_link(&src, &dst).is_err() {
            fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn snapshot_dir_files_blocking(root: &Path) -> HashMap<String, (u64, Option<std::time::SystemTime>)> {
    let mut out = HashMap::new();
    for entry in walkdir::WalkDir::new(root).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else { continue };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if let Ok(meta) = entry.metadata() {
            out.insert(rel_str, (meta.len(), meta.modified().ok()));
        }
    }
    out
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn record_extracted_diff_blocking(root: &Path, before: &HashMap<String, (u64, Option<std::time::SystemTime>)>) -> std::io::Result<Vec<ExtractedFileRecord>> {
    let mut records = Vec::new();
    for entry in walkdir::WalkDir::new(root).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else { continue };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if rel_str == RUNTIME_RECEIPT {
            continue;
        }
        let meta = entry.metadata()?;
        let sig = (meta.len(), meta.modified().ok());
        if before.get(&rel_str) != Some(&sig) {
            let sha256 = sha256_file_blocking(entry.path())?;
            records.push(ExtractedFileRecord { path: rel_str, size: meta.len(), sha256 });
        }
    }
    records.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(records)
}

/// Resolves the current stable llama.cpp build from GitHub (`ggml-org/llama.cpp` `/releases/latest`
/// -> `nightly-tag.txt` -> `/releases/tags/{tag}`) for `platform_key`.
pub async fn check_stable_runtime_release(
    catalog: &Arc<Catalog>,
    fetcher: &dyn Fetcher,
    platform_key: &str,
    cancel: &CancellationToken,
) -> Result<RuntimeReleaseCandidate, RuntimeUpdateError> {
    check_stable_runtime_release_from(LLAMA_CPP_RELEASES_API_BASE, catalog, fetcher, platform_key, cancel).await
}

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

    let (build_tag, build_release_json, release_label) = if let Some(nightly_url) = latest_json["assets"]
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
        (tag, tag_json, Some(release_tag))
    } else {
        if !is_safe_runtime_version(&release_tag) {
            return Err(RuntimeUpdateError::download_failed(format!("latest release has an invalid tag: '{release_tag}'")));
        }
        (release_tag.clone(), latest_json, Some(release_tag))
    };

    let (backend, executable, expected_names) =
        platform_release_assets(platform_key, &build_tag).ok_or_else(|| RuntimeUpdateError::no_asset("unsupported host platform"))?;
    let mut assets = Vec::with_capacity(expected_names.len());
    for name in expected_names {
        assets.push(parse_release_asset(&build_release_json, &name)?);
    }
    let total_bytes: i64 = assets.iter().map(|a| a.size).sum();
    let runtime_root = catalog.runtime_root();
    let check_assets = assets.clone();
    let reused_assets = probe(catalog.lane(), move || {
        check_assets.iter().filter(|a| find_reusable_asset_blocking(&runtime_root, &a.sha256, false).is_some()).map(|a| a.name.clone()).collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    let download_bytes: i64 = assets.iter().filter(|a| !reused_assets.contains(&a.name)).map(|a| a.size).sum();
    Ok(RuntimeReleaseCandidate {
        version: build_tag,
        release: release_label,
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
    let total_bytes: i64 = assets.iter().map(|a| a.size).sum();
    let runtime_root = catalog.runtime_root();
    let check_assets = assets.clone();
    let reused_assets = probe(catalog.lane(), move || {
        check_assets.iter().filter(|a| find_reusable_asset_blocking(&runtime_root, &a.sha256, false).is_some()).map(|a| a.name.clone()).collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    let download_bytes: i64 = assets.iter().filter(|a| !reused_assets.contains(&a.name)).map(|a| a.size).sum();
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

fn map_download_error(error: AssetError) -> RuntimeUpdateError {
    match error {
        AssetError::DigestMismatch(name) => RuntimeUpdateError::hash_mismatch(format!("SHA-256 mismatch for {name}")),
        other => RuntimeUpdateError::download_failed(other.to_string()),
    }
}

pub struct StageRuntimeOpts<'a> {
    pub job_kind: &'a str,
    pub check_disk_space: bool,
    pub progress: Progress,
    pub cancel: CancellationToken,
}

/// Downloads missing assets, reuses verified local assets (such as an identical `cudart` zip),
/// extracts into a fresh staging directory beside the current runtime, runs `llama-server --version`
/// as a model-free smoke check, and writes the verification receipt. Never switches the active runtime.
pub async fn stage_and_verify_runtime(
    catalog: &Arc<Catalog>,
    fetcher: &dyn Fetcher,
    processes: &Processes,
    candidate: &RuntimeReleaseCandidate,
    opts: StageRuntimeOpts<'_>,
) -> Result<StagedRuntime, RuntimeUpdateError> {
    let StageRuntimeOpts { job_kind, check_disk_space, progress, cancel } = opts;
    let durability = processes.durability();
    if cancel.is_cancelled() {
        return Err(RuntimeUpdateError::download_failed("aborted"));
    }
    if !is_safe_runtime_version(&candidate.version) || candidate.assets.is_empty() || candidate.executable.is_empty() {
        return Err(RuntimeUpdateError::no_asset("runtime candidate has no valid platform assets"));
    }
    let total_bytes = candidate.total_bytes.max(1);
    let required_bytes = candidate.download_bytes.max(0);
    if check_disk_space {
        check_disk(durability, true, &catalog.runtime_root(), required_bytes).await.map_err(|e| RuntimeUpdateError::download_failed(e.to_string()))?;
    }
    let staging = catalog.runtime_root().join(format!(".staging-{}-{}", std::process::id(), NEXT_STAGING_ID.fetch_add(1, Ordering::Relaxed)));
    let downloads = catalog.runtime_root().join(".downloads");
    remove_dir_all(durability, &staging).await.map_err(|e| RuntimeUpdateError::download_failed(e.to_string()))?;
    create_dir_all(durability, &staging).await.map_err(|e| RuntimeUpdateError::download_failed(e.to_string()))?;
    {
        let pending = PendingRuntimeDownload { kind: job_kind.to_owned(), candidate: candidate.clone() };
        let catalog_write = catalog.clone();
        let _ = probe(durability, move || catalog_write.write_pending_runtime_download_blocking(&pending)).await;
    }
    let entry = candidate.manifest_entry();
    let result: Result<StagedRuntime, RuntimeUpdateError> = async {
        let mut completed = 0i64;
        let mut extracted_assets: HashMap<String, Vec<ExtractedFileRecord>> = HashMap::new();
        for asset in &candidate.assets {
            if cancel.is_cancelled() {
                return Err(RuntimeUpdateError::download_failed("aborted"));
            }
            let runtime_root = catalog.runtime_root();
            let sha = asset.sha256.clone();
            let staging_for_reuse = staging.clone();
            let reused = on_durability_lane(durability, &cancel, move || {
                let Some((source_dir, records)) = find_reusable_asset_blocking(&runtime_root, &sha, true) else {
                    return Ok(None);
                };
                copy_or_hardlink_reused_files_blocking(&source_dir, &staging_for_reuse, &records)?;
                Ok(Some(records))
            })
            .await
            .map_err(|e| match e {
                AssetError::Aborted => RuntimeUpdateError::download_failed("aborted"),
                other => RuntimeUpdateError::extract_failed(other.to_string()),
            })?;
            if let Some(records) = reused {
                let after = completed + asset.size;
                progress(runtime_progress("reusing", Some(after), Some(total_bytes), progress_percent(after, total_bytes)));
                extracted_assets.insert(asset.sha256.clone(), records);
                completed = after;
                continue;
            }
            let archive = downloads.join(&asset.name);
            let (done, progress_cb) = (completed, progress.clone());
            let on_progress: Progress = std::sync::Arc::new(move |p: Map<String, Value>| {
                let got = done + p.get("receivedBytes").and_then(Value::as_i64).unwrap_or(0);
                let stage = p.get("stage").and_then(Value::as_str).unwrap_or("downloading");
                progress_cb(runtime_progress(stage, Some(got), Some(total_bytes), progress_percent(got, total_bytes)));
            });
            download_verified_asset(
                fetcher,
                &asset.to_json(),
                &archive,
                DownloadOptions { on_progress: Some(on_progress), cancel: cancel.clone(), check_disk: check_disk_space, ..DownloadOptions::new(durability) },
            )
            .await
            .map_err(map_download_error)?;
            let after = completed + asset.size;
            progress(runtime_progress("extracting", Some(after), Some(total_bytes), progress_percent(after, total_bytes)));
            let before_staging = staging.clone();
            let before = on_durability_lane(durability, &cancel, move || Ok(snapshot_dir_files_blocking(&before_staging))).await.map_err(|e| match e {
                AssetError::Aborted => RuntimeUpdateError::download_failed("aborted"),
                other => RuntimeUpdateError::extract_failed(other.to_string()),
            })?;
            extract_archive(processes, &archive, &staging, &cancel).await.map_err(|e| match e {
                AssetError::Aborted => RuntimeUpdateError::download_failed("aborted"),
                other => RuntimeUpdateError::extract_failed(other.to_string()),
            })?;
            let after_staging = staging.clone();
            let diff = on_durability_lane(durability, &cancel, move || record_extracted_diff_blocking(&after_staging, &before)).await.map_err(|e| match e {
                AssetError::Aborted => RuntimeUpdateError::download_failed("aborted"),
                other => RuntimeUpdateError::extract_failed(other.to_string()),
            })?;
            if !diff.is_empty() {
                extracted_assets.insert(asset.sha256.clone(), diff);
            }
            completed = after;
        }
        let server_exe = staging.join(&candidate.executable);
        let check_exe = server_exe.clone();
        let usable = on_durability_lane(durability, &cancel, move || Ok(file_has_data(&check_exe))).await.map_err(|e| match e {
            AssetError::Aborted => RuntimeUpdateError::download_failed("aborted"),
            other => RuntimeUpdateError::extract_failed(other.to_string()),
        })?;
        if !usable {
            return Err(RuntimeUpdateError::extract_failed(format!("runtime archive did not produce a usable {}", candidate.executable)));
        }
        progress(runtime_progress("verifying", Some(total_bytes), Some(total_bytes), Some(IN_PROGRESS_PERCENT_CAP)));
        let smoke_output = smoke_check_binary(processes, &server_exe, &staging, &cancel)
            .await
            .map_err(|e| if cancel.is_cancelled() { RuntimeUpdateError::download_failed("aborted") } else { RuntimeUpdateError::smoke_failed(e) })?;
        record_runtime_verification_with_assets(durability, &staging, &entry, &candidate.version, &candidate.executable, &extracted_assets, &cancel)
            .await
            .map_err(map_download_error)?;
        if cancel.is_cancelled() {
            return Err(RuntimeUpdateError::download_failed("aborted"));
        }
        Ok(StagedRuntime { staging: staging.clone(), candidate: candidate.clone(), smoke_output })
    }
    .await;
    if let Err(ref err) = result {
        let _ = remove_dir_all(durability, &staging).await;
        if err.detail != "aborted" {
            let catalog_clear = catalog.clone();
            let _ = probe(durability, move || catalog_clear.clear_pending_runtime_download_blocking()).await;
        }
    }
    result
}

pub async fn cleanup_staged_runtime(durability: DurabilityIo, staging: &Path) {
    let _ = remove_dir_all(durability, staging).await;
}

/// Switches a verified staged runtime into `runtime/<version>`, updates `runtime/state.json`
/// keeping the previous runtime, and prunes any older runtimes so at most two remain on disk.
/// Caller MUST hold the exclusive idle switch guard and have stopped `ServerProcess`.
#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
pub async fn commit_staged_runtime_on_disk(
    catalog: &Arc<Catalog>,
    staged: StagedRuntime,
    mark_applied_pin: Option<String>,
) -> Result<RuntimeInstallState, RuntimeUpdateError> {
    let lane = catalog.lane();
    let catalog = catalog.clone();
    let staging = staged.staging;
    let candidate = staged.candidate;
    settled(lane, move || {
        let raw_prev_state = catalog.read_raw_runtime_state_blocking();
        let can_prune = catalog.raw_state_allows_pruning(raw_prev_state.as_ref());
        let prev_state = catalog.read_runtime_state_blocking(&candidate.platform_key);
        let target = catalog.runtime_dir_for(&candidate.version);
        let backup =
            catalog.runtime_root().join(format!(".replacing-{}-{}-{}", candidate.version, std::process::id(), NEXT_STAGING_ID.fetch_add(1, Ordering::Relaxed)));
        let had_target = target.exists();
        if had_target && let Err(error) = fs::rename(&target, &backup) {
            let _ = remove_forced(&staging, true);
            return Err(error);
        }
        if let Err(error) = fs::rename(&staging, &target) {
            if had_target {
                let _ = fs::rename(&backup, &target);
            }
            let _ = remove_forced(&staging, true);
            return Err(error);
        }
        let same_version = prev_state.active.as_ref().is_some_and(|a| a.version == candidate.version);
        let new_active = RuntimeSlot { version: candidate.version.clone(), release: candidate.release.clone(), executable: candidate.executable.clone() };
        let new_previous = if same_version { prev_state.previous } else { prev_state.active };
        let manifest_pin = catalog.runtime_version();
        let applied_pin = if let Some(pin) = mark_applied_pin {
            Some(pin)
        } else if !manifest_pin.is_empty() && (candidate.version == manifest_pin || is_newer_runtime_version(&candidate.version, manifest_pin)) {
            Some(manifest_pin.to_owned())
        } else {
            prev_state.applied_pin
        };
        let new_state = RuntimeInstallState { schema: 1, active: Some(new_active), previous: new_previous, applied_pin };
        if let Err(error) = catalog.write_runtime_state_blocking(&new_state) {
            // Roll back target replacement if state persistence failed.
            let _ = remove_forced(&target, true);
            if had_target {
                let _ = fs::rename(&backup, &target);
            }
            return Err(error);
        }
        if had_target {
            let _ = remove_forced(&backup, true);
        }
        if can_prune {
            let keep: HashSet<&str> = new_state.active.as_ref().into_iter().chain(new_state.previous.as_ref()).map(|s| s.version.as_str()).collect();
            for dir in installed_runtime_dirs_blocking(&catalog.runtime_root()) {
                if let Some(name) = dir.file_name().and_then(|n| n.to_str())
                    && !keep.contains(name)
                {
                    let _ = remove_forced(&dir, true);
                }
            }
        }
        let _ = remove_forced(&catalog.runtime_root().join(".downloads"), true);
        Ok(new_state)
    })
    .await
    .map_err(|e| RuntimeUpdateError::download_failed(format!("could not switch runtime directory: {e}")))
}

/// Downloads one model after checking the runtime and GPU memory.
pub async fn install_model(
    catalog: &Arc<Catalog>,
    fetcher: &dyn Fetcher,
    durability: DurabilityIo,
    entry: &Value,
    progress: Progress,
    cancel: CancellationToken,
) -> Result<Value, AssetError> {
    let hardware = catalog.hardware.detect(true).await;
    if cancel.is_cancelled() {
        return Err(AssetError::Aborted);
    }
    if catalog.status(None).await?["runtime"]["installed"] != true {
        return Err(AssetError::Other("[local-provider] install the Local Provider runtime first".into()));
    }
    let minimum = entry["minimumVramBytes"].as_i64().unwrap_or(0);
    if !hardware.supported || hardware.gpus.first().map_or(0, |g| g.memory_bytes) < minimum {
        return Err(AssetError::Other(format!("[local-provider] {} requires at least {minimum} bytes of GPU memory", entry["name"].as_str().unwrap_or(""))));
    }
    let id = entry["id"].clone();
    let on_progress: Progress = std::sync::Arc::new(move |mut p| {
        p.insert("phase".into(), json!("model"));
        p.insert("modelId".into(), id.clone());
        progress(p);
    });
    download_verified_asset(
        fetcher,
        entry,
        &catalog.model_path(entry),
        DownloadOptions { on_progress: Some(on_progress), cancel, ..DownloadOptions::new(durability) },
    )
    .await?;
    catalog.status(None).await
}

fn paused_entry(phase: &str, model_id: Option<&str>, kind: Option<&str>, received: i64, total: Option<i64>) -> Value {
    let mut map = Map::from_iter([
        ("phase".to_owned(), json!(phase)),
        ("modelId".into(), json!(model_id)),
        ("state".into(), json!("paused")),
        ("stage".into(), json!("paused")),
        ("receivedBytes".into(), json!(received)),
        ("totalBytes".into(), json!(total)),
        ("percent".into(), json!(total.and_then(|t| progress_percent(received, t)))),
    ]);
    if let Some(k) = kind {
        map.insert("kind".into(), json!(k));
    }
    Value::Object(map)
}

/// Live installations plus the paused ones the partial files on disk prove after a restart.
pub async fn resumable_installations(catalog: &Arc<Catalog>, platform_key: &str, status: &Value, live: Vec<Value>) -> Result<Vec<Value>, AssetError> {
    let (job_catalog, job_key, job_status) = (catalog.clone(), platform_key.to_owned(), status.clone());
    probe(catalog.lane(), move || resumable_blocking(&job_catalog, &job_key, &job_status, live)).await
}

fn resumable_blocking(catalog: &Catalog, platform_key: &str, status: &Value, live: Vec<Value>) -> Vec<Value> {
    let mut entries = live;
    for model in status["models"].as_array().into_iter().flatten() {
        let size = model["sizeBytes"].as_i64().unwrap_or(0);
        let received = size - model["remainingDownloadBytes"].as_i64().unwrap_or(0);
        if model["installed"] == true || received <= 0 || entries.iter().any(|e| e["phase"] == "model" && e["modelId"] == model["id"]) {
            continue;
        }
        entries.push(paused_entry("model", model["id"].as_str(), None, received, (size > 0).then_some(size)));
    }
    if !entries.iter().any(|e| e["phase"] == "runtime") {
        let active_version = (status["runtime"]["installed"] == true).then(|| status["runtime"]["version"].as_str()).flatten();
        if let Some(pending) = catalog.read_pending_runtime_download_blocking()
            && active_version != Some(pending.candidate.version.as_str())
        {
            let received: i64 = pending
                .candidate
                .assets
                .iter()
                .filter(|a| !pending.candidate.reused_assets.iter().any(|r| r == &a.name))
                .map(|a| {
                    let path = catalog.runtime_root().join(".downloads").join(&a.name);
                    if exact_file(&path, a.size) { a.size } else { partial_asset_bytes(&path, a.size) }
                })
                .sum();
            if received > 0 {
                let total = (pending.candidate.download_bytes > 0).then(|| pending.candidate.download_bytes.max(received));
                entries.push(paused_entry("runtime", None, Some(&pending.kind), received, total));
                return entries;
            }
        }
        if status["runtime"]["installed"] != true {
            let assets = catalog.runtime_platform_entry(platform_key).and_then(|e| e["assets"].as_array().cloned()).unwrap_or_default();
            let received: i64 = assets
                .iter()
                .map(|a| {
                    let path = catalog.runtime_root().join(".downloads").join(a["name"].as_str().unwrap_or(""));
                    let size = a["size"].as_i64().unwrap_or(0);
                    if exact_file(&path, size) { size } else { partial_asset_bytes(&path, size) }
                })
                .sum();
            if received > 0 {
                let total = status["runtime"]["downloadBytes"].as_i64().filter(|&b| b > 0);
                entries.push(paused_entry("runtime", None, Some("pinned_install"), received, total));
            }
        }
    }
    entries
}

#[derive(Debug, thiserror::Error)]
pub enum DiscardError {
    #[error("[local-provider] stop the installation before discarding it")]
    Active,
    #[error("[local-provider] unknown model")]
    UnknownModel,
    #[error("phase must be runtime, model, verify or repair.")]
    BadPhase,
    #[error("[local-provider] {0}")]
    Lane(String),
}

/// Drops a paused or failed installation's downloads. Installed weights and runtimes are
/// untouched; a failed verification only forgets its row (the caller forgets the row).
pub async fn discard_downloads(catalog: &Arc<Catalog>, phase: &str, model_id: Option<&str>) -> Result<(), DiscardError> {
    let (job_catalog, phase, model_id) = (catalog.clone(), phase.to_owned(), model_id.map(str::to_owned));
    probe(catalog.lane(), move || discard_blocking(&job_catalog, &phase, model_id.as_deref())).await.map_err(|e| DiscardError::Lane(e.to_string()))?
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn discard_blocking(catalog: &Catalog, phase: &str, model_id: Option<&str>) -> Result<(), DiscardError> {
    match phase {
        "runtime" => {
            remove_forced(&catalog.runtime_root().join(".downloads"), true).map_err(|e| DiscardError::Lane(e.to_string()))?;
        }
        "model" | "repair" => {
            let entry = model_id.and_then(|id| catalog.model_entry(id)).ok_or(DiscardError::UnknownModel)?;
            remove_forced(&part_path(&catalog.model_path(&entry)), false).map_err(|e| DiscardError::Lane(e.to_string()))?;
        }
        "verify" => {}
        _ => return Err(DiscardError::BadPhase),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    struct Chunks(Vec<Vec<u8>>);

    #[async_trait]
    impl Body for Chunks {
        async fn next(&mut self) -> Result<Option<Vec<u8>>, String> {
            Ok(if self.0.is_empty() { None } else { Some(self.0.remove(0)) })
        }
    }

    struct Fake {
        content: Vec<u8>,
        status: u16,
        https: bool,
        requested_from: Mutex<Vec<i64>>,
    }

    #[async_trait]
    impl Fetcher for Fake {
        async fn get(&self, _: &str, from: i64) -> Result<Fetched, String> {
            self.requested_from.lock().unwrap().push(from);
            let (status, body) =
                if from > 0 && self.status == 200 { (206, self.content[from as usize..].to_vec()) } else { (self.status, self.content.clone()) };
            Ok(Fetched {
                status,
                content_length: Some(body.len() as i64),
                https: self.https,
                body: Box::new(Chunks(body.chunks(4).map(<[u8]>::to_vec).collect())),
            })
        }
    }

    fn digest(bytes: &[u8]) -> String {
        Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }

    fn asset(content: &[u8]) -> Value {
        json!({"name": "a.bin", "url": "https://example.test/a.bin", "size": content.len(), "sha256": digest(content)})
    }

    fn fake(content: &[u8]) -> Fake {
        Fake { content: content.to_vec(), status: 200, https: true, requested_from: Mutex::default() }
    }

    fn opts() -> DownloadOptions {
        DownloadOptions { check_disk: false, ..DownloadOptions::new(mixdog_rt::testing::tokens().durability_io) }
    }

    #[tokio::test]
    async fn runtime_reuse_requires_current_archive_evidence_and_intact_executable() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let lane = mixdog_rt::testing::tokens().durability_io;
        let cancel = CancellationToken::new();
        let executable = "llama-server";
        let entry = json!({
            "key": "fixture",
            "executable": executable,
            "assets": [{"name": "runtime.zip", "sha256": digest(b"original archive")}],
        });
        let server = dir.join(executable);
        fs::write(&server, b"verified binary").unwrap();
        assert!(!verified_runtime(lane, dir, "fixture", "v1", executable, Some(&entry["assets"]), &cancel).await.unwrap());
        record_runtime_verification(lane, dir, &entry, "v1", executable, &cancel).await.unwrap();
        assert!(verified_runtime(lane, dir, "fixture", "v1", executable, Some(&entry["assets"]), &cancel).await.unwrap());
        let mut updated = entry.clone();
        updated["assets"][0]["sha256"] = json!(digest(b"different archive"));
        assert!(!verified_runtime(lane, dir, "fixture", "v1", executable, Some(&updated["assets"]), &cancel).await.unwrap());
        fs::write(&server, b"modified binary").unwrap();
        assert!(!verified_runtime(lane, dir, "fixture", "v1", executable, Some(&entry["assets"]), &cancel).await.unwrap());
    }

    /// The test backend runs lane jobs inline, so which thread wrote cannot be observed here; what
    /// is checked is that the lane path honours cancellation and carries a multi-batch download.
    #[tokio::test(flavor = "current_thread")]
    async fn partial_file_io_goes_through_the_lane_with_cancellation_and_batches() {
        let dir = tempfile::tempdir().unwrap();
        let lane = mixdog_rt::testing::tokens().durability_io;
        assert_eq!(on_durability_lane(lane, &CancellationToken::new(), || Ok(7)).await.unwrap(), 7);
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(matches!(on_durability_lane(lane, &cancelled, || Ok(())).await, Err(AssetError::Aborted)));
        // A body spanning many write batches is written through the lane and verified.
        let content = vec![7u8; 100];
        let dest = dir.path().join("big.bin");
        download_verified_asset(&fake(&content), &asset(&content), &dest, DownloadOptions { write_batch: 8, ..opts() }).await.unwrap();
        assert_eq!(fs::read(&dest).unwrap(), content);
    }

    /// A resume must not touch the partial file while the download it follows still has a write in
    /// flight, and must then continue from every byte that write put down. The first download is
    /// paused (cancelled) while its first write job is held on the gate.
    #[test]
    fn a_resume_waits_for_the_paused_download_to_settle_its_write() {
        use std::sync::mpsc;
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.bin");
        let content = b"hello world!";
        let (first, second) = (fake(content), fake(content));
        let pause = CancellationToken::new();
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Mutex::new(release_rx);
        // The gate also opens when the sender is dropped, so a failing assertion cannot leave the
        // write job blocked.
        let gate: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            entered_tx.send(()).ok();
            release_rx.lock().unwrap().recv().ok();
        });
        let run = |fetcher: &Fake, options: DownloadOptions| {
            tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(download_verified_asset(
                fetcher,
                &asset(content),
                &dest,
                options,
            ))
        };
        let partial = part_path(&dest);
        std::thread::scope(|scope| {
            let release = release_tx;
            let paused = scope.spawn(|| run(&first, DownloadOptions { write_batch: 4, cancel: pause.clone(), write_gate: Some(gate), ..opts() }));
            entered_rx.recv().unwrap();
            pause.cancel();
            let resumed = scope.spawn(|| run(&second, opts()));
            // The resume has reached the destination's lock when it is registered next to the holder.
            while users_of(&partial) < 2 {
                std::thread::yield_now();
            }
            assert!(second.requested_from.lock().unwrap().is_empty(), "the resume started while the paused download still owned the file");
            drop(release);
            assert!(matches!(paused.join().unwrap(), Err(AssetError::Aborted)));
            resumed.join().unwrap().unwrap();
        });
        assert_eq!(*second.requested_from.lock().unwrap(), vec![4], "the resume continues after the settled write");
        assert_eq!(fs::read(&dest).unwrap(), content);
        assert!(!part_path(&dest).exists());
        assert_eq!(users_of(&partial), 0, "the registry keeps no entry for a finished destination");
    }

    #[tokio::test]
    async fn the_owner_registry_holds_only_active_destinations() {
        let dir = tempfile::tempdir().unwrap();
        let content = b"hello world!";
        // A completed download, a failed one (wrong digest) and one cancelled while waiting.
        let done = dir.path().join("done.bin");
        download_verified_asset(&fake(content), &asset(content), &done, opts()).await.unwrap();
        assert_eq!(users_of(&part_path(&done)), 0);
        let bad = dir.path().join("bad.bin");
        let mut wrong = asset(content);
        wrong["sha256"] = json!(digest(b"other"));
        assert!(download_verified_asset(&fake(content), &wrong, &bad, opts()).await.is_err());
        assert_eq!(users_of(&part_path(&bad)), 0);
        let held = own(&part_path(&done), &CancellationToken::new()).await.unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(own(&part_path(&done), &cancel).await.is_none());
        assert_eq!(users_of(&part_path(&done)), 1, "the cancelled waiter left");
        drop(held);
        assert_eq!(users_of(&part_path(&done)), 0);
    }

    #[tokio::test]
    async fn a_download_is_verified_then_renamed_and_a_second_call_is_a_no_op() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("sub/a.bin");
        let content = b"hello world!";
        let seen = Arc::new(Mutex::new(Vec::new()));
        let cb: Progress = {
            let seen = seen.clone();
            Arc::new(move |p| seen.lock().unwrap().push(p["percent"].as_i64().unwrap()))
        };
        let f = fake(content);
        download_verified_asset(&f, &asset(content), &dest, DownloadOptions { on_progress: Some(cb), ..opts() }).await.unwrap();
        assert_eq!(fs::read(&dest).unwrap(), content);
        assert!(!part_path(&dest).exists());
        let percents = seen.lock().unwrap().clone();
        assert!(percents.windows(2).all(|w| w[0] <= w[1]) && percents.contains(&99) && *percents.last().unwrap() == 100);
        download_verified_asset(&f, &asset(content), &dest, opts()).await.unwrap();
        assert_eq!(f.requested_from.lock().unwrap().len(), 1, "no second fetch");
    }

    #[tokio::test]
    async fn a_partial_file_resumes_from_its_length_and_a_bad_digest_discards_it() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.bin");
        let content = b"hello world!";
        fs::write(part_path(&dest), &content[..5]).unwrap();
        let f = fake(content);
        download_verified_asset(&f, &asset(content), &dest, opts()).await.unwrap();
        assert_eq!(*f.requested_from.lock().unwrap(), vec![5]);
        assert_eq!(fs::read(&dest).unwrap(), content);
        let dest2 = dir.path().join("b.bin");
        let mut wrong = asset(content);
        wrong["sha256"] = json!(digest(b"other"));
        let err = download_verified_asset(&fake(content), &wrong, &dest2, opts()).await.unwrap_err();
        assert!(matches!(err, AssetError::DigestMismatch(_)));
        assert!(!dest2.exists() && !part_path(&dest2).exists());
    }

    const REFUSED: &[u8] = b"abcd";

    #[tokio::test]
    async fn a_non_https_asset_url_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut http = asset(REFUSED);
        http["url"] = json!("http://example.test/a");
        assert!(matches!(download_verified_asset(&fake(REFUSED), &http, &dir.path().join("a.bin"), opts()).await, Err(AssetError::NotHttps)));
    }

    #[tokio::test]
    async fn an_asset_without_a_size_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut no_size = asset(REFUSED);
        no_size["size"] = json!(0);
        assert!(matches!(download_verified_asset(&fake(REFUSED), &no_size, &dir.path().join("a.bin"), opts()).await, Err(AssetError::NoSize)));
    }

    #[tokio::test]
    async fn a_redirect_off_https_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut redirected = fake(REFUSED);
        redirected.https = false;
        assert!(matches!(download_verified_asset(&redirected, &asset(REFUSED), &dir.path().join("a.bin"), opts()).await, Err(AssetError::RedirectNotHttps)));
    }

    #[tokio::test]
    async fn a_server_error_status_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut server_error = fake(REFUSED);
        server_error.status = 503;
        assert!(matches!(download_verified_asset(&server_error, &asset(REFUSED), &dir.path().join("a.bin"), opts()).await, Err(AssetError::Http(503, _))));
    }

    #[tokio::test]
    async fn a_body_longer_than_declared_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut oversized = asset(REFUSED);
        oversized["size"] = json!(2);
        oversized["sha256"] = json!(digest(&REFUSED[..2]));
        assert!(matches!(download_verified_asset(&fake(REFUSED), &oversized, &dir.path().join("a.bin"), opts()).await, Err(AssetError::Oversize(_))));
    }

    #[tokio::test]
    async fn a_body_shorter_than_declared_stays_resumable() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.bin");
        let short = fake(&REFUSED[..2]);
        assert!(matches!(download_verified_asset(&short, &asset(REFUSED), &dest, opts()).await, Err(AssetError::Incomplete(_, 2, 4))));
        assert!(part_path(&dest).exists());
    }

    #[tokio::test]
    async fn a_cancelled_download_is_aborted() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let cancelled = DownloadOptions { cancel, ..opts() };
        assert!(matches!(download_verified_asset(&fake(REFUSED), &asset(REFUSED), &dir.path().join("a.bin"), cancelled).await, Err(AssetError::Aborted)));
    }

    #[tokio::test]
    async fn partial_files_surface_as_paused_installations_and_can_be_discarded() {
        let dir = tempfile::tempdir().unwrap();
        let c = super::super::catalog::tests::catalog(dir.path());
        let weights = c.model_path(&c.model_entry("qwen3.8-27b-q4-k-m").unwrap());
        fs::create_dir_all(weights.parent().unwrap()).unwrap();
        fs::write(part_path(&weights), vec![1u8; 100]).unwrap();
        let status = c.status(Some("win32-x64-nvidia")).await.unwrap();
        let rows = resumable_installations(&c, "win32-x64-nvidia", &status, vec![]).await.unwrap();
        let row = rows.iter().find(|r| r["phase"] == "model").unwrap();
        assert_eq!((row["state"].clone(), row["receivedBytes"].clone()), (json!("paused"), json!(100)));
        // A live row for the same model suppresses the synthetic one.
        let live = vec![json!({"phase": "model", "modelId": "qwen3.8-27b-q4-k-m", "state": "running"})];
        assert_eq!(resumable_installations(&c, "win32-x64-nvidia", &status, live).await.unwrap().iter().filter(|r| r["phase"] == "model").count(), 1);
        discard_downloads(&c, "model", Some("qwen3.8-27b-q4-k-m")).await.unwrap();
        assert!(!part_path(&weights).exists());
        assert!(matches!(discard_downloads(&c, "model", Some("nope")).await, Err(DiscardError::UnknownModel)));
        assert!(matches!(discard_downloads(&c, "bogus", None).await, Err(DiscardError::BadPhase)));
    }
}
