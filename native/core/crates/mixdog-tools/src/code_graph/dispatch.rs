//! Resolve the project root a `code_graph` call runs in, build its graph and route the call
//! to one of the mode answers.
#![allow(clippy::disallowed_methods, reason = "blocking filesystem reads; the whole call runs on the graph helper's build thread (engine::GraphEngine::query)")]

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use mixdog_graph_host::wire::SourceSpan;

use super::args::Args;
use super::cache::{GraphCache, Lease, check_cancelled, is_cancelled};
use super::federation::{TrustSnapshot, drop_cwd_anchors, plan_federation, run_federation};
use super::graph::Graph;
use super::modes::{self, Ctx};
use super::output::{Sections, Warnings};
use super::roots::{
    FileAnchor, abs_from, find_dir_project_root, path_within_root, resolve_aggregate_anchor_root, resolve_directory_root, resolve_file_anchor_root,
};

/// Path of `abs` under `root` with forward slashes, or the absolute path when outside it.
pub(super) fn display_rel(abs: &Path, root: &Path) -> String {
    if abs.strip_prefix(root).is_err() {
        // `toDisplayPath`: the prefix match ignores case on every platform, as the drive letter or a folder's casing may differ.
        let (a, r) = (abs.to_string_lossy().replace('\\', "/"), root.to_string_lossy().replace('\\', "/"));
        let r = r.trim_end_matches('/');
        if a.len() >= r.len() && a.is_char_boundary(r.len()) && a[..r.len()].to_lowercase() == r.to_lowercase() {
            if a.len() == r.len() {
                return String::new();
            }
            if let Some(rest) = a[r.len()..].strip_prefix('/') {
                return rest.to_owned();
            }
        }
    }
    abs.strip_prefix(root).unwrap_or(abs).to_string_lossy().replace('\\', "/")
}

/// A finished call: the model text, and the absolute paths the answer depends on.
///
/// `dependency_roots` is what Node's `code_graph` records through
/// `recordScopedCacheDependency` while it resolves its target, for the tool-result cache to
/// invalidate on a write: the cwd when the answer's routing hangs off it (an aggregate
/// `files:` call with no project at the cwd), the root the graph was built from, and every
/// file/dir anchor resolved against the caller's cwd. It is `None` when the call recorded
/// nothing (a missing-file answer), and such an answer is never cached.
pub(super) struct Answer {
    pub text: String,
    pub sources: Vec<SourceSpan>,
    pub dependency_roots: Option<Vec<PathBuf>>,
    /// False when the answer is known partial (a federated section failed, or the graph left
    /// unindexed files): Node's `markScopedCacheIncomplete`, so the result is not reused.
    pub complete: bool,
    /// The whole answer is an error body. A single call's error does not
    /// make it incomplete, but a federated parent counts an erroring section as a failed one.
    pub error: bool,
    /// The files the graphs behind the answer held unindexed (`options._parseWarnings`).
    pub warnings: Warnings,
}

impl Answer {
    /// An anchor's refusal: an error body that recorded no dependency.
    fn refused(text: String) -> Self {
        Answer { text, sources: Vec::new(), dependency_roots: None, complete: true, error: true, warnings: Warnings::default() }
    }
}

/// What a call knows beyond its arguments: where trusted roots come from, and the session's cwd
/// (always a selected directory).
pub(super) struct Env<'a> {
    pub trust: &'a TrustSnapshot,
    pub cache: &'a GraphCache,
    pub session_cwd: &'a Path,
    pub cancel: Option<&'a AtomicBool>,
}

pub(super) fn run(args: &Args, default_cwd: &Path, env: &Env<'_>) -> Result<Answer, String> {
    run_scoped(args, default_cwd, env, &[])
}

