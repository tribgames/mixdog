//! `glob`, `find` and `grep` over the file service's walk and text-search
//! streams, which run on the maintenance lane (T §3.3).

use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashSet};
use std::future::Future;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;
use std::time::UNIX_EPOCH;

use async_trait::async_trait;
use globset::Glob;
use globset::GlobBuilder;
use globset::GlobMatcher;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::common::EventSource;
use mixdog_core_api::domain::fs::Descent;
use mixdog_core_api::domain::fs::DirEntry;
use mixdog_core_api::domain::fs::EntryKind;
use mixdog_core_api::domain::fs::FsError;
use mixdog_core_api::domain::fs::FsErrorKind;
use mixdog_core_api::domain::fs::SearchClass;
use mixdog_core_api::domain::fs::SearchMatch;
use mixdog_core_api::domain::fs::SearchRequest;
use mixdog_core_api::domain::fs::WalkEntry;
use mixdog_core_api::domain::fs::WalkRequest;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolErrorCode;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_protocol::JsonValue;
use nucleo_matcher::Config as FuzzyConfig;
use nucleo_matcher::Matcher as FuzzyMatcher;
use nucleo_matcher::Utf32Str;
use nucleo_matcher::pattern::AtomKind;
use nucleo_matcher::pattern::CaseMatching;
use nucleo_matcher::pattern::Normalization;
use nucleo_matcher::pattern::Pattern;

use super::common::*;
use super::read::ReadTool;
use crate::orch::util::spec_from_def;

mod find;
mod glob;
mod grep;

pub use find::FindTool;
pub use glob::GlobTool;
pub(crate) use glob::glob_files;
pub use glob::glob_result_roots;
#[cfg(all(test, windows))]
pub(super) use glob::parse_root_len;
#[cfg(test)]
pub(super) use glob::{GLOB_ACCUM_CAP, glob_patterns, glob_scope};
#[cfg(test)]
pub(super) use grep::oversize_notice;
pub use grep::{GrepTool, SearchTimer};

/// path-utils.mjs `canonicalizeGlobSlashes`: rg reads `/` only, so on Windows a glob's `\` is a separator.
fn canonical_glob_slashes(glob: &str) -> String {
    if cfg!(windows) { glob.replace('\\', "/") } else { glob.to_owned() }
}

/// Node `isUncOrSmbPath`: a `\\` or `//` spelling, the device namespaces (`//./`, `//?/`) included.
fn is_unc_or_smb(path: &str) -> bool {
    path.starts_with("\\\\") || path.starts_with("//")
}

// shared walk helpers

/// Node `rootScanIgnoreGlobs`: a scan rooted at a POSIX filesystem root never enters the
/// kernel-virtual trees mounted there (procfs re-enumerates every pid, `/proc/kcore` reads as a
/// huge file). A scan rooted at or inside one of them, or anywhere else, keeps them.
pub(super) fn root_scan_prunes(root: &AbsPath, posix: bool) -> Vec<AbsPath> {
    if !posix || root.as_path().parent().is_some() {
        return Vec::new();
    }
    ["proc", "sys", "dev"].iter().filter_map(|name| AbsPath::new(root.as_path().join(name))).collect()
}

/// What a walk collected: the kept files, `complete` (false when the deadline passed first) and
/// `capped` (a kept file past the cap existed and was dropped).
pub(super) struct Walked {
    pub entries: Vec<DirEntry>,
    pub complete: bool,
    pub capped: bool,
}

/// Node's search server refusing a request its full queue cannot take (serve_search/server.rs:370-383), which its client
/// throws (`NATIVE_SEARCH_ERROR`, native-search-client.mjs:869-871) and the tools answer as their failure: grep's and
/// find's `Error: native search queue saturated` (search-grep-tool.mjs:679), glob's group failure
/// `rg failed for <root>: …` (search-glob-tool.mjs:287-298).
const SATURATED: &str = "native search queue saturated";

/// What Node's client throws for a request whose server it ended, twice, for a search that did not stop within the
/// cancel grace (`_teardown` and `processFailure`, native-search-client.mjs:86-100 and :204-226; the watchdog's error,
/// :501-520), which the tools answer as they answer a full queue (recorded: search-cancel-stalled).
const STALLED_PREFIX: &str = "native search server exited (cancellation grace expired; NATIVE_SEARCH_CANCEL_STALLED: ";

/// The reason a search was refused with, as Node's client words it; `None` for any other failure.
fn refusal_reason(kind: &FsErrorKind) -> Option<String> {
    match kind {
        FsErrorKind::Saturated => Some(SATURATED.to_owned()),
        FsErrorKind::CancelStalled { search, grace_ms } => {
            Some(format!("{STALLED_PREFIX}native {search} search did not stop within {grace_ms}ms after cancellation)"))
        }
        _ => None,
    }
}

/// A refused search as the tools answer it: `Error: <reason>`, a failure.
fn refusal(reason: String) -> ToolError {
    let text = format!("Error: {reason}");
    fail(ToolErrorCode::Failed { reason }, text)
}

/// Broad-search refusal prefixes: admission expiry names the wait; expiry after admission names the remaining
/// budget, which also covers producer waiting. The tools answer both as they answer a full queue ([`broad_search`]).
const BROAD_REFUSALS: [&str; 4] =
    ["broad search not started: ", "native file inventory search exceeded its ", "native fuzzy search exceeded its ", "native content search exceeded its "];

