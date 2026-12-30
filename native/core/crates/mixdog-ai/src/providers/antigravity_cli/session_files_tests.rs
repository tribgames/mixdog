#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "the test lays out its fixture files with blocking calls on the test thread")]

use super::*;

const HOURS: Duration = Duration::from_secs(2 * 60 * 60);

fn id(n: usize) -> String {
    format!("0a1b2c3d-0000-4000-8000-{n:012}")
}

/// A directory link: a junction on Windows, which needs no privilege, a symlink elsewhere.
fn link_dir(target: &Path, link: &Path) {
    #[cfg(windows)]
    assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output().unwrap().status.success());
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

/// A file link; false where this Windows account may not make one.
fn link_file(target: &Path, link: &Path) -> bool {
    #[cfg(windows)]
    return match std::os::windows::fs::symlink_file(target, link) {
        Err(error) if error.raw_os_error() == Some(1314) => false,
        made => made.map(|()| true).unwrap(),
    };
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).map(|()| true).unwrap()
}

fn set_age(path: &Path, age: Duration) {
    std::fs::File::options().write(true).open(path).unwrap().set_modified(SystemTime::now() - age).unwrap();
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
    fn new(data: &Path) -> Self {
        let dir = data.join("acp-agents").join("runtime").join("acct");
        for sub in ["antigravity-cli/conversations", "antigravity-cli/annotations", "antigravity-cli/brain", RECORDS, CLAIMS] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        Self { dir }
    }

    fn paths(&self, id: &str) -> [PathBuf; 8] {
        session_paths(&self.dir.join(APP_DATA_DIR), id)
    }

    /// Every file `agy` can keep of a conversation, ten bytes in all.
    fn conversation(&self, id: &str) {
        let [files @ .., brain] = self.paths(id);
        std::fs::create_dir_all(brain.join("scratch")).unwrap();
        for file in files.iter().chain(&[brain.join("scratch").join("note.md")]) {
            std::fs::write(file, b"x").unwrap();
        }
        std::fs::write(&files[0], b"xxx").unwrap();
    }

    fn left(&self, id: &str) -> usize {
        self.paths(id).iter().filter(|path| path.exists()).count()
    }

    fn record(&self, name: &str, text: &str) -> PathBuf {
        let path = self.dir.join(RECORDS).join(name);
        std::fs::write(&path, text).unwrap();
        path
    }
}

async fn sweep(data: &Path, now: SystemTime) -> Freed {
    SessionFiles::new(data, mixdog_rt::testing::tokens().maintenance_io).sweep_at(now, Vec::new(), &CancellationToken::new()).await
}

/// What a running process claimed stays however old it is; once the process let go it is removed with the claim.
#[tokio::test]
async fn a_conversation_is_claimed_until_its_process_ended() {
    let data = tempfile::tempdir().unwrap();
    let account = Account::new(data.path());
    let (tokens, later) = (mixdog_rt::testing::tokens(), SystemTime::now() + HOURS);
    let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    account.conversation(&id(1));
    let (first, second) = (ProcessFiles::new(&account.dir, Some(io)), ProcessFiles::new(&account.dir, Some(io)));
    for process in [&first, &first, &second] {
        process.claim(&id(1)).await.unwrap();
    }
    drop(first);
    assert_eq!(sweep(data.path(), later).await, Freed::default());
    assert_eq!(account.left(&id(1)), 8);

    drop(second);
    assert_eq!(sweep(data.path(), later).await, Freed { conversations: 1, files: 8, bytes: 10, refused: 0 });
    assert_eq!((account.left(&id(1)), tree(&account.dir.join(CLAIMS))), (0, Vec::new()));
}