/// `runCodeGraphWork`: `symbols[]` and `files[]` fan out into `# <mode> <item>` sections. An outline answer that lists
/// declarations, with no `symbols` filter, ends with one line naming the calls that follow from it.
#[allow(clippy::too_many_arguments, reason = "internal section fanout dispatcher")]
fn answer_sections(
    mode: &str,
    args: &Args,
    base: &Path,
    default_cwd: &Path,
    root: &PathBuf,
    graph: &Lease,
    needs_full_graph: Option<&std::cell::Cell<bool>>,
    cancel: Option<&AtomicBool>,
) -> Result<Section, String> {
    check_cancelled(cancel)?;
    let outlined: std::cell::RefCell<Vec<String>> = std::cell::RefCell::default();
    // A mode's failure fails the call; inside a fan-out it is that section's `Error:` body (`_fanoutSections`).
    let raw = |a: &Args| -> Result<Section, String> {
        check_cancelled(cancel)?;
        let section = answer(mode, a, base, default_cwd, root, graph, needs_full_graph)?;
        if mode == "outline" && modes::lists_declarations(&section.text) {
            outlined.borrow_mut().extend(a.file.clone());
        }
        Ok(section)
    };
    let caught = |section: Result<Section, String>| section.unwrap_or_else(|e| Section::whole(format!("Error: {e}")));
    // `files` scopes the symbol modes: one entry becomes the anchor, several fan out per file.
    let scope_files = if BATCHABLE.contains(&mode) && args.file.as_deref().is_none_or(|f| f.trim().is_empty()) { args.file_list() } else { Vec::new() };
    let one = |a: &Args| -> Result<Section, String> {
        match scope_files.as_slice() {
            [] => raw(a),
            [only] => raw(&a.with_file(only)),
            many => fanout(many, cancel, "file", |f| caught(raw(&a.with_file(f)))),
        }
    };
    let mut section = if BATCHABLE.contains(&mode) {
        match args.symbol_list().as_slice() {
            [] => one(args),
            [only] if args.symbol.as_deref() == Some(only.as_str()) => one(args),
            [only] => one(&args.with_symbol(only)),
            many => fanout(many, cancel, mode, |s| caught(one(&args.with_symbol(s)))),
        }
    } else if FILE_BATCHABLE.contains(&mode) {
        match args.file_list().as_slice() {
            [] => one(args),
            [only] if args.file.as_deref() == Some(only.as_str()) => one(args),
            [only] => one(&args.with_file(only)),
            many => fanout(many, cancel, mode, |f| caught(one(&args.with_file(f)))),
        }
    } else {
        one(args)
    }?;
    let outlined = outlined.take();
    if !outlined.is_empty() && args.symbol_list().is_empty() {
        let file = match outlined.as_slice() {
            [only] => Some(only.as_str()),
            _ => None,
        };
        section.text = format!("{}\n{}", section.text, modes::outline_next_steps(file));
    }
    Ok(section)
}

/// Loads the project graph and verifies only explicit file anchors against disk so same-stamp
/// anchor edits are picked up without reading and hashing the rest of the project.
fn load_project_graph(
    cache: &GraphCache,
    root: &Path,
    excluded: &[PathBuf],
    anchors: &[String],
    base: &Path,
    reparsed: &mut std::collections::HashSet<String>,
    cancel: Option<&AtomicBool>,
) -> Result<Lease, String> {
    check_cancelled(cancel)?;
    let mut graph = cache.graph_with_cancel(root, excluded, cancel)?;
    check_cancelled(cancel)?;
    if !anchors.is_empty() {
        let anchor_rels: Vec<String> = anchors.iter().map(|a| abs_from(base, a)).filter(|p| !p.is_dir()).map(|p| display_rel(&p, root)).collect();
        if !graph.verify_nodes(&anchor_rels) {
            let stale = graph.stale_files();
            reparsed.extend(stale.iter().cloned());
            graph = cache.reparse_files(root, excluded, &graph.graph, &stale, false, cancel)?;
        }
    }
    Ok(graph)
}