/// The reason of a refusal ([`refusal`]).
fn refused_with(error: &ToolError) -> Option<&str> {
    match &error.code {
        ToolErrorCode::Failed { reason }
            if reason == SATURATED || reason.starts_with(STALLED_PREFIX) || BROAD_REFUSALS.iter().any(|p| reason.starts_with(p)) =>
        {
            Some(reason)
        }
        _ => None,
    }
}

/// path-utils.mjs `normalizeCompactSurfaceArgs` and `promoteSharedSearchAliases`: the legacy spellings the compact
/// surface still receives. `head_limit` is the `limit` (and wins over it); with `path_aliases` a missing `path` is the
/// first present `root`/`directory`/`dir`.
fn promote_legacy_args(mut args: JsonValue, path_aliases: bool) -> JsonValue {
    let Some(map) = args.as_object_mut() else { return args };
    if let Some(head) = map.shift_remove("head_limit").filter(|v| !v.is_null()) {
        map.insert("limit".to_owned(), head);
    }
    // arg-guard.mjs `coerceIntegerString`: a numeric string (`-?\d+(\.\d+)?`, integral) is its number.
    for key in ["limit", "offset"] {
        let coerced = map.get(key).and_then(JsonValue::as_str).and_then(|s| {
            let t = mixdog_js::js_trim(s);
            let unsigned = t.strip_prefix('-').unwrap_or(t);
            let (whole, fraction) = unsigned.split_once('.').map_or((unsigned, None), |(w, f)| (w, Some(f)));
            let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
            let number = (digits(whole) && fraction.is_none_or(digits)).then(|| t.parse::<f64>().ok()).flatten()?;
            (number.is_finite() && number.fract() == 0.0).then_some(number as i64)
        });
        if let Some(number) = coerced {
            map.insert(key.to_owned(), number.into());
        }
    }
    let blank = |v: Option<&JsonValue>| v.is_none_or(|v| v.is_null() || v.as_str() == Some(""));
    if path_aliases && blank(map.get("path")) {
        let alias = ["root", "directory", "dir"].iter().find_map(|key| map.get(*key).filter(|v| v.is_string() && !blank(Some(v))).cloned());
        if let Some(alias) = alias {
            map.insert("path".to_owned(), alias);
        }
    }
    args
}

/// The mtime of an entry a walk found, paired with whether a symlink was followed; the outer `None` is an entry
/// the guard refuses to follow. Walked regular files whose parent directory passed [`super::common::admit_dirs`]
/// at rank time are checked against the path-string guard; when the directory listing already carried a plain-file
/// modification time (for example Windows find data, non-reparse), that stamp is used with zero extra stat calls;
/// otherwise non-following `lstat_for_locator` reads it, binding admission to the same filesystem object, and any
/// entry that is no longer a regular file (or was not walked as one) runs full [`super::common::followable`] before
/// `stat_for_locator`. A failed stat returns `Some((None, false))` so the path still ranks last as unstamped.
async fn locator_mtime(
    ctx: &ToolContext,
    roots: &[String],
    allowed_parents: &HashSet<PathBuf>,
    path: &AbsPath,
    kind: EntryKind,
    walked_modified: Option<std::time::SystemTime>,
) -> Option<(Option<u128>, bool)> {
    if kind == EntryKind::File
        && let Some(parent) = path.as_path().parent()
    {
        if !allowed_parents.contains(parent) {
            return None;
        }
        if super::path_admit::judge(roots, &path.as_path().to_string_lossy(), super::path_admit::Access::Read).is_some() {
            return None;
        }
        if let Some(modified) = walked_modified {
            return Some((Some(epoch_millis(Some(modified))), false));
        }
        return match ctx.files.lstat_for_locator(ctx.io.interactive, path.clone()).await {
            Ok(stat) if stat.kind == EntryKind::File => Some((Some(epoch_millis(stat.modified)), false)),
            Ok(stat) => {
                if !super::common::followable(ctx, path).await {
                    return None;
                }
                let target = ctx.files.stat_for_locator(ctx.io.interactive, path.clone()).await.ok();
                Some((target.map(|s| epoch_millis(s.modified)), stat.kind == EntryKind::Symlink))
            }
            Err(_) => Some((None, false)),
        };
    }
    if !super::common::followable(ctx, path).await {
        return None;
    }
    let stat = ctx.files.stat_for_locator(ctx.io.interactive, path.clone()).await.ok();
    Some((stat.map(|s| epoch_millis(s.modified)), kind == EntryKind::Symlink))
}

/// The distinct parent directories of `paths`, admitted in one [`super::common::admit_dirs`] pass.
fn parent_dirs<'a>(paths: impl Iterator<Item = &'a AbsPath>) -> Vec<PathBuf> {
    paths.filter_map(|path| path.as_path().parent()).map(Path::to_path_buf).collect::<HashSet<_>>().into_iter().collect()
}

fn epoch_millis(modified: Option<std::time::SystemTime>) -> u128 {
    modified.and_then(|m| m.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis())
}

/// Lower ranks are better; only the current worst retained rank can be displaced.
struct Top<T: Ord> {
    bound: usize,
    ranks: BinaryHeap<T>,
}

impl<T: Ord> Top<T> {
    fn new(bound: usize) -> Self {
        Self { bound, ranks: BinaryHeap::new() }
    }

    fn push(&mut self, rank: T) {
        if self.ranks.len() < self.bound {
            self.ranks.push(rank);
        } else if let Some(mut worst) = self.ranks.peek_mut()
            && rank < *worst
        {
            *worst = rank;
        }
    }

    fn sorted(self) -> Vec<T> {
        self.ranks.into_sorted_vec()
    }

