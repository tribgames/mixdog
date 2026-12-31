//! The staged reminders of a session header that a user turn carries, and the acknowledgement an accepted turn
//! makes (Node `workflow-switch-notice.mjs`, `orchestration-mode-switch-notice.mjs`, `prompt-utils.mjs`
//! `snapshotPendingWorkspaceNotice` / `snapshotPendingSetupNotice`, `deferred-tool-delta.mjs`
//! `acknowledgePendingDeferredToolDelta`; read by `buildUserTurn`, acknowledged by `commitAskTurn`).
//!
//! A snapshot reads the header and changes nothing. [`acknowledge`] is what the settle makes once the provider
//! accepted the turn, one acknowledgement per revision the run carried, in Node's order.

use mixdog_store::schema::record::Header;
use mixdog_store::schema::record::HeaderChange;
use serde_json::Value;
use serde_json::json;

use super::prompt_notice::Revisions;
use mixdog_core_prompt::prompt::notice;

const CORE_MEMORY_HEADING: &str = "# Core Memory\n";
pub const WORKSPACE_SLICES: [&str; 3] = ["environmentContext", "coreMemoryContext", "instructionFilesContext"];

/// A staged reminder a turn carries: the revision its acknowledgement names (`None`: the record holds none, so
/// nothing can acknowledge it) and its text.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub revision: Option<i64>,
    pub content: String,
}

/// The orchestration mode notice a turn carries. The overlay of a switch holds the text; a switch the prompt
/// caught up with has none, and the text is the mode's own (`orchestrationModeNoticeContent({ mode, carried: true })`).
#[derive(Clone, Debug, PartialEq)]
pub struct ModeNotice {
    pub revision: Option<i64>,
    pub mode: String,
    pub overlay: Option<String>,
}

use mixdog_js::truthy;

fn present(value: Option<&Value>) -> bool {
    value.is_some_and(truthy)
}

/// A revision a header holds: a whole number.
fn revision_of(value: Option<&Value>) -> Option<i64> {
    let number = value?.as_f64()?;
    (number.fract() == 0.0).then_some(number as i64)
}

/// `value || ''` read as text.
fn text_of(value: Option<&Value>) -> String {
    match value {
        Some(value) if truthy(value) => mixdog_js::value_to_string(value),
        _ => String::new(),
    }
}

/// A template literal's `${value}`.
fn template(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(value) => mixdog_js::value_to_string(value),
    }
}

// ---- workflow -----------------------------------------------------------------------------------

/// The notice of a switch the prompt itself carries (`promptWorkflowNoticeContent`).
fn prompt_workflow_notice_content(from: Option<&Value>, to: &Value, mode_overridden: bool) -> String {
    let before = match from.and_then(|from| from.get("name")) {
        Some(name) if truthy(name) => mixdog_js::value_to_string(name),
        _ => "the previous workflow".to_owned(),
    };
    let name = template(to.get("name"));
    let mode = if mode_overridden { "" } else { "orchestration mode, " };
    [
        "<system-reminder>".to_owned(),
        "# Workflow Changed".to_owned(),
        format!("This conversation now runs the {name} workflow, the one the system prompt carries: its Active Workflow, {mode}available agents and tools apply. This replaces every earlier Workflow Changed reminder in this conversation."),
        format!("Agents already started under {before} keep running with their own instructions; new delegation follows {name}."),
        "</system-reminder>".to_owned(),
    ]
    .join("\n")
}

/// `snapshotPendingWorkflowNotice(session)`.
pub fn workflow_notice(header: &Header) -> Option<Notice> {
    let pending = header.get("workflowSwitch")?;
    let to = pending.get("to")?;
    let id = to.get("id");
    if !present(id) {
        return None;
    }
    let overlay = header.get("workflowOverlay").filter(|overlay| overlay.pointer("/workflow/id") == id);
    let content = match overlay.and_then(|overlay| overlay.get("content")).and_then(Value::as_str).filter(|content| !content.is_empty()) {
        Some(content) => content.to_owned(),
        // A pending mode notice speaks of the mode itself (after a fold, without an overlay).
        None => {
            let mode_told_apart = header.contains_key("orchestrationModeOverlay") || header.contains_key("orchestrationModeSwitch");
            prompt_workflow_notice_content(pending.get("from"), to, mode_told_apart)
        }
    };
    Some(Notice { revision: revision_of(pending.get("revision")), content })
}

