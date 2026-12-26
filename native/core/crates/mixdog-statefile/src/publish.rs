//! Atomic publication of one file, in `atomic-file.mjs`'s order: a uniquely named temp file is
//! written and flushed through the handle that wrote it, the replaced version is kept as
//! `<file>.bak` when asked, then the temp is renamed over the target (or linked, for
//! create-only) and the directory is flushed when asked.

use std::fs::Metadata;
use std::io;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use mixdog_fsio::ReadProof;
use mixdog_fsio::Unlaned;
use mixdog_fsio::WriteProof;

use crate::access::Access;
use crate::access::create_new;
use crate::access::sync_dir;
use crate::lock::LockOpts;
use crate::lock::backoff_ms;
use crate::trace::record;

/// `atomic-file.mjs`'s option bag.
#[derive(Clone, Debug)]
pub struct Opts {
    /// Owner-only access, fixed when the file is created.
    pub secret: bool,
    /// Unix mode of a new file (default 0600).
    pub mode: u32,
    /// Keep the replaced version as `<file>.bak`.
    pub backup: bool,
    /// Which replaced content a backup takes; default: anything that is not NUL and blanks
    /// only (JSON writes: anything that parses).
    pub backup_accepts: Option<fn(&[u8]) -> bool>,
    /// Flush the file before publishing it (default true).
    pub fsync: bool,
    /// Flush the directory after publishing (default false).
    pub fsync_dir: bool,
    /// Publish only if the target does not exist.
    pub create_only: bool,
    /// `JSON.stringify(value, null, 0)` instead of two-space indentation.
    pub compact: bool,
    /// Hold the file's lock around the write.
    pub lock: bool,
    /// Lock wait; `None` is [`crate::default_timeout`].
    pub lock_timeout: Option<Duration>,
    /// How long a lock naming no owner lives before it is reclaimable (default 30 s).
    pub lock_stale: Option<Duration>,
    /// A lock naming no owner is never reclaimed.
    pub lock_strict_owner: bool,
    /// Restore `<file>.bak` over a damaged file (default true).
    pub restore_backup: bool,
    /// Leave a damaged file in place when there is no good backup.
    pub keep_without_backup: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Self {
            secret: false,
            mode: 0o600,
            backup: false,
            backup_accepts: None,
            fsync: true,
            fsync_dir: false,
            create_only: false,
            compact: false,
            lock: false,
            lock_timeout: None,
            lock_stale: None,
            lock_strict_owner: false,
            restore_backup: true,
            keep_without_backup: false,
        }
    }
}

impl Opts {
    fn access(&self) -> Access {
        if self.secret { Access::OwnerOnly } else { Access::Inherit }
    }

    pub(crate) fn lock_opts(&self) -> LockOpts {
        LockOpts { timeout: self.lock_timeout, stale: self.lock_stale, strict_owner: self.lock_strict_owner }
    }

    /// `backupWriteOpts`: a backup copy keeps the file's mode, access and fsync choice.
    pub(crate) fn backup_opts(&self) -> Opts {
        Opts { secret: self.secret, mode: self.mode, fsync: self.fsync, ..Opts::default() }
    }

    /// `restoreOpts`: a restored copy keeps the file's mode and access, and is always flushed:
    /// the caller's `fsync: false` does not reach it.
    pub(crate) fn restore_opts(&self) -> Opts {
        Opts { secret: self.secret, mode: self.mode, ..Opts::default() }
    }
}

/// The call of a publication that failed, named as `atomic-file.mjs`'s own `fs` call so a caller
/// can word the error as Node does.
#[derive(Debug)]
pub enum Step {
    /// `mkdirSync(dir, { recursive: true })`.
    Mkdir(PathBuf),
    /// `openSync(path, 'wx')` of the temp file, or `readFileSync` of the file being replaced.
    Open(PathBuf),
    /// `readFileSync` of a directory: the failing call is the `read` after the open.
    Read,
    /// `writeFileSync(fd, ..)`.
    Write,
    /// `fsyncSync(fd)`.
    Fsync,
    /// `renameSync(from, to)`.
    Rename(PathBuf, PathBuf),
    /// Linking a create-only file, or flushing the directory.
    Other,
}

