//! A conversation's prompt over the real composition: what an edit of its sources, a move and a rebuild leave of it.
#![allow(clippy::disallowed_methods, reason = "test setup writes temporary fixture files")]

use std::path::Path;

use mixdog_core_prompt::prompt::notice::{acknowledge_pending, snapshot_pending};
use mixdog_core_session::session::reminders::workspace_notice;

use super::*;
use crate::run_host::prompt_rebuild::tests::composer_with;

const THREAD: &str = "t-kept";

struct World {
    data: tempfile::TempDir,
    alpha: tempfile::TempDir,
    beta: tempfile::TempDir,
    store: Arc<Store>,
    host: Arc<LeadSurfaceHost>,
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
    std::fs::write(path, text).expect("file");
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

impl World {
    fn new(extra: Value) -> Self {
        let (data, alpha, beta) = (tempfile::tempdir().expect("data"), tempfile::tempdir().expect("alpha"), tempfile::tempdir().expect("beta"));
        write(&alpha.path().join(".mixdog/project.id"), "alpha");
        write(&beta.path().join(".mixdog/project.id"), "beta");
        write(&data.path().join("projects/alpha.md"), "Alpha rule.");
        write(&data.path().join("projects/beta.md"), "Beta rule.");
        let mut header = json!({
            "id": THREAD, "owner": "cli", "provider": "anthropic", "model": "claude-sonnet-4-5", "toolMode": "lead", "toolSpec": "full",
            "callerDisallowedTools": [], "tools": [], "cwd": text(alpha.path()),
            "promptIdentity": { "systemPrompt": "", "skipAgentRules": false, "profileSkip": {}, "agent": null },
        })
        .as_object()
        .cloned()
        .expect("header");
        header.extend(extra.as_object().cloned().expect("extra"));
        let store = Arc::new(Store(Mutex::new(header)));
        let prompt = Arc::new(composer_with(data.path(), json!({ "instructionFiles": "off" })));
        let host = host_with_harness(store.clone(), prompt, ScriptedGates::new(GateSnapshot::default()), vec![stub_tool("read")]);
        Self { data, alpha, beta, store, host }
    }

    fn bot(id: &str) -> Self {
        let world = Self::new(json!({
            "sessionMode": "agent",
            "promptIdentity": { "systemPrompt": "", "skipAgentRules": false, "profileSkip": {}, "agent": id },
        }));
        world.write(&format!("agents/{id}/AGENT.md"), "First job.");
        world.write(&format!("agents/{id}/PERSONA.md"), "Calm voice.");
        world
    }

    fn write(&self, file: &str, text: &str) {
        write(&self.data.path().join(file), text);
    }

    fn remove(&self, file: &str) {
        std::fs::remove_file(self.data.path().join(file)).expect("removed");
    }

    fn header(&self) -> Header {
        self.store.0.lock().expect("store").clone()
    }

    fn set(&self, keys: Value) {
        self.store.0.lock().expect("store").extend(keys.as_object().cloned().expect("keys"));
    }

    fn prompt(&self) -> String {
        prompt_text(&self.header())
    }

    async fn start(&self, conversation: bool) {
        self.host.reconcile(&ThreadId::from(THREAD), conversation).await.expect("the turn start");
    }

    /// The first turn, sent: its cache is warm from here on.
    async fn sent(&self) {
        self.start(false).await;
        self.set(json!({ "lastProviderSendAt": 1, "providerCacheOpts": { "cacheStrategy": { "messages": "1h" } } }));
        assert_eq!(self.turn().await, "", "nothing changed yet");
    }

