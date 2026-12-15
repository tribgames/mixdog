//! JSON state files with `atomic-file.mjs`'s damage handling. A file whose text does not
//! parse, or that the caller's `validate` rejects, is damaged: empty or NUL-filled after a
//! crash, truncated, or broken by hand. Its feature must keep working, so the damaged file is
//! moved aside to `<file>.corrupt-<ms>` (its bytes kept, never overwritten) and the last good
//! copy `<file>.bak` is restored when there is one. A file that cannot be READ is not damaged
//! and is an error. A file a newer build wrote is intact, not damaged: it stays untouched and
//! the read answers the caller's fallback.

use std::convert::Infallible;
use std::io;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;

use mixdog_fsio::ReadProof;
use mixdog_fsio::WriteProof;
use serde_json::Value;

use crate::lock::LockError;
use crate::lock::LockOpts;
use crate::lock::lock_path;
use crate::lock::locked;
use crate::publish::Opts;
use crate::publish::PublishFailure;
use crate::publish::Published;
use crate::publish::Step;
use crate::publish::backup_path;
use crate::publish::publish;
use crate::publish::publish_with;
use crate::publish::read_or_null;

/// Why `validate` rejects a parsed value.
#[derive(Clone, Debug)]
pub enum Invalid {
    /// Damage: the file is set aside.
    Damaged(String),
    /// Intact, but in a format a newer build wrote (`unsupportedState`).
    Unsupported(String),
}

/// The caller's check of a parsed value.
pub type Validate<'a> = &'a dyn Fn(&Value) -> Result<(), Invalid>;

/// Why a state operation failed.
#[derive(Debug)]
pub enum StateError<E = Infallible> {
    Io(io::Error),
    Lock(LockError),
    /// The caller's mutator refused.
    Mutator(E),
}

impl<E: std::fmt::Display> std::fmt::Display for StateError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StateError::Io(error) => error.fmt(f),
            StateError::Lock(error) => error.fmt(f),
            StateError::Mutator(error) => error.fmt(f),
        }
    }
}

impl<E: std::fmt::Debug + std::fmt::Display> std::error::Error for StateError<E> {}

impl<E> From<io::Error> for StateError<E> {
    fn from(error: io::Error) -> Self {
        StateError::Io(error)
    }
}

impl<E> From<LockError> for StateError<E> {
    fn from(error: LockError) -> Self {
        StateError::Lock(error)
    }
}

/// What a state file holds.
#[derive(Debug)]
pub enum Peek {
    Absent,
    Value(Value),
    /// Intact, written by a newer build.
    Unsupported,
    Damaged(String),
}

enum Parsed {
    Absent,
    Ok { value: Value, content: Vec<u8> },
    Unsupported,
    Damaged(String),
}

/// `JSON.parse` of `content`: invalid UTF-8 decodes lossily and a leading byte order mark (what
/// Windows editors and PowerShell 5 write) is skipped. Lone surrogate escapes, unbounded
/// nesting and out-of-range numbers are accepted as V8 accepts them (see
/// [`mixdog_js::json_parse`]); the value is written back with [`json_bytes`].
pub fn parse_json_text(content: &[u8]) -> Result<Value, mixdog_js::JsonSyntaxError> {
    as_json_source(content, mixdog_js::json_parse)
}

/// The message of the `SyntaxError` `JSON.parse` throws for `content` (decoded as
/// [`parse_json_text`] decodes it), in V8's words; `None` when it parses.
pub fn json_text_problem(content: &[u8]) -> Option<String> {
    as_json_source(content, mixdog_js::v8_json_parse_error)
}

/// Why and where `JSON.parse` refuses a text, in words that quote none of it: V8's message quotes the text around the
/// place, which can hold a credential.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JsonDamage {
    pub reason: &'static str,
    /// 1-based, of the text as [`parse_json_text`] decodes it.
    pub line: usize,
    /// 1-based, in characters.
    pub column: usize,
}

impl std::fmt::Display for JsonDamage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at line {} column {}", self.reason, self.line, self.column)
    }
}

/// [`JsonDamage`] of `content`; `None` when it parses.
pub fn json_text_damage(content: &[u8]) -> Option<JsonDamage> {
    as_json_source(content, |text| {
        let error = mixdog_js::json_parse(text).err()?;
        let before = text.get(..error.at).unwrap_or(text);
        let line_start = before.rfind('\n').map_or(0, |at| at + 1);
        Some(JsonDamage { reason: error.message, line: before.matches('\n').count() + 1, column: before[line_start..].chars().count() + 1 })
    })
}

