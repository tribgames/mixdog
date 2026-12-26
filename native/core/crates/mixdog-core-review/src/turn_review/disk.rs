//! The review store's files on the I/O lanes ([`ReviewDisk`]): reads on the interactive lane (those of background work on the
//! maintenance lane), writes and removals on the durability lane, as every other store of the core.
// Every std::fs call here is the body of a lane job.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "blocking file I/O inside lane jobs")]

use std::io::Read;
use std::path::Path;
use std::path::PathBuf;

use async_trait::async_trait;
use mixdog_rt::InLane;
use mixdog_rt::InteractiveIo;
use mixdog_rt::LaneToken;
use mixdog_rt::LaneTokens;
use mixdog_statefile::Opts;
use tokio_util::sync::CancellationToken;

use super::nodepath;
use super::patch::change_path_key;
use super::ports::Appended;
use super::ports::BlockingFs;
use super::ports::BlockingJob;
use super::ports::CurrentFile;
use super::ports::CurrentSymlink;
use super::ports::CurrentText;
use super::ports::FileStamp;
use super::ports::LinkStat;
use super::ports::ReadFs;
use super::ports::ReadJob;
use super::ports::ReviewDisk;

/// Largest recorded file the legacy measure reads (`NET_TEXT_MAX_BYTES`).
const NET_TEXT_MAX_BYTES: u64 = 1024 * 1024;

/// Faults and pauses a test puts in the disk's writes; compiled out of the product.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct Faults {
    /// Runs before every write of a change-record file (`changeWriteHookForTest`), under the file lock.
    pub before_write: std::sync::Mutex<Option<std::sync::Arc<dyn Fn() + Send + Sync>>>,
    /// Appends write one byte less than they are given and report success, as a full disk or a crash does.
    pub short_append: std::sync::atomic::AtomicBool,
    /// The longest a file lock is waited for, whatever the caller asks.
    pub lock_wait_cap: std::sync::Mutex<Option<std::time::Duration>>,
}

#[cfg(test)]
impl Faults {
    fn before_write(&self) {
        let hook = self.before_write.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(hook) = hook {
            hook();
        }
    }
}

pub struct LaneDisk {
    tokens: LaneTokens,
    /// The records are read on the maintenance lane.
    background: bool,
    #[cfg(test)]
    pub(crate) faults: std::sync::Arc<Faults>,
}

impl LaneDisk {
    pub fn new(tokens: LaneTokens) -> Self {
        Self {
            tokens,
            background: false,
            #[cfg(test)]
            faults: Default::default(),
        }
    }

    /// The disk of work nobody waits for: its reads of the records stand behind no request.
    pub fn in_background(tokens: LaneTokens) -> Self {
        Self { background: true, ..Self::new(tokens) }
    }

    async fn interactive<R: Send + 'static>(&self, job: impl FnOnce(&InLane<InteractiveIo>) -> R + Send + 'static) -> std::io::Result<R> {
        let cancel = CancellationToken::new();
        let handle = self.tokens.interactive_io.submit_wait(&cancel, job).await.map_err(std::io::Error::other)?;
        handle.await.map_err(std::io::Error::other)
    }

    async fn records<R: Send + 'static>(&self, job: impl FnOnce() -> R + Send + 'static) -> std::io::Result<R> {
        if !self.background {
            return self.interactive(move |_| job()).await;
        }
        let cancel = CancellationToken::new();
        let handle = self.tokens.maintenance_io.submit_wait(&cancel, move |_| job()).await.map_err(std::io::Error::other)?;
        handle.await.map_err(std::io::Error::other)
    }

    async fn durable<R: Send + 'static>(&self, job: impl FnOnce(&InLane<mixdog_rt::DurabilityIo>) -> R + Send + 'static) -> std::io::Result<R> {
        let cancel = CancellationToken::new();
        let handle = self.tokens.durability_io.submit_wait(&cancel, job).await.map_err(std::io::Error::other)?;
        handle.await.map_err(std::io::Error::other)
    }
}

fn mtime_ms(meta: &std::fs::Metadata) -> f64 {
    meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

/// ctimeMs: the inode change time where the platform has one, else the last write.
fn change_ms(meta: &std::fs::Metadata) -> f64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.ctime() as f64 * 1000.0 + meta.ctime_nsec() as f64 / 1e6
    }
    #[cfg(not(unix))]
    {
        mtime_ms(meta)
    }
}

fn stamp(meta: &std::fs::Metadata) -> FileStamp {
    FileStamp { mtime_ms: mtime_ms(meta), size: meta.len() }
}

fn missing(error: &std::io::Error) -> bool {
    matches!(error.kind(), std::io::ErrorKind::NotFound) || error.raw_os_error().is_some_and(|c| c == 20 || c == 267)
}

/// `realpath` without the `\\?\` prefix Windows' canonicalize adds.
fn real_path(path: &Path) -> std::io::Result<PathBuf> {
    let real = std::fs::canonicalize(path)?;
    let text = real.display().to_string();
    Ok(match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => real,
    })
}

pub(super) fn inside_directory(parent: &str, child: &str) -> bool {
    let rel = nodepath::relative_host(parent, child);
    let norm = super::patch::normalize_sep(&rel);
    rel.is_empty() || (!nodepath::is_absolute_host(&rel) && norm.split('/').next() != Some(".."))
}

pub(super) fn is_outside_path(path: &str) -> bool {
    let mut chars = path.chars();
    nodepath::is_absolute_host(path) || matches!((chars.next(), chars.next(), chars.next()), (Some(d), Some(':'), Some('\\' | '/')) if d.is_ascii_alphabetic())
}

/// `safeCurrentFile`: the recorded file's absolute path when it may be read; `Ok(None)` when
/// absent, `Err(())` when it is reached through a link or cannot be told.
fn safe_current_file(root: &str, path: &str) -> Result<Option<PathBuf>, ()> {
    let outside = is_outside_path(path);
    let file = if outside { nodepath::resolve_host(&[path]) } else { nodepath::resolve_host(&[root, path]) };
    let meta = match std::fs::symlink_metadata(&file) {
        Ok(meta) => meta,
        Err(e) if missing(&e) => return Ok(None),
        Err(_) => return Err(()),
    };
    if outside {
        // An outside file is read only at its exact recorded path, never through a link.
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(());
        }
        let real = real_path(Path::new(&file)).map_err(|_| ())?;
        if change_path_key(&real.display().to_string()) != change_path_key(&file) {
            return Err(());
        }
    } else {
        // An in-root file is followed only while it stays inside the recorded root.
        let real_root = real_path(Path::new(root)).map_err(|_| ())?;
        let real_file = match real_path(Path::new(&file)) {
            Ok(f) => f,
            Err(e) if missing(&e) => return Ok(None),
            Err(_) => return Err(()),
        };
        if !inside_directory(&real_root.display().to_string(), &real_file.display().to_string()) {
            return Err(());
        }
    }
    Ok(Some(PathBuf::from(file)))
}

/// `readBounded`: at most `max_bytes` of a regular file, sized by the file plus one byte so a
/// file that grew since its stat is not read part-way; `None` when it is larger.
fn bounded_read(file: &Path, max_bytes: u64) -> std::io::Result<Option<Vec<u8>>> {
    let mut handle = std::fs::File::open(file)?;
    let meta = handle.metadata()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return Ok(None);
    }
    let mut buffer = Vec::with_capacity(meta.len() as usize + 1);
    (&mut handle).take(meta.len() + 1).read_to_end(&mut buffer)?;
    Ok(if buffer.len() as u64 > meta.len() { None } else { Some(buffer) })
}

struct LaneFs<'a> {
    lane: &'a InLane<mixdog_rt::DurabilityIo>,
    #[cfg(test)]
    faults: std::sync::Arc<Faults>,
}

/// `rm(path, { recursive: true, force: true })`: a folder goes with what it holds, a file goes
/// as itself (the baselines' blobs are files), and a path that is not there is not an error.
fn rm_recursive(lane: &InLane<mixdog_rt::DurabilityIo>, path: &Path) -> std::io::Result<()> {
    let removed = match mixdog_statefile::metadata(lane, path) {
        Ok(meta) if meta.is_dir() => mixdog_statefile::remove_dir_all(lane, path),
        Ok(_) => mixdog_statefile::remove_file(lane, path),
        Err(e) => Err(e),
    };
    match removed {
        Err(e) if missing(&e) => Ok(()),
        other => other,
    }
}

struct ReadOnlyFs;

fn fs_read(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if missing(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

fn fs_stat(path: &Path) -> std::io::Result<Option<FileStamp>> {
    match std::fs::metadata(path) {
        Ok(meta) => Ok(Some(stamp(&meta))),
        Err(e) if missing(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

fn fs_remove(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if missing(&e) => Ok(()),
        other => other,
    }
}

fn fs_list(path: &Path) -> std::io::Result<Vec<(String, bool, bool)>> {
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(e) if missing(&e) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry?;
        let kind = entry.file_type()?;
        out.push((entry.file_name().to_string_lossy().into_owned(), kind.is_file(), kind.is_dir()));
    }
    Ok(out)
}

impl ReadFs for ReadOnlyFs {
    fn read(&self, path: &Path) -> std::io::Result<Option<Vec<u8>>> {
        fs_read(path)
    }
    fn stat(&self, path: &Path) -> std::io::Result<Option<FileStamp>> {
        fs_stat(path)
    }
    fn list(&self, path: &Path) -> std::io::Result<Vec<(String, bool, bool)>> {
        fs_list(path)
    }
}

impl ReadFs for LaneFs<'_> {
    fn read(&self, path: &Path) -> std::io::Result<Option<Vec<u8>>> {
        fs_read(path)
    }
    fn stat(&self, path: &Path) -> std::io::Result<Option<FileStamp>> {
        fs_stat(path)
    }
    fn list(&self, path: &Path) -> std::io::Result<Vec<(String, bool, bool)>> {
        fs_list(path)
    }
}

impl BlockingFs for LaneFs<'_> {
    fn write_atomic(&self, path: &Path, bytes: &[u8], create_only: bool, fsync: bool) -> std::io::Result<()> {
        #[cfg(test)]
        self.faults.before_write();
        let opts = Opts { create_only, fsync, ..Opts::default() };
        mixdog_statefile::write_file(self.lane, path, bytes, &opts).map(|_| ()).map_err(|e| std::io::Error::other(e.to_string()))
    }

    fn remove(&self, path: &Path) -> std::io::Result<()> {
        fs_remove(path)
    }

    fn remove_tree(&self, path: &Path) -> std::io::Result<()> {
        rm_recursive(self.lane, path)
    }

    fn create_private_dir_all(&self, path: &Path) -> std::io::Result<()> {
        mixdog_statefile::create_private_dir_all(self.lane, path)
    }

    fn append_verified(&self, path: &Path, bytes: &[u8]) -> std::io::Result<Appended> {
        use std::io::Seek;
        use std::io::Write;
        #[cfg(test)]
        self.faults.before_write();
        let mut handle = std::fs::OpenOptions::new().append(true).create(true).open(path)?;
        let prior = handle.metadata()?.len();
        let landed = (|| -> std::io::Result<()> {
            #[cfg(test)]
            let bytes_written = if self.faults.short_append.load(std::sync::atomic::Ordering::SeqCst) { &bytes[..bytes.len() - 1] } else { bytes };
            #[cfg(not(test))]
            let bytes_written = bytes;
            handle.write_all(bytes_written)?;
            let mut held = vec![0u8; bytes.len()];
            let mut reader = std::fs::File::open(path)?;
            reader.seek(std::io::SeekFrom::Start(prior))?;
            // A read-back that ends early is the line not whole, as Node's `bytesRead !== held.length`.
            if let Err(e) = reader.read_exact(&mut held) {
                return Err(if e.kind() == std::io::ErrorKind::UnexpectedEof { std::io::Error::other("turn change record was not written whole") } else { e });
            }
            if held != bytes {
                return Err(std::io::Error::other("turn change record was not written whole"));
            }
            Ok(())
        })();
        drop(handle);
        if let Err(error) = landed {
            // By the path: Windows refuses to truncate through a handle opened to append.
            let cut = std::fs::OpenOptions::new().write(true).open(path).and_then(|file| file.set_len(prior));
            return Err(match cut {
                Ok(()) => error,
                Err(cut) => std::io::Error::new(error.kind(), format!("{error} (the file was not cut back: {cut})")),
            });
        }
        Ok(Appended { prior_size: prior, stamp: stamp(&std::fs::metadata(path)?) })
    }
}

fn fs_current_text(root: &str, path: &str) -> CurrentText {
    let file = match safe_current_file(root, path) {
        Ok(Some(file)) => file,
        Ok(None) => return CurrentText::Absent,
        Err(()) => return CurrentText::Unreadable,
    };
    match bounded_read(&file, NET_TEXT_MAX_BYTES) {
        Ok(Some(bytes)) => match std::str::from_utf8(&bytes) {
            Ok(text) if !text.contains('\0') => CurrentText::Text(text.to_owned()),
            _ => CurrentText::Unreadable,
        },
        Ok(None) => CurrentText::Unreadable,
        Err(e) if missing(&e) => CurrentText::Absent,
        Err(_) => CurrentText::Unreadable,
    }
}

fn read_symlink_target_bytes(path: &Path) -> Option<Vec<u8>> {
    let dest = std::fs::read_link(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Some(dest.as_os_str().as_bytes().to_vec())
    }
    #[cfg(windows)]
    {
        dest.to_str().map(|s| s.replace('\\', "/").into_bytes())
    }
    #[cfg(not(any(unix, windows)))]
    {
        dest.to_str().map(|s| s.as_bytes().to_vec())
    }
}

fn fs_current_symlink(root: &str, path: &str) -> CurrentSymlink {
    if is_outside_path(path) {
        return CurrentSymlink::Unsafe;
    }
    let Ok(real_root) = real_path(Path::new(root)) else {
        return CurrentSymlink::Unsafe;
    };
    let rel = super::patch::normalize_sep(path);
    let parts: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return CurrentSymlink::Unsafe;
    }
    let mut cur = PathBuf::from(root);
    for &part in parts.iter().take(parts.len().saturating_sub(1)) {
        cur.push(part);
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return CurrentSymlink::Unsafe;
                }
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if meta.file_attributes() & 0x0400 != 0 {
                        return CurrentSymlink::Unsafe;
                    }
                }
            }
            Err(e) if missing(&e) => return CurrentSymlink::Absent,
            Err(_) => return CurrentSymlink::Unsafe,
        }
    }
    if parts.len() > 1 {
        let Ok(real_parent) = real_path(&cur) else {
            return CurrentSymlink::Unsafe;
        };
        if !inside_directory(&real_root.display().to_string(), &real_parent.display().to_string()) {
            return CurrentSymlink::Unsafe;
        }
    }
    cur.push(parts[parts.len() - 1]);
    let meta = match std::fs::symlink_metadata(&cur) {
        Ok(meta) => meta,
        Err(e) if missing(&e) => return CurrentSymlink::Absent,
        Err(_) => return CurrentSymlink::Unsafe,
    };
    if meta.file_type().is_symlink() {
        return match read_symlink_target_bytes(&cur) {
            Some(target) => CurrentSymlink::Present { target },
            None => CurrentSymlink::Unsafe,
        };
    }
    if meta.is_file() {
        return match bounded_read(&cur, mixdog_core_api::turn_review::PATCH_EDIT_MAX_BYTES as u64) {
            Ok(Some(target)) => CurrentSymlink::Present { target },
            _ => CurrentSymlink::Unsafe,
        };
    }
    CurrentSymlink::Unsafe
}

