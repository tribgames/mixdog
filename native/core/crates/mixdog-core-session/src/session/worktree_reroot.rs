//! The session's pending workspace re-root, as pure reads over a header and the two system
//! messages that carry the prompt: the staged re-root state (`session.workspaceReroot`), its
//! application and the `# Session` block rebuild on a route change, and the in-place re-root of a
//! session without a conversation. The reads are pure; [`PromptReroot`] is the one
//! writer, landing the in-place re-root with its undo.

use std::sync::Arc;

use mixdog_core_api::ids::ThreadId;
use mixdog_core_ports::ports::threads::ThreadState;
use mixdog_core_prompt::prompt::blocks::SystemBlocks;
use mixdog_js::js_trim;
use mixdog_js::value_to_string;
use mixdog_scm::error::ScmFailure;
use mixdog_store::schema::record::Header;
use mixdog_store::schema::record::HeaderChange;
use serde_json::Map;
use serde_json::Value;

use super::worktree_host::Undo;
use super::worktree_host_impl::WorkspaceContext;
use super::worktree_host_impl::port;
use super::worktree_host_impl::staged_reroot;
use super::worktree_state::plain;
use super::worktree_state::same_path;
use crate::session::SessionDirectory;
use crate::session::reminders::WORKSPACE_SLICES;

const SEPARATOR: &str = "\n\n---\n\n";
const CORE_MEMORY_HEADING: &str = "# Core Memory\n";
const PROJECT_INSTRUCTIONS_HEADING: &str = "# Project Instructions\n";
const INSTRUCTION_FILES_HEADING: &str = "# Instruction Files";

/// `session.workspaceReroot`: the workspace change staged on a session that has a conversation.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingReroot {
    pub revision: u64,
    /// The Cwd the system prompt stays rooted at until the change is applied.
    pub root_cwd: Option<String>,
    /// What the model has been told.
    pub seen: Value,
    /// The current workspace, applied to the prompt at the next re-root.
    pub target: Value,
}

/// The prompt as stored: the header, and the content of the `tier3` and `env` system messages
/// (`None` when the message does not exist).
#[derive(Debug, Clone, Copy)]
pub struct PromptView<'a> {
    pub header: &'a Header,
    pub tier3: Option<&'a str>,
    pub env: Option<&'a str>,
}

/// What a re-root changes: the header change, and the new content of each system message that
/// differs (one that did not exist is created with it, an empty `tier3` one goes).
#[derive(Debug, Clone, PartialEq)]
pub struct PromptRewrite {
    pub change: HeaderChange,
    pub tier3: Option<String>,
    pub env: Option<String>,
}

use mixdog_js::truthy;

/// `session.workspaceReroot`, or `None` when no change is staged.
pub fn pending_workspace_reroot(header: &Header) -> Option<PendingReroot> {
    let pending = header.get("workspaceReroot").filter(|value| truthy(value))?;
    let field = |key: &str| pending.get(key).cloned().unwrap_or(Value::Null);
    Some(PendingReroot {
        revision: pending.get("revision").and_then(Value::as_u64).unwrap_or(0),
        root_cwd: pending.get("rootCwd").and_then(Value::as_str).map(str::to_owned),
        seen: field("seen"),
        target: field("target"),
    })
}

fn joined(parts: &[&str]) -> String {
    parts.iter().filter(|part| !js_trim(part).is_empty()).copied().collect::<Vec<_>>().join(SEPARATOR)
}

/// `joinBp3Parts`: each part trimmed.
fn joined_trimmed(parts: &[&str]) -> String {
    parts.iter().map(|part| js_trim(part)).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(SEPARATOR)
}

/// Where a heading-led slice starts in a BP3 join: `(cut, start)`.
fn slice_at(text: &str, heading: &str) -> Option<(usize, usize)> {
    if text.starts_with(heading) {
        return Some((0, 0));
    }
    let at = text.find(&format!("{SEPARATOR}{heading}"))?;
    Some((at, at + SEPARATOR.len()))
}

