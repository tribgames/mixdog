//! The real prompt sources: each world is written into a temp folder, read inside an io-interactive lane job, and every
//! query is asked of [`RealSources`] over what was read.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup: real directories and real files")]

#[cfg(windows)]
use std::collections::HashSet;
use std::sync::Arc;

use mixdog_agent::env::Clock;
use std::fs;
use std::path::Path;
use std::path::PathBuf;

use base64::Engine;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::probes::StartupObservations;
use super::real_sources::HostFacts;
use super::real_sources::RealSources;
use super::real_sources::SourceFacts;
use super::real_sources::SourceWants;
use super::source_files::FileReads;
use super::sources::PromptSources;
use mixdog_core_base::support::on_lane;
use mixdog_rt::InLane;
use mixdog_rt::InteractiveIo;

/// Reads what a composition for `wants` can ask for, then answers `ask` from the snapshot alone.
fn read_then<R>(
    lane: &InLane<InteractiveIo>,
    host: HostFacts<'_>,
    observed: &StartupObservations,
    wants: SourceWants,
    ask: impl FnOnce(&RealSources<'_>) -> R,
) -> R {
    let reads = FileReads::new(lane);
    let facts = SourceFacts::read(lane, &reads, host, observed, &wants);
    let snapshot = reads.snapshot();
    let result = ask(&RealSources::new(&snapshot, &facts, host, observed));
    assert_eq!(snapshot.gap(), None);
    assert_eq!(facts.gap(), None);
    result
}

struct Frozen;

impl Clock for Frozen {
    fn now_ms(&self) -> i64 {
        0
    }
}

fn write_world(root: &Path, files: &Value) {
    for file in files.as_array().unwrap() {
        let target = root.join(file["path"].as_str().unwrap());
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        let bytes = match file["b64"].as_str() {
            Some(b64) => base64::engine::general_purpose::STANDARD.decode(b64).unwrap(),
            None => file["text"].as_str().unwrap().as_bytes().to_vec(),
        };
        fs::write(target, bytes).unwrap();
    }
}
#[cfg(windows)]
#[tokio::test]
async fn the_startup_observations_land_in_the_git_and_listing_lines() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    write_world(
        &root,
        &json!([
            {"path": "repo/.git/HEAD", "text": "ref: refs/heads/main\n"},
            {"path": "repo/keep.txt", "text": ""},
            {"path": "repo/skip.log", "text": ""},
            {"path": "bin/git.exe", "text": ""},
        ]),
    );
    let tokens = mixdog_rt::testing::tokens();
    let line = on_lane(tokens.interactive_io, &CancellationToken::new(), move |lane| {
        let repo = root.join("repo").to_string_lossy().into_owned();
        let observed = StartupObservations::new(Arc::new(Frozen));
        observed.record_change_state(&repo, Some("changes present".to_owned()), true);
        observed.record_ignored(&repo, vec!["keep.txt".to_owned(), "skip.log".to_owned()], HashSet::from(["skip.log".to_owned()]), true);
        let path = root.join("bin").to_string_lossy().into_owned();
        let host = HostFacts {
            plugin_root: &root,
            data_dir: &root,
            home_dir: &root,
            path_env: &path,
            locale: "en-US",
            instruction_files_forced_off: false,
            stored_instruction_files: None,
        };
        let wants = SourceWants { git: Some(Some(repo.clone())), cwd_entries: Some(repo.clone()), ..SourceWants::default() };
        let lines = read_then(lane, host, &observed, wants, |sources| (sources.git_line(Some(&repo)), sources.cwd_entries(&repo)));
        (lines.0, lines.1, repo)
    })
    .await
    .unwrap();
    assert_eq!(line.0, format!("- Git startup state: repository root {} on branch main; changes present.", line.2));
    assert_eq!(line.1, "- Cwd entries at startup: keep.txt");
}

/// Node probes once per process: a second session gets the first one's shell-tools line and git
/// presence even after the files they were measured from are gone.
#[cfg(windows)]
#[tokio::test]
async fn a_second_session_reuses_the_first_ones_observations() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    write_world(
        &root,
        &json!([
            {"path": "repo/.git/HEAD", "text": "ref: refs/heads/main\n"},
            {"path": "bin/git.exe", "text": ""},
            {"path": "bin/node.exe", "text": ""},
        ]),
    );
    let tokens = mixdog_rt::testing::tokens();
    let lines = on_lane(tokens.interactive_io, &CancellationToken::new(), move |lane| {
        let repo = root.join("repo").to_string_lossy().into_owned();
        let path = root.join("bin").to_string_lossy().into_owned();
        let observed = StartupObservations::new(Arc::new(Frozen));
        let host = HostFacts {
            plugin_root: &root,
            data_dir: &root,
            home_dir: &root,
            path_env: &path,
            locale: "en-US",
            instruction_files_forced_off: false,
            stored_instruction_files: None,
        };
        let ask = || {
            let wants = SourceWants { shell_tools: true, git: Some(Some(repo.clone())), ..SourceWants::default() };
            read_then(lane, host, &observed, wants, |sources| (sources.shell_tools_line(), sources.git_line(Some(&repo))))
        };
        let first = ask();
        fs::remove_file(root.join("bin").join("git.exe")).unwrap();
        fs::remove_file(root.join("bin").join("node.exe")).unwrap();
        (first, ask(), observed.take_requests().len())
    })
    .await
    .unwrap();
    assert!(lines.0.0.starts_with("- Shell tools at startup: node;"));
    assert!(lines.0.1.contains("on branch main"));
    assert_eq!(lines.0, lines.1);
    assert_eq!(lines.2, 1, "the change state of the repository is asked for once, not per session");
}