/// `mkdirSync(dir, { recursive: true })`. Where a file sits in the way of a parent folder, Node
/// fails `ENOTDIR`; `create_dir_all` reports the file's own name as already existing.
fn make_dirs(proof: &impl WriteProof, dir: &Path) -> io::Result<()> {
    match mixdog_fsio::create_dir_all(proof, dir) {
        Err(_) if !mixdog_fsio::is_dir(proof, dir) && dir.ancestors().skip(1).any(|ancestor| mixdog_fsio::is_file(proof, ancestor)) => {
            Err(io::ErrorKind::NotADirectory.into())
        }
        other => other,
    }
}

/// A failed publication and the step it failed at.
#[derive(Debug)]
pub struct PublishFailure {
    pub step: Step,
    pub error: io::Error,
}

impl From<PublishFailure> for io::Error {
    fn from(failure: PublishFailure) -> Self {
        failure.error
    }
}

fn at(step: Step) -> impl FnOnce(io::Error) -> PublishFailure {
    move |error| PublishFailure { step, error }
}

/// What a publication did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Published {
    Written,
    /// Create-only, and the target already exists: left as it is.
    Exists,
}

/// `holdsNoData`: nothing but NUL and blanks, what a crash leaves of a file whose data never
/// reached disk.
pub fn holds_no_data(content: &[u8]) -> bool {
    content.iter().all(|b| matches!(b, 0 | b' ' | b'\t' | b'\n' | b'\r'))
}

/// `<name>.mixdog-tmp-<16 hex>` beside `path`; no leading dot, which cloud-sync drives refuse.
fn temp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(format!(".mixdog-tmp-{:016x}", rand::random::<u64>()));
    path.with_file_name(name)
}

fn parent(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

/// A filesystem refusing fsync (network and cloud-sync drives) answers with one of these;
/// durability is best-effort there.
fn fsync_refused(error: &io::Error, directory: bool) -> bool {
    #[cfg(unix)]
    {
        error.raw_os_error().is_some_and(|code| code == libc::EPERM || code == libc::ENOTSUP || code == libc::EINVAL || (directory && code == libc::EACCES))
    }
    #[cfg(windows)]
    {
        let _ = directory;
        matches!(error.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput)
    }
}

fn write_durable_with<P: WriteProof>(
    lane: &P,
    tmp: &Path,
    opts: &Opts,
    write: impl FnOnce(&mut mixdog_fsio::File) -> io::Result<()>,
) -> Result<(), PublishFailure> {
    record("create", &[tmp]);
    let mut file = create_new(lane, tmp, opts.access(), opts.mode).map_err(at(Step::Open(tmp.to_owned())))?;
    write(&mut file).map_err(at(Step::Write))?;
    if opts.fsync {
        record("fsync", &[tmp]);
        if let Err(error) = file.sync_all(lane)
            && !fsync_refused(&error, false)
        {
            return Err(PublishFailure { step: Step::Fsync, error });
        }
    }
    Ok(())
}

fn fsync_dir<P: WriteProof>(lane: &P, dir: &Path) -> io::Result<()> {
    record("open-dir", &[]);
    let synced = sync_dir(lane, dir).inspect(|()| record("fsync-dir", &[]));
    match synced {
        Err(error) if !fsync_refused(&error, true) => Err(error),
        _ => Ok(()),
    }
}

/// Retried on the same codes Node retries (`RETRY_CODES`): permission, busy and exists.
pub(crate) fn rename_retryable(error: &io::Error) -> bool {
    #[cfg(unix)]
    {
        error.raw_os_error().is_some_and(|c| c == libc::EPERM || c == libc::EACCES || c == libc::EBUSY || c == libc::EEXIST)
    }
    #[cfg(windows)]
    {
        // ACCESS_DENIED, SHARING_VIOLATION, LOCK_VIOLATION, FILE_EXISTS, ALREADY_EXISTS.
        error.raw_os_error().is_some_and(|c| matches!(c, 5 | 32 | 33 | 80 | 183))
    }
}

fn permission_refused(error: &io::Error) -> bool {
    #[cfg(unix)]
    {
        error.raw_os_error().is_some_and(|c| c == libc::EPERM || c == libc::EACCES)
    }
    #[cfg(windows)]
    {
        error.raw_os_error() == Some(5)
    }
}

/// Windows answers a refusal both for a sharing violation (clears in moments) and for renaming
/// over a read-only file (never clears); only the first is worth waiting for.
fn is_read_only_file(proof: &impl ReadProof, path: &Path) -> bool {
    let Ok(meta) = mixdog_fsio::metadata(proof, path) else { return false };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o200 == 0
    }
    #[cfg(windows)]
    {
        meta.permissions().readonly()
    }
}

