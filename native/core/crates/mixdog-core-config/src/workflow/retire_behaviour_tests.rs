//! The boot-time retirement of untouched copies of shipped definitions: a copy equal to the shipped version (or, once per
//! history stamp, to a past one) moves into a timestamped backup folder; a copy the user changed never moves. Also the same
//! backup move under a save equal to the shipped definition.

use std::path::Path;

use mixdog_rt::CancellationToken;

use super::WorkflowPaths;
use super::retire::HISTORY_MARKER_FILE;
use super::retire::retire_seeded_copies;

const NOW: &str = "2026-01-01T00:00:00.000Z";
const BACKUP: &str = "backups/defaults-separation-2026-01-01T00-00-00-000Z";

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

async fn pass(root: &Path, data: &Path) {
    let paths = WorkflowPaths { root: root.to_owned(), data: data.to_owned() };
    mixdog_core_base::support::on_lane(mixdog_rt::testing::tokens().maintenance_io, &CancellationToken::new(), move |lane| {
        retire_seeded_copies(lane, &paths, &|| NOW.to_owned())
    })
    .await
    .expect("lane job")
    .expect("the pass never throws here");
}

fn sha32(text: &str) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(text.as_bytes()).iter().take(16).map(|byte| format!("{byte:02x}")).collect()
}

#[tokio::test]
async fn a_copy_equal_to_the_shipped_style_moves_into_a_backup_and_an_edited_one_stays() {
    let dir = tempfile::tempdir().unwrap();
    let (root, data) = (dir.path().join("package"), dir.path().join("data"));
    write(&root.join("output-styles/plain.md"), "shipped plain");
    write(&root.join("output-styles/edited.md"), "shipped edited");
    write(&data.join("output-styles/plain.md"), "shipped plain");
    write(&data.join("output-styles/edited.md"), "the user's own words");
    write(&data.join("output-styles/mine.md"), "not shipped at all");

    pass(&root, &data).await;

    assert!(!data.join("output-styles/plain.md").exists());
    assert_eq!(std::fs::read_to_string(data.join(BACKUP).join("output-styles/plain.md")).unwrap(), "shipped plain");
    assert_eq!(std::fs::read_to_string(data.join("output-styles/edited.md")).unwrap(), "the user's own words");
    assert_eq!(std::fs::read_to_string(data.join("output-styles/mine.md")).unwrap(), "not shipped at all");
}

#[tokio::test]
async fn trailing_whitespace_and_line_ending_differences_do_not_make_a_copy_a_change() {
    let dir = tempfile::tempdir().unwrap();
    let (root, data) = (dir.path().join("package"), dir.path().join("data"));
    write(&root.join("output-styles/plain.md"), "line one\nline two");
    write(&data.join("output-styles/plain.md"), "line one  \r\nline two\r\n");
    pass(&root, &data).await;
    assert!(!data.join("output-styles/plain.md").exists());
}

