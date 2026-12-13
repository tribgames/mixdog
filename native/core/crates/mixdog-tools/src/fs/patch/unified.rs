//! Unified patches (Node `codex-batch` over jsdiff's parsed entries): converted per file, applied as a batch or in order.

use super::*;

fn is_null(name: &Option<String>) -> bool {
    name.as_deref() == Some("/dev/null")
}

/// How a parsed entry classifies: `/dev/null` old side is a create, new side a delete.
#[derive(Clone, Copy, PartialEq, Eq)]
enum UKind {
    Create,
    Delete,
    Modify,
}

fn classify(file: &UFile) -> UKind {
    match (is_null(&file.old_name), is_null(&file.new_name)) {
        (true, false) => UKind::Create,
        (false, true) => UKind::Delete,
        _ => UKind::Modify,
    }
}

/// The header that names an entry's target: the new side of a create, the old side otherwise.
fn target_name(file: &UFile) -> Option<&str> {
    let name = if classify(file) == UKind::Create { file.new_name.as_deref() } else { file.old_name.as_deref() };
    name.filter(|n| !n.is_empty() && *n != "/dev/null")
}

fn range_text(start: usize, lines: usize) -> String {
    format!("{},{lines}", if lines == 0 { start.saturating_sub(1) } else { start })
}

/// The entry's hunks re-rendered as the engine reads them (a zero-length range un-bumped).
fn to_uhunks(file: &UFile) -> Vec<UHunk> {
    file.hunks
        .iter()
        .map(|h| UHunk {
            header: format!("@@ -{} +{} @@", range_text(h.old_start, h.old_lines), range_text(h.new_start, h.new_lines)),
            old_start: h.old_start,
            lines: h.lines.clone(),
        })
        .collect()
}

/// The header the engine is given: an absolute name inside the base is made relative to it.
fn engine_name(base: &AbsPath, raw: &str) -> String {
    let stripped = strip_diff_prefix(raw);
    if std::path::Path::new(stripped).is_absolute()
        && let Some(rel) = relative_inside(base.as_path(), &PathBuf::from(stripped)).filter(|r| !r.as_os_str().is_empty())
    {
        return fwd(&rel);
    }
    raw.to_owned()
}

/// Node `rewriteParsedReadRedirects`: a missing target with one relocated twin is re-pointed at it.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn redirect_files(ctx: &ToolContext, base: &AbsPath, mut files: Vec<UFile>) -> Result<Vec<UFile>, ToolError> {
    for file in &mut files {
        let kind = classify(file);
        let Some(old) = file.old_name.clone().filter(|o| !o.is_empty()) else { continue };
        if kind == UKind::Create {
            continue;
        }
        let requested = resolve_path(base, strip_diff_prefix(&old))?;
        if let Some(header) = relocated_header(ctx, base, &requested).await? {
            if kind == UKind::Modify
                && let Some(new) = file.new_name.clone().filter(|n| !n.is_empty())
                && path_key(&resolve_path(base, strip_diff_prefix(&new))?) == path_key(&requested)
            {
                file.new_name = Some(header.clone());
            }
            file.old_name = Some(header);
        }
    }
    Ok(files)
}