/// One call. `excluded` are nested project roots a federated child must not re-index.
pub(super) fn run_scoped(args: &Args, default_cwd: &Path, env: &Env<'_>, excluded: &[PathBuf]) -> Result<Answer, String> {
    check_cancelled(env.cancel)?;
    let base = match &args.cwd {
        Some(c) => abs_from(default_cwd, c),
        None => default_cwd.to_path_buf(),
    };
    let args = drop_cwd_anchors(args, &base);
    let has_file_arg = args.file.is_some();
    let has_aggregate = !args.files.is_empty();
    let explicit = args.cwd.is_some();
    // An explicit cwd is a deliberate target: honour whatever root it resolves to. A session cwd
    // is a guess, so its ancestor walk stops at the home/temp boundary.
    let base_project_root = find_dir_project_root(&base, !explicit);
    let mut dependency_roots: Vec<PathBuf> = Vec::new();
    // The parent scope matters only when the answer's routing hangs off it: federation
    // membership or sentinel-free aggregate anchor resolution.
    let plan = plan_federation(&args, &base, base_project_root.as_ref(), has_file_arg, has_aggregate, env);
    if args.node_offset.is_some() {
        if args.mode != "callers"
            || args.depth.unwrap_or(1.0) < 2.0
            || args.user_limit() != Some(1)
            || args.symbol_list().len() != 1
            || args.file_list().len() > 1
        {
            return Err("code_graph: node_offset requires transitive callers, one symbol, at most one file, and limit:1".to_owned());
        }
        if plan.active && plan.files.is_empty() && plan.roots.len() > 1 {
            return Err("code_graph: set cwd to one project to recover a caller entry".to_owned());
        }
    }
    if plan.active || (has_aggregate && base_project_root.is_none()) {
        dependency_roots.push(base.clone());
    }
    if plan.active
        && let Some(federated) = run_federation(&plan, &args, &base, env, &dependency_roots)
    {
        check_cancelled(env.cancel)?;
        return Ok(federated);
    }
    let mut root = base.clone();
    let mut args = args;
    let mut rerooted = false;
    if has_aggregate && base_project_root.is_none() {
        (root, args) = resolve_aggregate_anchor_root("code_graph", &args, &base, explicit)?;
        rerooted = true;
    } else if has_aggregate
        && !explicit
        && !args.files_is_list_string
        && let Some(proj_root) = base_project_root.as_deref()
        && args.files.iter().all(|f| !path_within_root(proj_root, &abs_from(&base, f)))
    {
        if args.files.len() == 1 {
            match resolve_file_anchor_root("code_graph", &args.files[0], &base, explicit)? {
                FileAnchor::Error(text) => return Ok(Answer::refused(text)),
                FileAnchor::Root(Some(anchor_root)) => {
                    root = anchor_root;
                    args.files[0] = abs_from(&base, &args.files[0]).to_string_lossy().into_owned();
                    rerooted = true;
                }
                FileAnchor::Root(None) => {}
            }
        } else {
            (root, args) = resolve_aggregate_anchor_root("code_graph", &args, &base, explicit)?;
            rerooted = true;
        }
    }
    if let Some(file) = args.file.as_deref().filter(|_| !has_aggregate) {
        match resolve_file_anchor_root("code_graph", file, &base, explicit)? {
            FileAnchor::Error(text) => return Ok(Answer::refused(text)),
            FileAnchor::Root(Some(anchor_root)) => {
                root = anchor_root;
                rerooted = true;
            }
            FileAnchor::Root(None) => {}
        }
    }
    if !has_file_arg && !explicit && !rerooted {
        root = resolve_directory_root("code_graph", &root)?;
    }
    // The roots this query actually executes against: the effective graph root and each
    // absolute file anchor (a loose anchor may sit outside that root).
    dependency_roots.push(root.clone());
    dependency_roots.extend(args.file_list().iter().map(|file| abs_from(&base, file)));
    let mut seen = std::collections::HashSet::new();
    dependency_roots.retain(|path| seen.insert(path.clone()));
    let mode = args.mode.as_str();
    if !super::SCHEMA_MODES.contains(&mode) {
        return Err(format!("code_graph: unknown mode \"{mode}\""));
    }
    if let Some(error) = &args.file_type_error {
        return Err(error.clone());
    }

    let anchors = args.file_list();
    let scoped_files: Option<Vec<PathBuf>> = if matches!(mode, "outline" | "definition" | "name_search") && !anchors.is_empty() {
        let paths: Vec<PathBuf> = anchors.iter().map(|a| abs_from(&base, a)).collect();
        paths.iter().all(|p| p.is_file()).then_some(paths)
    } else {
        None
    };

    let mut reparsed: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut dropped: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut relinked = false;

    let built = match scoped_files.as_deref() {
        Some(files) => Graph::build_files(&root, files, env.cancel)?,
        None => None,
    };
    let (mut graph, mut file_only) = match built {
        Some(g) => (Lease::alone(std::sync::Arc::new(g)), true),
        None => (load_project_graph(env.cache, &root, excluded, &anchors, &base, &mut reparsed, env.cancel)?, false),
    };

    // Structural state machine per call:
    // - Each stale source file transitions once: initial -> reparsed -> unverified (dropped from
    //   `graph.nodes`, so it cannot trigger stale again and is disclosed in `warnings`).
    // - Manifests transition at most once: initial -> relinked -> disclosed in `warnings`.
    // - A file-only graph transitions at most once to the full project graph if the answer needs
    //   project-wide facts (outside-scope declarations, full node count, or casing hints).
    let (_graph, section, warnings) = loop {
        check_cancelled(env.cancel)?;
        let needs_full_graph = std::cell::Cell::new(false);
        let section = answer_sections(mode, &args, &base, default_cwd, &root, &graph, file_only.then_some(&needs_full_graph), env.cancel)?;
        check_cancelled(env.cancel)?;
        let stale = if graph.source_stale() { graph.stale_files() } else { Vec::new() };
        let stale_manifests = if !file_only { graph.stale_resolver_inputs() } else { Vec::new() };

        let mut to_reparse = Vec::new();
        let mut newly_dropped = false;
        for rel in stale {
            if reparsed.insert(rel.clone()) {
                to_reparse.push(rel);
            } else {
                newly_dropped |= dropped.insert(rel);
            }
        }
        let do_relink = !stale_manifests.is_empty() && !relinked;
        if do_relink {
            relinked = true;
        }

        if !to_reparse.is_empty() || do_relink || newly_dropped {
            if !to_reparse.is_empty() || do_relink {
                graph = if file_only {
                    Lease::alone(graph.reparse_subset_standalone(&to_reparse, env.cancel)?)
                } else {
                    env.cache.reparse_files(&root, excluded, &graph.graph, &to_reparse, do_relink, env.cancel)?
                };
            }
            if !dropped.is_empty() {
                graph = Lease::alone(graph.without_unverified(&dropped));
            }
            continue;
        }

        if file_only && needs_full_graph.get() {
            file_only = false;
            reparsed.clear();
            dropped.clear();
            relinked = false;
            graph = load_project_graph(env.cache, &root, excluded, &anchors, &base, &mut reparsed, env.cancel)?;
            continue;
        }

        let mut warnings = Warnings::default();
        warnings.collect(&root, &graph);
        if !stale_manifests.is_empty() {
            warnings.note_unverified_manifests(&root, &stale_manifests);
        }
        break (graph, section, warnings);
    };
    // Node marks the call incomplete once a graph holds an unindexed file (`collectGraphParseWarnings`).
    let complete = section.complete && warnings.is_empty();
    let error = is_error_body(&section.text);
    Ok(Answer { text: section.text, sources: section.sources, dependency_roots: Some(dependency_roots), complete, error, warnings })
}

