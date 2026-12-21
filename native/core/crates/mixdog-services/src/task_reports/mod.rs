//! Report watchers of agent task sessions (`session-runtime/agent-task-sessions.mjs`): a bot's
//! cross-session send is watched until its turn - and the chain of turns its agents' results wake -
//! ends, and the answer is reported to the bot's home. `chain` reads a session's stored messages,
//! `follow` waits for the final answer, and `rearm` re-attaches the watches a stopped daemon left.

pub mod artifacts;
pub mod background;
pub mod chain;
pub mod collect;
pub mod follow;
pub mod host;
pub mod rearm;
pub mod rows;
pub mod runtime_state;
pub mod send;

/// The queue row in which an earlier version posted the answer of turn `answer_id` of task session `session_id` as progress: a
/// final report names it, so that answer is not posted twice.
pub fn progress_run_id(session_id: &str, answer_id: &str) -> String {
    format!("{session_id}_progress_{answer_id}")
}

/// The queue row of send `id`'s report of `status` to task session `session_id`. An end carrying the
/// answer of turn `answer_id` belongs to that answer, so every open send whose chain ends in it
/// names the same row and it posts once; a wait for approval belongs to the target session.
pub fn turn_report_run_id(session_id: &str, id: &str, status: &str, approval_id: &str, answer_id: &str) -> String {
    match status {
        "blocked" => format!("{session_id}_{approval_id}_blocked"),
        _ if !answer_id.is_empty() => format!("{session_id}_{answer_id}_end"),
        _ => format!("{id}_end"),
    }
}

#[cfg(test)]
mod host_tests;
#[cfg(test)]
mod rows_tests;
#[cfg(test)]
mod tests;
