//! Shared pieces of the file tools: path resolution and display,
//! text decoding, output markers, cancellation/deadline guards.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::future::Future;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use crate::exec::path_locks::PathLocks;
use crate::exec::path_locks::lock_paths;

use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::common::EventSource;
use mixdog_core_api::domain::fs::FsError;
use mixdog_core_api::domain::fs::FsErrorKind;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolErrorCode;
use mixdog_core_api::domain::tool::ToolOutput;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_protocol::JsonValue;
use mixdog_rt::LaneToken;

pub(crate) use super::path_admit::Access;

/// Model-facing byte cap of one tool result (`TOOL_OUTPUT_MAX_BYTES`, `MIXDOG_TOOL_OUTPUT_MAX_BYTES`).
pub(crate) fn output_max_bytes() -> usize {
    static MAX: std::sync::LazyLock<usize> =
        std::sync::LazyLock::new(|| crate::env_int::positive_env_int(std::env::var("MIXDOG_TOOL_OUTPUT_MAX_BYTES").ok().as_deref(), 50 * 1024));
    *MAX
}

/// Model-facing byte cap of locator tools: find, glob, list (`LOCATOR_OUTPUT_MAX_BYTES`, `MIXDOG_LOCATOR_OUTPUT_MAX_BYTES`).
pub(crate) fn locator_max_bytes() -> usize {
    static MAX: std::sync::LazyLock<usize> =
        std::sync::LazyLock::new(|| crate::env_int::positive_env_int(std::env::var("MIXDOG_LOCATOR_OUTPUT_MAX_BYTES").ok().as_deref(), 20 * 1024));
    *MAX
}

/// Model-facing byte cap of grep (`GREP_OUTPUT_MAX_BYTES`, `MIXDOG_GREP_OUTPUT_MAX_BYTES`).
pub(crate) fn grep_max_bytes() -> usize {
    static MAX: std::sync::LazyLock<usize> =
        std::sync::LazyLock::new(|| crate::env_int::positive_env_int(std::env::var("MIXDOG_GREP_OUTPUT_MAX_BYTES").ok().as_deref(), 48 * 1024));
    *MAX
}

/// Directory names pruned unless `include_noise` is set.
pub(crate) const NOISE_DIRS: &[&str] =
    &["node_modules", ".git", ".next", ".nuxt", ".svelte-kit", ".cache", ".parcel-cache", ".turbo", "venv", ".venv", "__pycache__", ".pytest_cache", ".gradle"];

/// [`NOISE_DIRS`] as a walk's `Descent::bare`: each noise folder listed, never entered.
pub(crate) fn noise_bare() -> Vec<String> {
    NOISE_DIRS.iter().map(|n| (*n).to_owned()).collect()
}

/// The stats a listing or a ranking of walked files has asked for and not yet taken: they run on the interactive lane,
/// whose threads bound how many run at once; this bounds what is queued for them.
pub(crate) const STATS_AHEAD: usize = 64;

/// The result's `meta` keys the run's trace row reads (Node's `resultTelemetry` and `localSearchTelemetry` objects of
/// the call, `agent-trace-format.mjs` `traceAgentTool`); never model text.
pub const RESULT_TELEMETRY_META: &str = "resultTelemetry";
pub const LOCAL_SEARCH_META: &str = "localSearchTelemetry";

pub(crate) fn text_output(text: impl Into<String>) -> ToolOutput {
    ToolOutput { parts: vec![ToolPart::Text(text.into())], ..ToolOutput::default() }
}

/// An error whose model text is `message` (callers include the `Error: ` prefix).
pub(crate) fn fail(code: ToolErrorCode, message: impl Into<String>) -> ToolError {
    ToolError::new(code, message)
}

pub(crate) fn invalid(field: &str, reason: &str, message: impl Into<String>) -> ToolError {
    fail(ToolErrorCode::InvalidArgs { field: field.to_owned(), reason: reason.to_owned() }, message)
}

/// The optional scope `key` of list, find or glob as Node's argument guard leaves it (arg-guard.mjs
/// `validateBuiltinArgs`): null and a blank string are absent (the cwd); an array is flattened one level with null and
/// blank entries dropped, and is absent when that left nothing of a non-empty array; any other value, an array included,
/// is refused with `refusal(<type>)`.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(crate) fn optional_path_arg<'a>(args: &'a JsonValue, key: &str, refusal: impl Fn(&str) -> String) -> Result<Option<&'a str>, ToolError> {
    let blank = |v: &JsonValue| v.is_null() || v.as_str().is_some_and(|s| mixdog_js::js_trim(s).is_empty());
    match args.get(key) {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::String(s)) => Ok((!mixdog_js::js_trim(s).is_empty()).then_some(s.as_str())),
        Some(JsonValue::Array(items))
            if !items.is_empty() && items.iter().flat_map(|item| item.as_array().map_or(std::slice::from_ref(item), Vec::as_slice)).all(blank) =>
        {
            Ok(None)
        }
        Some(other) => Err(invalid(key, "type", refusal(super::read_legacy::describe_type(other)))),
    }
}

pub(crate) fn cancelled() -> ToolError {
    fail(ToolErrorCode::Cancelled, "Error: tool call cancelled")
}

