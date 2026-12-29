pub mod calls;
pub mod lang;
pub mod outline;
pub mod resolve;
pub mod scan;
pub mod scan_lang;
pub mod serve_search;
mod serve_search_lifecycle;
pub mod serve_search_usn;
pub mod spans;
pub mod syntax;
pub mod tokens;

// A source file above this size is not indexed at all. The extraction walk,
// the `--files` path, the symbol search and the structural scan all apply the
// same cap, so a file is either in every mode's answer or in none of them.
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;

use std::path::{Path, PathBuf};

/// The one walker configuration every mode shares: standard ignore filters on, hidden files kept. A `.gitignore`
/// counts without a repository too. Inside one the walk keeps requiring it, because only then does `ignore` stop at
/// the checkout's top: rules above it (a home folder's `*`) are not the checkout's.
pub fn source_walk(root: &Path) -> ignore::WalkBuilder {
    let absolute = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
    let in_repository = absolute.ancestors().any(|dir| dir.join(".git").exists() || dir.join(".jj").exists());
    let mut walk = ignore::WalkBuilder::new(root);
    walk.standard_filters(true).hidden(false).require_git(in_repository);
    walk
}

/// Whether [`source_walk`] of `root` enters `dir`, a folder below it: only the folders on the way are listed.
pub fn walk_enters(root: &Path, dir: &Path) -> bool {
    let target = dir.to_path_buf();
    let mut walk = source_walk(root);
    walk.filter_entry(move |entry| target.starts_with(entry.path()));
    walk.build().flatten().any(|entry| entry.path() == dir && entry.file_type().is_some_and(|kind| kind.is_dir()))
}

/// Every file under `root` that `classify` assigns a language, in walk order,
/// with no stat yet, by [`source_walk`]; a walk error is fatal.
pub fn walk_classified_files<T>(root: &Path, classify: impl Fn(&Path) -> Option<T>) -> Result<Vec<(PathBuf, T)>, String> {
    let mut candidates = Vec::new();
    for entry in source_walk(root).build() {
        let dir_entry = entry.map_err(|err| format!("walk failed under {}: {err}", root.display()))?;
        if !dir_entry.file_type().map(|kind| kind.is_file()).unwrap_or(false) {
            continue;
        }
        let path = dir_entry.path();
        let Some(lang) = classify(path) else {
            continue;
        };
        candidates.push((path.to_path_buf(), lang));
    }
    Ok(candidates)
}

/// Every file under `root` that `classify` assigns a language, collected in parallel
/// with each entry's metadata (reading directory-entry metadata directly without a
/// second stat on Windows). Directories matching `skip_dir` (other than `root`) are
/// pruned during traversal. Uses the same walker configuration as [`walk_classified_files`].
pub fn walk_classified_files_with_meta<T: Send>(
    root: &Path,
    classify: impl Fn(&Path) -> Option<T> + Sync,
    skip_dir: impl Fn(&Path) -> bool + Sync,
) -> Result<Vec<(PathBuf, T, std::fs::Metadata)>, String> {
    walk_classified_files_and_dirs(root, classify, skip_dir).map(|(files, _)| files)
}

/// Like [`walk_classified_files_with_meta`], also returning every non-ignored directory
/// traversed under `root` (including `root` itself) so callers can incrementally verify
/// the directory tree on subsequent reconciles.
pub fn walk_classified_files_and_dirs<T: Send>(
    root: &Path,
    classify: impl Fn(&Path) -> Option<T> + Sync,
    skip_dir: impl Fn(&Path) -> bool + Sync,
) -> Result<(Vec<(PathBuf, T, std::fs::Metadata)>, Vec<PathBuf>), String> {
    use std::sync::Mutex;

    struct Flush<'a, T> {
        local_files: Vec<(PathBuf, T, std::fs::Metadata)>,
        local_dirs: Vec<PathBuf>,
        out_files: &'a Mutex<Vec<(PathBuf, T, std::fs::Metadata)>>,
        out_dirs: &'a Mutex<Vec<PathBuf>>,
    }

    impl<T> Drop for Flush<'_, T> {
        fn drop(&mut self) {
            if !self.local_files.is_empty() {
                self.out_files.lock().unwrap_or_else(std::sync::PoisonError::into_inner).append(&mut self.local_files);
            }
            if !self.local_dirs.is_empty() {
                self.out_dirs.lock().unwrap_or_else(std::sync::PoisonError::into_inner).append(&mut self.local_dirs);
            }
        }
    }

    let out_files: Mutex<Vec<(PathBuf, T, std::fs::Metadata)>> = Mutex::new(Vec::new());
    let out_dirs: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    let first_err: Mutex<Option<String>> = Mutex::new(None);
    source_walk(root).build_parallel().run(|| {
        let mut flush = Flush { local_files: Vec::new(), local_dirs: Vec::new(), out_files: &out_files, out_dirs: &out_dirs };
        let first_err = &first_err;
        let classify = &classify;
        let skip_dir = &skip_dir;
        Box::new(move |entry| match entry {
            Ok(dir_entry) => {
                if dir_entry.file_type().is_some_and(|kind| kind.is_dir()) {
                    if dir_entry.depth() > 0 && skip_dir(dir_entry.path()) {
                        return ignore::WalkState::Skip;
                    }
                    flush.local_dirs.push(dir_entry.path().to_path_buf());
                    return ignore::WalkState::Continue;
                }
                if dir_entry.file_type().is_some_and(|kind| kind.is_file()) {
                    let path = dir_entry.path();
                    if let Some(lang) = classify(path) {
                        if let Ok(meta) = dir_entry.metadata() {
                            flush.local_files.push((path.to_path_buf(), lang, meta));
                        }
                    }
                }
                ignore::WalkState::Continue
            }
            Err(err) => {
                let mut slot = first_err.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if slot.is_none() {
                    *slot = Some(format!("walk failed under {}: {err}", root.display()));
                }
                ignore::WalkState::Quit
            }
        })
    });
    if let Some(err) = first_err.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner) {
        return Err(err);
    }
    Ok((out_files.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner), out_dirs.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner)))
}

/// Write one JSON line per item. Every serialization and write failure is
/// fatal and names the failing `noun` and index: a dropped line would leave
/// the caller with a silently short list and exit code 0.
pub fn write_jsonl<T: serde::Serialize>(items: &[T], noun: &str, out: &mut impl std::io::Write) -> Result<(), String> {
    for (index, item) in items.iter().enumerate() {
        let line = serde_json::to_string(item).map_err(|err| format!("serialize failed for {noun} {index}: {err}"))?;
        writeln!(out, "{line}").map_err(|err| format!("stdout write failed for {noun} {index}: {err}"))?;
    }
    Ok(())
}