/// Where the last heading-led slice starts in a BP3 join: `(cut, start)`.
/// Trailing slices use `rfind` so an identical heading inside an earlier repository instruction
/// body is not mistaken for the harness-appended section.
fn last_slice_at(text: &str, heading: &str) -> Option<(usize, usize)> {
    if let Some(at) = text.rfind(&format!("{SEPARATOR}{heading}")) {
        return Some((at, at + SEPARATOR.len()));
    }
    text.starts_with(heading).then_some((0, 0))
}

/// A BP3 core's `(head, instructionFiles, projectInstructions, memory)`, each empty when absent.
fn split_core(core: &str, has_project_instructions: bool) -> (String, String, String, String) {
    let mut head = core.to_owned();
    let mut memory = String::new();
    if let Some((cut, start)) = slice_at(&head, CORE_MEMORY_HEADING) {
        memory = head[start..].to_owned();
        head.truncate(cut);
        if let Some(legacy) = memory.find(&format!("{SEPARATOR}{INSTRUCTION_FILES_HEADING}")) {
            let instructions = memory[legacy + SEPARATOR.len()..].to_owned();
            memory.truncate(legacy);
            head = if head.is_empty() { instructions } else { format!("{head}{SEPARATOR}{instructions}") };
        }
    }
    let mut project_instructions = String::new();
    if has_project_instructions && let Some((cut, start)) = last_slice_at(&head, PROJECT_INSTRUCTIONS_HEADING) {
        project_instructions = head[start..].to_owned();
        head.truncate(cut);
    }
    let mut instruction_files = String::new();
    if let Some((cut, start)) = slice_at(&head, INSTRUCTION_FILES_HEADING) {
        instruction_files = head[start..].to_owned();
        head.truncate(cut);
    }
    (head, instruction_files, project_instructions, memory)
}

/// `replaceWorkspaceCoreSlices`: `None` keeps a slice, an empty string drops it.
fn replace_core_slices(core: &str, memory_slice: Option<&str>, instruction_slice: Option<&str>, has_project_instructions: bool) -> String {
    let (head, mut instruction_files, project_instructions, mut memory) = split_core(core, has_project_instructions);
    if let Some(value) = memory_slice {
        let value = js_trim(value);
        memory = if value.is_empty() { String::new() } else { format!("{CORE_MEMORY_HEADING}{value}") };
    }
    if let Some(value) = instruction_slice {
        instruction_files = js_trim(value).to_owned();
    }
    joined(&[&head, &instruction_files, &project_instructions, &memory])
}

/// `replaceWorkspaceEnvironment`: the facts that lead the environment tail; `None` keeps them.
fn replace_environment(tail: &str, facts: Option<&str>) -> String {
    let Some(facts) = facts else { return tail.to_owned() };
    let mut parts: Vec<String> = if tail.is_empty() { Vec::new() } else { tail.split(SEPARATOR).map(str::to_owned).collect() };
    let facts = js_trim(facts).to_owned();
    match parts.first_mut() {
        Some(first) if first.starts_with("- ") => *first = facts,
        _ => parts.insert(0, facts),
    }
    parts.iter().filter(|part| !js_trim(part).is_empty()).cloned().collect::<Vec<_>>().join(SEPARATOR)
}

/// `sessionModelDisplay`.
fn model_display(model: &str) -> String {
    let text = js_trim(model);
    if text.is_empty() {
        return String::new();
    }
    // `-\d{4}-\d{2}-\d{2}$`
    let bytes = text.as_bytes();
    let dated = bytes.len() >= 11 && {
        let tail = &bytes[bytes.len() - 11..];
        tail.iter().enumerate().all(|(i, b)| if matches!(i, 0 | 5 | 8) { *b == b'-' } else { b.is_ascii_digit() })
    };
    let text = if dated { &text[..text.len() - 11] } else { text };
    let text = match text.get(..4) {
        Some(prefix) if prefix.eq_ignore_ascii_case("gpt-") => format!("GPT-{}", &text[4..]),
        _ => text.to_owned(),
    };
    // `(?:^|-)([a-z])` upper-cased, globally.
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        if at == 0 && chars[0].is_ascii_lowercase() {
            out.push(chars[0].to_ascii_uppercase());
            at = 1;
        } else if chars[at] == '-' && chars.get(at + 1).is_some_and(char::is_ascii_lowercase) {
            out.push('-');
            out.push(chars[at + 1].to_ascii_uppercase());
            at += 2;
        } else {
            out.push(chars[at]);
            at += 1;
        }
    }
    out
}