pub(crate) fn deadline_exceeded(name: &str, partial: bool) -> ToolError {
    fail(ToolErrorCode::DeadlineExceeded { partial }, format!("Error: read-only I/O tool \"{name}\" exceeded its deadline."))
}

/// Maps a file-service failure to the typed error plus its model text.
pub(crate) fn fs_failure(err: &FsError, shown: &str) -> ToolError {
    match &err.kind {
        FsErrorKind::NotFound => fail(ToolErrorCode::NotFound { target: shown.to_owned() }, format!("Error: ENOENT: no such file or directory: {shown}")),
        FsErrorKind::PermissionDenied => fail(ToolErrorCode::PermissionDenied, format!("Error: EACCES: permission denied: {shown}")),
        FsErrorKind::OutcomeUnknown => {
            let mut e = fail(ToolErrorCode::OutcomeUnknown, format!("Error: {shown}: write outcome unknown; re-read before retrying"));
            e.outcome_unknown = true;
            e
        }
        FsErrorKind::IsADirectory => fail(ToolErrorCode::Io { os_code: None }, format!("Error: {shown} is a directory")),
        FsErrorKind::NotADirectory => fail(ToolErrorCode::Io { os_code: None }, format!("Error: not a directory — {shown}")),
        // The OS error by libuv's name, as Node's message starts with it; one the name table does not
        // know keeps the plain I/O text rather than claiming an unknown error.
        FsErrorKind::Io { .. } | FsErrorKind::AlreadyExists => {
            let os_code = if let FsErrorKind::Io { os_code } = &err.kind { *os_code } else { None };
            let text = match super::os_error::cause(&err.kind) {
                Some(cause) => format!("Error: {cause}: {shown}"),
                None => format!("Error: I/O failure on {shown}"),
            };
            fail(ToolErrorCode::Io { os_code }, text)
        }
        other => fail(ToolErrorCode::Io { os_code: None }, format!("Error: {other:?} on {shown}")),
    }
}

/// [`fs_failure`]'s typed error for `err`, with Node's wording of the failed call as its text.
pub(crate) fn fs_failure_worded(err: &FsError, shown: &str, text: String) -> ToolError {
    ToolError { message_for_model: text, ..fs_failure(err, shown) }
}

/// Sleeps until `at`; never resolves without one.
pub(super) async fn sleep_until_opt(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => mixdog_rt::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Resolves when the call's deadline passes; never when it has none.
async fn deadline_passed(ctx: &ToolContext) {
    sleep_until_opt(ctx.deadline.map(tokio::time::Instant::from_std)).await;
}

/// Runs `fut` until it ends, the call is cancelled, or the deadline passes.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(crate) async fn guarded<F: Future>(ctx: &ToolContext, name: &str, fut: F) -> Result<F::Output, ToolError> {
    tokio::select! {
        out = fut => Ok(out),
        () = ctx.cancel.cancelled() => Err(cancelled()),
        () = deadline_passed(ctx) => Err(deadline_exceeded(name, false)),
    }
}

/// A step that changes the disk: the call's cancellation is checked before it starts and never raced against it, so a
/// step that ran is answered as it ended. The wait is bounded by the deadline only, and a step still running then may
/// yet publish, so the deadline answers an unknown outcome. A step that should give up part way takes the token itself.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(crate) async fn publish_guarded<F: Future>(ctx: &ToolContext, name: &str, fut: F) -> Result<F::Output, ToolError> {
    if ctx.cancel.is_cancelled() {
        return Err(cancelled());
    }
    tokio::select! {
        out = fut => Ok(out),
        () = deadline_passed(ctx) => {
            let mut e = fail(
                ToolErrorCode::OutcomeUnknown,
                format!("Error: \"{name}\" exceeded its deadline while writing; the write may still complete; re-read before retrying"),
            );
            e.outcome_unknown = true;
            Err(e)
        }
    }
}

/// The answer of a write the call's cancellation stopped before it was published: a plain cancel, or one that names
/// what its cleanup could not remove and is still on disk.
pub(crate) fn cancelled_write(left: &[AbsPath]) -> ToolError {
    if left.is_empty() {
        return cancelled();
    }
    let names: Vec<String> = left.iter().map(|p| super::patch_guard::normalize_output_path(&p.as_path().to_string_lossy())).collect();
    fail(
        ToolErrorCode::Cancelled,
        format!("Error: tool call cancelled before the write was published, but its cleanup failed; still on disk: {}", names.join(", ")),
    )
}

/// One file write that honours the call's cancellation where it matters: the job checks it immediately before it
/// publishes, so a cancelled call never replaces the file, while one that arrives after the rename finds the write done
/// and answers it so.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(crate) async fn write_guarded(
    ctx: &ToolContext,
    name: &str,
    request: mixdog_core_api::domain::fs::WriteRequest,
) -> Result<Result<mixdog_core_api::domain::fs::FileStat, FsError>, ToolError> {
    match publish_guarded(ctx, name, ctx.files.write_cancellable(ctx.io.durability, request, ctx.cancel.clone())).await? {
        Err(FsError { kind: FsErrorKind::Cancelled { left }, .. }) => Err(cancelled_write(&left)),
        other => Ok(other),
    }
}

