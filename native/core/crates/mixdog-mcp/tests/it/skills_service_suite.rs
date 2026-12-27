//! The skill methods of the runtime API over a data folder in a temp dir: what creating, saving, removing and listing skills answers
//! and leaves on disk, which names move with a rename, and the words of each refusal. Plugin and bundled skills are read-only.
//! (Node `session-runtime/skills-api.mjs`, whose answers these keep.)
#![allow(clippy::disallowed_methods, reason = "test fixtures lay out skill folders")]

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::DomainService;
use mixdog_core_api::Reply;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::ids::Method;
use mixdog_mcp::extension_service::ExtensionConfig;
use mixdog_mcp::extension_service::ExtensionHost;
use mixdog_mcp::scopes::ExtensionScopes;
use mixdog_mcp::skill_catalog::SkillCatalog;
use mixdog_mcp::skill_catalog::SkillLoad;
use mixdog_mcp::skill_catalog::SkillSettings;
use mixdog_mcp::skill_catalog::SkillSettingsSource;
use mixdog_mcp::skills::SkillGate;
use mixdog_mcp::skills::SkillRoot;
use mixdog_mcp::skills::SkillSource;
use mixdog_mcp::skills_service::ProjectWorkspaces;
use mixdog_mcp::skills_service::SkillsService;
use mixdog_mcp::skills_watch::SkillsWatch;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

struct Config {
    agent: Mutex<Map<String, Value>>,
}

#[async_trait]
impl ExtensionConfig for Config {
    fn agent(&self) -> Map<String, Value> {
        self.agent.lock().unwrap().clone()
    }

    async fn save_agent(&self, _: &Map<String, Value>, after: &Map<String, Value>) -> Result<(), String> {
        *self.agent.lock().unwrap() = after.clone();
        Ok(())
    }

    fn set_disabled_skills(&self, names: &[String]) {
        let mut agent = self.agent.lock().unwrap();
        let mut section = agent.get("skills").and_then(Value::as_object).cloned().unwrap_or_default();
        section.insert("disabled".to_owned(), json!(names));
        agent.insert("skills".to_owned(), Value::Object(section));
    }
}

struct Host {
    log: Mutex<Vec<String>>,
    cwd: PathBuf,
}

#[async_trait]
impl ExtensionHost for Host {
    async fn reconcile_plugins_and_announce(&self) {}

    async fn announce(&self, kind: &str) {
        self.log.lock().unwrap().push(format!("announce:{kind}"));
    }

    async fn announce_without_invalidating(&self, kind: &str) {
        self.log.lock().unwrap().push(format!("announce:{kind}:keep"));
    }

    async fn tool_names(&self) -> Result<Vec<String>, String> {
        Ok(vec!["read".to_owned()])
    }

    async fn reconnect_mcp_and_announce(&self, _: Option<&str>, _: bool, _: &[String]) -> Value {
        Value::Null
    }

    async fn reconnect_all_mcp_and_announce(&self) -> Value {
        Value::Null
    }

    async fn schedule_mcp_toggle(&self, _: &str, _: bool) -> Value {
        Value::Null
    }

    async fn publish_mcp_changes(&self, _: &[(String, bool)]) {}

    async fn announce_mcp_changes(&self, _: &[(String, bool)]) {}

    async fn connect_configured_mcp(&self, _: &str, _: bool) -> Value {
        Value::Null
    }

    fn invalidate_skills(&self) {
        self.log.lock().unwrap().push("invalidateSkills".to_owned());
    }

    async fn flush_skills_save(&self) {
        self.log.lock().unwrap().push("flushSkills".to_owned());
    }

    async fn current_cwd(&self, _: Option<&str>) -> Result<PathBuf, String> {
        Ok(self.cwd.clone())
    }

    async fn plugin_mcp_summary(&self, _: Option<&str>) -> Result<Value, String> {
        Ok(Value::Object(Map::new()))
    }

    async fn skills_status(&self, _: Option<&str>) -> Value {
        Value::Null
    }
}

struct Settings(SkillSettings);

impl SkillSettingsSource for Settings {
    fn current(&self) -> SkillSettings {
        self.0.clone()
    }
}

struct Projects;