// ---- orchestration mode -------------------------------------------------------------------------

/// `snapshotPendingOrchestrationModeNotice(session)`.
pub fn orchestration_notice(header: &Header) -> Option<ModeNotice> {
    let pending = header.get("orchestrationModeSwitch")?;
    let to = pending.get("to").filter(|to| truthy(to))?;
    let overlay = header.get("orchestrationModeOverlay").filter(|overlay| overlay.get("mode") == Some(to));
    let content = overlay.and_then(|overlay| overlay.get("content")).and_then(Value::as_str).filter(|content| !content.is_empty());
    Some(ModeNotice { revision: revision_of(pending.get("revision")), mode: mixdog_js::value_to_string(to), overlay: content.map(str::to_owned) })
}

// ---- working folder -----------------------------------------------------------------------------

/// `sameWorkspacePath(left, right)`: `!!left && !!right && samePath(left, right)`.
fn same_workspace_path(left: &str, right: &str) -> bool {
    !left.is_empty() && !right.is_empty() && super::worktree::worktree_state::same_path(left, right)
}

/// The lines a move from the project folder into a worktree adds to the notice (`workspaceMoveLines`).
fn workspace_move_lines(movement: Option<&Value>, cwd: &str) -> Vec<String> {
    let from = text_of(movement.and_then(|movement| movement.get("from")));
    if from.is_empty() || same_workspace_path(&from, cwd) {
        return Vec::new();
    }
    let changes = match movement.and_then(|movement| movement.get("changes")).and_then(Value::as_str) {
        Some("carried") => "Uncommitted changes were moved into the worktree; ignored files (dependencies, build output, env files) were not.".to_owned(),
        Some("left") => format!("Uncommitted changes were left in {from}; they are not present here."),
        _ => String::new(),
    };
    let substitute = format!(
        "For continued work, substitute {cwd} for the project root {from} in paths mentioned earlier; absolute paths are not remapped automatically. Re-read affected files before editing them."
    );
    [changes, substitute].into_iter().filter(|line| !line.is_empty()).collect()
}

/// `workspaceNoticeContent({ seen, target })`: empty when the folder did not change from what the model was told.
fn workspace_content(seen: Option<&Value>, target: Option<&Value>) -> String {
    let Some(target) = target else { return String::new() };
    let cwd = text_of(target.get("cwd"));
    let told_cwd = text_of(seen.and_then(|seen| seen.get("cwd")));
    if cwd.is_empty() || same_workspace_path(&told_cwd, &cwd) {
        return String::new();
    }
    // `target[slice] !== undefined && target[slice] !== (seen?.[slice] || '')`; a slice `seen` does not name is one the model
    // may know otherwise ([`retell_workspace`], `rebuilt_reroot`).
    let changed = |slice: &str| match (target.get(slice), seen.and_then(|seen| seen.get(slice))) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(now), Some(told)) if truthy(told) => now != told,
        (Some(now), Some(_)) => now != "",
    };
    let mut head = vec![
        "# Working Folder Changed".to_owned(),
        format!("The working folder is now {cwd}. This replaces the Cwd and environment facts given earlier in this conversation; relative paths and shell commands resolve here."),
        "Keep the conversation goals and decisions, but treat earlier file contents, search results and Git observations as historical, not as evidence of this checkout. Check the target project instructions and Git status, and re-read the files needed for the next edit before continuing. A folder change alone does not transfer uncommitted changes.".to_owned(),
    ];
    head.extend(workspace_move_lines(target.get("move"), &cwd));
    if changed("environmentContext") {
        head.push(text_of(target.get("environmentContext")));
    }
    let head: Vec<String> = head.into_iter().filter(|line| !line.is_empty()).collect();
    let mut sections = vec![head.join("\n")];
    if changed("instructionFilesContext") {
        let files = text_of(target.get("instructionFilesContext"));
        sections.push(if files.is_empty() {
            "The new working folder has no instruction files: the previously provided instruction files no longer apply.".to_owned()
        } else {
            format!("The instruction files below replace all previously provided instruction files.\n\n{files}")
        });
    }
    if changed("coreMemoryContext") {
        let memory = text_of(target.get("coreMemoryContext"));
        sections.push(if memory.is_empty() {
            "The new working folder has no core memory: the previously provided core memory no longer applies.".to_owned()
        } else {
            format!("The core memory below replaces all previously provided core memory.\n\n{CORE_MEMORY_HEADING}{memory}")
        });
    }
    format!("<system-reminder>\n{}\n</system-reminder>", sections.join("\n\n"))
}

