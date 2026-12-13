//! `list` mode `tree`: the directory tree drawn as branch lines, paged.

use super::*;

/// `TREE_BRANCH_LINE_CAP`: the body rows a tree shows when its walk has no `head_limit` to stop at.
const TREE_BRANCH_LINE_CAP: usize = 500;

/// One level of a tree walk: its entries (directories first, then by name), the next to visit, and the prefix its rows carry.
struct TreeLevel {
    entries: Vec<DirEntry>,
    next: usize,
    prefix: String,
}

fn tree_level(mut entries: Vec<DirEntry>, prefix: String) -> TreeLevel {
    let name = |e: &DirEntry| e.path.as_path().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    entries.sort_by(|a, b| {
        let (ad, bd) = (a.kind == EntryKind::Dir, b.kind == EntryKind::Dir);
        bd.cmp(&ad).then_with(|| mixdog_js::locale_compare(&name(a), &name(b)))
    });
    TreeLevel { entries, next: 0, prefix }
}

/// The tree's branch lines, the readdir warnings and the count of noise entries left out, gathered depth-first until
/// `gather_cap` lines are in (no stop when `limit` is 0).
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn walk_tree(ctx: &ToolContext, abs: &AbsPath, walk: &Walk<'_>, limit: u64, gather_cap: usize) -> Result<(Vec<String>, Vec<String>, usize), ToolError> {
    let Walk { raw, depth, hidden, include_noise, .. } = *walk;
    let root = match guarded(ctx, "list", ctx.files.list_dir(ctx.io.interactive, abs.clone())).await? {
        Ok(entries) => entries,
        Err(e) => return Err(fs_failure(&e, raw)),
    };
    let mut body: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut noise = 0usize;
    let mut stack = vec![tree_level(visible_counting(root, hidden, include_noise, &mut noise), String::new())];
    while let Some(level) = stack.last_mut() {
        let Some(entry) = level.entries.get(level.next).cloned() else {
            stack.pop();
            continue;
        };
        let is_last = level.next + 1 == level.entries.len();
        level.next += 1;
        let prefix = level.prefix.clone();
        let is_dir = entry.kind == EntryKind::Dir;
        let name = entry.path.as_path().file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        body.push(format!("{prefix}{}{name}{}", if is_last { "└── " } else { "├── " }, if is_dir { "/" } else { "" }));
        if limit != 0 && body.len() >= gather_cap {
            break;
        }
        if is_dir && stack.len() < depth && super::super::common::followable(ctx, &entry.path).await {
            let child_prefix = format!("{prefix}{}", if is_last { "    " } else { "│   " });
            match guarded(ctx, "list", ctx.files.list_dir(ctx.io.interactive, entry.path.clone())).await? {
                Ok(children) => stack.push(tree_level(visible_counting(children, hidden, include_noise, &mut noise), child_prefix)),
                Err(e) => warnings.push(format!("[warning] readdir failed ({}): {}", readdir_code(&e.kind), fwd(entry.path.as_path()))),
            }
        }
    }
    Ok((body, warnings, noise))
}

/// `executeTreeTool`: `mode: "tree"`, the folder as indented branch lines, directories first, to `depth` (default 3, at most
/// 6), paged by `offset` and `head_limit` (default 200).
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) async fn tree_list(ctx: &ToolContext, args: &JsonValue) -> ToolOutcome {
    let raw = super::super::common::optional_path_arg(args, "path", |got| format!("Error: list arg \"path\" must be string (got {got})"))?.unwrap_or(".");
    let depth = clamped_depth(args, 3, 6);
    let (hidden, include_noise) = (arg_bool(args, "hidden"), arg_bool(args, "include_noise"));
    let limit = head_limit(args)?.unwrap_or(env_default_limit("MIXDOG_LIST_DEFAULT_HEAD_LIMIT", 200) as u64);
    let offset = page_offset(args)?;
    let abs = match super::super::read::guarded_target(ctx, raw).await? {
        Ok(abs) => abs,
        Err(refusal) => return Ok(text_output(refusal)),
    };
    let stat = match guarded(ctx, "list", ctx.files.stat(ctx.io.interactive, abs.clone())).await? {
        Ok(s) => s,
        Err(e) => return stat_failure(ctx, &e, &abs, raw).await,
    };
    if stat.kind != EntryKind::Dir {
        return Err(not_a_directory(&abs));
    }
    // The walk stops once the window and one more row are in (`treeGatherCap`); with `head_limit: 0` it runs to the end.
    let gather_cap = if limit > 0 { offset + limit as usize + 1 } else { offset + TREE_BRANCH_LINE_CAP + 1 };
    // The walk below the folder is a broad search: it takes its turn and is bounded as a deep list's inventory is.
    let tree = Walk { raw, depth, hidden, include_noise, kind: TypeFilter::Any };
    let walk = |_budget: u64| walk_tree(ctx, &abs, &tree, limit, gather_cap);
    let (body, warnings, noise) = super::super::search::broad_tree(ctx, walk).await?;
    // `renderTreeOutput`: `head_limit: 0` is no cap.
    let windowed = body.get(offset..).unwrap_or(&[]);
    let branch_limit = if limit == 0 { windowed.len() } else { limit as usize };
    let shown = &windowed[..windowed.len().min(branch_limit)];
    let mut lines = vec![format!("{}/", fwd(abs.as_path()))];
    lines.extend(shown.iter().cloned());
    if windowed.len() > shown.len() {
        // The walk stops gathering at the cap, so a body that filled it has an unknown total: `N+` keeps the caller paging.
        let total = if body.len() >= gather_cap { format!("{}+", body.len()) } else { body.len().to_string() };
        let next = offset + shown.len();
        lines.push(format!("[entries {}-{next} of {total}; offset:{next} for more]", offset + 1));
    }
    let complete = warnings.is_empty();
    if noise > 0 {
        lines.push(noise_note(noise));
    }
    lines.extend(warnings);
    let text = lines.join("\n");
    if text.len() > super::super::common::output_max_bytes() {
        let kept = byte_prefix(&text, super::super::common::output_max_bytes());
        return Ok(list_completion(
            format!("{kept}\n{}", cap_marker(&format_cap_size(super::super::common::output_max_bytes()), "", None, "narrow path or lower depth")),
            false,
            true,
        ));
    }
    Ok(list_completion(text, complete, true))
}
