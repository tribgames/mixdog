//! The warm check of a graph's inventory: the non-ignored directories and ignore files a full walk saw, read again by
//! parallel `read_dir` instead of walking the tree.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use mixdog_graph::MAX_FILE_BYTES;
use mixdog_graph::lang::{lang_for, lang_static};
use rayon::prelude::*;
use sha2::{Digest, Sha256};

use super::{Graph, rel_of, stamp_of};
use crate::code_graph::cache::is_cancelled;

type FileStamp = (u64, u64);
type IgnoreFileStamp = (PathBuf, Option<FileStamp>);
type PerDirScan = (Vec<PathBuf>, Vec<IgnoreFileStamp>, Option<[u8; 32]>);

const IGNORE_FILE_NAMES: [&str; 3] = [".gitignore", ".ignore", ".rgignore"];

fn ignored_names_digest(names: &mut [Vec<u8>]) -> Option<[u8; 32]> {
    if names.is_empty() {
        return None;
    }
    names.sort_unstable();
    let mut hasher = Sha256::new();
    hasher.update((names.len() as u64).to_le_bytes());
    for name in names.iter() {
        hasher.update((name.len() as u64).to_le_bytes());
        hasher.update(name);
    }
    Some(hasher.finalize().into())
}

/// `(abs_dir, rel_dir, ignored_digest)` for one non-ignored directory visited under `root`.
type DirDigestEntry = (PathBuf, String, Option<[u8; 32]>);

/// Snapshot of the non-ignored directory set and ignore files discovered by a full inventory walk,
/// allowing subsequent warm reconciles to verify the entire tree via parallel `read_dir` without
/// re-parsing `.gitignore` globs or allocating/sorting all file entries.
pub(in crate::code_graph) struct DirSnapshot {
    /// `(abs_dir, rel_dir, ignored_digest)` for every non-ignored directory visited under `root`
    /// (`""` for root). `ignored_digest` hashes the sorted basenames of classified regular files
    /// (`len <= MAX_FILE_BYTES`) directly inside the directory that were ignored during the walk,
    /// keeping snapshot memory O(visited dirs) regardless of ignored-file count.
    dirs: Box<[DirDigestEntry]>,
    /// All child directory paths (both visited and ignored/excluded) observed directly under `dirs`.
    known_subdirs: HashSet<PathBuf>,
    /// Ignore-rule files (`.gitignore`, `.ignore`, `.rgignore`, `.git/info/exclude`) and their `(size, mtime_ns)`.
    ignore_files: Box<[IgnoreFileStamp]>,
    /// Fast lookup set for ignore-file paths observed inside `dirs`.
    known_ignore_paths: HashSet<PathBuf>,
}

/// Result of synchronous `DirSnapshot::verify` on a warm reconcile.
pub(in crate::code_graph) enum FastVerify {
    /// Zero files added, removed, or stamp-changed; structure and ignore rules unchanged.
    Unchanged,
    /// Only existing indexed files changed `(size, mtime_ns)`; structure and ignore rules unchanged.
    Modified(Vec<String>),
    /// New/deleted file, new directory, ignore-file change, or read_dir failure: run full walk.
    FallbackFullWalk,
    /// Cooperative cancellation flag became true while verifying directories.
    Cancelled,
}

