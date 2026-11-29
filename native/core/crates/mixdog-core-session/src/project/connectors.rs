//! The per-project connector switches (Node `agent-connectors.mjs` `getProjectConnectors` and
//! `setProjectConnectorEnabled`): which of the installed connectors a registered Project allows.
//! The policy lives in `<data>/project-connectors.json`, keyed by the Project's path; an
//! edit rewrites the file under its lock and answers the project's switches again. A file
//! reached through a link is read through the recorded connector merges, as dispatch reads it
//! (`mixdog_mcp::connector_merges`), and not edited while that record does not read.

use std::collections::BTreeSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use mixdog_core_agents::agents::ConnectorCatalog;
use mixdog_core_base::support::on_lane;
use mixdog_mcp::connector_merges::HELD_POLICY;
use mixdog_mcp::connector_merges::Merges;
use mixdog_mcp::connector_merges::PENDING_FILE;
use mixdog_mcp::connector_merges::read_merges;
use mixdog_mcp::permissions::PROJECT_CONNECTORS_FILE;
use mixdog_mcp::permissions::Policy;
use mixdog_mcp::permissions::PolicyIo;
use mixdog_mcp::permissions::Projects;
use mixdog_mcp::permissions::read_projects;
use mixdog_mcp::scopes::within_projects;
use mixdog_rt::CancellationToken;
use mixdog_rt::InLane;
use mixdog_statefile::WriteLane;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::service::Registry;

/// Node's `NO_WIDEN_MESSAGE`.
const NO_WIDEN_MESSAGE: &str = "This change would widen what the bot may do without asking; make it on the desktop.";

/// `samePath(left, right)`: each lies within the other.
fn same_path(left: &str, right: &str) -> bool {
    within_projects(Path::new(left), &[right.to_owned()]) && within_projects(Path::new(right), &[left.to_owned()])
}

/// `requireId`: the trimmed text, or `<label> is required`.
fn require_id(value: &str, label: &str) -> Result<String, String> {
    let id = mixdog_js::js_trim(value);
    if id.is_empty() { Err(format!("{label} is required")) } else { Ok(id.to_owned()) }
}

fn utf16_sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort_by_key(|id| id.encode_utf16().collect::<Vec<u16>>());
    ids.dedup();
    ids
}

/// The projects' file and, for one reached through a link, the merges it is read through: only such a file can still
/// name a server merged into another; one read normally was rewritten and is read as it is (`None`).
fn read_policies<L: WriteLane>(lane: &InLane<L>, data: &Path, file: &Path) -> (Projects, Option<Merges>) {
    let merges = mixdog_statefile::link_below(lane, data, file).map(|_| read_merges(lane, &data.join(PENDING_FILE)));
    (read_projects(lane, file), merges)
}

/// A root's switched-off connectors as dispatch reads them: through `merges` for a file reached through a link, `None`
/// while that record does not read.
fn mapped(off: &BTreeSet<String>, merges: Option<&Merges>) -> Option<BTreeSet<String>> {
    match merges {
        None => Some(off.clone()),
        Some(merges) => merges.policy(Policy { off: off.clone(), ..Policy::default() }).map(|policy| policy.off),
    }
}

/// A clone reads and writes the same file under its lock.
#[derive(Clone)]
pub struct ProjectConnectors {
    projects: Arc<dyn Registry>,
    /// The installed connectors (`installedIds()`: `mcpStatus().servers` in listing order), the
    /// catalog the agent connector switches read.
    installed: Arc<dyn ConnectorCatalog>,
    data: PathBuf,
    file: PathBuf,
    io: PolicyIo,
}

impl ProjectConnectors {
    pub fn new(projects: Arc<dyn Registry>, installed: Arc<dyn ConnectorCatalog>, data_dir: &Path, io: PolicyIo) -> Self {
        Self { projects, installed, data: data_dir.to_path_buf(), file: data_dir.join(PROJECT_CONNECTORS_FILE), io }
    }

