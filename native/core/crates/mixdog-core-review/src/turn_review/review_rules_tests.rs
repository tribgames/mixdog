//! The rules of the turn review's pure parts: line diffs, the bounds of a review reply, the header path of a card diff and the
//! registry of card diffs.

use mixdog_core_api::turn_review::ReviewContent;

use super::call_diff::CardDiffs;
use super::call_diff::patch_header_path_for_resolved;
use super::line_diff::LineDiffBudget;
use super::line_diff::LineDiffer;
use super::review_diff;

fn hunks(old: &str, new: &str, budget_ms: f64) -> (Vec<(usize, usize, usize, usize, Vec<String>)>, bool) {
    let mut budget = LineDiffBudget::new(budget_ms);
    let set = LineDiffer::new().hunks(old, new, &mut budget, [None, None]);
    (set.hunks.iter().map(|h| (h.old_start, h.old_lines, h.new_start, h.new_lines, h.lines.clone())).collect(), set.exact)
}

fn lines(items: &[&str]) -> Vec<String> {
    items.iter().map(|line| (*line).to_owned()).collect()
}

#[test]
fn a_changed_line_is_one_hunk_with_three_lines_of_context() {
    let (set, exact) = hunks("a\nb\nc\nd\ne\nf\ng\nh\ni\n", "a\nb\nc\nd\nE\nf\ng\nh\ni\n", 10_000.0);
    assert!(exact);
    assert_eq!(set, vec![(2, 7, 2, 7, lines(&[" b", " c", " d", "-e", "+E", " f", " g", " h"]))]);
}

#[test]
fn identical_texts_have_no_hunks_and_far_apart_changes_are_separate_hunks() {
    assert_eq!(hunks("a\nb\n", "a\nb\n", 10_000.0), (Vec::new(), true));
    let old: String = (0..20).map(|n| format!("l{n}\n")).collect();
    let new = old.replacen("l1\n", "L1\n", 1).replacen("l18\n", "L18\n", 1);
    let (set, _) = hunks(&old, &new, 10_000.0);
    assert_eq!(set.len(), 2, "{set:?}");
    assert_eq!((set[0].0, set[1].0), (1, 16));
}

#[test]
fn a_missing_final_newline_is_marked() {
    let (set, _) = hunks("a\nb", "a\nb\n", 10_000.0);
    assert_eq!(set, vec![(1, 2, 1, 2, lines(&[" a", "-b", "\\ No newline at end of file", "+b"]))]);
}

#[test]
fn a_patch_inside_its_cap_is_kept_and_over_it_only_hunk_bodies_are_cut_never_the_headers() {
    let small = "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n";
    assert_eq!(review_diff::bound_review_patch(small, 1000), (small.to_owned(), false));

    let big = format!("diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n{}\ndiff --git a/y b/y\n--- a/y\n+++ b/y\n@@ -1 +1 @@\n-a\n+b\n", "+".repeat(500));
    let (bounded, truncated) = review_diff::bound_review_patch(&big, 400);
    assert!(truncated);
    assert!(bounded.contains("diff --git a/x b/x\n--- a/x\n+++ b/x\n… [diff truncated for display]\n"), "{bounded}");
    assert!(bounded.contains("diff --git a/y b/y"), "every file stays listed");
    assert!(review_diff::review_section_truncated(&bounded));
}

#[test]
fn a_reply_refuses_a_single_patch_over_the_per_file_cap_while_the_total_has_room() {
    let mut budget = review_diff::ReviewPatchBudget::new(2_000_000);
    assert!(!budget.admit(review_diff::REVIEW_FILE_PATCH_MAX_BYTES + 1), "past the per-file cap");
    assert!(budget.admit(review_diff::REVIEW_FILE_PATCH_MAX_BYTES), "at the per-file cap");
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

#[test]
fn a_header_path_is_relative_to_the_base_when_inside_it_and_as_given_otherwise() {
    assert_eq!(patch_header_path_for_resolved("/ws", "/ws/a/b.txt"), "a/b.txt");
    assert_eq!(patch_header_path_for_resolved("/ws", "/elsewhere/c.txt"), "/elsewhere/c.txt");
    assert_eq!(patch_header_path_for_resolved("/ws", "/ws"), "/ws", "the base itself is not inside it");
}

#[test]
fn a_card_diff_over_its_cap_is_cut_for_display() {
    let cards = CardDiffs::default();
    let huge = format!("diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n{}\n", "+".repeat(70_000));
    cards.register("big", &huge);
    let taken = cards.take("big").unwrap();
    assert!(taken.len() < 1000 && review_diff::review_section_truncated(&taken), "{}", taken.len());
}