fn as_json_source<T>(content: &[u8], read: impl FnOnce(&str) -> T) -> T {
    let text = String::from_utf8_lossy(content);
    read(text.strip_prefix('\u{feff}').unwrap_or(&text))
}

/// Whether `content` parses (a JSON write's backup takes only such a version).
pub fn is_json_content(content: &[u8]) -> bool {
    parse_json_text(content).is_ok()
}

fn parse(content: Option<Vec<u8>>, validate: Option<Validate>) -> Parsed {
    let Some(content) = content else { return Parsed::Absent };
    let value = match parse_json_text(&content) {
        Ok(value) => value,
        // The reason is the `SyntaxError` message V8 gives, which `reportDamaged` prints.
        Err(error) => return Parsed::Damaged(json_text_problem(&content).unwrap_or_else(|| error.to_string())),
    };
    match validate.map_or(Ok(()), |validate| validate(&value)) {
        Ok(()) => Parsed::Ok { value, content },
        Err(Invalid::Unsupported(_)) => Parsed::Unsupported,
        Err(Invalid::Damaged(reason)) => Parsed::Damaged(reason),
    }
}

/// `<file>.corrupt-<ms>`: the first stamp from `stamp` on whose name does not exist yet, so two
/// recoveries in one millisecond (or after a clock rollback) never overwrite a kept copy.
/// Recovery runs under the file's lock, so nothing else takes a name between check and rename.
pub(crate) fn quarantine_path_from(proof: &impl ReadProof, path: &Path, mut stamp: u128) -> PathBuf {
    loop {
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".corrupt-{stamp}"));
        let candidate = PathBuf::from(name);
        if !mixdog_fsio::exists(proof, &candidate).unwrap_or(false) {
            return candidate;
        }
        stamp += 1;
    }
}

/// The recovery clock: the wall clock, unless [`fix_recovery_clock`] holds it at one instant.
static FIXED_CLOCK: Mutex<Option<u128>> = Mutex::new(None);
/// Held for as long as a fixed clock is in force, so two users of the seam never overlap.
static CLOCK_OWNER: Mutex<()> = Mutex::new(());

/// The one clock seam of the recovery stamp (`Date.now()` in Node): replays of a Node recording
/// that ran on a fixed clock hold it at that instant. Production never calls this.
pub struct FixedRecoveryClock {
    _owner: MutexGuard<'static, ()>,
}

/// Holds the stamp clock at `ms` until the returned guard drops; a second caller waits for it.
#[must_use]
pub fn fix_recovery_clock(ms: u128) -> FixedRecoveryClock {
    let owner = CLOCK_OWNER.lock().unwrap_or_else(PoisonError::into_inner);
    *FIXED_CLOCK.lock().unwrap_or_else(PoisonError::into_inner) = Some(ms);
    FixedRecoveryClock { _owner: owner }
}