/// What a write tool holds for its whole read-modify-write: the shared per-path locks (which the
/// other write tools take too) and Node's cross-process advisory lock. The advisory
/// lock is released first.
#[must_use = "the paths stay locked while the guard lives"]
pub(crate) struct WriteLocks {
    _advisory: super::advisory::Advisory,
    _paths: PathLocks,
}

/// Node `withBuiltinPathLocks(lockPaths, () => withAdvisoryLocks(lockPaths, …))` of `apply_patch`.
/// Each target's real location joins the in-process set, the key `edit` holds, so two routes to
/// one file (a junction and its referent) queue here and never poll the advisory file.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(crate) async fn lock_patch_targets(ctx: &ToolContext, targets: &[AbsPath]) -> Result<WriteLocks, ToolError> {
    let mut keys: Vec<PathBuf> = targets.iter().map(|t| t.as_path().to_path_buf()).collect();
    for target in targets {
        keys.extend(real_target_on_lane(ctx, target.as_path()).await?);
    }
    let refs: Vec<&Path> = keys.iter().map(PathBuf::as_path).collect();
    let paths = lock_paths(&refs, &ctx.cancel).await.ok_or_else(cancelled)?;
    let given: Vec<&Path> = targets.iter().map(AbsPath::as_path).collect();
    let advisory = super::advisory::lock(ctx, &given).await?;
    if ctx.cancel.is_cancelled() {
        return Err(cancelled());
    }
    Ok(WriteLocks { _advisory: advisory, _paths: paths })
}

/// The nearest existing ancestor of `full` (itself included), as Node's `realpathNearestExisting` probes it.
#[allow(clippy::disallowed_methods, reason = "runs only as an interactive-lane job body (real_target_on_lane, resolve_write_target)")]
fn existing_probe(full: &Path) -> Option<&Path> {
    let mut probe = full;
    while !probe.exists() {
        probe = probe.parent().filter(|p| *p != probe)?;
    }
    Some(probe)
}

/// Node `realpathNearestExisting`: the nearest existing ancestor of `full` (itself included) and
/// its real path. `None` when nothing on the path exists or cannot be resolved.
fn nearest_existing(full: &Path) -> Option<(&Path, PathBuf)> {
    let probe = existing_probe(full)?;
    // Node's `realpathSync` has no `\\?\` prefix, and the lock key must read like the other tools'. A folder that cannot
    // be opened (a protected system folder) still resolves through Node's component walk, which only lstats.
    let real = mixdog_workspace::pathguard::canonical(probe).ok().or_else(|| mixdog_workspace::pathguard::node_realpath(probe).ok())?;
    Some((probe, real))
}

/// [`nearest_existing`] joined back to the missing tail: the target with its nearest existing
/// ancestor resolved through symlinks and junctions.
fn real_target(full: &Path) -> Option<PathBuf> {
    let (probe, real) = nearest_existing(full)?;
    Some(real.join(full.strip_prefix(probe).ok()?))
}

/// Node `guardRealTarget`: when the nearest existing ancestor of the target (the target itself when it exists) is not
/// its own real path (a link lies on the way), the real path meets `guardWritePath`; a special file is refused.
#[allow(clippy::disallowed_methods, reason = "runs only as an interactive-lane job body (admit)")]
fn guard_real_target(roots: &[String], full: &Path) -> Option<String> {
    if let Some(probe) = existing_probe(full)
        && let Ok(real) = mixdog_workspace::pathguard::node_realpath(probe)
        && real != probe
        && let Some(refusal) = super::path_admit::string_refusal(roots, &real.to_string_lossy(), Access::Write)
    {
        return Some(format!("{refusal} (symlink target of {})", super::patch_guard::normalize_output_path(&probe.to_string_lossy())));
    }
    let special = std::fs::metadata(full).is_ok_and(|meta| mixdog_js::device_paths::is_special_file(&meta));
    special.then(|| {
        format!(
            "Error: cannot write special file (FIFO / character / block device / socket): {}",
            super::patch_guard::normalize_output_path(&full.to_string_lossy())
        )
    })
}

