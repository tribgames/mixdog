//! A conversation's prompt over the real composition: what an edit of its sources, a move and a rebuild leave of it.
#![allow(clippy::disallowed_methods, reason = "test setup writes temporary fixture files")]

use std::path::Path;

use mixdog_core_prompt::prompt::notice::{acknowledge_pending, carry_reminders, snapshot_pending};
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
    /// The stored rows of its accepted turns.
    rows: Arc<Rows>,
}

#[derive(Default)]
struct Rows(Mutex<Vec<Value>>);

impl std::ops::Deref for Rows {
    type Target = Mutex<Vec<Value>>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

#[async_trait]
impl ThreadMessages for Rows {
    async fn messages(&self, _: &ThreadId) -> Result<Vec<Value>, PortError> {
        Ok(self.0.lock().expect("rows").clone())
    }
}

const OTHER_REMINDER: &str = "<system-reminder>\nagent list\n</system-reminder>";

/// The conversation as a request of a session of `header` sends it.
fn sent_history(header: &Header, rows: &[Value]) -> Vec<String> {
    // As a restart reads both back.
    let header: Header = serde_json::from_str(&Value::Object(header.clone()).to_string()).expect("the header");
    let messages = crate::run_host::factory::session_messages(&header, rows).expect("messages");
    messages[messages.len() - rows.len()..].iter().map(|message| format!("{:?}", message.message)).collect()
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
        let rows = Arc::<Rows>::default();
        let host = host_over_messages(store.clone(), prompt, ScriptedGates::new(GateSnapshot::default()), vec![stub_tool("read")], rows.clone());
        Self { data, alpha, beta, store, host, rows }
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
        let pending = snapshot_pending(&header);
        let told = pending.as_ref().map(|(_, notice)| notice.clone()).unwrap_or_default();
        let block = if told.is_empty() { OTHER_REMINDER.to_owned() } else { format!("{told}\n\n{OTHER_REMINDER}") };
        let revision = pending.map(|(revision, _)| revision);
        let row = carry_reminders(&json!({ "role": "user", "content": "go" }), &block, None, revision).expect("carried");
        self.rows.lock().expect("rows").push(row);
        if let Some(revision) = revision {
            assert!(acknowledge_pending(&mut header, revision));
        }
        told
    }

    fn history(&self) -> Vec<String> {
        sent_history(&self.header(), &self.rows.lock().expect("rows"))
    }