impl Drop for FixedRecoveryClock {
    fn drop(&mut self) {
        *FIXED_CLOCK.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

fn recovery_now_ms() -> u128 {
    let fixed = *FIXED_CLOCK.lock().unwrap_or_else(PoisonError::into_inner);
    fixed.unwrap_or_else(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis()))
}

/// `quarantinePath(filePath)`: the first `<file>.corrupt-<ms>` that does not exist yet, from the recovery clock.
pub fn quarantine_path(proof: &impl ReadProof, path: &Path) -> PathBuf {
    quarantine_path_from(proof, path, recovery_now_ms())
}

fn report_damaged(path: &Path, reason: &str, outcome: &str) {
    mixdog_rt::node_stderr!("[state] {} is damaged ({reason}); {outcome}", path.display());
}

/// The last good copy `<file>.bak` a recovery would restore; absent while `opts.restore_backup` is off.
fn restorable_backup<P: ReadProof>(lane: &P, path: &Path, validate: Option<Validate>, opts: &Opts) -> io::Result<Parsed> {
    Ok(if opts.restore_backup { parse(read_or_null(lane, &backup_path(path))?, validate) } else { Parsed::Absent })
}

/// Caller holds the file's lock. The file is read again, so one another process has repaired
/// meanwhile is kept. `keep_without_backup` leaves a damaged file in place when there is no
/// good copy: for a file other readers treat "missing" as permissive (a deny list), moving it
/// would fail open. `restore_backup` false never restores `.bak`.
fn recover<P: WriteProof>(lane: &P, path: &Path, validate: Option<Validate>, opts: &Opts) -> io::Result<Option<Value>> {
    let reason = match parse(read_or_null(lane, path)?, validate) {
        Parsed::Ok { value, .. } => return Ok(Some(value)),
        Parsed::Absent | Parsed::Unsupported => return Ok(None),
        Parsed::Damaged(reason) => reason,
    };
    let backup = restorable_backup(lane, path, validate, opts)?;
    if !matches!(backup, Parsed::Ok { .. }) && opts.keep_without_backup {
        report_damaged(path, &reason, "left in place: no good copy to restore");
        return Ok(None);
    }
    let aside = quarantine_path(lane, path);
    crate::publish::rename_with_retry(lane, path, &aside)?;
    match backup {
        Parsed::Ok { value, content } => {
            publish(lane, path, &content, &opts.restore_opts())?;
            report_damaged(path, &reason, &format!("kept as {}; restored the last good copy", aside.display()));
            Ok(Some(value))
        }
        _ => {
            report_damaged(path, &reason, &format!("kept as {}; starting empty", aside.display()));
            Ok(None)
        }
    }
}

/// What the file holds, touching nothing: the first read of a state file, on a read lane.
pub fn peek<P: ReadProof>(lane: &P, path: &Path, validate: Option<Validate>) -> io::Result<Peek> {
    Ok(match parse(read_or_null(lane, path)?, validate) {
        Parsed::Absent => Peek::Absent,
        Parsed::Ok { value, .. } => Peek::Value(value),
        Parsed::Unsupported => Peek::Unsupported,
        Parsed::Damaged(reason) => Peek::Damaged(reason),
    })
}

/// What [`read_json`] would answer for the file, touching nothing: a damaged file is answered with what its recovery would
/// leave in its place (the last good copy `<file>.bak` while `opts.restore_backup`, else nothing), and is neither moved aside
/// nor restored; the flag says it is damaged. A status read that must not repair reads so.
pub fn peek_recovered<P: ReadProof>(lane: &P, path: &Path, validate: Option<Validate>, opts: &Opts) -> io::Result<(Option<Value>, bool)> {
    match parse(read_or_null(lane, path)?, validate) {
        Parsed::Ok { value, .. } => Ok((Some(value), false)),
        Parsed::Absent | Parsed::Unsupported => Ok((None, false)),
        Parsed::Damaged(_) => {
            let backup = restorable_backup(lane, path, validate, opts)?;
            Ok((if let Parsed::Ok { value, .. } = backup { Some(value) } else { None }, true))
        }
    }
}

/// `readJsonStateSync`: the validated value, or `None` (the caller's fallback) when the file is
/// missing, a newer build's, or damaged with no good backup. A damaged file is recovered under
/// its lock; while another holder keeps the lock for the whole wait the file is left in place.
/// Other failures, an unreadable file among them, are errors.
pub fn read_json<P: WriteProof>(lane: &P, path: &Path, validate: Option<Validate>, opts: &Opts) -> io::Result<Option<Value>> {
    let reason = match parse(read_or_null(lane, path)?, validate) {
        Parsed::Ok { value, .. } => return Ok(Some(value)),
        Parsed::Absent | Parsed::Unsupported => return Ok(None),
        Parsed::Damaged(reason) => reason,
    };
    match locked(lane, &lock_path(path), &opts.lock_opts(), || recover(lane, path, validate, opts)) {
        Ok(recovered) => recovered,
        Err(LockError::Io(error)) => Err(error),
        Err(_busy) => {
            report_damaged(path, &reason, "left in place while another writer holds its lock");
            Ok(None)
        }
    }
}

/// `writeFileAtomicSync`. Create-only answers [`Published::Exists`] when the target exists.
pub fn write_file<P: WriteProof>(lane: &P, path: &Path, data: &[u8], opts: &Opts) -> Result<Published, StateError> {
    write_file_stepped(lane, path, data, opts).map_err(|failure| StateError::Io(failure.error))
}

/// Streams bytes into a buffered temp file and publishes it atomically as [`write_file`] does
/// (same lock, backup, create-only, fsync and retry semantics, without buffering the full payload).
pub fn write_file_with<P: WriteProof>(
    lane: &P,
    path: &Path,
    opts: &Opts,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> Result<Published, StateError> {
    write_file_with_stepped(lane, path, opts, |file| {
        let mut writer = io::BufWriter::with_capacity(64 * 1024, file);
        write(&mut writer)?;
        writer.flush()
    })
    .map_err(|failure| StateError::Io(failure.error))
}

/// [`write_file`] that names the call that failed, for a caller that words the error as Node
/// does (`<errno>: <description>, rename '<from>' -> '<to>'`). A lock that stays busy is a
/// failure at no particular step.
pub fn write_file_stepped<P: WriteProof>(lane: &P, path: &Path, data: &[u8], opts: &Opts) -> Result<Published, PublishFailure> {
    write_file_with_stepped(lane, path, opts, |file| file.write_all(data))
}

fn write_file_with_stepped<P: WriteProof>(
    lane: &P,
    path: &Path,
    opts: &Opts,
    write: impl FnOnce(&mut mixdog_fsio::File) -> io::Result<()>,
) -> Result<Published, PublishFailure> {
    if !opts.lock {
        return publish_with(lane, path, opts, write);
    }
    locked(lane, &lock_path(path), &opts.lock_opts(), || publish_with(lane, path, opts, write)).map_err(|error| PublishFailure {
        step: Step::Other,
        error: match error {
            LockError::Io(error) => error,
            busy => io::Error::new(io::ErrorKind::TimedOut, busy.to_string()),
        },
    })?
}

/// `JSON.stringify(value, null, 2)` and a newline (compact: no indentation), written as a parsed
/// document is: a lone surrogate the parser kept is its escape again.
pub fn json_bytes(value: &Value, opts: &Opts) -> Vec<u8> {
    let mut text = mixdog_js::json_stringify_indent_parsed(value, if opts.compact { 0 } else { 2 });
    text.push('\n');
    text.into_bytes()
}

fn publish_json<P: WriteProof>(lane: &P, path: &Path, value: &Value, opts: &Opts) -> io::Result<Published> {
    // A JSON write's backup takes only a replaced version that still parses.
    let mut opts = opts.clone();
    if opts.backup && opts.backup_accepts.is_none() {
        opts.backup_accepts = Some(is_json_content);
    }
    Ok(publish(lane, path, &json_bytes(value, &opts), &opts)?)
}

/// `writeJsonAtomicSync`: `JSON.stringify(value, null, 2)` and a newline.
pub fn write_json<P: WriteProof>(lane: &P, path: &Path, value: &Value, opts: &Opts) -> Result<Published, StateError> {
    if opts.lock {
        return Ok(locked(lane, &lock_path(path), &opts.lock_opts(), || publish_json(lane, path, value, opts))??);
    }
    Ok(publish_json(lane, path, value, opts)?)
}

/// `updateJsonAtomicSync`: under the file's lock, read (a damaged file is kept aside, never
/// silently overwritten, and its last good copy is the mutator's input; a missing one is
/// `None`), run `mutator`, and write what it returns. `Ok(None)` from the mutator writes
/// nothing. The answer is the new value, or the value read when nothing was written.
pub fn update_json<P: WriteProof, E>(
    lane: &P,
    path: &Path,
    mutator: impl FnOnce(Option<Value>) -> Result<Option<Value>, E>,
    opts: &Opts,
) -> Result<Option<Value>, StateError<E>> {
    locked(lane, &lock_path(path), &opts.lock_opts(), || {
        let current = match parse(read_or_null(lane, path)?, None) {
            Parsed::Ok { value, .. } => Some(value),
            Parsed::Absent | Parsed::Unsupported => None,
            Parsed::Damaged(_) => recover(lane, path, None, opts)?,
        };
        match mutator(current.clone()).map_err(StateError::Mutator)? {
            None => Ok(current),
            Some(next) => {
                publish_json(lane, path, &next, opts)?;
                Ok(Some(next))
            }
        }
    })?
}

/// `renameWithRetrySync`: `fs::rename(src, dst)` retried on EPERM / EACCES / EBUSY / EEXIST
/// (Windows: access denied, sharing and lock violations, exists) on Node's schedule, 25, 50,
/// 100 ms, then 200 ms, with jitter, at most 24 attempts; a refusal over a read-only target
/// ends it at once. Sleeps on the lane thread.
pub fn rename_with_retry<P: WriteProof>(lane: &P, src: &Path, dst: &Path) -> io::Result<()> {
    crate::publish::rename_with_retry(lane, src, dst)
}

/// `withFileLockSync` over `<file>.lock`.
pub fn with_lock<P: WriteProof, R>(lane: &P, path: &Path, opts: &LockOpts, body: impl FnOnce() -> R) -> Result<R, LockError> {
    locked(lane, &lock_path(path), opts, body)
}
