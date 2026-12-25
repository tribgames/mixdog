//! A turn that only the runtime's own notices started: the end of a task or agent, or a check-in on a shell that still runs.
//! Nobody asked it anything, so it may end without an answer ([`crate::response::Termination::Quiet`]).

use mixdog_protocol::JsonValue;
use mixdog_tools::exec::checked_in_job;

/// Such a turn, and which notices keep it one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct NoticeTurn {
    /// The turn is an agent's: its owner was told that it reports again once a task it started ends, so only a check-in, after
    /// which its last report still stands, asks nothing of it.
    agent: bool,
}

impl NoticeTurn {
    /// The turn that `rows`, its stored input, start; `None` when anything but such notices is among them.
    pub fn started_by<'a>(rows: impl IntoIterator<Item = &'a JsonValue>, agent: bool) -> Option<Self> {
        let turn = Self { agent };
        let quiet = |row: &JsonValue| {
            let consumed = row.pointer("/meta/transcript/consumedExecutionIds").and_then(JsonValue::as_array);
            row.pointer("/meta/source").and_then(JsonValue::as_str) == Some("task-notification")
                && consumed.map_or_else(|| turn.keeps(row.pointer("/meta/execution/id")), |ids| ids.iter().all(|id| turn.keeps(Some(id))))
        };
        rows.into_iter().filter(|row| row["role"] == "user").all(quiet).then_some(turn)
    }

    /// Whether the notice of execution `id` asks for no answer. A notification that names none is a message from outside.
    pub(crate) fn keeps(self, id: Option<&JsonValue>) -> bool {
        id.and_then(JsonValue::as_str).is_some_and(|id| !id.is_empty() && (!self.agent || checked_in_job(id).is_some()))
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
    }
}