    fn into_page(self, offset: usize) -> impl Iterator<Item = T> {
        let mut ranks = self.ranks.into_vec();
        let offset = offset.min(ranks.len());
        if offset > 0 && offset < ranks.len() {
            ranks.select_nth_unstable(offset);
        }
        ranks[offset..].sort_unstable();
        ranks.into_iter().skip(offset)
    }
}

/// Node's `searchIoAdmission` (`tool-workload-gates.mjs`, `search-admission.mjs`): broad searches (a `--files` walk, a fuzzy
/// find, a bulk grep) take turns in the process, and the others wait behind them, session by session
/// (`createOwnerFairGate`: a free turn goes round the sessions that wait, not to the oldest waiter). Node holds one turn,
/// its one search server on a single-threaded host; the core's many sessions run [`broad_search_limit`] at once, and no
/// session is handed the last free turn while another session waits.
static BROAD_SEARCH: std::sync::LazyLock<mixdog_rt::OwnerGate> = std::sync::LazyLock::new(|| mixdog_rt::OwnerGate::with_limit(broad_search_limit()));

/// The broad searches that run at once: the cores the OS reports, at least 2 (as the content search's
/// `SchedulerConfig::from_env` derives its `total`, the places the searches run in); `MIXDOG_BROAD_SEARCH_MAX_INFLIGHT`
/// above 0 replaces it, within 1..=16. 1 is Node's one at a time.
fn broad_search_limit() -> usize {
    let available = std::thread::available_parallelism().map_or(2, |n| n.get());
    std::env::var("MIXDOG_BROAD_SEARCH_MAX_INFLIGHT")
        .ok()
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .filter(|n| *n > 0)
        .map_or_else(|| available.max(2), |n| n.clamp(1, 16))
}

/// The process's broad-search gate, for tests that hold its turns or set its limit.
#[cfg(test)]
pub(super) fn broad_search_gate() -> &'static mixdog_rt::OwnerGate {
    &BROAD_SEARCH
}

/// What a tool call's broad searches waited for admission and ran, summed over the call ([`with_broad_times`]).
#[derive(Default)]
struct BroadTimes {
    /// The call's id, tool and session, from its first broad search.
    call: Option<(String, String, String)>,
    searches: u64,
    wait_ms: u64,
    run_ms: u64,
}

tokio::task_local! {
    static BROAD_TIMES: std::cell::RefCell<BroadTimes>;
}

/// A tool call that may run broad searches: its answer's local-search telemetry (`meta.localSearchTelemetry`, the trace
/// row's `local_search`) gets `broad_searches`, `broad_wait_ms` (the time they waited for their turns, a refused one's
/// whole wait included) and `broad_run_ms` (the time they ran once admitted), so a slow call tells waiting from running.
/// Node has no such keys; they are the core's own, beside Node's `broad_admissions`/`broad_admission_wait_ms`.
///
/// Every outcome, a refusal or a cancel included, is also told to the process trace (target `broad_search`, with the
/// call's id, tool and session), since a failed call's trace row carries no telemetry of its tool.
pub(super) async fn with_broad_times(call: impl Future<Output = ToolOutcome>) -> ToolOutcome {
    let (times, outcome) = BROAD_TIMES
        .scope(std::cell::RefCell::new(BroadTimes::default()), async {
            let outcome = call.await;
            (BROAD_TIMES.with(|times| times.take()), outcome)
        })
        .await;
    if times.searches == 0 {
        return outcome;
    }
    let (call, tool, session) = times.call.as_ref().map_or(("", "", ""), |(call, tool, session)| (call.as_str(), tool.as_str(), session.as_str()));
    let result = match &outcome {
        Ok(_) => "ok",
        Err(e) if matches!(e.code, ToolErrorCode::Cancelled) => "cancelled",
        Err(_) => "failed",
    };
    tracing::info!(
        target: "broad_search",
        call_id = call,
        tool,
        session,
        result,
        searches = times.searches,
        wait_ms = times.wait_ms,
        run_ms = times.run_ms,
        "broad search admission wait and run"
    );
    let mut output = outcome?;
    let meta = output.meta.get_or_insert_with(|| JsonValue::Object(serde_json::Map::new()));
    if let Some(meta) = meta.as_object_mut() {
        let telemetry = meta.entry(LOCAL_SEARCH_META).or_insert_with(|| JsonValue::Object(serde_json::Map::new()));
        if let Some(telemetry) = telemetry.as_object_mut() {
            telemetry.insert("broad_searches".to_owned(), times.searches.into());
            telemetry.insert("broad_wait_ms".to_owned(), times.wait_ms.into());
            telemetry.insert("broad_run_ms".to_owned(), times.run_ms.into());
        }
    }
    Ok(output)
}

/// Adds one broad search of `ctx`'s call, its wait and run, to the call's [`BroadTimes`]; outside [`with_broad_times`]
/// there is none to add to.
fn record_broad_times(ctx: &ToolContext, wait_ms: u64, run_ms: u64) {
    let _ = BROAD_TIMES.try_with(|times| {
        let mut sum = times.borrow_mut();
        sum.call.get_or_insert_with(|| (ctx.call_id.as_str().to_owned(), ctx.tool.clone(), ctx.thread_id.as_str().to_owned()));
        sum.searches += 1;
        sum.wait_ms = sum.wait_ms.saturating_add(wait_ms);
        sum.run_ms = sum.run_ms.saturating_add(run_ms);
    });
}

/// A tree listing's walk (`list` with `mode: "tree"`), as `work` given its budget: a broad search, admitted and bounded
/// as a deep list's inventory is ([`broad_listing`]).
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) async fn broad_tree<T, W: Future<Output = Result<T, ToolError>>>(ctx: &ToolContext, work: impl FnOnce(u64) -> W) -> Result<T, ToolError> {
    broad_search(ctx, BROAD_REFUSALS[1], work).await
}

