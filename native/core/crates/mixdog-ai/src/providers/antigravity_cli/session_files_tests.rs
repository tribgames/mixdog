#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "the test lays out its fixture files with blocking calls on the test thread")]

use mixdog_fsio::Unlaned;

use super::*;
use crate::providers::connect::pb::Writer;

const HOURS: Duration = Duration::from_secs(2 * 60 * 60);
/// How many entries `agy` leaves for one session.
const WHOLE: usize = 4;

/// The metadata `agy` records for a session, as its databases hold it.
fn metadata(agent: &str, description: &str, id: &str) -> Vec<u8> {
    let mut stated = Writer::new();
    stated.string(1, agent);
    stated.string(8, description);
    stated.varint(12, 0);
    stated.varint(13, 1);
    let mut metadata = Writer::new();
    metadata.string(1, "file:///work");
    metadata.string(3, "015430a8-9f89-4f01-a21b-de4473bf4a86");
    metadata.message(4, stated);
    metadata.string(6, id);
    metadata.string(7, "file:///work");
    metadata.string(10, &format!("file:///data/config/agents/{agent}.md"));
    metadata.varint(25, 1);
    metadata.finish()
}

/// A directory link: a junction on Windows, which needs no privilege, a symlink elsewhere.
fn link_dir(target: &Path, link: &Path) {
    #[cfg(windows)]
    assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output().unwrap().status.success());
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// Every path below `dir`, no link followed.
fn tree(dir: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            paths.extend(tree(&entry.path()));
        }
        paths.push(entry.path());
    }
    paths.sort();
    paths
}

struct Account {
    dir: PathBuf,
}