#[tokio::test]
async fn a_past_shipped_version_is_retired_once_per_history_stamp() {
    let dir = tempfile::tempdir().unwrap();
    let (root, data) = (dir.path().join("package"), dir.path().join("data"));
    write(&root.join("output-styles/plain.md"), "current");
    write(&root.join("defaults/shipped-history.json"), &format!(r#"{{"outputStyles":{{"plain.md":["{}"]}}}}"#, sha32("old version")));
    write(&data.join("output-styles/plain.md"), "old version");

    pass(&root, &data).await;
    assert!(!data.join("output-styles/plain.md").exists(), "a copy of a past version goes on the first pass");
    assert!(data.join(HISTORY_MARKER_FILE).exists(), "the stamp is recorded when nothing failed");

    write(&data.join("output-styles/plain.md"), "old version");
    pass(&root, &data).await;
    assert_eq!(std::fs::read_to_string(data.join("output-styles/plain.md")).unwrap(), "old version", "the history is not compared again");
}

#[tokio::test]
async fn an_unchanged_workflow_pack_moves_but_one_with_an_added_file_is_the_users() {
    let dir = tempfile::tempdir().unwrap();
    let (root, data) = (dir.path().join("package"), dir.path().join("data"));
    let pack = "---\nname: flow\ndescription: a flow\n---\nsteps";
    write(&root.join("workflows/flow/WORKFLOW.md"), pack);
    write(&root.join("workflows/mine/WORKFLOW.md"), pack);
    write(&data.join("workflows/flow/WORKFLOW.md"), pack);
    write(&data.join("workflows/mine/WORKFLOW.md"), pack);
    write(&data.join("workflows/mine/notes.md"), "my reference");

    pass(&root, &data).await;

    assert!(!data.join("workflows/flow").exists());
    assert!(data.join(BACKUP).join("workflows/flow/WORKFLOW.md").exists());
    assert!(data.join("workflows/mine/notes.md").exists(), "a pack with a file of its own stays whole");
}

/// Makes `link` a link to the directory `target`: a junction on Windows (no privilege needed; how people share skill folders
/// there), a symlink elsewhere.
#[allow(clippy::disallowed_methods, reason = "a test fixture on a scratch directory")]
fn link_dir(target: &Path, link: &Path) {
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
        assert!(made.status.success(), "mklink: {}", String::from_utf8_lossy(&made.stderr));
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// Where each of `links` points; each must still be a link.
#[allow(clippy::disallowed_methods, reason = "a test fixture on a scratch directory")]
fn link_targets(links: &[std::path::PathBuf]) -> Vec<std::path::PathBuf> {
    links
        .iter()
        .map(|link| {
            assert!(std::fs::symlink_metadata(link).unwrap().file_type().is_symlink(), "{} is no longer a link", link.display());
            std::fs::read_link(link).unwrap()
        })
        .collect()
}

const SHIPPED_DOCX: &str = "---\nname: docx\ndescription: shipped\n---\nbody";

/// #416: `<data>/skills` is a link into another tool's skills folder, which holds a copy equal to a shipped skill. That copy is
/// the other tool's: it is not moved out of its tree into the backup, and the link still points where it did.
#[tokio::test]
async fn a_shipped_skill_copy_under_a_linked_skills_folder_stays() {
    let dir = tempfile::tempdir().unwrap();
    let (root, data) = (dir.path().join("package"), dir.path().join("data"));
    let shared = dir.path().join("claude-skills");
    write(&root.join("defaults/skills/docx/SKILL.md"), SHIPPED_DOCX);
    write(&shared.join("docx/SKILL.md"), SHIPPED_DOCX);
    std::fs::create_dir_all(&data).unwrap();
    link_dir(&shared, &data.join("skills"));
    let links = [data.join("skills")];
    let pointed = link_targets(&links);

    pass(&root, &data).await;

    assert_eq!(link_targets(&links), pointed);
    assert_eq!(std::fs::read_to_string(shared.join("docx/SKILL.md")).unwrap(), SHIPPED_DOCX);
    assert!(!data.join(BACKUP).exists(), "nothing was retired");
}

/// #416: a skill folder linked in from another tool's tree is that tool's even when it equals a shipped skill: the link stays
/// where it is and still points where it did, while an unlinked copy of a shipped skill beside it is retired.
#[tokio::test]
async fn a_linked_skill_folder_equal_to_a_shipped_skill_stays() {
    let dir = tempfile::tempdir().unwrap();
    let (root, data) = (dir.path().join("package"), dir.path().join("data"));
    let shipped_pdf = "---\nname: pdf\ndescription: shipped\n---\nbody";
    let ego = dir.path().join("ego-skills");
    write(&root.join("defaults/skills/docx/SKILL.md"), SHIPPED_DOCX);
    write(&root.join("defaults/skills/pdf/SKILL.md"), shipped_pdf);
    write(&ego.join("SKILL.md"), SHIPPED_DOCX);
    write(&data.join("skills/pdf/SKILL.md"), shipped_pdf);
    link_dir(&ego, &data.join("skills").join("docx"));
    let links = [data.join("skills").join("docx")];
    let pointed = link_targets(&links);

    pass(&root, &data).await;

    assert_eq!(link_targets(&links), pointed);
    assert_eq!(std::fs::read_to_string(ego.join("SKILL.md")).unwrap(), SHIPPED_DOCX);
    assert!(!data.join(BACKUP).join("skills/docx").exists(), "the link was not moved");
    assert!(data.join(BACKUP).join("skills/pdf/SKILL.md").exists(), "an unlinked shipped copy is retired");
}

/// #416: a real copy of a shipped skill that holds a link (`examples` into another tool's folder, or a link whose target is
/// gone) is no unmodified shipped copy: it stays where it is, its link too, still pointing where it did.
#[tokio::test]
async fn a_shipped_skill_copy_holding_a_link_stays() {
    let dir = tempfile::tempdir().unwrap();
    let (root, data) = (dir.path().join("package"), dir.path().join("data"));
    let shipped_pdf = "---\nname: pdf\ndescription: shipped\n---\nbody";
    let examples = dir.path().join("other-tool-examples");
    let gone = dir.path().join("gone");
    write(&root.join("defaults/skills/docx/SKILL.md"), SHIPPED_DOCX);
    write(&root.join("defaults/skills/pdf/SKILL.md"), shipped_pdf);
    write(&data.join("skills/docx/SKILL.md"), SHIPPED_DOCX);
    write(&data.join("skills/pdf/SKILL.md"), shipped_pdf);
    write(&examples.join("sample.md"), "the other tool's");
    write(&gone.join("sample.md"), "removed below");
    let skills = data.join("skills");
    link_dir(&examples, &skills.join("docx").join("examples"));
    link_dir(&gone, &skills.join("pdf").join("examples"));
    std::fs::remove_dir_all(&gone).unwrap();
    let links = [skills.join("docx").join("examples"), skills.join("pdf").join("examples")];
    let pointed = link_targets(&links);

    pass(&root, &data).await;

    assert_eq!(link_targets(&links), pointed);
    assert_eq!(std::fs::read_to_string(skills.join("docx/SKILL.md")).unwrap(), SHIPPED_DOCX);
    assert_eq!(std::fs::read_to_string(skills.join("pdf/SKILL.md")).unwrap(), shipped_pdf);
    assert_eq!(std::fs::read_to_string(examples.join("sample.md")).unwrap(), "the other tool's");
    assert!(!data.join(BACKUP).exists(), "nothing was retired");
}

/// #416: every collection the startup retirement walks may be a link into another tool's folder (`<data>/workflows`,
/// `agents`, `output-styles`, `orchestration`), each holding a copy equal to the shipped one. Nothing is retired out of
/// them: every copy stays at its path and every link still points where it did.
#[tokio::test]
async fn copies_in_linked_collections_stay() {
    let dir = tempfile::tempdir().unwrap();
    let (root, data) = (dir.path().join("package"), dir.path().join("data"));
    let other = dir.path().join("other-tool");
    let copies = [
        ("workflows/flow/WORKFLOW.md", "---\nname: flow\ndescription: a flow\n---\nsteps"),
        ("agents/helper/AGENT.md", "---\nname: helper\ndescription: helps\n---\nbody"),
        ("output-styles/plain.md", "shipped plain"),
        ("orchestration/mode.md", "shipped mode"),
    ];
    for (rel, text) in copies {
        write(&root.join(rel), text);
        write(&other.join(rel), text);
    }
    std::fs::create_dir_all(&data).unwrap();
    let links: Vec<std::path::PathBuf> = ["workflows", "agents", "output-styles", "orchestration"]
        .into_iter()
        .map(|name| {
            link_dir(&other.join(name), &data.join(name));
            data.join(name)
        })
        .collect();
    let pointed = link_targets(&links);

    pass(&root, &data).await;

    assert_eq!(link_targets(&links), pointed);
    for (rel, text) in copies {
        assert_eq!(std::fs::read_to_string(other.join(rel)).unwrap(), text, "{rel}");
    }
    assert!(!data.join(BACKUP).exists(), "nothing was retired");
}

/// `<data>/backups` is linked to a folder on another disk, where the person keeps backups: the copy is retired into a new
/// backup folder there, as 1.4.5 and 1.5.0 did, while an older backup of the same name there is neither reused nor touched,
/// and the link still points where it did.
#[tokio::test]
async fn a_copy_is_retired_into_a_linked_backups_folder() {
    let dir = tempfile::tempdir().unwrap();
    let (root, data) = (dir.path().join("package"), dir.path().join("data"));
    let elsewhere = dir.path().join("other-disk-backups");
    let stamp = BACKUP.strip_prefix("backups/").unwrap();
    write(&root.join("output-styles/plain.md"), "shipped plain");
    write(&data.join("output-styles/plain.md"), "shipped plain");
    write(&elsewhere.join(stamp).join("output-styles/plain.md"), "an older backup");
    link_dir(&elsewhere, &data.join("backups"));
    let links = [data.join("backups")];
    let pointed = link_targets(&links);

    pass(&root, &data).await;

    assert_eq!(link_targets(&links), pointed);
    assert!(!data.join("output-styles/plain.md").exists(), "the copy is retired");
    assert_eq!(std::fs::read_to_string(elsewhere.join(format!("{stamp}-2")).join("output-styles/plain.md")).unwrap(), "shipped plain");
    assert_eq!(std::fs::read_to_string(elsewhere.join(stamp).join("output-styles/plain.md")).unwrap(), "an older backup");
}

/// A save equal to the shipped workflow whose copy is a junction into another tool's folder, held open by another process so
/// it cannot be moved into the backup: the save stops with that error and writes nothing through the junction.
#[cfg(windows)]
#[tokio::test]
async fn a_save_whose_backup_fails_writes_nothing_through_a_linked_copy() {
    use std::os::windows::fs::OpenOptionsExt as _;
    const FILE_SHARE_READ_WRITE: u32 = 0x1 | 0x2;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let dir = tempfile::tempdir().unwrap();
    let (root, data) = (dir.path().join("package"), dir.path().join("data"));
    let other = dir.path().join("other-tool-flow");
    let pack = "---\nname: flow\ndescription: a flow\n---\nsteps";
    write(&root.join("workflows/flow/WORKFLOW.md"), pack);
    write(&other.join("WORKFLOW.md"), pack);
    std::fs::create_dir_all(data.join("workflows")).unwrap();
    let link = data.join("workflows").join("flow");
    link_dir(&other, &link);
    let links = [link.clone()];
    let pointed = link_targets(&links);
    // Open without delete sharing, the junction cannot be renamed.
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&link)
        .unwrap();
    let saved = save(WorkflowPaths { root, data }, flow_payload()).await;
    drop(held);

    assert!(saved.is_err(), "the save went through: {saved:?}");
    assert_eq!(link_targets(&links), pointed);
    let names: Vec<String> = std::fs::read_dir(&other).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["WORKFLOW.md"]);
    assert_eq!(std::fs::read_to_string(other.join("WORKFLOW.md")).unwrap(), pack);
}

/// A save equal to the shipped workflow whose ordinary copy cannot be moved into the backup (no `backups` folder can be
/// made) goes through as in 1.4.5: the copy is written where it is.
#[tokio::test]
async fn a_save_whose_backup_fails_writes_an_ordinary_copy_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let (root, data) = (dir.path().join("package"), dir.path().join("data"));
    let pack = "---\nname: flow\ndescription: a flow\n---\nsteps";
    write(&root.join("workflows/flow/WORKFLOW.md"), pack);
    write(&data.join("workflows/flow/WORKFLOW.md"), pack);
    write(&data.join("backups"), "a file where the backup folder would go");

    let saved = save(WorkflowPaths { root, data: data.clone() }, flow_payload()).await.expect("the save goes through");

    let copy = data.join("workflows").join("flow").join("WORKFLOW.md");
    assert_eq!(saved["userOverride"], true);
    assert_eq!(saved["path"], &*copy.to_string_lossy());
    assert_eq!(saved["body"], "steps");
    assert!(copy.is_file(), "the copy stays where it is");
    assert_eq!(std::fs::read_to_string(data.join("backups")).unwrap(), "a file where the backup folder would go");
}

