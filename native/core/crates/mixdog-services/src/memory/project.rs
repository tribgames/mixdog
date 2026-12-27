//! Project classification of a working directory. The single source is a
//! `.mixdog/project.id` file in the directory or the nearest ancestor holding
//! one; `common` (any case) or an empty file means COMMON. Nothing is inferred
//! from git remotes, names or the process working directory.

use mixdog_js::js_trim;
use mixdog_rt::DurabilityIo;
use std::path::{Path, PathBuf};

use crate::lane::on_lane;

/// A file a crash left NUL-filled holds no data and counts as absent.
fn holds_no_data(text: &str) -> bool {
    text.chars().all(|c| c == '\0')
}

/// `path.resolve`: `.` and `..` folded away textually before the ancestor walk, since popping a `..` component
/// would otherwise climb out of the directory the caller named.
fn lexically_normalized(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(out.components().next_back(), None | Some(Component::RootDir | Component::Prefix(_))) {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// A marker as the file system holds it: one whose existence cannot be told counts as missing.
#[allow(clippy::disallowed_methods, reason = "runs inside the lane job of `resolve_project_id`")]
fn read_marker(path: &Path) -> MarkerRead {
    if !path.try_exists().unwrap_or(false) {
        return MarkerRead::Missing;
    }
    std::fs::read(path).map_or(MarkerRead::Unreadable, MarkerRead::Present)
}

fn parse_project_id(raw: &str) -> Option<String> {
    let content = if holds_no_data(raw) { "" } else { js_trim(raw) };
    (!content.is_empty() && content.to_lowercase() != "common").then(|| content.to_owned())
}

/// Result of probing a single `.mixdog/project.id` marker path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkerRead {
    /// No marker exists at this path; continue walking ancestor directories.
    Missing,
    /// A marker exists and its bytes were read.
    Present(Vec<u8>),
    /// A marker exists at this path but could not be read; stop walking and return COMMON (`None`).
    Unreadable,
}

/// Resolves the project id declared for `cwd` through `read` (for snapshot-backed prompt assembly),
/// walking upward from lexically normalized `cwd` for `.mixdog/project.id`.
/// Stops at the nearest existing marker, returning `None` (COMMON) when that marker is unreadable,
/// matching [`resolve_project_id`].
pub fn resolve_project_id_with(cwd: &Path, read: impl Fn(&Path) -> MarkerRead) -> Option<String> {
    let absolute = if cwd.is_absolute() { cwd.to_path_buf() } else { std::env::current_dir().ok()?.join(cwd) };
    let mut dir = lexically_normalized(&absolute);
    loop {
        match read(&dir.join(".mixdog").join("project.id")) {
            MarkerRead::Present(bytes) => return std::str::from_utf8(&bytes).ok().and_then(parse_project_id),
            MarkerRead::Unreadable => return None,
            MarkerRead::Missing => {}
        }
        if !dir.pop() {
            return None;
        }
    }
}

/// The project id declared for `cwd`, or None for COMMON. The ancestor walk and the read are
/// one job on `lane`. A walk that never ran is an error: it must not file the call under COMMON.
#[allow(clippy::disallowed_methods, reason = "the whole walk is a lane job")]
pub async fn resolve_project_id(lane: DurabilityIo, cwd: &Path) -> std::io::Result<Option<String>> {
    // `path.resolve`: a relative path is taken from the current directory before its `..` are folded.
    let absolute = if cwd.is_absolute() { cwd.to_path_buf() } else { std::env::current_dir()?.join(cwd) };
    on_lane(lane, move || resolve_project_id_with(&absolute, read_marker)).await
}

/// Project classification for a call: the explicit `cwd` when given, else the
/// session's own working directory. No directory means COMMON; the process
/// working directory is never consulted.
pub async fn resolve_project_scope(lane: DurabilityIo, explicit_cwd: Option<&str>, session_cwd: Option<&Path>) -> std::io::Result<Option<String>> {
    let cwd = match explicit_cwd.filter(|cwd| !cwd.is_empty()) {
        Some(cwd) => PathBuf::from(cwd),
        None => match session_cwd {
            Some(cwd) => cwd.to_path_buf(),
            None => return Ok(None),
        },
    };
    let absolute = if cwd.is_absolute() {
        cwd
    } else {
        match std::env::current_dir() {
            Ok(here) => here.join(cwd),
            Err(_) => return Ok(None),
        }
    };
    resolve_project_id(lane, &absolute).await
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "the test builds its marker file on the test thread")]
mod tests {
    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn a_marker_walk_that_never_ran_is_an_error_not_common() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".mixdog")).unwrap();
        std::fs::write(dir.path().join(".mixdog").join("project.id"), "alpha").unwrap();
        let lane = mixdog_rt::testing::tokens().durability_io;
        assert_eq!(resolve_project_id(lane, dir.path()).await.unwrap(), Some("alpha".to_owned()));
        let _refused = mixdog_rt::testing::refuse_jobs_on_this_thread();
        assert!(resolve_project_id(lane, dir.path()).await.is_err());
        assert!(resolve_project_scope(lane, dir.path().to_str(), None).await.is_err());
    }

    #[test]
    fn resolve_project_id_with_stops_at_unreadable_child_marker_instead_of_climbing() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("parent");
        let child = parent.join("child");
        let nested = child.join("sub");
        let parent_marker = parent.join(".mixdog").join("project.id");
        let child_marker = child.join(".mixdog").join("project.id");

        let found = resolve_project_id_with(&nested, |path| {
            if path == child_marker {
                MarkerRead::Unreadable
            } else if path == parent_marker {
                MarkerRead::Present(b"parent-proj\n".to_vec())
            } else {
                MarkerRead::Missing
            }
        });
        assert_eq!(found, None, "unreadable nearest marker must return COMMON without reading parent");

        let fallback =
            resolve_project_id_with(&nested, |path| if path == parent_marker { MarkerRead::Present(b"parent-proj\n".to_vec()) } else { MarkerRead::Missing });
        assert_eq!(fallback.as_deref(), Some("parent-proj"));
    }
}
