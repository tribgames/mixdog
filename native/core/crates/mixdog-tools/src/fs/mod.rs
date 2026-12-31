//! File tools (WP-TOOLS-FS): read, list, glob, find, grep.

mod advisory;
pub(crate) mod common;
mod edit;
mod edit_lines;
mod edit_plan;
mod grep_context;
mod hints;
#[cfg(test)]
mod legacy_regression_tests;
mod line_index;
mod list;
mod not_found;
mod os_error;
mod patch;
mod patch_guard;
mod patch_hunk;
mod patch_native;
mod patch_parse;
mod patch_redirect;
mod patch_review;
mod patch_unified;
mod patch_window;
mod path_admit;
mod read;
mod read_batch;
mod read_legacy;
mod read_paths;
pub mod read_state;
#[cfg(test)]
mod repeated_reads_tests;
mod search;
#[cfg(test)]
mod search_bounds_tests;
#[cfg(test)]
mod search_paging_tests;
#[cfg(test)]
mod tests;
mod view;

pub use edit::EditTool;
pub use edit::WriteTool;
pub use edit_lines::READ_NOTE as READ_LINE_NOTE;
pub use list::ListTool;
pub use patch::ApplyPatchTool;
pub use patch_review::check_edit_syntax_on_durability;
pub use read::PDF_WHOLE_READ_MAX_PAGES;
pub use read::READ_PDF_MAX_PAGES_PER_CALL;
pub use read::ReadTool;
pub(crate) use read::normalize_input_path;
pub(crate) use read_paths::normalize_error_message;
pub use read_state::FileVersion;
pub use read_state::Persistence;
pub use read_state::ReadState;
pub use read_state::SnapshotMeta;
pub use read_state::SnapshotPersist;
pub use view::GREP_INLINE_MAX;
pub use view::PREVIEW_HEAD;
pub use view::PREVIEW_TAIL;
pub use view::RESULT_INLINE_MAX;
pub use view::is_view_header;
pub use view::view_header_path;

/// `err.message` of a failed atomic write of `target` (the step that failed, as Node words it).
pub fn write_failure_message(error: &mixdog_core_api::domain::fs::FsError, target: &std::path::Path) -> String {
    os_error::write_message(error, target)
}

/// `err.message` of a failed `readFileSync(target)`: `ENOENT: no such file or directory, open '<target>'`.
pub fn read_failure_message(error: &mixdog_core_api::domain::fs::FsError, target: &std::path::Path) -> String {
    os_error::read_message(error, target)
}

/// The key a path has in the [`ReadState`] (the file tools' own key).
pub fn read_state_key(path: &std::path::Path) -> String {
    common::fwd(path)
}
pub use search::FindTool;
pub use search::GlobTool;
pub use search::GrepTool;
pub use search::SearchTimer;
pub use search::glob_result_roots;

/// Resolve a cache dependency by the same path rules as the filesystem tools.
pub fn result_root(cwd: &std::path::Path, path: &str) -> Option<std::path::PathBuf> {
    let cwd = mixdog_core_api::domain::common::AbsPath::new(cwd.to_path_buf())?;
    Some(common::resolve_path(&cwd, path).ok()?.as_path().to_path_buf())
}

/// The file `read` means by `path`, in every spelling it takes (`~/…`, `/c/…`).
pub fn read_root(cwd: &std::path::Path, path: &str) -> Option<std::path::PathBuf> {
    result_root(cwd, &read::normalize_read_path(path))
}

/// Resolves and admits `raw` for reading against `cwd` using the same spelling,
/// lexical, and symlink-target guards as the `read` tool. Intended for blocking
/// worker threads outside a live `ToolContext`.
pub fn admit_read_path_sync(cwd: &std::path::Path, raw: &str) -> Option<std::path::PathBuf> {
    admit_read_path(cwd, raw).ok()
}

/// [`admit_read_path_sync`] with `Err` holding the refusal `read` answers.
pub fn admit_read_path(cwd: &std::path::Path, raw: &str) -> Result<std::path::PathBuf, String> {
    let base = mixdog_core_api::domain::common::AbsPath::new(cwd.to_path_buf()).ok_or_else(|| format!("Error: path is not absolute: {}", cwd.display()))?;
    let raw = read::normalize_read_path(raw);
    let raw = raw.as_str();
    let roots = path_admit::roots_of(base.as_path());
    if let Some(refusal) = path_admit::string_refusal(&roots, raw, path_admit::Access::Read) {
        return Err(refusal);
    }
    let abs = common::lexical_path(&base, raw).map_err(|error| error.message_for_model)?;
    let full = abs.as_path().to_path_buf();
    if let Some(refusal) = path_admit::string_refusal(&roots, &full.to_string_lossy(), path_admit::Access::Read) {
        return Err(refusal);
    }
    let lane = path_admit::lane_roots(base.as_path());
    if let Some(refusal) = common::symlink_target_refusal(&lane, &full, raw) {
        return Err(refusal);
    }
    Ok(full)
}

/// Text over this many tokens goes into a prompt as its path: whole, it would fill much of the context window and be sent
/// again with every request, where the model needs only parts of it.
const INLINE_TEXT_MAX_TOKENS: u64 = 25_000;
/// A token holds at most four characters and a character at most four bytes, so a longer text is over the limit uncounted.
const TEXT_MAX_BYTES_PER_TOKEN: u64 = 16;

pub fn is_large_text(text: &str) -> bool {
    text.len() as u64 > INLINE_TEXT_MAX_TOKENS * TEXT_MAX_BYTES_PER_TOKEN || mixdog_js::token_estimate::estimate_tokens(text) > INLINE_TEXT_MAX_TOKENS
}

/// Whether a read of the small file at `path`, in no glance mode, tells the bytes its answer was made of
/// ([`mixdog_core_api::domain::tool::ToolOutput::read_files`]).
pub fn read_tells_bytes(path: &std::path::Path) -> bool {
    read::reads_whole(path)
}

/// A read locator that names a file without the executor's coordinate or glob expansion.
pub fn read_result_file(cwd: &std::path::Path, path: &str) -> Option<std::path::PathBuf> {
    let path = read::normalize_input_path(path);
    if common::has_glob_magic(&path) || read::has_line_coordinate(&path) {
        return None;
    }
    result_root(cwd, &path)
}

/// The actual base used by `list`, including its find mode and glob-shaped paths.
pub fn list_result_root(args: &mixdog_protocol::JsonValue) -> Option<String> {
    let raw = common::optional_path_arg(args, "path", |_| String::new()).ok()?.unwrap_or(".");
    let mode = common::arg_str(args, "mode");
    let glob_find = mode != Some("tree") && !common::arg_str(args, "name").is_some_and(|name| !name.is_empty()) && common::has_glob_magic(raw);
    if (mode == Some("find") || glob_find) && list::uses_relative_time(args) {
        return None;
    }
    if glob_find {
        return Some(common::extract_glob_base_directory(raw).0.unwrap_or_else(|| ".".to_owned()));
    }
    Some(raw.to_owned())
}
