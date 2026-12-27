//! The plugin declaration digest cache and the push-based skills watcher on real directories.
#![allow(clippy::disallowed_methods, reason = "test fixtures write and inspect directories directly")]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use mixdog_mcp::declaration_cache::DeclarationCache;
use mixdog_mcp::plugins::PluginMcpDeclarations;
use mixdog_mcp::skills_watch::SkillsWatch;
use mixdog_rt::LaneToken;
use mixdog_workspace::watcher::FolderWatcher;
use tokio_util::sync::CancellationToken;

async fn load(cache: &Arc<DeclarationCache>, root: &Path) -> PluginMcpDeclarations {
    let tokens = mixdog_rt::testing::tokens();
    let (cache, root) = (Arc::clone(cache), root.to_path_buf());
    tokens.maintenance_io.submit(&CancellationToken::new(), move |lane| cache.load(lane, &root)).unwrap().await.unwrap()
}

struct NoGit;

impl mixdog_mcp::plugin_admin::GitRunner for NoGit {
    fn run(&self, _: &[String], _: Duration) -> Result<String, String> {
        Err("git is not used".to_owned())
    }
}

struct NoSettings;

impl mixdog_mcp::skill_catalog::SkillSettingsSource for NoSettings {
    fn current(&self) -> mixdog_mcp::skill_catalog::SkillSettings {
        mixdog_mcp::skill_catalog::SkillSettings::default()
    }
}

struct Settings(mixdog_mcp::skills::SkillGate);

impl mixdog_mcp::skill_catalog::SkillSettingsSource for Settings {
    fn current(&self) -> mixdog_mcp::skill_catalog::SkillSettings {
        mixdog_mcp::skill_catalog::SkillSettings { gate: self.0.clone(), ..Default::default() }
    }
}

/// The skill list follows outside edits: a skills root that does not exist when the list is first read, then a skill
/// created, edited and deleted by hand, with nothing but the watcher telling the catalog.
#[tokio::test(flavor = "multi_thread")]
async fn the_skill_list_follows_edits_made_outside_the_app() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let data = base.join("data");
    let admin = Arc::new(mixdog_mcp::plugin_admin::PluginAdmin::new(data.clone(), Arc::new(NoGit), Arc::new(|| {})));
    let defaults = base.join("defaults");
    let skills = Arc::new(SkillsWatch::new());
    let catalog = mixdog_mcp::skill_catalog::SkillCatalog::new(
        data.clone(),
        mixdog_rt::testing::tokens().maintenance_io,
        mixdog_mcp::mcp_glue::McpGlue::skill_roots(admin.clone(), defaults.clone()),
        Arc::new(NoSettings),
        &skills,
    );
    catalog.watch_roots(skills.clone(), mixdog_mcp::mcp_glue::McpGlue::skill_watch_targets(admin, defaults));
    skills.attach(Arc::new(FolderWatcher::new(skills.sink()).unwrap()));
    let mut changes = skills.subscribe();
    assert!(catalog.skills().await.unwrap().is_empty());

    let file = data.join("skills").join("alpha").join("SKILL.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "---\nname: alpha\ndescription: first\n---\nbody\n").unwrap();
    alpha_becomes(&catalog, &mut changes, Some("first")).await;
    std::fs::write(&file, "---\nname: alpha\ndescription: second\n---\nbody\n").unwrap();
    alpha_becomes(&catalog, &mut changes, Some("second")).await;
    // A peer writes an override without calling this service's cache invalidation.
    mixdog_mcp::skill_deps::save_skill_tool_dependencies(
        mixdog_rt::testing::tokens().durability_io,
        &data,
        &file,
        Some(&serde_json::json!([{"type": "tool", "value": "read"}])),
    )
    .await
    .unwrap();
    mixdog_rt::time::timeout(Duration::from_secs(10), async {
        while !catalog.skills().await.unwrap().iter().any(|s| s.tool_dependencies.manifest_names() == ["read"]) {
            changes.changed().await.unwrap();
        }
    })
    .await
    .expect("the peer's tool-link override is seen");
    std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    alpha_becomes(&catalog, &mut changes, None).await;
}

/// Reads the list (never the watcher's own state) until `alpha` has `description`, waiting for a pushed change between reads.
async fn alpha_becomes(catalog: &mixdog_mcp::skill_catalog::SkillCatalog, changes: &mut tokio::sync::watch::Receiver<u64>, description: Option<&str>) {
    mixdog_rt::time::timeout(Duration::from_secs(10), async {
        loop {
            let found = catalog.skills().await.unwrap().iter().find(|s| s.name == "alpha").map(|s| s.description.clone());
            if found.as_deref() == description {
                return;
            }
            changes.changed().await.unwrap();
        }
    })
    .await
    .expect("the catalog follows the change");
}

type Seen = tokio::sync::mpsc::UnboundedReceiver<(String, Vec<String>, mixdog_workspace::watcher::ChangeKind)>;

/// The revision of the recursive watch covering `path`, once no change is waiting to be applied.
async fn revision(watcher: &FolderWatcher, path: &Path) -> Arc<()> {
    mixdog_rt::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(revision) = watcher.recursive_revision(path) {
                return revision;
            }
            mixdog_rt::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the folder is watched")
}
