//! `find`: fuzzy file-name search over a walk.

use super::*;

const FIND_SPEC: &str = include_str!("../specs/find.json");
const FIND_DEFAULT_LIMIT: usize = 100;
const FIND_UNLIMITED_CAP: usize = 1_000;

pub struct FindTool {
    spec: ToolSpec,
}

impl FindTool {
    pub fn new() -> Self {
        Self { spec: spec_from_def(FIND_SPEC, true, &[]) }
    }
}

impl Default for FindTool {
    fn default() -> Self {
        Self::new()
    }
}
#[async_trait]
impl Tool for FindTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        with_broad_times(self.respond(ctx, args)).await
    }
}
impl FindTool {
    async fn respond(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let args = promote_legacy_args(args, false);
        let query = arg_str(&args, "query").unwrap_or("").trim().to_owned();
        if query.is_empty() {
            return Err(invalid("query", "required", "Error: find requires query."));
        }
        // arg-guard.mjs (find): a `path` that is not a string is refused; a null or blank one is the cwd.
        let raw =
            super::super::common::optional_path_arg(&args, "path", |got| format!("Error: find arg \"path\" must be a string (got {got})"))?.unwrap_or(".");
        let limit = match arg_u64(&args, "limit") {
            Some(0) => FIND_UNLIMITED_CAP,
            Some(n) => n as usize,
            None => env_default_limit("MIXDOG_FIND_DEFAULT_HEAD_LIMIT", FIND_DEFAULT_LIMIT),
        };
        let include_noise = arg_bool(&args, "include_noise");
        // find-files-tool.mjs `fuzzyFindRequest`: dot-directories are searched unless `hidden:false`; `depth` bounds the walk.
        let hidden = args.get("hidden") != Some(&JsonValue::Bool(false));
        let depth = match args.get("depth") {
            Some(JsonValue::Null) | None => None,
            // `Math.max(parseInt(args.depth, 10) || 1, 1)`: "2levels" is 2, "1e2" is 1.
            Some(value) => Some(super::super::list::js_parse_int(value).filter(|n| *n != 0).unwrap_or(1).max(1) as usize),
        };
        let root = match super::super::read::guarded_target(ctx, raw).await? {
            Ok(root) => root,
            Err(refusal) => return Ok(text_output(refusal)),
        };
        if let Some(missing) = require_dir(ctx, raw, &root).await? {
            return Ok(text_output(missing));
        }
        let root_path = root.as_path().to_path_buf();
        let root_cwd = ctx.cwd.as_path().parent().is_none();
        let bare = if include_noise { Vec::new() } else { noise_bare() };
        let request = WalkRequest {
            root: root.clone(),
            recursive: true,
            include_hidden: hidden,
            respect_ignore: !include_noise,
            require_git: true,
            include_dirs: true,
            prune: root_scan_prunes(&root, cfg!(not(windows))),
            descent: Descent { max_depth: depth, bare, bare_dotted: !hidden, guard: None },
            server: Some(SearchClass::Fuzzy),
        };
        let atoms: Vec<Pattern> = query.split_whitespace().map(|t| Pattern::new(t, CaseMatching::Ignore, Normalization::Smart, AtomKind::Fuzzy)).collect();
        let (top, matched, complete) = broad_search(ctx, BROAD_REFUSALS[2], |budget| async move {
            let mut matcher = FuzzyMatcher::new(FuzzyConfig::DEFAULT.match_paths());
            let mut top: Top<(Reverse<u32>, String)> = Top::new(limit);
            let mut matched = 0usize;
            let mut buf = Vec::new();
            let mut rel_buf = String::new();
            let mut shown_buf = String::new();
            let (complete, _) = visit_walk(
                ctx,
                request,
                |entry| {
                    hidden
                        || !entry
                            .path
                            .as_path()
                            .strip_prefix(&root_path)
                            .is_ok_and(|rel| rel.components().any(|part| part.as_os_str().as_encoded_bytes().starts_with(b".")))
                },
                None,
                budget,
                |entry| {
                    let rel = write_display_under(entry.path.as_path(), &root_path, &mut rel_buf);
                    buf.clear();
                    let text = Utf32Str::new(rel, &mut buf);
                    if let Some(score) = atoms.iter().try_fold(0u32, |sum, atom| atom.score(text, &mut matcher).map(|s| sum.saturating_add(s))) {
                        matched += 1;
                        let rank_key = Reverse(score);
                        let dominated = top.ranks.len() >= top.bound && top.ranks.peek().is_some_and(|worst| rank_key > worst.0);
                        if !dominated {
                            let candidate: &str = if !root_cwd && root_path == ctx.cwd.as_path() {
                                if entry.kind == EntryKind::Dir && !rel_buf.ends_with('/') {
                                    rel_buf.push('/');
                                }
                                rel_buf.as_str()
                            } else {
                                if root_cwd {
                                    write_fwd(entry.path.as_path(), &mut shown_buf);
                                } else {
                                    write_display_under(entry.path.as_path(), ctx.cwd.as_path(), &mut shown_buf);
                                }
                                if entry.kind == EntryKind::Dir && !shown_buf.ends_with('/') {
                                    shown_buf.push('/');
                                }
                                shown_buf.as_str()
                            };
                            let keep = top.ranks.len() < top.bound
                                || top.ranks.peek().is_some_and(|worst| rank_key < worst.0 || (rank_key == worst.0 && candidate < worst.1.as_str()));
                            if keep {
                                top.push((rank_key, candidate.to_owned()));
                            }
                        }
                    }
                    true
                },
            )
            .await?;
            Ok((top, matched, complete))
        })
        .await?;
        let mut lines: Vec<String> = top.sorted().into_iter().map(|(_, path)| path).collect();
        let more = matched > limit;
        if lines.is_empty() {
            lines.push(format!("(no fuzzy match for \"{query}\")"));
        } else if more {
            lines.push(format!("[top {limit} of {matched} matches; narrow query or raise limit]"));
        }
        if !complete {
            lines.push("... [search deadline reached; partial results shown]".to_owned());
        }
        let text = lines.join("\n");
        let output = |text, complete| {
            let mut output = text_output(text);
            output.meta = Some(serde_json::json!({ "complete": complete }));
            output
        };
        if text.len() > locator_max_bytes() {
            let (kept, dropped) = cap_lines(&text, locator_max_bytes());
            let rows = lines.len().saturating_sub(dropped);
            let marker = cap_marker(
                &format_cap_size(locator_max_bytes()),
                &format!("{rows} match row(s) shown for query={query:?}"),
                None,
                "use a more specific query or add path",
            );
            return Ok(output(format!("{kept}\n{marker}"), false));
        }
        Ok(output(text, complete))
    }
}
