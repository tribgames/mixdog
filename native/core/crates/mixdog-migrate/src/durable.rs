//! Durable filesystem steps of the migration (SM §7.1–§7.4): synced files, renames with
//! parent-directory sync, whole-file and whole-directory publication. A failure is
//! returned as `migration_blocked{op, path, os_error}`; there is no tolerated-error list.
//!
//! Publication, renames, directory creation and syncing are `mixdog_store::fsio`'s
//! primitives (the lane-free forms the migration may call); the rest are the plain reads,
//! removals and walks the migration needs.

// The migration is a sanctioned blocking-I/O home (RL §13): it runs once, before the
// runtime, on its own thread.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "one-time migration: blocking std::fs on the migration thread")]

use std::fs;
use std::fs::File;
use std::fs::OpenOptions;
use std::io::Read;
use std::io::Write;
use std::path::Path;
#[cfg(feature = "crash-hook")]
use std::sync::OnceLock;

use mixdog_store::fsio;
use mixdog_store::schema::migration::WRITTEN_BLOBS_PATH;
use sha2::Digest as _;
use sha2::Sha256;

use crate::error::Blocked;
use crate::error::Result;
use crate::json::hex;

/// The boundaries at which a mutating step of the migration can be cut, in the order the code takes them. A hook is called
/// before the boundary's operation is done, with the disk exactly as a process killed there leaves it: nothing is simulated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// A directory about to be created.
    CreateDir,
    /// A file about to be created (the tmp of a publication, a staged output): none of it exists yet.
    Create,
    /// The first half of a file's bytes written, the second not: a partial file.
    Write,
    /// All bytes written, the file not yet synced.
    Sync,
    /// The tmp or staged file synced, the rename that publishes it not yet done.
    Rename,
    /// Renamed, the parent directories not yet synced.
    SyncDir,
    /// One file about to be removed.
    Remove,
    /// The emptied directory tree about to be removed.
    RemoveDir,
    /// The first half of a journal frame appended, the second not: a torn tail.
    Append,
    /// The torn journal tail about to be cut off.
    Truncate,
    /// The derived index database about to be built in its stage directory.
    Project,
    /// The index database built, not yet synced.
    Projected,
    /// An SQLite transaction about to commit; a kill leaves its rollback journal.
    SqliteCommit,
}
/// Test seam (`crash-hook` feature only): called at every [Step] boundary, with the path it concerns and the bytes the file will hold (empty when
/// there are none). A test installs it in a child process that exits at the boundary it chooses.
#[cfg(feature = "crash-hook")]
pub type StepHook = fn(Step, &Path, &[u8]);

#[cfg(feature = "crash-hook")]
static STEP_HOOK: OnceLock<StepHook> = OnceLock::new();

/// Installs the hook for the life of the process; a second installation is a bug of the caller.
#[cfg(feature = "crash-hook")]
pub fn set_step_hook(hook: StepHook) {
    assert!(STEP_HOOK.set(hook).is_ok(), "the step hook is installed once");
    // Every whole-file publication goes through the store's `publish_file_with`; its boundaries are steps too.
    fsio::set_publish_hook(|at, path, bytes| {
        let at = match at {
            fsio::PublishStep::Create => Step::Create,
            fsio::PublishStep::Write => Step::Write,
            fsio::PublishStep::Sync => Step::Sync,
            fsio::PublishStep::Rename => Step::Rename,
            fsio::PublishStep::SyncDir => Step::SyncDir,
        };
        step(at, path, bytes);
    });
}

/// Reports a step to the hook before it is taken.
#[cfg(feature = "crash-hook")]
pub fn step(step: Step, path: &Path, bytes: &[u8]) {
    if let Some(hook) = STEP_HOOK.get() {
        hook(step, path, bytes);
    }
}

/// A production build has no hook: a step is not reported.
#[cfg(not(feature = "crash-hook"))]
pub fn step(_: Step, _: &Path, _: &[u8]) {}