/// `snapshotPendingWorkspaceNotice(session)`.
pub fn workspace_notice(header: &Header) -> Option<Notice> {
    let pending = header.get("workspaceReroot").filter(|pending| truthy(pending))?;
    let content = workspace_content(pending.get("seen"), pending.get("target"));
    if content.is_empty() {
        return None;
    }
    Some(Notice { revision: revision_of(pending.get("revision")), content })
}

// ---- worktree setup -----------------------------------------------------------------------------

/// `snapshotPendingSetupNotice(session)`.
pub fn setup_notice(header: &Header) -> Option<Notice> {
    let pending = header.get("pendingSetupNotice")?;
    let content = pending.get("content").and_then(Value::as_str).filter(|content| !content.is_empty())?;
    Some(Notice { revision: revision_of(pending.get("revision")), content: content.to_owned() })
}

// ---- acknowledgement ----------------------------------------------------------------------------

/// `acknowledgePendingDeferredToolDelta(session, revision)`.
fn acknowledge_deferred(header: &mut Header, revision: i64, now: i64) -> bool {
    let current = match header.get("pendingDeferredToolDelta").filter(|delta| delta.is_object()) {
        Some(delta) => {
            let number = mixdog_js::to_number_of(delta.get("revision"));
            if number.is_nan() { 0.0 } else { number.max(0.0) }
        }
        None => 0.0,
    };
    if current == 0.0 || current != revision as f64 {
        return false;
    }
    header.shift_remove("pendingDeferredToolDelta");
    header.insert("updatedAt".into(), json!(now));
    true
}

/// `acknowledgePendingWorkflowNotice` / `acknowledgePendingOrchestrationModeNotice`: the switch of `revision` goes. It told of
/// `sections`.
fn acknowledge_switch(header: &mut Header, key: &str, revision: i64, sections: &[&str]) -> bool {
    let acknowledged = header.get(key).filter(|pending| truthy(pending)).is_some_and(|pending| revision_of(pending.get("revision")) == Some(revision));
    if acknowledged {
        header.shift_remove(key);
        notice::note_told(header, sections.iter().copied());
    }
    acknowledged
}

/// `acknowledgePendingWorkspaceNotice(session, revision)`: what the notice told is now what the model has seen.
fn acknowledge_workspace(header: &mut Header, revision: i64) -> bool {
    let Some(pending) = header.get("workspaceReroot").filter(|pending| truthy(pending)).cloned() else { return false };
    if revision_of(pending.get("revision")) != Some(revision) {
        return false;
    }
    let target = pending.get("target");
    let mut seen = pending.get("seen").and_then(Value::as_object).cloned().unwrap_or_default();
    if let Some(cwd) = target.and_then(|target| target.get("cwd")) {
        seen.insert("cwd".into(), cwd.clone());
    }
    let mut told = Vec::new();
    for slice in WORKSPACE_SLICES {
        if let Some(value) = target.and_then(|target| target.get(slice))
            && seen.insert(slice.into(), value.clone()).as_ref() != Some(value)
        {
            told.extend(match slice {
                "instructionFilesContext" => Some("instructionFiles"),
                "coreMemoryContext" => Some("coreMemory"),
                _ => None,
            });
        }
    }
    let mut next = pending.as_object().cloned().unwrap_or_default();
    next.insert("seen".into(), Value::Object(seen));
    header.insert("workspaceReroot".into(), Value::Object(next));
    notice::note_folder_told(header, &told);
    true
}

