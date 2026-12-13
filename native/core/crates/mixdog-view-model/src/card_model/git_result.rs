//! The git tool's result headers (`shared/tool-card-model/git-result.mjs`). The exit and error readers live with the other
//! result shapes in `results::git_media`; this module adds the call's terminal status.

pub use crate::results::git_media::git_result_error;
pub use crate::results::git_media::git_result_exit_code;
pub use crate::results::git_media::is_git_result_tool;
use crate::results::git_media::worktree_refusal;
use crate::tool_status::has_benign_exit_outcome;

/// `gitTerminalStatus`: a tool error fails the call; a git process that ran and exited non-zero is a command exit, like the
/// shell's, unless the tool marked the exit a signal.
pub fn git_terminal_status(text: &str) -> &'static str {
    if !git_result_error(text).is_empty() {
        return "failed";
    }
    if git_result_exit_code(text).is_some() && !has_benign_exit_outcome(text) {
        return "exit";
    }
    ""
}

/// `gitResultTerminalStatus`: the terminal status a git-contract result names, empty for none. Only the worktree tool's
/// refusals fail the call (a question for the user does not); the old git tool's worktree action never read them.
pub fn git_result_terminal_status(normalized_name: &str, text: &str) -> &'static str {
    if normalized_name == "worktree"
        && let Some(refusal) = worktree_refusal(text)
    {
        return if refusal.question { "" } else { "failed" };
    }
    if is_git_result_tool(normalized_name) { git_terminal_status(text) } else { "" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_statuses() {
        assert_eq!(git_terminal_status("error: command failed: git x"), "failed");
        assert_eq!(git_terminal_status("## main\nexit 1\nout"), "exit");
        assert_eq!(git_terminal_status("exit 1\n[outcome: no-change]"), "");
        assert_eq!(git_terminal_status("fine"), "");
    }

    #[test]
    fn a_worktree_refusal_fails_the_call_unless_it_asks_the_user() {
        let refused = r#"{"ok":false,"code":"WORKTREE_UNMERGED","error":"The worktree branch has commits that are not merged."}"#;
        assert_eq!(git_result_terminal_status("worktree", refused), "failed");
        assert_eq!(git_result_terminal_status("worktree", r#"{"ok":false,"code":"WORKTREE_DIRTY_CHOICE","error":"choose"}"#), "");
        assert_eq!(git_result_terminal_status("worktree", "error: not the Lead"), "failed");
        assert_eq!(git_result_terminal_status("worktree", r#"{"ok":true}"#), "");
        assert_eq!(git_result_terminal_status("git", refused), "", "an old git worktree row reads as it did");
        assert_eq!(git_result_terminal_status("read", "error: x"), "");
    }
}