/// The gate's owner key of a call. Node's is the session id of the loop that ran the tool (`executeTool`'s
/// `callerSessionId`, `runWithToolExecutionOwner`, tool-execution-owner.mjs), which is the thread id here: a sub-agent's
/// run has its own session and so its own thread, never its parent's; the core keys a session by its thread id, so a
/// session's threads are the owners its sessions are in Node. A call with no session is `anonymous`, and the key is trimmed and cut at 240
/// characters (owner-fair-gate.mjs `run`).
fn gate_owner(thread: &str) -> String {
    let owner: String = thread.trim().chars().take(240).collect();
    if owner.is_empty() { "anonymous".to_owned() } else { owner }
}

/// The broad searches running and waiting on [`BROAD_SEARCH`], so a refusal can say what the search waited behind.
static BROAD_RUNNING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static BROAD_WAITING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A count held for as long as the value lives.
struct Counted(&'static std::sync::atomic::AtomicUsize);

impl Counted {
    fn new(count: &'static std::sync::atomic::AtomicUsize) -> Self {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self(count)
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// How a broad search came by its turn, and how long its work then ran.
pub(super) struct Turn {
    /// It waited behind another search. Node tells such a search's admission to whichever call was running when the
    /// turn was handed over (`onAdmit` runs in the dispatching call's context), so it is not the search's own to report.
    pub queued: bool,
    /// From the turn to the work's end (the wait before it goes to the call's [`BroadTimes`]).
    pub ran_ms: u64,
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn require_dir(ctx: &ToolContext, raw: &str, abs: &AbsPath) -> Result<Option<String>, ToolError> {
    match guarded(ctx, "search", ctx.files.stat(ctx.io.interactive, abs.clone())).await? {
        Ok(_) => Ok(None),
        // Several paths joined in one string (and one of them there): glob's own repair, not a suggestion built from the joined text.
        Err(e) if super::not_found::missing_code(&e.kind).is_some() && super::not_found::joined_list(raw) => {
            let code = super::not_found::missing_code(&e.kind).unwrap_or("ENOENT");
            if let Some(text) = super::not_found::joined_path_answer(ctx, abs, raw, code, super::not_found::PathTool::Glob).await {
                return Ok(Some(text));
            }
            // No part of it exists: nothing says it is a list, so no list is claimed.
            Ok(Some(super::not_found::missing_with_tool(ctx, abs, raw, code, super::not_found::PathTool::Glob).await))
        }
        Err(e) if matches!(e.kind, FsErrorKind::NotFound | FsErrorKind::NotADirectory) => {
            let hint = ReadTool::not_found(ctx, raw, abs).await;
            let hint = hint.trim_start_matches("[path absent] ENOENT: no such file or directory, stat ");
            Ok(Some(format!("Error: path does not exist: {} (ENOENT) {hint}", fwd(abs.as_path()))))
        }
        Err(e) => Err(fs_failure(&e, raw)),
    }
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
#[cfg(test)]
pub(super) async fn walk_entries_pruned(
    ctx: &ToolContext,
    root: &AbsPath,
    respect_ignore: bool,
    keep: impl Fn(&DirEntry) -> bool,
    prune: Vec<AbsPath>,
    cap: Option<usize>,
    server: Option<(SearchClass, u64)>,
) -> Result<Walked, ToolError> {
    walk_descending(ctx, root, respect_ignore, keep, prune, Descent::default(), cap, server).await
}
/// [`walk_entries_pruned`] that stops at `descent`: a folder it names is listed but not entered, so nothing under it is
/// read. A caller names only folders whose every entry its `keep` drops: the kept entries are those of the full walk.
#[cfg(test)]
#[allow(clippy::too_many_arguments, reason = "the walk request's fields, each a caller's choice")]
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn walk_descending(
    ctx: &ToolContext,
    root: &AbsPath,
    respect_ignore: bool,
    keep: impl Fn(&DirEntry) -> bool,
    prune: Vec<AbsPath>,
    descent: Descent,
    cap: Option<usize>,
    server: Option<(SearchClass, u64)>,
) -> Result<Walked, ToolError> {
    let budget_ms = server.map_or(u64::MAX, |(_, budget)| budget);
    let server = server.map(|(class, _)| class);
    let request = WalkRequest {
        root: root.clone(),
        recursive: true,
        include_hidden: true,
        respect_ignore,
        require_git: true,
        include_dirs: false,
        prune,
        descent,
        server,
    };
    walk_kept(ctx, request, keep, cap, budget_ms).await
}
/// Files and directories under `root` (nothing ignored or hidden skipped; the kernel trees of a
/// filesystem root pruned), at most `cap` kept entries.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) async fn walk_inventory(
    ctx: &ToolContext,
    root: &AbsPath,
    descent: Descent,
    keep: impl Fn(&DirEntry) -> bool,
    cap: usize,
) -> Result<Walked, ToolError> {
    let prune = root_scan_prunes(root, cfg!(not(windows)));
    let request = WalkRequest {
        root: root.clone(),
        recursive: true,
        include_hidden: true,
        respect_ignore: false,
        require_git: true,
        include_dirs: true,
        prune,
        descent,
        server: None,
    };
    walk_kept(ctx, request, keep, Some(cap), u64::MAX).await
}
/// A deep `list`'s inventory (`tryNativeDeepListRows`): files and directories under `root`, nothing ignored, at most `cap`
/// kept, as one `--files --directories` request to the search server, which is a broad search (`isBroadSearchRequest`: its
/// args hold `--files`) and takes its turn on the broad-search gate within the search's budget. It is refused or ends past
/// its budget as a glob's inventory does (`BROAD_REFUSALS`). The walk itself stops at `descent` (`--max-depth`, the
/// noise folders and, unless hidden, dotted folders listed but not entered), so nothing `keep` would drop is read.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) async fn broad_listing(
    ctx: &ToolContext,
    root: &AbsPath,
    descent: Descent,
    keep: impl Fn(&DirEntry) -> bool,
    cap: usize,
) -> Result<Walked, ToolError> {
    let request = WalkRequest {
        root: root.clone(),
        recursive: true,
        include_hidden: true,
        respect_ignore: false,
        require_git: true,
        include_dirs: true,
        prune: Vec::new(),
        descent,
        server: Some(SearchClass::Bulk),
    };
    broad_search(ctx, BROAD_REFUSALS[1], |budget| walk_kept(ctx, request, keep, Some(cap), budget)).await
}
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn walk_kept(ctx: &ToolContext, request: WalkRequest, keep: impl Fn(&DirEntry) -> bool, cap: Option<usize>, budget_ms: u64) -> Result<Walked, ToolError> {
    let mut entries = Vec::new();
    let (complete, capped) = visit_walk(ctx, request, keep, cap, budget_ms, |entry| {
        entries.push(entry);
        true
    })
    .await?;
    Ok(Walked { entries, complete, capped })
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn visit_walk(
    ctx: &ToolContext,
    request: WalkRequest,
    mut keep: impl FnMut(&DirEntry) -> bool,
    cap: Option<usize>,
    budget_ms: u64,
    visit: impl FnMut(DirEntry) -> bool,
) -> Result<(bool, bool), ToolError> {
    let include_dirs = request.include_dirs;
    // A walk the search server runs answers what it found at its soft deadline, before the client's hard timeout would refuse the
    // search (`softDeadlineMs`, native-search-client.mjs): the served partial. Admission has already spent part of that
    // total budget; restarting it here would put the partial beyond the enclosing hard deadline.
    let soft = request.server.map(|_| SearchDeadlines::within(ctx, budget_ms).soft);
    let mut walk = ctx.files.walk(ctx.io.maintenance, request);
    visit_entries(ctx, walk.as_mut(), soft, |entry: &DirEntry| (include_dirs || entry.kind != EntryKind::Dir) && keep(entry), cap, visit).await
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn visit_walk_stamped(
    ctx: &ToolContext,
    request: WalkRequest,
    mut keep: impl FnMut(&WalkEntry) -> bool,
    cap: Option<usize>,
    budget_ms: u64,
    visit: impl FnMut(WalkEntry) -> bool,
) -> Result<(bool, bool), ToolError> {
    let include_dirs = request.include_dirs;
    let soft = request.server.map(|_| SearchDeadlines::within(ctx, budget_ms).soft);
    let mut walk = ctx.files.walk_stamped(ctx.io.maintenance, request);
    visit_entries(ctx, walk.as_mut(), soft, |entry: &WalkEntry| (include_dirs || entry.kind != EntryKind::Dir) && keep(entry), cap, visit).await
}

/// The walk's entries `keep` takes, each handed to `visit` until it declines, `cap` of them are visited or the `soft`
/// deadline passes: whether the walk was complete, and whether the cap cut it.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn visit_entries<E: Send>(
    ctx: &ToolContext,
    walk: &mut dyn EventSource<Result<E, FsError>>,
    soft: Option<mixdog_rt::time::Instant>,
    mut keep: impl FnMut(&E) -> bool,
    cap: Option<usize>,
    mut visit: impl FnMut(E) -> bool,
) -> Result<(bool, bool), ToolError> {
    let mut kept = 0usize;
    let mut capped = false;
    let mut refused = None;
    let mut missed_entry = false;
    let end = pull_until(ctx, walk, sleep_until_opt(soft), |item| {
        match item {
            Ok(entry) => {
                if keep(&entry) {
                    // Exactly `cap` files is a complete list; the next one is what was cut.
                    if cap.is_some_and(|cap| kept >= cap) {
                        capped = true;
                        return false;
                    }
                    kept += 1;
                    if !visit(entry) {
                        return false;
                    }
                }
            }
            Err(FsError { kind, .. }) => {
                missed_entry = true;
                refused = refused.take().or_else(|| refusal_reason(&kind));
            }
        }
        true
    })
    .await;
    let complete = match end {
        PullEnd::Cancelled => return Err(cancelled()),
        PullEnd::Deadline | PullEnd::Timer => false,
        PullEnd::Exhausted => !missed_entry,
    };
    if let Some(reason) = refused {
        return Err(refusal(reason));
    }
    Ok((complete, capped))
}
/// `work`, a broad search whose hard timeout is worded `kind` (`BROAD_REFUSALS`: a file inventory's, a fuzzy search's or a
/// content search's), run in its turn on the process's one broad-search gate, for the session of the call.
/// The search's budget (`SearchDeadlines`, native-search-client.mjs `requestNativeWithRestart`) covers the wait and the
/// work: a turn not had within it is refused (the gate's `waitTimeoutMs` is the budget left at the call, its whole
/// budget here as no setup is spent), and the work has what the wait left, at least 1 ms
/// (`searchRemainingMs`), before the search's hard timeout (`requestNative`). A cancel ends the wait, or the work and
/// its turn with it; the turn is released as the work ends, however it ends.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn broad_search<T, W: Future<Output = Result<T, ToolError>>>(ctx: &ToolContext, kind: &str, work: impl FnOnce(u64) -> W) -> Result<T, ToolError> {
    broad_search_turn(ctx, kind, work).await.map(|(out, _)| out)
}
/// As [`broad_search`], with how the turn came and went; `work` is given the budget left, in ms.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) async fn broad_search_turn<T, W: Future<Output = Result<T, ToolError>>>(
    ctx: &ToolContext,
    kind: &str,
    work: impl FnOnce(u64) -> W,
) -> Result<(T, Turn), ToolError> {
    let budget = SearchDeadlines::of(ctx).hard_ms;
    let queued = mixdog_rt::time::Instant::now();
    // What it queues behind, as it queued: by the time the budget ends, a holder with the same budget may have ended too.
    let ahead = (BROAD_RUNNING.load(std::sync::atomic::Ordering::SeqCst), BROAD_WAITING.load(std::sync::atomic::Ordering::SeqCst));
    let waiting = Counted::new(&BROAD_WAITING);
    let waited = mixdog_rt::Scope::new()
        .cancel(&ctx.cancel)
        .within(Duration::from_millis(budget))
        .run(BROAD_SEARCH.enter(&gate_owner(ctx.thread_id.as_str()), &ctx.cancel))
        .await;
    let elapsed_ms = |since: mixdog_rt::time::Instant| u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX);
    let turn = match waited {
        mixdog_rt::Scoped::Done(Ok(turn)) => turn,
        mixdog_rt::Scoped::Done(Err(mixdog_rt::GateCancelled)) | mixdog_rt::Scoped::Cancelled => {
            record_broad_times(ctx, elapsed_ms(queued), 0);
            return Err(cancelled());
        }
        mixdog_rt::Scoped::DeadlineExceeded => {
            record_broad_times(ctx, elapsed_ms(queued), 0);
            // Facts the model can act on: how long it waited and behind how many (it never started, so nothing ran).
            let (running, queued_behind) = ahead;
            return Err(refusal(format!(
                "{}waited {budget}ms for admission behind {running} running and {queued_behind} queued broad searches",
                BROAD_REFUSALS[0]
            )));
        }
    };
    drop(waiting);
    let running = Counted::new(&BROAD_RUNNING);
    let queued_behind_others = turn.queued();
    let waited_ms = elapsed_ms(queued);
    let admitted = mixdog_rt::time::Instant::now();
    let left = budget.saturating_sub(waited_ms).max(1);
    let ran = mixdog_rt::Scope::new().cancel(&ctx.cancel).within(Duration::from_millis(left)).run(work(left)).await;
    // The run ends with the work, before the turn is handed on.
    let ran_ms = elapsed_ms(admitted);
    drop(turn);
    drop(running);
    let turn = Turn { queued: queued_behind_others, ran_ms };
    record_broad_times(ctx, waited_ms, ran_ms);
    match ran {
        mixdog_rt::Scoped::Done(out) => out.map(|out| (out, turn)),
        mixdog_rt::Scoped::Cancelled => Err(cancelled()),
        mixdog_rt::Scoped::DeadlineExceeded => Err(refusal(format!("{kind}{left}ms remaining budget."))),
    }
}
fn write_fwd(path: &Path, out: &mut String) {
    out.clear();
    let lossy = path.to_string_lossy();
    if lossy.contains('\\') {
        out.reserve(lossy.len());
        for (i, part) in lossy.split('\\').enumerate() {
            if i > 0 {
                out.push('/');
            }
            out.push_str(part);
        }
    } else {
        out.push_str(&lossy);
    }
}

fn write_display_under<'a>(path: &Path, root: &Path, out: &'a mut String) -> &'a str {
    let target = match path.strip_prefix(root) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel,
        _ => path,
    };
    write_fwd(target, out);
    out.as_str()
}
/// native-search-client.mjs: a search's hard deadline is the caller's timeout, at most `REQUEST_TIMEOUT_MS` (17.5 s),
/// past which the call fails; the server's soft deadline (`softDeadlineMs`) is that less a margin of 7.5 %, between
/// 250 ms and 2 s, past which the server answers what it found, marked timed out.
struct SearchDeadlines {
    soft: mixdog_rt::time::Instant,
    hard: mixdog_rt::time::Instant,
    hard_ms: u64,
}
impl SearchDeadlines {
    fn of(ctx: &ToolContext) -> Self {
        Self::within(ctx, u64::MAX)
    }