fn text_of<'a>(header: &'a Header, key: &str) -> &'a str {
    header.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// `buildSessionStartBlock(session, cwd)`.
fn session_start_block(header: &Header, cwd: &str) -> String {
    if mixdog_store::agent_mode::is_agent_owner(header) {
        return String::new();
    }
    let session_cwd = header.get("cwd").filter(|v| truthy(v)).map(value_to_string).unwrap_or_default();
    let effective = js_trim(if cwd.is_empty() { &session_cwd } else { cwd }).to_owned();
    let mut lines = vec!["# Session".to_owned()];
    if !effective.is_empty() {
        lines.push(format!("Cwd: {effective}"));
    }
    let model = model_display(header.get("model").filter(|v| truthy(v)).map(value_to_string).as_deref().unwrap_or_default());
    if !model.is_empty() {
        lines.push(format!("Model: {model}"));
    }
    if lines.len() > 1 { lines.join("\n") } else { String::new() }
}

/// The prompt while it is rewritten: the header fields and the two system messages.
struct Working {
    environment: Option<String>,
    core: Option<String>,
    tier3: Option<String>,
    env: Option<String>,
    split: bool,
    has_project_instructions: bool,
    change: HeaderChange,
    injected: bool,
}

impl Working {
    fn new(view: &PromptView) -> Self {
        let string = |key: &str| view.header.get(key).and_then(Value::as_str).map(str::to_owned);
        Self {
            environment: string("bp3EnvironmentContext"),
            core: string("bp3CoreContext"),
            tier3: view.tier3.map(str::to_owned),
            env: view.env.map(str::to_owned),
            split: view.header.get("bp3EnvSplit") == Some(&Value::Bool(true)),
            has_project_instructions: view.header.get("bp3HasProjectInstructions") == Some(&Value::Bool(true)),
            change: HeaderChange { set: Map::new(), unset: Vec::new(), patch: Default::default() },
            injected: false,
        }
    }

    /// `rerootSessionWorkspace` without its trailing refresh.
    fn reroot(&mut self, target: &Value) {
        let slice = |key: &str| target.get(key).map(|v| js_trim(&value_to_string(v)).to_owned());
        if let Some(environment) = &self.environment {
            self.environment = Some(replace_environment(environment, slice("environmentContext").as_deref()));
        }
        let (memory, instructions) = (slice("coreMemoryContext"), slice("instructionFilesContext"));
        if self.split {
            // A view may leave out a `tier3` message the header holds; a prompt without one gets it with the slices.
            if self.tier3.is_some() || self.core.is_none() {
                let tier3 = self.tier3.as_deref().unwrap_or_default();
                let next = replace_core_slices(tier3, memory.as_deref(), instructions.as_deref(), self.has_project_instructions);
                if self.tier3.is_some() || !next.is_empty() {
                    self.tier3 = Some(next.clone());
                    self.core = Some(next);
                }
            }
        } else if let Some(core) = &self.core {
            self.core = Some(replace_core_slices(core, memory.as_deref(), instructions.as_deref(), self.has_project_instructions));
        }
    }

    /// `refreshSessionBp3Environment(session, requestedCwd)`.
    fn refresh(&mut self, header: &Header, cwd: &str) {
        if self.split {
            let Some(environment) = &self.environment else { return };
            let block = session_start_block(header, cwd);
            let content = joined_trimmed(&[&block, environment]);
            if self.env.is_some() || !content.is_empty() {
                self.env = Some(content);
            }
        } else {
            let (Some(_), Some(core)) = (&self.tier3, &self.core) else { return };
            let block = session_start_block(header, cwd);
            let environment = self.environment.clone().unwrap_or_default();
            self.tier3 = Some(joined_trimmed(&[core, &block, &environment]));
        }
        self.injected = true;
    }