/// The wait before attempt `attempt + 1`, or `None` when this error or attempt count ends the
/// loop (`nextRenameDelayMs`).
pub(crate) fn next_rename_delay(proof: &impl ReadProof, error: &io::Error, attempt: usize, dst: &Path) -> Option<Duration> {
    if !rename_retryable(error) || attempt >= 23 {
        return None;
    }
    if permission_refused(error) && is_read_only_file(proof, dst) {
        return None;
    }
    let base = backoff_ms(attempt);
    Some(Duration::from_millis(base + rand::random::<u64>() % base.clamp(1, 50)))
}

#[cfg(test)]
pub(crate) mod rename_sleep {
    use std::collections::HashMap;
    use std::path::Path;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::sync::PoisonError;
    use std::time::Duration;

    type Hook = Box<dyn FnMut(Duration) + Send>;

    static HOOKS: Mutex<Option<HashMap<PathBuf, Hook>>> = Mutex::new(None);

    pub(crate) struct Guard(PathBuf);

    pub(crate) fn set(target: PathBuf, hook: impl FnMut(Duration) + Send + 'static) -> Guard {
        let mut map = HOOKS.lock().unwrap_or_else(PoisonError::into_inner);
        map.get_or_insert_with(HashMap::new).insert(target.clone(), Box::new(hook));
        Guard(target)
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            let mut map = HOOKS.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(map) = map.as_mut() {
                map.remove(&self.0);
            }
        }
    }

    pub(crate) fn sleep(target: &Path, delay: Duration) -> bool {
        let mut map = HOOKS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(hook) = map.as_mut().and_then(|map| map.get_mut(target)) {
            hook(delay);
            true
        } else {
            false
        }
    }
}

/// `renameWithRetrySync`.
pub(crate) fn rename_with_retry(proof: &impl WriteProof, src: &Path, dst: &Path) -> io::Result<()> {
    let mut attempt = 0;
    loop {
        record("rename", &[src, dst]);
        match mixdog_fsio::rename(proof, src, dst) {
            Ok(()) => return Ok(()),
            Err(error) => match next_rename_delay(proof, &error, attempt, dst) {
                Some(delay) => {
                    #[cfg(test)]
                    let slept = rename_sleep::sleep(dst, delay);
                    #[cfg(not(test))]
                    let slept = false;
                    if !slept {
                        mixdog_fsio::sleep(proof, delay);
                    }
                }
                None => return Err(error),
            },
        }
        attempt += 1;
    }
}

