//! Replaying a record's patches: the `git apply` that undoes (reverse) or reapplies (forward) a
//! turn's own writes, all-or-nothing (Node `turn-changes.mjs`, `applyTurnChangeFiles`).

use mixdog_core_api::turn_review::ReviewError;
use mixdog_protocol::TurnReviewErrorCode;
use serde_json::Value;

use super::nodepath;
use super::patch::Section;
use super::patch::change_patch_buffer;
use super::patch::change_path_key;
use super::patch::clean;
use super::patch::obj_str;
use super::patch::safe_change_path;
use super::patch::split_patch_sections;
use super::ports::APPLY_TIMEOUT;
use super::ports::GitOptions;
use super::ports::ReviewDisk;
use super::ports::ReviewGit;
use super::review_diff::Obj;

/// The scope of a replay: the directory the patches were taken against and how they were taken.
pub struct ReplayRoot<'a> {
    pub root: &'a str,
    pub kind: &'a str,
    pub counts: &'a str,
}

/// The object format (`sha1`/`sha256`) `git apply` hashes blobs with in `root`: the repository's
/// own, or sha1 outside any repository.
pub async fn repository_object_format(git: &dyn ReviewGit, root: &str) -> &'static str {
    let args = vec!["rev-parse".to_owned(), "--show-object-format".to_owned()];
    match git.run_with(root, &args, Vec::new(), &GitOptions::timeout(APPLY_TIMEOUT)).await {
        Ok(result) if result.code == 0 && clean(&String::from_utf8_lossy(&result.stdout)) == "sha256" => "sha256",
        _ => "sha1",
    }
}

fn mismatch(path: &str) -> ReviewError {
    ReviewError::coded_path(TurnReviewErrorCode::InvalidPatch, path, format!("{path} has a recorded patch for a different path"))
}

/// Every path a stored patch touches must be exactly the recorded file's. Several sections are the
/// file's own segments in write order: each starts where the one before ended (a foreign edit in
/// between stays out of both), from the recorded old path to its current one.
pub(super) fn assert_patch_matches_file(file: &Obj, buffer: &[u8]) -> Result<Vec<Section>, ReviewError> {
    let path = obj_str(file, "path");
    let sections = split_patch_sections(buffer);
    if sections.is_empty() {
        return Err(ReviewError::coded_path(TurnReviewErrorCode::InvalidPatch, path, format!("{path} has a malformed recorded patch")));
    }
    let old_path = obj_str(file, "oldPath");
    if sections.len() > 1 {
        let mut at: String = if old_path.is_empty() { path.to_owned() } else { old_path.to_owned() };
        for section in &sections {
            for side in [&section.old_path, &section.new_path].into_iter().flatten() {
                if safe_change_path(side).is_none() {
                    return Err(mismatch(path));
                }
            }
            let start = section.old_path.as_ref().or(section.new_path.as_ref());
            if start.map(String::as_str) != Some(at.as_str()) {
                return Err(mismatch(path));
            }
            at = section.new_path.clone().or_else(|| section.old_path.clone()).unwrap_or_default();
        }
        if at != path {
            return Err(mismatch(path));
        }
        return Ok(sections);
    }
    let section = &sections[0];
    let status = obj_str(file, "status");
    let expected_old = if status == "A" { None } else { Some(if old_path.is_empty() { path } else { old_path }) };
    let expected_new = if status == "D" { None } else { Some(path) };
    for (actual, expected) in [(section.old_path.as_deref(), expected_old), (section.new_path.as_deref(), expected_new)] {
        let ok = match expected {
            None => actual.is_none(),
            Some(expected) => actual == Some(expected) && safe_change_path(actual.unwrap_or("")).is_some(),
        };
        if !ok {
            return Err(mismatch(path));
        }
    }
    Ok(sections)
}