/// `acknowledgePendingSetupNotice(session, revision)`.
fn acknowledge_setup(header: &mut Header, revision: i64) -> bool {
    let acknowledged = header.get("pendingSetupNotice").is_some_and(|pending| revision_of(pending.get("revision")) == Some(revision));
    if acknowledged {
        header.shift_remove("pendingSetupNotice");
    }
    acknowledged
}

/// The folder of a prompt whose conversation tells another one, staged to be told.
fn folder_to_tell(cwd: &Value) -> Value {
    json!({ "version": 1, "revision": 1, "rootCwd": cwd, "seen": {}, "target": { "cwd": cwd } })
}

/// The staged working-folder change with nothing of it told; the prompt's folder, where a notice told one before the prompt
/// was composed anew.
fn retell_workspace(header: &Header) -> Option<HeaderChange> {
    let staged = header.get("workspaceReroot").filter(|pending| pending.is_object()).cloned().map(|mut pending| {
        pending["seen"] = json!({});
        pending
    });
    let pending = staged.or_else(|| notice::was_told(header, notice::FOLDER).then(|| folder_to_tell(header.get("cwd").unwrap_or(&Value::Null))))?;
    let mut change = HeaderChange::default();
    change.set.insert("workspaceReroot".into(), pending);
    Some(change)
}

/// Header: which MCP servers' instructions were given with their tools.
pub const MCP_INTRODUCED_KEYS: [&str; 2] = ["mcpInstructionsAnnounced", "mcpInstructionHashes"];

/// [`MCP_INTRODUCED_KEYS`], forgotten.
fn retell_mcp(header: &Header) -> Option<HeaderChange> {
    let unset: Vec<String> = MCP_INTRODUCED_KEYS.into_iter().filter(|key| header.contains_key(*key)).map(str::to_owned).collect();
    (!unset.is_empty()).then(|| HeaderChange { unset, ..HeaderChange::default() })
}

/// The header changes that have the model told again what its front does not say of the tools, the settings, the working folder
/// and the MCP servers: turns that may have told it left the conversation (a rewind, an undo, a fork).
pub fn retell(header: &Header) -> impl Iterator<Item = HeaderChange> {
    let tools = super::thread_switches::retell_tool_list(header);
    tools.into_iter().chain(retell_notices(header)).chain(retell_mcp(header))
}

/// [`retell`] of the settings and the working folder alone.
pub(crate) fn retell_notices(header: &Header) -> impl Iterator<Item = HeaderChange> {
    [notice::retell_change(header), retell_workspace(header)].into_iter().flatten()
}

/// Of the reminders a turn `carried`, those its input still tells as a compaction left it in the conversation (`kept`): a
/// compaction takes the settings notice out of it where the prompt it has rebuilt states the settings.
pub(crate) fn still_told(carried: Revisions, kept: Option<&Value>) -> Revisions {
    let Some(suffix) = kept.and_then(told_suffix) else { return Revisions::default() };
    Revisions { settings: carried.settings.filter(|_| suffix.contains(notice::NOTICE_OPEN)), ..carried }
}

/// The runtime's own suffix a message still ends with; `None` for a bare or trimmed prompt, which may still record the context
/// it no longer carries.
pub fn told_suffix(message: &Value) -> Option<&str> {
    let suffix = message.pointer("/meta/runtimeUserContext/suffix")?.as_str().filter(|suffix| !suffix.is_empty())?;
    let held = match message.get("content")? {
        Value::String(text) => text.ends_with(suffix),
        Value::Array(parts) => parts.last().and_then(|part| part.get("text")).and_then(Value::as_str) == Some(suffix),
        _ => false,
    };
    held.then_some(suffix)
}