pub(crate) fn read_or_null(proof: &impl ReadProof, path: &Path) -> io::Result<Option<Vec<u8>>> {
    // On Windows a read racing another writer's rename-over fails with a sharing violation
    // (PermissionDenied) for a few milliseconds; Node's reader has the same window and no retry,
    // which an unlocked concurrent writer then loses at random.
    let mut attempt = 0;
    loop {
        match mixdog_fsio::read(proof, path) {
            Ok(bytes) => return Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied && attempt < 20 && !mixdog_fsio::is_dir(proof, path) => {
                attempt += 1;
                mixdog_fsio::sleep(proof, Duration::from_millis(5));
            }
            Err(error) => return Err(error),
        }
    }
}

/// The file's bytes, `None` when it is missing.
pub fn read_content(path: &Path) -> io::Result<Option<Vec<u8>>> {
    read_or_null(&Unlaned, path)
}

/// `appendFileSync(path, bytes)`: the file is created when missing, after its directory (a
/// failure to make the directory is left to the open to report).
pub fn append_file<P: WriteProof>(lane: &P, path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        let _ = mixdog_fsio::create_dir_all(lane, parent);
    }
    mixdog_fsio::OpenOptions::new().create(true).append(true).open(lane, path)?.write_all(bytes)
}

/// `statSync(path)`: the metadata of what `path` resolves to, every error (`NotFound` included)
/// reported as it is.
pub fn metadata<P: ReadProof>(lane: &P, path: &Path) -> io::Result<Metadata> {
    mixdog_fsio::metadata(lane, path)
}

/// `lstatSync(path)`: the metadata of the entry itself, a link not followed.
pub fn symlink_metadata<P: ReadProof>(lane: &P, path: &Path) -> io::Result<Metadata> {
    mixdog_fsio::symlink_metadata(lane, path)
}

/// The first name on the way from `base` to `path`, `path` itself included, that is a link (symlink, junction) or whose
/// metadata does not read (no proof it is not one); `None` when there is none, a name is gone before one, or `path` is
/// not under `base`. `base` itself is not judged: a data dir kept elsewhere through a link is still the data dir.
pub fn link_below<P: ReadProof>(lane: &P, base: &Path, path: &Path) -> Option<PathBuf> {
    let mut at = base.to_path_buf();
    for part in path.strip_prefix(base).ok()?.components() {
        at.push(part);
        match mixdog_fsio::symlink_metadata(lane, &at) {
            Ok(meta) if meta.file_type().is_symlink() => return Some(at),
            Ok(_) => {}
            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return None,
            Err(_) => return Some(at),
        }
    }
    None
}

/// What whoever deletes something stored knows of it as it goes. What is not known is `false`.
#[derive(Clone, Copy, Debug)]
pub struct Last {
    /// Nothing works with it.
    pub unused: bool,
    /// It is still what was judged or chosen.
    pub unchanged: bool,
    /// Nothing needs it or it is made again, or the person agreed to lose this very item.
    pub allowed: bool,
}

/// The lock a core holds on the data folder it owns, for its whole life.
pub const OWNER_LOCK: &str = "daemon-owner.lock";

type Holds = std::sync::Arc<dyn Fn() -> bool + Send + Sync>;

/// The data folders this process owns, as they are spelled and as they really are, with what tells whether it still does.
static OWNED: std::sync::Mutex<Vec<(PathBuf, PathBuf, Holds)>> = std::sync::Mutex::new(Vec::new());

/// This process owns the data folder `data` for as long as `holds` says so: [`last_check`] asks it.
pub fn own(data: &Path, holds: Holds) {
    let real = mixdog_fsio::canonicalize(&Unlaned, data).unwrap_or_else(|_| data.to_path_buf());
    let mut owned = OWNED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    owned.retain(|(_, known, _)| *known != real);
    owned.push((data.to_path_buf(), real, holds));
}