#[async_trait]
impl ProjectWorkspaces for Projects {
    async fn workspace_cwd(&self, project_path: &str) -> Result<PathBuf, String> {
        if project_path == "unknown" { Err("Project is not available.".to_owned()) } else { Ok(PathBuf::from("/resolved")) }
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    data: PathBuf,
    cwd: PathBuf,
    service: SkillsService,
    config: Arc<Config>,
    host: Arc<Host>,
}

fn fixture(existing: &[(&str, &str)]) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let cwd = dir.path().join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    for (name, text) in existing {
        let folder = data.join("skills").join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("SKILL.md"), text).unwrap();
    }
    let config = Arc::new(Config { agent: Mutex::default() });
    let host = Arc::new(Host { log: Mutex::default(), cwd: cwd.clone() });
    let settings: Arc<dyn SkillSettingsSource> =
        Arc::new(Settings(SkillSettings { gate: SkillGate::default(), scopes: ExtensionScopes::from_config(&Value::Null) }));
    let tokens = mixdog_rt::testing::tokens();
    let root = SkillRoot { dir: data.join("skills"), source: SkillSource::Global, plugin: None };
    let catalog =
        SkillCatalog::new(data.clone(), tokens.maintenance_io.clone(), Arc::new(move |_| vec![root.clone()]), Arc::clone(&settings), &SkillsWatch::new());
    let service =
        SkillsService::new(catalog, settings, config.clone(), host.clone(), Arc::new(Projects), tokens.maintenance_io, tokens.durability_io, data.clone());
    Fixture { _dir: dir, data, cwd, service, config, host }
}

async fn call(service: &SkillsService, method: &'static str, params: Value) -> Result<Value, String> {
    match service.call(CoreRequest { method: Method(method), params, op: None, ctx: CallContext::internal("test") }).await {
        Ok(Reply::Value(value)) => Ok(value),
        Ok(_) => panic!("not a value"),
        Err(CoreError::DomainError { message: Some(message), .. }) => Err(message.to_string()),
        Err(other) => panic!("{other:?}"),
    }
}

fn names(status: &Value) -> Vec<String> {
    status["skills"].as_array().unwrap().iter().map(|row| row["name"].as_str().unwrap().to_owned()).collect()
}

const DEMO: &str = "---\nname: demo\ndescription: Does a thing.\n---\n\nStep one.\n";