/// Syncs a file's data and metadata.
pub fn sync_file(path: &Path) -> Result<()> {
    let file = OpenOptions::new().read(true).write(true).open(path).map_err(|e| Blocked::io("open", path, e))?;
    fsio::sync_file(&file, path).map_err(Blocked::fsio)
}

/// Makes a directory's entries durable.
pub fn sync_dir(path: &Path) -> Result<()> {
    fsio::sync_dir(path).map_err(Blocked::fsio)
}

/// Creates `path` and its missing ancestors durably.
pub fn create_dir_all(path: &Path) -> Result<()> {
    step(Step::CreateDir, path, &[]);
    fsio::create_dir_durable(path).map_err(Blocked::fsio)
}

/// Renames `from` to `to` (replacing a file `to`), then syncs both parents.
pub fn durable_rename(from: &Path, to: &Path) -> Result<()> {
    step(Step::Rename, to, &[]);
    fsio::rename_replace(from, to).map_err(Blocked::fsio)?;
    step(Step::SyncDir, to, &[]);
    fsio::sync_rename_parents(from, to).map_err(Blocked::fsio)
}

/// Writes `bytes` in two halves, so that the boundary between them is a real partial file.
fn write_halves(file: &mut File, path: &Path, bytes: &[u8], midway: Step) -> Result<()> {
    let (first, second) = bytes.split_at(bytes.len() / 2);
    file.write_all(first).map_err(|e| Blocked::io("write", path, e))?;
    step(midway, path, bytes);
    file.write_all(second).map_err(|e| Blocked::io("write", path, e))
}

/// Writes `bytes` whole to `path`: a synced temporary file renamed over it, parent synced. The tmp is removed again when a
/// step fails; one a kill leaves is deleted by [sweep_tmp] under the migration directory, and beside `path` by the next
/// publication of that same name (a quarantine directory is outside the migration directory, and holds moved user files
/// no sweep may touch).
pub fn publish_file(path: &Path, bytes: &[u8]) -> Result<()> {
    publish_file_with(path, bytes, false)
}

/// [`publish_file`] with owner-only permissions when `secret` is true (`0o600` / owner-only ACL).
pub fn publish_file_with(path: &Path, bytes: &[u8], secret: bool) -> Result<()> {
    if let Some(parent) = path.parent() {
        create_dir_all(parent)?;
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stale = format!(".{name}.tmp-");
    for (entry, is_dir) in list_dir(path.parent().expect("a published file has a parent"))? {
        if !is_dir && entry.starts_with(&stale) && fsio::is_tmp_name(&entry) {
            remove_file(&path.with_file_name(entry))?;
        }
    }
    let access = if secret { fsio::Access::OwnerOnly } else { fsio::Access::Inherit };
    fsio::publish_file_with(path, bytes, access).map_err(Blocked::fsio)
}

/// Whether `path` has owner-only permissions (`0o600` / owner-only ACL).
pub fn is_owner_only(path: &Path) -> Result<bool> {
    fsio::is_owner_only(path).map_err(Blocked::fsio)
}

/// Whether `path` has owner-only permissions on filesystems that can express them; returns `true`
/// on filesystems (FAT, exFAT, drvfs without metadata) that ignore owner-only mode bits / ACLs.
pub fn is_owner_only_if_supported(path: &Path) -> Result<bool> {
    match fsio::is_owner_only(path) {
        Ok(true) => return Ok(true),
        Ok(false) => {}
        Err(error) if error.source.kind() == std::io::ErrorKind::NotFound => return Err(Blocked::fsio(error)),
        Err(_) => {}
    }
    let probe = fsio::tmp_path(path);
    let file = fsio::create_new_file(&probe, fsio::Access::OwnerOnly).map_err(Blocked::fsio)?;
    drop(file);
    let supported = matches!(fsio::is_owner_only(&probe), Ok(true));
    let _ = fs::remove_file(&probe);
    Ok(!supported)
}

/// Makes the staged directory `stage` (every file already synced) the directory `target`.
pub fn publish_dir(stage: &Path, target: &Path) -> Result<()> {
    sync_dir(stage)?;
    if let Some(parent) = target.parent() {
        create_dir_all(parent)?;
    }
    durable_rename(stage, target)
}

/// Writes a new file and syncs it (staged output; published later by a rename).
pub fn write_synced(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        create_dir_all(parent)?;
    }
    step(Step::Create, path, bytes);
    let mut file = File::create(path).map_err(|e| Blocked::io("create", path, e))?;
    write_halves(&mut file, path, bytes, Step::Write)?;
    step(Step::Sync, path, bytes);
    fsio::flush(&file).map_err(|e| Blocked::io("sync", path, e))
}