#[async_trait]
impl ReviewDisk for LaneDisk {
    async fn read(&self, path: &Path) -> std::io::Result<Option<Vec<u8>>> {
        let path = path.to_owned();
        self.records(move || fs_read(&path)).await?
    }

    async fn stat(&self, path: &Path) -> std::io::Result<Option<FileStamp>> {
        let path = path.to_owned();
        self.records(move || fs_stat(&path)).await?
    }

    async fn write_atomic(&self, path: &Path, bytes: Vec<u8>) -> std::io::Result<()> {
        let path = path.to_owned();
        self.durable(move |lane| {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            mixdog_statefile::write_file(lane, &path, &bytes, &Opts::default()).map(|_| ()).map_err(|e| std::io::Error::other(e.to_string()))
        })
        .await?
    }

    async fn remove(&self, path: &Path) -> std::io::Result<()> {
        let path = path.to_owned();
        self.durable(move |_| fs_remove(&path)).await?
    }

    async fn list(&self, dir: &Path) -> std::io::Result<Vec<(String, FileStamp)>> {
        let dir = dir.to_owned();
        self.records(move || {
            let mut out = Vec::new();
            for entry in std::fs::read_dir(&dir)? {
                let entry = entry?;
                if let Ok(meta) = entry.metadata() {
                    out.push((entry.file_name().to_string_lossy().into_owned(), stamp(&meta)));
                }
            }
            Ok(out)
        })
        .await?
    }

    async fn create_dir_all(&self, dir: &Path) -> std::io::Result<()> {
        let dir = dir.to_owned();
        self.durable(move |_| std::fs::create_dir_all(&dir)).await?
    }

    async fn lstat(&self, path: &Path) -> std::io::Result<Option<LinkStat>> {
        let path = path.to_owned();
        self.interactive(move |_| match std::fs::symlink_metadata(&path) {
            Ok(meta) => Ok(Some(LinkStat {
                is_file: meta.is_file(),
                is_symlink: meta.file_type().is_symlink(),
                size: meta.len(),
                mtime_ms: mtime_ms(&meta),
                change_ms: change_ms(&meta),
            })),
            Err(e) if missing(&e) => Ok(None),
            Err(e) => Err(e),
        })
        .await?
    }

    async fn blocking_read(&self, job: ReadJob) -> std::io::Result<()> {
        self.records(move || job(&ReadOnlyFs)).await
    }

    async fn blocking(&self, lock: Option<(&Path, std::time::Duration)>, job: BlockingJob) -> std::io::Result<()> {
        let lock = lock.map(|(path, wait)| (path.to_owned(), wait));
        #[cfg(test)]
        let faults = self.faults.clone();
        self.durable(move |lane| {
            #[cfg(test)]
            let lock = lock.map(|(path, wait)| (path, faults.lock_wait_cap.lock().unwrap_or_else(|e| e.into_inner()).map_or(wait, |cap| cap.min(wait))));
            let fs = LaneFs {
                lane,
                #[cfg(test)]
                faults,
            };
            match lock {
                None => {
                    job(&fs);
                    Ok(())
                }
                Some((path, wait)) => {
                    let opts = mixdog_statefile::LockOpts { timeout: Some(wait), ..Default::default() };
                    mixdog_statefile::with_lock(lane, &path, &opts, || job(&fs)).map_err(|e| std::io::Error::other(e.to_string()))
                }
            }
        })
        .await?
    }

    async fn current_file(&self, root: &str, path: &str) -> CurrentFile {
        let (root, path) = (root.to_owned(), path.to_owned());
        self.interactive(move |_| {
            let file = match safe_current_file(&root, &path) {
                Ok(Some(file)) => file,
                Ok(None) => return CurrentFile::Absent,
                Err(()) => return CurrentFile::Unsafe,
            };
            match std::fs::metadata(&file) {
                Ok(meta) if meta.is_file() => {
                    let sig = format!("{}:{}:{}", meta.len(), mtime_ms(&meta), change_ms(&meta));
                    CurrentFile::Present { file, size: meta.len(), sig }
                }
                Ok(_) => CurrentFile::Unsafe,
                Err(e) if missing(&e) => CurrentFile::Absent,
                Err(_) => CurrentFile::Unsafe,
            }
        })
        .await
        .unwrap_or(CurrentFile::Unsafe)
    }

    async fn current_symlink(&self, root: &str, path: &str) -> CurrentSymlink {
        let (root, path) = (root.to_owned(), path.to_owned());
        self.interactive(move |_| fs_current_symlink(&root, &path)).await.unwrap_or(CurrentSymlink::Unsafe)
    }

    async fn read_bounded(&self, file: &Path, max_bytes: u64) -> Option<Vec<u8>> {
        let file = file.to_owned();
        self.interactive(move |_| bounded_read(&file, max_bytes).ok().flatten()).await.ok().flatten()
    }

    async fn file_digest(&self, file: &Path, max_bytes: u64) -> Option<String> {
        use sha2::Digest;
        let file = file.to_owned();
        self.interactive(move |_| {
            let mut handle = std::fs::File::open(&file).ok()?;
            let meta = handle.metadata().ok()?;
            if !meta.is_file() || meta.len() > max_bytes {
                return None;
            }
            let mut hash = sha2::Sha256::new();
            let mut buffer = vec![0u8; 1024 * 1024];
            loop {
                let read = handle.read(&mut buffer).ok()?;
                if read == 0 {
                    break;
                }
                hash.update(&buffer[..read]);
            }
            Some(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
        })
        .await
        .ok()
        .flatten()
    }

    async fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        let (from, to) = (from.to_owned(), to.to_owned());
        self.durable(move |_| std::fs::rename(&from, &to)).await?
    }

    async fn copy_file(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        let (from, to) = (from.to_owned(), to.to_owned());
        // The copy keeps the source's modification time on every platform: Git judges an index
        // entry by its file's time against the index's own, and a copy stamped later would hide
        // an edit made within the second the index was written.
        self.durable(move |_| {
            std::fs::copy(&from, &to)?;
            let modified = std::fs::metadata(&from)?.modified()?;
            std::fs::File::options().write(true).open(&to)?.set_modified(modified)
        })
        .await?
    }

    async fn hard_link(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        let (from, to) = (from.to_owned(), to.to_owned());
        self.durable(move |_| std::fs::hard_link(&from, &to)).await?
    }

    async fn remove_tree(&self, dir: &Path) -> std::io::Result<()> {
        let dir = dir.to_owned();
        // maxRetries: 5, retryDelay: 100.
        self.durable(move |lane| {
            for attempt in 0..6 {
                mixdog_rt::job_progress();
                match rm_recursive(lane, &dir) {
                    Ok(()) => return Ok(()),
                    Err(e) if missing(&e) => return Ok(()),
                    Err(e) if attempt == 5 => return Err(e),
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(100)),
                }
            }
            Ok(())
        })
        .await?
    }

    async fn measure_shadow_tree(&self, store_dir: &Path, dir: &Path) -> std::io::Result<(bool, u64)> {
        let (store_dir, dir) = (store_dir.to_owned(), dir.to_owned());
        self.interactive(move |lane| measure_shadow_tree_with(lane, &store_dir, &dir)).await?
    }

    async fn remove_shadow_tree(&self, store_dir: &Path, dir: &Path) -> std::io::Result<(u64, Option<std::io::Error>)> {
        let (store_dir, dir) = (store_dir.to_owned(), dir.to_owned());
        self.durable(move |lane| remove_shadow_tree_with(lane, &store_dir, &dir)).await?
    }

    async fn remove_shadow_tree_deferring(&self, store_dir: &Path, dir: &Path, last_file: &str) -> std::io::Result<(u64, Option<std::io::Error>)> {
        let (store_dir, dir, last_file) = (store_dir.to_owned(), dir.to_owned(), last_file.to_owned());
        self.durable(move |lane| remove_shadow_tree_deferring_with(lane, &store_dir, &dir, Some(&last_file))).await?
    }

    async fn list_shadow_dirs(&self, store_dir: &Path) -> std::io::Result<Vec<String>> {
        let store_dir = store_dir.to_owned();
        self.interactive(move |lane| list_shadow_dirs_with(lane, &store_dir)).await?
    }

    async fn is_dir(&self, path: &Path) -> bool {
        let path = path.to_owned();
        self.interactive(move |_| std::fs::metadata(&path).is_ok_and(|m| m.is_dir())).await.unwrap_or(false)
    }

    async fn current_text(&self, root: &str, path: &str) -> CurrentText {
        let (root, path) = (root.to_owned(), path.to_owned());
        self.interactive(move |_| fs_current_text(&root, &path)).await.unwrap_or(CurrentText::Unreadable)
    }

    fn now_ms(&self) -> f64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
    }
}

fn is_valid_shadow_dir_name(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|text| text.len() == 24 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

fn validate_deferred_file_name(name: &str) -> std::io::Result<&std::ffi::OsStr> {
    if name.is_empty() || name.contains(['/', '\\', '\0']) || name == "." || name == ".." {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "deferred shadow file name must be a single file name"));
    }
    Ok(std::ffi::OsStr::new(name))
}

fn validate_shadow_target(store_dir: &Path, target_dir: &Path) -> std::io::Result<PathBuf> {
    if store_dir.as_os_str().is_empty() || target_dir.parent() != Some(store_dir) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "shadow target is outside snapshot store"));
    }
    let rel =
        target_dir.strip_prefix(store_dir).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "shadow target is outside snapshot store"))?;
    let mut components = rel.components();
    let Some(std::path::Component::Normal(name)) = components.next() else {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "shadow target has no directory name"));
    };
    if components.next().is_some() || !is_valid_shadow_dir_name(name) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "shadow target name is not a shadow repository hash"));
    }
    Ok(store_dir.join(name))
}