/// The staged reminders `message` says as they stand now. One staged or reworded since is not in it and stays pending.
/// `mode_instructions`: the text of a mode switch that holds none.
pub fn told_by(message: &Value, header: &Header, mode_instructions: Option<&str>) -> Revisions {
    let Some(suffix) = told_suffix(message) else { return Revisions::default() };
    let staged = |notice: Option<Notice>| notice.filter(|notice| suffix.contains(&notice.content)).and_then(|notice| notice.revision);
    let orchestration = orchestration_notice(header).and_then(|mode| {
        let text = |instructions| super::thread_switches::mode_notice_text(&mode.mode, true, &[], instructions);
        let content = mode.overlay.clone().or_else(|| mode_instructions.map(text))?;
        mode.revision.filter(|_| suffix.contains(&content))
    });
    Revisions {
        settings: notice::snapshot_pending(header).filter(|(_, content)| suffix.contains(content)).map(|(revision, _)| revision),
        workflow: staged(workflow_notice(header)),
        orchestration,
        workspace: staged(workspace_notice(header)),
        setup: staged(setup_notice(header)),
        deferred: None,
    }
}

/// What the header of `heir`, whose prompt is its own, takes with the conversation of `source`: what its notices told, and the
/// heir's workflow, mode and folder to be told where they told another.
pub(crate) fn told_with_rows(source: &Header, heir: &Header) -> Header {
    use super::thread_switches::{current_mode, workflow_ref};
    let mut after = heir.clone();
    notice::keep_told(source, &mut after);
    let workflow = |header: &Header| workflow_ref(header.get("workflow").unwrap_or(&Value::Null));
    let (from, to) = (workflow(source), workflow(heir));
    if notice::was_told(source, "workflow") && !to.is_null() && from["id"] != to["id"] {
        after.insert("workflowSwitch".into(), json!({ "version": 1, "revision": 1, "from": from, "to": to }));
    }
    let (from, to) = (current_mode(source), current_mode(heir));
    if notice::was_told(source, "orchestration") && from != to {
        after.insert("orchestrationModeSwitch".into(), json!({ "version": 1, "revision": 1, "from": from, "to": to }));
    }
    let cwd = heir.get("cwd").unwrap_or(&Value::Null);
    if notice::was_told(source, notice::FOLDER) && workspace_notice(heir).is_none() && !same_workspace_path(&text_of(source.get("cwd")), &text_of(Some(cwd))) {
        after.insert("workspaceReroot".into(), folder_to_tell(cwd));
    }
    after.into_iter().filter(|(key, value)| heir.get(key) != Some(value)).collect()
}

/// What a turn whose message stays in the conversation acknowledges (`commitAskTurn`, `ask-turn-settle.mjs:148-164`, in Node's order: deferred
/// delta, workflow, settings, orchestration mode, working folder, setup): the header change, `None` when nothing
/// the turn carried is still pending at the revision it carried.
pub fn acknowledge(header: &Header, revisions: &Revisions, now: i64) -> Option<HeaderChange> {
    let mut after = header.clone();
    let mut acknowledged = false;
    if let Some(revision) = revisions.deferred {
        acknowledged |= acknowledge_deferred(&mut after, revision, now);
    }
    if let Some(revision) = revisions.workflow {
        acknowledged |= acknowledge_switch(&mut after, "workflowSwitch", revision, &["workflow", "orchestration"]);
    }
    if let Some(revision) = revisions.settings {
        acknowledged |= notice::acknowledge_pending(&mut after, revision);
    }
    if let Some(revision) = revisions.orchestration {
        acknowledged |= acknowledge_switch(&mut after, "orchestrationModeSwitch", revision, &["orchestration"]);
    }
    if let Some(revision) = revisions.workspace {
        acknowledged |= acknowledge_workspace(&mut after, revision);
    }
    if let Some(revision) = revisions.setup {
        acknowledged |= acknowledge_setup(&mut after, revision);
    }
    if !acknowledged {
        return None;
    }
    let set: Header = after.iter().filter(|(key, value)| header.get(*key) != Some(*value)).map(|(key, value)| (key.clone(), value.clone())).collect();
    let unset: Vec<String> = header.keys().filter(|key| !after.contains_key(*key)).cloned().collect();
    Some(HeaderChange { set, unset, patch: Default::default() })
}