/// The one entry of every file tool's path: `raw`, resolved against `base` (the root the call runs in), is judged before
/// the OS sees it. The spelling given and its resolution are judged as strings against the root, every link on the way
/// is read with `lstat` (nothing is opened or stat'ed through one), and a write target then proves reachable and meets
/// Node's `guardRealTarget`. A write target is resolved as it is judged, `~` and the host's drive spelling read; one that
/// is not there by its own name is the file there by the other Unicode form of it. `Ok(Err(text))` is the refusal.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(crate) async fn admit(ctx: &ToolContext, base: &AbsPath, raw: &str, access: Access) -> Result<Result<AbsPath, String>, ToolError> {
    use unicode_normalization::UnicodeNormalization;
    if access == Access::Read {
        return admit_spelled(ctx, base, raw, raw, access).await;
    }
    let spelled = super::read::normalize_read_path(raw);
    let admitted = admit_spelled(ctx, base, raw, &spelled, access).await?;
    if let Ok(abs) = &admitted
        && !spelled.is_ascii()
        && !is_there(ctx, abs).await?
    {
        for other in [spelled.nfc().collect::<String>(), spelled.nfd().collect()] {
            if other != spelled
                && let Ok(other) = admit_spelled(ctx, base, raw, &other, access).await?
                && is_there(ctx, &other).await?
            {
                return Ok(Ok(other));
            }
        }
    }
    Ok(admitted)
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
#[allow(clippy::disallowed_methods, reason = "an interactive-lane job body")]
async fn is_there(ctx: &ToolContext, abs: &AbsPath) -> Result<bool, ToolError> {
    let full = abs.as_path().to_path_buf();
    on_interactive(ctx, move || std::fs::symlink_metadata(&full).is_ok()).await
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn admit_spelled(ctx: &ToolContext, base: &AbsPath, raw: &str, spelled: &str, access: Access) -> Result<Result<AbsPath, String>, ToolError> {
    let roots = super::path_admit::roots_of(base.as_path());
    if let Some(text) = super::path_admit::string_refusal(&roots, spelled, access) {
        return Ok(Err(text));
    }
    let abs = lexical_path(base, spelled)?;
    if let Some(text) = super::path_admit::string_refusal(&roots, &abs.as_path().to_string_lossy(), access) {
        return Ok(Err(text));
    }
    let (full, root, shown) = (abs.as_path().to_path_buf(), base.as_path().to_path_buf(), raw.to_owned());
    let linked = on_interactive(ctx, move || symlink_target_refusal(&super::path_admit::lane_roots(&root), &full, &shown)).await?;
    if let Some(text) = linked {
        return Ok(Err(if access == Access::Write { text.replacen("Error: cannot read ", "Error: cannot write ", 1) } else { text }));
    }
    if access == Access::Write {
        assert_reachable(ctx, &abs).await?;
        let (full, root) = (abs.as_path().to_path_buf(), base.as_path().to_path_buf());
        if let Some(text) = on_interactive(ctx, move || guard_real_target(&super::path_admit::lane_roots(&root), &full)).await? {
            return Ok(Err(text));
        }
    }
    Ok(Ok(abs))
}

/// Whether the OS may be asked to follow `path`, a path the caller did not name (a walked entry, a joined candidate):
/// the same judgement as [`admit`], and a refused one is left out as an entry that cannot be read is.
pub(crate) async fn followable(ctx: &ToolContext, path: &AbsPath) -> bool {
    matches!(admit(ctx, &ctx.cwd, &path.as_path().to_string_lossy(), Access::Read).await, Ok(Ok(_)))
}

/// Admits a batch of distinct directory paths for reading with the same judgement as [`followable`], computing the
/// canonical roots once and checking each non-link ancestor at most once per chunk.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(crate) async fn admit_dirs(ctx: &ToolContext, dirs: Vec<PathBuf>) -> Result<HashSet<PathBuf>, ToolError> {
    if dirs.is_empty() {
        return Ok(HashSet::new());
    }
    let roots = super::path_admit::roots_of(ctx.cwd.as_path());
    let mut candidates = Vec::with_capacity(dirs.len());
    for dir in dirs {
        let raw = dir.to_string_lossy().into_owned();
        if super::path_admit::string_refusal(&roots, &raw, Access::Read).is_some() {
            continue;
        }
        let Ok(abs) = lexical_path(&ctx.cwd, &raw) else { continue };
        if super::path_admit::string_refusal(&roots, &abs.as_path().to_string_lossy(), Access::Read).is_some() {
            continue;
        }
        candidates.push((dir, abs.as_path().to_path_buf(), raw));
    }
    if candidates.is_empty() {
        return Ok(HashSet::new());
    }
    const BATCH: usize = 256;
    let mut lane_roots: Option<Arc<Vec<String>>> = None;
    let mut allowed = HashSet::with_capacity(candidates.len());
    let mut iter = candidates.into_iter();
    loop {
        if ctx.cancel.is_cancelled() {
            return Err(cancelled());
        }
        let chunk: Vec<_> = iter.by_ref().take(BATCH).collect();
        if chunk.is_empty() {
            break;
        }
        let base = ctx.cwd.as_path().to_path_buf();
        let existing_roots = lane_roots.clone();
        let res = on_interactive(ctx, move || {
            let roots = existing_roots.unwrap_or_else(|| Arc::new(super::path_admit::lane_roots(&base)));
            let mut non_links = HashSet::new();
            let mut ok = Vec::with_capacity(chunk.len());
            for (orig, full, shown) in chunk {
                if symlink_target_refusal_with(&roots, &full, &shown, Some(&mut non_links)).is_none() {
                    ok.push(orig);
                }
            }
            (roots, ok)
        })
        .await;
        match res {
            Ok((roots, ok)) => {
                lane_roots = Some(roots);
                allowed.extend(ok);
            }
            Err(_) if ctx.cancel.is_cancelled() => return Err(cancelled()),
            Err(_) => break,
        }
    }
    Ok(allowed)
}

/// Node `resolveTargetPath` of the edit adapter: [`admit`] for a write, a refusal rather than malformed arguments (Node's
/// `_isToolArgShapeFailure` does not count it). A blank spelling is the cwd.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(crate) async fn resolve_write_target(ctx: &ToolContext, raw: &str) -> Result<AbsPath, ToolError> {
    let refuse = |text: String| crate::orch::util::refused("write-path-guard", text);
    // `urlAsPathMessage`: a URL is no path, and the guards would word it as a trailing-dot or stream refusal.
    if url_as_path(raw) {
        return Err(refuse(URL_AS_PATH.to_owned()));
    }
    let raw = if mixdog_js::js_trim(raw).is_empty() { "." } else { raw };
    admit(ctx, &ctx.cwd, raw, Access::Write).await?.map_err(refuse)
}