impl Account {
    fn new(dir: PathBuf) -> Self {
        for sub in ["antigravity-cli/conversations", "antigravity-cli/annotations", "antigravity-cli/brain", "mixdog-sessions"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        Self { dir }
    }

    fn left(&self, id: &str) -> usize {
        let brain = brain_dir(&self.dir, id);
        let files: [PathBuf; WHOLE] = [database(&self.dir, id, ""), brain.join(".user_uploaded"), brain.join("scratch"), brain];
        files.iter().filter(|file| file.exists()).count()
    }

    fn session(&self, id: &str, metadata: &[u8], also: &str) {
        let db = Connection::open(database(&self.dir, id, "")).unwrap();
        db.execute_batch(
            "CREATE TABLE trajectory_meta (trajectory_id text, cascade_id text, trajectory_type integer, source integer, PRIMARY KEY (trajectory_id));
             CREATE TABLE steps (idx integer, step_type integer NOT NULL DEFAULT 0, status integer NOT NULL DEFAULT 0, step_payload blob, PRIMARY KEY (idx));
             CREATE INDEX idx_steps_status ON steps (status);
             CREATE INDEX idx_steps_step_type ON steps (step_type);
             CREATE TABLE gen_metadata (idx integer, data blob, PRIMARY KEY (idx));
             CREATE TABLE executor_metadata (idx integer, data blob, PRIMARY KEY (idx));
             CREATE TABLE parent_references (idx integer, data blob, PRIMARY KEY (idx));
             CREATE TABLE trajectory_metadata_blob (id text DEFAULT 'main', data blob, PRIMARY KEY (id));
             CREATE TABLE battle_mode_infos (idx integer, data blob, PRIMARY KEY (idx));",
        )
        .unwrap();
        db.execute("INSERT INTO trajectory_meta VALUES ('t', ?1, 4, 17)", [id]).unwrap();
        db.execute("INSERT INTO trajectory_metadata_blob VALUES ('main', ?1)", [metadata]).unwrap();
        db.execute_batch(also).unwrap();
        for folder in BRAIN_FOLDERS {
            std::fs::create_dir_all(brain_dir(&self.dir, id).join(folder)).unwrap();
        }
    }

    fn probe(&self, id: &str) {
        self.session(id, &metadata(PROBE_AGENT_NAME, PROBE_AGENT_DESCRIPTION, id), "");
    }

    fn swept(&self) -> bool {
        self.dir.join(SWEPT_MARK).exists()
    }
}

fn runtime(data: &Path) -> Account {
    Account::new(data.join("acp-agents").join("runtime").join("acct"))
}

fn leftovers(data: &Path) -> ProbeLeftovers {
    ProbeLeftovers::new(data, mixdog_rt::testing::tokens().maintenance_io)
}

#[tokio::test]
async fn only_a_probe_of_ours_that_ran_nothing_is_removed() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let account = runtime(&data);
    let probe = |id: &str| metadata(PROBE_AGENT_NAME, PROBE_AGENT_DESCRIPTION, id);
    account.probe("probe");
    let bridge = metadata("mixdog-bridge", "Host-provided system prompt and tools.", "real");
    account.session("real", &bridge, "INSERT INTO steps (idx) VALUES (0); INSERT INTO gen_metadata (idx) VALUES (0);");
    account.session("empty-bridge", &bridge, "");
    account.session("stepped", &probe("stepped"), "INSERT INTO steps (idx) VALUES (0);");
    account.session("generated", &probe("generated"), "INSERT INTO gen_metadata (idx) VALUES (0);");
    account.session("copied", &probe("another"), "");
    account.session("lookalike", &metadata("mixdog-probe-2", "Mixdog model catalog probe, edited", "lookalike"), "");
    for (id, record) in [("named", "a.json"), ("completed", "a.4.completed"), ("claimed", "a.1.claimed")] {
        account.probe(id);
        std::fs::write(account.dir.join("mixdog-sessions").join(record), format!(r#"{{"conversation_id":"{id}","model":"m"}}"#)).unwrap();
    }
    account.probe("garbage");
    std::fs::write(database(&account.dir, "garbage", ""), b"mixdog-probe Mixdog model catalog probe garbage").unwrap();
    // The user's own Antigravity, and what is beside our runtime folder.
    let foreign = [Account::new(root.path().join(".gemini")), Account::new(data.join("acp-agents").join("homes").join("antigravity"))];
    for account in &foreign {
        account.probe("probe");
    }

    let later = SystemTime::now() + HOURS;
    let (sweep, live) = (leftovers(&data), CancellationToken::new());
    assert_eq!(sweep.reap_at(later, &live).await, 1);
    assert_eq!(account.left("probe"), 0);
    for id in ["real", "empty-bridge", "stepped", "generated", "copied", "lookalike", "named", "completed", "claimed", "garbage"] {
        assert_eq!(account.left(id), WHOLE, "{id}");
    }
    for account in &foreign {
        assert_eq!(account.left("probe"), WHOLE, "{}", account.dir.display());
        assert!(!account.swept());
    }
    assert!(account.swept());
    account.probe("after");
    assert_eq!(leftovers(&data).reap_at(later, &live).await, 0, "a finished account is not looked through again");
    assert_eq!(account.left("after"), WHOLE);
}

#[tokio::test]
async fn a_probe_that_may_still_run_is_left_for_a_later_pass() {
    let data = tempfile::tempdir().unwrap();
    let account = runtime(data.path());
    account.probe("probe");
    let (sweep, live) = (leftovers(data.path()), CancellationToken::new());
    assert_eq!(sweep.reap_at(SystemTime::now(), &live).await, 0, "just changed");
    assert!(!account.swept());

    let later = SystemTime::now() + HOURS;
    // Elsewhere a file is removed under the process that holds it, and only its age tells it is in use.
    #[cfg(windows)]
    {
        let held = Connection::open(database(&account.dir, "probe", "")).unwrap();
        held.query_row("SELECT COUNT(*) FROM steps", [], |row| row.get::<_, i64>(0)).unwrap();
        assert_eq!(sweep.reap_at(later, &live).await, 0, "open");
        assert_eq!(account.left("probe"), WHOLE);
        assert!(!account.swept());
    }
    assert_eq!(sweep.reap_at(later, &live).await, 1);
    assert_eq!(account.left("probe"), 0);
    assert!(account.swept());
}

#[tokio::test]
async fn a_database_with_a_sidecar_that_holds_something_or_just_changed_stays() {
    let live = CancellationToken::new();
    for suffix in ["-wal", "-shm", "-journal"] {
        let data = tempfile::tempdir().unwrap();
        let account = runtime(data.path());
        account.probe("holding");
        std::fs::write(database(&account.dir, "holding", suffix), b"not folded in").unwrap();
        account.probe("recent");
        let (sidecar, later) = (database(&account.dir, "recent", suffix), SystemTime::now() + HOURS);
        std::fs::write(&sidecar, b"").unwrap();
        std::fs::File::options().write(true).open(&sidecar).unwrap().set_modified(later - MIN_AGE / 2).unwrap();

        let sweep = leftovers(data.path());
        assert_eq!(sweep.reap_at(later, &live).await, 0, "{suffix}");
        assert_eq!((account.left("holding"), account.left("recent")), (WHOLE, WHOLE), "{suffix}");
        assert!(!account.swept(), "the recent one is looked at again");
        assert_eq!(sweep.reap_at(later + MIN_AGE, &live).await, 1);
        assert_eq!((account.left("holding"), account.left("recent")), (WHOLE, 0), "{suffix}");
        assert!(!sidecar.exists() && account.swept());
    }
}

#[tokio::test]
async fn a_probe_with_anything_a_probe_does_not_make_stays() {
    let data = tempfile::tempdir().unwrap();
    let account = runtime(data.path());
    let probe = |id: &str| metadata(PROBE_AGENT_NAME, PROBE_AGENT_DESCRIPTION, id);
    for (id, also) in [
        ("extra-table", "CREATE TABLE notes (text text);"),
        ("extra-view", "CREATE VIEW notes AS SELECT 1;"),
        ("missing-table", "DROP TABLE battle_mode_infos;"),
        ("extra-metadata", "INSERT INTO trajectory_metadata_blob VALUES ('other', x'00');"),
        ("battle", "INSERT INTO battle_mode_infos (idx) VALUES (0);"),
    ] {
        account.session(id, &probe(id), also);
    }
    let (brain, cli) = (|id: &str| brain_dir(&account.dir, id), account.dir.join("antigravity-cli"));
    for (id, file) in [
        ("brain-file", brain("brain-file").join("plan.md")),
        ("scratch-file", brain("scratch-file").join("scratch").join("note.md")),
        ("brain-folder", brain("brain-folder").join("artifacts").join("plan.md")),
        ("annotated", cli.join("annotations").join("annotated.pbtxt")),
        ("checkpointed", database(&account.dir, "checkpointed", ".checkpoints")),
    ] {
        account.probe(id);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, b"kept").unwrap();
    }
    // The probe's own words, but not in the fields that name the session's agent and the session.
    let agent = |name: u32, description: u32| {
        let mut agent = Writer::new();
        agent.string(name, PROBE_AGENT_NAME);
        agent.string(description, PROBE_AGENT_DESCRIPTION);
        agent
    };
    for (id, agents, session) in [
        ("other-agent-field", vec![(10, agent(1, 8))], 6),
        ("swapped", vec![(4, agent(8, 1))], 6),
        ("two-agents", vec![(4, agent(1, 8)), (4, agent(1, 8))], 6),
        ("other-id-field", vec![(4, agent(1, 8))], 3),
    ] {
        let mut stated = Writer::new();
        for (number, agent) in agents {
            stated.message(number, agent);
        }
        stated.string(session, id);
        account.session(id, &stated.finish(), "");
    }

    let before = tree(&cli);
    assert_eq!(leftovers(data.path()).reap_at(SystemTime::now() + HOURS, &CancellationToken::new()).await, 0);
    assert_eq!(tree(&cli), before);
    assert!(account.swept(), "nothing here will ever prove itself a probe");
}

#[tokio::test]
async fn nothing_behind_a_link_is_removed() {
    let (later, live) = (SystemTime::now() + HOURS, CancellationToken::new());
    for linked in [
        "acp-agents/runtime",
        "acp-agents/runtime/acct",
        "acp-agents/runtime/acct/antigravity-cli",
        "acp-agents/runtime/acct/antigravity-cli/conversations",
        "acp-agents/runtime/acct/antigravity-cli/annotations",
        "acp-agents/runtime/acct/antigravity-cli/brain",
        "acp-agents/runtime/acct/antigravity-cli/brain/probe",
        "acp-agents/runtime/acct/antigravity-cli/brain/probe/scratch",
    ] {
        let root = tempfile::tempdir().unwrap();
        let account = runtime(&root.path().join("data"));
        account.probe("probe");
        // One separator throughout: the system's own tool reads the other as an option.
        let link: PathBuf = root.path().join("data").join(linked).components().collect();
        let elsewhere = root.path().join("elsewhere");
        std::fs::rename(&link, &elsewhere).unwrap();
        link_dir(&elsewhere, &link);
        let before = tree(&elsewhere);
        assert_eq!(leftovers(&root.path().join("data")).reap_at(later, &live).await, 0, "{linked}");
        assert_eq!((account.left("probe"), tree(&elsewhere)), (WHOLE, before), "{linked}");

        // A session's own removal, right after its process ended, follows none either.
        std::fs::write(elsewhere.join("kept"), b"").unwrap();
        let before = tree(&elsewhere);
        drop(TempDirGuard::for_session(&account.dir, "probe", None));
        assert_eq!(tree(&elsewhere), before, "{linked}");
    }

    // The data folder itself may be one: the user put it there.
    let root = tempfile::tempdir().unwrap();
    let account = runtime(&root.path().join("data"));
    account.probe("probe");
    link_dir(&root.path().join("data"), &root.path().join("placed"));
    assert_eq!(leftovers(&root.path().join("placed")).reap_at(later, &live).await, 1);
    assert_eq!(account.left("probe"), 0);
}

#[test]
#[cfg(unix)]
fn a_database_that_is_a_link_stays() {
    let root = tempfile::tempdir().unwrap();
    let account = runtime(root.path());
    account.probe("probe");
    let (link, elsewhere) = (database(&account.dir, "probe", ""), root.path().join("elsewhere.db"));
    std::fs::rename(&link, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
    let removed = sweep_account(&Unlaned, &account.dir, &mut Pass::default(), &mut 1, SystemTime::now() + HOURS, &CancellationToken::new());
    assert_eq!(removed.unwrap(), 0);
    drop(TempDirGuard::for_session(&account.dir, "probe", None));
    assert!(link.is_symlink() && elsewhere.exists());
}

#[test]
fn a_pass_cut_short_goes_on_in_the_next_process() {
    let data = tempfile::tempdir().unwrap();
    let account = runtime(data.path());
    for id in ["a", "b", "c"] {
        account.probe(id);
    }
    let (later, live) = (SystemTime::now() + HOURS, CancellationToken::new());
    let mut pass = Pass::default();
    assert_eq!(sweep_account(&Unlaned, &account.dir, &mut pass, &mut 1, later, &live).unwrap(), 1);
    assert_eq!(sweep_account(&Unlaned, &account.dir, &mut pass, &mut 1, later, &live).unwrap(), 1, "the next step goes on from there");
    assert!(!account.swept());
    assert_eq!(sweep_account(&Unlaned, &account.dir, &mut Pass::default(), &mut 2, later, &live).unwrap(), 1);
    assert_eq!([account.left("a"), account.left("b"), account.left("c")], [0, 0, 0]);
    assert!(account.swept());
}