/// The recorded root must still be the directory (and, for a Git record, the repository top level)
/// the patches were taken against.
async fn assert_recorded_root(disk: &dyn ReviewDisk, git: &dyn ReviewGit, record: &ReplayRoot<'_>) -> Result<String, ReviewError> {
    let root = clean(record.root);
    if root.is_empty() || !nodepath::is_absolute_host(root) {
        return Err(ReviewError::coded(TurnReviewErrorCode::RootUnavailable, "turn changes have no recorded root"));
    }
    if !disk.is_dir(std::path::Path::new(root)).await {
        return Err(ReviewError::coded(TurnReviewErrorCode::RootUnavailable, format!("recorded root {root} is unavailable")));
    }
    if record.kind != "git" {
        return Ok(root.to_owned());
    }
    let args = vec!["rev-parse".to_owned(), "--show-toplevel".to_owned()];
    let result =
        git.run_with(root, &args, Vec::new(), &GitOptions::timeout(APPLY_TIMEOUT)).await.map_err(|e| ReviewError::coded(TurnReviewErrorCode::NotARepo, e))?;
    let top = clean(&String::from_utf8_lossy(&result.stdout)).to_owned();
    if result.code != 0 || top.is_empty() || change_path_key(&nodepath::resolve_host(&[&top])) != change_path_key(&nodepath::resolve_host(&[root])) {
        return Err(ReviewError::coded(TurnReviewErrorCode::NotARepo, format!("recorded root {root} is no longer the repository top level")));
    }
    Ok(root.to_owned())
}

struct PreparedReplay<'a> {
    file: &'a Obj,
    buffer: Vec<u8>,
    sections: Vec<Section>,
}

/// Validate every target file's recorded patch buffer and section headers once before verification
/// and `git apply`.
fn prepare_replay_files<'a>(files: &'a [Obj]) -> Result<Vec<PreparedReplay<'a>>, ReviewError> {
    let mut out = Vec::with_capacity(files.len());
    for file in files {
        let path = obj_str(file, "path");
        let old = obj_str(file, "oldPath");
        if safe_change_path(path).is_none() || (!old.is_empty() && safe_change_path(old).is_none()) {
            return Err(ReviewError::coded_path(TurnReviewErrorCode::InvalidPatch, path, format!("{path} is not a safe recorded path")));
        }
        let buffer = match change_patch_buffer(file) {
            Some(b) if !b.is_empty() => b,
            _ => return Err(ReviewError::coded_path(TurnReviewErrorCode::PatchUnavailable, path, format!("{path} has no recorded patch"))),
        };
        let sections = assert_patch_matches_file(file, &buffer)?;
        out.push(PreparedReplay { file, buffer, sections });
    }
    Ok(out)
}

/// Whether a target path expected to be absent is legitimately occupied right now because another
/// entry in the same replay removes it (a file swap/rename chain) or removes files inside it (a
/// directory replacing a file, e.g. `D a` + `A a/b`, where `git apply` removes the empty directory
/// before recreating `a` and refuses atomically if any unremoved file remains inside).
async fn cleared_by_replay(disk: &dyn ReviewDisk, root: &str, target: &str, current: &super::ports::CurrentFile, removed_keys: &[String]) -> bool {
    let key = change_path_key(target);
    if removed_keys.iter().any(|r| r == &key) {
        if matches!(current, super::ports::CurrentFile::Present { .. }) {
            return true;
        }
        if !super::disk::is_outside_path(target) {
            let abs = nodepath::resolve_host(&[root, target]);
            if disk.lstat(std::path::Path::new(&abs)).await.ok().flatten().is_some_and(|st| st.is_file || st.is_symlink) {
                return true;
            }
        }
    }
    let prefix = format!("{key}/");
    if !removed_keys.iter().any(|r| r.starts_with(&prefix)) || super::disk::is_outside_path(target) {
        return false;
    }
    let abs = nodepath::resolve_host(&[root, target]);
    let abs_path = std::path::Path::new(&abs);
    disk.is_dir(abs_path).await && disk.lstat(abs_path).await.ok().flatten().is_some_and(|st| !st.is_symlink && !st.is_file)
}