fn link_spelling(target: &Path) -> String {
    let spelling = fwd(target);
    if !cfg!(windows) {
        return spelling;
    }
    if let Some(share) = spelling.strip_prefix("//?/UNC/") {
        format!("//{share}")
    } else if let Some(drive) = spelling.strip_prefix("//?/")
        && drive.as_bytes().get(1) == Some(&b':')
    {
        drive.to_owned()
    } else {
        spelling
    }
}

fn refused_link_target(roots: &[String], path: &Path, refusal: &str, shown: &str) -> Option<String> {
    target_refusal(roots, path, shown).or_else(|| Some(format!("Error: {refusal}: {shown} → {}", fwd(path))))
}

/// Node `symlinkTargetGuard` (read-single-guards.mjs): where `full` really lives, when that is a UNC share, a Windows
/// device namespace, a blocked device file or a special file. Reaching such a target through a link would authenticate
/// to a remote host or hang on a device, whatever the spelling of the link. Only a link is resolved, and with the OS's
/// own resolver as Node's `fsPromises.realpath` does: a file on a mapped drive is then the share it lives on. The
/// refusal names the link and its target.
#[allow(clippy::disallowed_methods, reason = "runs only as an interactive-lane job body (symlink_refusal)")]
pub(super) fn symlink_target_refusal(roots: &[String], full: &Path, shown: &str) -> Option<String> {
    symlink_target_refusal_with(roots, full, shown, None)
}

#[allow(clippy::disallowed_methods, reason = "runs only as an interactive-lane job body (symlink_refusal)")]
fn symlink_target_refusal_with(roots: &[String], full: &Path, shown: &str, mut non_links: Option<&mut HashSet<PathBuf>>) -> Option<String> {
    let judge = |text: &str| super::path_admit::judge(roots, text, Access::Read);
    // Inspect ancestors before the leaf; probing through a refused directory link already crosses it.
    let mut full = full.to_path_buf();
    let mut followed = false;
    for _ in 0..40 {
        let mut next_link = None;
        let ancestors: Vec<_> = full.ancestors().collect();
        for path in ancestors.into_iter().rev() {
            // Skip Windows' bare drive prefix (`C:`); `C:\` is the first actual ancestor.
            if cfg!(windows) && !path.has_root() {
                continue;
            }
            if non_links.as_deref().is_some_and(|seen| seen.contains(path)) {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(path) else { break };
            if meta.file_type().is_symlink() {
                let Ok(target) = std::fs::read_link(path) else {
                    return Some(format!("Error: cannot verify symbolic link for read: {shown}"));
                };
                let spelling = link_spelling(&target);
                if let Some(refusal) = judge(&spelling) {
                    return refused_link_target(roots, Path::new(&spelling), refusal, shown);
                }
                let target = path.parent().unwrap_or(path).join(if cfg!(windows) { PathBuf::from(spelling) } else { target });
                let target = mixdog_workspace::pathguard::lexical(&target);
                if let Some(refusal) = judge(&fwd(&target)) {
                    return refused_link_target(roots, &target, refusal, shown);
                }
                next_link = Some(target.join(full.strip_prefix(path).ok()?));
                break;
            }
            if let Some(seen) = non_links.as_deref_mut() {
                seen.insert(path.to_path_buf());
            }
        }
        match next_link {
            Some(path) => {
                followed = true;
                full = path;
            }
            None => {
                if let Some(reason) = judge(&fwd(&full)) {
                    return refused_link_target(roots, &full, reason, shown);
                }
                // Native canonicalization also identifies a mapped share when the path was reached through a link.
                if followed && let Ok(real) = mixdog_workspace::pathguard::canonical(&full) {
                    return target_refusal(roots, &real, shown);
                }
                return None;
            }
        }
    }
    Some(format!("Error: cannot resolve read path (too many symbolic links): {shown}"))
}

/// The refusal a link's real path `real` earns, in Node's order: blocked device, UNC, Windows device, special file.
#[allow(clippy::disallowed_methods, reason = "runs only as an interactive-lane job body (symlink_refusal)")]
pub(super) fn target_refusal(roots: &[String], real: &Path, shown: &str) -> Option<String> {
    let target = real.to_string_lossy().into_owned();
    // What a link's target adds below the root is no share: a root may itself be one.
    let added = super::path_admit::judged(roots, &target);
    let what = if super::read_paths::is_blocked_device_path(&target) {
        "device file via symlink (would block or produce infinite output)"
    } else if super::read_paths::is_unc_path(&added) {
        "UNC / SMB path via symlink (network credential leak risk)"
    } else if super::read_paths::is_windows_device_path(&added) {
        "Windows device path via symlink (reserved name or raw-device namespace)"
    } else if std::fs::metadata(real).is_ok_and(|meta| mixdog_js::device_paths::is_special_file(&meta)) {
        "special file via symlink (FIFO / character / block device / socket)"
    } else {
        return None;
    };
    Some(format!("Error: cannot read {what}: {} → {}", super::patch_guard::normalize_output_path(shown), super::patch_guard::normalize_output_path(&target)))
}

/// Runs a step of the call as a job on the interactive lane. A busy lane is waited for, in order. A step that did not run
/// answers the call's cancellation when that is why, else what the lane said.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(crate) async fn on_interactive<R: Send + 'static>(ctx: &ToolContext, work: impl FnOnce() -> R + Send + 'static) -> Result<R, ToolError> {
    let unrun = |said: String| {
        if ctx.cancel.is_cancelled() { cancelled() } else { fail(ToolErrorCode::Io { os_code: None }, format!("Error: the file step did not run: {said}")) }
    };
    let job = ctx.io.interactive.submit_wait(&ctx.cancel, move |_| work()).await.map_err(|refused| unrun(refused.to_string()))?;
    job.await.map_err(|dropped| unrun(dropped.to_string()))
}