#[cfg(not(unix))]
fn is_link_or_reparse(meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        (meta.file_attributes() & 0x0400) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(any(target_os = "linux", test))]
fn parse_fdinfo_mnt_id(contents: &str) -> Option<u64> {
    for line in contents.lines() {
        if let Some(rest) = line.strip_prefix("mnt_id:") {
            return rest.trim().parse::<u64>().ok();
        }
    }
    None
}

#[cfg(unix)]
mod unix_shadow_tree {
    use std::collections::HashMap;
    use std::collections::HashSet;
    use std::ffi::CStr;
    use std::ffi::CString;
    use std::io;
    use std::os::fd::AsFd;
    #[cfg(target_os = "linux")]
    use std::os::fd::AsRawFd;
    use std::os::fd::BorrowedFd;
    use std::os::fd::OwnedFd;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use mixdog_rt::InLane;
    use rustix::fs::AtFlags;
    use rustix::fs::Dir;
    use rustix::fs::FileType;
    use rustix::fs::Mode;
    use rustix::fs::OFlags;
    #[cfg(target_os = "linux")]
    use rustix::fs::RawMode;
    #[cfg(target_os = "linux")]
    use rustix::fs::ResolveFlags;
    use rustix::fs::Stat;
    #[cfg(target_os = "linux")]
    use rustix::fs::StatxAttributes;
    #[cfg(target_os = "linux")]
    use rustix::fs::StatxFlags;
    use rustix::io::Errno;

    use super::validate_shadow_target;