/// What is kept is told with the stored session that resumes it, and that one stays with its checkpoint. A chosen conversation
/// nothing resumes goes, not while a process has it open, not once it changed since it was listed, and a listed one that is
/// gone by then is done.
#[tokio::test]
async fn a_chosen_conversation_goes_only_as_it_was_listed_and_closed() {
    let data = tempfile::tempdir().unwrap();
    let account = Account::new(data.path());
    let (tokens, live) = (mixdog_rt::testing::tokens(), CancellationToken::new());
    let sessions = || vec![StoredSession { id: "sess_a".into(), cwds: vec!["/here".into()] }];
    let ours = || -> Arc<dyn Fn() -> bool + Send + Sync> { Arc::new(|| true) };
    for n in 1..=3 {
        account.conversation(&id(n));
    }
    let later = SystemTime::now() + HOURS;
    let checkpoint = account.record(&format!("{}.json", checkpoint_key("sess_a", "/here")), &format!(r#"{{"conversation_id":"{}"}}"#, id(1)));
    let files = SessionFiles::new(data.path(), tokens.maintenance_io);
    let kept = files.kept_at(later, sessions(), &live).await.unwrap();
    let told: Vec<_> = kept.iter().map(|one| (one.id.clone(), one.session.as_deref())).collect();
    assert_eq!(told, [(id(1), Some("sess_a")), (id(2), None), (id(3), None)]);
    let [of_session, orphan, other] = kept.try_into().unwrap();
    assert_eq!(files.remove_kept_at(later, of_session, sessions(), ours(), &live).await, KeptRemoval::Changed, "its session goes on with it");
    assert_eq!(files.remove_kept_at(later, other.clone(), sessions(), Arc::new(|| false), &live).await, KeptRemoval::Unknown);

    let process = ProcessFiles::new(&account.dir, Some(CredentialIo { read: tokens.interactive_io, write: tokens.durability_io }));
    process.claim(&id(3)).await.unwrap();
    assert_eq!(files.remove_kept_at(later, other.clone(), sessions(), ours(), &live).await, KeptRemoval::Open);
    drop(process);
    assert_eq!((account.left(&id(1)), checkpoint.exists(), account.left(&id(3))), (8, true, 8));

    std::fs::write(&account.paths(&id(2))[0], b"more").unwrap();
    // Linux gives writes some milliseconds apart the same time. What is listed as removable is an hour old by then.
    let written = std::fs::File::options().write(true).open(&account.paths(&id(2))[0]).unwrap();
    written.set_modified(SystemTime::now() + Duration::from_secs(1)).unwrap();
    drop(written);
    assert_eq!(files.remove_kept_at(later, orphan, sessions(), ours(), &live).await, KeptRemoval::Changed);
    assert_eq!(files.remove_kept_at(later, other.clone(), sessions(), ours(), &live).await, KeptRemoval::Gone);
    assert_eq!((account.left(&id(3)), account.left(&id(2))), (0, 8));
    assert_eq!(files.remove_kept_at(later, other, sessions(), ours(), &live).await, KeptRemoval::Gone);
}

/// The name of a checkpoint tells a delete which ones are the session's, whatever state they are in, without reading the
/// others.
#[tokio::test]
async fn a_deleted_session_takes_every_checkpoint_of_its_folders_along() {
    let data = tempfile::tempdir().unwrap();
    let account = Account::new(data.path());
    let (here, there) = (checkpoint_key("sess_a", "/here"), checkpoint_key("sess_a", "/there"));
    let own = std::env::current_dir().unwrap();
    let names = [
        format!("{here}.json"),
        format!("{here}.4.completed"),
        format!("{there}.7.claimed"),
        format!("{}.json", checkpoint_key("sess_a", own.to_str().unwrap())),
        format!("{}.json", checkpoint_key("sess_b", "/here")),
    ];
    let records: Vec<PathBuf> = names.iter().enumerate().map(|(n, name)| account.record(name, &format!(r#"{{"conversation_id":"{}"}}"#, id(n)))).collect();
    for n in 0..names.len() {
        account.conversation(&id(n));
    }
    let outside = data.path().join("kept.db");
    std::fs::write(&outside, b"").unwrap();
    let foreign = account.record(&format!("{here}.5.completed"), r#"{"conversation_id":"../../../../../kept"}"#);

    let files = SessionFiles::new(data.path(), mixdog_rt::testing::tokens().maintenance_io);
    files.forget("sess_a", &["/here".to_owned(), "/there".to_owned()]).await;
    let left: Vec<_> = records.iter().enumerate().map(|(n, record)| (account.left(&id(n)), record.exists())).collect();
    assert_eq!(left, [(0, false), (0, false), (0, false), (0, false), (8, true)]);
    assert!(outside.exists() && foreign.exists());
}

/// Two sessions name one conversation where a checkpoint is a link or a copy: the other's stays.
#[tokio::test]
async fn a_delete_follows_no_linked_checkpoint_and_takes_none_of_another_session() {
    let data = tempfile::tempdir().unwrap();
    let account = Account::new(data.path());
    let (key_a, key_b) = (checkpoint_key("sess_a", "/here"), checkpoint_key("sess_b", "/here"));
    for n in [1, 2] {
        account.conversation(&id(n));
    }
    let theirs = account.record(&format!("{key_b}.json"), &format!(r#"{{"conversation_id":"{}"}}"#, id(1)));
    let link = account.dir.join(RECORDS).join(format!("{key_a}.json"));
    let is_linked = link_file(&theirs, &link);
    let stated = account.record(&format!("{key_a}.3.completed"), &format!(r#"{{"conversation_id":"{}","session":"sess_b"}}"#, id(2)));

    SessionFiles::new(data.path(), mixdog_rt::testing::tokens().maintenance_io).forget("sess_a", &["/here".to_owned()]).await;
    assert_eq!((account.left(&id(1)), account.left(&id(2))), (8, 8));
    assert!(theirs.exists() && stated.exists() && link.exists() == is_linked);
    if is_linked {
        assert_eq!(sweep(data.path(), SystemTime::now() + 200 * HOURS).await, Freed::default(), "what a link names is not known");
    }
}

/// What a checkpoint this version cannot make out names is not known, so nothing of its account is removed. A save that was
/// cut off names nothing a turn loads.
#[tokio::test]
async fn a_checkpoint_that_is_not_understood_leaves_its_account_and_no_other() {
    let key = checkpoint_key("sess_a", "/here");
    let newer = format!(r#"{{"version":9,"session":"sess_a","conversation":{{"id":"{}"}}}}"#, id(1));
    for (name, text) in [
        (format!("{key}.json"), None),
        (format!("{key}.json"), Some(r#"{"conversation_id":"0a1b"#)),
        (format!("{key}.json"), Some("")),
        (format!("{key}.json"), Some(newer.as_str())),
        (format!("{key}.4.completed"), Some(r#"{"conversation_id":"conversations/7"}"#)),
        (format!("{key}.v9"), Some(newer.as_str())),
    ] {
        let data = tempfile::tempdir().unwrap();
        let account = Account::new(data.path());
        account.conversation(&id(1));
        account.conversation(&id(2));
        match text {
            Some(text) => drop(account.record(&name, text)),
            // Read as a file it is an error on every system.
            None => std::fs::create_dir(account.dir.join(RECORDS).join(&name)).unwrap(),
        }
        let other = Account { dir: account.dir.with_file_name("other") };
        std::fs::create_dir_all(other.dir.join(APP_DATA_DIR).join("conversations")).unwrap();
        std::fs::create_dir_all(other.dir.join(RECORDS)).unwrap();
        std::fs::write(&other.paths(&id(3))[0], b"x").unwrap();
        other.record(&format!("{key}.77.tmp"), r#"{"conversation_id":"0a1b"#);
        assert_eq!(sweep(data.path(), SystemTime::now() + 200 * HOURS).await.conversations, 1, "{name} {text:?}");
        assert_eq!((account.left(&id(1)), account.left(&id(2)), other.left(&id(3))), (8, 8, 0), "{name} {text:?}");
    }
}

/// A pass lists first and removes in steps: the checkpoint it judged can be another one by then.
#[tokio::test]
async fn a_checkpoint_replaced_since_it_was_judged_is_kept_with_what_it_judged() {
    let data = tempfile::tempdir().unwrap();
    let account = Account::new(data.path());
    let later = SystemTime::now() + 200 * HOURS;
    let name = format!("{}.json", checkpoint_key("sess_a", "/elsewhere"));
    account.conversation(&id(1));
    account.record(&name, &format!(r#"{{"conversation_id":"{}"}}"#, id(1)));
    let judged = unowned(&mixdog_fsio::Unlaned, data.path(), &account.dir, APP_DATA_DIR, &Owners::new(Vec::new()), later).unwrap();
    assert_eq!(judged.len(), 1);
    let resumed = account.record(&name, &format!(r#"{{"conversation_id":"{}","session":"sess_a"}}"#, id(2)));
    assert_eq!(judged[0].remove(&mixdog_fsio::Unlaned, later, MIN_AGE), Freed::default());
    assert!(resumed.exists() && account.left(&id(1)) == 8);
}

/// A turn that gave up put the checkpoint back and wrote nothing to the conversation: only its claim tells it was there.
#[tokio::test]
async fn a_conversation_claimed_since_it_was_judged_is_kept_after_its_process_ended() {
    let data = tempfile::tempdir().unwrap();
    let account = Account::new(data.path());
    let tokens = mixdog_rt::testing::tokens();
    let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let (database, claim) = (&account.paths(&id(1))[0], account.dir.join(CLAIMS).join(id(1)));
    for file in [database, &claim] {
        std::fs::write(file, b"").unwrap();
        set_age(file, HOURS);
    }
    let now = SystemTime::now();
    let judged = unowned(&mixdog_fsio::Unlaned, data.path(), &account.dir, APP_DATA_DIR, &Owners::new(Vec::new()), now).unwrap();
    let process = ProcessFiles::new(&account.dir, Some(io));
    process.claim(&id(1)).await.unwrap();
    drop(process);
    assert_eq!((judged.len(), judged[0].remove(&mixdog_fsio::Unlaned, now, MIN_AGE)), (1, Freed::default()));
    assert!(database.exists());
}

#[tokio::test]
async fn nothing_behind_a_link_is_removed() {
    let later = SystemTime::now() + HOURS;
    let brain = format!("acp-agents/runtime/acct/antigravity-cli/brain/{}", id(1));
    for linked in [
        "acp-agents/runtime",
        "acp-agents/runtime/acct",
        "acp-agents/runtime/acct/antigravity-cli",
        "acp-agents/runtime/acct/antigravity-cli/conversations",
        "acp-agents/runtime/acct/antigravity-cli/annotations",
        "acp-agents/runtime/acct/antigravity-cli/brain",
        "acp-agents/runtime/acct/mixdog-sessions",
        "acp-agents/runtime/acct/mixdog-live",
        &brain,
        &format!("{brain}/scratch"),
    ] {
        let root = tempfile::tempdir().unwrap();
        let account = Account::new(&root.path().join("data"));
        account.conversation(&id(1));
        // One separator throughout: the system's own tool reads the other as an option.
        let link: PathBuf = root.path().join("data").join(linked).components().collect();
        let elsewhere = root.path().join("elsewhere");
        std::fs::rename(&link, &elsewhere).unwrap();
        link_dir(&elsewhere, &link);
        let before = tree(&elsewhere);
        sweep(&root.path().join("data"), later).await;
        assert_eq!(tree(&elsewhere), before, "{linked}");

        // A session's own removal, right after its process ended, follows none either.
        drop(TempDirGuard::for_session(&account.dir, &id(1), None));
        assert_eq!(tree(&elsewhere), before, "{linked}");
    }

    let root = tempfile::tempdir().unwrap();
    let account = Account::new(&root.path().join("data"));
    account.conversation(&id(1));
    std::fs::rename(root.path().join("data/acp-agents"), root.path().join("elsewhere")).unwrap();
    link_dir(&root.path().join("elsewhere"), &root.path().join("data").join("acp-agents"));
    sweep(&root.path().join("data"), later).await;
    assert_eq!(account.left(&id(1)), 8, "the folder above them all");

    // The data folder itself may be one: the user put it there.
    let root = tempfile::tempdir().unwrap();
    let account = Account::new(&root.path().join("data"));
    account.conversation(&id(1));
    link_dir(&root.path().join("data"), &root.path().join("placed"));
    assert_eq!(sweep(&root.path().join("placed"), later).await.conversations, 1);
    assert_eq!(account.left(&id(1)), 0);
}

/// A pass is cut anywhere: what it had not reached, or had half removed, the next one finds again.
#[tokio::test]
async fn a_pass_cut_short_is_due_again_and_the_next_one_finishes_it() {
    let data = tempfile::tempdir().unwrap();
    let account = Account::new(data.path());
    for n in 0..=STEP {
        account.conversation(&id(n));
    }
    std::fs::remove_file(&account.paths(&id(0))[0]).unwrap();
    let files = SessionFiles::new(data.path(), mixdog_rt::testing::tokens().maintenance_io);
    let (later, stopped, live) = (SystemTime::now() + HOURS, CancellationToken::new(), CancellationToken::new());
    stopped.cancel();
    assert_eq!(files.sweep_at(later, Vec::new(), &stopped).await, Freed::default());
    assert!(files.is_due());
    assert_eq!(files.sweep_at(later, Vec::new(), &live).await.conversations, STEP + 1);
    assert!(!files.is_due() && (0..=STEP).all(|n| account.left(&id(n)) == 0));
}

/// The checkpoints of a deleted session go only with what they name: with a process still in it, or another core on the data
/// folder, both stay, and a later pass finds both.
#[tokio::test]
async fn a_deleted_sessions_checkpoint_stays_while_its_conversation_does() {
    let data = tempfile::tempdir().unwrap();
    let account = Account::new(data.path());
    let tokens = mixdog_rt::testing::tokens();
    account.conversation(&id(1));
    let checkpoint = account.record(&format!("{}.json", checkpoint_key("sess_a", "/here")), &format!(r#"{{"conversation_id":"{}"}}"#, id(1)));
    let files = SessionFiles::new(data.path(), tokens.maintenance_io);
    let process = ProcessFiles::new(&account.dir, Some(CredentialIo { read: tokens.interactive_io, write: tokens.durability_io }));
    process.claim(&id(1)).await.unwrap();
    files.forget("sess_a", &["/here".to_owned()]).await;
    assert_eq!((account.left(&id(1)), checkpoint.exists()), (8, true), "a process has it open");
    drop(process);

    let ours = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let told = ours.clone();
    mixdog_statefile::own(data.path(), Arc::new(move || told.load(std::sync::atomic::Ordering::SeqCst)));
    files.forget("sess_a", &["/here".to_owned()]).await;
    assert_eq!((account.left(&id(1)), checkpoint.exists()), (8, true), "another core owns the data folder");
    ours.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(sweep(data.path(), SystemTime::now() + 200 * HOURS).await.conversations, 1);
    assert_eq!((account.left(&id(1)), checkpoint.exists()), (0, false));
}

/// Has turns run on `version` of `agy`.
fn install(data: &Path, version: &str) {
    let dir = data.join("acp-agents/bin/antigravity-cli");
    std::fs::create_dir_all(dir.join(version)).unwrap();
    for name in ["agy", "agy.exe"] {
        std::fs::write(dir.join(version).join(name), b"").unwrap();
    }
    std::fs::write(dir.join("install.json"), format!(r#"{{"version":"{version}","checkedAt":0}}"#)).unwrap();
}

/// A conversation of `steps`. What its connection wrote is in the log beside the database until it is dropped.
fn stored(account: &Account, n: usize, steps: &[(i64, &str)]) -> rusqlite::Connection {
    let store = rusqlite::Connection::open(&account.paths(&id(n))[0]).unwrap();
    store.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, step_payload BLOB)").unwrap();
    for (idx, (kind, payload)) in steps.iter().enumerate() {
        store.execute("INSERT INTO steps VALUES (?1, ?2, ?3)", rusqlite::params![idx as i64, kind, payload.as_bytes()]).unwrap();
    }
    store
}

/// Copying that fails decides nothing: on a full disk the pass ends with it, otherwise each try counts and is followed by a
/// rest, and once it works again every copy is decided. What a killed pass left is gone at the next one.
#[tokio::test]
async fn a_copy_that_could_not_be_read_whole_is_decided_later() {
    static TRIED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let tried = || TRIED.swap(0, std::sync::atomic::Ordering::SeqCst);
    let data = tempfile::tempdir().unwrap();
    let account = Account::new(data.path());
    install(data.path(), "1.6.5");
    let turns = [(14, "one"), (15, "a"), (14, "two"), (15, "b")];
    let sessions = || ["sess_a", "sess_b", "sess_c"].map(|id| StoredSession { id: id.into(), cwds: vec!["/here".into()] }).into();
    let mut writers = Vec::new();
    let mut copies = Vec::new();
    for (at, session) in ["sess_a", "sess_b", "sess_c"].iter().enumerate() {
        let (whole, copy, key) = (2 * at, 2 * at + 1, checkpoint_key(session, "/here"));
        writers.push(stored(&account, whole, &turns));
        writers.push(stored(&account, copy, &turns[..2]));
        for (name, n, digests) in [("json", whole, vec!["u1", "a1", "u2", "a2"]), ("2.completed", copy, vec!["u1", "a1"])] {
            let stated = serde_json::json!({ "conversation_id": id(n), "message_digests": digests, "session": session });
            copies.push(account.record(&format!("{key}.{name}"), &stated.to_string()));
        }
    }
    copies.retain(|path| path.extension().is_some_and(|kind| kind == COPY));
    let left = [account.dir.join("mixdog-reading"), account.dir.join("mixdog-kept-copies.7.tmp")];
    std::fs::create_dir(&left[0]).unwrap();
    std::fs::write(left[0].join("read.db"), b"x").unwrap();
    std::fs::write(&left[1], b"x").unwrap();

    let failing: [(copies::CopyFile, usize); 4] = [
        (
            |_, _, _| {
                TRIED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Err(io::ErrorKind::StorageFull.into())
            },
            1,
        ),
        (
            |_, _, _| {
                TRIED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Err(io::ErrorKind::PermissionDenied.into())
            },
            3,
        ),
        (
            |lane, from, to| {
                TRIED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                mixdog_fsio::copy(lane, from, to).map(|len| len - 1)
            },
            3,
        ),
        // SQLite cannot open the log. A folder in place of its `-shm` would stop it on Windows only: elsewhere SQLite then
        // recovers the log in memory and reads the conversation whole.
        (
            |lane, from, to| {
                if to.extension().is_some_and(|kind| kind == "db") {
                    TRIED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    return mixdog_fsio::copy(lane, from, to);
                }
                mixdog_fsio::create_dir_all(lane, to)?;
                Ok(mixdog_fsio::symlink_metadata(lane, from)?.len())
            },
            3,
        ),
    ];
    let live = CancellationToken::new();
    let later = SystemTime::now() + HOURS;
    let rest = Duration::from_millis(40);
    let with = |copy_file| SessionFiles { rest, copy_file, ..SessionFiles::new(data.path(), mixdog_rt::testing::tokens().maintenance_io) };
    for (case, (copy_file, tries)) in failing.into_iter().enumerate() {
        let began = std::time::Instant::now();
        with(copy_file).sweep_at(later, sessions(), &live).await;
        assert_eq!(tried(), tries, "case {case}");
        assert!(tries == 1 || began.elapsed() >= rest * 3, "case {case}: a rest after each");
        assert!(copies.iter().all(|path| path.exists()) && !account.dir.join("mixdog-kept-copies").exists(), "case {case}");
        assert!(left.iter().all(|path| !path.exists()), "case {case}");
    }
    drop(writers);
    let works: copies::CopyFile = |lane, from, to| mixdog_fsio::copy(lane, from, to);
    assert_eq!(with(works).sweep_at(later, sessions(), &live).await.conversations, 3);
    assert!(copies.iter().all(|path| !path.exists() && path.with_extension(POINT).exists()));
}

/// A copy goes once another conversation of its session holds it, which then has the point it was made at. A copy that holds
/// more or something else stays and is not asked again; one a process has open waits. The databases are not touched, not even
/// one somebody has open without a claim.
#[tokio::test]
async fn a_copy_another_conversation_holds_becomes_a_point_of_it() {
    let data = tempfile::tempdir().unwrap();
    let account = Account::new(data.path());
    let (tokens, live, later) = (mixdog_rt::testing::tokens(), CancellationToken::new(), SystemTime::now() + HOURS);
    let key = checkpoint_key("sess_a", "/here");
    let steps = |n, steps: &[(i64, &str)]| stored(&account, n, steps);
    let turns = [(14, "one"), (15, "a"), (132, "tool"), (15, "b"), (14, "two"), (15, "c"), (14, "three"), (15, "d")];
    let writer = steps(1, &turns);
    drop(steps(2, &turns[..4]));
    drop(steps(3, &turns[..6]));
    drop(steps(4, &[(14, "all as text"), (15, "c")]));
    drop(steps(5, &[(14, "one"), (15, "a"), (14, "before a compaction"), (15, "e")]));
    drop(steps(6, &turns[..2]));
    let record = |name: String, n: usize, digests: &[&str]| {
        let stated = serde_json::json!({ "conversation_id": id(n), "signature": { "model": "m" }, "message_digests": digests, "session": "sess_a" });
        account.record(&name, &stated.to_string())
    };
    record(format!("{key}.json"), 1, &["u1", "a1", "u2", "a2", "u3", "a3"]);
    record(format!("{key}.2.completed"), 2, &["u1", "a1"]);
    record(format!("{key}.4.completed"), 3, &["u1", "a1", "u2", "a2"]);
    record(format!("{key}.5.completed"), 4, &["u1", "a1", "u2", "a2", "u3"]);
    record(format!("{key}.6.completed"), 5, &["u1", "a1", "u2", "x2"]);
    let sessions = || vec![StoredSession { id: "sess_a".into(), cwds: vec!["/here".into()] }];
    let files = SessionFiles { rest: Duration::ZERO, ..SessionFiles::new(data.path(), tokens.maintenance_io) };
    let process = ProcessFiles::new(&account.dir, Some(CredentialIo { read: tokens.interactive_io, write: tokens.durability_io }));
    process.claim(&id(3)).await.unwrap();

    let there = |n: usize| account.paths(&id(n))[0].exists();
    let stated = |name: &str| {
        let read = std::fs::read(account.dir.join(RECORDS).join(format!("{key}.{name}"))).ok()?;
        serde_json::from_slice::<serde_json::Value>(&read).ok()
    };
    for version in [None, Some("1.5.24")] {
        version.inspect(|version| install(data.path(), version));
        assert_eq!(files.sweep_at(later, sessions(), &live).await.conversations, usize::from(version.is_none()), "only what nothing names");
        assert!(stated("2.completed").is_some() && there(2), "this version cannot branch at it: {version:?}");
    }
    install(data.path(), "1.6.5");
    let databases = |of: &[usize]| {
        let left = |path: &PathBuf| std::fs::metadata(path).ok().map(|meta| (path.clone(), meta.len(), meta.modified().unwrap()));
        of.iter().flat_map(|n| account.paths(&id(*n))).filter_map(|path| left(&path)).collect::<Vec<_>>()
    };
    let before = databases(&[1, 2, 3, 4, 5]);
    assert_eq!(files.sweep_at(later, sessions(), &live).await.conversations, 0, "a process has one of them open");
    assert!(stated("2.completed").is_some() && stated("4.completed").is_some());
    assert_eq!(databases(&[1, 2, 3, 4, 5]), before);

    drop(process);
    std::fs::remove_file(account.dir.join(CLAIMS).join(id(3))).unwrap();
    let before = databases(&[1, 4, 5]);
    assert_eq!(files.sweep_at(later, sessions(), &live).await.conversations, 2);
    assert_eq!((1..=6).map(there).collect::<Vec<_>>(), [true, false, false, true, true, false]);
    let point = serde_json::json!({
        "conversation_id": id(1), "signature": { "model": "m" }, "message_digests": ["u1", "a1"], "session": "sess_a", "message_id": "step-3"
    });
    assert_eq!((stated("2.point"), stated("2.completed")), (Some(point), None));
    assert_eq!(stated("4.point").unwrap()["message_id"], "step-5");
    assert!(stated("5.completed").is_some() && stated("6.completed").is_some());
    assert!(tree(&account.dir.join(CLAIMS)).is_empty() && !account.dir.join("mixdog-reading").exists());
    assert_eq!(databases(&[1, 4, 5]), before);
    let blocked: i64 = writer.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0)).unwrap();
    assert_eq!(blocked, 0);
    drop(writer);

    std::fs::remove_file(&account.paths(&id(4))[0]).unwrap();
    drop(steps(4, &turns[..6]));
    files.sweep_at(later, sessions(), &live).await;
    assert!(stated("5.completed").is_some() && there(4), "it would be held now, had it not been decided");

    assert_eq!(files.sweep_at(later, Vec::new(), &live).await.conversations, 3, "all of it goes with the session");
    assert!(tree(&account.dir.join(RECORDS)).is_empty());
}

#[tokio::test]
async fn the_logs_of_ended_processes_go_after_a_few_days_and_nothing_else_beside_them() {
    let data = tempfile::tempdir().unwrap();
    let account = Account::new(data.path());
    let dirs = [account.dir.join("antigravity-cli/log"), account.dir.join(".gemini/antigravity-cli/log")];
    for dir in &dirs {
        std::fs::create_dir_all(dir).unwrap();
        for (name, age) in [("old.log", 40 * HOURS), ("new.log", 20 * HOURS), ("notes.txt", 40 * HOURS)] {
            std::fs::write(dir.join(name), b"x").unwrap();
            set_age(&dir.join(name), age);
        }
    }
    let outside = data.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("old.log"), b"x").unwrap();
    set_age(&outside.join("old.log"), 40 * HOURS);
    let linked = Account { dir: account.dir.with_file_name("linked") };
    std::fs::create_dir_all(linked.dir.join(APP_DATA_DIR)).unwrap();
    link_dir(&outside, &linked.dir.join(APP_DATA_DIR).join("log"));

    sweep(data.path(), SystemTime::now()).await;
    for dir in &dirs {
        assert_eq!(tree(dir), [dir.join("new.log"), dir.join("notes.txt")]);
    }
    assert!(outside.join("old.log").exists());
}