/// `urlAsPathMessage`'s answer, as the tool words it.
pub(crate) const URL_AS_PATH: &str = "Error: this is a URL; use web_fetch";

/// `urlAsPathMessage`: the text starts with `http://` or `https://` (after any white space).
pub(crate) fn url_as_path(raw: &str) -> bool {
    let text = mixdog_js::js_trim_start(raw).as_bytes();
    [&b"http://"[..], b"https://"].iter().any(|scheme| text.len() >= scheme.len() && text[..scheme.len()].eq_ignore_ascii_case(scheme))
}

/// Node `FS_REACHABILITY_EXTENDED_MS`: how long a path's stat is awaited before the path is called unreachable.
const REACHABILITY_DEADLINE: std::time::Duration = std::time::Duration::from_millis(15_000);

/// Node `assertPathsReachable` of one path: the stat alone is awaited, and only a stat that never answers is refused
/// (a missing or denied path answered, so the tool words its own error).
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(crate) async fn assert_reachable(ctx: &ToolContext, path: &AbsPath) -> Result<(), ToolError> {
    let probe = ctx.files.stat(ctx.io.interactive, path.clone());
    match guarded(ctx, "edit", mixdog_rt::time::timeout(REACHABILITY_DEADLINE, probe)).await? {
        Ok(_) => Ok(()),
        Err(_) => Err(fail(
            ToolErrorCode::Io { os_code: None },
            format!(
                "Error: path unreachable: stat exceeded {}ms (possible dead mount / hung filesystem): {}",
                REACHABILITY_DEADLINE.as_millis(),
                path.as_path().display()
            ),
        )),
    }
}

/// [`real_target`] as a job on the interactive lane.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn real_target_on_lane(ctx: &ToolContext, full: &Path) -> Result<Option<PathBuf>, ToolError> {
    let target = full.to_path_buf();
    on_interactive(ctx, move || real_target(&target)).await
}

/// The locks `edit` takes: the target and where it really lives, so two routes to one file (a
/// symlink and its referent) serialize. Once held, the real location is resolved again; a target
/// that moved while the locks were awaited is refused, as in Node's `withEditTargetLock`.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(crate) async fn lock_edit_target(ctx: &ToolContext, target: &AbsPath) -> Result<WriteLocks, ToolError> {
    let unresolved = || invalid("file_path", "unresolvable", "Error: cannot resolve edit target for locking");
    let real = real_target_on_lane(ctx, target.as_path()).await?.ok_or_else(unresolved)?;
    let paths = lock_paths(&[target.as_path(), real.as_path()], &ctx.cancel).await.ok_or_else(cancelled)?;
    let advisory = super::advisory::lock(ctx, &[real.as_path()]).await?;
    if ctx.cancel.is_cancelled() {
        return Err(cancelled());
    }
    let locks = WriteLocks { _advisory: advisory, _paths: paths };
    if real_target_on_lane(ctx, target.as_path()).await?.as_deref() != Some(real.as_path()) {
        return Err(fail(
            ToolErrorCode::Stale { expected: real.display().to_string(), actual: "moved".to_owned() },
            "Error: edit target changed while acquiring its lock",
        ));
    }
    Ok(locks)
}

/// How a bounded pull ended.
pub(crate) enum PullEnd {
    Exhausted,
    Cancelled,
    Deadline,
    /// The pull's own timer passed first ([`pull_until`]).
    Timer,
}

/// [`pull_all`], ended also by `timer`. A pull its timer ended is not closed: the caller drops the source, which stops its
/// producer without waiting for it, as a close the deadline cut short is.
pub(crate) async fn pull_until<T: Send>(
    ctx: &ToolContext,
    source: &mut dyn EventSource<T>,
    timer: impl Future<Output = ()>,
    mut sink: impl FnMut(T) -> bool,
) -> PullEnd {
    let mut timer = std::pin::pin!(timer);
    // One wait for the cancel and one for the deadline serve every item, as [`guarded`] would for each.
    let mut cancelled = std::pin::pin!(ctx.cancel.cancelled());
    let mut deadline = std::pin::pin!(deadline_passed(ctx));
    let end = loop {
        let next = tokio::select! {
            biased;
            next = async {
                tokio::select! {
                    out = source.next() => Ok(out),
                    () = &mut cancelled => Err(PullEnd::Cancelled),
                    () = &mut deadline => Err(PullEnd::Deadline),
                }
            } => next,
            () = &mut timer => break PullEnd::Timer,
        };
        match next {
            Ok(Some(item)) => {
                if !sink(item) {
                    break PullEnd::Exhausted;
                }
            }
            Ok(None) => break PullEnd::Exhausted,
            Err(end) => break end,
        }
    };
    // The timer ends the pull before the call's own deadline so the caller still answers in time; a close of a producer
    // stuck in a read lasts up to the search's cancel grace, longer than what the timer leaves.
    if !matches!(end, PullEnd::Timer) {
        let _ = guarded(ctx, "close", source.close()).await;
    }
    end
}