    /// Cap on simultaneously open ancestor directory descriptors while walking deep trees.
    const MAX_OPEN_DIR_FDS: usize = 64;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) struct UnixMountAnchor {
        pub(super) dev: u64,
        #[cfg(target_os = "linux")]
        pub(super) mnt_id: Option<u64>,
    }

    impl UnixMountAnchor {
        pub(super) fn from_fd<L: mixdog_statefile::IoLane>(lane: &InLane<L>, fd: BorrowedFd<'_>, st: &Stat) -> io::Result<Self> {
            #[cfg(not(target_os = "linux"))]
            let _ = (lane, fd);
            Ok(Self {
                dev: stat_dev(st),
                #[cfg(target_os = "linux")]
                mnt_id: fd_mount_id(lane, fd)?,
            })
        }

        #[cfg(test)]
        pub(super) fn with_dev(mut self, dev: u64) -> Self {
            self.dev = dev;
            self
        }
    }

    enum StoreOpen {
        Opened(OwnedFd, Stat),
        Missing,
        Invalid,
    }

    pub(super) enum ChildDirOpen {
        Opened { fd: OwnedFd, ino: u64 },
        Missing,
        NotDirOrLink,
        MountBoundary,
    }

    enum ChildEntry {
        Missing,
        MountBoundary,
        Directory { ino: u64 },
        File { ino: u64, size: u64, nlink: u64 },
        Other,
    }

    #[cfg(target_os = "linux")]
    enum MountCheck {
        SameMount,
        Missing,
        CrossedMount,
    }

    struct InodeAccount {
        size: u64,
        nlink: u64,
        unlinked_links: u64,
    }

    enum DirHandle<'a> {
        Borrowed(BorrowedFd<'a>),
        Owned(OwnedFd),
    }

    impl DirHandle<'_> {
        fn as_fd(&self) -> BorrowedFd<'_> {
            match self {
                Self::Borrowed(fd) => *fd,
                Self::Owned(fd) => fd.as_fd(),
            }
        }
    }

    struct MeasureFrame<'a> {
        dir_fd: Option<DirHandle<'a>>,
        ino: u64,
        entries: std::vec::IntoIter<CString>,
    }

    struct RemoveFrame {
        dir_fd: Option<OwnedFd>,
        ino: u64,
        entries: std::vec::IntoIter<CString>,
        had_err: bool,
        child_name: CString,
    }

    #[allow(clippy::unnecessary_cast)]
    fn stat_dev(st: &Stat) -> u64 {
        st.st_dev as u64
    }

    #[allow(clippy::unnecessary_cast)]
    fn stat_ino(st: &Stat) -> u64 {
        st.st_ino as u64
    }

    #[allow(clippy::unnecessary_cast)]
    fn stat_nlink(st: &Stat) -> u64 {
        st.st_nlink as u64
    }

    fn stat_size(st: &Stat) -> u64 {
        u64::try_from(st.st_size).unwrap_or(0)
    }

    fn is_nofollow_errno(err: Errno) -> bool {
        #[cfg(any(target_os = "freebsd", target_os = "dragonfly"))]
        if err == Errno::MLINK {
            return true;
        }
        err == Errno::LOOP
    }

    fn shadow_target_cstr(target: &Path) -> io::Result<CString> {
        let name = target.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "shadow target has no directory name"))?;
        CString::new(name.as_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "shadow target name contains NUL"))
    }

    #[cfg(target_os = "linux")]
    fn fd_mount_id<L: mixdog_statefile::IoLane>(_lane: &InLane<L>, fd: BorrowedFd<'_>) -> io::Result<Option<u64>> {
        match rustix::fs::statx(fd, c"", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID) {
            Ok(stx) if (stx.stx_mask & StatxFlags::MNT_ID.bits()) != 0 => return Ok(Some(stx.stx_mnt_id)),
            Ok(_) | Err(Errno::NOSYS | Errno::PERM) => {}
            Err(e) => return Err(io::Error::from(e)),
        }
        let path = format!("/proc/self/fdinfo/{}", fd.as_raw_fd());
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(super::parse_fdinfo_mnt_id(&text)),
            Err(_) => Ok(None),
        }
    }

    fn open_store_dir<L: mixdog_statefile::IoLane>(lane: &InLane<L>, store_dir: &Path) -> io::Result<StoreOpen> {
        #[cfg(target_os = "linux")]
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        #[cfg(not(target_os = "linux"))]
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        open_store_dir_with_flags(lane, store_dir, flags)
    }

    fn open_store_dir_readable<L: mixdog_statefile::IoLane>(lane: &InLane<L>, store_dir: &Path) -> io::Result<StoreOpen> {
        // `Dir::read_from` preserves `O_PATH` on Linux, causing `getdents64` to fail with `EBADF`.
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        open_store_dir_with_flags(lane, store_dir, flags)
    }

    fn open_store_dir_with_flags<L: mixdog_statefile::IoLane>(_lane: &InLane<L>, store_dir: &Path, flags: OFlags) -> io::Result<StoreOpen> {
        match rustix::fs::open(store_dir, flags, Mode::empty()) {
            Ok(fd) => {
                let st = rustix::fs::fstat(&fd).map_err(io::Error::from)?;
                if FileType::from_raw_mode(st.st_mode) != FileType::Directory {
                    return Ok(StoreOpen::Invalid);
                }
                Ok(StoreOpen::Opened(fd, st))
            }
            Err(Errno::NOENT) => Ok(StoreOpen::Missing),
            Err(e) if is_nofollow_errno(e) => match rustix::fs::lstat(store_dir) {
                Ok(_) => Ok(StoreOpen::Invalid),
                Err(Errno::NOENT) => Ok(StoreOpen::Missing),
                Err(lstat_err) => Err(io::Error::from(lstat_err)),
            },
            Err(Errno::NOTDIR) => match rustix::fs::lstat(store_dir) {
                Ok(_) => Ok(StoreOpen::Invalid),
                Err(Errno::NOENT | Errno::NOTDIR) => Ok(StoreOpen::Missing),
                Err(lstat_err) => Err(io::Error::from(lstat_err)),
            },
            Err(e) => Err(io::Error::from(e)),
        }
    }

    pub(super) fn verify_opened_dir_mount<L: mixdog_statefile::IoLane>(
        lane: &InLane<L>,
        fd: BorrowedFd<'_>,
        st: &Stat,
        anchor: UnixMountAnchor,
        kernel_checked_xdev: bool,
    ) -> io::Result<bool> {
        if stat_dev(st) != anchor.dev {
            return Ok(false);
        }
        #[cfg(target_os = "linux")]
        if !kernel_checked_xdev {
            let Some(want_mnt_id) = anchor.mnt_id else {
                return Ok(false);
            };
            let Some(got_mnt_id) = fd_mount_id(lane, fd)? else {
                return Ok(false);
            };
            if got_mnt_id != want_mnt_id {
                return Ok(false);
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (lane, fd, kernel_checked_xdev);
        Ok(true)
    }

    pub(super) fn open_child_dir_no_xdev<L: mixdog_statefile::IoLane>(
        lane: &InLane<L>,
        parent_fd: BorrowedFd<'_>,
        name: &CStr,
        anchor: UnixMountAnchor,
    ) -> io::Result<ChildDirOpen> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;

        #[cfg(target_os = "linux")]
        let (fd, kernel_checked_xdev) =
            match rustix::fs::openat2(parent_fd, name, flags, Mode::empty(), ResolveFlags::NO_XDEV | ResolveFlags::NO_SYMLINKS | ResolveFlags::BENEATH) {
                Ok(fd) => (fd, true),
                Err(Errno::XDEV) => return Ok(ChildDirOpen::MountBoundary),
                Err(Errno::NOENT) => return Ok(ChildDirOpen::Missing),
                Err(e) if e == Errno::NOTDIR || is_nofollow_errno(e) => return Ok(ChildDirOpen::NotDirOrLink),
                Err(Errno::NOSYS | Errno::PERM) => match rustix::fs::openat(parent_fd, name, flags, Mode::empty()) {
                    Ok(fd) => (fd, false),
                    Err(Errno::NOENT) => return Ok(ChildDirOpen::Missing),
                    Err(e) if e == Errno::NOTDIR || is_nofollow_errno(e) => return Ok(ChildDirOpen::NotDirOrLink),
                    Err(e) => return Err(io::Error::from(e)),
                },
                Err(e) => return Err(io::Error::from(e)),
            };

        #[cfg(not(target_os = "linux"))]
        let (fd, kernel_checked_xdev) = match rustix::fs::openat(parent_fd, name, flags, Mode::empty()) {
            Ok(fd) => (fd, false),
            Err(Errno::NOENT) => return Ok(ChildDirOpen::Missing),
            Err(e) if e == Errno::NOTDIR || is_nofollow_errno(e) => return Ok(ChildDirOpen::NotDirOrLink),
            Err(e) => return Err(io::Error::from(e)),
        };

        let st = rustix::fs::fstat(&fd).map_err(io::Error::from)?;
        if FileType::from_raw_mode(st.st_mode) != FileType::Directory {
            return Ok(ChildDirOpen::NotDirOrLink);
        }
        if !verify_opened_dir_mount(lane, fd.as_fd(), &st, anchor, kernel_checked_xdev)? {
            return Ok(ChildDirOpen::MountBoundary);
        }
        Ok(ChildDirOpen::Opened { fd, ino: stat_ino(&st) })
    }

    fn reopen_parent_dir<L: mixdog_statefile::IoLane>(
        lane: &InLane<L>,
        child_fd: BorrowedFd<'_>,
        expected_ino: u64,
        anchor: UnixMountAnchor,
    ) -> io::Result<OwnedFd> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;

        #[cfg(target_os = "linux")]
        let (fd, kernel_checked_xdev) = match rustix::fs::openat2(child_fd, c"..", flags, Mode::empty(), ResolveFlags::NO_XDEV | ResolveFlags::NO_SYMLINKS) {
            Ok(fd) => (fd, true),
            Err(Errno::XDEV) => {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "refusing to cross mount point while traversing shadow directory"));
            }
            Err(Errno::NOSYS | Errno::PERM) => (rustix::fs::openat(child_fd, c"..", flags, Mode::empty()).map_err(io::Error::from)?, false),
            Err(e) => return Err(io::Error::from(e)),
        };

        #[cfg(not(target_os = "linux"))]
        let (fd, kernel_checked_xdev) = (rustix::fs::openat(child_fd, c"..", flags, Mode::empty()).map_err(io::Error::from)?, false);

        let st = rustix::fs::fstat(&fd).map_err(io::Error::from)?;
        if FileType::from_raw_mode(st.st_mode) != FileType::Directory
            || stat_ino(&st) != expected_ino
            || !verify_opened_dir_mount(lane, fd.as_fd(), &st, anchor, kernel_checked_xdev)?
        {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "parent directory changed while traversing shadow directory"));
        }
        Ok(fd)
    }

    fn read_dir_names<L: mixdog_statefile::IoLane>(_lane: &InLane<L>, dir_fd: BorrowedFd<'_>) -> io::Result<Vec<CString>> {
        let dir = Dir::read_from(dir_fd).map_err(io::Error::from)?;
        let mut names = Vec::new();
        for entry in dir {
            mixdog_rt::job_progress();
            let entry = entry.map_err(io::Error::from)?;
            let bytes = entry.file_name().to_bytes();
            if bytes == b"." || bytes == b".." {
                continue;
            }
            names.push(entry.file_name().to_owned());
        }
        Ok(names)
    }

    #[cfg(target_os = "linux")]
    fn check_entry_mount_via_open_path<L: mixdog_statefile::IoLane>(
        lane: &InLane<L>,
        dir_fd: BorrowedFd<'_>,
        name: &CStr,
        anchor: UnixMountAnchor,
    ) -> io::Result<MountCheck> {
        let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        match rustix::fs::openat2(dir_fd, name, flags, Mode::empty(), ResolveFlags::NO_XDEV | ResolveFlags::NO_SYMLINKS | ResolveFlags::BENEATH) {
            Ok(_) => Ok(MountCheck::SameMount),
            Err(Errno::XDEV) => Ok(MountCheck::CrossedMount),
            Err(Errno::NOENT) => Ok(MountCheck::Missing),
            Err(Errno::LOOP) => Ok(MountCheck::SameMount),
            Err(Errno::NOSYS | Errno::PERM) => match rustix::fs::openat(dir_fd, name, flags, Mode::empty()) {
                Ok(fd) => {
                    let Some(want_mnt_id) = anchor.mnt_id else {
                        return Ok(MountCheck::CrossedMount);
                    };
                    let Some(got_mnt_id) = fd_mount_id(lane, fd.as_fd())? else {
                        return Ok(MountCheck::CrossedMount);
                    };
                    Ok(if got_mnt_id == want_mnt_id { MountCheck::SameMount } else { MountCheck::CrossedMount })
                }
                Err(Errno::NOENT) => Ok(MountCheck::Missing),
                Err(Errno::LOOP) => Ok(MountCheck::SameMount),
                Err(e) => Err(io::Error::from(e)),
            },
            Err(e) => Err(io::Error::from(e)),
        }
    }

    #[cfg(target_os = "linux")]
    fn stat_child_entry<L: mixdog_statefile::IoLane>(lane: &InLane<L>, dir_fd: BorrowedFd<'_>, name: &CStr, anchor: UnixMountAnchor) -> io::Result<ChildEntry> {
        let flags = AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT;
        match rustix::fs::statx(dir_fd, name, flags, StatxFlags::BASIC_STATS | StatxFlags::MNT_ID) {
            Ok(stx) => {
                if (stx.stx_attributes_mask.contains(StatxAttributes::MOUNT_ROOT) && stx.stx_attributes.contains(StatxAttributes::MOUNT_ROOT))
                    || (stx.stx_attributes_mask.contains(StatxAttributes::AUTOMOUNT) && stx.stx_attributes.contains(StatxAttributes::AUTOMOUNT))
                {
                    return Ok(ChildEntry::MountBoundary);
                }
                #[allow(clippy::unnecessary_cast)]
                let dev = rustix::fs::makedev(stx.stx_dev_major, stx.stx_dev_minor) as u64;
                if dev != anchor.dev {
                    return Ok(ChildEntry::MountBoundary);
                }
                let mnt_id_verified = if (stx.stx_mask & StatxFlags::MNT_ID.bits()) != 0
                    && let Some(want_mnt_id) = anchor.mnt_id
                {
                    if stx.stx_mnt_id != want_mnt_id {
                        return Ok(ChildEntry::MountBoundary);
                    }
                    true
                } else {
                    false
                };
                let file_type = FileType::from_raw_mode(RawMode::from(stx.stx_mode));
                if !mnt_id_verified && !matches!(file_type, FileType::Symlink) {
                    match check_entry_mount_via_open_path(lane, dir_fd, name, anchor)? {
                        MountCheck::SameMount => {}
                        MountCheck::Missing => return Ok(ChildEntry::Missing),
                        MountCheck::CrossedMount => return Ok(ChildEntry::MountBoundary),
                    }
                }
                Ok(match file_type {
                    FileType::Directory => ChildEntry::Directory { ino: stx.stx_ino },
                    FileType::RegularFile => ChildEntry::File { ino: stx.stx_ino, size: stx.stx_size, nlink: u64::from(stx.stx_nlink) },
                    _ => ChildEntry::Other,
                })
            }
            Err(Errno::NOENT) => Ok(ChildEntry::Missing),
            Err(Errno::NOSYS | Errno::PERM) => {
                let st = match rustix::fs::statat(dir_fd, name, flags) {
                    Ok(st) => st,
                    Err(Errno::NOENT) => return Ok(ChildEntry::Missing),
                    Err(e) => return Err(io::Error::from(e)),
                };
                if stat_dev(&st) != anchor.dev {
                    return Ok(ChildEntry::MountBoundary);
                }
                let file_type = FileType::from_raw_mode(st.st_mode);
                if !matches!(file_type, FileType::Symlink) {
                    match check_entry_mount_via_open_path(lane, dir_fd, name, anchor)? {
                        MountCheck::SameMount => {}
                        MountCheck::Missing => return Ok(ChildEntry::Missing),
                        MountCheck::CrossedMount => return Ok(ChildEntry::MountBoundary),
                    }
                }
                Ok(match file_type {
                    FileType::Directory => ChildEntry::Directory { ino: stat_ino(&st) },
                    FileType::RegularFile => ChildEntry::File { ino: stat_ino(&st), size: stat_size(&st), nlink: stat_nlink(&st) },
                    _ => ChildEntry::Other,
                })
            }
            Err(e) => Err(io::Error::from(e)),
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn stat_child_entry<L: mixdog_statefile::IoLane>(
        _lane: &InLane<L>,
        dir_fd: BorrowedFd<'_>,
        name: &CStr,
        anchor: UnixMountAnchor,
    ) -> io::Result<ChildEntry> {
        let st = match rustix::fs::statat(dir_fd, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => st,
            Err(Errno::NOENT) => return Ok(ChildEntry::Missing),
            Err(e) => return Err(io::Error::from(e)),
        };
        if stat_dev(&st) != anchor.dev {
            return Ok(ChildEntry::MountBoundary);
        }
        Ok(match FileType::from_raw_mode(st.st_mode) {
            FileType::Directory => ChildEntry::Directory { ino: stat_ino(&st) },
            FileType::RegularFile => ChildEntry::File { ino: stat_ino(&st), size: stat_size(&st), nlink: stat_nlink(&st) },
            _ => ChildEntry::Other,
        })
    }

    pub(super) fn unix_measure_dir<L: mixdog_statefile::IoLane>(
        lane: &InLane<L>,
        root_fd: BorrowedFd<'_>,
        root_ino: u64,
        anchor: UnixMountAnchor,
        reject_mount: bool,
    ) -> io::Result<u64> {
        let initial_entries = match read_dir_names(lane, root_fd) {
            Ok(names) => names,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e),
        };

        let mut cur_fd = DirHandle::Borrowed(root_fd);
        let mut cur_ino = root_ino;
        let mut cur_entries = initial_entries.into_iter();
        let mut stack: Vec<MeasureFrame<'_>> = Vec::new();
        let mut ancestors: HashSet<(u64, u64)> = HashSet::from([(anchor.dev, root_ino)]);
        let mut seen_inodes: HashSet<(u64, u64)> = HashSet::new();
        let mut unique_bytes: u64 = 0;

        loop {
            mixdog_rt::job_progress();
            let Some(name) = cur_entries.next() else {
                let Some(parent) = stack.pop() else {
                    return Ok(unique_bytes);
                };
                let next_fd = match parent.dir_fd {
                    Some(fd) => fd,
                    None => DirHandle::Owned(reopen_parent_dir(lane, cur_fd.as_fd(), parent.ino, anchor)?),
                };
                ancestors.remove(&(anchor.dev, cur_ino));
                cur_fd = next_fd;
                cur_ino = parent.ino;
                cur_entries = parent.entries;
                continue;
            };

            match stat_child_entry(lane, cur_fd.as_fd(), &name, anchor)? {
                ChildEntry::Missing | ChildEntry::Other => {}
                ChildEntry::MountBoundary => {
                    if reject_mount {
                        return Err(io::Error::new(io::ErrorKind::InvalidInput, "refusing to cross mount point in shadow directory"));
                    }
                }
                ChildEntry::File { ino, size, .. } => {
                    if seen_inodes.insert((anchor.dev, ino)) {
                        unique_bytes = unique_bytes.saturating_add(size);
                    }
                }
                ChildEntry::Directory { ino } => {
                    if ancestors.contains(&(anchor.dev, ino)) {
                        if reject_mount {
                            return Err(io::Error::new(io::ErrorKind::InvalidInput, "refusing to traverse cyclic directory in shadow directory"));
                        }
                        continue;
                    }
                    let (child_fd, child_ino) = match open_child_dir_no_xdev(lane, cur_fd.as_fd(), &name, anchor)? {
                        ChildDirOpen::Opened { fd, ino: opened_ino } => (fd, opened_ino),
                        ChildDirOpen::Missing | ChildDirOpen::NotDirOrLink => continue,
                        ChildDirOpen::MountBoundary => {
                            if reject_mount {
                                return Err(io::Error::new(io::ErrorKind::InvalidInput, "refusing to cross mount point in shadow directory"));
                            }
                            continue;
                        }
                    };
                    if child_ino != ino || ancestors.contains(&(anchor.dev, child_ino)) {
                        if reject_mount {
                            return Err(io::Error::new(io::ErrorKind::InvalidInput, "refusing to traverse replaced or cyclic directory in shadow directory"));
                        }
                        continue;
                    }
                    let child_names = match read_dir_names(lane, child_fd.as_fd()) {
                        Ok(names) => names,
                        Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                        Err(e) => return Err(e),
                    };
                    let prev_fd = std::mem::replace(&mut cur_fd, DirHandle::Owned(child_fd));
                    let prev_ino = std::mem::replace(&mut cur_ino, child_ino);
                    let prev_entries = std::mem::replace(&mut cur_entries, child_names.into_iter());
                    stack.push(MeasureFrame { dir_fd: Some(prev_fd), ino: prev_ino, entries: prev_entries });
                    if let Some(evict) = stack.len().checked_sub(MAX_OPEN_DIR_FDS)
                        && evict > 0
                    {
                        stack[evict].dir_fd = None;
                    }
                    ancestors.insert((anchor.dev, child_ino));
                }
            }
        }
    }

    fn record_err(first_err: &mut Option<io::Error>, had_err: &mut bool, err: io::Error) {
        if first_err.is_none() {
            *first_err = Some(err);
        }
        *had_err = true;
    }

    fn exclusive_freed_bytes(inodes: &HashMap<(u64, u64), InodeAccount>) -> u64 {
        let mut freed: u64 = 0;
        for account in inodes.values() {
            if account.unlinked_links >= account.nlink.max(1) {
                freed = freed.saturating_add(account.size);
            }
        }
        freed
    }

    pub(super) fn unix_remove_dir<L: mixdog_statefile::WriteLane>(
        lane: &InLane<L>,
        store_fd: OwnedFd,
        hash_cstr: &CStr,
        root_fd: OwnedFd,
        root_ino: u64,
        anchor: UnixMountAnchor,
        defer_root_file: Option<&CStr>,
    ) -> io::Result<(u64, Option<io::Error>)> {
        let initial_entries = match read_dir_names(lane, root_fd.as_fd()) {
            Ok(names) => names,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((0, None)),
            Err(e) => return Ok((0, Some(e))),
        };

        let mut cur_fd = root_fd;
        let mut cur_ino = root_ino;
        let mut cur_entries = initial_entries.into_iter();
        let mut cur_had_err = false;
        let mut first_err: Option<io::Error> = None;
        let mut deferred_seen = false;
        let mut stack: Vec<RemoveFrame> = Vec::new();
        let mut ancestors: HashSet<(u64, u64)> = HashSet::from([(anchor.dev, root_ino)]);
        let mut unlinked_inodes: HashMap<(u64, u64), InodeAccount> = HashMap::new();

        loop {
            mixdog_rt::job_progress();
            let Some(name) = cur_entries.next() else {
                let Some(parent) = stack.pop() else {
                    break;
                };
                let parent_fd = match parent.dir_fd {
                    Some(fd) => fd,
                    None => match reopen_parent_dir(lane, cur_fd.as_fd(), parent.ino, anchor) {
                        Ok(fd) => fd,
                        Err(e) => {
                            record_err(&mut first_err, &mut cur_had_err, e);
                            return Ok((exclusive_freed_bytes(&unlinked_inodes), first_err));
                        }
                    },
                };
                // Close child fd before removing its directory entry from the parent.
                drop(cur_fd);
                ancestors.remove(&(anchor.dev, cur_ino));
                let child_had_err = cur_had_err;
                cur_fd = parent_fd;
                cur_ino = parent.ino;
                cur_entries = parent.entries;
                cur_had_err = parent.had_err || child_had_err;
                if !child_had_err {
                    match rustix::fs::unlinkat(&cur_fd, &parent.child_name, AtFlags::REMOVEDIR) {
                        Ok(()) | Err(Errno::NOENT) => {}
                        Err(e) => record_err(&mut first_err, &mut cur_had_err, io::Error::from(e)),
                    }
                }
                continue;
            };

            if stack.is_empty() && defer_root_file.is_some_and(|deferred| name.as_c_str() == deferred) {
                deferred_seen = true;
                continue;
            }

            match stat_child_entry(lane, cur_fd.as_fd(), &name, anchor) {
                Ok(ChildEntry::Missing) => {}
                Ok(ChildEntry::MountBoundary) => {
                    record_err(
                        &mut first_err,
                        &mut cur_had_err,
                        io::Error::new(io::ErrorKind::InvalidInput, "refusing to cross mount point in shadow directory"),
                    );
                }
                Ok(ChildEntry::File { ino, size, nlink }) => match rustix::fs::unlinkat(&cur_fd, &name, AtFlags::empty()) {
                    Ok(()) => {
                        let account = unlinked_inodes.entry((anchor.dev, ino)).or_insert(InodeAccount { size, nlink, unlinked_links: 0 });
                        account.unlinked_links = account.unlinked_links.saturating_add(1);
                        account.nlink = account.nlink.max(nlink);
                    }
                    Err(Errno::NOENT) => {}
                    Err(e) => record_err(&mut first_err, &mut cur_had_err, io::Error::from(e)),
                },
                Ok(ChildEntry::Other) => match rustix::fs::unlinkat(&cur_fd, &name, AtFlags::empty()) {
                    Ok(()) | Err(Errno::NOENT) => {}
                    Err(e) => record_err(&mut first_err, &mut cur_had_err, io::Error::from(e)),
                },
                Ok(ChildEntry::Directory { ino }) => {
                    if ancestors.contains(&(anchor.dev, ino)) {
                        record_err(
                            &mut first_err,
                            &mut cur_had_err,
                            io::Error::new(io::ErrorKind::InvalidInput, "refusing to traverse cyclic directory in shadow directory"),
                        );
                        continue;
                    }
                    let (child_fd, child_ino) = match open_child_dir_no_xdev(lane, cur_fd.as_fd(), &name, anchor) {
                        Ok(ChildDirOpen::Opened { fd, ino: opened_ino }) => (fd, opened_ino),
                        Ok(ChildDirOpen::Missing) => continue,
                        Ok(ChildDirOpen::MountBoundary) => {
                            record_err(
                                &mut first_err,
                                &mut cur_had_err,
                                io::Error::new(io::ErrorKind::InvalidInput, "refusing to cross mount point in shadow directory"),
                            );
                            continue;
                        }
                        Ok(ChildDirOpen::NotDirOrLink) => {
                            record_err(
                                &mut first_err,
                                &mut cur_had_err,
                                io::Error::new(io::ErrorKind::InvalidInput, "refusing to traverse replaced entry in shadow directory"),
                            );
                            continue;
                        }
                        Err(open_err) => {
                            match rustix::fs::unlinkat(&cur_fd, &name, AtFlags::REMOVEDIR) {
                                Ok(()) | Err(Errno::NOENT) => {}
                                Err(_) => record_err(&mut first_err, &mut cur_had_err, open_err),
                            }
                            continue;
                        }
                    };
                    if child_ino != ino || ancestors.contains(&(anchor.dev, child_ino)) {
                        record_err(
                            &mut first_err,
                            &mut cur_had_err,
                            io::Error::new(io::ErrorKind::InvalidInput, "refusing to traverse replaced or cyclic directory in shadow directory"),
                        );
                        continue;
                    }
                    let child_names = match read_dir_names(lane, child_fd.as_fd()) {
                        Ok(names) => names,
                        Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                        Err(e) => {
                            record_err(&mut first_err, &mut cur_had_err, e);
                            continue;
                        }
                    };
                    let prev_fd = std::mem::replace(&mut cur_fd, child_fd);
                    let prev_ino = std::mem::replace(&mut cur_ino, child_ino);
                    let prev_entries = std::mem::replace(&mut cur_entries, child_names.into_iter());
                    let prev_had_err = std::mem::replace(&mut cur_had_err, false);
                    stack.push(RemoveFrame { dir_fd: Some(prev_fd), ino: prev_ino, entries: prev_entries, had_err: prev_had_err, child_name: name });
                    if let Some(evict) = stack.len().checked_sub(MAX_OPEN_DIR_FDS) {
                        stack[evict].dir_fd = None;
                    }
                    ancestors.insert((anchor.dev, child_ino));
                }
                Err(e) => record_err(&mut first_err, &mut cur_had_err, e),
            }
        }

        if !cur_had_err
            && deferred_seen
            && let Some(deferred) = defer_root_file
        {
            match stat_child_entry(lane, cur_fd.as_fd(), deferred, anchor) {
                Ok(ChildEntry::Missing) => {}
                Ok(ChildEntry::MountBoundary) => {
                    record_err(
                        &mut first_err,
                        &mut cur_had_err,
                        io::Error::new(io::ErrorKind::InvalidInput, "refusing to cross mount point in shadow directory"),
                    );
                }
                Ok(ChildEntry::File { ino, size, nlink }) => match rustix::fs::unlinkat(&cur_fd, deferred, AtFlags::empty()) {
                    Ok(()) => {
                        let account = unlinked_inodes.entry((anchor.dev, ino)).or_insert(InodeAccount { size, nlink, unlinked_links: 0 });
                        account.unlinked_links = account.unlinked_links.saturating_add(1);
                        account.nlink = account.nlink.max(nlink);
                    }
                    Err(Errno::NOENT) => {}
                    Err(e) => record_err(&mut first_err, &mut cur_had_err, io::Error::from(e)),
                },
                Ok(ChildEntry::Other) => match rustix::fs::unlinkat(&cur_fd, deferred, AtFlags::empty()) {
                    Ok(()) | Err(Errno::NOENT) => {}
                    Err(e) => record_err(&mut first_err, &mut cur_had_err, io::Error::from(e)),
                },
                Ok(ChildEntry::Directory { .. }) => {
                    record_err(
                        &mut first_err,
                        &mut cur_had_err,
                        io::Error::new(io::ErrorKind::InvalidInput, "refusing to unlink directory as deferred shadow file"),
                    );
                }
                Err(e) => record_err(&mut first_err, &mut cur_had_err, e),
            }
        }

        drop(cur_fd);
        if !cur_had_err {
            match rustix::fs::unlinkat(&store_fd, hash_cstr, AtFlags::REMOVEDIR) {
                Ok(()) | Err(Errno::NOENT) => {}
                Err(e) => record_err(&mut first_err, &mut cur_had_err, io::Error::from(e)),
            }
        }
        Ok((exclusive_freed_bytes(&unlinked_inodes), first_err))
    }

    pub(super) fn list_shadow_dirs<L: mixdog_statefile::IoLane>(lane: &InLane<L>, store_dir: &Path) -> io::Result<Vec<String>> {
        let (store_fd, store_stat) = match open_store_dir_readable(lane, store_dir)? {
            StoreOpen::Opened(fd, st) => (fd, st),
            StoreOpen::Missing => return Ok(Vec::new()),
            StoreOpen::Invalid => {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "refusing to scan non-directory or link snapshot store"));
            }
        };
        let anchor = UnixMountAnchor::from_fd(lane, store_fd.as_fd(), &store_stat)?;
        let names = read_dir_names(lane, store_fd.as_fd())?;
        let mut dirs = Vec::new();
        for name in names {
            let os_name = std::ffi::OsStr::from_bytes(name.as_bytes());
            if !super::is_valid_shadow_dir_name(os_name) {
                continue;
            }
            if let ChildDirOpen::Opened { .. } = open_child_dir_no_xdev(lane, store_fd.as_fd(), &name, anchor)?
                && let Ok(text) = name.into_string()
            {
                dirs.push(text);
            }
        }
        dirs.sort();
        Ok(dirs)
    }

    pub(super) fn measure_shadow_tree<L: mixdog_statefile::IoLane>(lane: &InLane<L>, store_dir: &Path, target_dir: &Path) -> io::Result<(bool, u64)> {
        let target = validate_shadow_target(store_dir, target_dir)?;
        let hash_cstr = shadow_target_cstr(&target)?;
        let (store_fd, store_stat) = match open_store_dir(lane, store_dir)? {
            StoreOpen::Opened(fd, st) => (fd, st),
            StoreOpen::Missing | StoreOpen::Invalid => return Ok((false, 0)),
        };
        let anchor = UnixMountAnchor::from_fd(lane, store_fd.as_fd(), &store_stat)?;
        let (root_fd, root_ino) = match open_child_dir_no_xdev(lane, store_fd.as_fd(), &hash_cstr, anchor)? {
            ChildDirOpen::Opened { fd, ino } => (fd, ino),
            ChildDirOpen::Missing | ChildDirOpen::NotDirOrLink | ChildDirOpen::MountBoundary => return Ok((false, 0)),
        };
        let bytes = unix_measure_dir(lane, root_fd.as_fd(), root_ino, anchor, false)?;
        Ok((true, bytes))
    }

    pub(super) fn remove_shadow_tree<L: mixdog_statefile::WriteLane>(
        lane: &InLane<L>,
        store_dir: &Path,
        target_dir: &Path,
    ) -> io::Result<(u64, Option<io::Error>)> {
        remove_shadow_tree_with_hook(lane, store_dir, target_dir, || {})
    }

    pub(super) fn remove_shadow_tree_deferring<L: mixdog_statefile::WriteLane>(
        lane: &InLane<L>,
        store_dir: &Path,
        target_dir: &Path,
        defer_root_file: Option<&str>,
    ) -> io::Result<(u64, Option<io::Error>)> {
        let deferred = match defer_root_file {
            Some(name) => Some(
                CString::new(super::validate_deferred_file_name(name)?.as_bytes())
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "deferred shadow file name contains NUL"))?,
            ),
            None => None,
        };
        remove_shadow_tree_inner(lane, store_dir, target_dir, deferred.as_deref(), || {})
    }

    pub(super) fn remove_shadow_tree_with_hook<L: mixdog_statefile::WriteLane>(
        lane: &InLane<L>,
        store_dir: &Path,
        target_dir: &Path,
        after_preflight: impl FnOnce(),
    ) -> io::Result<(u64, Option<io::Error>)> {
        remove_shadow_tree_inner(lane, store_dir, target_dir, None, after_preflight)
    }

    fn remove_shadow_tree_inner<L: mixdog_statefile::WriteLane>(
        lane: &InLane<L>,
        store_dir: &Path,
        target_dir: &Path,
        defer_root_file: Option<&CStr>,
        after_preflight: impl FnOnce(),
    ) -> io::Result<(u64, Option<io::Error>)> {
        let target = validate_shadow_target(store_dir, target_dir)?;
        let hash_cstr = shadow_target_cstr(&target)?;
        let (store_fd, store_stat) = match open_store_dir(lane, store_dir)? {
            StoreOpen::Opened(fd, st) => (fd, st),
            StoreOpen::Missing => return Ok((0, None)),
            StoreOpen::Invalid => {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "refusing to remove through non-directory or link snapshot store"));
            }
        };
        let anchor = UnixMountAnchor::from_fd(lane, store_fd.as_fd(), &store_stat)?;
        let (root_fd, root_ino) = match open_child_dir_no_xdev(lane, store_fd.as_fd(), &hash_cstr, anchor)? {
            ChildDirOpen::Opened { fd, ino } => (fd, ino),
            ChildDirOpen::Missing => return Ok((0, None)),
            ChildDirOpen::NotDirOrLink => {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "refusing to remove non-directory or link shadow target"));
            }
            ChildDirOpen::MountBoundary => {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "refusing to remove mount point as shadow target"));
            }
        };

        let _ = unix_measure_dir(lane, root_fd.as_fd(), root_ino, anchor, true)?;
        after_preflight();
        unix_remove_dir(lane, store_fd, &hash_cstr, root_fd, root_ino, anchor, defer_root_file)
    }
}

