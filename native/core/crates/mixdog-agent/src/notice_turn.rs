//! A turn that only the runtime's own notices started, or went on after its answer: the end of a task or agent, or a check-in on a
//! shell that still runs. Nobody asked it anything, so it may end without an answer ([`crate::response::Termination::Quiet`]).

use mixdog_protocol::JsonValue;
use mixdog_tools::exec::checked_in_job;

/// Such a turn, and which notices keep it one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct NoticeTurn {
    /// The session owes a report ([`owes_report`]): what its task came to is to be told, so only a check-in, after which its
    /// last report still stands, asks nothing of it.
    owes: bool,
}

/// Whether somebody waits for what the session of `header` reports: an agent's owner, the chat a bot's task session reports
/// to, or the session that asked for the work under way (`turnRequester`, which a wake inherits).
pub fn owes_report(header: &serde_json::Map<String, JsonValue>) -> bool {
    mixdog_store::agent_mode::is_agent_owner(header)
        || header.get("taskOrigin").is_some_and(JsonValue::is_object)
        || header.get("turnRequester").and_then(|asked| asked.get("requester")).and_then(JsonValue::as_str) == Some("session")
}

impl NoticeTurn {
    /// The turn that `rows`, its stored input, start; `None` when anything but such notices is among them, or none is.
    /// `owes`: the session owes a report ([`owes_report`]).
    pub fn started_by<'a>(rows: impl IntoIterator<Item = &'a JsonValue>, owes: bool) -> Option<Self> {
        let turn = Self { owes };
        let quiet = |row: &JsonValue| {
            let consumed = row.pointer("/meta/transcript/consumedExecutionIds").and_then(JsonValue::as_array);
            row.pointer("/meta/source").and_then(JsonValue::as_str) == Some("task-notification")
                && consumed.map_or_else(|| turn.keeps(row.pointer("/meta/execution/id")), |ids| !ids.is_empty() && ids.iter().all(|id| turn.keeps(Some(id))))
        };
        let mut asked = rows.into_iter().filter(|row| row["role"] == "user").peekable();
        (asked.peek().is_some() && asked.all(quiet)).then_some(turn)
    }

    /// A turn that has answered all it was asked, for the notices that come before it ends.
    pub(crate) fn after_answer(owes: bool) -> Self {
        Self { owes }
    }

    /// Whether the notice of execution `id` asks for no answer. A notification that names none is a message from outside.
    pub(crate) fn keeps(self, id: Option<&JsonValue>) -> bool {
        id.and_then(JsonValue::as_str).is_some_and(|id| !id.is_empty() && (!self.owes || checked_in_job(id).is_some()))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_notices_of_the_runtime_start_a_turn_that_owes_no_answer() {
        let quiet = |rows: &[JsonValue], agent: bool| NoticeTurn::started_by(rows, agent).is_some();
        let notice = |ids: JsonValue| json!({ "role": "user", "meta": { "source": "task-notification", "transcript": { "consumedExecutionIds": ids } } });
        let (check_in, ended) = (notice(json!(["task-1:check-in:5"])), notice(json!(["task-1", "task-2:check-in:5"])));
        assert!(quiet(std::slice::from_ref(&check_in), false) && quiet(std::slice::from_ref(&check_in), true));
        assert!(quiet(std::slice::from_ref(&ended), false));
        assert!(!quiet(&[ended], true), "an agent reports what its task came to");
        let steered = json!({ "role": "user", "meta": { "source": "task-notification", "execution": { "id": "task-1" } } });
        assert!(quiet(&[check_in.clone(), json!({ "role": "assistant" }), steered], false));
        assert!(!quiet(&[check_in, json!({ "role": "user", "content": "stop it" })], false));
        assert!(!quiet(&[json!({ "role": "user", "content": "go" })], false));
        assert!(!quiet(&[json!({ "role": "user", "meta": { "source": "task-notification", "origin": "channel" } })], false));
        assert!(!quiet(&[notice(json!([null]))], false));
        assert!(!quiet(&[notice(json!([]))], false), "a notice of nothing");
        assert!(!quiet(&[], false) && !quiet(&[json!({ "role": "assistant" })], false), "no notice at all");
    }

    #[test]
    fn a_session_somebody_waits_for_owes_a_report() {
        let owes = |header: JsonValue| owes_report(header.as_object().unwrap());
        assert!(owes(json!({ "owner": "agent" })));
        assert!(owes(json!({ "taskOrigin": { "agentId": "ann", "sessionId": "sess_home_ann" } })), "a bot's task session");
        assert!(owes(json!({ "turnRequester": { "turnId": "t", "requester": "session" } })));
        assert!(!owes(json!({ "turnRequester": { "turnId": "t", "requester": "user" }, "taskOrigin": null })));
        assert!(!owes(json!({})));
    }
}