/// Pulls `source` into `sink` until it ends, `sink` returns `false`, the call
/// is cancelled or the deadline passes, then closes it within the same
/// deadline and cancellation, as Node ends its search child. The source's
/// `close` says what has ended when it returns; one the deadline or the
/// cancellation cuts short is dropped, which stops its producer without
/// waiting for it.
pub(crate) async fn pull_all<T: Send>(ctx: &ToolContext, source: &mut dyn EventSource<T>, sink: impl FnMut(T) -> bool) -> PullEnd {
    pull_until(ctx, source, std::future::pending(), sink).await
}

/// Resolves a model-supplied path against the root `cwd`, lexically, and refuses what it adds to that root as a share or
/// a device ([`admit`] is the entry of a path that is then opened: it also reads the links on the way).
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(crate) fn resolve_path(cwd: &AbsPath, raw: &str) -> Result<AbsPath, ToolError> {
    let abs = lexical_path(cwd, raw)?;
    match super::path_admit::string_refusal(&super::path_admit::roots_of(cwd.as_path()), &abs.as_path().to_string_lossy(), Access::Read) {
        Some(text) => Err(crate::orch::util::refused("path-guard", text)),
        None => Ok(abs),
    }
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) fn lexical_path(cwd: &AbsPath, raw: &str) -> Result<AbsPath, ToolError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(invalid("path", "empty", "Error: path must not be empty"));
    }
    let joined = if Path::new(trimmed).is_absolute() { PathBuf::from(trimmed) } else { cwd.as_path().join(trimmed) };
    let mut out = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    AbsPath::new(out).ok_or_else(|| invalid("path", "not absolute", format!("Error: cannot resolve path {trimmed}")))
}

pub(crate) fn fwd(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Path shown to the model: relative to the cwd when inside it.
pub(crate) fn display_path(path: &Path, cwd: &AbsPath) -> String {
    display_under(path, cwd.as_path())
}

/// Path relative to `root`; the absolute form when it escapes `root`.
pub(crate) fn display_under(path: &Path, root: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(rel) if !rel.as_os_str().is_empty() => fwd(rel),
        _ => fwd(path),
    }
}

pub(crate) fn has_glob_magic(s: &str) -> bool {
    s.contains(['*', '?', '[', '{'])
}

/// Node `extractGlobBaseDirectory`: the directory written before the first wildcard (none when the
/// pattern starts in its first segment) and the rest of the pattern, without leading slashes.
pub(crate) fn extract_glob_base_directory(pattern: &str) -> (Option<String>, String) {
    let wild = pattern.find(['*', '?', '[', '{']).unwrap_or(pattern.len());
    let Some(sep) = pattern[..wild].rfind(['/', '\\']) else {
        return (None, pattern.to_owned());
    };
    let mut base = pattern[..sep].to_owned();
    if cfg!(windows) && base.len() == 2 && base.as_bytes()[0].is_ascii_alphabetic() && base.as_bytes()[1] == b':' {
        base.push('\\');
    }
    let rest = pattern[sep + 1..].trim_start_matches('/').to_owned();
    ((!base.is_empty()).then_some(base), rest)
}

/// Directory entry order of `list`: case-insensitive, lowercase first on ties.
pub(crate) fn compare_names(a: &str, b: &str) -> Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| b.cmp(a))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Codec {
    pub encoding: Encoding,
    pub bom: bool,
}

/// Strict decode: a BOM-declared UTF-16 body, or UTF-8 without NUL bytes.
/// `Err(reason)` is the typed `not_text` reason.
pub(crate) fn decode_text(bytes: &[u8]) -> Result<(String, Codec), String> {
    let utf16 = |body: &[u8], le: bool| -> Result<String, String> {
        if !body.len().is_multiple_of(2) {
            return Err("utf16 body has an odd trailing byte".to_owned());
        }
        let units: Vec<u16> =
            body.as_chunks::<2>().0.iter().map(|p| if le { u16::from_le_bytes([p[0], p[1]]) } else { u16::from_be_bytes([p[0], p[1]]) }).collect();
        String::from_utf16(&units).map_err(|_| "invalid utf16".to_owned())
    };
    if let Some(body) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let codec = Codec { encoding: Encoding::Utf16Le, bom: true };
        return utf16(body, true).map(|s| (s, codec));
    }
    if let Some(body) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let codec = Codec { encoding: Encoding::Utf16Be, bom: true };
        return utf16(body, false).map(|s| (s, codec));
    }
    let (body, bom) = match bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        Some(rest) => (rest, true),
        None => (bytes, false),
    };
    if body.contains(&0) {
        return Err("nul_without_utf16_bom".to_owned());
    }
    match std::str::from_utf8(body) {
        Ok(s) => Ok((s.to_owned(), Codec { encoding: Encoding::Utf8, bom })),
        Err(e) => Err(format!("invalid_utf8@{}", e.valid_up_to())),
    }
}