    fn finish(mut self, view: &PromptView, dropped_pending: bool) -> PromptRewrite {
        if self.split && self.core.as_deref() == Some("") && !text_of(view.header, "bp3CoreContext").is_empty() {
            self.core = None;
            self.change.unset.push("bp3CoreContext".to_owned());
        }
        let mut set = |key: &str, value: Option<String>| {
            if let Some(value) = value.filter(|v| view.header.get(key).and_then(Value::as_str) != Some(v)) {
                self.change.set.insert(key.to_owned(), Value::String(value));
            }
        };
        let (environment, core) = (self.environment.clone(), self.core.clone());
        set("bp3EnvironmentContext", environment);
        set("bp3CoreContext", core);
        if self.injected && view.header.get("sessionStartMetaInjected") != Some(&Value::Bool(true)) {
            self.change.set.insert("sessionStartMetaInjected".to_owned(), Value::Bool(true));
        }
        if dropped_pending {
            self.change.unset.push("workspaceReroot".to_owned());
        }
        let differs = |new: &Option<String>, old: Option<&str>| new.as_deref().filter(|n| Some(*n) != old).map(str::to_owned);
        PromptRewrite { tier3: differs(&self.tier3, view.tier3), env: differs(&self.env, view.env), change: self.change }
    }
}

/// The prompt rewrite for a route update: when the route changed (`route_changed`) a staged
/// workspace change is applied first (a new route starts a cold cache), then the `# Session` block
/// is rebuilt for the session's cwd. A staged change that stays keeps the prompt rooted at its
/// `rootCwd`.
pub fn route_prompt_refresh(view: &PromptView, route_changed: bool) -> PromptRewrite {
    let mut working = Working::new(view);
    let pending = pending_workspace_reroot(view.header);
    let applied = route_changed && pending.is_some();
    if let (true, Some(pending)) = (applied, &pending) {
        working.reroot(&pending.target);
    }
    let session_cwd = view.header.get("cwd").filter(|v| truthy(v)).map(value_to_string).unwrap_or_default();
    let cwd = match (&pending, applied) {
        (Some(pending), false) => pending.root_cwd.clone().filter(|c| !c.is_empty()).unwrap_or(session_cwd),
        _ => session_cwd,
    };
    working.refresh(view.header, &cwd);
    working.finish(view, applied)
}

/// The workspace the prompt presents now, read back from the
/// blocks: `{cwd, environmentContext, coreMemoryContext, instructionFilesContext}`. The core is
/// the `tier3` message in the split layout and `bp3CoreContext` in the combined one; the Cwd is
/// the `# Session` block's, else the environment facts'. Pure.
pub fn presented_workspace(view: &PromptView) -> Value {
    static SESSION_CWD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static WORKER_CWD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let session_cwd = SESSION_CWD.get_or_init(|| regex::Regex::new(r"(?:^|\n)# Session\nCwd: ([^\n]+)").expect("static regex"));
    let worker_cwd = WORKER_CWD.get_or_init(|| regex::Regex::new(r"(?:^|\n)- Cwd: ([^\n]+?) — the active Project root").expect("static regex"));

    let split = view.header.get("bp3EnvSplit") == Some(&Value::Bool(true));
    let has_project_instructions = view.header.get("bp3HasProjectInstructions") == Some(&Value::Bool(true));
    let core = if split { view.tier3.unwrap_or_default() } else { text_of(view.header, "bp3CoreContext") };
    let facts = text_of(view.header, "bp3EnvironmentContext").split(SEPARATOR).next().unwrap_or_default();
    let (_, instruction_files, _, memory) = split_core(core, has_project_instructions);
    let prompt_text = [view.env.unwrap_or_default(), view.tier3.unwrap_or_default()].join("\n");
    let cwd = session_cwd.captures(&prompt_text).or_else(|| worker_cwd.captures(facts)).map(|found| js_trim(&found[1]).to_owned());
    let mut presented = Map::new();
    presented.insert("cwd".into(), cwd.map_or(Value::Null, Value::String));
    presented.insert("environmentContext".into(), Value::String(if facts.starts_with("- ") { js_trim(facts).to_owned() } else { String::new() }));
    presented.insert(
        "coreMemoryContext".into(),
        Value::String(if memory.is_empty() { String::new() } else { js_trim(&memory[CORE_MEMORY_HEADING.len()..]).to_owned() }),
    );
    presented.insert("instructionFilesContext".into(), Value::String(js_trim(&instruction_files).to_owned()));
    Value::Object(presented)
}