/// `agentProfileRevision`: an edit of an agent's `PERSONA.md`, `AGENT.md` or `agent.json` is another stamp, an
/// untouched profile keeps its own, a coding Lead's is a constant and an invalid id has none.
#[tokio::test]
async fn an_agents_profile_stamp_follows_its_files() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("plugin");
    let data = dir.path().join("data");
    let home = dir.path().join("home");
    fs::create_dir_all(data.join("agents/helper")).unwrap();
    fs::write(data.join("agents/helper/AGENT.md"), "role").unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let stamps = on_lane(tokens.interactive_io, &CancellationToken::new(), move |lane| {
        let observed = StartupObservations::new(Arc::new(Frozen));
        let host = HostFacts {
            plugin_root: &plugin,
            data_dir: &data,
            home_dir: &home,
            path_env: "",
            locale: "en-US",
            instruction_files_forced_off: false,
            stored_instruction_files: None,
        };
        let stamp = |agent: &str, mixy: bool| {
            let wants = SourceWants { profile_revision: Some((agent.to_owned(), mixy)), ..SourceWants::default() };
            read_then(lane, host, &observed, wants, |sources| sources.agent_profile_revision(agent, mixy))
        };
        let before = stamp("helper", false);
        assert_eq!(before, stamp("helper", false));
        fs::write(data.join("agents/helper/PERSONA.md"), "gentle").unwrap();
        let persona = stamp("helper", false);
        fs::write(data.join("agents/helper/agent.json"), "{\"name\":\"Helper\"}").unwrap();
        let manifest = stamp("helper", false);
        // A file holding only blanks reads as absent, as `readSafe` of a trimmed empty file does.
        fs::write(data.join("agents/helper/PERSONA.md"), "  \n").unwrap();
        let blank = stamp("helper", false);
        // So does one a crash left as NUL bytes (`holdsNoData`).
        fs::write(data.join("agents/helper/PERSONA.md"), [0u8, 0, 0]).unwrap();
        let nul = stamp("helper", false);
        assert_eq!(nul, blank);
        fs::remove_file(data.join("agents/helper/PERSONA.md")).unwrap();
        let absent = stamp("helper", false);
        (before, persona, manifest, (blank, absent), stamp("lead", false), stamp("..", false), stamp("lead", true))
    })
    .await
    .unwrap();
    assert_eq!(stamps.0.len(), 24);
    assert!(stamps.0 != stamps.1 && stamps.1 != stamps.2 && stamps.0 != stamps.2);
    assert_eq!(stamps.3.0, stamps.3.1);
    assert_eq!(stamps.4, "coding-lead");
    assert_eq!(stamps.5, "");
    assert_eq!(stamps.6.len(), 24);
}

#[tokio::test]
async fn nested_folder_instruction_files_walk_from_git_root_to_cwd_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    write_world(
        &root,
        &json!([
            {"path": "home/.codex/AGENTS.md", "text": "global agents rule"},
            {"path": "AGENTS.md", "text": "above repo rule"},
            {"path": "repo/.git/HEAD", "text": "ref: refs/heads/main\n"},
            {"path": "repo/AGENTS.md", "text": "root rule"},
            {"path": "repo/other/AGENTS.md", "text": "sibling rule"},
            {"path": "repo/packages/AGENTS.md", "text": "packages rule"},
            {"path": "repo/packages/empty/app/AGENTS.md", "text": "app rule"},
        ]),
    );
    let tokens = mixdog_rt::testing::tokens();
    let (agents_out, off_out) = on_lane(tokens.interactive_io, &CancellationToken::new(), move |lane| {
        let home = root.join("home");
        let cwd = root.join("repo/packages/empty/app").to_string_lossy().into_owned();
        let observed = StartupObservations::new(Arc::new(Frozen));
        let host = HostFacts {
            plugin_root: &root,
            data_dir: &root,
            home_dir: &home,
            path_env: "",
            locale: "en-US",
            instruction_files_forced_off: false,
            stored_instruction_files: None,
        };
        let mode = Some(json!("agents"));
        let wants = SourceWants { instruction_files: Some((mode.clone(), Some(cwd.clone()))), ..SourceWants::default() };
        let agents_out = read_then(lane, host, &observed, wants, |sources| sources.instruction_files(mode.as_ref(), Some(&cwd)));

        let off_wants = SourceWants { instruction_files: Some((None, Some(cwd.clone()))), ..SourceWants::default() };
        let off_out = read_then(lane, host, &observed, off_wants, |sources| sources.instruction_files(None, Some(&cwd)));
        (agents_out, off_out)
    })
    .await
    .unwrap();

    assert!(agents_out.contains("Each file applies to its folder's subtree, and the nearer one wins."), "{agents_out}");
    let global_at = agents_out.find("global agents rule").expect("global file");
    let root_at = agents_out.find("root rule").expect("repo root file");
    let packages_at = agents_out.find("packages rule").expect("intermediate file");
    let app_at = agents_out.find("app rule").expect("cwd file");
    assert!(global_at < root_at && root_at < packages_at && packages_at < app_at, "{agents_out}");
    assert!(!agents_out.contains("above repo rule"), "{agents_out}");
    assert!(!agents_out.contains("sibling rule"), "{agents_out}");
    assert_eq!(off_out, "", "default setting remains off");
}