impl DirSnapshot {
    pub(super) fn build(root: &Path, visited_dirs: Vec<PathBuf>, indexed_rels: &HashSet<&str>, cancel: Option<&AtomicBool>) -> Option<Arc<Self>> {
        if is_cancelled(cancel) {
            return None;
        }
        let mut dirs: Vec<(PathBuf, String)> = Vec::with_capacity(visited_dirs.len());
        for dir in visited_dirs {
            let rel = if dir == root {
                String::new()
            } else {
                match rel_of(root, &dir) {
                    Some(r) => r,
                    None => continue,
                }
            };
            dirs.push((dir, rel));
        }
        dirs.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        dirs.dedup_by(|a, b| a.0 == b.0);

        let per_dir: Option<Vec<PerDirScan>> = dirs
            .par_iter()
            .map(|(dir_path, dir_rel)| {
                if is_cancelled(cancel) {
                    return None;
                }
                let rd = std::fs::read_dir(dir_path).ok()?;
                let mut subdirs = Vec::new();
                let mut ignores = Vec::new();
                let mut ignored_names: Vec<Vec<u8>> = Vec::new();
                for entry in rd {
                    if is_cancelled(cancel) {
                        return None;
                    }
                    let entry = entry.ok()?;
                    let ft = entry.file_type().ok()?;
                    if ft.is_symlink() {
                        continue;
                    }
                    let name = entry.file_name();
                    let name_str = name.to_string_lossy();
                    let path = entry.path();
                    if ft.is_dir() {
                        subdirs.push(path);
                        continue;
                    }
                    if !ft.is_file() {
                        continue;
                    }
                    if IGNORE_FILE_NAMES.contains(&&*name_str) {
                        let stamp = entry.metadata().ok().and_then(|m| stamp_of(&m));
                        ignores.push((path, stamp));
                        continue;
                    }
                    if Path::new(&name).extension().and_then(|s| s.to_str()).and_then(lang_for).is_none() {
                        continue;
                    }
                    let Ok(meta) = entry.metadata() else { continue };
                    if meta.len() > MAX_FILE_BYTES {
                        continue;
                    }
                    let rel = if dir_rel.is_empty() { name_str.into_owned() } else { format!("{dir_rel}/{name_str}") };
                    if !indexed_rels.contains(rel.as_str()) {
                        ignored_names.push(name.as_encoded_bytes().to_vec());
                    }
                }
                Some((subdirs, ignores, ignored_names_digest(&mut ignored_names)))
            })
            .collect();

        let per_dir = per_dir?;
        if is_cancelled(cancel) {
            return None;
        }
        let mut known_subdirs = HashSet::new();
        let mut ignore_map: HashMap<PathBuf, Option<(u64, u64)>> = HashMap::new();
        let mut dir_entries: Vec<(PathBuf, String, Option<[u8; 32]>)> = Vec::with_capacity(dirs.len());
        for ((dir_path, dir_rel), (subdirs, ignores, ignored_digest)) in dirs.into_iter().zip(per_dir) {
            known_subdirs.extend(subdirs);
            for (p, st) in ignores {
                ignore_map.insert(p, st);
            }
            dir_entries.push((dir_path, dir_rel, ignored_digest));
        }
        for ancestor in root.ancestors() {
            if is_cancelled(cancel) {
                return None;
            }
            for name in IGNORE_FILE_NAMES {
                let p = ancestor.join(name);
                ignore_map.entry(p.clone()).or_insert_with(|| std::fs::metadata(&p).ok().and_then(|m| stamp_of(&m)));
            }
            let exclude = ancestor.join(".git").join("info").join("exclude");
            ignore_map.entry(exclude.clone()).or_insert_with(|| std::fs::metadata(&exclude).ok().and_then(|m| stamp_of(&m)));
        }
        let mut ignore_files: Vec<(PathBuf, Option<(u64, u64)>)> = ignore_map.into_iter().collect();
        ignore_files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let known_ignore_paths: HashSet<PathBuf> = ignore_files.iter().map(|(p, _)| p.clone()).collect();
        Some(Arc::new(Self { dirs: dir_entries.into_boxed_slice(), known_subdirs, ignore_files: ignore_files.into_boxed_slice(), known_ignore_paths }))
    }