    /// The registered Project at `project_path` (its path is the policy key).
    async fn registered(&self, project_path: &str) -> Result<String, String> {
        let path = require_id(project_path, "project path")?;
        self.projects.registered(&path).await?.ok_or_else(|| format!("project not registered: {path}"))
    }

    /// `[{ id, enabled }]` for each installed connector under the projects' file, as dispatch reads it.
    async fn switches(&self, (policies, merges): &(Projects, Option<Merges>), root: &str) -> Result<Value, String> {
        let mut closed = matches!(policies, Projects::DenyAll);
        let mut off: BTreeSet<String> = BTreeSet::new();
        if let Projects::Roots(list) = policies {
            for entry in list.iter().filter(|entry| same_path(&entry.root, root)) {
                match mapped(&entry.off, merges.as_ref()) {
                    Some(ids) => off.extend(ids),
                    None => closed = true,
                }
            }
        }
        Ok(Value::Array(
            self.installed
                .installed()
                .await?
                .into_iter()
                .map(|id| {
                    let enabled = !closed && !off.contains(&id);
                    json!({ "id": id, "enabled": enabled })
                })
                .collect(),
        ))
    }

    async fn read(&self, cancel: &CancellationToken) -> Result<(Projects, Option<Merges>), String> {
        let (data, file) = (self.data.clone(), self.file.clone());
        on_lane(self.io.maintenance, cancel, move |lane| read_policies(lane, &data, &file)).await.map_err(|error| error.to_string())
    }

    /// `getProjectConnectors(projectPath)`: each installed connector and whether the project
    /// allows it.
    pub async fn get(&self, project_path: &str, cancel: &CancellationToken) -> Result<Value, String> {
        let root = self.registered(project_path).await?;
        self.switches(&self.read(cancel).await?, &root).await
    }

    /// `setProjectConnectorEnabled(projectPath, connectorId, enabled, options)`: switch one
    /// connector on or off for the project, then the project's switches. With `no_widen` (a
    /// remote client) switching one on that is off now is refused, judged on the file as it is
    /// under its lock.
    pub async fn set_enabled(
        &self,
        project_path: &str,
        connector_id: &str,
        enabled: &Value,
        no_widen: bool,
        cancel: &CancellationToken,
    ) -> Result<Value, String> {
        let id = require_id(connector_id, "connector id")?;
        // The raw wire value: Node checks `typeof enabled` after the id and before the project.
        let Value::Bool(enabled) = *enabled else { return Err("enabled must be a boolean".to_owned()) };
        let root = self.registered(project_path).await?;
        let (data, key_root) = (self.data.clone(), root.clone());
        let written = on_lane(self.io.durability, cancel, move |lane| write_switch(lane, &data, &key_root, &id, enabled, no_widen))
            .await
            .map_err(|error| error.to_string())?;
        written?;
        self.switches(&self.read(cancel).await?, &root).await
    }
}

