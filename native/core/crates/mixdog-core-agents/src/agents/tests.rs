use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::mock::MockStatePublisher;
use serde_json::Value;
use serde_json::json;

use super::*;
use mixdog_core_config::config::Config;
use mixdog_core_config::config::ConfigLanes;

/// What the sessions and the automation store know, as the recorder measured it.
struct Evidence {
    greeted: HashMap<String, bool>,
    chatted: HashMap<String, bool>,
    owns: bool,
}

#[async_trait]
impl AgentEvidence for Evidence {
    async fn home_greeted(&self, agent_id: &str) -> bool {
        self.greeted.get(agent_id).copied().unwrap_or(false)
    }
    async fn home_chatted(&self, agent_id: &str) -> Result<bool, String> {
        Ok(self.chatted.get(agent_id).copied().unwrap_or(false))
    }
    async fn mixy_owns_routines(&self) -> Result<bool, String> {
        Ok(self.owns)
    }
}

fn write_files(base: &Path, files: &Value) {
    for (rel, content) in files.as_object().unwrap() {
        let file = base.join(rel);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content.as_str().unwrap()).unwrap();
    }
}

#[tokio::test]
async fn the_task_workspace_is_made_and_named_by_its_real_path() {
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let (config, _) = Config::open(dir.path().join("mixdog-config.json"), Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    let agents = AgentDefinitions::new(
        dir.path(),
        dir.path(),
        tokens.interactive_io,
        AgentRoutes::new(config, dir.path()),
        Arc::new(Evidence { greeted: HashMap::new(), chatted: HashMap::new(), owns: false }),
        Arc::new(|| Value::Null),
        dir.path().join("workspace").join("unclassified"),
    );
    let made = agents.task_workspace().await.unwrap();
    assert!(Path::new(&made).is_dir());
    assert!(made.ends_with("unclassified"));
    assert!(!made.starts_with(r"\\?\"));
    assert_eq!(agents.task_workspace().await.unwrap(), made);
}

#[tokio::test]
async fn only_the_shipped_internal_agents_are_hidden() {
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let (config, _) = Config::open(dir.path().join("mixdog-config.json"), Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    let agents = AgentDefinitions::new(
        dir.path(),
        dir.path(),
        tokens.interactive_io,
        AgentRoutes::new(config, dir.path()),
        Arc::new(Evidence { greeted: HashMap::new(), chatted: HashMap::new(), owns: false }),
        Arc::new(|| Value::Null),
        dir.path().join("workspace"),
    );
    assert!(agents.hidden_agent(Some("title-agent")));
    assert!(!agents.hidden_agent(Some("worker")));
    assert!(!agents.hidden_agent(Some("")));
    assert!(!agents.hidden_agent(None));
}

/// `isContactAgentId(id, readAgentDefinitionKind(id))` over the definitions: a marked bot, a bot
/// known by its greeting, never an unmarked agent, a shipped role or Mixy; and nothing before the
/// first read. A change is seen at the next refresh.
#[tokio::test]
async fn contact_ids_answer_nodes_contact_rule_from_the_definitions() {
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let (config, _) = Config::open(dir.path().join("mixdog-config.json"), Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    write_files(
        dir.path(),
        &json!({
            "agents/ann/AGENT.md": "---\nkind: bot\n---\nBody\n",
            "agents/cat/AGENT.md": "---\nkind: Bot\n---\nBody\n",
            "agents/bob/AGENT.md": "---\nname: Bob\n---\nBody\n",
            "agents/dan/AGENT.md": "---\nname: Dan\n---\nBody\n",
            "agents/worker/AGENT.md": "---\nkind: bot\n---\nBody\n",
            "agents/lead/AGENT.md": "---\nkind: bot\n---\nBody\n",
        }),
    );
    let greeted = HashMap::from([("dan".to_owned(), true)]);
    // The shipped roster is another folder: a user copy in the shipped folder reads as shipped.
    let agents = Arc::new(AgentDefinitions::new(
        dir.path().join("shipped"),
        dir.path(),
        tokens.interactive_io,
        AgentRoutes::new(config, dir.path()),
        Arc::new(Evidence { greeted, chatted: HashMap::new(), owns: false }),
        Arc::new(|| Value::Null),
        dir.path().join("task"),
    ));
    let contacts = ContactIds::new(agents);
    let mut answers = Vec::new();
    for id in ["ann", " ANN ", "cat", "dan", "bob", "worker", "lead", "maintainer", "nobody", ""] {
        answers.push(contacts.is_contact_bot(id).await);
    }
    // `" ANN "` names no folder: the read is by the id as given (`join(dataDir, 'agents', id)`).
    assert_eq!(answers, [true, false, true, true, false, false, false, false, false, false]);
    // Every call reads the definition afresh: a change shows at once, with no refresh.
    std::fs::write(dir.path().join("agents/bob/AGENT.md"), "---\nkind: bot\n---\nBody\n").unwrap();
    assert!(contacts.is_contact_bot("bob").await);
    std::fs::write(dir.path().join("agents/ann/AGENT.md"), "---\nkind: agent\n---\nBody\n").unwrap();
    assert!(!contacts.is_contact_bot("ann").await);
}

/// `readAgentDefinitionKind` reads the front matter alone: a definition with `kind: bot` and no
/// body is still a contact, though the loader skips an empty body.
#[tokio::test]
async fn a_kind_only_definition_with_no_body_is_a_contact() {
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let (config, _) = Config::open(dir.path().join("mixdog-config.json"), Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    write_files(dir.path(), &json!({ "agents/eve/AGENT.md": "---\nkind: bot\n---\n" }));
    let agents = Arc::new(AgentDefinitions::new(
        dir.path().join("shipped"),
        dir.path(),
        tokens.interactive_io,
        AgentRoutes::new(config, dir.path()),
        Arc::new(Evidence { greeted: HashMap::new(), chatted: HashMap::new(), owns: false }),
        Arc::new(|| Value::Null),
        dir.path().join("task"),
    ));
    assert!(agents.load("eve").await.unwrap().is_none(), "the loader needs a body");
    assert!(ContactIds::new(agents).is_contact_bot("eve").await);
}

struct NoEffects;

#[async_trait]
impl AgentEffects for NoEffects {
    async fn agents_changed(&self) {}
    async fn reload_routines(&self) -> Result<(), String> {
        Ok(())
    }
    async fn set_agent_route(&self, _: &str, _: &Value) -> Result<(), String> {
        Ok(())
    }
    async fn delete_owned_routines(&self, _: &str) -> Result<OwnedRoutines, String> {
        Ok(OwnedRoutines::default())
    }
}

/// An editor over a fresh data folder whose config file holds `agent`.
pub(crate) async fn writable(agent: Value) -> (tempfile::TempDir, AgentDefinitions) {
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let path = dir.path().join("mixdog-config.json");
    std::fs::write(&path, serde_json::to_vec(&mixdog_core_config::config::agent_routes::stored_file_of(&agent)).unwrap()).unwrap();
    let (config, _) = Config::open(path, Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    let agents = AgentDefinitions::new(
        dir.path().join("shipped"),
        dir.path().join("data"),
        tokens.interactive_io,
        AgentRoutes::new(config, dir.path().join("data")),
        Arc::new(Evidence { greeted: HashMap::new(), chatted: HashMap::new(), owns: false }),
        Arc::new(|| Value::Null),
        dir.path().join("workspace"),
    )
    .with_writes(tokens.durability_io, Arc::new(NoEffects), Arc::new(|| "2023-11-14T22:13:20.000Z".to_owned()));
    (dir, agents)
}

#[tokio::test]
async fn a_connector_edit_keeps_the_definition_and_a_removed_policy_reads_as_none() {
    let (dir, agents) = writable(json!({})).await;
    agents.save(json!({ "name": "Switchy", "body": "Body" }).as_object().unwrap()).await.unwrap();
    assert_eq!(agents.connector_policy("switchy").await.unwrap().json(), Value::Null);
    let stored = agents.update_connector_policy("switchy", |_| Ok(json!({ "off": ["gmail", "gmail", "drive"] }))).await.unwrap();
    assert_eq!(stored.json(), json!({ "off": ["drive", "gmail"], "tools": {} }));
    assert!(!stored.enabled("gmail") && stored.enabled("other"));
    let file = std::fs::read_to_string(dir.path().join("data/agents/switchy/AGENT.md")).unwrap();
    assert!(file.contains("Body") && file.contains("Switchy"));
    let cleared = agents.update_connector_policy("switchy", |_| Ok(Value::Null)).await.unwrap();
    assert_eq!(cleared.json(), Value::Null);
}

#[tokio::test]
async fn the_id_of_an_unnamed_create_is_fixed_before_it_queues() {
    let (_dir, agents) = writable(json!({})).await;
    let payload = json!({ "name": "Concurrent", "body": "Body" }).as_object().unwrap().clone();
    let first = agents
        .job({
            let p = payload.clone();
            move |f, l| edit::plan_save(f, l, &p, None)
        })
        .await
        .unwrap()
        .unwrap();
    let second = agents
        .job({
            let p = payload.clone();
            move |f, l| edit::plan_save(f, l, &p, None)
        })
        .await
        .unwrap()
        .unwrap();
    // Two creates that are both waiting have not written yet: both name the same id.
    assert_eq!((first.id.as_str(), second.id.as_str()), ("concurrent", "concurrent"));
    agents.save(&payload).await.unwrap();
    // After the first wrote, the one queued behind it still saves to the id it was queued under.
    let queued = agents
        .job({
            let p = payload.clone();
            move |f, l| edit::plan_save(f, l, &p, Some("concurrent"))
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(queued.id, "concurrent");
    let late = agents
        .job({
            let p = payload.clone();
            move |f, l| edit::plan_save(f, l, &p, None)
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(late.id, "concurrent-2");
}

#[tokio::test]
async fn the_id_keeps_its_turn_until_the_write_job_has_finished() {
    let (dir, agents) = writable(json!({})).await;
    let data = dir.path().join("data");
    let writes = agents.writes().unwrap();
    let turn = lifecycle(&data, "held").await;
    let probe_data = data.clone();
    let (busy_inside, turn) =
        agents.write_job(&writes, turn, move |_, _| futures::FutureExt::now_or_never(lifecycle(&probe_data, "held")).is_none()).await.unwrap();
    assert!(busy_inside, "another change of the id started beside the write");
    assert!(futures::FutureExt::now_or_never(lifecycle(&data, "held")).is_none(), "the caller still holds the turn");
    drop(turn);
    assert!(futures::FutureExt::now_or_never(lifecycle(&data, "held")).is_some());
}

#[tokio::test]
async fn hidden_frontmatter_is_written_with_integer_like_keys_first() {
    let (dir, agents) = writable(json!({})).await;
    let folder = dir.path().join("data").join("agents").join("keyed");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("AGENT.md"), "---\nname: Keyed\nzeta: z\n2: two\n1: one\n---\n\nBody\n").unwrap();
    let payload = json!({ "id": "keyed", "name": "Keyed", "body": "Body" }).as_object().unwrap().clone();
    agents.save(&payload).await.unwrap();
    let text = std::fs::read_to_string(folder.join("AGENT.md")).unwrap();
    assert!(text.starts_with("---\n1: one\n2: two\nname: Keyed\nzeta: z\n---"), "{text}");
}

#[tokio::test]
async fn a_config_route_resolves_a_role_alias_and_a_preset_name() {
    let (_dir, agents) = writable(json!({
        "default": "mine",
        "presets": [{ "id": "mine", "provider": "openai", "model": "gpt-x" }],
        "agents": { "maintainer": "mine", "worker": { "provider": "openai", "model": "gpt-y" } },
    }))
    .await;
    let routes = &agents.routes;
    assert_eq!(routes.config_route("maint").unwrap()["model"], "gpt-x");
    assert_eq!(routes.config_route("maintainer").unwrap()["model"], "gpt-x");
    assert_eq!(routes.config_route("Worker").unwrap()["model"], "gpt-y");
    assert_eq!(routes.config_route("ghost"), None);
    assert_eq!(routes.config_route(""), None);
}

#[tokio::test]
async fn the_catalog_shows_the_avatars_of_rows_lead_and_archived_agents() {
    let (dir, agents) = writable(json!({})).await;
    let data = dir.path().join("data");
    let mascot = r##"{"name":"Pal","avatar":{"kind":"mascot","species":"corgi","color":"#5b9bff"}}"##;
    for (rel, text) in [("agents/pal/AGENT.md", "---\nname: Pal\n---\n\nBody\n"), ("agents/pal/agent.json", mascot), ("agents/lead/agent.json", mascot)] {
        let file = data.join(rel);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    let expected = agents.rows().await.unwrap().into_iter().find(|row| row.id == "pal").unwrap().avatar;
    assert_eq!(expected["kind"], "mascot");
    assert_eq!(agents.lead_status().await.unwrap().avatar["kind"], "mascot");
    std::fs::write(data.join("agents/pal").join(DELETED_MARKER), "").unwrap();
    let who = agents.archived_identity("pal").await.unwrap().unwrap();
    assert_eq!((who.name.as_str(), who.avatar["kind"].as_str()), ("Pal", Some("mascot")));
}

fn payload(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// The `noFileEdits` switch is saved and read back: on in the editor's view, the catalog row and
/// the definition; a save that does not name it keeps it; off is saved as off; any other value is
/// refused.
#[tokio::test]
async fn the_no_file_edits_switch_round_trips_through_save_and_load() {
    let (_dir, agents) = writable(json!({})).await;
    let catalog_flag = |catalog: Value| catalog.as_array().unwrap().iter().find(|row| row["id"] == "checker").unwrap()["definition"]["noFileEdits"].clone();
    agents.save(&payload(json!({ "name": "Checker", "body": "Body", "noFileEdits": true }))).await.unwrap();
    assert!(agents.load("checker").await.unwrap().unwrap().no_file_edits);
    assert_eq!(agents.get("checker").await.unwrap()["noFileEdits"], json!(true));
    assert_eq!(catalog_flag(agents.catalog().await.unwrap()), json!(true));

    agents.save(&payload(json!({ "id": "checker", "name": "Checker", "body": "Other" }))).await.unwrap();
    assert!(agents.load("checker").await.unwrap().unwrap().no_file_edits, "a save that does not name the switch keeps it");

    agents.save(&payload(json!({ "id": "checker", "name": "Checker", "body": "Other", "noFileEdits": false }))).await.unwrap();
    assert!(!agents.load("checker").await.unwrap().unwrap().no_file_edits);
    assert_eq!(agents.get("checker").await.unwrap()["noFileEdits"], json!(false));
    assert_eq!(catalog_flag(agents.catalog().await.unwrap()), json!(false));

    assert!(agents.save(&payload(json!({ "id": "checker", "name": "Checker", "body": "Other", "noFileEdits": "yes" }))).await.is_err());
    assert!(!agents.load("checker").await.unwrap().unwrap().no_file_edits);
}

/// A shipped default of on reaches the role and a fresh copy of it; a user's copy that turns it
/// off stays off, and a copy written before the switch existed (no key) is off as it was.
#[tokio::test]
async fn a_shipped_default_holds_until_the_users_copy_says_otherwise() {
    let (dir, agents) = writable(json!({})).await;
    let (data, shipped) = (dir.path().join("data"), dir.path().join("shipped"));
    for (root, rel, text) in [
        (&shipped, "agents/reviewer/AGENT.md", "---\nname: Reviewer\n---\n\nRead only.\n"),
        (&shipped, "agents/reviewer/agent.json", r#"{"id":"reviewer","name":"Reviewer","entry":"AGENT.md","noFileEdits":true}"#),
        (&shipped, "agents/advisor/AGENT.md", "---\nname: Advisor\n---\n\nAdvise.\n"),
        (&shipped, "agents/advisor/agent.json", r#"{"id":"advisor","name":"Advisor","entry":"AGENT.md","noFileEdits":true}"#),
        (&data, "agents/advisor/AGENT.md", "---\nname: Advisor\n---\n\nMy advisor.\n"),
        (&data, "agents/advisor/agent.json", r#"{"name":"Advisor"}"#),
    ] {
        let file = root.join(rel);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    assert!(agents.load("reviewer").await.unwrap().unwrap().no_file_edits);
    assert!(!agents.load("advisor").await.unwrap().unwrap().no_file_edits, "the user's older copy says nothing: off");

    agents.save(&payload(json!({ "id": "reviewer", "name": "Reviewer", "body": "Read and run tests." }))).await.unwrap();
    assert!(agents.load("reviewer").await.unwrap().unwrap().no_file_edits, "a new copy starts from the shipped manifest");

    agents.save(&payload(json!({ "id": "reviewer", "name": "Reviewer", "body": "Read only.", "noFileEdits": false }))).await.unwrap();
    assert!(!agents.load("reviewer").await.unwrap().unwrap().no_file_edits, "turning the default off is kept, not folded back into the shipped role");
}

#[tokio::test]
async fn shipped_security_agent_is_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let path = dir.path().join("mixdog-config.json");
    std::fs::write(&path, serde_json::to_vec(&mixdog_core_config::config::agent_routes::stored_file_of(&json!({}))).unwrap()).unwrap();
    let (config, _) = Config::open(path, Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src");
    let agents = AgentDefinitions::new(
        shipped,
        dir.path().join("data"),
        tokens.interactive_io,
        AgentRoutes::new(config, dir.path().join("data")),
        Arc::new(Evidence { greeted: HashMap::new(), chatted: HashMap::new(), owns: false }),
        Arc::new(|| Value::Null),
        dir.path().join("workspace"),
    );
    let security = agents.load("security").await.unwrap().expect("shipped security agent");
    assert!(security.no_file_edits);
    assert!(!security.body.contains("unless the brief explicitly requests remediation"));
    assert!(security.body.contains("Lead"));
    let catalog = agents.catalog().await.unwrap();
    let row = catalog.as_array().unwrap().iter().find(|row| row["id"] == "security").expect("security catalog row");
    assert_eq!(row["definition"]["noFileEdits"], json!(true));
}

#[tokio::test]
async fn unreadable_mixy_home_does_not_abort_other_agents_migration() {
    struct UnreadableMixyHome;

    #[async_trait]
    impl AgentEvidence for UnreadableMixyHome {
        async fn home_greeted(&self, agent_id: &str) -> bool {
            agent_id == "pal"
        }
        async fn home_chatted(&self, _: &str) -> Result<bool, String> {
            Err("home log corrupt".into())
        }
        async fn mixy_owns_routines(&self) -> Result<bool, String> {
            Ok(false)
        }
    }

    let (dir, agents) = writable(json!({})).await;
    let data = dir.path().join("data");
    write_files(
        &data,
        &json!({
            "agents/helper/AGENT.md": "---\nname: Helper\n---\n\nWorkflow role.\n",
            "agents/pal/AGENT.md": "---\nname: Pal\n---\n\nChat companion.\n",
            "agents/pal/agent.json": "{\"name\":\"Pal\"}\n",
        }),
    );

    let (kind, split) = agents.migrate_agent_store(&UnreadableMixyHome, Arc::new(|_, _| {})).await.expect("migration keeps running");
    assert!(kind.stamped.contains(&"helper".to_owned()), "workflow agent stamped: {kind:?}");
    assert!(std::fs::read_to_string(data.join("agents/helper/AGENT.md")).unwrap().contains("kind: agent"));
    assert!(split.bots.contains(&"pal".to_owned()), "bot moved to bots/: {split:?}");
    assert!(data.join("bots/pal/AGENT.md").exists());
    assert!(data.join("bots/migration.json").exists());
}

#[tokio::test]
async fn reset_restores_shipped_starter_without_archiving_and_refuses_others() {
    let (dir, agents) = writable(json!({})).await;
    let shipped = dir.path().join("shipped");
    let data = dir.path().join("data");
    write_files(
        &shipped,
        &json!({
            "agents/worker/AGENT.md": "---\nname: Worker\n---\n\nShipped worker body.\n",
            "agents/explore/AGENT.md": "---\nname: Explore\n---\n\nShipped explore body.\n",
        }),
    );
    write_files(
        &data,
        &json!({
            "agents/worker/AGENT.md": "---\nname: Worker\n---\n\nCustom worker body.\n",
            "agents/worker/agent.json": "{\"name\":\"Worker\"}\n",
            "agents/custom/AGENT.md": "---\nname: Custom\n---\n\nPurely custom.\n",
            "bots/pal/AGENT.md": "---\nname: Pal\nkind: bot\n---\n\nBot.\n",
        }),
    );

    let reset = agents.reset("worker").await.expect("starter reset succeeds");
    assert_eq!(reset["id"], "worker");
    assert!(reset["body"].as_str().unwrap_or_default().contains("Shipped worker body."));
    assert!(!data.join("agents/worker").exists(), "user override dir removed without archiving");
    assert!(!data.join("agents/worker").join(DELETED_MARKER).exists());

    let again = agents.reset("worker").await.unwrap_err().to_string();
    assert_eq!(again, "agent \"worker\" has no user override to reset");

    for bad in ["unknown-role", "custom", "title-agent", "pal", "lead", ""] {
        assert!(agents.reset(bad).await.is_err(), "expected refusal for {bad:?}");
    }
    assert!(data.join("agents/custom/AGENT.md").exists());
    assert!(data.join("bots/pal/AGENT.md").exists());
    assert!(agents.reset("explore").await.unwrap_err().to_string().contains("no user override to reset"));
}

#[tokio::test]
async fn reset_refuses_and_preserves_archived_tombstoned_and_purging_starters() {
    let (dir, agents) = writable(json!({})).await;
    let shipped = dir.path().join("shipped");
    let data = dir.path().join("data");
    write_files(
        &shipped,
        &json!({
            "agents/worker/AGENT.md": "---\nname: Worker\n---\n\nShipped worker.\n",
            "agents/reviewer/AGENT.md": "---\nname: Reviewer\n---\n\nShipped reviewer.\n",
            "agents/advisor/AGENT.md": "---\nname: Advisor\n---\n\nShipped advisor.\n",
            "agents/writer/AGENT.md": "---\nname: Writer\n---\n\nShipped writer.\n",
            "agents/security/AGENT.md": "---\nname: Security\n---\n\nShipped security.\n",
        }),
    );
    write_files(
        &data,
        &json!({
            "agents/worker/.deleted": "deleted\n",
            "agents/worker/AGENT.md.archived": "---\nname: Worker\n---\n\nArchived worker.\n",
            "agents/reviewer/.deleted": "deleted\n",
            "agents/advisor/AGENT.md": "---\nname: Advisor\n---\n\nLive advisor.\n",
            "agents/advisor/AGENT.md.archived": "---\nname: Advisor\n---\n\nKept archive.\n",
            "agents/writer/.purging": "purging\n",
            "agents/writer/.deleted": "deleted\n",
            "agents/writer/AGENT.md.archived": "---\nname: Writer\n---\n\nPurging writer.\n",
            "agents/security/agent.json": "{\"name\":\"Security\"}\n",
        }),
    );

    let archived_err = agents.reset("worker").await.unwrap_err().to_string();
    assert!(archived_err.contains("deleted"), "{archived_err}");
    assert!(data.join("agents/worker").join(DELETED_MARKER).exists());
    assert!(data.join("agents/worker/AGENT.md.archived").exists());
    assert!(agents.load("worker").await.unwrap().is_none(), "deleted starter must stay deleted");

    let tombstone_err = agents.reset("reviewer").await.unwrap_err().to_string();
    assert!(tombstone_err.contains("deleted"), "{tombstone_err}");
    assert!(data.join("agents/reviewer").join(DELETED_MARKER).exists());
    assert!(agents.load("reviewer").await.unwrap().is_none(), "purged starter must stay deleted");

    let stray_archive_err = agents.reset("advisor").await.unwrap_err().to_string();
    assert!(stray_archive_err.contains("AGENT.md.archived"), "{stray_archive_err}");
    assert!(data.join("agents/advisor/AGENT.md").exists());
    assert!(data.join("agents/advisor/AGENT.md.archived").exists());

    let purging_err = agents.reset("writer").await.unwrap_err().to_string();
    assert!(purging_err.contains("being deleted for good"), "{purging_err}");
    assert!(data.join("agents/writer/.purging").exists());
    assert!(data.join("agents/writer").join(DELETED_MARKER).exists());
    assert!(data.join("agents/writer/AGENT.md.archived").exists());

    let no_override_err = agents.reset("security").await.unwrap_err().to_string();
    assert_eq!(no_override_err, "agent \"security\" has no user override to reset");
    assert!(data.join("agents/security/agent.json").exists());
}

#[tokio::test]
async fn migrate_agent_store_moves_mixy_agent_body_into_mixy_rule_after_bot_split_and_stays_idempotent() {
    struct NoEvidence;

    #[async_trait]
    impl AgentEvidence for NoEvidence {
        async fn home_greeted(&self, _: &str) -> bool {
            false
        }
        async fn home_chatted(&self, _: &str) -> Result<bool, String> {
            Ok(false)
        }
        async fn mixy_owns_routines(&self) -> Result<bool, String> {
            Ok(false)
        }
    }

    let (dir, agents) = writable(json!({})).await;
    let shipped = dir.path().join("shipped");
    let data = dir.path().join("data");
    write_files(&shipped, &json!({ "rules/bot-mode/MIXY.md": "- Default Mixy rule.\n" }));
    write_files(
        &data,
        &json!({
            "agents/lead/agent.json": "{\"created\":true,\"name\":\"Mixy\"}\n",
            "agents/lead/AGENT.md": "- User profile rule.\n",
        }),
    );

    let (_, split) = agents.migrate_agent_store(&NoEvidence, Arc::new(|_, _| {})).await.unwrap();
    assert!(split.mixy);
    assert!(!data.join("bots/mixy/AGENT.md").exists());
    assert_eq!(agents.lead_agent_body().await.unwrap(), "- Default Mixy rule.\n\n- User profile rule.");
    assert_eq!(std::fs::read_to_string(data.join("rules/bot-mode/MIXY.md")).unwrap(), "- Default Mixy rule.\n\n- User profile rule.\n");

    let (_, again) = agents.migrate_agent_store(&NoEvidence, Arc::new(|_, _| {})).await.unwrap();
    assert!(again.skipped);
    assert!(!data.join("bots/mixy/AGENT.md").exists());
    assert_eq!(std::fs::read_to_string(data.join("rules/bot-mode/MIXY.md")).unwrap(), "- Default Mixy rule.\n\n- User profile rule.\n");
}