    /// Leaves the first `rows` of the conversation, as a rewind does.
    fn rewind(&self, rows: usize) {
        self.rows.lock().expect("rows").truncate(rows);
        for change in mixdog_core_session::session::reminders::retell(&self.header()).collect::<Vec<_>>() {
            mixdog_store::header_patch::apply(&mut self.store.0.lock().expect("store"), &change);
        }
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
        ("rules/lead/LEAD.md", false),
        ("rules/lead/identity.md", false),
        ("rules/shared/40-verification.md", false),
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

const VERIFICATION: &str = "rules/shared/40-verification.md";

fn shipped(rel: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src").join(rel)
}

/// What the user makes of a shipped rule or role is told once to those it goes to, and the next rebuilt prompt carries it;
/// what the app ships is not told.
#[tokio::test(flavor = "multi_thread")]
async fn a_customized_shipped_rule_is_told_once_and_taken_by_the_next_rebuild() {
    let worker = || {
        World::new(json!({
            "owner": "agent", "agent": "worker",
            "promptIdentity": { "systemPrompt": "", "skipAgentRules": false, "profileSkip": {}, "agent": "worker" },
        }))
    };
    let lead = || World::new(json!({}));
    let bot = || World::bot("helper");
    let mut missed = Vec::new();
    for (who, world, file, block, heading) in [
        ("lead", lead(), VERIFICATION, "shared/40-verification", "# Verification"),
        ("bot", bot(), VERIFICATION, "shared/40-verification", "# Verification"),
        ("agent", worker(), VERIFICATION, "shared/40-verification", "# Verification"),
        ("lead role", lead(), "rules/lead/LEAD.md", "role/lead", ""),
        ("bot role", bot(), "rules/lead/LEAD.md", "role/lead", ""),
        ("agent role", worker(), "rules/agent/AGENT.md", "role/agent", ""),
    ] {
        world.sent().await;
        let held = prefix(&world.header());
        let shipped_text = std::fs::read_to_string(shipped(file)).expect("shipped");
        // The same text saved is no edit.
        world.write(file, &shipped_text);
        assert_eq!(world.turn().await, "", "{who}: saved as shipped");
        world.write(file, &format!("{shipped_text}\n- Check twice."));
        let told = world.turn().await;
        let path = text(&file.split('/').fold(world.data.path().to_path_buf(), |path, part| path.join(part)));
        if !(told.contains(&format!("# Custom Rules\n## {path}\n")) && told.contains("\n+ - Check twice.\nRead ") && !told.contains("\n- ")) {
            missed.push(format!("{who}: the edit: {told:.300}"));
            continue;
        }
        assert_eq!(world.turn().await, "", "{who}: told once");
        world.write("harness.json", &json!({ "disabledBlocks": [block] }).to_string());
        let told = world.turn().await;
        assert!(told.contains("No longer applies: ") && !told.contains("+ "), "{who}: switched off: {told}");
        assert_eq!(world.turn().await, "", "{who}: told once");
        world.remove(file);
        assert_eq!(world.turn().await, "", "{who}: reset while off");
        world.remove("harness.json");
        let told = world.turn().await;
        let at = std::fs::canonicalize(shipped(file)).expect("shipped");
        let read = told.lines().find_map(|line| line.strip_prefix("Read ")?.strip_suffix(" for the full file.")).unwrap_or_default();
        assert_eq!(std::fs::canonicalize(read).ok(), Some(at), "{who}: on again: {told}");
        assert!(told.contains("+ ") && !told.contains("Check twice."), "{who}: on again: {told}");
        world.write(file, &format!("{shipped_text}\n- Check thrice."));
        assert!(world.turn().await.contains("+ - Check thrice."), "{who}");
        world.remove(file);
        let told = world.turn().await;
        assert!(told.contains("\n- - Check thrice.\n") && !told.contains("\n+ "), "{who}: reset: {told}");
        assert_eq!(prefix(&world.header()), held, "{who}: the warm prefix stands");
        world.write("harness.json", &json!({ "disabledBlocks": [block] }).to_string());
        world.turn().await;
        world.set(json!({ "routeChangedAt": 2 }));
        world.turn().await;
        assert!(heading.is_empty() || !world.prompt().contains(heading), "{who}: rebuilt without it");
        assert_eq!(world.turn().await, "", "{who}: the rebuilt prompt says it");
    }
    assert!(missed.is_empty(), "{missed:#?}");
}

/// So are his identity and persona of the Lead and his role of Mixy, in the threads that carry them; a rewrite too long for
/// the notice names his file, which holds it.
#[tokio::test(flavor = "multi_thread")]
async fn a_customized_identity_persona_or_mixy_is_told_where_it_is_carried() {
    let file_of = |world: &World, file: &str| text(&file.split('/').fold(world.data.path().to_path_buf(), |path, part| path.join(part)));
    let mut missed = Vec::new();
    for (file, block, mixy) in [
        ("rules/lead/identity.md", "role/lead-identity", false),
        ("rules/lead/PERSONA.md", "role/lead-persona", false),
        ("rules/bot-mode/MIXY.md", "role/mixy", true),
    ] {
        let (carries, other) =
            if mixy { (World::bot(mixdog_core_base::rooms::ids::MIXY_AGENT_ID), World::new(json!({}))) } else { (World::new(json!({})), World::bot("helper")) };
        for world in [&carries, &other] {
            world.sent().await;
            world.write(file, "Answer as a pirate.");
        }
        let path = file_of(&carries, file);
        let told = carries.turn().await;
        if !(told.contains(&format!("# Custom Rules\n## {path}\n")) && told.contains("+ Answer as a pirate.")) {
            missed.push(format!("{file}: {told}"));
            continue;
        }
        assert_eq!(other.turn().await, "", "{file}: not carried there");
        carries.write(file, &(0..100).map(|n| format!("Long new line number {n} of the rewrite.")).collect::<Vec<_>>().join("\n"));
        let told = carries.turn().await;
        assert!(told.contains(&format!("more changed lines)\nRead {path} for the full file.")), "{file}: {told}");
        carries.write("harness.json", &json!({ "disabledBlocks": [block] }).to_string());
        assert!(carries.turn().await.contains(&format!("## {path}\nNo longer applies: ")), "{file}");
        carries.remove("harness.json");
        assert!(carries.turn().await.contains("+ Long new line"), "{file}");
        carries.remove(file);
        let told = carries.turn().await;
        assert!(told.contains("- Long new line") || told.contains(&format!("## {path}\nNo longer applies: ")), "{file}: reset: {told}");
        assert_eq!(carries.turn().await, "", "{file}: told once");
    }
    assert!(missed.is_empty(), "{missed:#?}");
}

/// The order of the shared rules, the user's own among them, is told once when he moves one.
#[tokio::test(flavor = "multi_thread")]
async fn a_reorder_of_the_rules_is_told_once() {
    let mut missed = Vec::new();
    for order in [json!(["user-b", "user-a"]), json!(["40-verification", "05-tool-calls"])] {
        let world = World::new(json!({}));
        world.write("rules/shared/user-a.md", "House a.");
        world.write("rules/shared/user-b.md", "House b.");
        world.sent().await;
        world.write("harness.json", &json!({ "order": { "shared": order } }).to_string());
        let told = world.turn().await;
        let listed = told.split_once("The files now apply in this order:\n").map(|(_, listed)| listed).unwrap_or_default();
        let at: Vec<_> = order.as_array().expect("ids").iter().map(|id| listed.find(&format!("{}.md", id.as_str().expect("id")))).collect();
        if at[0].is_none() || at[0] >= at[1] || listed.contains("LEAD.md") || listed.contains("90-bot-mode") {
            missed.push(format!("{order}: {told}"));
            continue;
        }
        assert_eq!(world.turn().await, "", "{order}: told once");
    }
    assert!(missed.is_empty(), "{missed:#?}");
}

/// A conversation sent in another default order of the prompt keeps its bytes and is told nothing of the order: its record names
/// the edited rules by file name, as earlier builds wrote it. What changes later is told alone, and a rebuild takes the order of now.
#[tokio::test(flavor = "multi_thread")]
async fn a_changed_default_order_is_neither_told_nor_taken_by_a_running_conversation() {
    let world = World::new(json!({}));
    world.write("rules/shared/05-tool-calls.md", "Call well.");
    world.write("rules/shared/10-tool-workflow.md", "Work well.");
    world.sent().await;
    let recorded = world.header()["promptSettings"]["texts"]["customRules"].as_str().expect("the record").to_owned();
    assert!(recorded.find("05-tool-calls.md") < recorded.find("10-tool-workflow.md"), "{recorded}");
    world.set(json!({ "promptBase": "Call well.\n\nWork well.", "bp3CoreContext": "# Working With the User\n\n---\n\n# Identity" }));
    let held = prefix(&world.header());
    for _ in 0..2 {
        world.host.applied.lock().expect("applied").clear();
        assert_eq!(world.turn().await, "");
    }
    world.write("rules/shared/10-tool-workflow.md", "Work better.");
    let told = world.turn().await;
    assert!(told.contains("- Work well.\n+ Work better.") && !told.contains("in this order"), "{told}");
    assert_eq!(prefix(&world.header()), held);

    world.set(json!({ "routeChangedAt": 2 }));
    assert_eq!(world.turn().await, "", "the order it is rebuilt in is not told either");
    let prompt = world.prompt();
    let at = |text: &str| prompt.find(text).unwrap_or_else(|| panic!("{text}: {prompt}"));
    assert!(at("# Identity") < at("# Working With the User") && at("# Working With the User") < at("Work better."));
    assert!(at("Work better.") < at("Call well."));
}

/// A rule the route leaves out is not told there, and a header that predates the record is told of nothing it held.
#[tokio::test(flavor = "multi_thread")]
async fn a_rule_left_out_or_never_recorded_is_not_told() {
    let gpt = World::new(json!({ "provider": "openai-oauth", "model": "gpt-5.5" }));
    gpt.sent().await;
    gpt.write("rules/shared/62-edit-authoring.md", "Edit with care.");
    assert_eq!(gpt.turn().await, "");
    gpt.write("harness.json", r#"{"disabledBlocks":["shared/62-edit-authoring","shared/90-bot-mode"],"order":{"shared":["62-edit-authoring","90-bot-mode"]}}"#);
    assert_eq!(gpt.turn().await, "");
    assert!(gpt.header().get("promptFoldPending").is_none(), "nothing of its prompt changed");
    gpt.write("rules/shared/64-patch-authoring.md", "Patch with care.");
    assert!(gpt.turn().await.contains("+ Patch with care."));

    let old = World::new(json!({}));
    old.write(VERIFICATION, "Check twice.");
    old.write("harness.json", r#"{"disabledBlocks":["shared/25-editing"],"order":{"shared":["40-verification"]}}"#);
    old.sent().await;
    for part in ["hashes", "texts"] {
        old.store.0.lock().expect("store")["promptSettings"][part].as_object_mut().expect("record").shift_remove("customRules");
    }
    // Something else has the settings compared again, as the app's restart does.
    old.write("projects/common.md", "Common rule.");
    let told = old.turn().await;
    assert!(told.contains("+ Common rule.") && !told.contains("# Custom Rules"), "{told}");
    old.write(VERIFICATION, "Check thrice.");
    let told = old.turn().await;
    assert!(told.contains("- Check twice.") && told.contains("+ Check thrice.") && !told.contains("25-editing"), "{told}");
}

/// The shared part of the output styles is told with its text when edited; one that cannot be read keeps what it said.
#[tokio::test(flavor = "multi_thread")]
async fn an_edited_common_style_takes_effect_with_the_next_message() {
    let world = World::new(json!({}));
    world.sent().await;
    let common = std::fs::read_to_string(shipped("output-styles/common.md")).expect("shipped");
    world.write("output-styles/common.md", &format!("{common}\nSign every answer."));
    let told = world.turn().await;
    assert!(told.contains("Sign every answer.") && !told.contains("next prompt rebuild"), "{told}");
    let path = world.data.path().join("output-styles/common.md");
    for bytes in [vec![b'x'; 256 * 1024 + 1], b"Rule \xe2\x82".to_vec(), vec![0; 40]] {
        std::fs::write(&path, bytes).expect("damaged");
        assert_eq!(world.turn().await, "");
    }
    world.set(json!({ "routeChangedAt": 2 }));
    world.turn().await;
    assert!(world.prompt().contains("Sign every answer."), "the rebuilt prompt keeps it");
    let fresh = World::new(json!({}));
    fresh.write("output-styles/common.md", "");
    std::fs::write(fresh.data.path().join("output-styles/common.md"), b"Raw \xff text").expect("damaged");
    fresh.start(false).await;
    assert!(!fresh.prompt().contains("Raw "), "an unusable copy is passed over");
}

/// A prompt composed anew leaves the conversation and what it was told alone: the next turn tells an ordinary notice where the
/// settings are not what was told last, the prompt's own text included, and once. An undo past it has it told again.
#[tokio::test(flavor = "multi_thread")]
async fn a_rebuilt_prompt_keeps_the_conversation_and_what_it_was_told() {
    // What the file told as "Rule B." says when the cache has expired or the model changed, and what is told of it then.
    for (now, notice) in [("Rule A.", "- Rule B.\n+ Rule A."), ("Rule C.", "- Rule B.\n+ Rule C."), ("Rule B.", ""), ("", "No longer applies: \"Rule B.\"")] {
        for cold in [json!({ "routeChangedAt": 2 }), json!({ "routeChangedAt": 2, "model": "claude-opus-4-5" })] {
            let world = World::new(json!({}));
            world.write("projects/common.md", "Rule A.");
            world.sent().await;
            world.write("projects/common.md", "Rule B.");
            assert!(world.turn().await.contains("+ Rule B."), "{now:?}");
            let held = world.history();

            world.write("projects/common.md", now);
            world.set(cold);
            let told = world.turn().await;
            assert!(told.contains(notice) && told.is_empty() == notice.is_empty(), "{now:?}: {told:?}");
            assert!(world.prompt().contains(now) && (now == "Rule B." || !world.prompt().contains("Rule B.")), "{now:?}");
            for _ in 0..2 {
                assert_eq!(world.turn().await, "", "{now:?}: told once");
            }
            assert_eq!(world.history()[..2], held, "{now:?}");

            // Moved again with the cache gone, then with it warm.
            world.write("projects/common.md", "Rule D.");
            assert!(world.turn().await.contains("+ Rule D."), "{now:?}");
            world.set(json!({ "routeChangedAt": null, "lastProviderSendAt": 1 }));
            world.write("projects/common.md", "Rule E.");
            assert!(world.turn().await.contains("- Rule D.\n+ Rule E."), "{now:?}");
            let whole = world.history();
            world.rewind(2);
            assert_eq!(world.history(), whole[..2], "{now:?}");
            let told = world.turn().await;
            assert!(told.contains("+ Rule E.") && told.contains("This replaces every earlier notice about this section"), "{now:?}: {told}");
            assert_eq!(world.turn().await, "", "{now:?}: told once");
        }
    }
}

/// A setting put back was told so: moved again while the cache expires, it is told again, to a bot and a sub-agent as to a chat.
#[tokio::test(flavor = "multi_thread")]
async fn a_setting_put_back_and_moved_before_a_rebuild_is_told() {
    let agent = World::new(json!({
        "owner": "agent", "agent": "helper",
        "promptIdentity": { "systemPrompt": "", "skipAgentRules": false, "profileSkip": {}, "agent": "helper" },
    }));
    for (world, file) in [(World::new(json!({})), "projects/common.md"), (World::bot("helper"), "agents/helper/AGENT.md"), (agent, "agents/helper/AGENT.md")] {
        world.write(file, "Rule A.");
        world.sent().await;
        for now in ["Rule B.", "Rule A."] {
            world.write(file, now);
            assert!(world.turn().await.contains(&format!("+ {now}")));
        }
        world.write(file, "Rule C.");
        world.set(json!({ "routeChangedAt": 2 }));
        assert!(world.turn().await.contains("- Rule A.\n+ Rule C."), "{file}");
        assert!(world.prompt().contains("Rule C."), "{file}");
    }
}

/// A fork sends the rows it copied as they are, on its source's warm prompt or on one of its own, and is told what moved since
/// they were told; cut in the middle, it is told again what the rows it left may have told.
#[tokio::test(flavor = "multi_thread")]
async fn a_fork_takes_what_its_rows_were_told() {
    for (warm, cut) in [(true, false), (false, false), (true, true), (false, true)] {
        let context = format!("warm={warm} cut={cut}");
        let world = World::new(json!({}));
        world.sent().await;
        world.write("projects/common.md", "Rule B.");
        world.turn().await;
        if cut {
            world.write("projects/common.md", "Rule C.");
            world.turn().await;
            world.rewind(2);
        }
        world.write("projects/common.md", "Rule D.");
        let held = world.history();
        let mut source = world.header();
        source.insert("prefixSentAt".into(), json!(1));
        if !warm {
            source.insert("routeChangedAt".into(), json!(2));
        }
        let composed = world.host.compose_unstored(&ThreadId::from("t-fork"), source).await.expect("composed");
        *world.store.0.lock().expect("store") = composed;
        assert_eq!(world.history(), held, "{context}");
        assert_eq!(world.prompt().contains("Rule D."), !warm, "{context}");
        let told = world.turn().await;
        let again = if warm { "+ Rule D." } else { "What your system prompt states applies; a change told earlier" };
        assert!(if cut { told.contains(again) } else { told.contains("- Rule B.\n+ Rule D.") }, "{context}: {told}");
        assert_eq!(world.turn().await, "", "{context}: told once");
    }
}

/// A switch of the mode and a move of the folder told before a rebuild stay told: the mode's text and the folder's files edited
/// since are told, and an undo past the move has the folder told again.
#[tokio::test(flavor = "multi_thread")]
async fn a_switch_and_a_move_told_before_a_rebuild_stay_told() {
    let world = World::new(json!({}));
    world.sent().await;
    world.set(moved(&world, false));
    let mode = "<system-reminder>\n# Orchestration Mode Changed\nOld mode.\n</system-reminder>";
    world.set(json!({
        "orchestrationMode": "balanced",
        "orchestrationModeOverlay": { "prompt": "none", "mode": "balanced", "content": mode },
        "orchestrationModeSwitch": { "revision": 1, "from": "none", "to": "balanced" },
    }));
    world.start(true).await;
    let header = world.header();
    let facts = crate::run_host::turn_reminders::Facts {
        header: &header,
        prior: &[],
        prompt_text: "go",
        genuine: true,
        current_agents: None,
        mode_instructions: None,
        goal: None,
        hidden_agent: false,
        now_ms: 0.0,
    };
    let reminders = crate::run_host::turn_reminders::build(&facts).expect("the reminders");
    let row = reminders.carry(&json!({ "role": "user", "content": "go" })).expect("carried");
    world.rows.lock().expect("rows").push(row);
    let accepted = mixdog_core_session::session::reminders::acknowledge(&world.header(), &reminders.revisions, 1).expect("accepted");
    mixdog_store::header_patch::apply(&mut world.store.0.lock().expect("store"), &accepted);
    let held = world.history();
    assert!(["Old mode.", "# Working Folder Changed"].iter().all(|text| held.concat().contains(text)), "{held:#?}");

    world.write("projects/beta.md", "Newer beta rule.");
    world.set(json!({ "routeChangedAt": 2 }));
    world.start(true).await;
    let beta = text(world.beta.path());
    assert!(world.header()["promptEnv"].as_str().expect("env").contains(&beta) && workspace_notice(&world.header()).is_none());
    assert_eq!(world.history(), held);
    // The memory the move told is not the one the prompt holds.
    let told = world.turn().await;
    assert!(told.contains("# Core Memory"), "{told}");
    assert_eq!(world.turn().await, "", "told once");
    world.rewind(1);
    let notice = workspace_notice(&world.header()).expect("the folder is told again");
    assert!(notice.content.contains(&format!("The working folder is now {beta}")), "{}", notice.content);
}

/// An edit no turn told is taken into the rebuilt prompt without a word, as is what was told ahead of a compaction.
#[tokio::test(flavor = "multi_thread")]
async fn a_rebuild_with_nothing_told_says_nothing() {
    for told in [false, true] {
        let world = World::new(json!({}));
        world.sent().await;
        if told {
            world.write("projects/common.md", "Rule A.");
            assert!(world.turn().await.contains("+ Rule A."));
            world.rows.lock().expect("rows").clear();
            world.set(json!({ "compactionFoldPending": true }));
        } else {
            world.set(json!({ "routeChangedAt": 2 }));
        }
        for now in ["Rule B.", "Rule C."] {
            world.write("projects/common.md", now);
            assert_eq!(world.turn().await, "", "told={told}");
            assert!(world.prompt().contains(now));
            world.set(json!({ "compactionFoldPending": null, "routeChangedAt": 2 }));
        }
    }
}

/// The prompt rebuilt after a move names the new folder alone and tells nothing again but the memory, where the notice of the
/// move still says another one; a move the model was not told of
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
        let stale = world.turn().await;
        assert_eq!(stale.contains("# Core Memory"), told && !compacted, "{context}: {stale}");
        assert!(stale.is_empty() || !stale.contains("Beta rule."), "{context}: the rebuilt prompt says the rest: {stale}");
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
    world.rows.lock().expect("rows").clear();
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

/// 1.5.10 composes a prompt anew and forgets what its notices, which stay in the conversation, had told: the present value of
/// the sections they told is stated once, whether this build had noted them or not, and what no notice told stays unsaid.
#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_an_earlier_build_rebuilt_is_told_the_present_value_once() {
    for (noted, now, told_now) in [
        (false, "Rule B.", "What your system prompt states applies"),
        (true, "Rule B.", "What your system prompt states applies"),
        (false, "Rule D.", "+ Rule D."),
    ] {
        let world = World::new(json!({}));
        world.write("projects/common.md", "Rule A.");
        world.sent().await;
        world.write("projects/common.md", "Rule C.");
        assert!(world.turn().await.contains("+ Rule C."));
        world.write("projects/common.md", "Rule B.");
        let before = world.header();
        world.set(json!({ "routeChangedAt": 2 }));
        world.start(true).await;
        {
            let mut store = world.store.0.lock().expect("store");
            for key in ["promptSettingsTold", "promptSettingsNotice", "promptSettingsRecheck", "promptSettingsToldKeys"] {
                store.shift_remove(key);
            }
            if noted {
                store.insert("promptSettingsToldKeys".into(), before["promptSettingsToldKeys"].clone());
            }
            store.insert("routeChangedAt".into(), Value::Null);
        }
        world.write("projects/common.md", now);
        world.host.applied.lock().expect("applied").clear();
        let told = world.turn().await;
        assert!(told.contains(told_now) && !told.contains("# Core Memory"), "noted={noted} {now}: {told:?}");
        for _ in 0..2 {
            world.host.applied.lock().expect("applied").clear();
            assert_eq!(world.turn().await, "", "noted={noted} {now}: told once");
        }
    }
}

/// 1.5.10 leaves no trace in the header of a workflow or mode it told: the prompt it composed anew after that is answered once from
/// the rows. One still told apart from the prompt is what its notice says.
#[tokio::test(flavor = "multi_thread")]
async fn a_workflow_or_mode_an_earlier_build_told_is_stated_once() {
    for (name, section, overlay) in [
        ("Workflow", "# Workflow", None),
        ("Orchestration Mode", "# Orchestration Mode", None),
        ("Orchestration Mode", "", Some(json!({ "orchestrationModeOverlay": { "prompt": "none", "mode": "balanced", "content": "x" } }))),
        ("", "", None),
    ] {
        let world = World::new(json!({}));
        world.sent().await;
        world.set(overlay.unwrap_or_else(|| json!({})));
        let notice = if name.is_empty() { OTHER_REMINDER.to_owned() } else { format!("<system-reminder>\n# {name} Changed\nOld text.\n</system-reminder>") };
        let row = carry_reminders(&json!({ "role": "user", "content": "go" }), &notice, None, None).expect("carried");
        world.rows.lock().expect("rows").push(row);
        world.host.applied.lock().expect("applied").clear();
        let told = world.turn().await;
        assert_eq!((told.contains("What your system prompt states applies"), told.contains(section)), (!section.is_empty(), true), "{name}: {told:?}");
        for _ in 0..2 {
            world.host.applied.lock().expect("applied").clear();
            assert_eq!(world.turn().await, "", "{name}: told once");
        }
    }
}

/// A notice a compaction kept in the conversation still speaks: what holds of its section is stated once behind it.
#[tokio::test(flavor = "multi_thread")]
async fn a_notice_a_compaction_kept_is_answered_once() {
    let world = World::new(json!({}));
    world.write("projects/common.md", "Rule A.");
    world.sent().await;
    world.write("projects/common.md", "Rule B.");
    assert!(world.turn().await.contains("+ Rule B."));
    world.write("projects/common.md", "Rule C.");
    world.start(true).await;
    world.host.fold_compacted(&ThreadId::from(THREAD)).await.expect("the fold");
    assert!(world.prompt().contains("Rule C."));
    let told = world.turn().await;
    assert!(told.contains("What your system prompt states applies"), "{told:?}");
    assert_eq!(world.turn().await, "", "told once");
}