    /// The deadlines of a search that has `left_ms` of its budget left: one admitted after a wait (`requestNativeWithRestart`
    /// sets the server's soft deadline from the budget that remains).
    fn within(ctx: &ToolContext, left_ms: u64) -> Self {
        const REQUEST_TIMEOUT_MS: u64 = 17_500;
        // On the runtime's clock, as the sleeps that wait for these deadlines: a test moves it by an explicit advance.
        let now = mixdog_rt::time::Instant::now();
        let caller =
            ctx.deadline.map(|at| u64::try_from(mixdog_rt::time::Instant::from_std(at).saturating_duration_since(now).as_millis()).unwrap_or(u64::MAX));
        // The search ends this much before the call's own deadline, so its typed stage ("not started: waiting for
        // admission", "exceeded its budget while scanning") is what the call reports, not the generic outer timeout.
        const OUTER_MARGIN_MS: u64 = 250;
        let hard_ms = caller.filter(|ms| *ms > 0).map_or(REQUEST_TIMEOUT_MS, |ms| ms.saturating_sub(OUTER_MARGIN_MS).clamp(1, REQUEST_TIMEOUT_MS)).min(left_ms);
        let margin = (hard_ms * 75 / 1000).clamp(250, 2000);
        let ms = std::time::Duration::from_millis;
        Self { soft: now + ms(hard_ms.saturating_sub(margin).max(1)), hard: now + ms(hard_ms), hard_ms }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "tests build real work trees and drive controlled walks")]