/// Whether nothing in `root`, a data folder or one right in it, is another core's. One a core has locked is only ours when
/// [`own`] told so.
fn is_ours<P: ReadProof>(lane: &P, root: &Path) -> bool {
    let real = mixdog_fsio::canonicalize(lane, root).unwrap_or_else(|_| root.to_path_buf());
    let told = {
        let owned = OWNED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        owned.iter().find(|(data, known, _)| root.starts_with(data) || real.starts_with(known)).map(|(.., holds)| holds.clone())
    };
    match told {
        Some(holds) => holds(),
        None => root.ancestors().take(2).all(|dir| matches!(mixdog_fsio::exists(lane, dir.join(OWNER_LOCK)), Ok(false))),
    }
}

/// The mount points of this process, a bind mount of the same volume among them; `None` when they cannot be told. Elsewhere
/// than on Linux the device of a folder tells them all.
#[cfg(target_os = "linux")]
pub fn mount_points() -> Option<std::collections::HashSet<PathBuf>> {
    use std::os::unix::ffi::OsStringExt;
    let text = mixdog_fsio::read(&Unlaned, "/proc/self/mountinfo").ok()?;
    let unescape = |field: &[u8]| {
        let (mut out, mut at) = (Vec::with_capacity(field.len()), 0);
        while at < field.len() {
            let code = field.get(at + 1..at + 4).and_then(|digits| std::str::from_utf8(digits).ok()).and_then(|digits| u8::from_str_radix(digits, 8).ok());
            match code {
                Some(byte) if field[at] == b'\\' => {
                    out.push(byte);
                    at += 4;
                }
                _ => {
                    out.push(field[at]);
                    at += 1;
                }
            }
        }
        PathBuf::from(std::ffi::OsString::from_vec(out))
    };
    Some(text.split(|byte| *byte == b'\n').filter_map(|line| line.split(|byte| *byte == b' ').nth(4)).map(unescape).collect())
}

#[cfg(not(target_os = "linux"))]
pub fn mount_points() -> Option<std::collections::HashSet<PathBuf>> {
    Some(std::collections::HashSet::new())
}

/// Whether the target of a folder's reparse point is a volume mounted there, not a folder it leads to.
#[cfg_attr(not(windows), allow(dead_code, reason = "a volume is mounted in a folder this way on Windows alone"))]
pub(crate) fn names_a_volume(target: &Path) -> bool {
    let target = target.to_string_lossy().to_ascii_lowercase();
    [r"\\?\volume{", r"\??\volume{"].iter().any(|start| target.starts_with(start))
}

/// Whether something is mounted on the way from `root` down to `path`, `path` included; what cannot be told counts. `root` itself
/// may be a mount.
#[cfg(unix)]
fn is_mounted<P: ReadProof>(lane: &P, root: &Path, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Ok(rel), Ok(mut real), Ok(volume)) = (path.strip_prefix(root), mixdog_fsio::canonicalize(lane, root), mixdog_fsio::metadata(lane, root)) else {
        return true;
    };
    let (mut at, mut mounts) = (root.to_path_buf(), None);
    for part in rel.components() {
        at.push(part);
        real.push(part);
        let meta = match mixdog_fsio::symlink_metadata(lane, &at) {
            Ok(meta) => meta,
            Err(error) => return !matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory),
        };
        // A bind mount of the same volume has its device.
        if meta.dev() != volume.dev() || (meta.is_dir() && mounts.get_or_insert_with(mount_points).as_ref().is_none_or(|mounts| mounts.contains(&real))) {
            return true;
        }
    }
    false
}

/// Whether a volume is mounted at `path`; what cannot be told counts. One further up is a link, which the caller has ruled out.
#[cfg(not(unix))]
fn is_mounted<P: ReadProof>(lane: &P, _: &Path, path: &Path) -> bool {
    match mixdog_fsio::symlink_metadata(lane, path) {
        Ok(meta) => meta.file_type().is_symlink() && mixdog_fsio::read_link(lane, path).map_or(true, |target| names_a_volume(&target)),
        Err(error) => !matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory),
    }
}