/// The one-operation-per-target rule and Node's pre-validation, then one `Entry` per file. Errors
/// are complete model-facing texts.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn unified_entries(ctx: &ToolContext, base: &AbsPath, files: Vec<UFile>, fuzzy: bool) -> R<Vec<Entry>> {
    if files.is_empty() {
        return text_err("Error: patch contained no file sections");
    }
    let mut seen: HashSet<String> = HashSet::new();
    for file in &files {
        let Some(name) = target_name(file) else { continue };
        if !seen.insert(path_key(&resolve_path(base, strip_diff_prefix(name))?)) {
            return text_err(format!("Error: apply_patch: multiple operations target {}", strip_diff_prefix(name).replace('\\', "/")));
        }
    }
    let mut entries = Vec::new();
    for file in &files {
        let kind = classify(file);
        let Some(name) = target_name(file) else { return text_err(NO_HEADER) };
        let display = strip_diff_prefix(name).replace('\\', "/");
        if kind != UKind::Delete && file.hunks.is_empty() {
            return text_err(format!("Error: apply_patch: entry {display} has no hunks — patch header malformed (use `@@ -A,B +C,D @@` per hunk)."));
        }
        let abs = resolve_path(base, strip_diff_prefix(name))?;
        let lines = || file.hunks.iter().flat_map(|h| &h.lines);
        let added = lines().filter(|l| l.starts_with('+')).count();
        let removed = lines().filter(|l| l.starts_with('-')).count();
        let shown_path = normalize_output_path(&display);
        let native_entry = |delete: bool, hunks: Vec<UHunk>| NativeEntry {
            delete,
            header: display.clone(),
            old_name: engine_name(base, file.old_name.as_deref().unwrap_or("/dev/null")),
            new_name: engine_name(base, file.new_name.as_deref().unwrap_or("/dev/null")),
            abs: abs.clone(),
            hunks,
            deleted_lines: Vec::new(),
        };
        match kind {
            UKind::Create => {
                let mut content = lines().filter_map(|l| l.strip_prefix('+')).collect::<Vec<_>>().join("\n");
                content.push('\n');
                entries.push(Entry::created(abs, shown_path, added, content.into_bytes()));
            }
            UKind::Delete => {
                let before = read_present(ctx, &abs, SNAPSHOT_MAX_BYTES, true).await?;
                let js = uses_js_writer(ctx, base, &abs, true).await?;
                let native = (!js).then(|| native_entry(true, to_uhunks(file)));
                entries.push(Entry::deleted(abs, shown_path, removed, before, js, native));
            }
            UKind::Modify => {
                // Bytes the codec check can read; a file past the edit limit or absent is left to
                // the snapshot (batch) or the content guard (dry run) and to the engine.
                let bytes = read_present(ctx, &abs, EDIT_MAX_BYTES, false).await?;
                let decoded = bytes.as_deref().map(decode_patch_target);
                let utf16 = matches!(&decoded, Some(Ok((_, codec))) if codec.encoding != Encoding::Utf8);
                let js = utf16 || uses_js_writer(ctx, base, &abs, false).await?;
                let decode_failure = |decoded: &Option<Result<(String, Codec), String>>| match decoded {
                    Some(Err(reason)) => Some(decode_message(reason, &normalize_output_path(&display))),
                    _ => None,
                };
                let fuzz = if fuzzy { 2 } else { 0 };
                // A refused reading fails this file like any other that cannot be applied; the rest of the patch goes on.
                let mut refused = None;
                let hunks = match &decoded {
                    Some(Ok((text, _))) => unnumbered_uhunks(&Lines::split(text), to_uhunks(file)).unwrap_or_else(|reason| {
                        refused = Some(format!("{}: {reason}", normalize_output_path(&display)));
                        to_uhunks(file)
                    }),
                    _ => to_uhunks(file),
                };
                if !js {
                    let gate = refused.or_else(|| decode_failure(&decoded));
                    let native = native_entry(false, hunks);
                    entries.push(Entry::modified_native(abs, shown_path, (added, removed), bytes, native, gate));
                    continue;
                }
                let (content, error) = match decoded {
                    Some(Ok(_)) if refused.is_some() => (Vec::new(), refused),
                    Some(Ok((text, codec))) => match apply_unified_hunks(&Lines::split(&text), &hunks, fuzz, &normalize_output_path(&display)) {
                        Ok(applied) => (encode_text(&applied.join(), codec), None),
                        Err(message) => (Vec::new(), Some(message)),
                    },
                    other => {
                        let message =
                            decode_failure(&other).unwrap_or_else(|| format!("ENOENT: no such file or directory, lstat '{}'", abs.as_path().display()));
                        (Vec::new(), Some(message))
                    }
                };
                entries.push(Entry::modified_js(abs, shown_path, (added, removed), bytes, content, error));
            }
        }
    }
    Ok(entries)
}

/// A unified patch as one batch: validated in full, written as one unit.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn run_unified(ctx: &ToolContext, base: &AbsPath, files: Vec<UFile>, opts: &Options, syntax_checks: &mut Vec<SyntaxCheckInput>) -> R<String> {
    let mut notices = Notices::default();
    let entries = unified_entries(ctx, base, files, opts.fuzzy).await?;
    let mut tx = if opts.dry { Tx::unit() } else { begin_tx(ctx, &entries, &[], base).await? };
    tx.state = opts.state.clone();
    let outcome = apply_ops(ctx, base, &[], &entries, opts, &mut tx).await;
    finish_batch(ctx, &mut tx, outcome, opts.dry, &mut notices, syntax_checks).await
}

/// `canFallbackCountedUnified`'s error test: jsdiff refused the counts, not the shape.
fn is_count_error(message: &str) -> bool {
    let lower = message.to_lowercase();
    let hunk_at = lower.find("hunk at line ").is_some_and(|at| {
        let rest = &lower[at..];
        rest.contains("more lines than expected") || rest.contains("less lines than expected")
    });
    let expected_old = lower.match_indices("expected ").any(|(at, _)| {
        let rest = &lower[at + 9..];
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        digits > 0 && rest[digits..].starts_with(" old lines")
    });
    hunk_at || expected_old || lower.contains("line count did not match")
}