    /// A later turn's start: the settings notice it carries, accepted.
    async fn turn(&self) -> String {
        self.start(true).await;
        let mut header = self.store.0.lock().expect("store");
        let Some((revision, told)) = snapshot_pending(&header) else { return String::new() };
        assert!(acknowledge_pending(&mut header, revision));
        told
    }
}

/// The first request is made from the rules, project instructions, profile and model as they are when it is sent.
#[tokio::test(flavor = "multi_thread")]
async fn an_empty_chats_first_request_follows_every_source_of_its_prompt() {
    let world = World::new(json!({}));
    world.start(false).await;
    assert!(world.prompt().contains("# Edit Authoring") && world.prompt().contains("Alpha rule."), "{}", world.prompt());
    let mut missed = Vec::new();
    world.write("rules/shared/user-house.md", "House rule.");
    world.start(false).await;
    if !world.prompt().contains("House rule.") {
        missed.push("a custom rule");
    }
    world.write("rules/lead/LEAD.md", "Edited lead rules.");
    world.start(false).await;
    if !world.prompt().contains("Edited lead rules.") {
        missed.push("a shipped rule");
    }
    world.write("projects/alpha.md", "Second alpha rule.");
    world.start(false).await;
    if !world.prompt().contains("Second alpha rule.") {
        missed.push("project instructions");
    }
    world.set(json!({ "provider": "openai-oauth", "model": "gpt-5.5" }));
    world.start(false).await;
    if !world.prompt().contains("# Patch Authoring") || world.prompt().contains("# Edit Authoring") {
        missed.push("the model");
    }
    let bot = World::bot("helper");
    bot.start(false).await;
    assert!(bot.prompt().contains("First job.") && bot.prompt().contains("Calm voice."), "{}", bot.prompt());
    bot.write("agents/helper/AGENT.md", "Second job.");
    bot.start(false).await;
    if !bot.prompt().contains("Second job.") {
        missed.push("a bot's AGENT.md");
    }
    bot.write("agents/helper/PERSONA.md", "Loud voice.");
    bot.start(false).await;
    if !bot.prompt().contains("Loud voice.") {
        missed.push("a bot's PERSONA.md");
    }
    assert!(missed.is_empty(), "the first request keeps the old prompt after an edit of: {missed:?}");
}

/// A warm conversation is told once of an edited or deleted file of the harness, its prefix untouched, and the next rebuilt
/// prompt carries it.
#[tokio::test(flavor = "multi_thread")]
async fn an_edited_file_of_the_harness_is_told_once_and_taken_by_the_next_rebuild() {
    for (file, bot) in [
        ("projects/common.md", false),
        ("projects/alpha.md", false),
        ("rules/shared/user-house.md", false),
        ("agents/helper/AGENT.md", true),
        ("agents/helper/PERSONA.md", true),
    ] {
        let world = if bot { World::bot("helper") } else { World::new(json!({})) };
        world.write(file, "Rule before.");
        world.sent().await;
        let held = prefix(&world.header());
        assert!(world.prompt().contains("Rule before."), "{file}");

        world.write(file, "Rule after.");
        let told = world.turn().await;
        assert!(told.contains("+ Rule after."), "{file}: {told:?}");
        assert_eq!(world.turn().await, "", "{file}: told once");
        assert_eq!(prefix(&world.header()), held, "{file}: the warm prefix stands");

        world.set(json!({ "compactionFoldPending": true }));
        assert_eq!(world.turn().await, "", "{file}: the rebuilt prompt says it");
        assert!(world.prompt().contains("Rule after.") && !world.prompt().contains("Rule before."), "{file}");
        world.set(json!({ "lastProviderSendAt": 1 }));

        if !file.ends_with("AGENT.md") {
            world.remove(file);
            let told = world.turn().await;
            assert!(told.contains("No longer applies: \"Rule after.\" in your system prompt."), "{file}: {told:?}");
            assert_eq!(world.turn().await, "", "{file}: withdrawn once");
        }
    }
}

/// Holds `path` so that it cannot be read while the guard lives.
#[cfg(windows)]
fn locked(path: &Path) -> impl Drop {
    use std::os::windows::fs::OpenOptionsExt;
    struct Lock(#[allow(dead_code, reason = "held open")] std::fs::File);
    impl Drop for Lock {
        fn drop(&mut self) {}
    }
    Lock(std::fs::OpenOptions::new().read(true).share_mode(0).open(path).expect("locked"))
}

/// A file that is there but cannot be read as text is no deletion: what it said stands, in the conversation and in the next
/// rebuilt prompt.
#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_file_keeps_what_it_said() {
    let mut lost = Vec::new();
    for (file, bot) in [
        ("projects/common.md", false),
        ("projects/alpha.md", false),
        ("rules/shared/user-house.md", false),
        ("agents/helper/AGENT.md", true),
        ("agents/helper/PERSONA.md", true),
    ] {
        let world = if bot { World::bot("helper") } else { World::new(json!({})) };
        world.write(file, "Rule before.");
        world.sent().await;
        let path = world.data.path().join(file);
        let large = vec![b'x'; 256 * 1024 + 1];
        for (case, bytes) in [("NUL bytes", &b"\0\0"[..]), ("half a character", &b"Rule \xe2\x82"[..]), ("too large", &large[..])] {
            std::fs::write(&path, bytes).expect("damaged");
            let told = world.turn().await;
            if !told.is_empty() {
                lost.push(format!("{file}, {case}: {told:.300}"));
            }
        }
        world.set(json!({ "compactionFoldPending": true }));
        world.turn().await;
        if !world.prompt().contains("Rule before.") {
            lost.push(format!("{file}: the rebuilt prompt"));
        }
        world.set(json!({ "lastProviderSendAt": 1 }));
        world.write(file, "Rule before.");
        world.turn().await;
        #[cfg(windows)]
        {
            let _lock = locked(&path);
            let told = world.turn().await;
            if !told.is_empty() {
                lost.push(format!("{file}, locked: {told:.300}"));
            }
        }
    }
    assert!(lost.is_empty(), "{}", lost.join("\n"));
}

/// A file saved empty is withdrawn once as a deleted one is, and its return is told again.
#[tokio::test(flavor = "multi_thread")]
async fn an_emptied_file_is_withdrawn_until_it_says_something_again() {
    for (file, bot) in [
        ("projects/common.md", false),
        ("projects/alpha.md", false),
        ("rules/shared/user-house.md", false),
        ("agents/helper/AGENT.md", true),
        ("agents/helper/PERSONA.md", true),
    ] {
        for emptied in ["", " \r\n\t"] {
            let world = if bot { World::bot("helper") } else { World::new(json!({})) };
            world.write(file, "Rule before.");
            world.sent().await;
            world.write(file, emptied);
            let told = world.turn().await;
            assert!(told.contains("No longer applies: \"Rule before.\" in your system prompt."), "{file}: {told:?}");
            assert_eq!(world.turn().await, "", "{file}: withdrawn once");
            world.write(file, "Rule before.");
            assert!(world.turn().await.contains("+ Rule before."), "{file}: it is back");
            assert_eq!(world.turn().await, "", "{file}: told once");
        }
    }
}

/// A sub-agent's prompt holds its role and its persona: an empty one is composed with an edit of either, a warm one is told.
#[tokio::test(flavor = "multi_thread")]
async fn a_sub_agent_takes_edits_of_its_profile() {
    let worker = || {
        let world = World::new(json!({
            "owner": "agent", "agent": "helper",
            "promptIdentity": { "systemPrompt": "", "skipAgentRules": false, "profileSkip": {}, "agent": "helper" },
        }));
        world.write("agents/helper/AGENT.md", "First job.");
        world.write("agents/helper/PERSONA.md", "Calm voice.");
        world
    };
    let mut missed = Vec::new();
    for (file, edit) in [("agents/helper/AGENT.md", "Second job."), ("agents/helper/PERSONA.md", "Loud voice.")] {
        let empty = worker();
        empty.start(false).await;
        assert!(empty.prompt().contains("First job.") && empty.prompt().contains("Calm voice."), "{}", empty.prompt());
        empty.write(file, edit);
        empty.start(false).await;
        if !empty.prompt().contains(edit) {
            missed.push(format!("empty: {file}"));
        }
        let warm = worker();
        warm.sent().await;
        let held = prefix(&warm.header());
        warm.write(file, edit);
        if !warm.turn().await.contains(&format!("+ {edit}")) {
            missed.push(format!("warm: {file}"));
        }
        assert_eq!(warm.turn().await, "", "{file}: told once");
        assert_eq!(prefix(&warm.header()), held);
    }
    assert!(missed.is_empty(), "{missed:?}");
}

/// `harness.json` switches a project's instructions off as a deletion does.
#[tokio::test(flavor = "multi_thread")]
async fn disabled_project_instructions_are_withdrawn() {
    let world = World::new(json!({}));
    world.sent().await;
    world.write("harness.json", r#"{"disabledBlocks":["project/alpha"]}"#);
    let told = world.turn().await;
    assert!(told.contains("No longer applies: \"Alpha rule.\" in your system prompt."), "{told:?}");
}

/// The staged move of the conversation from alpha to beta.
fn moved(world: &World, told: bool) -> Value {
    let (from, to) = (text(world.alpha.path()), text(world.beta.path()));
    let slices = |cwd: &str| json!({ "cwd": cwd, "environmentContext": "- old facts", "coreMemoryContext": "an older memory", "instructionFilesContext": "" });
    let mut target = slices(&to);
    target["move"] = json!({ "from": from, "changes": "left" });
    let seen = if told { target.clone() } else { slices(&from) };
    json!({ "cwd": to, "workspaceReroot": { "version": 1, "revision": 4, "rootCwd": from, "seen": seen, "target": target } })
}

/// A chat moved to another project is told that project's instructions in place of the old one's.
#[tokio::test(flavor = "multi_thread")]
async fn a_moved_chat_takes_the_instructions_of_its_new_project() {
    let world = World::new(json!({}));
    world.sent().await;
    let held = prefix(&world.header());
    world.set(moved(&world, true));
    let told = world.turn().await;
    assert!(told.contains("+ Beta rule.") && told.contains("No longer applies: \"Alpha rule.\" in your system prompt."), "{told:?}");
    assert_eq!(prefix(&world.header()), held);
}

/// The prompt rebuilt after a move names the new folder alone and tells nothing again; a move the model was not told of
/// yet is still told, once.
#[tokio::test(flavor = "multi_thread")]
async fn a_rebuild_after_a_move_is_rooted_at_the_new_folder() {
    for (told, compacted) in [(true, true), (true, false), (false, true), (false, false)] {
        let context = format!("told={told} compacted={compacted}");
        let world = World::new(json!({}));
        world.sent().await;
        world.set(moved(&world, told));
        if compacted {
            world.host.fold_compacted(&ThreadId::from(THREAD)).await.expect("the fold");
        } else {
            world.set(json!({ "routeChangedAt": 2 }));
            world.start(true).await;
        }
        let (from, to) = (text(world.alpha.path()), text(world.beta.path()));
        let env = world.header()["promptEnv"].as_str().expect("env").to_owned();
        assert!(env.contains(&format!("Cwd: {to}")) && !env.contains(&format!("Cwd: {from}")), "{context}: {env}");
        world.set(json!({ "routeChangedAt": null }));
        assert_eq!(world.turn().await, "", "{context}: the rebuilt prompt says it all");
        let notice = workspace_notice(&world.header());
        assert_eq!(notice.is_some(), !told, "{context}: {notice:?}");
        if let Some(notice) = notice {
            assert_eq!(notice.revision, Some(4), "a turn that carries it acknowledges it");
            assert!(notice.content.contains("were left in") && !notice.content.contains("an older memory"), "{}", notice.content);
        } else {
            assert!(world.header().get("workspaceReroot").is_none(), "{context}");
        }
    }
}

/// A new thread's first turn finds the prompt it was seeded with and composes nothing again while its sources stand.
#[tokio::test(flavor = "multi_thread")]
async fn a_seeded_prompt_stands_until_a_source_moves() {
    let world = World::new(json!({}));
    let thread = ThreadId::from(THREAD);
    let draft = json!({ "toolMode": "lead", "toolSpec": "full", "callerDisallowedTools": [], "cwd": text(world.alpha.path()) });
    let seeded = world.host.seed_imported(&thread, draft.as_object().expect("draft")).await.expect("seeded");
    let key = world.host.applied_to(&thread).expect("the seed's key");
    *world.store.0.lock().expect("store") = seeded.clone();
    world.host.settle_empty(&thread).await.expect("settled");
    assert_eq!(prefix(&world.header()), prefix(&seeded));
    assert!(world.host.applied_to(&thread) == Some(key.clone()));
    world.write("rules/shared/user-house.md", "House rule.");
    world.host.settle_empty(&thread).await.expect("settled");
    assert!(world.host.applied_to(&thread) != Some(key));
}

/// A chat rewound to its start is sent a prompt that holds what its notices had told, and is told none of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_chat_rewound_to_its_start_takes_what_it_was_told_into_its_prompt() {
    let world = World::new(json!({}));
    world.sent().await;
    world.set(moved(&world, true));
    world.write("rules/shared/user-house.md", "House rule.");
    assert!(world.turn().await.contains("+ House rule."));
    let cut: Vec<_> = mixdog_core_session::session::reminders::retell(&world.header()).collect();
    for change in cut {
        world.set(Value::Object(change.set));
    }
    world.start(false).await;
    let header = world.header();
    assert!(world.prompt().contains("House rule.") && world.prompt().contains("Beta rule."), "{}", world.prompt());
    assert!(header["promptEnv"].as_str().expect("env").contains(&text(world.beta.path())));
    assert!(snapshot_pending(&header).is_none() && workspace_notice(&header).is_none());
    assert_eq!(world.turn().await, "");
}

/// A fork that keeps its source's warm prompt and starts in another folder is told that folder with its facts; one whose
/// prompt is composed anew is told the move alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_fork_into_another_folder_is_told_that_folder() {
    for warm in [true, false] {
        let world = World::new(json!({}));
        world.sent().await;
        let (from, to) = (text(world.alpha.path()), text(world.beta.path()));
        let mut fork = world.header();
        fork.insert("cwd".into(), json!(to));
        fork.insert("workspaceReroot".into(), json!({ "version": 1, "revision": 1, "rootCwd": from, "seen": { "cwd": from }, "target": { "cwd": to } }));
        if !warm {
            fork.shift_remove("lastProviderSendAt");
        }
        let held = prefix(&fork);
        let composed = world.host.compose_unstored(&ThreadId::from("t-fork"), fork).await.expect("composed");
        let told = workspace_notice(&composed).expect("the folder is told").content;
        assert!(told.contains(&format!("The working folder is now {to}")), "{told}");
        assert_eq!(told.contains("Shell tools at startup"), warm, "{told}");
        assert_eq!(prefix(&composed) == held, warm);
        assert_eq!(composed["promptEnv"].as_str().expect("env").contains(&format!("Cwd: {to}")), !warm);
    }
}