/// Restages a private copy after a cut; the caller checks its digest before publishing it.
pub fn stage_copy(from: &Path, to: &Path, secret: bool, may_disappear: bool) -> Result<bool> {
    remove_file(to)?;
    let mut source = match File::open(from) {
        Ok(source) => source,
        Err(error) if may_disappear && error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(Blocked::io("open", from, error)),
    };
    let access = if secret { fsio::Access::OwnerOnly } else { fsio::Access::Inherit };
    let mut target = fsio::create_new_file(to, access).map_err(Blocked::fsio)?;
    std::io::copy(&mut source, &mut target).map_err(|error| Blocked::io("copy", to, error))?;
    fsio::sync_file(&target, to).map_err(Blocked::fsio)?;
    Ok(true)
}

/// Removes a file that may already be gone; syncs its parent when it removed one.
pub fn remove_file(path: &Path) -> Result<bool> {
    step(Step::Remove, path, &[]);
    match fs::remove_file(path) {
        Ok(()) => {
            if let Some(parent) = path.parent() {
                sync_dir(parent)?;
            }
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(Blocked::io("remove", path, e)),
    }
}

/// Removes a directory tree that may already be gone: its files one by one (each a boundary a kill can fall on), then the
/// emptied tree.
pub fn remove_dir_all(path: &Path) -> Result<()> {
    for rel in walk_files(path)? {
        let file = path.join(rel);
        step(Step::Remove, &file, &[]);
        match fs::remove_file(&file) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(Blocked::io("remove", &file, e)),
        }
    }
    step(Step::RemoveDir, path, &[]);
    match fs::remove_dir_all(path) {
        Ok(()) => {
            if let Some(parent) = path.parent() {
                sync_dir(parent)?;
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Blocked::io("remove_dir", path, e)),
    }
}

/// Whether `path` is an existing regular file (a symlink is followed).
pub fn is_file(path: &Path) -> bool {
    path.is_file()
}

pub fn exists(path: &Path) -> Result<bool> {
    path.try_exists().map_err(|e| Blocked::io("stat", path, e))
}

pub fn read(path: &Path) -> Result<Vec<u8>> {
    fs::read(path).map_err(|e| Blocked::io("read", path, e))
}

/// A file's bytes as they are read from the one open handle, counted and hashed on the way.
struct Hashing {
    file: File,
    hasher: Sha256,
    size: u64,
}

impl Read for Hashing {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.file.read(buf)?;
        self.hasher.update(&buf[..n]);
        self.size += n as u64;
        Ok(n)
    }
}

/// A file opened to be read line by line without holding it whole; `path` names it in errors.
/// Opened with `open_verified`, the bytes it yields are the bytes `verify` checks.
pub struct OpenFile {
    pub path: std::path::PathBuf,
    reader: std::io::BufReader<Hashing>,
    expected: Option<(u64, String)>,
}

impl OpenFile {
    /// Appends the next line, LF included, to `line`; 0 at the end of the file.
    pub fn read_line_into(&mut self, line: &mut Vec<u8>) -> Result<usize> {
        std::io::BufRead::read_until(&mut self.reader, b'\n', line).map_err(|e| Blocked::io("read", &self.path, e))
    }

    /// Reads what is left of the file, then refuses unless the bytes read through this handle
    /// are the expected size and hash. What was read before this returns is not to be used.
    pub fn verify(&mut self) -> Result<()> {
        let Some((size, sha256)) = &self.expected else { return Ok(()) };
        std::io::copy(&mut self.reader, &mut std::io::sink()).map_err(|e| Blocked::io("read", &self.path, e))?;
        let read = self.reader.get_ref();
        if read.size != *size || hex(&read.hasher.clone().finalize()) != *sha256 {
            return Err(Blocked::SourceChanged { path: self.path.clone() });
        }
        Ok(())
    }
}