    pub(super) fn verify(&self, base: &Graph, cancel: Option<&AtomicBool>) -> FastVerify {
        for (path, prev_stamp) in self.ignore_files.iter() {
            if is_cancelled(cancel) {
                return FastVerify::Cancelled;
            }
            let now = std::fs::metadata(path).ok().and_then(|m| stamp_of(&m));
            if now != *prev_stamp {
                return FastVerify::FallbackFullWalk;
            }
        }
        let fallback = AtomicBool::new(false);
        let seen_indexed = AtomicUsize::new(0);
        let modified: Mutex<Vec<String>> = Mutex::new(Vec::new());

        self.dirs.par_iter().for_each(|(dir_path, dir_rel, expected_ignored)| {
            if fallback.load(Ordering::Relaxed) || is_cancelled(cancel) {
                return;
            }
            let Ok(rd) = std::fs::read_dir(dir_path) else {
                fallback.store(true, Ordering::Relaxed);
                return;
            };
            let mut local_seen = 0usize;
            let mut local_mod: Vec<String> = Vec::new();
            let mut local_ignored: Vec<Vec<u8>> = Vec::new();
            for entry in rd {
                if is_cancelled(cancel) {
                    return;
                }
                let Ok(entry) = entry else {
                    fallback.store(true, Ordering::Relaxed);
                    return;
                };
                let Ok(ft) = entry.file_type() else {
                    fallback.store(true, Ordering::Relaxed);
                    return;
                };
                if ft.is_symlink() {
                    continue;
                }
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if ft.is_dir() {
                    if !self.known_subdirs.contains(&entry.path()) {
                        fallback.store(true, Ordering::Relaxed);
                        return;
                    }
                    continue;
                }
                if !ft.is_file() {
                    continue;
                }
                if IGNORE_FILE_NAMES.contains(&&*name_str) {
                    if !self.known_ignore_paths.contains(&entry.path()) {
                        fallback.store(true, Ordering::Relaxed);
                        return;
                    }
                    continue;
                }
                let Some(lang) = Path::new(&name).extension().and_then(|s| s.to_str()).and_then(lang_for) else {
                    continue;
                };
                let Ok(meta) = entry.metadata() else {
                    fallback.store(true, Ordering::Relaxed);
                    return;
                };
                let rel = if dir_rel.is_empty() { name_str.into_owned() } else { format!("{dir_rel}/{name_str}") };
                if let Some(node) = base.node(&rel) {
                    if meta.len() > MAX_FILE_BYTES {
                        fallback.store(true, Ordering::Relaxed);
                        return;
                    }
                    local_seen += 1;
                    if stamp_of(&meta) != node.fingerprint || node.lang != lang_static(lang) {
                        local_mod.push(rel);
                    }
                } else if meta.len() <= MAX_FILE_BYTES {
                    if expected_ignored.is_none() {
                        fallback.store(true, Ordering::Relaxed);
                        return;
                    }
                    local_ignored.push(name.as_encoded_bytes().to_vec());
                }
            }
            if ignored_names_digest(&mut local_ignored) != *expected_ignored {
                fallback.store(true, Ordering::Relaxed);
                return;
            }
            seen_indexed.fetch_add(local_seen, Ordering::Relaxed);
            if !local_mod.is_empty() {
                modified.lock().unwrap_or_else(std::sync::PoisonError::into_inner).extend(local_mod);
            }
        });

        if is_cancelled(cancel) {
            return FastVerify::Cancelled;
        }
        if fallback.load(Ordering::Relaxed) || seen_indexed.load(Ordering::Relaxed) != base.nodes.len() {
            return FastVerify::FallbackFullWalk;
        }
        let mut modified = modified.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
        if modified.is_empty() {
            FastVerify::Unchanged
        } else {
            modified.sort_unstable();
            FastVerify::Modified(modified)
        }
    }

    pub(super) fn heap_bytes(&self) -> u64 {
        let dirs: u64 =
            self.dirs.iter().map(|(p, r, _)| (std::mem::size_of::<(PathBuf, String, Option<[u8; 32]>)>() + p.as_os_str().len() + r.len()) as u64).sum();
        let subdirs: u64 = self.known_subdirs.iter().map(|p| (24 + p.as_os_str().len()) as u64).sum();
        let ignores: u64 = self.ignore_files.iter().map(|(p, _)| (48 + p.as_os_str().len()) as u64).sum();
        dirs + subdirs + ignores
    }
}