#[tokio::test(flavor = "multi_thread")]
async fn a_skill_added_is_written_listed_as_the_users_own_and_announced() {
    let f = fixture(&[]);
    let added =
        call(&f.service, "skills/addSkill", json!({"input": {"name": "demo", "description": "Does a thing.", "instructions": "Step one."}})).await.unwrap();
    assert_eq!(added["skill"]["name"], "demo");
    let file = f.data.join("skills").join("demo").join("SKILL.md");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "---\nname: demo\ndescription: Does a thing.\n---\n\nStep one.\n");
    assert_eq!(names(&added["status"]), ["demo"]);
    let row = &added["status"]["skills"][0];
    assert_eq!(
        (row["editable"].clone(), row["source"].clone(), row["owner"].clone(), row["enabled"].clone()),
        (json!(true), json!("global"), json!({"kind": "user"}), json!(true))
    );
    assert_eq!(added["status"]["cwd"], f.cwd.to_string_lossy().as_ref());
    assert_eq!(added["status"]["tools"], json!([{"name": "read"}]));
    assert_eq!(*f.host.log.lock().unwrap(), ["announce:skills"]);

    let again = call(&f.service, "skills/addSkill", json!({"input": {"name": "demo", "description": "Other."}})).await;
    assert_eq!(again.unwrap_err(), "skill already exists: demo");
    let content = call(&f.service, "skills/skillContent", json!({"name": "  demo "})).await.unwrap();
    assert_eq!((content["content"].as_str(), content["name"].as_str(), content["source"].as_str()), (Some("Step one."), Some("demo"), Some("global")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rename_moves_the_folder_and_the_switched_off_state_to_the_new_name_and_a_taken_name_is_refused() {
    let f = fixture(&[("demo", DEMO), ("other", "---\nname: other\ndescription: Another.\n---\n\nBody\n")]);
    call(&f.service, "skills/setDisabledSkills", json!({"names": ["demo"]})).await.unwrap();

    let taken = call(
        &f.service,
        "skills/saveSkill",
        json!({"input": {"originalName": "demo", "name": "other", "description": "Does a thing.", "instructions": "Step one."}}),
    )
    .await;
    assert_eq!(taken.unwrap_err(), "skill already exists: other");
    assert!(f.data.join("skills").join("demo").is_dir());

    let saved = call(
        &f.service,
        "skills/saveSkill",
        json!({"input": {"originalName": "demo", "name": "renamed", "description": "Does a thing.", "instructions": "Step one."}}),
    )
    .await
    .unwrap();
    assert_eq!((saved["skill"]["originalName"].as_str(), saved["skill"]["name"].as_str()), (Some("demo"), Some("renamed")));
    assert!(!f.data.join("skills").join("demo").exists());
    let text = std::fs::read_to_string(f.data.join("skills").join("renamed").join("SKILL.md")).unwrap();
    assert!(text.starts_with("---\nname: renamed\n"), "{text:?}");
    assert_eq!(call(&f.service, "skills/getDisabledSkills", json!({})).await.unwrap(), json!({"disabled": ["global:renamed"]}));
    assert!(f.host.log.lock().unwrap().contains(&"announce:skills:keep".to_owned()));
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_skill_deletes_its_folder_and_its_switched_off_entry() {
    let f = fixture(&[("demo", DEMO)]);
    call(&f.service, "skills/setDisabledSkills", json!({"names": ["demo", "kept"]})).await.unwrap();
    let removed = call(&f.service, "skills/removeSkill", json!({"input": {"name": "demo"}})).await.unwrap();
    assert_eq!(removed["skill"], json!({"name": "demo"}));
    assert!(!f.data.join("skills").join("demo").exists());
    assert_eq!(names(&removed["status"]), Vec::<String>::new());
    assert_eq!(f.config.agent()["skills"]["disabled"], json!(["kept"]));
}

/// The disabled list as the daemon's settings read it: the config's entries, trimmed and lower-cased, on every call.
struct ConfigGate {
    config: Arc<Config>,
    features: HashSet<String>,
}

impl SkillSettingsSource for ConfigGate {
    fn current(&self) -> SkillSettings {
        let agent = self.config.agent();
        let list = agent.get("skills").and_then(|s| s.get("disabled")).and_then(Value::as_array).cloned().unwrap_or_default();
        let disabled = SkillGate::disabled_set(list.iter().filter_map(Value::as_str));
        let scopes = ExtensionScopes::from_config(agent.get("extensionScopes").unwrap_or(&Value::Null));
        let user_only = SkillGate::user_only_set(agent.get("skills").and_then(|s| s.get("userOnly")));
        SkillSettings { gate: SkillGate { disabled, active_features: self.features.clone(), user_only }, scopes }
    }
}

struct Sources {
    dir: tempfile::TempDir,
    cwd: PathBuf,
    config: Arc<Config>,
    catalog: Arc<SkillCatalog>,
    service: SkillsService,
}

fn skill_doc(name: &str, description: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\n---\n\nBody of {description}\n")
}

/// The user's own skills, plugin `acme`'s and the built-ins (`builtin`, or the shipped folder), with the disabled list in the config.
fn sources(own: &[(&str, &str)], plugin: &[(&str, &str)], builtin: &[(&str, &str)], shipped: Option<PathBuf>, features: &[&str]) -> Sources {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let cwd = dir.path().join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    let (plugin_root, builtin_root) = (dir.path().join("acme").join("skills"), shipped.unwrap_or_else(|| dir.path().join("builtin")));
    for (root, skills) in [(data.join("skills"), own), (plugin_root.clone(), plugin), (builtin_root.clone(), builtin)] {
        for (name, description) in skills {
            std::fs::create_dir_all(root.join(name)).unwrap();
            std::fs::write(root.join(name).join("SKILL.md"), skill_doc(name, description)).unwrap();
        }
    }
    let config = Arc::new(Config { agent: Mutex::default() });
    let host = Arc::new(Host { log: Mutex::default(), cwd: cwd.clone() });
    let settings: Arc<dyn SkillSettingsSource> = Arc::new(ConfigGate { config: config.clone(), features: features.iter().map(|f| (*f).to_owned()).collect() });
    let roots = vec![
        SkillRoot { dir: data.join("skills"), source: SkillSource::Global, plugin: None },
        SkillRoot { dir: plugin_root, source: SkillSource::Plugin, plugin: Some("acme".to_owned()) },
        SkillRoot { dir: builtin_root, source: SkillSource::Builtin, plugin: None },
    ];
    let tokens = mixdog_rt::testing::tokens();
    let catalog = SkillCatalog::new(data.clone(), tokens.maintenance_io.clone(), Arc::new(move |_| roots.clone()), Arc::clone(&settings), &SkillsWatch::new());
    let service =
        SkillsService::new(Arc::clone(&catalog), settings, config.clone(), host, Arc::new(Projects), tokens.maintenance_io, tokens.durability_io, data);
    Sources { dir, cwd, config, catalog, service }
}

impl Sources {
    async fn disable(&self, entries: &[&str]) {
        call(&self.service, "skills/setDisabledSkills", json!({"names": entries})).await.unwrap();
    }

    /// `(key, state, hiddenBy, offBy, replacesBuiltin)` of the status rows named `name`, in source order.
    async fn rows(&self, name: &str) -> Vec<(String, String, Value, Value, bool)> {
        self.rows_in(json!({}), name).await
    }

    /// [`rows`](Self::rows) of a status asked with `params`.
    async fn rows_in(&self, params: Value, name: &str) -> Vec<(String, String, Value, Value, bool)> {
        let status = call(&self.service, "skills/skillsStatus", params).await.unwrap();
        status["skills"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["name"] == name)
            .map(|row| {
                let text = |key: &str| row[key].as_str().unwrap().to_owned();
                (text("key"), text("state"), row["hiddenBy"].clone(), row["offBy"].clone(), row["replacesBuiltin"] == true)
            })
            .collect()
    }

    /// What the `Skill` tool delivers for `name`: the body, or the refusal.
    async fn loaded(&self, name: &str) -> String {
        match self.catalog.load(name, &self.cwd).await.unwrap() {
            SkillLoad::Loaded(resource) => resource.body.trim().to_owned(),
            SkillLoad::Refused(refusal) => refusal.to_string(),
            SkillLoad::NotFound => "not found".to_owned(),
        }
    }

    async fn offered(&self) -> Vec<String> {
        self.catalog.visible(&self.cwd).await.unwrap().into_iter().map(|s| s.key()).collect()
    }
}

fn row(key: &str, state: &str, hidden_by: Option<&str>, off_by: Option<&str>, replaces_builtin: bool) -> (String, String, Value, Value, bool) {
    (key.to_owned(), state.to_owned(), json!(hidden_by), json!(off_by), replaces_builtin)
}

/// A name-only entry of an earlier version, where only the first skill of a name was kept: the name stays off in every source, and a
/// name without one keeps the skill that was used.
#[tokio::test(flavor = "multi_thread")]
async fn a_name_only_entry_keeps_every_skill_of_the_name_off_as_before() {
    let s = sources(&[("demo", "mine")], &[("demo", "the plugin"), ("setup", "the plugin")], &[("demo", "the builtin"), ("setup", "the builtin")], None, &[]);
    s.disable(&["demo"]).await;
    let off = |key: &str| row(key, "off", None, Some("name"), false);
    assert_eq!(s.rows("demo").await, [off("global:demo"), off("plugin:acme:demo"), off("builtin:demo")]);
    assert_eq!(s.loaded("demo").await, "Error: skill \"demo\" is disabled");
    assert_eq!(s.loaded("setup").await, "Body of the plugin");
    assert_eq!(s.offered().await, ["plugin:acme:setup"]);
}

impl Sources {
    async fn disabled(&self) -> Value {
        call(&self.service, "skills/getDisabledSkills", json!({})).await.unwrap()["disabled"].clone()
    }

    async fn switch(&self, key: &str, enabled: bool) -> Result<Value, String> {
        call(&self.service, "skills/setSkillEnabled", json!({"key": key, "enabled": enabled})).await
    }

    /// Writes `SKILL.md` of `name` under `folder` (relative to the fixture's folder) with extra frontmatter.
    fn write(&self, folder: &str, name: &str, description: &str, extra: &str) {
        let dir = self.dir.path().join(folder).join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), format!("---\nname: {name}\ndescription: {description}\n{extra}---\n\nBody of {description}\n")).unwrap();
    }
}

/// Two switches made at once from a bare name entry both hold: the core changes the stored list under its own lock, the
/// bare entry expanded there.
#[tokio::test(flavor = "multi_thread")]
async fn two_switches_at_once_keep_each_others_change() {
    let s = sources(&[("lint", "mine")], &[("setup", "the plugin")], &[("setup", "the builtin")], None, &[]);
    s.disable(&["setup"]).await;
    let (on, off) = tokio::join!(s.switch("plugin:acme:setup", true), s.switch("global:lint", false));
    let (on, off) = (on.unwrap(), off.unwrap());
    assert!(on["disabled"].is_array() && off["disabled"].is_array());
    assert_eq!(s.disabled().await, json!(["builtin:setup", "global:lint"]));
    assert_eq!(s.rows("setup").await, [row("plugin:acme:setup", "inUse", None, None, true), row("builtin:setup", "off", None, Some("source"), false)]);
    assert_eq!(s.rows("lint").await, [row("global:lint", "off", None, Some("source"), false)]);
    assert_eq!(s.switch("plugin:other:setup", true).await.unwrap_err(), "skill not found: plugin:other:setup");
}

impl Sources {}

/// A skill whose file sets `disable-model-invocation` is left out of the model's skill list, its name and text with it, while
/// the user's status still lists it; the saved switch overrides the file both ways, persists in the settings' `skills.userOnly`
/// next to the disabled list, and `null` follows the file again. Unmarked skills stay as they were.
#[tokio::test(flavor = "multi_thread")]
async fn a_user_only_skill_leaves_the_models_list_and_its_saved_switch_overrides_the_file_both_ways() {
    let s = sources(&[("lint", "Checks the style")], &[], &[], None, &[]);
    s.write("data/skills", "deploy", "Ships the release", "disable-model-invocation: true\n");
    let model = || async {
        let listed = s.catalog.model_skills(&s.cwd).await.unwrap();
        (listed.iter().map(|skill| skill.key()).collect::<Vec<_>>(), mixdog_mcp::skills::build_manifest(&listed.iter().map(Arc::as_ref).collect::<Vec<_>>()))
    };
    let service = &s.service;
    let user_only = move |key: &'static str| async move {
        let status = call(service, "skills/skillsStatus", json!({})).await.unwrap();
        let row = status["skills"].as_array().unwrap().iter().find(|row| row["key"] == key).unwrap().clone();
        (row["userOnly"].clone(), row["userOnlyDefault"].clone())
    };
    let save = |key: &'static str, value: Value| call(&s.service, "skills/saveSkill", json!({"input": {"originalName": key, "userOnly": value}}));

    let (keys, manifest) = model().await;
    assert_eq!(keys, ["global:lint"]);
    assert!(manifest.contains("- lint: Checks the style") && !manifest.contains("deploy") && !manifest.contains("Ships the release"), "{manifest}");
    assert_eq!(s.offered().await, ["global:deploy", "global:lint"], "the user still picks it");
    assert_eq!(user_only("global:deploy").await, (json!(true), json!(true)));
    assert_eq!(user_only("global:lint").await, (json!(false), json!(false)));

    assert_eq!(save("global:deploy", json!(false)).await.unwrap()["skill"]["userOnly"], json!(false));
    assert_eq!(model().await.0, ["global:deploy", "global:lint"]);
    assert_eq!(user_only("global:deploy").await, (json!(false), json!(true)));
    save("lint", json!(true)).await.unwrap();
    assert_eq!(model().await.0, ["global:deploy"]);
    s.disable(&["other"]).await;
    assert_eq!(s.config.agent()["skills"], json!({"userOnly": {"global:deploy": false, "global:lint": true}, "disabled": ["other"]}));

    save("global:deploy", Value::Null).await.unwrap();
    assert_eq!(s.config.agent()["skills"]["userOnly"], json!({"global:lint": true}));
    assert_eq!(model().await.0, Vec::<String>::new());
    assert_eq!(save("global:deploy", json!("yes")).await.unwrap_err(), "userOnly must be a boolean or null.");
}