#[cfg(not(unix))]
fn measure_tree_bytes<L: mixdog_statefile::IoLane>(lane: &InLane<L>, root: &Path) -> std::io::Result<u64> {
    let mut logical_bytes: u64 = 0;
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        mixdog_rt::job_progress();
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if missing(&e) => continue,
            Err(e) => return Err(e),
        };
        for entry in entries {
            mixdog_rt::job_progress();
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) if missing(&e) => continue,
                Err(e) => return Err(e),
            };
            let path = dir.join(entry.file_name());
            let meta = match mixdog_statefile::symlink_metadata(lane, &path) {
                Ok(meta) => meta,
                Err(e) if missing(&e) => continue,
                Err(e) => return Err(e),
            };
            if is_link_or_reparse(&meta) {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                logical_bytes = logical_bytes.saturating_add(meta.len());
            }
        }
    }

    Ok(logical_bytes)
}

#[cfg(unix)]
fn list_shadow_dirs_with<L: mixdog_statefile::IoLane>(lane: &InLane<L>, store_dir: &Path) -> std::io::Result<Vec<String>> {
    unix_shadow_tree::list_shadow_dirs(lane, store_dir)
}

#[cfg(not(unix))]
fn list_shadow_dirs_with<L: mixdog_statefile::IoLane>(lane: &InLane<L>, store_dir: &Path) -> std::io::Result<Vec<String>> {
    if store_dir.as_os_str().is_empty() {
        return Ok(Vec::new());
    }
    let store_meta = match mixdog_statefile::symlink_metadata(lane, store_dir) {
        Ok(meta) => meta,
        Err(e) if missing(&e) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    if is_link_or_reparse(&store_meta) || !store_meta.is_dir() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "refusing to scan non-directory or link snapshot store"));
    }
    let entries = match std::fs::read_dir(store_dir) {
        Ok(entries) => entries,
        Err(e) if missing(&e) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut dirs = Vec::new();
    for entry in entries {
        mixdog_rt::job_progress();
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) if missing(&e) => continue,
            Err(e) => return Err(e),
        };
        let file_name = entry.file_name();
        if !is_valid_shadow_dir_name(&file_name) {
            continue;
        }
        let child = store_dir.join(&file_name);
        let meta = match mixdog_statefile::symlink_metadata(lane, &child) {
            Ok(meta) => meta,
            Err(e) if missing(&e) => continue,
            Err(e) => return Err(e),
        };
        if is_link_or_reparse(&meta) || !meta.is_dir() || mixdog_statefile::link_below(lane, store_dir, &child).is_some() {
            continue;
        }
        if let Some(text) = file_name.to_str() {
            dirs.push(text.to_owned());
        }
    }
    dirs.sort();
    Ok(dirs)
}