async fn path_exists_on_disk(disk: &dyn ReviewDisk, root: &str, target: &str, current: &super::ports::CurrentFile) -> bool {
    if !matches!(current, super::ports::CurrentFile::Absent) {
        return true;
    }
    if super::disk::is_outside_path(target) {
        return false;
    }
    let abs = nodepath::resolve_host(&[root, target]);
    disk.lstat(std::path::Path::new(&abs)).await.ok().flatten().is_some()
}

/// Reads each file's state against its recorded fingerprints before `git apply`: a file that is missing, or
/// already there where the patch creates one, is refused here by what the record says, not by git's wording.
/// A file whose content differs from the record is left to git, which applies a hunk only where its own lines
/// still stand (a later turn, or the user, may have changed the file elsewhere); the paths are returned so a
/// failure there is named for what it is.
async fn verify_replay_fingerprints(disk: &dyn ReviewDisk, root: &str, prepared: &[PreparedReplay<'_>], reverse: bool) -> Result<Vec<String>, ReviewError> {
    let mut removed_keys = Vec::new();
    for entry in prepared {
        let file = entry.file;
        let path = obj_str(file, "path");
        let old_path = obj_str(file, "oldPath");
        let status = obj_str(file, "status");
        let is_rename = status == "R" && !old_path.is_empty() && change_path_key(old_path) != change_path_key(path);
        if reverse {
            if status == "A" || is_rename {
                removed_keys.push(change_path_key(path));
            }
        } else if status == "D" {
            removed_keys.push(change_path_key(path));
        } else if is_rename {
            removed_keys.push(change_path_key(old_path));
        }
    }

    let mut changed = Vec::new();
    let verb = if reverse { "undo" } else { "reapply" };
    for entry in prepared {
        let file = entry.file;
        let path = obj_str(file, "path");
        let old_path = obj_str(file, "oldPath");
        let is_rename = obj_str(file, "status") == "R" && !old_path.is_empty() && change_path_key(old_path) != change_path_key(path);
        let (check_path, dest_path, state_key, sha_key, size_key) = if reverse {
            (path, is_rename.then_some(old_path), "endState", "endSha256", "endSize")
        } else {
            let src = if is_rename { old_path } else { path };
            (src, is_rename.then_some(path), "startState", "startSha256", "startSize")
        };

        if let Some(dest) = dest_path {
            let cur = disk.current_file(root, dest).await;
            if path_exists_on_disk(disk, root, dest, &cur).await && !cleared_by_replay(disk, root, dest, &cur, &removed_keys).await {
                return Err(ReviewError::coded_path(
                    TurnReviewErrorCode::FileAlreadyExists,
                    dest,
                    format!("{verb} failed; the worktree was not changed: {dest} already exists"),
                ));
            }
        }

        let Some(expected_state) = file.get(state_key).and_then(Value::as_str) else {
            continue;
        };
        match expected_state {
            "absent" => {
                let cur = disk.current_file(root, check_path).await;
                if path_exists_on_disk(disk, root, check_path, &cur).await && !cleared_by_replay(disk, root, check_path, &cur, &removed_keys).await {
                    return Err(ReviewError::coded_path(
                        TurnReviewErrorCode::FileAlreadyExists,
                        check_path,
                        format!("{verb} failed; the worktree was not changed: {check_path} already exists"),
                    ));
                }
            }
            "symlink" => match disk.current_symlink(root, check_path).await {
                super::ports::CurrentSymlink::Absent => {
                    return Err(ReviewError::coded_path(
                        TurnReviewErrorCode::FileMissing,
                        check_path,
                        format!("{verb} failed; the worktree was not changed: {check_path} does not exist"),
                    ));
                }
                super::ports::CurrentSymlink::Unsafe => {
                    return Err(ReviewError::coded_path(
                        TurnReviewErrorCode::Conflict,
                        check_path,
                        format!("{verb} failed; the worktree was not changed: {check_path} is not a safe symlink"),
                    ));
                }
                super::ports::CurrentSymlink::Present { target } => {
                    let expected_size = file.get(size_key).and_then(Value::as_u64);
                    let expected_sha = file.get(sha_key).and_then(Value::as_str).filter(|s| !s.is_empty());
                    let size_ok = expected_size.is_none_or(|exp| target.len() as u64 == exp);
                    let sha_ok = expected_sha.is_none_or(|exp| super::patch::content_sha256_hex(&target) == exp);
                    if size_ok && sha_ok {
                        continue;
                    }
                    changed.push(check_path.to_owned());
                }
            },
            "present" => match disk.current_file(root, check_path).await {
                super::ports::CurrentFile::Absent => {
                    return Err(ReviewError::coded_path(
                        TurnReviewErrorCode::FileMissing,
                        check_path,
                        format!("{verb} failed; the worktree was not changed: {check_path} does not exist"),
                    ));
                }
                super::ports::CurrentFile::Unsafe => {
                    return Err(ReviewError::coded_path(
                        TurnReviewErrorCode::Conflict,
                        check_path,
                        format!("{verb} failed; the worktree was not changed: {check_path} is not a safe regular file"),
                    ));
                }
                super::ports::CurrentFile::Present { file: abs, size, .. } => {
                    let expected_size = file.get(size_key).and_then(Value::as_u64);
                    let expected_sha = file.get(sha_key).and_then(Value::as_str).filter(|s| !s.is_empty());
                    let direct_matches = {
                        let size_ok = expected_size.is_none_or(|exp| size == exp);
                        if !size_ok {
                            false
                        } else if let Some(exp_sha) = expected_sha {
                            disk.file_digest(&abs, size.max(1)).await.as_deref() == Some(exp_sha)
                        } else {
                            true
                        }
                    };
                    if direct_matches {
                        continue;
                    }
                    changed.push(check_path.to_owned());
                }
            },
            _ => {}
        }
    }
    Ok(changed)
}

/// Extract a file path from `git apply` diagnostics like `error: path/to/file: ...` when present.
fn extract_git_apply_path(detail: &str, files: &[Obj]) -> Option<String> {
    if files.len() == 1 {
        let p = obj_str(&files[0], "path");
        if !p.is_empty() {
            return Some(p.to_owned());
        }
    }
    for line in detail.lines() {
        let Some(rest) = line.trim().strip_prefix("error:") else {
            continue;
        };
        let rest = rest.trim();
        let candidate = rest.strip_prefix("patch failed:").map(str::trim).unwrap_or(rest);
        let candidate = candidate.split(':').next().unwrap_or("").trim();
        if !candidate.is_empty() && files.iter().any(|f| obj_str(f, "path") == candidate || obj_str(f, "oldPath") == candidate) {
            return Some(candidate.to_owned());
        }
    }
    None
}

/// Apply (forward) or reverse-apply the given record files atomically in the recorded root: git
/// checks every hunk of every file before it writes any, so a conflict leaves the worktree
/// untouched. No `--reject`, no `--unsafe-paths`.
pub async fn apply_turn_change_files(
    disk: &dyn ReviewDisk,
    git: &dyn ReviewGit,
    record: &ReplayRoot<'_>,
    files: &[Obj],
    reverse: bool,
) -> Result<(String, Vec<String>), ReviewError> {
    let root = assert_recorded_root(disk, git, record).await?;
    let prepared = prepare_replay_files(files)?;
    let input = patch_input(&prepared, reverse);
    let changed = verify_replay_fingerprints(disk, &root, &prepared, reverse).await?;
    // An older Git record (worktree diff) replays with the repository's own line-ending
    // conversion, the semantics the shadow snapshot hashed with. A record of the session's own tool
    // bytes (`counts: 'own'`, any kind) holds raw bytes, so nothing may convert them.
    let raw_bytes = record.kind != "git" || record.counts == "own";
    let mut args: Vec<String> = Vec::new();
    if raw_bytes {
        args.extend(["-c", "core.autocrlf=false", "-c", "core.eol=lf"].map(String::from));
    }
    args.extend(["-c", "core.quotepath=false", "apply"].map(String::from));
    if reverse {
        args.push("-R".into());
    }
    args.extend(["--whitespace=nowarn", "-"].map(String::from));
    let mut git_opts = GitOptions::timeout(APPLY_TIMEOUT);
    // Force the C locale so `extract_git_apply_path` sees deterministic `error:` prefixes
    // regardless of the host system's configured language.
    git_opts.extra_env = vec![
        ("LC_ALL".to_owned(), "C".to_owned()),
        ("LC_MESSAGES".to_owned(), "C".to_owned()),
        ("LANG".to_owned(), "C".to_owned()),
        ("LANGUAGE".to_owned(), "C".to_owned()),
    ];
    let result = git.run_with(&root, &args, input, &git_opts).await.map_err(|e| ReviewError::coded(TurnReviewErrorCode::Conflict, e))?;
    if result.code != 0 {
        let stderr = String::from_utf8_lossy(&result.stderr).into_owned();
        let stdout = String::from_utf8_lossy(&result.stdout).into_owned();
        let detail = if !clean(&stderr).is_empty() {
            clean(&stderr).to_owned()
        } else if !clean(&stdout).is_empty() {
            clean(&stdout).to_owned()
        } else {
            format!("exit {}", result.code)
        };
        let msg = format!("{} failed; the worktree was not changed: {detail}", if reverse { "undo" } else { "reapply" });
        let path = extract_git_apply_path(&detail, files);
        // Git refused a file whose content no longer matches the record: it changed after the turn.
        let code = match &path {
            Some(path) if changed.iter().any(|c| c == path) => TurnReviewErrorCode::ChangedAfterTurn,
            None if !changed.is_empty() => TurnReviewErrorCode::ChangedAfterTurn,
            _ => TurnReviewErrorCode::Conflict,
        };
        return Err(match path {
            Some(path) => ReviewError::coded_path(code, path, msg),
            None => ReviewError::coded(code, msg),
        });
    }
    Ok((root, changed))
}

/// Reverses an entry's sections for `git apply -R` while keeping paired `(delete, add)`
/// type-change sections for the same path in `(delete, add)` order (git reverses them internally).
fn reverse_sections_preserving_type_changes(sections: &[Section]) -> Vec<&Section> {
    let mut units: Vec<Vec<&Section>> = Vec::with_capacity(sections.len());
    let mut i = 0;
    while i < sections.len() {
        if i + 1 < sections.len()
            && sections[i].old_path.is_some()
            && sections[i].new_path.is_none()
            && sections[i + 1].old_path.is_none()
            && sections[i + 1].new_path == sections[i].old_path
        {
            units.push(vec![&sections[i], &sections[i + 1]]);
            i += 2;
        } else {
            units.push(vec![&sections[i]]);
            i += 1;
        }
    }
    units.into_iter().rev().flatten().collect()
}

/// The patch sections of every file, concatenated in the order `git apply` takes them.
/// Removals precede creations in the replay direction so file↔folder replacements (`D a` + `A a/b`)
/// clear the path before recreating it.
fn patch_input(prepared: &[PreparedReplay<'_>], reverse: bool) -> Vec<u8> {
    let mut order: Vec<usize> = (0..prepared.len()).collect();
    if reverse {
        order.reverse();
        order.sort_by_key(|&i| match obj_str(prepared[i].file, "status") {
            "A" => 0u8,
            "D" => 2u8,
            _ => 1u8,
        });
    } else {
        order.sort_by_key(|&i| match obj_str(prepared[i].file, "status") {
            "D" => 0u8,
            "A" => 2u8,
            _ => 1u8,
        });
    }
    let mut input: Vec<u8> = Vec::new();
    for idx in order {
        let entry = &prepared[idx];
        // `git apply` takes a file's sections in input order, each on the result of the one before:
        // oldest first forward, newest first for an Undo (preserving paired type-change order).
        let ordered: Vec<&Section> = if reverse { reverse_sections_preserving_type_changes(&entry.sections) } else { entry.sections.iter().collect() };
        for section in ordered {
            let patch = &entry.buffer[section.start..section.end];
            input.extend_from_slice(patch);
            if patch.last() != Some(&0x0a) {
                input.push(b'\n');
            }
        }
    }
    input
}

/// The `record.files` of a record as owned objects.
pub fn record_files(record: &Obj) -> Vec<Obj> {
    record.get("files").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_object().cloned()).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use serde_json::json;

    use super::*;
    use crate::turn_review::disk::LaneDisk;
    use crate::turn_review::ports::GitRun;
    use crate::turn_review::ports::ReviewGit;

    struct CaptureLocaleGit {
        seen_envs: Mutex<Vec<Vec<(String, String)>>>,
        apply_stderr: Vec<u8>,
    }

    #[async_trait]
    impl ReviewGit for CaptureLocaleGit {
        async fn run_with(&self, _cwd: &str, args: &[String], _input: Vec<u8>, options: &GitOptions) -> Result<GitRun, String> {
            if args.first().map(String::as_str) == Some("rev-parse") {
                return Ok(GitRun { code: 0, stdout: b"true\n".to_vec(), stderr: Vec::new() });
            }
            self.seen_envs.lock().unwrap().push(options.extra_env.clone());
            Ok(GitRun { code: 1, stdout: Vec::new(), stderr: self.apply_stderr.clone() })
        }
    }

    #[tokio::test]
    async fn apply_turn_change_files_forces_c_locale_for_git_apply() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        let disk = LaneDisk::new(mixdog_rt::testing::tokens());
        let git = CaptureLocaleGit {
            seen_envs: Mutex::new(Vec::new()),
            apply_stderr: b"error: patch failed: src/a.rs:1\nerror: src/a.rs: patch does not apply\n".to_vec(),
        };
        let patch = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-old\n+new\n";
        let file = json!({
            "path": "src/a.rs",
            "status": "M",
            "patch": patch,
            "revertable": true,
        })
        .as_object()
        .unwrap()
        .clone();
        let replay = ReplayRoot { root: &root, kind: "tracked", counts: "own" };

        let err = apply_turn_change_files(&disk, &git, &replay, &[file], true).await.unwrap_err();
        assert_eq!(err.code, Some(TurnReviewErrorCode::Conflict));
        assert_eq!(err.path.as_deref(), Some("src/a.rs"));

        let envs = git.seen_envs.lock().unwrap();
        assert_eq!(envs.len(), 1);
        for key in ["LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"] {
            assert!(envs[0].iter().any(|(k, v)| k == key && v == "C"), "git apply must set {key}=C, got {:?}", envs[0]);
        }
    }

    /// Defect 7: a leading non-`error:` line in git apply stderr must not stop path extraction.
    #[test]
    fn extract_git_apply_path_scans_past_non_error_lines() {
        let files = vec![json!({ "path": "src/a.rs" }).as_object().unwrap().clone(), json!({ "path": "src/b.rs" }).as_object().unwrap().clone()];
        let stderr = "warning: trailing whitespace.\nerror: patch failed: src/b.rs:1\nerror: src/b.rs: patch does not apply\n";
        assert_eq!(extract_git_apply_path(stderr, &files).as_deref(), Some("src/b.rs"));
    }

    /// Defect 9: FileMissing / FileAlreadyExists / ChangedAfterTurn must be derived from recorded
    /// start/end fingerprints rather than substrings of git stderr; remaining git failures map to Conflict.
    #[tokio::test]
    async fn apply_turn_change_files_classifies_from_fingerprints_not_git_stderr() {
        use crate::turn_review::undo_to_point::manifest::sha256_hex;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        let disk = LaneDisk::new(mixdog_rt::testing::tokens());
        let opaque_git = CaptureLocaleGit { seen_envs: Mutex::new(Vec::new()), apply_stderr: b"opaque localized failure\n".to_vec() };
        let replay = ReplayRoot { root: &root, kind: "tracked", counts: "own" };
        let patch = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-old\n+new\n";

        // 1. Missing file when end fingerprint expects Present -> FileMissing (even with opaque stderr).
        let file_present_end = json!({
            "path": "src/a.rs",
            "status": "M",
            "patch": patch,
            "revertable": true,
            "startState": "present",
            "startSha256": sha256_hex(b"old\n"),
            "startSize": 4,
            "endState": "present",
            "endSha256": sha256_hex(b"new\n"),
            "endSize": 4,
        })
        .as_object()
        .unwrap()
        .clone();
        let err = apply_turn_change_files(&disk, &opaque_git, &replay, std::slice::from_ref(&file_present_end), true).await.unwrap_err();
        assert_eq!(err.code, Some(TurnReviewErrorCode::FileMissing), "missing file must classify as FileMissing: {err:?}");
        assert_eq!(err.path.as_deref(), Some("src/a.rs"));

        // 2. Modified file on disk when end fingerprint expects "new\n" -> ChangedAfterTurn (despite opaque stderr).
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/a.rs"), b"other\n").unwrap();
        let err = apply_turn_change_files(&disk, &opaque_git, &replay, std::slice::from_ref(&file_present_end), true).await.unwrap_err();
        assert_eq!(err.code, Some(TurnReviewErrorCode::ChangedAfterTurn), "modified file must classify as ChangedAfterTurn: {err:?}");
        assert_eq!(err.path.as_deref(), Some("src/a.rs"));

        // 3. Matching fingerprint on disk, git still fails -> Conflict (never substring-guessed).
        std::fs::write(dir.path().join("src/a.rs"), b"new\n").unwrap();
        let git_english_conflict = CaptureLocaleGit {
            seen_envs: Mutex::new(Vec::new()),
            apply_stderr: b"error: patch failed: src/a.rs:1\nerror: src/a.rs: patch does not apply\n".to_vec(),
        };
        let err = apply_turn_change_files(&disk, &git_english_conflict, &replay, std::slice::from_ref(&file_present_end), true).await.unwrap_err();
        assert_eq!(err.code, Some(TurnReviewErrorCode::Conflict), "remaining git failure must classify as Conflict: {err:?}");

        // 4. Deleted file already recreated on disk -> FileAlreadyExists.
        let del_patch = "diff --git a/src/del.rs b/src/del.rs\ndeleted file mode 100644\n--- a/src/del.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-old\n";
        std::fs::write(dir.path().join("src/del.rs"), b"recreated\n").unwrap();
        let file_deleted_end = json!({
            "path": "src/del.rs",
            "status": "D",
            "patch": del_patch,
            "revertable": true,
            "startState": "present",
            "startSha256": sha256_hex(b"old\n"),
            "startSize": 4,
            "endState": "absent",
        })
        .as_object()
        .unwrap()
        .clone();
        let err = apply_turn_change_files(&disk, &opaque_git, &replay, &[file_deleted_end], true).await.unwrap_err();
        assert_eq!(err.code, Some(TurnReviewErrorCode::FileAlreadyExists), "recreated deleted file must classify as FileAlreadyExists: {err:?}");
        assert_eq!(err.path.as_deref(), Some("src/del.rs"));
    }

    struct RecordingOkGit {
        apply_calls: Mutex<usize>,
    }

    #[async_trait]
    impl ReviewGit for RecordingOkGit {
        async fn run_with(&self, _cwd: &str, args: &[String], _input: Vec<u8>, _options: &GitOptions) -> Result<GitRun, String> {
            if args.first().map(String::as_str) == Some("rev-parse") {
                return Ok(GitRun { code: 0, stdout: b"true\n".to_vec(), stderr: Vec::new() });
            }
            *self.apply_calls.lock().unwrap() += 1;
            Ok(GitRun { code: 0, stdout: Vec::new(), stderr: Vec::new() })
        }
    }

    /// Defect caught: a file whose content differs from the record was refused before git saw it, so a card's
    /// Undo failed once a later turn (or the user) had edited the same file elsewhere, and Reapply failed for a
    /// file with a foreign edit between the agent's steps. Git decides: its hunks apply only where their own
    /// lines still stand, and its refusal of such a file is named `ChangedAfterTurn`.
    #[tokio::test]
    async fn a_file_changed_elsewhere_is_left_to_git_and_its_refusal_is_changed_after_turn() {
        use crate::turn_review::undo_to_point::manifest::sha256_hex;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        let disk = LaneDisk::new(mixdog_rt::testing::tokens());
        let replay = ReplayRoot { root: &root, kind: "tracked", counts: "own" };
        std::fs::create_dir_all(dir.path().join("src")).unwrap();

        let start = b"a1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nx1\n";
        let after_step1 = b"a2\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nx1\n";
        let before_step2 = b"a2\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nx2\n";
        let end = b"a3\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nx2\n";
        let start_plus_foreign = b"a1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nx2\n";
        let user_edited_after_undo = b"a1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nx3\n";
        let user_edited_after_turn = b"a3\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nx3\n";

        let patch = concat!(
            "diff --git a/src/multi.rs b/src/multi.rs\n",
            "--- a/src/multi.rs\n",
            "+++ b/src/multi.rs\n",
            "@@ -1,4 +1,4 @@\n",
            "-a1\n",
            "+a2\n",
            " l2\n",
            " l3\n",
            " l4\n",
            "diff --git a/src/multi.rs b/src/multi.rs\n",
            "--- a/src/multi.rs\n",
            "+++ b/src/multi.rs\n",
            "@@ -1,4 +1,4 @@\n",
            "-a2\n",
            "+a3\n",
            " l2\n",
            " l3\n",
            " l4\n",
        );

        let file = json!({
            "path": "src/multi.rs",
            "status": "M",
            "patch": patch,
            "revertable": true,
            "startState": "present",
            "startSha256": sha256_hex(start),
            "startSize": start.len(),
            "endState": "present",
            "endSha256": sha256_hex(end),
            "endSize": end.len(),
            "stepFingerprints": [
                {
                    "startState": "present",
                    "startSha256": sha256_hex(start),
                    "startSize": start.len(),
                    "endState": "present",
                    "endSha256": sha256_hex(after_step1),
                    "endSize": after_step1.len(),
                },
                {
                    "startState": "present",
                    "startSha256": sha256_hex(before_step2),
                    "startSize": before_step2.len(),
                    "endState": "present",
                    "endSha256": sha256_hex(end),
                    "endSize": end.len(),
                }
            ]
        })
        .as_object()
        .unwrap()
        .clone();

        // 1. Reapply / rollback (`reverse = false`) on `start + foreign edit` must pass verification.
        let git = RecordingOkGit { apply_calls: Mutex::new(0) };
        std::fs::write(dir.path().join("src/multi.rs"), start_plus_foreign).unwrap();
        apply_turn_change_files(&disk, &git, &replay, std::slice::from_ref(&file), false).await.expect("reapply on start + foreign edit must succeed");
        assert_eq!(*git.apply_calls.lock().unwrap(), 1);

        // 2. An edit on a line no hunk touches: the patch still applies beside it.
        std::fs::write(dir.path().join("src/multi.rs"), user_edited_after_undo).unwrap();
        apply_turn_change_files(&disk, &git, &replay, std::slice::from_ref(&file), false).await.expect("git decides a file changed elsewhere");
        assert_eq!(*git.apply_calls.lock().unwrap(), 2);
        std::fs::write(dir.path().join("src/multi.rs"), user_edited_after_turn).unwrap();
        apply_turn_change_files(&disk, &git, &replay, std::slice::from_ref(&file), true).await.expect("an undo beside a later edit applies");
        assert_eq!(*git.apply_calls.lock().unwrap(), 3);

        // 3. Git refuses the changed file: the refusal says the file changed after the turn.
        let refusing = CaptureLocaleGit { seen_envs: Mutex::new(Vec::new()), apply_stderr: b"opaque localized failure\n".to_vec() };
        let err = apply_turn_change_files(&disk, &refusing, &replay, std::slice::from_ref(&file), true).await.unwrap_err();
        assert_eq!(err.code, Some(TurnReviewErrorCode::ChangedAfterTurn));
        assert_eq!(err.path.as_deref(), Some("src/multi.rs"));
    }
}