#[tokio::test]
async fn folder_outside_repository_collects_only_home_and_cwd() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    write_world(
        &root,
        &json!([
            {"path": "home/.codex/AGENTS.md", "text": "global rule"},
            {"path": "outer/AGENTS.md", "text": "outer parent rule"},
            {"path": "outer/sub/AGENTS.md", "text": "sub rule"},
        ]),
    );
    let tokens = mixdog_rt::testing::tokens();
    let out = on_lane(tokens.interactive_io, &CancellationToken::new(), move |lane| {
        let home = root.join("home");
        let cwd = root.join("outer/sub").to_string_lossy().into_owned();
        let observed = StartupObservations::new(Arc::new(Frozen));
        let host = HostFacts {
            plugin_root: &root,
            data_dir: &root,
            home_dir: &home,
            path_env: "",
            locale: "en-US",
            instruction_files_forced_off: false,
            stored_instruction_files: None,
        };
        let mode = Some(json!("agents"));
        let wants = SourceWants { instruction_files: Some((mode.clone(), Some(cwd.clone()))), ..SourceWants::default() };
        read_then(lane, host, &observed, wants, |sources| sources.instruction_files(mode.as_ref(), Some(&cwd)))
    })
    .await
    .unwrap();

    let global_at = out.find("global rule").expect("global file");
    let sub_at = out.find("sub rule").expect("cwd file");
    assert!(global_at < sub_at, "{out}");
    assert!(!out.contains("outer parent rule"), "{out}");
}

#[tokio::test]
async fn instruction_files_are_not_included_twice() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    write_world(
        &root,
        &json!([
            {"path": "repo/.git/HEAD", "text": "ref: refs/heads/main\n"},
            {"path": "repo/AGENTS.md", "text": "shared root rule"},
            {"path": "repo/CLAUDE.md", "text": "shared root rule"},
            {"path": "repo/sub/AGENTS.md", "text": "nested rule"},
            {"path": "home/.git/HEAD", "text": "ref: refs/heads/main\n"},
            {"path": "home/AGENTS.md", "text": "home repo root"},
            {"path": "home/.codex/AGENTS.md", "text": "codex global rule"},
        ]),
    );
    let tokens = mixdog_rt::testing::tokens();
    let (at_root, nested_all, overlap_global) = on_lane(tokens.interactive_io, &CancellationToken::new(), move |lane| {
        let home = root.join("home");
        let observed = StartupObservations::new(Arc::new(Frozen));
        let host = HostFacts {
            plugin_root: &root,
            data_dir: &root,
            home_dir: &home,
            path_env: "",
            locale: "en-US",
            instruction_files_forced_off: false,
            stored_instruction_files: None,
        };
        let ask = |mode_str: &str, cwd: PathBuf| {
            let cwd_str = cwd.to_string_lossy().into_owned();
            let mode = Some(json!(mode_str));
            let wants = SourceWants { instruction_files: Some((mode.clone(), Some(cwd_str.clone()))), ..SourceWants::default() };
            read_then(lane, host, &observed, wants, |sources| sources.instruction_files(mode.as_ref(), Some(&cwd_str)))
        };
        (ask("agents", root.join("repo")), ask("all", root.join("repo/sub")), ask("agents", home.join(".codex")))
    })
    .await
    .unwrap();

    assert_eq!(at_root.matches("shared root rule").count(), 1, "{at_root}");
    assert_eq!(nested_all.matches("shared root rule").count(), 1, "{nested_all}");
    assert_eq!(nested_all.matches("nested rule").count(), 1, "{nested_all}");
    assert!(nested_all.find("shared root rule").unwrap() < nested_all.find("nested rule").unwrap(), "{nested_all}");
    assert_eq!(overlap_global.matches("codex global rule").count(), 1, "{overlap_global}");
    assert_eq!(overlap_global.matches("home repo root").count(), 1, "{overlap_global}");
}