/// One answer text and whether it is whole: a fanned-out call is whole only when every section is.
pub(super) struct Section {
    text: String,
    sources: Vec<SourceSpan>,
    complete: bool,
}

impl Section {
    fn whole(text: String) -> Self {
        Self { text, sources: Vec::new(), complete: true }
    }
}

/// Whether `body` reads as an error result.
pub(super) fn is_error_body(body: &str) -> bool {
    let lower = body.trim_start().to_lowercase();
    if lower.starts_with("[error") {
        return true;
    }
    let Some(rest) = lower.strip_prefix("error") else {
        return false;
    };
    let after = rest.trim_start();
    (rest.starts_with(char::is_whitespace) && after.starts_with("[code")) || after.starts_with(':')
}

/// Modes that take `symbols[]`.
const BATCHABLE: [&str; 5] = ["definition", "name_search", "callers", "callees", "references"];
/// Modes that take `files[]` as separate targets.
const FILE_BATCHABLE: [&str; 5] = ["overview", "imports", "importers", "impact", "outline"];

/// Leading `# ...` disclaimer block on `callers` / `impact` sections, split from the body.
fn split_disclaimer(body: &str) -> (Option<&str>, &str) {
    const PREFIXES: [&str; 6] = [
        "# caller-name matches ",
        "# May include unrelated ",
        "# impact: importer-restricted ",
        "# Counts include ",
        "# Aliases, namespace ",
        "# Zero matches ",
    ];
    let mut split_at = 0usize;
    let mut rest = body;
    while let Some((line, after)) = rest.split_once('\n') {
        if PREFIXES.iter().any(|p| line.starts_with(p)) {
            split_at += line.len() + 1;
            rest = after;
        } else {
            break;
        }
    }
    if split_at == 0 { (None, body) } else { (Some(&body[..split_at - 1]), rest) }
}