/// Whether the text could be a counted unified diff whose counts are merely wrong.
pub(super) fn can_fall_back_counted(patch: &str, requested: &str, message: &str) -> bool {
    if requested == "unified" {
        return false;
    }
    let text = patch.strip_prefix('\u{FEFF}').unwrap_or(patch).replace("\r\n", "\n");
    let lines: Vec<&str> = text.split('\n').collect();
    lines.iter().any(|l| l.starts_with("--- "))
        && lines.iter().any(|l| l.starts_with("+++ "))
        && is_counted_header(lines.iter().find(|l| l.starts_with("@@")).copied().unwrap_or(""))
        && is_count_error(message)
}

const HEADERLESS: &str = "Error: apply_patch: a file section header could not be parsed (no target path) — the patch body is not a valid diff. Each section must start with `*** Update File: <path>` / `*** Add File: <path>` / `*** Delete File: <path>` (V4A, wrapped in `*** Begin Patch` / `*** End Patch`), or a `--- a/<path>` + `+++ b/<path>` pair (unified).";

/// A unified patch in the explicit ordered mode: one unit per file, in listed order.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn run_unified_sequence(ctx: &ToolContext, base: &AbsPath, files: Vec<UFile>, opts: &Options, syntax_checks: &mut Vec<SyntaxCheckInput>) -> R<String> {
    let mut notices = Notices::default();
    let count = files.len();
    let mut applied: Vec<String> = Vec::new();
    let mut failures: Vec<(usize, String, String)> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut unit_paths: Vec<AbsPath> = Vec::new();
    let mut targets = Vec::new();
    for file in &files {
        if let Some(name) = target_name(file) {
            let abs = resolve_path(base, strip_diff_prefix(name))?;
            unit_paths.push(abs.clone());
            targets.push((abs, classify(file) == UKind::Delete));
        }
    }
    let before = snapshot_units(ctx, opts, &unit_paths, &targets).await?;
    let mut mutated: Vec<AbsPath> = Vec::new();
    let outcome: R<()> = async {
        for (i, file) in files.into_iter().enumerate() {
            let Some(name) = target_name(&file) else { return text_err(HEADERLESS) };
            let display = strip_diff_prefix(name).replace('\\', "/");
            if !failures.is_empty() {
                skipped.push(display);
                continue;
            }
            if ctx.cancel.is_cancelled() {
                failures.push((i, display, "Error: apply_patch aborted".to_owned()));
                continue;
            }
            let result = match unified_entries(ctx, base, vec![file], opts.fuzzy).await {
                Ok(entries) => {
                    apply_ops(ctx, base, &[], &entries, opts, &mut Tx::unit()).await.map(|text| (text, entries.into_iter().map(|e| e.abs).collect::<Vec<_>>()))
                }
                Err(stop) => Err(stop),
            };
            match result {
                Ok((text, touched)) => {
                    applied.push(text);
                    unit_committed(opts.state.as_deref(), &touched.iter().collect::<Vec<_>>()).await;
                    mutated.extend(touched);
                }
                Err(Stop::Text(e)) => failures.push((i, display, e)),
                Err(other) => failures.push((i, display, aborted_unit(other)?)),
            }
        }
        Ok(())
    }
    .await;
    if !mutated.is_empty() {
        let checks = committed_patch(ctx, opts.state.as_deref(), &before, &mutated, &[], false).await;
        if !opts.dry {
            syntax_checks.extend(checks);
        }
    }
    outcome?;
    let report = sequence_report(count, &applied, &failures, &skipped, false, opts.dry);
    Ok(wrap(&report, &mut notices))
}

impl ApplyPatchTool {
    /// A genuine unified diff: one batch, or the ordered sequence when asked for.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    pub(super) async fn call_unified(&self, ctx: &ToolContext, base: &AbsPath, files: Vec<UFile>, opts: &Options, ordered: bool) -> ToolOutcome {
        let files = redirect_files(ctx, base, files).await?;
        let mut touched: Vec<AbsPath> = Vec::new();
        for file in &files {
            for name in [file.old_name.as_deref(), file.new_name.as_deref()].into_iter().flatten().filter(|n| *n != "/dev/null" && !n.is_empty()) {
                admit_write(ctx, base, strip_diff_prefix(name)).await?;
            }
            if let Some(name) = target_name(file) {
                touched.push(resolve_path(base, strip_diff_prefix(name))?);
            }
        }
        let mut syntax_checks = Vec::new();
        let locked = lock_patch_targets(ctx, &touched).await?;
        let outcome = if ordered {
            run_unified_sequence(ctx, base, files, opts, &mut syntax_checks).await
        } else {
            run_unified(ctx, base, files, opts, &mut syntax_checks).await
        };
        drop(locked);
        let text = into_text(outcome)?;
        answer(ctx, text, opts.dry, syntax_checks).await
    }
}
