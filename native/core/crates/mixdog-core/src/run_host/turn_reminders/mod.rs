pub(crate) mod clock;
pub(crate) mod deferred;
pub(crate) mod listing;
mod retained;
mod zone_names;

use mixdog_core_prompt::prompt::notice;
use mixdog_core_session::session::prompt_notice::Revisions;
use mixdog_core_session::session::reminders;
use mixdog_core_session::session::thread_switches::mode_notice_text;
use mixdog_store::schema::record::Header;
use serde_json::Value;

pub use self::clock::prompt_content_text;
pub use self::listing::AgentEntry;
pub use self::listing::agent_list_entries;
pub use self::retained::is_retained;
pub use self::retained::resubmit;

/// The name of the todo tool (`TODO_TOOL.name`).
const TODO_TOOL: &str = "todo";

/// What the turn's reminders are read from.
pub struct Facts<'a> {
    /// The session record at the turn's start, after its settings were reconciled.
    pub header: &'a Header,
    /// The conversation's stored rows before this turn (the system prefix is the header's).
    pub prior: &'a [Value],
    /// `promptContentText(input.prompt)`: the human's words as text, before any reminder.
    pub prompt_text: &'a str,
    /// `!turnPromptSource?.source`: a real prompt, not a Goal turn or a task notification.
    pub genuine: bool,
    /// `currentAgents`: the agents enabled at the turn's start; `None` for a session that gets no agent list reminder.
    pub current_agents: Option<&'a [AgentEntry]>,
    /// `orchestrationInstructions(mode)` of [`carried_mode`], when a pending mode notice needs it.
    pub mode_instructions: Option<&'a str>,
    /// The Goal reminder's text (`snapshotPendingGoalReminder`), read by the actor at the turn's start.
    pub goal: Option<&'a str>,
    /// The session's role is a hidden agent.
    pub hidden_agent: bool,
    /// `Date.now()` at the turn's preparation.
    pub now_ms: f64,
}

/// The block a turn carries and what it leaves on the user message.
#[derive(Clone, Debug, PartialEq)]
pub struct Reminders {
    /// The reminders joined by a blank line; empty when the turn carries none.
    pub block: String,
    /// `meta.agentListing`.
    pub agent_listing: Option<Value>,
    /// What the actor acknowledges once the turn is accepted.
    pub revisions: Revisions,
}

/// The mode whose notice text the host must supply: a pending orchestration mode switch with no overlay holding the
/// text (`orchestrationModeNoticeContent({ mode, carried: true })` needs `orchestrationInstructions(mode)`).
pub fn carried_mode(header: &Header) -> Option<String> {
    reminders::orchestration_notice(header).filter(|pending| pending.overlay.is_none()).map(|pending| pending.mode)
}

/// `todoStartReminder(session)` of a genuine prompt: a delegated agent's brief with no open list asks for one.
fn todo_start(header: &Header, hidden_agent: bool) -> Option<String> {
    let delegated = mixdog_store::agent_mode::is_agent_owner(header);
    let has_todo_tool =
        header.get("tools").and_then(Value::as_array).is_some_and(|tools| tools.iter().any(|tool| tool.get("name").and_then(Value::as_str) == Some(TODO_TOOL)));
    let open = mixdog_core_ports::ports::todo_list::list_of(header).open_items().len();
    mixdog_core_run::run_host::guards::todo_start_reminder(delegated, hidden_agent, has_todo_tool, open)
}

/// What a conversation whose prompt was built before the Scratch line named the kept folder's variable is told once: the prompt
/// itself stays as it is, so nothing of its cached prefix moves. A compaction that drops the message builds the prompt anew.
pub(crate) fn scratch_notice(header: &Header, prior: &[Value]) -> Option<String> {
    use mixdog_tools::exec::SCRATCH_VAR;
    let blocks = mixdog_core_prompt::prompt::blocks::SystemBlocks::from_header(header);
    let texts = [blocks.env.as_deref(), blocks.core.as_deref()];
    let presents = |needle: &str| texts.iter().flatten().any(|text| text.contains(needle));
    if !presents("- Scratch: ") || presents(SCRATCH_VAR) {
        return None;
    }
    let told = |row: &Value| row.pointer("/meta/runtimeUserContext/suffix").and_then(Value::as_str).is_some_and(|suffix| suffix.contains(SCRATCH_VAR));
    (!prior.iter().any(told)).then(|| {
        format!("<system-reminder>\nShell commands have the Scratch folder as {SCRATCH_VAR}: put what is to be kept or reported there, as their TEMP, TMP and TMPDIR are thrown away.\n</system-reminder>")
    })
}