/// The staged change of a fork that keeps `source`'s prompt and starts in the folder `heir` names: the source's own where it is
/// in that folder, else one whose slices are still to be composed ([`lacks_slices`]). `None` when the prompt names the folder
/// and nothing else was told.
pub fn heir_reroot(source: &Header, heir: &Header) -> Option<Value> {
    let prior = source.get("workspaceReroot").filter(|pending| truthy(pending));
    let cwd = text_of(heir, "cwd");
    let blocks = SystemBlocks::from_header(source);
    let presented = presented_workspace(&PromptView { header: source, tier3: blocks.core.as_deref(), env: blocks.env.as_deref() });
    if cwd.is_empty() || (prior.is_none() && presented["cwd"].as_str().is_none_or(|named| same_path(named, cwd))) {
        return None;
    }
    if prior.is_some() && same_path(text_of(source, "cwd"), cwd) {
        return prior.cloned();
    }
    let mut staged = staged_reroot(prior, &presented, cwd, &WorkspaceContext::default(), None);
    if let Some(target) = staged["target"].as_object_mut() {
        for slice in WORKSPACE_SLICES {
            target.shift_remove(slice);
        }
    }
    Some(staged)
}

/// Whether the staged change of `header` is still to be told and names its folder without what a prompt says of it.
pub fn lacks_slices(header: &Header) -> bool {
    crate::session::reminders::workspace_notice(header).is_some()
        && header
            .get("workspaceReroot")
            .and_then(|pending| pending.get("target"))
            .is_some_and(|target| WORKSPACE_SLICES.iter().all(|slice| target.get(slice).is_none()))
}

/// What stays staged of `header`'s workspace change once its prompt was rebuilt in its folder: nothing, or, where the model
/// was not told of the move yet, the move alone.
pub fn rebuilt_reroot(header: &Header) -> Option<Value> {
    crate::session::reminders::workspace_notice(header)?;
    let mut pending = header.get("workspaceReroot")?.clone();
    let cwd = pending["target"]["cwd"].clone();
    for side in ["seen", "target"] {
        if let Some(side) = pending.get_mut(side).and_then(Value::as_object_mut) {
            side.retain(|key, _| !WORKSPACE_SLICES.contains(&key.as_str()));
        }
    }
    pending["rootCwd"] = cwd;
    Some(pending)
}

/// The workspace refresh of a session without a user conversation:
/// a staged change is applied first (which drops it), then the
/// prompt is re-rooted at `cwd` in place: environment facts, project
/// memory and instruction files are replaced (`None` keeps a slice, an empty one drops it) and the
/// `# Session` block is rebuilt for `cwd`. The intermediate `# Session` refresh of the staged
/// change is not kept: the final one rebuilds the same blocks from the same fields.
pub fn in_place_reroot(view: &PromptView, cwd: &str, context: &WorkspaceContext) -> PromptRewrite {
    let mut working = Working::new(view);
    let pending = pending_workspace_reroot(view.header);
    if let Some(pending) = &pending {
        working.reroot(&pending.target);
    }
    let mut target = Map::new();
    for (key, slice) in [
        ("environmentContext", &context.environment_context),
        ("coreMemoryContext", &context.core_memory_context),
        ("instructionFilesContext", &context.instruction_files_context),
    ] {
        if let Some(slice) = slice {
            target.insert(key.to_owned(), Value::String(slice.clone()));
        }
    }
    working.reroot(&Value::Object(target));
    working.refresh(view.header, cwd);
    working.finish(view, pending.is_some())
}