fn open_with(path: &Path, expected: Option<(u64, String)>) -> Result<OpenFile> {
    let file = File::open(path).map_err(|e| Blocked::io("open", path, e))?;
    let hashing = Hashing { file, hasher: Sha256::new(), size: 0 };
    Ok(OpenFile { path: path.to_path_buf(), reader: std::io::BufReader::with_capacity(1 << 16, hashing), expected })
}

/// `path` opened for a line-by-line read, checked against nothing.
pub fn open_buffered(path: &Path) -> Result<OpenFile> {
    open_with(path, None)
}

/// `path` opened for a line-by-line read that `OpenFile::verify` checks against `size` and `sha256`.
pub fn open_verified(path: &Path, size: u64, sha256: &str) -> Result<OpenFile> {
    open_with(path, Some((size, sha256.to_owned())))
}

/// The bytes of the regular, non-empty file `path` when it holds at most `max_bytes` (judged
/// by the opened file and by at most `max_bytes + 1` bytes read), else `None`. An empty or
/// non-regular file is an `InvalidData` error.
pub fn read_within(path: &Path, max_bytes: u64) -> std::io::Result<Option<Vec<u8>>> {
    let file = File::open(path)?;
    let info = file.metadata()?;
    if !info.is_file() || info.len() == 0 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    if info.len() > max_bytes {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.take(info.len() + 1).read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= max_bytes).then_some(bytes))
}

/// The bytes of `path`, or `None` when it does not exist.
pub fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Blocked::io("read", path, e)),
    }
}

/// Removes `path` if it still holds the planned bytes (`size`, `sha256`), while another writer may publish a file under
/// that name at any moment (a core that serves behind the migration keeps some caches under the names 1.4.5 used). A check
/// followed by an unlink of the name would delete what that writer published in between, so the file is first taken
/// aside under a name nothing else writes, in one rename, and judged there: the planned file is deleted; any other is that
/// writer's, and is given back unless a newer one already stands in its place.
/// In that case keep the displaced replacement under its aside name. An aside
/// a run left when it ended in between is judged first. The aside name carries the planned digest, so the file judged is
/// one of a name only this function gives; only a regular file is taken aside or judged, so nothing is read through a link,
/// and a link at either name stays as it is. Without one, an aside a 1.5.0 run left under the name it gave every file
/// (`<file>.mixdog-migrated`) is judged as that run would have.
pub fn remove_if_planned(path: &Path, size: u64, sha256: &str) -> Result<()> {
    let named = |suffix: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        std::path::PathBuf::from(name)
    };
    let planned = named(&format!(".mixdog-migrated.{}", sha256.get(..16).unwrap_or(sha256)));
    let legacy = named(".mixdog-migrated");
    let kind = |path: &Path| match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta.file_type())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Blocked::io("stat", path, e)),
    };
    let aside = match kind(&planned)? {
        Some(found) if !found.is_file() => return Ok(()),
        Some(_) => planned,
        None if kind(&legacy)?.is_some_and(|found| found.is_file()) => legacy,
        None => {
            if !kind(path)?.is_some_and(|found| found.is_file()) {
                return Ok(());
            }
            match fs::rename(path, &planned) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(Blocked::io("rename", path, e)),
            }
            planned
        }
    };
    let aside = aside.as_path();
    let (found_size, found_sha256) = hash_file(aside)?;
    if found_size != size || found_sha256 != sha256 {
        match fs::hard_link(aside, path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return path.parent().map_or(Ok(()), sync_dir);
            }
            Err(e) => return Err(Blocked::io("link", path, e)),
        }
    }
    remove_file(aside).map(drop)
}

/// When a file was last written; `None` when it is gone or the platform does not say.
pub fn modified(path: &Path) -> Option<std::time::SystemTime> {
    fs::metadata(path).and_then(|metadata| metadata.modified()).ok()
}

