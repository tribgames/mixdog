//! The diffs a review shows: line hunks and their exactness under a spent budget, patch headers, the bounds on a patch, the diff of
//! a tool call's changes, the registry of card diffs, and Node-style path handling.

use mixdog_core_api::turn_review::ReviewContent;
use serde_json::{Value, json};

use super::call_diff::{TrackedChange, measure_call_changes};
use super::line_diff::{Hunk, LineDiffBudget, LineDiffer, unified_hunks_body};
use super::nodepath::{self, Style};

fn hunk_json(hunk: &Hunk) -> Value {
    json!({ "oldStart": hunk.old_start, "oldLines": hunk.old_lines, "newStart": hunk.new_start, "newLines": hunk.new_lines, "lines": hunk.lines })
}

fn diff(old: &str, new: &str) -> (Vec<Value>, bool, String) {
    let mut budget = LineDiffBudget::new(10_000_000.0);
    let set = LineDiffer::new().hunks(old, new, &mut budget, [None, None]);
    let body = unified_hunks_body("a/f", "b/f", &set.hunks);
    (set.hunks.iter().map(hunk_json).collect(), set.exact, body)
}

#[test]
fn an_insertion_a_deletion_a_creation_and_an_emptying_are_hunks_of_their_own() {
    assert_eq!(diff("b\nc\n", "a\nb\nc\n").2, "--- a/f\n+++ b/f\n@@ -1,2 +1,3 @@\n+a\n b\n c\n");
    assert_eq!(diff("a\nb\nc\n", "a\nb\n").2, "--- a/f\n+++ b/f\n@@ -1,3 +1,2 @@\n a\n b\n-c\n");
    assert_eq!(diff("", "one\ntwo\n").2, "--- a/f\n+++ b/f\n@@ -0,0 +1,2 @@\n+one\n+two\n");
    let (hunks, _, _) = diff("one\ntwo\n", "");
    assert_eq!(hunks[0]["oldLines"], 2);
    assert_eq!(hunks[0]["newLines"], 0);
    assert_eq!(hunks[0]["lines"], json!(["-one", "-two"]));
}

fn content(text: Option<&str>) -> ReviewContent {
    text.map_or(ReviewContent::Absent, |text| ReviewContent::bytes(text.as_bytes().to_vec()))
}

fn change(display: &str, before: ReviewContent, after: ReviewContent) -> TrackedChange {
    TrackedChange {
        path: format!("/virtual/{display}"),
        display_path: display.to_owned(),
        new_path: None,
        new_display_path: None,
        before,
        after,
        before_mode: None,
        after_mode: None,
        created_dirs: Vec::new(),
        additions: None,
        deletions: None,
    }
}

fn measured(changes: Vec<TrackedChange>) -> (String, Vec<(u64, u64)>) {
    let mut budget = LineDiffBudget::new(10_000_000.0);
    let (diff, counted) = measure_call_changes(&LineDiffer::new(), changes, &mut budget);
    (diff, counted.iter().map(|c| (c.additions.unwrap_or(0), c.deletions.unwrap_or(0))).collect())
}

#[test]
fn a_calls_changes_become_one_git_style_diff_with_their_line_counts() {
    assert_eq!(
        measured(vec![change("src/a.txt", content(Some("a\nb\nc\n")), content(Some("a\nB\nc\n")))]),
        ("diff --git a/src/a.txt b/src/a.txt\n--- a/src/a.txt\n+++ b/src/a.txt\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n".to_owned(), vec![(1, 1)])
    );
    assert_eq!(
        measured(vec![change("new.txt", content(None), content(Some("hi\n")))]),
        ("diff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1,1 @@\n+hi\n".to_owned(), vec![(1, 0)])
    );
    assert_eq!(
        measured(vec![change("old.txt", content(Some("bye\n")), content(None))]),
        ("diff --git a/old.txt b/old.txt\ndeleted file mode 100644\n--- a/old.txt\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-bye\n".to_owned(), vec![(0, 1)])
    );
    assert_eq!(
        measured(vec![change("empty.txt", content(None), content(Some("")))]),
        ("diff --git a/empty.txt b/empty.txt\nnew file mode 100644\n".to_owned(), vec![(0, 0)])
    );
    assert_eq!(
        measured(vec![change("same.txt", content(Some("x\n")), content(Some("x\n")))]),
        (String::new(), vec![(0, 0)]),
        "an unchanged file shows nothing"
    );
}

#[test]
fn node_path_functions_resolve_and_relate_paths_by_platform_rules() {
    for (style, base, target, want) in [
        (Style::Posix, "/a/b", "/a/b/c/d", "c/d"),
        (Style::Posix, "/a/b", "/a/x", "../x"),
        (Style::Posix, "/a/b", "/", "../.."),
        (Style::Posix, "/a/b", "/a/b/../c", "../c"),
        (Style::Posix, "/a/b", "/a/./b/", ""),
        (Style::Posix, "/a/b", "/a b/c", "../../a b/c"),
        (Style::Posix, "/a/b", "/A/b", "../../A/b"),
        (Style::Posix, "/", "/a/b", "a/b"),
        (Style::Win32, "C:\\a\\b", "C:\\a\\b\\c\\d", "c\\d"),
        (Style::Win32, "C:\\a\\b", "c:\\A\\B", ""),
        (Style::Win32, "C:\\a\\b", "C:\\a\\x", "..\\x"),
        (Style::Win32, "C:\\a\\b", "D:\\a\\b", "D:\\a\\b"),
        (Style::Win32, "C:\\a\\b", "C:\\", "..\\.."),
        (Style::Win32, "C:\\a\\b", "C:/a/b/c", "c"),
        (Style::Win32, "C:\\a\\b", "\\\\srv\\share\\dir", "\\\\srv\\share\\dir"),
    ] {
        assert_eq!(nodepath::relative(style, base, target), want, "{base} -> {target}");
    }
    assert!(nodepath::is_absolute(Style::Posix, "/a/b") && nodepath::is_absolute(Style::Win32, "c:\\A\\B"));
    assert_eq!(nodepath::resolve(Style::Posix, &["/a/b"]), "/a/b");
    assert_eq!(nodepath::resolve(Style::Win32, &["c:\\A\\B"]), "c:\\A\\B");
    assert_eq!(nodepath::resolve(Style::Posix, &["/a/b", "../c"]), "/a/c");
    assert_eq!(nodepath::resolve(Style::Posix, &["/a", "/b", "c"]), "/b/c", "an absolute part restarts");
    assert_eq!(nodepath::resolve(Style::Win32, &["C:\\a", "..\\b"]), "C:\\b");
    assert!(!nodepath::is_absolute(Style::Posix, "x"));
    assert!(nodepath::is_absolute(Style::Win32, "\\\\server\\share\\x"));
    assert!(!nodepath::is_absolute(Style::Win32, "C:x") && !nodepath::is_absolute(Style::Win32, "x\\y"));
}
