use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_rt::{DurabilityIo, LaneToken};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use super::super::catalog::{ensure_disk_space, exact_file};
use super::super::installations::{IN_PROGRESS_PERCENT_CAP, Progress, progress_percent};
use super::is_valid_sha256;

const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(6 * 60 * 60);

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
    /// Too little room to start; the free bytes.
    #[error("[local-provider] {}", mixdog_fsio::space::critical_text(*.0))]
    DiskCritical(u64),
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

pub(super) fn check_asset(asset: &Value) -> Result<(i64, String, String), AssetError> {
    let url = asset["url"].as_str().ok_or(AssetError::InvalidUrl)?;
    let scheme_end = url.find("://").ok_or(AssetError::InvalidUrl)?;
    if url[..scheme_end].to_lowercase() != "https" {
        return Err(AssetError::NotHttps);
    }
    let sha = asset["sha256"].as_str().filter(|s| is_valid_sha256(s)).ok_or(AssetError::NoDigest)?;
    let size = asset["size"].as_i64().filter(|s| *s > 0).ok_or(AssetError::NoSize)?;
    Ok((size, url.to_owned(), sha.to_lowercase()))
}

/// Hashes `path` as one job on the durability lane (the lane its partial files are written on);
/// a cancel ends the wait at once and stops the read at its next 1 MiB block.
pub async fn sha256_file(lane: DurabilityIo, path: &Path, cancel: &CancellationToken) -> Result<String, AssetError> {
    let path = path.to_owned();
    let job_cancel = cancel.clone();
    let hashed = on_durability_lane(lane, cancel, move || sha256_until(&path, || job_cancel.is_cancelled())).await?;
    hashed.ok_or(AssetError::Aborted)
}

/// The SHA-256 of `path`, or `None` once `cancelled` answers true before a 1 MiB block.
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "runs as a durability-lane job")]
fn sha256_until(path: &Path, cancelled: impl Fn() -> bool) -> std::io::Result<Option<String>> {
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        if cancelled() {
            return Ok(None);
        }
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(Some(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()))
}

pub(super) fn sha256_file_blocking(path: &Path) -> std::io::Result<String> {
    sha256_until(path, || false).map(|digest| digest.expect("an uncancellable hash completes"))
}

pub(in crate::local_provider) fn part_path(destination: &Path) -> PathBuf {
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
pub(super) async fn on_durability_lane<T: Send + 'static>(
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
pub(super) async fn settled<T: Send + 'static>(lane: DurabilityIo, work: impl FnOnce() -> std::io::Result<T> + Send + 'static) -> Result<T, AssetError> {
    on_durability_lane(lane, &CancellationToken::new(), work).await
}

#[allow(clippy::disallowed_methods, reason = "the call is a durability-lane job")]
pub(super) async fn create_dir_all(lane: DurabilityIo, path: &Path) -> Result<(), AssetError> {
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

pub(super) fn remove_forced(path: &Path, directory: bool) -> std::io::Result<()> {
    use mixdog_core_base::support::{remove_dir_all_forced, remove_file_forced};
    if directory { remove_dir_all_forced(path) } else { remove_file_forced(path) }.map_err(|failure| failure.error)
}

#[allow(clippy::disallowed_methods, reason = "the call is a durability-lane job")]
pub(super) async fn remove_dir_all(lane: DurabilityIo, path: &Path) -> Result<(), AssetError> {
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
pub(in crate::local_provider) async fn probe<T: Send + 'static>(lane: DurabilityIo, work: impl FnOnce() -> T + Send + 'static) -> Result<T, AssetError> {
    settled(lane, move || Ok(work())).await
}

pub(super) async fn check_disk(lane: DurabilityIo, enabled: bool, dir: &Path, need: i64) -> Result<(), AssetError> {
    if !enabled {
        return Ok(());
    }
    let dir = dir.to_owned();
    probe(lane, move || ensure_disk_space(&dir, need)).await?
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
pub(super) struct Ownership {
    _guard: tokio::sync::OwnedSemaphorePermit,
    _registration: Registration,
}

/// Waits until this caller owns `partial`; a cancel while waiting gives up with `None`.
pub(super) async fn own(partial: &Path, cancel: &CancellationToken) -> Option<Ownership> {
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
pub(super) fn users_of(partial: &Path) -> usize {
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