/// The in-place re-root of the prompt stored in `header` as one header change (the rewritten
/// fields and the `tier3` / `env` blocks that differ, under the [`SystemBlocks`] keys), and the
/// change that puts back every key it touches as `header` had it (Node's `snapshotPrompt`).
pub fn in_place_reroot_patch(header: &Header, cwd: &str, context: &WorkspaceContext) -> (HeaderChange, HeaderChange) {
    let blocks = SystemBlocks::from_header(header);
    let rewrite = in_place_reroot(&PromptView { header, tier3: blocks.core.as_deref(), env: blocks.env.as_deref() }, cwd, context);
    let mut next = blocks.clone();
    if let Some(core) = rewrite.tier3 {
        next.core = Some(core).filter(|core| !core.is_empty());
    }
    if let Some(env) = rewrite.env {
        next.env = Some(env);
    }
    let mut change = rewrite.change;
    let written = next.change_from(&blocks);
    change.set.extend(written.set);
    for key in written.unset {
        if !change.unset.contains(&key) {
            change.unset.push(key);
        }
    }
    let mut undo = HeaderChange { set: Map::new(), unset: Vec::new(), patch: Default::default() };
    for key in change.set.keys().chain(change.unset.iter()) {
        match header.get(key) {
            Some(value) => {
                undo.set.insert(key.clone(), value.clone());
            }
            None if !undo.unset.contains(key) => undo.unset.push(key.clone()),
            None => {}
        }
    }
    (change, undo)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_without_a_core_takes_the_slices_of_its_new_folder_and_loses_them_with_it() {
        let object = |value: Value| value.as_object().cloned().unwrap();
        let staged = |header: &Header, memory: &str, files: &str| {
            let mut header = header.clone();
            let target = serde_json::json!({ "cwd": "/p", "environmentContext": "- facts", "coreMemoryContext": memory, "instructionFilesContext": files });
            header.insert("workspaceReroot".into(), serde_json::json!({ "revision": 1, "rootCwd": "/bare", "seen": {}, "target": target }));
            header
        };
        let applied = |header: &Header, change: HeaderChange| {
            let mut next = header.clone();
            next.extend(change.set);
            for key in change.unset {
                next.shift_remove(&key);
            }
            next
        };
        let bare = object(serde_json::json!({
            "cwd": "/bare", "bp3EnvSplit": true, "promptBase": "base", "bp3EnvironmentContext": "- facts", "promptEnv": "# Session\nCwd: /bare\n\n---\n\n- facts",
        }));
        let core = "# Instruction Files\nrules\n\n---\n\n# Core Memory\nremember";

        let context = |memory: &str, files: &str| WorkspaceContext {
            environment_context: None,
            core_memory_context: Some(memory.into()),
            instruction_files_context: Some(files.into()),
        };
        let (change, undo) = in_place_reroot_patch(&bare, "/p", &context("remember", "# Instruction Files\nrules"));
        let moved = applied(&bare, change);
        assert_eq!(moved["bp3CoreContext"], core);
        assert_eq!(applied(&moved, undo), bare);
        assert!(!applied(&bare, in_place_reroot_patch(&bare, "/q", &context("", "")).0).contains_key("bp3CoreContext"), "nothing to say, no block");
        let back = applied(&moved, in_place_reroot_patch(&moved, "/bare", &context("", "")).0);
        assert!(!back.contains_key("bp3CoreContext"), "no empty block stays");

        let waiting = staged(&bare, "remember", "# Instruction Files\nrules");
        let rewrite = route_prompt_refresh(&PromptView { header: &waiting, tier3: None, env: waiting["promptEnv"].as_str() }, true);
        assert_eq!(rewrite.tier3.as_deref(), Some(core));
        let routed = applied(&waiting, rewrite.change);
        assert!(routed["bp3CoreContext"] == core && !routed.contains_key("workspaceReroot"));
        // The route write views only the header: a core it holds is the block's own rewrite to change.
        let unseen = staged(&moved, "other", "");
        let rewrite = route_prompt_refresh(&PromptView { header: &unseen, tier3: None, env: None }, true);
        assert!(rewrite.tier3.is_none() && !rewrite.change.set.contains_key("bp3CoreContext"));
    }

    #[test]
    fn reroot_preserves_project_instructions_when_replacing_workspace_slices() {
        let core = "# Lead\n\n---\n\n# Instruction Files\nold repo\n\n---\n\n# Project Instructions\n\ncommon + proj\n\n---\n\n# Core Memory\nold mem";
        let updated = replace_core_slices(core, Some("new mem"), Some("# Instruction Files\nnew repo"), true);
        assert_eq!(
            updated,
            "# Lead\n\n---\n\n# Instruction Files\nnew repo\n\n---\n\n# Project Instructions\n\ncommon + proj\n\n---\n\n# Core Memory\nnew mem"
        );
        let cleared = replace_core_slices(core, Some(""), Some(""), true);
        assert_eq!(cleared, "# Lead\n\n---\n\n# Project Instructions\n\ncommon + proj");

        let colliding = "# Lead\n\n---\n\n# Instruction Files\nold repo\n\n---\n\n# Project Instructions\ninside agents md\n\n---\n\n# Project Instructions\n\nreal harness proj\n\n---\n\n# Core Memory\nold mem";
        let replaced = replace_core_slices(colliding, Some("new mem"), Some("# Instruction Files\nnew repo"), true);
        assert_eq!(
            replaced,
            "# Lead\n\n---\n\n# Instruction Files\nnew repo\n\n---\n\n# Project Instructions\n\nreal harness proj\n\n---\n\n# Core Memory\nnew mem"
        );

        let fake_only = "# Lead\n\n---\n\n# Instruction Files\nold repo\n\n---\n\n# Project Instructions\ninside agents md\n\n---\n\n# Core Memory\nold mem";
        let without_harness = replace_core_slices(fake_only, Some("new mem"), Some("# Instruction Files\nnew repo"), false);
        assert_eq!(without_harness, "# Lead\n\n---\n\n# Instruction Files\nnew repo\n\n---\n\n# Core Memory\nnew mem");

        let header = serde_json::json!({ "bp3CoreContext": fake_only }).as_object().cloned().unwrap();
        let presented = presented_workspace(&PromptView { header: &header, tier3: None, env: None });
        assert_eq!(presented["instructionFilesContext"], "# Instruction Files\nold repo\n\n---\n\n# Project Instructions\ninside agents md");
    }
}

