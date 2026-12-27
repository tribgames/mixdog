//! The rules of the turn review's pure parts: line diffs, the bounds of a review reply, the header path of a card diff and the
//! registry of card diffs.

use super::line_diff::LineDiffBudget;
use super::line_diff::LineDiffer;
use mixdog_core_api::turn_review::ReviewContent;

fn hunks(old: &str, new: &str, budget_ms: f64) -> (Vec<(usize, usize, usize, usize, Vec<String>)>, bool) {
    let mut budget = LineDiffBudget::new(budget_ms);
    let set = LineDiffer::new().hunks(old, new, &mut budget, [None, None]);
    (set.hunks.iter().map(|h| (h.old_start, h.old_lines, h.new_start, h.new_lines, h.lines.clone())).collect(), set.exact)
}

fn lines(items: &[&str]) -> Vec<String> {
    items.iter().map(|line| (*line).to_owned()).collect()
}

#[test]
fn a_missing_final_newline_is_marked() {
    let (set, _) = hunks("a\nb", "a\nb\n", 10_000.0);
    assert_eq!(set, vec![(1, 2, 1, 2, lines(&[" a", "-b", "\\ No newline at end of file", "+b"]))]);
}

fn text(value: &str) -> ReviewContent {
    ReviewContent::bytes(value.as_bytes().to_vec())
}

/// An edit that also changed the file's mode carries the change, so reversing the patch restores the old mode;
/// a side whose mode is unknown claims no change.
#[test]
fn an_edit_that_changed_the_mode_names_both_modes_and_an_unknown_mode_names_none() {
    use super::patch::{TrackedFileInput, tracked_change_file};
    let (before, after) = (text("a\n"), text("b\n"));
    let patch_of = |before_mode, after_mode| {
        let input = TrackedFileInput { old_path: "run.sh", new_path: "run.sh", before: &before, after: &after, before_mode, after_mode, object_format: "sha1" };
        tracked_change_file(&LineDiffer::new(), &input, &mut LineDiffBudget::new(10_000.0)).patch.expect("a text patch")
    };
    assert!(patch_of(Some(0o644), Some(0o755)).starts_with(b"diff --git a/run.sh b/run.sh\nold mode 100644\nnew mode 100755\n--- a/run.sh\n"));
    assert!(patch_of(Some(0o755), Some(0o755)).starts_with(b"diff --git a/run.sh b/run.sh\n--- a/run.sh\n"));
    assert!(patch_of(None, Some(0o755)).starts_with(b"diff --git a/run.sh b/run.sh\n--- a/run.sh\n"));
}