pub(crate) fn encode_text(text: &str, codec: Codec) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() + 3);
    match codec.encoding {
        Encoding::Utf8 => {
            if codec.bom {
                out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
            }
            out.extend_from_slice(text.as_bytes());
        }
        Encoding::Utf16Le => {
            if codec.bom {
                out.extend_from_slice(&[0xFF, 0xFE]);
            }
            for u in text.encode_utf16() {
                out.extend_from_slice(&u.to_le_bytes());
            }
        }
        Encoding::Utf16Be => {
            if codec.bom {
                out.extend_from_slice(&[0xFE, 0xFF]);
            }
            for u in text.encode_utf16() {
                out.extend_from_slice(&u.to_be_bytes());
            }
        }
    }
    out
}

/// Longest prefix of `s` that fits in `max` bytes on a char boundary.
pub(crate) fn byte_prefix(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub(crate) fn format_cap_size(bytes: usize) -> String {
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    let kb = bytes as f64 / 1024.0;
    if kb.fract() == 0.0 { format!("{} KB", kb as u64) } else { format!("{kb:.1} KB") }
}

/// `[lines a-b of N; output capped at X; offset:K for more]`.
pub(crate) fn window_marker(unit: &str, from: u64, to: u64, total: Option<u64>, next_offset: Option<u64>, cap_bytes: Option<usize>) -> String {
    let of = total.map(|t| format!(" of {t}")).unwrap_or_default();
    let cap = cap_bytes.map(|c| format!("; output capped at {}", format_cap_size(c))).unwrap_or_default();
    let more = next_offset.map(|n| format!("; offset:{n} for more")).unwrap_or_default();
    format!("[{unit} {from}-{to}{of}{cap}{more}]")
}

/// `[output capped at X; shown; offset:N for more | narrow: ...]`.
pub(crate) fn cap_marker(limit: &str, shown: &str, next_offset: Option<u64>, narrow: &str) -> String {
    let mut parts = vec![format!("output capped at {limit}")];
    if !shown.is_empty() {
        parts.push(shown.to_owned());
    }
    if let Some(n) = next_offset {
        parts.push(format!("offset:{n} for more"));
    }
    if !narrow.is_empty() || next_offset.is_none() {
        let n = if narrow.is_empty() { "restrict the path, pattern or scope" } else { narrow };
        parts.push(format!("narrow: {n}"));
    }
    format!("[{}]", parts.join("; "))
}

/// Keeps whole lines of `text` within `max` bytes; the second value is the
/// number of lines dropped.
pub(crate) fn cap_lines(text: &str, max: usize) -> (String, usize) {
    if text.len() <= max {
        return (text.to_owned(), 0);
    }
    let mut kept = 0usize;
    let mut used = 0usize;
    let total = text.split('\n').count();
    for line in text.split('\n') {
        let add = line.len() + usize::from(kept > 0);
        if used + add > max {
            break;
        }
        used += add;
        kept += 1;
    }
    (text.split('\n').take(kept).collect::<Vec<_>>().join("\n"), total - kept)
}

/// The regex of a fixed `pattern`, compiled once into `cell`.
pub(super) fn fixed_regex(cell: &'static std::sync::OnceLock<regex::Regex>, pattern: &str) -> &'static regex::Regex {
    cell.get_or_init(|| regex::Regex::new(pattern).expect("a fixed pattern"))
}

/// The keys a call gave, in the order Node lists them, for a refusal of its shape.
pub(super) fn given_keys(args: &JsonValue) -> String {
    args.as_object().map(|m| mixdog_js::js_object_keys(m).into_iter().map(String::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default()
}

pub(crate) fn arg_str<'a>(args: &'a JsonValue, key: &str) -> Option<&'a str> {
    args.get(key).and_then(JsonValue::as_str)
}

pub(crate) fn arg_u64(args: &JsonValue, key: &str) -> Option<u64> {
    args.get(key).and_then(JsonValue::as_u64)
}

/// Node's `_*DefaultHeadLimit`: the positive integer `parseInt` reads from the A/B override `name`, else `fallback`.
pub(crate) fn env_default_limit(name: &str, fallback: usize) -> usize {
    let value = std::env::var(name).unwrap_or_default();
    let digits: String = value.trim_start().strip_prefix('+').unwrap_or(value.trim_start()).chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<usize>().ok().filter(|n| *n > 0).unwrap_or(fallback)
}

pub(crate) fn arg_bool(args: &JsonValue, key: &str) -> bool {
    args.get(key).and_then(JsonValue::as_bool).unwrap_or(false)
}

/// A string or array-of-strings argument.
pub(crate) fn arg_strings(args: &JsonValue, key: &str) -> Vec<String> {
    match args.get(key) {
        Some(JsonValue::String(s)) => vec![s.clone()],
        Some(JsonValue::Array(a)) => a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
        _ => Vec::new(),
    }
}