mod search_audit_tests {
    use std::sync::Arc;
    use std::time::Duration;

    use async_trait::async_trait;
    use mixdog_core_api::domain::common::{AbsPath, EventSource};
    use mixdog_core_api::domain::fs::{
        DirEntry, EntryKind, FileBytes, FileService, FileStat, FsError, LocatorStat, ReadRange, SearchMatch, SearchRequest, WalkRequest, WriteRequest,
    };
    use mixdog_core_api::domain::tool::{Tool, ToolErrorCode};
    use mixdog_rt::{DurabilityIo, InteractiveIo, MaintenanceIo};
    use mixdog_workspace::localfs::LocalFileService;
    use serde_json::json;
    use tokio::sync::Notify;

    use super::super::read::ReadTool;
    use super::super::tests::{context_seeded, context_seeded_local, small_dir, text_of};
    use super::{FindTool, GlobTool};

    #[cfg(windows)]
    #[tokio::test]
    async fn glob_matches_case_insensitively_on_windows() {
        let (_dir, root) = small_dir();
        let ctx = context_seeded_local(
            &root,
            Arc::new(LocalFileService::new()),
            vec![("a.json".to_owned(), b"{}\n".to_vec()), ("sub/b.json".to_owned(), b"{}\n".to_vec())],
        );
        let glob = GlobTool::new();
        let (is_error, text) = text_of(glob.call(&ctx, json!({ "pattern": "*.JSON", "sort": "natural" })).await);
        assert!(!is_error, "{text}");
        assert_eq!(text, "a.json\nsub/b.json");

        let (is_error, sub) = text_of(glob.call(&ctx, json!({ "pattern": "SUB/*.JSON", "sort": "natural" })).await);
        assert!(!is_error, "{sub}");
        assert_eq!(sub, "sub/b.json");
    }