#[cfg(unix)]
fn measure_shadow_tree_with<L: mixdog_statefile::IoLane>(lane: &InLane<L>, store_dir: &Path, target_dir: &Path) -> std::io::Result<(bool, u64)> {
    unix_shadow_tree::measure_shadow_tree(lane, store_dir, target_dir)
}

#[cfg(not(unix))]
fn measure_shadow_tree_with<L: mixdog_statefile::IoLane>(lane: &InLane<L>, store_dir: &Path, target_dir: &Path) -> std::io::Result<(bool, u64)> {
    let target = validate_shadow_target(store_dir, target_dir)?;
    let store_meta = match mixdog_statefile::symlink_metadata(lane, store_dir) {
        Ok(meta) => meta,
        Err(e) if missing(&e) => return Ok((false, 0)),
        Err(e) => return Err(e),
    };
    if is_link_or_reparse(&store_meta) || !store_meta.is_dir() {
        return Ok((false, 0));
    }
    let root_meta = match mixdog_statefile::symlink_metadata(lane, &target) {
        Ok(meta) => meta,
        Err(e) if missing(&e) => return Ok((false, 0)),
        Err(e) => return Err(e),
    };
    if is_link_or_reparse(&root_meta) || !root_meta.is_dir() || mixdog_statefile::link_below(lane, store_dir, &target).is_some() {
        return Ok((false, 0));
    }

    let measured = measure_tree_bytes(lane, &target)?;
    Ok((true, measured))
}

#[cfg(unix)]
fn remove_shadow_tree_with<L: mixdog_statefile::WriteLane>(
    lane: &InLane<L>,
    store_dir: &Path,
    target_dir: &Path,
) -> std::io::Result<(u64, Option<std::io::Error>)> {
    unix_shadow_tree::remove_shadow_tree(lane, store_dir, target_dir)
}

#[cfg(unix)]
fn remove_shadow_tree_deferring_with<L: mixdog_statefile::WriteLane>(
    lane: &InLane<L>,
    store_dir: &Path,
    target_dir: &Path,
    defer_root_file: Option<&str>,
) -> std::io::Result<(u64, Option<std::io::Error>)> {
    unix_shadow_tree::remove_shadow_tree_deferring(lane, store_dir, target_dir, defer_root_file)
}

#[cfg(not(unix))]
fn remove_shadow_tree_with<L: mixdog_statefile::WriteLane>(
    lane: &InLane<L>,
    store_dir: &Path,
    target_dir: &Path,
) -> std::io::Result<(u64, Option<std::io::Error>)> {
    remove_shadow_tree_deferring_with(lane, store_dir, target_dir, None)
}

#[cfg(not(unix))]
fn remove_shadow_tree_deferring_with<L: mixdog_statefile::WriteLane>(
    lane: &InLane<L>,
    store_dir: &Path,
    target_dir: &Path,
    defer_root_file: Option<&str>,
) -> std::io::Result<(u64, Option<std::io::Error>)> {
    let target = validate_shadow_target(store_dir, target_dir)?;
    let deferred_name = defer_root_file.map(validate_deferred_file_name).transpose()?.map(std::ffi::OsStr::to_os_string);
    let store_meta = match mixdog_statefile::symlink_metadata(lane, store_dir) {
        Ok(meta) => meta,
        Err(e) if missing(&e) => return Ok((0, None)),
        Err(e) => return Err(e),
    };
    if is_link_or_reparse(&store_meta) || !store_meta.is_dir() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "refusing to remove through non-directory or link snapshot store"));
    }
    let root_meta = match mixdog_statefile::symlink_metadata(lane, &target) {
        Ok(meta) => meta,
        Err(e) if missing(&e) => return Ok((0, None)),
        Err(e) => return Err(e),
    };
    if is_link_or_reparse(&root_meta) || !root_meta.is_dir() || mixdog_statefile::link_below(lane, store_dir, &target).is_some() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "refusing to remove non-directory or link shadow target"));
    }

    let before = measure_tree_bytes(lane, &target)?;
    mixdog_rt::job_progress();
    let Some(deferred) = deferred_name else {
        return match mixdog_statefile::remove_dir_all(lane, &target) {
            Ok(()) => Ok((before, None)),
            Err(e) if missing(&e) => Ok((0, None)),
            Err(err) => {
                let after = match mixdog_statefile::symlink_metadata(lane, &target) {
                    Ok(meta) if !is_link_or_reparse(&meta) && meta.is_dir() => measure_tree_bytes(lane, &target).unwrap_or(before),
                    Err(e) if missing(&e) => 0,
                    _ => before,
                };
                Ok((before.saturating_sub(after), Some(err)))
            }
        };
    };

    let mut first_err: Option<std::io::Error> = None;
    let mut deferred_seen = false;
    match std::fs::read_dir(&target) {
        Err(e) if missing(&e) => return Ok((0, None)),
        Err(e) => first_err = Some(e),
        Ok(entries) => {
            for entry in entries {
                mixdog_rt::job_progress();
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(e) if missing(&e) => continue,
                    Err(e) => {
                        if first_err.is_none() {
                            first_err = Some(e);
                        }
                        continue;
                    }
                };
                let file_name = entry.file_name();
                if file_name == deferred {
                    deferred_seen = true;
                    continue;
                }
                let entry_path = target.join(&file_name);
                let meta = match mixdog_statefile::symlink_metadata(lane, &entry_path) {
                    Ok(meta) => meta,
                    Err(e) if missing(&e) => continue,
                    Err(e) => {
                        if first_err.is_none() {
                            first_err = Some(e);
                        }
                        continue;
                    }
                };
                let res = if !is_link_or_reparse(&meta) && meta.is_dir() {
                    mixdog_statefile::remove_dir_all(lane, &entry_path)
                } else if meta.is_dir() {
                    std::fs::remove_dir(&entry_path)
                } else {
                    mixdog_statefile::remove_file(lane, &entry_path)
                };
                if let Err(e) = res
                    && !missing(&e)
                    && first_err.is_none()
                {
                    first_err = Some(e);
                }
            }
        }
    }

    if first_err.is_none() {
        if deferred_seen {
            let deferred_path = target.join(&deferred);
            match mixdog_statefile::symlink_metadata(lane, &deferred_path) {
                Ok(meta) if !is_link_or_reparse(&meta) && meta.is_dir() => {
                    first_err = Some(std::io::Error::new(std::io::ErrorKind::InvalidInput, "refusing to unlink directory as deferred shadow file"));
                }
                Ok(meta) => {
                    let res = if meta.is_dir() { std::fs::remove_dir(&deferred_path) } else { mixdog_statefile::remove_file(lane, &deferred_path) };
                    if let Err(e) = res
                        && !missing(&e)
                    {
                        first_err = Some(e);
                    }
                }
                Err(e) if missing(&e) => {}
                Err(e) => first_err = Some(e),
            }
        }
        if first_err.is_none()
            && let Err(e) = std::fs::remove_dir(&target)
            && !missing(&e)
        {
            first_err = Some(e);
        }
    }

    if let Some(err) = first_err {
        let after = match mixdog_statefile::symlink_metadata(lane, &target) {
            Ok(meta) if !is_link_or_reparse(&meta) && meta.is_dir() => measure_tree_bytes(lane, &target).unwrap_or(before),
            Err(e) if missing(&e) => 0,
            _ => before,
        };
        Ok((before.saturating_sub(after), Some(err)))
    } else {
        Ok((before, None))
    }
}

#[cfg(test)]
mod shadow_tree_tests {
    use super::*;

    const HASH_A: &str = "0123456789abcdef01234567";
    const HASH_B: &str = "aaaaaaaaaaaaaaaaaaaaaaaa";
    const HASH_C: &str = "fedcba9876543210fedcba98";