/// Rewrites the policy file under its lock with connector `id` switched on or off for `root`. With `no_widen`, switching on a
/// connector that is off is refused, judged on the file as it is under the lock. A file reached through a link is saved as
/// dispatch reads it, every merged-away server it names under the surviving one, and not at all while the merge record
/// does not read: the save replaces what it names, and what that means now is unknown.
fn write_switch(lane: &InLane<mixdog_rt::DurabilityIo>, data: &Path, root: &str, id: &str, enabled: bool, no_widen: bool) -> Result<(), String> {
    let file = &data.join(PROJECT_CONNECTORS_FILE);
    mixdog_statefile::with_lock(lane, file, &mixdog_statefile::LockOpts::default(), || {
        let (policies, merges) = read_policies(lane, data, file);
        let mut by_root: Vec<(String, Vec<String>)> = match policies {
            // A file that cannot be read is never overwritten: it may hold switches.
            Projects::DenyAll => return Err(format!("{PROJECT_CONNECTORS_FILE} cannot be read; fix or remove it first")),
            Projects::Absent => Vec::new(),
            Projects::Roots(list) => {
                let mut by_root = Vec::new();
                for entry in list {
                    let off = mapped(&entry.off, merges.as_ref()).ok_or_else(|| HELD_POLICY.to_owned())?;
                    by_root.push((entry.root, off.into_iter().collect()));
                }
                by_root
            }
        };
        let at = by_root.iter().position(|(entry, _)| same_path(entry, root));
        let at = at.unwrap_or_else(|| {
            by_root.push((root.to_owned(), Vec::new()));
            by_root.len() - 1
        });
        let current = &mut by_root[at].1;
        if no_widen && enabled && current.iter().any(|entry| entry == id) {
            return Err(NO_WIDEN_MESSAGE.to_owned());
        }
        current.retain(|entry| entry != id);
        if !enabled {
            current.push(id.to_owned());
        }
        let mut projects = Map::new();
        for (root, off) in by_root {
            if !off.is_empty() {
                projects.insert(root, json!({ "off": utf16_sorted(off) }));
            }
        }
        mixdog_statefile::write_json(lane, file, &json!({ "projects": projects }), &mixdog_statefile::Opts::default())
            .map(drop)
            .map_err(|error| error.to_string())
    })
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test fixtures write the policy files directly")]
mod tests {
    use async_trait::async_trait;
    use mixdog_mcp::permissions::ConnectorPolicy;

    use super::*;

    struct One(String);

    #[async_trait]
    impl Registry for One {
        async fn registered(&self, path: &str) -> Result<Option<String>, String> {
            Ok((path == self.0).then(|| self.0.clone()))
        }
    }

    struct Installed;

    #[async_trait]
    impl ConnectorCatalog for Installed {
        async fn installed(&self) -> Result<Vec<String>, String> {
            Ok(vec!["gmail".into(), "linear".into()])
        }
        async fn tool_names(&self, _: &str) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }
        fn connector_of(&self, _: &str) -> Option<String> {
            None
        }
    }

    /// The project at `root`'s switches over `data`, and dispatch's policy over the same folder.
    fn project(data: &Path, root: &Path) -> (ProjectConnectors, Arc<ConnectorPolicy>) {
        let tokens = mixdog_rt::testing::tokens();
        let io = PolicyIo { maintenance: tokens.maintenance_io, interactive: tokens.interactive_io, durability: tokens.durability_io };
        let registry = Arc::new(One(root.to_string_lossy().into_owned()));
        (ProjectConnectors::new(registry, Arc::new(Installed), data, io), ConnectorPolicy::new(data.to_path_buf(), io))
    }

    fn policy(root: &Path, off: &[&str]) -> String {
        let mut projects = Map::new();
        projects.insert(root.to_string_lossy().into_owned(), json!({ "off": off }));
        json!({ "projects": projects }).to_string()
    }

    fn switches(gmail: bool, linear: bool) -> Value {
        json!([{ "id": "gmail", "enabled": gmail }, { "id": "linear", "enabled": linear }])
    }

    /// In an installation with no link, the zero-length merge record a cut 1.4.5 start left is not read: the project's
    /// switches read as v1.5.0 read them, `linear` on beside the `linear-2` they switch off, as dispatch reads them, and
    /// switching `gmail` off saves that choice over them, nothing else.
    #[tokio::test(flavor = "multi_thread")]
    async fn without_a_link_the_switches_read_and_save_as_they_are_whatever_the_merge_record_holds() {
        let dir = tempfile::tempdir().unwrap();
        let (data, root) = (dir.path().join("data"), dir.path().join("ws"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join(PROJECT_CONNECTORS_FILE), policy(&root, &["linear-2"])).unwrap();
        std::fs::write(data.join(PENDING_FILE), "").unwrap();
        let (connectors, dispatch) = project(&data, &root);
        let (key, cancel, paths) = (root.to_string_lossy().into_owned(), CancellationToken::new(), [root.clone()]);

        assert_eq!(connectors.get(&key, &cancel).await.unwrap(), switches(true, true));
        dispatch.reload().await;
        assert!(!dispatch.project_disabled(&paths, "mcp__linear__list_issues"));

        assert_eq!(connectors.set_enabled(&key, "gmail", &json!(false), false, &cancel).await.unwrap(), switches(false, true));
        let stored: Value = serde_json::from_slice(&std::fs::read(data.join(PROJECT_CONNECTORS_FILE)).unwrap()).unwrap();
        assert_eq!(stored, serde_json::from_str::<Value>(&policy(&root, &["gmail", "linear-2"])).unwrap());
        dispatch.reload().await;
        assert!(dispatch.project_disabled(&paths, "mcp__gmail__read"));
        assert!(!dispatch.project_disabled(&paths, "mcp__linear__list_issues"));
    }

    /// #416: the project policy is a link into another tool's tree and switches off `linear-2`, which a 1.4.5 start merged
    /// into `linear` and recorded for it. The switches read it as dispatch does, `linear` off; switching `linear` on saves
    /// that choice, and both then read it on.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_linked_project_policy_reads_through_the_recorded_merges_as_dispatch_does() {
        let dir = tempfile::tempdir().unwrap();
        let (data, root, other) = (dir.path().join("data"), dir.path().join("ws"), dir.path().join("other.json"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(&other, policy(&root, &["linear-2"])).unwrap();
        std::os::unix::fs::symlink(&other, data.join(PROJECT_CONNECTORS_FILE)).unwrap();
        std::fs::write(data.join(PENDING_FILE), r#"{"merged":[{"name":"linear","from":["linear","linear-2"]}]}"#).unwrap();
        let (connectors, dispatch) = project(&data, &root);
        let (key, cancel, paths) = (root.to_string_lossy().into_owned(), CancellationToken::new(), [root.clone()]);

        assert_eq!(connectors.get(&key, &cancel).await.unwrap(), switches(true, false));
        dispatch.reload().await;
        assert!(dispatch.project_disabled(&paths, "mcp__linear__list_issues"));

        assert_eq!(connectors.set_enabled(&key, "linear", &json!(true), false, &cancel).await.unwrap(), switches(true, true));
        dispatch.reload().await;
        assert!(!dispatch.project_disabled(&paths, "mcp__linear__list_issues"));
    }

    /// #416: the project policy is a link into another tool's tree and the merge record parses but holds no valid group.
    /// The project it names has every switch off, as dispatch enforces it, and an edit is refused, saying why, rather than
    /// saved over that view: the policy stays as it is.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_linked_project_policy_is_not_edited_while_the_merge_record_does_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let (data, root, other) = (dir.path().join("data"), dir.path().join("ws"), dir.path().join("other.json"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(&other, policy(&root, &["linear-2"])).unwrap();
        std::os::unix::fs::symlink(&other, data.join(PROJECT_CONNECTORS_FILE)).unwrap();
        std::fs::write(data.join(PENDING_FILE), r#"{"merged":[{"name":"linear","frum":["linear","linear-2"]}]}"#).unwrap();
        let (connectors, dispatch) = project(&data, &root);
        let (key, cancel, paths) = (root.to_string_lossy().into_owned(), CancellationToken::new(), [root.clone()]);

        assert_eq!(connectors.get(&key, &cancel).await.unwrap(), switches(false, false));
        dispatch.reload().await;
        assert!(dispatch.project_disabled(&paths, "mcp__gmail__read"));
        assert_eq!(connectors.set_enabled(&key, "gmail", &json!(false), false, &cancel).await, Err(HELD_POLICY.to_owned()));
        assert_eq!(std::fs::read_to_string(&other).unwrap(), policy(&root, &["linear-2"]));
        assert_eq!(std::fs::read_link(data.join(PROJECT_CONNECTORS_FILE)).unwrap(), other);
    }
}
