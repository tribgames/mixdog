//! The rules of the turn review's pure parts: line diffs, the bounds of a review reply, the header path of a card diff and the
//! registry of card diffs.

use super::line_diff::LineDiffBudget;
use super::line_diff::LineDiffer;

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