/// `(size, sha256 hex)` of a file, streamed.
pub fn hash_file(path: &Path) -> Result<(u64, String)> {
    let mut file = File::open(path).map_err(|e| Blocked::io("open", path, e))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    let mut size = 0u64;
    loop {
        let n = file.read(&mut buf).map_err(|e| Blocked::io("read", path, e))?;
        if n == 0 {
            break;
        }
        size += n as u64;
        hasher.update(&buf[..n]);
    }
    Ok((size, hex(&hasher.finalize())))
}

/// Deletes the tmp files of an interrupted `publish_file` under `dir`, at any depth (SM §7.4: a tmp is never
/// published, only deleted). The migration creates every file there but [`WRITTEN_BLOBS_PATH`], so none is anyone's data.
pub fn sweep_tmp(dir: &Path) -> Result<()> {
    for rel in walk_files(dir)? {
        let name = rel.rsplit('/').next().unwrap_or(&rel);
        if fsio::is_tmp_name(name) && !WRITTEN_BLOBS_PATH.ends_with(name) {
            remove_file(&dir.join(&rel))?;
        }
    }
    Ok(())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Entries of a directory with the type of each entry itself (a link's, not its target's), sorted by name; empty when it
/// does not exist.
fn entries(path: &Path) -> Result<Vec<(String, fs::FileType)>> {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(Blocked::io("list", path, e)),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| Blocked::io("list", path, e))?;
        let kind = entry.file_type().map_err(|e| Blocked::io("stat", &entry.path(), e))?;
        out.push((entry.file_name().to_string_lossy().into_owned(), kind));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// Entries of a directory (name, is_dir), sorted by name; empty when it does not exist. A link is not a directory.
pub fn list_dir(path: &Path) -> Result<Vec<(String, bool)>> {
    Ok(entries(path)?.into_iter().map(|(name, kind)| (name, kind.is_dir())).collect())
}

/// Every file under `dir`, as `/`-separated paths relative to `dir`, sorted. Anything that is not a directory is a file,
/// a link included.
pub fn walk_files(dir: &Path) -> Result<Vec<String>> {
    walk(dir, Walk::Files)
}

/// [`walk_files`] over a store people may keep, or a folder or file of, in another tool's tree and link in: a link
/// (symlink, junction), `dir` itself included, is neither descended into nor listed, so nothing it points at is read or
/// removed and it stays as it is. A `dir` whose metadata does not read is no proof it is not a link: it lists nothing.
pub fn walk_files_unlinked(dir: &Path) -> Result<Vec<String>> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if !meta.file_type().is_symlink() => walk(dir, Walk::Unlinked),
        _ => Ok(Vec::new()),
    }
}

/// The links under `dir` at any depth, `dir` itself not judged, as [`walk_files`] names them: none is followed.
pub fn walk_links(dir: &Path) -> Result<Vec<String>> {
    walk(dir, Walk::Links)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Walk {
    Files,
    Unlinked,
    Links,
}

fn walk(dir: &Path, what: Walk) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut stack = vec![String::new()];
    while let Some(rel) = stack.pop() {
        let abs = if rel.is_empty() { dir.to_path_buf() } else { dir.join(&rel) };
        for (name, kind) in entries(&abs)? {
            let child = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if kind.is_symlink() && what != Walk::Files {
                if what == Walk::Links {
                    out.push(child);
                }
            } else if kind.is_dir() {
                stack.push(child);
            } else if what != Walk::Links {
                out.push(child);
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Whether `rel` (`/`-separated, under `base`) is reached through a link (symlink, junction): a folder on the way or the
/// name itself, or one whose metadata does not read, no proof it is not one ([`mixdog_statefile::link_below`]).
pub fn through_link(base: &Path, rel: &str) -> bool {
    mixdog_statefile::link_below(&mixdog_fsio::Unlaned, base, &base.join(rel)).is_some()
}

/// Whether `path` is a directory, a link to one included.
pub fn is_dir(path: &Path) -> bool {
    path.is_dir()
}