/// The folder right in the data folder `data` that `path` is below, the root of its kind (`worktrees-v1`, `scratch`, `media`);
/// `data` where `path` is right in it.
pub fn kind_root(data: &Path, path: &Path) -> PathBuf {
    let mut parts = path.strip_prefix(data).unwrap_or(Path::new("")).components();
    match (parts.next(), parts.next()) {
        (Some(first), Some(_)) => data.join(first),
        _ => data.to_path_buf(),
    }
}

/// `path` as it is spelled from `root`, the data folder or one in it, whichever way it was: in another case, by short names, as
/// `\\?\`, through a link. `None`: it lies elsewhere. An error where that cannot be told.
pub fn place_in<P: ReadProof>(lane: &P, root: &Path, path: &Path) -> io::Result<Option<PathBuf>> {
    if path.starts_with(root) {
        return Ok(Some(path.to_path_buf()));
    }
    let really = match mixdog_fsio::canonicalize(lane, root) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        really => really?,
    };
    let mut led = None;
    for at in path.ancestors().skip(1) {
        let real = match mixdog_fsio::canonicalize(lane, at) {
            Ok(real) => real,
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => continue,
            Err(error) => return Err(error),
        };
        let below = path.strip_prefix(at).unwrap_or(path);
        if real == really {
            return Ok(Some(root.join(below)));
        }
        if led.is_none()
            && let Ok(rel) = real.strip_prefix(&really)
        {
            led = Some(root.join(rel).join(below));
        }
    }
    Ok(led)
}

/// The one question before anything stored below `root`, the root of its kind ([`kind_root`]), is deleted or taken away, asked
/// right before it goes: why `path` stays. Whose the data folder is, it finds out itself. The folder that holds `path` must really
/// lie in `root`, with no link and nothing mounted on the way, at `path` neither. `root` itself may be a link or a mount: the
/// person may keep all of a kind elsewhere. A link at `path` is the caller's to unlink, never to follow.
pub fn last_check<P: ReadProof>(lane: &P, root: &Path, path: &Path, last: Last) -> Result<(), &'static str> {
    if !is_ours(lane, root) {
        return Err("another core owns the data folder");
    }
    if !last.unused {
        return Err("something still works with it");
    }
    if !last.unchanged {
        return Err("it changed since");
    }
    if !last.allowed {
        return Err("nobody agreed to lose it");
    }
    let plain = |rel: &Path| rel.components().next().is_some() && rel.components().all(|part| matches!(part, std::path::Component::Normal(_)));
    let Some(holder) = path.parent().filter(|_| path.strip_prefix(root).is_ok_and(plain)) else {
        return Err("it is outside the data folder");
    };
    if link_below(lane, root, holder).is_some() {
        return Err("a link is on the way to it");
    }
    let real = |path: &Path| mixdog_fsio::canonicalize(lane, path);
    match (real(root), real(holder)) {
        (Ok(really), Ok(holder)) if holder.starts_with(&really) => {
            if is_mounted(lane, root, path) {
                Err("something is mounted there")
            } else {
                Ok(())
            }
        }
        (_, Err(error)) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        _ => Err("it is outside the data folder"),
    }
}

/// `rmSync(path, { recursive: true })`: the directory and what it holds; a missing path is an
/// error.
pub fn remove_dir_all<P: WriteProof>(lane: &P, path: &Path) -> io::Result<()> {
    mixdog_fsio::remove_dir_all(lane, path)
}

/// `unlinkSync(path)`: a missing file is an error.
pub fn remove_file<P: WriteProof>(lane: &P, path: &Path) -> io::Result<()> {
    mixdog_fsio::remove_file(lane, path)
}

/// `chmodSync(path, ...)` as far as the read-only attribute goes: the file's permissions with
/// read-only set or cleared (Windows' attribute; on Unix, the write bits). A missing file is an
/// error.
pub fn set_readonly<P: WriteProof>(lane: &P, path: &Path, readonly: bool) -> io::Result<()> {
    let mut permissions = mixdog_fsio::metadata(lane, path)?.permissions();
    permissions.set_readonly(readonly);
    mixdog_fsio::set_permissions(lane, path, permissions)
}