/// A fork ahead of the first prompt holds none of its source's rows: no server's instructions count as given in it.
#[tokio::test(flavor = "multi_thread")]
async fn a_fork_ahead_of_the_first_prompt_forgets_which_servers_were_introduced() {
    let world = World::new(json!({}));
    world.sent().await;
    world.set(json!({ "mcpInstructionsAnnounced": ["srv"], "mcpInstructionHashes": { "srv": "h" } }));
    let mut fork = world.header();
    fork.shift_remove("lastProviderSendAt");
    let composed = world.host.compose_unstored(&ThreadId::from("t-fork"), fork).await.expect("composed");
    for key in ["mcpInstructionsAnnounced", "mcpInstructionHashes"] {
        assert!(!composed.contains_key(key), "{key}");
    }
}

/// A compaction took the `load_tool` results away: a server's instructions are given with its tools again. A rebuild over
/// a conversation that still holds them keeps them told.
#[tokio::test(flavor = "multi_thread")]
async fn a_compactions_rebuild_forgets_which_servers_were_introduced() {
    let introduced = json!({ "mcpInstructionsAnnounced": ["srv"], "mcpInstructionHashes": { "srv": "h" } });
    for case in ["running turn", "next turn", "pause"] {
        let world = World::new(json!({}));
        world.sent().await;
        world.set(introduced.clone());
        match case {
            "running turn" => {
                world.host.fold_compacted(&ThreadId::from(THREAD)).await.expect("the fold");
            }
            "next turn" => {
                world.set(json!({ "compactionFoldPending": true }));
                world.start(true).await;
            }
            _ => {
                world.set(json!({ "routeChangedAt": 2 }));
                world.start(true).await;
            }
        }
        for key in ["mcpInstructionsAnnounced", "mcpInstructionHashes"] {
            assert_eq!(world.header().contains_key(key), case == "pause", "{case}: {key}");
        }
    }
}