    #[tokio::test]
    async fn glob_dot_slash_and_windows_leading_slash_stay_base_anchored() {
        let (_dir, root) = small_dir();
        let ctx = context_seeded_local(
            &root,
            Arc::new(LocalFileService::new()),
            vec![("top.json".to_owned(), b"{}\n".to_vec()), ("specs/nested.json".to_owned(), b"{}\n".to_vec())],
        );
        let glob = GlobTool::new();
        let (is_error, base_only) = text_of(glob.call(&ctx, json!({ "pattern": "./*.json", "sort": "natural" })).await);
        assert!(!is_error, "{base_only}");
        assert_eq!(base_only, "top.json");

        #[cfg(windows)]
        {
            let (is_error, anchored) = text_of(glob.call(&ctx, json!({ "path": "specs", "pattern": "/*.json", "sort": "natural" })).await);
            assert!(!is_error, "{anchored}");
            assert_eq!(anchored, "specs/nested.json");
        }
    }

    struct StallingWalk {
        items: std::collections::VecDeque<DirEntry>,
        stalled: Arc<Notify>,
    }

    #[async_trait]
    impl EventSource<Result<DirEntry, FsError>> for StallingWalk {
        async fn next(&mut self) -> Option<Result<DirEntry, FsError>> {
            if let Some(entry) = self.items.pop_front() {
                return Some(Ok(entry));
            }
            self.stalled.notify_one();
            std::future::pending().await
        }

        async fn close(&mut self) {}
    }

    struct StallingFileService {
        inner: Arc<dyn FileService>,
        entries: Vec<DirEntry>,
        stalled: Arc<Notify>,
    }

    #[async_trait]
    impl FileService for StallingFileService {
        async fn stat(&self, lane: InteractiveIo, path: AbsPath) -> Result<FileStat, FsError> {
            self.inner.stat(lane, path).await
        }

        async fn stat_for_locator(&self, lane: InteractiveIo, path: AbsPath) -> Result<LocatorStat, FsError> {
            self.inner.stat_for_locator(lane, path).await
        }

        async fn lstat_for_locator(&self, lane: InteractiveIo, path: AbsPath) -> Result<LocatorStat, FsError> {
            self.inner.lstat_for_locator(lane, path).await
        }

        async fn read(&self, lane: InteractiveIo, path: AbsPath, range: ReadRange) -> Result<FileBytes, FsError> {
            self.inner.read(lane, path, range).await
        }

        async fn list_dir(&self, lane: InteractiveIo, path: AbsPath) -> Result<Vec<DirEntry>, FsError> {
            self.inner.list_dir(lane, path).await
        }

        async fn write(&self, lane: DurabilityIo, request: WriteRequest) -> Result<FileStat, FsError> {
            self.inner.write(lane, request).await
        }

        async fn write_batch(&self, lane: DurabilityIo, requests: Vec<WriteRequest>) -> Result<Vec<FileStat>, FsError> {
            self.inner.write_batch(lane, requests).await
        }

        async fn create_dir(&self, lane: DurabilityIo, path: AbsPath, recursive: bool) -> Result<(), FsError> {
            self.inner.create_dir(lane, path, recursive).await
        }

        async fn rename(&self, lane: DurabilityIo, from: AbsPath, to: AbsPath, overwrite: bool) -> Result<(), FsError> {
            self.inner.rename(lane, from, to, overwrite).await
        }