/// `HostRuntime::reroot_prompt`: the in-place re-root of a loaded session's prompt, landed in one
/// durable header patch; the undo is one patch putting the touched keys back.
pub struct PromptReroot {
    directory: Arc<SessionDirectory>,
    threads: Arc<dyn ThreadState>,
    surface: mixdog_core_base::surface::SurfaceGeneration,
}
impl PromptReroot {
    pub fn new(directory: Arc<SessionDirectory>, threads: Arc<dyn ThreadState>) -> Self {
        Self { directory, threads, surface: mixdog_core_base::surface::SurfaceGeneration::default() }
    }

    /// The surface generation a workspace transition moves (`invalidateCaches()`: the transition's commit and its
    /// undo both end in it, `transition-steps.mjs:166,180,215,229`).
    pub fn with_surface(mut self, surface: mixdog_core_base::surface::SurfaceGeneration) -> Self {
        self.surface = surface;
        self
    }

    /// Re-roots the prompt of `session_id` at `cwd` with `context`'s slices. Rejects when the
    /// session is not loaded or the save fails (nothing changed then).
    pub async fn reroot(&self, session_id: &str, cwd: &str, context: &WorkspaceContext) -> Result<Undo, ScmFailure> {
        let thread = ThreadId::from(session_id);
        self.surface.bump();
        let header = self.directory.handle(&thread).map(|handle| handle.cell.header.load_full()).ok_or_else(|| plain("session: the session is not loaded"))?;
        let (change, back) = in_place_reroot_patch(&header, cwd, context);
        if change.set.is_empty() && change.unset.is_empty() {
            let nothing: Undo = Box::new(|| Box::pin(async { Ok(()) }));
            return Ok(nothing);
        }
        self.threads.patch_header(&thread, change.set, change.unset).await.map_err(port)?;
        let threads = self.threads.clone();
        let surface = self.surface.clone();
        let undo: Undo = Box::new(move || {
            Box::pin(async move {
                let undone = threads.patch_header(&thread, back.set, back.unset).await.map_err(port);
                surface.bump();
                undone
            })
        });
        Ok(undo)
    }
}