/// The `flow` workflow as its editor saves it, equal to the shipped one.
fn flow_payload() -> serde_json::Value {
    serde_json::json!({ "id": "flow", "name": "flow", "description": "a flow", "body": "steps" })
}

/// One `saveWorkflowPack` on the write lane, as the service runs it.
async fn save(paths: WorkflowPaths, payload: serde_json::Value) -> Result<serde_json::Value, mixdog_core_api::CoreError> {
    mixdog_core_base::support::on_lane(mixdog_rt::testing::tokens().durability_io, &CancellationToken::new(), move |lane| {
        super::pack::save_pack(lane, &paths, &payload, &|| NOW.to_owned())
    })
    .await
    .expect("lane job")
}

#[tokio::test]
async fn a_backup_folder_of_the_same_name_is_never_reused() {
    let dir = tempfile::tempdir().unwrap();
    let (root, data) = (dir.path().join("package"), dir.path().join("data"));
    write(&root.join("output-styles/a.md"), "shipped a");
    write(&data.join("output-styles/a.md"), "shipped a");
    pass(&root, &data).await;
    write(&data.join("output-styles/a.md"), "shipped a");
    pass(&root, &data).await;
    assert!(data.join(BACKUP).join("output-styles/a.md").exists());
    assert!(data.join(format!("{BACKUP}-2")).join("output-styles/a.md").exists());
}