impl Reminders {
    /// Adds `content` after the reminders there are.
    pub(crate) fn push(&mut self, content: &str) {
        if !self.block.is_empty() {
            self.block.push_str("\n\n");
        }
        self.block.push_str(content);
    }

    /// `withRuntimeUserContext(message, { suffix: suffixUserTurnReminders('', block) })` over the reminders' meta;
    /// `None` for content that is neither text nor blocks.
    pub fn carry(&self, message: &Value) -> Option<Value> {
        notice::carry_reminders(message, &self.block, self.agent_listing.as_ref(), self.revisions.settings)
    }
}

/// The turn's reminder block, in Node's order.
pub fn build(facts: &Facts<'_>) -> Result<Reminders, String> {
    let header = facts.header;
    let mut parts: Vec<String> = Vec::new();
    let mut revisions = Revisions::default();
    let mut push = |content: String| {
        if !content.is_empty() {
            parts.push(content);
        }
    };

    if let Some(workflow) = reminders::workflow_notice(header) {
        revisions.workflow = workflow.revision;
        push(workflow.content);
    }
    if let Some((revision, content)) = notice::snapshot_pending(header) {
        revisions.settings = Some(revision);
        push(content);
    }
    if let Some(mode) = reminders::orchestration_notice(header) {
        revisions.orchestration = mode.revision;
        match mode.overlay {
            Some(content) => push(content),
            None => {
                let instructions =
                    facts.mode_instructions.ok_or_else(|| format!("the {} orchestration mode notice has no instructions to carry", mode.mode))?;
                push(mode_notice_text(&mode.mode, true, &[], instructions));
            }
        }
    }
    let listed = listing::notice(header, facts.prior, facts.current_agents);
    if let Some(listed) = &listed {
        push(listed.content.clone());
    }
    if let Some(workspace) = reminders::workspace_notice(header) {
        revisions.workspace = workspace.revision;
        push(workspace.content);
    }
    if let Some(setup) = reminders::setup_notice(header) {
        revisions.setup = setup.revision;
        push(setup.content);
    }
    let time = clock::block(facts.prompt_text, facts.now_ms);
    if !time.is_empty() {
        push(format!("<system-reminder>\n# Current Time\n{time}\n</system-reminder>"));
    }
    if let Some(delta) = deferred::notice(header) {
        revisions.deferred = Some(delta.revision);
        push(delta.content);
    }
    if let Some(goal) = facts.goal {
        push(goal.to_owned());
    }
    if facts.genuine
        && let Some(start) = todo_start(header, facts.hidden_agent)
    {
        push(start);
    }
    Ok(Reminders { block: parts.join("\n\n"), agent_listing: listed.map(|listed| listed.meta), revisions })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A conversation whose prompt says TEMP is its scratch folder is told of the kept one by a message, once; its prompt stays.
    #[test]
    fn a_resumed_conversation_is_told_of_its_kept_folder_once() {
        let of = |env: &str| json!({ "bp3EnvSplit": true, "promptEnv": env }).as_object().cloned().expect("object");
        let old = of("- Shell: Bash\n- Scratch: /d/s.1 — this session's scratch directory; TEMP, TMP and TMPDIR in shell commands point here.");
        let notice = scratch_notice(&old, &[json!({ "role": "user", "content": "hi" })]).expect("a notice");
        assert!(notice.contains("MIXDOG_SCRATCH"), "{notice}");
        let mut reminders = Reminders { block: "time".into(), agent_listing: None, revisions: Revisions::default() };
        reminders.push(&notice);
        let carried = reminders.carry(&json!({ "role": "user", "content": "go on" })).expect("carried");
        assert_eq!(carried["content"], format!("go on\n\ntime\n\n{notice}"));
        assert_eq!(scratch_notice(&old, &[carried]), None, "told already");
        assert_eq!(scratch_notice(&of("- Scratch: /d/s.1 — kept with this session, MIXDOG_SCRATCH in shell commands"), &[]), None);
        assert_eq!(scratch_notice(&of("- Shell: Bash"), &[]), None, "a session without the folder");
    }
}