pub(crate) fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".bak");
    PathBuf::from(name)
}

/// `keepBackupSync`: the version being replaced, if it is worth keeping.
fn keep_backup<P: WriteProof>(lane: &P, path: &Path, opts: &Opts) -> Result<(), PublishFailure> {
    let previous = match read_or_null(lane, path) {
        Ok(Some(previous)) => previous,
        Ok(None) => return Ok(()),
        // Node reads a directory as `open` then a failing `read`.
        Err(_) if mixdog_fsio::is_dir(lane, path) => {
            return Err(PublishFailure { step: Step::Read, error: io::ErrorKind::IsADirectory.into() });
        }
        Err(error) => return Err(PublishFailure { step: Step::Open(path.to_owned()), error }),
    };
    let keeps = match opts.backup_accepts {
        Some(accepts) => accepts(&previous),
        None => !holds_no_data(&previous),
    };
    if keeps {
        publish(lane, &backup_path(path), &previous, &opts.backup_opts())?;
    }
    Ok(())
}

/// `publishFileSync`, streaming the body through `write` into the temp handle before syncing and
/// publishing it.
pub(crate) fn publish_with<P: WriteProof>(
    lane: &P,
    path: &Path,
    opts: &Opts,
    write: impl FnOnce(&mut mixdog_fsio::File) -> io::Result<()>,
) -> Result<Published, PublishFailure> {
    let dir = parent(path);
    make_dirs(lane, dir).map_err(at(Step::Mkdir(dir.to_owned())))?;
    let tmp = temp_path(path);
    let result = (|| {
        write_durable_with(lane, &tmp, opts, write)?;
        if opts.backup && !opts.create_only {
            keep_backup(lane, path, opts)?;
        }
        if opts.create_only {
            // Atomic create-if-absent: the link fails when the target exists at link time, so
            // a concurrent writer that created it first wins.
            record("link", &[&tmp, path]);
            let linked = mixdog_fsio::hard_link(lane, &tmp, path);
            record("unlink", &[&tmp]);
            let _ = mixdog_fsio::remove_file(lane, &tmp);
            match linked {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(Published::Exists),
                Err(error) => return Err(PublishFailure { step: Step::Other, error }),
            }
        } else {
            rename_with_retry(lane, &tmp, path).map_err(at(Step::Rename(tmp.clone(), path.to_owned())))?;
        }
        if opts.fsync_dir {
            fsync_dir(lane, dir).map_err(at(Step::Other))?;
        }
        Ok(Published::Written)
    })();
    if result.is_err() {
        let _ = mixdog_fsio::remove_file(lane, &tmp);
    }
    result
}

/// `publishFileSync`.
pub(crate) fn publish<P: WriteProof>(lane: &P, path: &Path, data: &[u8], opts: &Opts) -> Result<Published, PublishFailure> {
    publish_with(lane, path, opts, |file| file.write_all(data))
}

/// `readdirSync(path)`: the names in a directory, in the order the OS lists them.
pub fn list_dir<P: ReadProof>(lane: &P, path: &Path) -> io::Result<Vec<String>> {
    mixdog_fsio::read_dir(lane, path)?.map(|entry| entry.map(|e| e.file_name().to_string_lossy().into_owned())).collect()
}

/// `readSync` of up to `len` bytes starting at `offset`; shorter when the file ends first.
pub fn read_range<P: ReadProof>(lane: &P, path: &Path, offset: u64, len: usize) -> io::Result<Vec<u8>> {
    use std::io::Read;
    use std::io::Seek;
    use std::io::SeekFrom;
    let mut file = mixdog_fsio::File::open(lane, path)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = Vec::new();
    file.take(len as u64).read_to_end(&mut buf)?;
    Ok(buf)
}