    #[test]
    fn validate_shadow_target_enforces_direct_hex_child() {
        let store = Path::new("/data/turn-worktree-snapshots-v1");
        assert_eq!(validate_shadow_target(store, &store.join(HASH_A)).unwrap(), store.join(HASH_A));

        let bad_cases = [
            (Path::new(""), PathBuf::from(HASH_A)),
            (store, store.to_path_buf()),
            (store, store.join(HASH_A).join(HASH_B)),
            (store, store.join("..").join(HASH_A)),
            (store, store.join("sub").join("..").join(HASH_A)),
            (store, Path::new("/other").join(HASH_A)),
            (store, store.join("0123456789ABCDEF01234567")),
            (store, store.join("0123456789abcdef0123456")),
            (store, store.join("0123456789abcdef012345678")),
            (store, store.join("0123456789abcdef0123456g")),
        ];
        for (base, target) in bad_cases {
            let err = validate_shadow_target(base, &target).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput, "expected InvalidInput for {target:?}");
        }
    }

    #[test]
    fn fdinfo_mnt_id_parser_extracts_mount_id() {
        let sample = "pos:\t0\nflags:\t02100000\nmnt_id:\t42\nino:\t12345\n";
        assert_eq!(parse_fdinfo_mnt_id(sample), Some(42));
        assert_eq!(parse_fdinfo_mnt_id("mnt_id:   9001\r\n"), Some(9001));
        assert_eq!(parse_fdinfo_mnt_id("pos:\t0\nino:\t7\n"), None);
        assert_eq!(parse_fdinfo_mnt_id("mnt_id:\tnot-a-number\n"), None);
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shadow_tree_unix_mount_boundary_and_after_preflight_swap_never_traverse_outside() {
        use std::ffi::CString;
        use std::os::fd::AsFd;

        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), vec![b's'; 100]).unwrap();

        let disk = LaneDisk::new(mixdog_rt::testing::tokens());

        // Symlink and regular file at store_dir itself are refused without touching the real store.
        let real_shadow = store.join(HASH_C);
        std::fs::create_dir_all(&real_shadow).unwrap();
        std::fs::write(real_shadow.join("keep.bin"), vec![b'k'; 25]).unwrap();
        let link_store = dir.path().join("link-store");
        std::os::unix::fs::symlink(&store, &link_store).unwrap();
        assert_eq!(disk.measure_shadow_tree(&link_store, &link_store.join(HASH_C)).await.unwrap(), (false, 0));
        let err = disk.remove_shadow_tree(&link_store, &link_store.join(HASH_C)).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert!(real_shadow.join("keep.bin").exists());
        std::fs::remove_file(&link_store).unwrap();

        let file_store = dir.path().join("file-store");
        std::fs::write(&file_store, b"not a dir").unwrap();
        assert_eq!(disk.measure_shadow_tree(&file_store, &file_store.join(HASH_C)).await.unwrap(), (false, 0));
        let err = disk.remove_shadow_tree(&file_store, &file_store.join(HASH_C)).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);

        // Regular file at hash target is refused; missing store or target is a no-op.
        let file_target = store.join(HASH_A);
        std::fs::write(&file_target, b"file").unwrap();
        assert_eq!(disk.measure_shadow_tree(&store, &file_target).await.unwrap(), (false, 0));
        let err = disk.remove_shadow_tree(&store, &file_target).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        std::fs::remove_file(&file_target).unwrap();
        assert_eq!(disk.remove_shadow_tree(&store, &store.join(HASH_A)).await.unwrap().0, 0);
        assert_eq!(disk.remove_shadow_tree(&dir.path().join("missing-store"), &dir.path().join("missing-store").join(HASH_A)).await.unwrap().0, 0);

        // Descriptor-relative mount-boundary enforcement: mismatched device/mount anchor rejects
        // child descent, skips on measure, refuses on preflight, and leaves mounted files intact on remove.
        let shadow = store.join(HASH_A);
        let sub = shadow.join("bind_sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("outside.bin"), vec![2u8; 300]).unwrap();

        let store_check = store.clone();
        let shadow_check = shadow.clone();
        disk.durable(move |lane| {
            let store_fd = rustix::fs::open(
                &store_check,
                rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::CLOEXEC,
                rustix::fs::Mode::empty(),
            )
            .unwrap();
            let store_st = rustix::fs::fstat(&store_fd).unwrap();
            let real_anchor = unix_shadow_tree::UnixMountAnchor::from_fd(lane, store_fd.as_fd(), &store_st).unwrap();
            let wrong_dev_anchor = real_anchor.with_dev(real_anchor.dev ^ 1);

            let opened = unix_shadow_tree::open_child_dir_no_xdev(lane, store_fd.as_fd(), &CString::new(HASH_A).unwrap(), wrong_dev_anchor).unwrap();
            assert!(matches!(opened, unix_shadow_tree::ChildDirOpen::MountBoundary));

            #[cfg(target_os = "linux")]
            {
                use std::os::fd::AsRawFd;
                if let Ok(fdinfo) = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", store_fd.as_raw_fd())) {
                    assert_eq!(real_anchor.mnt_id, parse_fdinfo_mnt_id(&fdinfo));
                }
                if real_anchor.mnt_id.is_some() {
                    assert!(unix_shadow_tree::verify_opened_dir_mount(lane, store_fd.as_fd(), &store_st, real_anchor, false).unwrap());
                }
                let wrong_mnt_anchor = unix_shadow_tree::UnixMountAnchor { mnt_id: real_anchor.mnt_id.map(|id| id.wrapping_add(1)), ..real_anchor };
                assert!(!unix_shadow_tree::verify_opened_dir_mount(lane, store_fd.as_fd(), &store_st, wrong_mnt_anchor, false).unwrap());
                let missing_mnt_anchor = unix_shadow_tree::UnixMountAnchor { mnt_id: None, ..real_anchor };
                assert!(!unix_shadow_tree::verify_opened_dir_mount(lane, store_fd.as_fd(), &store_st, missing_mnt_anchor, false).unwrap());
            }

            let root_fd = rustix::fs::open(
                &shadow_check,
                rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::CLOEXEC,
                rustix::fs::Mode::empty(),
            )
            .unwrap();
            let root_st = rustix::fs::fstat(&root_fd).unwrap();
            #[allow(clippy::unnecessary_cast)]
            let root_ino = root_st.st_ino as u64;

            assert_eq!(unix_shadow_tree::unix_measure_dir(lane, root_fd.as_fd(), root_ino, wrong_dev_anchor, false).unwrap(), 0);
            let preflight_err = unix_shadow_tree::unix_measure_dir(lane, root_fd.as_fd(), root_ino, wrong_dev_anchor, true).unwrap_err();
            assert_eq!(preflight_err.kind(), std::io::ErrorKind::InvalidInput);

            let (freed, remove_err) =
                unix_shadow_tree::unix_remove_dir(lane, store_fd, &CString::new(HASH_A).unwrap(), root_fd, root_ino, wrong_dev_anchor, None).unwrap();
            assert_eq!(freed, 0);
            assert_eq!(remove_err.expect("mount boundary must report error").kind(), std::io::ErrorKind::InvalidInput);
        })
        .await
        .unwrap();
        assert_eq!(std::fs::read(sub.join("outside.bin")).unwrap().len(), 300);

        // Post-preflight swap race: replacing a subdirectory with a symlink between preflight and
        // deletion never traverses into the symlink target.
        let race_shadow = store.join(HASH_B);
        let race_sub = race_shadow.join("sub");
        std::fs::create_dir_all(&race_sub).unwrap();
        std::fs::write(race_shadow.join("own.bin"), vec![1u8; 33]).unwrap();
        std::fs::write(race_sub.join("inner.bin"), vec![2u8; 44]).unwrap();

        let store_race = store.clone();
        let shadow_race = race_shadow.clone();
        let sub_race = race_sub.clone();
        let outside_race = outside.clone();
        let parked = dir.path().join("parked-sub");
        let (freed_race, err_race) = disk
            .durable(move |lane| {
                unix_shadow_tree::remove_shadow_tree_with_hook(lane, &store_race, &shadow_race, || {
                    std::fs::rename(&sub_race, &parked).unwrap();
                    std::os::unix::fs::symlink(&outside_race, &sub_race).unwrap();
                })
            })
            .await
            .unwrap()
            .unwrap();
        assert!(err_race.is_none());
        assert_eq!(freed_race, 33);
        assert!(!race_shadow.exists());
        assert_eq!(std::fs::read(outside.join("secret.txt")).unwrap().len(), 100);
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shadow_tree_unix_deep_tree_and_partial_hardlink_accounting() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        let deep_shadow = store.join(HASH_A);
        let mut cursor = deep_shadow.clone();
        for depth in 0..72 {
            cursor = cursor.join(format!("d{depth:02}"));
        }
        std::fs::create_dir_all(&cursor).unwrap();
        std::fs::write(cursor.join("leaf.bin"), vec![b'x'; 55]).unwrap();

        let disk = LaneDisk::new(mixdog_rt::testing::tokens());
        assert_eq!(disk.measure_shadow_tree(&store, &deep_shadow).await.unwrap(), (true, 55));
        let (freed, err) = disk.remove_shadow_tree(&store, &deep_shadow).await.unwrap();
        assert!(err.is_none());
        assert_eq!(freed, 55);
        assert!(!deep_shadow.exists());

        // Internal hardlink pair where one link is removable and the other is blocked by 0o555:
        // freed bytes stays 0 until the last link is actually unlinked.
        let hl_shadow = store.join(HASH_B);
        let locked_dir = hl_shadow.join("locked");
        std::fs::create_dir_all(&locked_dir).unwrap();
        let pair_a = hl_shadow.join("pair_a.bin");
        let pair_b = locked_dir.join("pair_b.bin");
        std::fs::write(&pair_a, vec![b'h'; 120]).unwrap();
        std::fs::hard_link(&pair_a, &pair_b).unwrap();

        std::fs::set_permissions(&locked_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        if std::fs::File::create(locked_dir.join(".root_probe")).is_ok() {
            let _ = std::fs::remove_file(locked_dir.join(".root_probe"));
            let _ = std::fs::set_permissions(&locked_dir, std::fs::Permissions::from_mode(0o755));
            return;
        }

        let (freed_partial, partial_err) = disk.remove_shadow_tree(&store, &hl_shadow).await.unwrap();
        assert!(partial_err.is_some());
        assert_eq!(freed_partial, 0);
        assert_eq!(disk.measure_shadow_tree(&store, &hl_shadow).await.unwrap(), (true, 120));

        std::fs::set_permissions(&locked_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (freed_rest, rest_err) = disk.remove_shadow_tree(&store, &hl_shadow).await.unwrap();
        assert!(rest_err.is_none());
        assert_eq!(freed_rest, 120);
        assert!(!hl_shadow.exists());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shadow_tree_linux_real_bind_mount_before_and_after_preflight_never_deletes_source() {
        struct UnmountGuard(PathBuf);
        impl Drop for UnmountGuard {
            fn drop(&mut self) {
                let _ = std::process::Command::new("umount").arg(&self.0).status();
            }
        }
        fn try_bind_mount(src: &Path, dst: &Path) -> Option<UnmountGuard> {
            let status = std::process::Command::new("mount").arg("--bind").arg(src).arg(dst).status().ok()?;
            status.success().then(|| UnmountGuard(dst.to_path_buf()))
        }

        let dir = tempfile::tempdir().unwrap();
        let probe_src = dir.path().join("probe-src");
        let probe_dst = dir.path().join("probe-dst");
        std::fs::create_dir_all(&probe_src).unwrap();
        std::fs::create_dir_all(&probe_dst).unwrap();
        let Some(probe_guard) = try_bind_mount(&probe_src, &probe_dst) else {
            return;
        };
        drop(probe_guard);

        let store = dir.path().join("store");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), vec![b's'; 100]).unwrap();
        let outside_file = dir.path().join("outside-file.txt");
        std::fs::write(&outside_file, vec![b'f'; 70]).unwrap();

        let disk = LaneDisk::new(mixdog_rt::testing::tokens());

        // 1. Same-device bind mount at hash root itself.
        let mount_root = store.join(HASH_A);
        std::fs::create_dir_all(&mount_root).unwrap();
        {
            let _guard = try_bind_mount(&outside, &mount_root).expect("bind mount at root");
            assert_eq!(disk.measure_shadow_tree(&store, &mount_root).await.unwrap(), (false, 0));
            let err = disk.remove_shadow_tree(&store, &mount_root).await.unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
            assert_eq!(std::fs::read(outside.join("secret.txt")).unwrap().len(), 100);
        }

        // 2. Pre-existing same-device bind mount below hash root + file bind mount.
        let pre_shadow = store.join(HASH_B);
        let pre_sub = pre_shadow.join("bind_sub");
        std::fs::create_dir_all(&pre_sub).unwrap();
        std::fs::write(pre_shadow.join("own.bin"), vec![1u8; 45]).unwrap();
        let pre_file = pre_shadow.join("packed-refs");
        std::fs::write(&pre_file, b"").unwrap();
        {
            let _dir_guard = try_bind_mount(&outside, &pre_sub).expect("bind mount subdir");
            let _file_guard = try_bind_mount(&outside_file, &pre_file).expect("bind mount file");
            assert_eq!(disk.measure_shadow_tree(&store, &pre_shadow).await.unwrap(), (true, 45));
            let err = disk.remove_shadow_tree(&store, &pre_shadow).await.unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
            assert!(pre_shadow.join("own.bin").exists());
            assert_eq!(std::fs::read(outside.join("secret.txt")).unwrap().len(), 100);
            assert_eq!(std::fs::read(&outside_file).unwrap().len(), 70);
        }

        // 3. Same-device bind mount appearing AFTER preflight and BEFORE deletion must never remove mounted source.
        let race_shadow = store.join(HASH_C);
        let race_sub = race_shadow.join("bind_sub");
        std::fs::create_dir_all(&race_sub).unwrap();
        std::fs::write(race_shadow.join("own.bin"), vec![1u8; 20]).unwrap();
        let guard_slot: std::sync::Arc<std::sync::Mutex<Option<UnmountGuard>>> = std::sync::Arc::new(std::sync::Mutex::new(None));
        let guard_hook = std::sync::Arc::clone(&guard_slot);
        let store_race = store.clone();
        let shadow_race = race_shadow.clone();
        let sub_race = race_sub.clone();
        let outside_race = outside.clone();
        let (_, race_err) = disk
            .durable(move |lane| {
                unix_shadow_tree::remove_shadow_tree_with_hook(lane, &store_race, &shadow_race, || {
                    let guard = try_bind_mount(&outside_race, &sub_race).expect("post-preflight bind mount");
                    *guard_hook.lock().unwrap() = Some(guard);
                })
            })
            .await
            .unwrap()
            .unwrap();
        let err = race_err.expect("post-preflight bind mount must report refusal error");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(std::fs::read(outside.join("secret.txt")).unwrap().len(), 100);
        drop(guard_slot.lock().unwrap().take());
    }

    #[cfg(windows)]
    fn make_junction(link: &Path, target: &Path) {
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("cmd").creation_flags(0x0800_0000).args(["/D", "/C", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
        assert!(out.status.success(), "mklink /J failed: {}", String::from_utf8_lossy(&out.stderr));
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shadow_tree_windows_junction_at_root_and_below() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), vec![b's'; 100]).unwrap();

        let disk = LaneDisk::new(mixdog_rt::testing::tokens());

        // Junction at the hash root: measure reports absent and remove refuses without touching outside.
        let junc_root = store.join(HASH_A);
        make_junction(&junc_root, &outside);
        assert_eq!(disk.measure_shadow_tree(&store, &junc_root).await.unwrap(), (false, 0));
        let err = disk.remove_shadow_tree(&store, &junc_root).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(std::fs::read(outside.join("secret.txt")).unwrap().len(), 100);
        let _ = std::fs::remove_dir(&junc_root);

        // Junction below the hash root: measure ignores it and remove deletes only the shadow dir + junction itself.
        let shadow = store.join(HASH_B);
        std::fs::create_dir_all(&shadow).unwrap();
        std::fs::write(shadow.join("own.bin"), vec![b'o'; 50]).unwrap();
        make_junction(&shadow.join("junc_sub"), &outside);
        assert_eq!(disk.measure_shadow_tree(&store, &shadow).await.unwrap(), (true, 50));
        let (freed, first_err) = disk.remove_shadow_tree(&store, &shadow).await.unwrap();
        assert!(first_err.is_none());
        assert_eq!(freed, 50);
        assert!(!shadow.exists());
        assert_eq!(std::fs::read(outside.join("secret.txt")).unwrap().len(), 100);

        // Junction at store_dir itself: measure reports absent and remove refuses without touching real store.
        let real_shadow = store.join(HASH_C);
        std::fs::create_dir_all(&real_shadow).unwrap();
        std::fs::write(real_shadow.join("keep.bin"), vec![b'k'; 25]).unwrap();
        let link_store = dir.path().join("link-store");
        make_junction(&link_store, &store);
        assert_eq!(disk.measure_shadow_tree(&link_store, &link_store.join(HASH_C)).await.unwrap(), (false, 0));
        let err = disk.remove_shadow_tree(&link_store, &link_store.join(HASH_C)).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert!(real_shadow.join("keep.bin").exists());
        let _ = std::fs::remove_dir(&link_store);
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shadow_tree_windows_readonly_hardlink_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        let shadow = store.join(HASH_A);
        std::fs::create_dir_all(&shadow).unwrap();
        std::fs::write(shadow.join("own.bin"), vec![b'a'; 40]).unwrap();

        let external = dir.path().join("external-ro.bin");
        std::fs::write(&external, b"readonly shared bytes").unwrap();
        let mut ro = std::fs::metadata(&external).unwrap().permissions();
        ro.set_readonly(true);
        std::fs::set_permissions(&external, ro).unwrap();
        std::fs::hard_link(&external, shadow.join("shared.bin")).unwrap();

        let disk = LaneDisk::new(mixdog_rt::testing::tokens());
        let (freed, first_err) = disk.remove_shadow_tree(&store, &shadow).await.unwrap();
        assert!(first_err.is_none());
        assert!(freed >= 40);
        assert!(!shadow.exists());
        assert_eq!(std::fs::read(&external).unwrap(), b"readonly shared bytes");
        assert!(std::fs::metadata(&external).unwrap().permissions().readonly());

        let mut rw = std::fs::metadata(&external).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false, reason = "test cleanup: clear readonly on fixture before tempdir drop")]
        rw.set_readonly(false);
        let _ = std::fs::set_permissions(&external, rw);
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shadow_tree_unix_symlinks_lossless_names_and_hardlinks() {
        use std::os::unix::ffi::OsStringExt;
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), vec![b's'; 100]).unwrap();

        let disk = LaneDisk::new(mixdog_rt::testing::tokens());

        // Symlink at hash root is refused.
        let link_root = store.join(HASH_A);
        std::os::unix::fs::symlink(&outside, &link_root).unwrap();
        assert_eq!(disk.measure_shadow_tree(&store, &link_root).await.unwrap(), (false, 0));
        let err = disk.remove_shadow_tree(&store, &link_root).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert!(outside.join("secret.txt").exists());
        std::fs::remove_file(&link_root).unwrap();

        // Mixed tree: own file + internal hardlink pair + external readonly hardlink + inner symlink + lossless non-UTF-8 file.
        let shadow = store.join(HASH_B);
        std::fs::create_dir_all(&shadow).unwrap();
        std::fs::write(shadow.join("own.bin"), vec![b'o'; 40]).unwrap();
        std::fs::write(shadow.join("pair_a.bin"), vec![b'p'; 120]).unwrap();
        std::fs::hard_link(shadow.join("pair_a.bin"), shadow.join("pair_b.bin")).unwrap();
        std::os::unix::fs::symlink(&outside, shadow.join("inner_link")).unwrap();

        let raw_name = std::ffi::OsString::from_vec(b"raw\xffname.bin".to_vec());
        let non_utf8_bytes = match std::fs::write(shadow.join(&raw_name), vec![b'r'; 77]) {
            Ok(()) => 77u64,
            Err(_) if cfg!(target_os = "macos") => 0u64,
            Err(err) => panic!("failed to write non-UTF-8 test file: {err}"),
        };

        let external = dir.path().join("external-ro.bin");
        std::fs::write(&external, vec![b'e'; 90]).unwrap();
        std::fs::set_permissions(&external, std::fs::Permissions::from_mode(0o444)).unwrap();
        std::fs::hard_link(&external, shadow.join("shared.bin")).unwrap();

        // Unique bytes deduplicates pair_a/pair_b (120 once) and excludes inner_link target.
        assert_eq!(disk.measure_shadow_tree(&store, &shadow).await.unwrap(), (true, 40 + 120 + 90 + non_utf8_bytes));

        // Freed bytes excludes external hardlink (90) and keeps external intact + readonly.
        let (freed, first_err) = disk.remove_shadow_tree(&store, &shadow).await.unwrap();
        assert!(first_err.is_none());
        assert_eq!(freed, 40 + 120 + non_utf8_bytes);
        assert!(!shadow.exists());
        assert!(outside.join("secret.txt").exists());
        assert_eq!(std::fs::read(&external).unwrap().len(), 90);
        assert!(std::fs::metadata(&external).unwrap().permissions().readonly());

        // External-only hardlink reports 0 freed bytes.
        let ext_only = store.join(HASH_C);
        std::fs::create_dir_all(&ext_only).unwrap();
        std::fs::hard_link(&external, ext_only.join("shared.bin")).unwrap();
        assert_eq!(disk.measure_shadow_tree(&store, &ext_only).await.unwrap(), (true, 90));
        let (freed_ext, err_ext) = disk.remove_shadow_tree(&store, &ext_only).await.unwrap();
        assert!(err_ext.is_none());
        assert_eq!(freed_ext, 0);
        assert!(!ext_only.exists());
        assert_eq!(std::fs::read(&external).unwrap().len(), 90);

        let _ = std::fs::set_permissions(&external, std::fs::Permissions::from_mode(0o644));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shadow_tree_partial_failure_reports_error_and_exact_remaining() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        let shadow = store.join(HASH_A);
        let sub = shadow.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(shadow.join("removable.bin"), vec![b'a'; 600]).unwrap();
        let locked = sub.join("locked.bin");
        std::fs::write(&locked, vec![b'b'; 200]).unwrap();

        let disk = LaneDisk::new(mixdog_rt::testing::tokens());
        assert_eq!(disk.measure_shadow_tree(&store, &shadow).await.unwrap(), (true, 800));

        #[cfg(windows)]
        let lock_handle = {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_SHARE_READ only (denies FILE_SHARE_DELETE) so removal fails until closed.
            std::fs::OpenOptions::new().read(true).share_mode(1).open(&locked).unwrap()
        };

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o555)).unwrap();
            if std::fs::File::create(sub.join(".root_probe")).is_ok() {
                let _ = std::fs::remove_file(sub.join(".root_probe"));
                let _ = std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755));
                return;
            }
        }

        let (freed, first_err) = disk.remove_shadow_tree(&store, &shadow).await.unwrap();
        let err = first_err.expect("locked entry must report partial removal error");
        assert_ne!(err.kind(), std::io::ErrorKind::InvalidInput);
        let (still_exists, remaining) = disk.measure_shadow_tree(&store, &shadow).await.unwrap();
        assert!(still_exists);
        assert!(remaining >= 200);
        assert_eq!(freed + remaining, 800);

        #[cfg(windows)]
        drop(lock_handle);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let (freed2, second_err) = disk.remove_shadow_tree(&store, &shadow).await.unwrap();
        assert!(second_err.is_none());
        assert_eq!(freed2, remaining);
        assert_eq!(freed + freed2, 800);
        assert!(!shadow.exists());
        assert_eq!(disk.measure_shadow_tree(&store, &shadow).await.unwrap(), (false, 0));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn list_shadow_dirs_reads_confined_entries_and_rejects_link_store() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        let missing = dir.path().join("does-not-exist");
        std::fs::create_dir_all(store.join(HASH_B)).unwrap();
        std::fs::create_dir_all(store.join(HASH_A)).unwrap();
        std::fs::create_dir_all(store.join("not-a-shadow-hash")).unwrap();
        std::fs::write(store.join(HASH_C), b"regular-file").unwrap();

        let disk = LaneDisk::new(mixdog_rt::testing::tokens());
        assert!(disk.list_shadow_dirs(&missing).await.unwrap().is_empty());

        #[cfg(unix)]
        {
            const HASH_D: &str = "111111111111111111111111";
            let outside = dir.path().join("outside");
            std::fs::create_dir_all(&outside).unwrap();
            std::os::unix::fs::symlink(&outside, store.join(HASH_D)).unwrap();
            let store_link = dir.path().join("store-link");
            std::os::unix::fs::symlink(&store, &store_link).unwrap();
            let err = disk.list_shadow_dirs(&store_link).await.unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        }

        let listed = disk.list_shadow_dirs(&store).await.unwrap();
        assert_eq!(listed, vec![HASH_A.to_owned(), HASH_B.to_owned()]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remove_shadow_tree_deferring_preserves_marker_until_partial_failure_clears() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        let shadow = store.join(HASH_A);
        let sub = shadow.join("sub");
        let locked = sub.join("locked.bin");
        let marker = shadow.join("mixdog-shadow-ownership.json");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(shadow.join("aaa-first.bin"), vec![b'a'; 100]).unwrap();
        std::fs::write(&marker, b"{\"keep\":true}").unwrap();
        std::fs::write(shadow.join("zzz-last.bin"), vec![b'z'; 100]).unwrap();
        std::fs::write(&locked, vec![b'l'; 100]).unwrap();

        let disk = LaneDisk::new(mixdog_rt::testing::tokens());
        for bad in ["", ".", "..", "a/b", "a\\b", "a\0b"] {
            let err = disk.remove_shadow_tree_deferring(&store, &shadow, bad).await.unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput, "expected InvalidInput for {bad:?}");
        }

        #[cfg(windows)]
        let lock_handle = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new().read(true).share_mode(1).open(&locked).unwrap()
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o555)).unwrap();
            if std::fs::File::create(sub.join(".root_probe")).is_ok() {
                let _ = std::fs::remove_file(sub.join(".root_probe"));
                let _ = std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755));
                return;
            }
        }

        let (_, first_err) = disk.remove_shadow_tree_deferring(&store, &shadow, "mixdog-shadow-ownership.json").await.unwrap();
        assert!(first_err.is_some());
        assert!(!shadow.join("aaa-first.bin").exists());
        assert!(!shadow.join("zzz-last.bin").exists());
        assert_eq!(std::fs::read(&marker).unwrap(), b"{\"keep\":true}");

        #[cfg(windows)]
        drop(lock_handle);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let (_, second_err) = disk.remove_shadow_tree_deferring(&store, &shadow, "mixdog-shadow-ownership.json").await.unwrap();
        assert!(second_err.is_none());
        assert!(!shadow.exists());
    }
}