/// A section that is an error body, or itself incomplete, makes the whole answer incomplete.
fn fanout(items: &[String], cancel: Option<&AtomicBool>, kind: &str, run: impl Fn(&str) -> Section) -> Result<Section, String> {
    let mut complete = true;
    let mut parts: Vec<(String, Section)> = Vec::new();
    for item in items {
        check_cancelled(cancel)?;
        let mut part = run(item);
        if is_cancelled(cancel) {
            return Err(super::cache::CANCELLED_ERR.to_owned());
        }
        complete &= part.complete && !is_error_body(&part.text);
        let mut title = format!("{kind} {item}");
        if kind == "file"
            && part.sources.is_empty()
            && part.text.starts_with("(no symbol matches in cwd=")
            && let Some((scope, details)) = part.text.split_once('\n')
            && let Some((cwd, _)) = scope.rsplit_once(" file=")
        {
            part.text = format!("{cwd})\n{details}");
            if let Some((files, _)) = parts.iter_mut().find(|(_, other)| other.text == part.text) {
                files.push_str(", ");
                files.push_str(item);
                continue;
            }
            title = format!("files: {item}");
        }
        parts.push((title, part));
    }
    let mut hoisted: Option<String> = None;
    if parts.len() > 1 {
        let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        for (_, part) in &parts {
            if let (Some(disc), _) = split_disclaimer(&part.text) {
                *counts.entry(disc).or_insert(0) += 1;
            }
        }
        if let Some((&disc, _)) = counts.iter().find(|(_, count)| **count > 1) {
            hoisted = Some(disc.to_owned());
        }
    }
    let mut joined = Sections::default();
    if let Some(disc) = &hoisted {
        joined.push("", disc, Vec::new());
    }
    for (title, part) in parts {
        let body = match split_disclaimer(&part.text) {
            (Some(found), rest) if Some(found) == hoisted.as_deref() => rest,
            _ => &part.text,
        };
        joined.push(&format!("# {title}\n"), body, part.sources);
    }
    Ok(Section { text: joined.text, sources: joined.sources, complete })
}

fn answer(
    mode: &str,
    args: &Args,
    base: &Path,
    default_cwd: &Path,
    root: &PathBuf,
    graph: &Graph,
    needs_full_graph: Option<&std::cell::Cell<bool>>,
) -> Result<Section, String> {
    let anchor = args.file.as_deref();
    let abs = anchor.map(|a| abs_from(base, a));
    let rel = abs.as_ref().map(|p| display_rel(p, root));
    let is_dir = abs.as_ref().is_some_and(|p| p.is_dir());
    let (file_rel, scope_prefix) = match (&rel, is_dir) {
        // The project root itself is no scope (`_scopeRelPrefix`).
        (Some(r), true) => match r.trim_end_matches('/') {
            "" | "." => (None, None),
            dir => (None, Some(format!("{dir}/"))),
        },
        (Some(r), false) => (Some(r.clone()), None),
        _ => (None, None),
    };
    let ctx = Ctx {
        args,
        cwd: root,
        default_cwd,
        graph,
        norm_file: anchor,
        node: file_rel.as_deref().and_then(|r| graph.node(r)),
        rel: file_rel,
        scope_prefix,
        needs_full_graph,
    };
    let mut sources = Vec::new();
    let text = match mode {
        "overview" => Ok(modes::overview(&ctx)),
        "imports" => Ok(modes::imports(&ctx)),
        "importers" => modes::importers(&ctx),
        "impact" => Ok(modes::impact(&ctx)),
        "outline" => Ok(modes::outline(&ctx)),
        "definition" => modes::definition(&ctx, &mut sources),
        "name_search" => modes::name_search(&ctx),
        "references" => modes::references(&ctx, &mut sources),
        "callers" => modes::callers(&ctx),
        _ => modes::callees(&ctx),
    }?;
    Ok(Section { text, sources, complete: true })
}

#[cfg(test)]
mod display_rel_tests {
    use super::*;

    /// `toDisplayPath`: on every platform a cwd that differs from the indexed root only by case still strips.
    #[test]
    fn the_root_prefix_matches_without_regard_to_case() {
        assert_eq!(display_rel(Path::new("/Proj/Src/a.ts"), Path::new("/proj")), "Src/a.ts");
        assert_eq!(display_rel(Path::new("/Proj"), Path::new("/proj/")), "");
        assert_eq!(display_rel(Path::new("/Projects/a.ts"), Path::new("/proj")), "/Projects/a.ts");
    }
}