        async fn copy(&self, lane: DurabilityIo, from: AbsPath, to: AbsPath, overwrite: bool) -> Result<(), FsError> {
            self.inner.copy(lane, from, to, overwrite).await
        }

        async fn remove(&self, lane: DurabilityIo, path: AbsPath, recursive: bool) -> Result<(), FsError> {
            self.inner.remove(lane, path, recursive).await
        }

        fn walk(&self, _lane: MaintenanceIo, _request: WalkRequest) -> Box<dyn EventSource<Result<DirEntry, FsError>>> {
            Box::new(StallingWalk { items: self.entries.clone().into(), stalled: self.stalled.clone() })
        }

        fn search_text(&self, lane: MaintenanceIo, request: SearchRequest) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
            self.inner.search_text(lane, request)
        }

        fn search_summary(&self, lane: MaintenanceIo, request: SearchRequest) -> Box<dyn EventSource<Result<SearchMatch, FsError>>> {
            self.inner.search_summary(lane, request)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn find_stalled_walk_returns_ranked_partial_results_at_deadline() {
        let (_dir, root) = small_dir();
        let entries = [
            DirEntry { path: root.join("z/n-e-e-d-l-e.txt"), kind: EntryKind::File },
            DirEntry { path: root.join("b/needle.txt"), kind: EntryKind::File },
            DirEntry { path: root.join("a/needle.txt"), kind: EntryKind::File },
            DirEntry { path: root.join("m/other.txt"), kind: EntryKind::File },
        ]
        .to_vec();
        let stalled = Arc::new(Notify::new());
        let service = Arc::new(StallingFileService { inner: Arc::new(LocalFileService::new()), entries, stalled: stalled.clone() });
        let ctx = context_seeded(&root, service, Vec::new()).await;

        let find = FindTool::new();
        let mut call = Box::pin(find.call(&ctx, json!({ "query": "needle", "limit": 2 })));
        tokio::select! {
            biased;
            () = stalled.notified() => {}
            out = &mut call => panic!("find finished before walk stalled: {out:?}"),
        }
        tokio::time::advance(Duration::from_secs(17)).await;
        let out = call.await.unwrap();
        assert_eq!(out.meta.as_ref().unwrap()["complete"], json!(false));
        let (_, text) = text_of(Ok(out));
        assert_eq!(text, "a/needle.txt\nb/needle.txt\n[top 2 of 3 matches; narrow query or raise limit]\n... [search deadline reached; partial results shown]");
    }

    #[tokio::test]
    async fn find_omitted_footer_reports_total_match_count() {
        let (_dir, root) = small_dir();
        let seeds: Vec<(String, Vec<u8>)> = (1..=5).map(|i| (format!("f{i}_needle.rs"), Vec::new())).collect();
        let ctx = context_seeded_local(&root, Arc::new(LocalFileService::new()), seeds);
        let (is_error, text) = text_of(FindTool::new().call(&ctx, json!({ "query": "needle", "limit": 2 })).await);
        assert!(!is_error, "{text}");
        assert!(text.ends_with("[top 2 of 5 matches; narrow query or raise limit]"), "{text}");
    }

    #[tokio::test]
    async fn find_rows_are_project_relative_readable_and_mark_directories() {
        let (_dir, root) = small_dir();
        let ctx = context_seeded_local(
            &root,
            Arc::new(LocalFileService::new()),
            vec![("sub/nested/target.txt".to_owned(), b"hello\n".to_vec()), ("sub/app/[variants]/page.ts".to_owned(), b"export {};\n".to_vec())],
        );
        let find = FindTool::new();
        let (is_error, file_text) = text_of(find.call(&ctx, json!({ "path": "sub", "query": "target" })).await);
        assert!(!is_error, "{file_text}");
        assert_eq!(file_text, "sub/nested/target.txt");

        let (read_err, read_text) = text_of(ReadTool::new(None, None).call(&ctx, json!({ "file_path": file_text })).await);
        assert!(!read_err, "{read_text}");
        assert!(read_text.contains("hello"), "{read_text}");

        let (is_error, dir_text) = text_of(find.call(&ctx, json!({ "path": "sub", "query": "variants" })).await);
        assert!(!is_error, "{dir_text}");
        assert!(dir_text.lines().any(|line| line == "sub/app/[variants]/"), "{dir_text}");
    }

    #[tokio::test]
    async fn find_ignores_gitignore_outside_git_repo() {
        let (_dir, root) = small_dir();
        let ctx = context_seeded_local(
            &root,
            Arc::new(LocalFileService::new()),
            vec![(".gitignore".to_owned(), b"ignored.txt\n".to_vec()), ("ignored.txt".to_owned(), b"present\n".to_vec())],
        );
        let (is_error, text) = text_of(FindTool::new().call(&ctx, json!({ "query": "ignored.txt" })).await);
        assert!(!is_error, "{text}");
        assert!(text.lines().any(|line| line == "ignored.txt"), "{text}");
    }

    #[tokio::test]
    async fn glob_enforces_max_ten_patterns() {
        let (_dir, root) = small_dir();
        let ctx = context_seeded(&root, Arc::new(LocalFileService::new()), Vec::new()).await;
        let patterns: Vec<String> = (0..11).map(|i| format!("*.ext{i}")).collect();
        let err = GlobTool::new().call(&ctx, json!({ "pattern": patterns })).await.unwrap_err();
        assert!(matches!(err.code, ToolErrorCode::InvalidArgs { ref field, ref reason } if field == "pattern" && reason == "maxItems"), "{err:?}");
        assert!(err.message_for_model.contains("10"), "{}", err.message_for_model);
    }
}
