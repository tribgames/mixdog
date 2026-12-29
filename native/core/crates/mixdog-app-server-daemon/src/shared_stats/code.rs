//! The code agents wrote and what still stands of it a day later. What was written is read from the change records of the
//! turns (`mixdog-core-review`), which hold the patches of the agents' own file tools and nothing a shell command or the person
//! changed; what stands, from those files alone, in the work tree and at the commits their lines went into. For the days before the
//! person took part, of which a file of now says nothing, it is the committed state as Git's logs of its refs tell it was. Of a line
//! only a short hash is kept.
//!
//! All of it runs in the background, at a quiet moment where one comes in time. What is on a network drive is left alone.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_review::turn_review::LaneDisk;
use mixdog_core_review::turn_review::Store;
use mixdog_ledger::share::Sent;
use mixdog_ledger::share::Standing;
use mixdog_ledger::share::Written;
use mixdog_rt::LaneTokens;
use mixdog_rt::MaintenanceIo;
use mixdog_scm::error::ScmFailure;
use mixdog_scm::exec::Exec;
use mixdog_scm::git::Git;
use mixdog_scm::git::RunOptions;
use mixdog_scm::repo;
use mixdog_scm::worktree::isolated::ISOLATED_STORE_DIR;
use mixdog_workspace::pathguard::lexical;
use serde_json::Value;
use sha2::Digest;
use sha2::Sha256;
use tokio_util::sync::CancellationToken;

use super::report::MEASURE;

/// Shorter lines (a lone brace) stand everywhere and say nothing.
const MIN_CHARS: usize = 4;
type Line = [u8; 6];
/// More of one file in one task are a tool's.
const FILE_LINES: usize = 5000;
/// What is noted of one day at the most, less than a megabyte. The server takes no more of a row either.
const DAY_LINES: usize = 100_000;
/// The blobs read of one repository for the files of one day that are looked at together; one with more is not measured. Branches
/// that are gone have what the others leave of it, and one that does not fit is not measured alone. As much is read of the files of
/// its work trees, and one that does not fit is not measured.
const MAX_BLOBS: u64 = 64 * 1024 * 1024;

/// Names the default branch of the repository a clone was made of.
const ORIGIN_HEAD: &str = "refs/remotes/origin/HEAD";

pub struct Code {
    records: Arc<dyn Fn() -> Store + Send + Sync>,
    git: Git,
    lane: MaintenanceIo,
    /// The records read in the round under way, with the index it keeps of them.
    kept: Mutex<Option<Arc<Store>>>,
    /// Ends the round under way ([`Code::begin`]).
    stop: Mutex<CancellationToken>,
    /// [`MAX_BLOBS`], which a test lowers.
    pub(super) max_blobs: u64,
}

type Record = serde_json::Map<String, Value>;

/// The copy of a project an agent works in alone, and the folder of the project it was made from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copied {
    pub top: PathBuf,
    pub of: PathBuf,
}

/// What a turn changed in a work tree.
pub struct Change {
    session: String,
    /// The turn's first and last request of the open days.
    since: i64,
    last: i64,
    turn: String,
    record: Record,
    /// It was made before anybody noted what was checked out in the work tree.
    past: bool,
    /// Where the work tree is a copy ([`Change::session_of_copy`]): its lines are the project's, which may have them already while the copy is
    /// gone.
    pub copied: Option<Copied>,
}

impl Change {
    /// One of the time before the person took part.
    pub fn past(session: String, turn: String, since: i64, last: i64, record: Record) -> Self {
        Self { session, since, last, turn, record, past: true, copied: None }
    }

    fn root(&self) -> PathBuf {
        PathBuf::from(self.record.get("root").and_then(Value::as_str).unwrap_or_default())
    }

    /// The session it was made in, where that worked in a copy.
    pub fn session_of_copy(&self) -> Option<&str> {
        self.root().iter().any(|part| part == ISOLATED_STORE_DIR).then_some(&self.session)
    }
}

/// Where a work tree is of, and what was checked out in it; a project without Git has its folder alone.
#[derive(Default)]
struct Checkout {
    top: PathBuf,
    common: String,
    branch: String,
    base: String,
    /// Git's log of what `HEAD` was, where a past change asks for it.
    log: String,
    /// Other projects are in it.
    submodules: bool,
}

/// A noted file that is looked at now, or as it was committed at a time.
struct Looked {
    number: usize,
    file: Written,
    at: Option<i64>,
}

impl Looked {
    /// The top of its work tree. An earlier version did not note it: there it is that of the repository itself.
    fn top(&self) -> Option<PathBuf> {
        if !self.file.top.is_empty() {
            return Some(PathBuf::from(&self.file.top));
        }
        Path::new(&self.file.repo).parent().filter(|top| Path::new(&self.file.repo) == top.join(".git")).map(Path::to_path_buf)
    }

    fn tree(&self) -> Option<Tree> {
        let Written { repo, branch, base, .. } = &self.file;
        let base = if branch.is_empty() { base.clone() } else { String::new() };
        Some(Tree { top: self.top()?, repo: repo.clone(), branch: branch.clone(), base })
    }
}

/// A work tree with what was checked out as a file was noted: the branch, or without one the commit. With another checked out, the
/// files there are that one's.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Tree {
    top: PathBuf,
    repo: String,
    branch: String,
    base: String,
}

impl Tree {
    #[allow(clippy::disallowed_methods, reason = "one folder, in a job of the maintenance lane")]
    fn stands(&self) -> bool {
        let same = |now: Checkout| now.common == self.repo && now.branch == self.branch && (!now.branch.is_empty() || now.base == self.base);
        on_this_pc(&self.top) && self.top.is_dir() && (self.repo.is_empty() || checkout(&self.top, false).is_some_and(same))
    }
}

/// What the commits say of a file; nothing where none was made since, or nobody knows where its branch went.
enum Committed {
    /// It is not there under its name, and nobody can tell where it went.
    Lost,
    /// Its lines that are there, and its path; `says` that it lacks the others, as a commit had the file since it was noted.
    Holds { lines: HashSet<Line>, path: String, says: bool },
}

/// Where a file went that a state lacks.
enum Went {
    /// The way to the state is not known any more.
    Unknown,
    /// No commit took it away.
    Nowhere,
    /// Its path there, which is its own where it was deleted.
    To(String),
}

enum OnDisk {
    Gone,
    /// It cannot be read, or not without a network, or is too large.
    Unread,
    Lines(HashSet<Line>),
}

/// What is known of `HEAD` and of branches by their names.
#[derive(Default)]
struct Refs {
    head: Option<String>,
    /// The default branch of `origin`, as it was last fetched.
    origin: Option<String>,
    branches: HashMap<String, String>,
}

/// The state a file is looked at in.
struct Ways {
    /// Those its lines may have gone into.
    into: Vec<String>,
    /// Its branch is there.
    has_branch: bool,
    /// Where that is, or, without it, where the work tree stood when the file was noted.
    tip: String,
}

/// A file with the states it may stand in, the first of which has it.
struct Placed {
    number: usize,
    file: Written,
    /// Its base is from before the task: nothing the task wrote is in it.
    before: bool,
    places: Vec<Place>,
}

struct Place {
    state: String,
    /// Where its branch, which is gone, left that state: it stands there only if the branch arrived.
    fork: Option<String>,
}

impl Checkout {
    /// The branch and the commit that were checked out at `at`; none where the log does not reach back so far.
    fn stood(&self, at: i64) -> Option<(String, String)> {
        let mut base = None;
        for line in self.log.lines() {
            // `<old> <new> <who> <seconds> <zone>\t<what>`
            let (who, what) = line.split_once('\t').unwrap_or((line, ""));
            if who.rsplit(' ').nth(1)?.parse::<i64>().ok()? * 1000 <= at {
                base = who.split(' ').nth(1);
            } else if let Some((from, _)) = what.strip_prefix("checkout: moving from ").and_then(|moved| moved.split_once(" to ")) {
                return Some((from.to_owned(), base?.to_owned()));
            }
        }
        Some((self.branch.clone(), base?.to_owned()))
    }
}

/// The commit a ref was at by `at`, by Git's `log` of it; none where that does not reach back so far.
fn stood_at(log: &str, at: i64) -> Option<String> {
    let mut stood = None;
    for line in log.lines() {
        // `<old> <new> <who> <seconds> <zone>\t<what>`
        let who = line.split('\t').next().unwrap_or_default();
        if who.rsplit(' ').nth(1)?.parse::<i64>().ok()? * 1000 > at {
            break;
        }
        stood = who.split(' ').nth(1);
    }
    stood.map(str::to_owned)
}

fn hash(line: &str) -> Option<Line> {
    let words = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let digest = Sha256::digest(words.as_bytes());
    (words.chars().count() >= MIN_CHARS).then(|| digest[..6].try_into().expect("six bytes"))
}

fn packed(lines: &[Line]) -> String {
    STANDARD_NO_PAD.encode(lines.concat())
}

fn unpacked(lines: &str) -> Vec<Line> {
    let bytes = STANDARD_NO_PAD.decode(lines).unwrap_or_default();
    bytes.as_chunks::<6>().0.to_vec()
}

/// The new lines of a patch of one file, each once. A line it also takes away was only moved or indented anew.
fn new_lines(patch: &str) -> Vec<Line> {
    let (mut added, mut removed) = (Vec::new(), HashSet::new());
    for line in patch.lines().skip_while(|line| !line.starts_with("@@")) {
        if let Some(text) = line.strip_prefix('+') {
            added.extend(hash(text));
        } else if let Some(text) = line.strip_prefix('-') {
            removed.extend(hash(text));
        }
    }
    let mut seen = removed;
    added.retain(|line| seen.insert(*line));
    added
}

/// Written by a tool, whoever started it.
fn is_generated(path: &str) -> bool {
    const LOCKS: [&str; 12] = [
        "package-lock.json",
        "npm-shrinkwrap.json",
        "pnpm-lock.yaml",
        "bun.lockb",
        "packages.lock.json",
        "gradle.lockfile",
        "package.resolved",
        "go.sum",
        "cartfile.resolved",
        "pnpm-lock.yml",
        "verification-metadata.xml",
        "go.work.sum",
    ];
    const FOLDERS: [&str; 5] = ["node_modules", "vendor", "dist", "generated", "__generated__"];
    const ENDS: [&str; 10] = [".lock", ".min.js", ".min.css", ".map", ".snap", ".pb.go", "_pb2.py", ".g.dart", ".designer.cs", ".g.cs"];
    let path = path.to_lowercase();
    let mut folders: Vec<&str> = path.split('/').collect();
    let name = folders.pop().unwrap_or_default();
    LOCKS.contains(&name) || ENDS.iter().any(|end| name.ends_with(end)) || name.contains(".generated.") || folders.iter().any(|folder| FOLDERS.contains(folder))
}

/// Told by the kernel from the path's text: asking the folder itself could wake a drive or wait for a network.
#[allow(clippy::disallowed_methods, reason = "the mount table is no file of a disk")]
fn on_this_pc(path: &Path) -> bool {
    #[cfg(windows)]
    {
        const DRIVE_REMOTE: u32 = 4;
        let Some(std::path::Component::Prefix(prefix)) = path.components().next() else { return false };
        let (std::path::Prefix::Disk(letter) | std::path::Prefix::VerbatimDisk(letter)) = prefix.kind() else { return false };
        let root = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
        // SAFETY: a NUL-terminated drive root.
        unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) != DRIVE_REMOTE }
    }
    #[cfg(target_os = "linux")]
    {
        const REMOTE: [&str; 9] = ["nfs", "nfs4", "cifs", "smb3", "smbfs", "9p", "afs", "ceph", "fuse.sshfs"];
        let table = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
        let mounts = table.lines().filter_map(|line| {
            let mut fields = line.split(' ').skip(1);
            Some((fields.next()?.replace("\\040", " "), fields.next()?))
        });
        mounts.filter(|(point, _)| path.starts_with(point)).max_by_key(|(point, _)| point.len()).is_some_and(|(_, kind)| !REMOTE.contains(&kind))
    }
    #[cfg(target_os = "macos")]
    {
        // Network volumes are mounted in these two places, by the Finder and by the automounter.
        !(path.starts_with("/Volumes") || path.starts_with("/net") || path.starts_with("/System/Volumes/Data/net"))
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = path;
        false
    }
}

#[allow(clippy::disallowed_methods, reason = "small files, in a job of the maintenance lane")]
fn checkout(root: &Path, past: bool) -> Option<Checkout> {
    let Ok(identity) = repo::discover(root) else {
        // A repository that cannot be opened is no project without one.
        let plain = root.is_dir() && !root.ancestors().any(|folder| folder.join(".git").exists());
        return plain.then(|| Checkout { top: root.to_owned(), ..Checkout::default() });
    };
    let head = std::fs::read_to_string(identity.git_dir.join("HEAD")).ok()?;
    let log = if past { std::fs::read(identity.git_dir.join("logs/HEAD")).unwrap_or_default() } else { Vec::new() };
    Some(Checkout {
        top: identity.work_tree.clone()?,
        // A linked work tree's Git folder names its common one by steps up.
        common: lexical(&identity.common_dir).to_str()?.to_owned(),
        branch: head.trim().strip_prefix("ref: refs/heads/").unwrap_or_default().to_owned(),
        base: repo::head_oid(&identity).ok()?.map(|oid| oid.0).unwrap_or_default(),
        log: String::from_utf8_lossy(&log).into_owned(),
        submodules: identity.work_tree.as_ref()?.join(".gitmodules").exists(),
    })
}

/// Whether reading it asks no network for its contents, as a file does that a cloud drive keeps elsewhere.
fn is_held_here(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_OFFLINE;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_RECALL_ON_OPEN;
        meta.file_attributes() & (FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS) == 0
    }
    #[cfg(target_os = "macos")]
    {
        // `sys/stat.h`: its contents are not on the disk.
        const SF_DATALESS: u32 = 0x4000_0000;
        std::os::macos::fs::MetadataExt::st_flags(meta) & SF_DATALESS == 0
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = meta;
        true
    }
}

/// The lines of a file below `top`, no larger than what is `left` to read. A link is not followed: it may lead to another drive.
#[allow(clippy::disallowed_methods, reason = "noted files, in a job of the maintenance lane")]
fn on_disk(top: &Path, path: &str, left: &mut u64) -> OnDisk {
    let failed = |error: std::io::Error| match error.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => OnDisk::Gone,
        _ => OnDisk::Unread,
    };
    let (mut at, mut size) = (top.to_path_buf(), None);
    for name in path.split('/') {
        at.push(name);
        match std::fs::symlink_metadata(&at) {
            Ok(meta) if meta.file_type().is_symlink() || !is_held_here(&meta) => return OnDisk::Unread,
            Ok(meta) => size = meta.is_file().then_some(meta.len()),
            Err(error) => return failed(error),
        }
    }
    let Some(size) = size else { return OnDisk::Gone };
    let Some(rest) = left.checked_sub(size) else { return OnDisk::Unread };
    *left = rest;
    std::fs::read(&at).map_or_else(failed, |text| OnDisk::Lines(String::from_utf8_lossy(&text).lines().filter_map(hash).collect()))
}

/// The path of a record below the top of its work tree.
fn below(top: &Path, root: &Path, path: &str) -> Option<String> {
    let path = lexical(&root.join(path));
    let below = path.strip_prefix(lexical(top)).ok()?.to_str()?.replace('\\', "/");
    (!below.is_empty() && !below.contains('\n')).then_some(below)
}

/// Tells a file from all others, in whichever work tree of its repository it is.
fn place_of(repo: &str, top: &Path, path: String) -> (String, String) {
    // Without Git one project may be a folder of another.
    let path = if repo.is_empty() { top.join(path).to_string_lossy().replace('\\', "/") } else { path };
    (repo.to_owned(), path)
}

/// The new lines of `changes`, each with its day and the folder its project is found by, those `known` to be somebody's left out.
fn fresh(changes: Vec<(i64, PathBuf, Change)>, known: Vec<(i64, Written)>, trees: &HashMap<PathBuf, Option<Checkout>>) -> Vec<(PathBuf, i64, Written)> {
    let mut a_day: HashMap<i64, usize> = HashMap::new();
    let mut somebodys: HashMap<(String, String), HashSet<Line>> = HashMap::new();
    for (day, file) in known {
        mixdog_rt::job_progress();
        let lines = unpacked(&file.lines);
        *a_day.entry(day).or_default() += lines.len();
        somebodys.entry(place_of(&file.repo, Path::new(&file.top), file.path)).or_default().extend(lines);
    }
    let mut files = Vec::new();
    for (day, project, change) in changes {
        let Some(Some(tree)) = trees.get(&project) else { continue };
        let root = change.root();
        let Change { since, last, turn, record, past, copied, .. } = change;
        let top = match &copied {
            // Git may name the folders above it otherwise; its own name is no other's.
            Some(copied) => root.ancestors().find(|folder| folder.file_name() == copied.top.file_name()),
            None => Some(tree.top.as_path()),
        };
        let Some(top) = top else { continue };
        let stood = if past && !tree.common.is_empty() { tree.stood(last) } else { Some((tree.branch.clone(), tree.base.clone())) };
        let (Some((branch, base)), Some(work_tree)) = (stood, tree.top.to_str()) else { continue };
        for file in record.get("files").and_then(Value::as_array).into_iter().flatten() {
            mixdog_rt::job_progress();
            let text = |key: &str| file.get(key).and_then(Value::as_str).unwrap_or_default();
            if text("patchEncoding") != "utf8" {
                continue;
            }
            let Some(path) = below(top, &root, text("path")).filter(|path| !is_generated(path)) else { continue };
            let mut lines = new_lines(text("patch"));
            if lines.len() > FILE_LINES {
                continue;
            }
            let theirs = somebodys.entry(place_of(&tree.common, &tree.top, path.clone())).or_default();
            lines.retain(|line| theirs.insert(*line));
            let count = a_day.entry(day).or_default();
            if lines.is_empty() || *count + lines.len() > DAY_LINES {
                continue;
            }
            *count += lines.len();
            let (turn, repo, branch, base, top) = (turn.clone(), tree.common.clone(), branch.clone(), base.clone(), work_tree.to_owned());
            files.push((project.clone(), day, Written { turn, at: since, last, of: 0, repo, branch, base, top, path, lines: packed(&lines) }));
        }
    }
    files
}

impl Code {
    /// `data` holds the change records of the turns.
    pub fn new(processes: Arc<dyn ProcessManager>, tokens: LaneTokens, data: &Path) -> Self {
        let lane = tokens.maintenance_io;
        let data = data.to_owned();
        // One of its own each round: it keeps an index of what it has read in memory.
        let records = Arc::new(move || Store::new(Arc::new(LaneDisk::in_background(tokens)), &data));
        Self {
            records,
            git: Git::new(Arc::new(Exec::in_background(processes)), lane),
            lane,
            kept: Mutex::default(),
            stop: Mutex::default(),
            max_blobs: MAX_BLOBS,
        }
    }

    /// Begins a round: its token ends it, after which nothing more is read or started, and nothing found is whole.
    pub fn begin(&self) -> CancellationToken {
        let stop = CancellationToken::new();
        *self.stop.lock().unwrap_or_else(PoisonError::into_inner) = stop.clone();
        stop
    }

    /// After a round: what it read of the records leaves the memory.
    pub fn end(&self) {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner).take();
    }

    fn stop(&self) -> CancellationToken {
        self.stop.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn stopped(&self) -> bool {
        self.stop().is_cancelled()
    }

    async fn on_lane<T: Send + 'static>(&self, job: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        repo::admit(self.lane, &self.stop(), job).ok()?.await.ok()
    }

    async fn git(&self, folder: &Path, args: &[&str], input: Option<Vec<u8>>) -> Option<Vec<u8>> {
        self.git_within(folder, args, input, MAX_BLOBS).await.ok().flatten()
    }

    async fn git_within(&self, folder: &Path, args: &[&str], input: Option<Vec<u8>>, max_output: u64) -> Result<Option<Vec<u8>>, ScmFailure> {
        // A blob a partial clone lacks is not fetched for this.
        let extra_env = vec![("GIT_NO_LAZY_FETCH".to_owned(), "1".to_owned())];
        let options = RunOptions { input, extra_env, max_output: Some(max_output), ..RunOptions::read() };
        let output = self.git.outcome(&self.stop(), folder, args, &options).await?;
        Ok(match output.code {
            Some(0) => Some(output.stdout),
            // `check-ignore` and `merge-base` say "none" with 1.
            Some(1) if output.stderr.is_empty() => Some(Vec::new()),
            _ => None,
        })
    }

    /// The change records of `sessions` from `from` up to `to`, each with its session and its time, the oldest first: whoever
    /// wrote a line first has it, an agent before the one that called it.
    pub async fn records(&self, sessions: impl Iterator<Item = &str>, (from, to): (i64, i64)) -> Vec<(String, i64, Record)> {
        let store = self.kept.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_with(|| Arc::new((self.records)())).clone();
        let mut records = Vec::new();
        for session in sessions {
            if self.stopped() {
                break;
            }
            for record in store.load_turn_change_records_between(session, from as f64, to as f64).await {
                let at = record.get("createdAt").and_then(Value::as_f64).unwrap_or_default() as i64;
                records.push((session.to_owned(), at, record));
            }
        }
        records.sort_by_key(|(_, at, _)| *at);
        records
    }

    /// What the turns of `sent` changed in `time`.
    pub async fn changes(&self, sent: &[Sent], time: (i64, i64)) -> Vec<Change> {
        // Each turn's first and last request, by the checkpoint its record names.
        let mut sessions: BTreeMap<&str, HashMap<&str, (&Sent, &Sent)>> = BTreeMap::new();
        for one in sent {
            sessions.entry(&one.session).or_default().entry(&one.checkpoint).or_insert((one, one)).1 = one;
        }
        let change = |(session, _, record): (String, i64, Record)| {
            let (first, last) = sessions[session.as_str()].get(record.get("checkpointId")?.as_str()?)?;
            Some(Change { session, since: first.at, last: last.at, turn: last.turn.clone(), record, past: false, copied: None })
        };
        self.records(sessions.keys().copied(), time).await.into_iter().filter_map(change).collect()
    }

    /// The lines of `changes`, by the day (`day_of`) of the turn's last request. A line `known` to be somebody's stays theirs.
    /// `None` when they could not be looked at.
    pub async fn written(&self, changes: Vec<Change>, known: Vec<(i64, Written)>, day_of: impl Fn(i64) -> i64) -> Option<Vec<(i64, Written)>> {
        let mut trees: HashMap<PathBuf, Option<Checkout>> = HashMap::new();
        let mut found = Vec::new();
        for change in changes {
            let project = change.copied.as_ref().map_or_else(|| change.root(), |copied| copied.of.clone());
            if !on_this_pc(&project) {
                continue;
            }
            if !trees.contains_key(&project) {
                let (folder, past) = (project.clone(), change.past);
                trees.insert(project.clone(), self.on_lane(move || checkout(&folder, past)).await.flatten());
            }
            found.push((day_of(change.last), project, change));
        }
        // What an agent wrote in a copy is in the turn that took it over as well, whichever was recorded first.
        found.sort_by_key(|(.., change)| change.copied.is_none());
        if found.is_empty() {
            return Some(Vec::new());
        }
        let trees = Arc::new(trees);
        let of = trees.clone();
        let files = self.on_lane(move || fresh(found, known, &of)).await?;
        let mut files = self.without_ignored(files, &trees).await;
        let mut of_task: HashMap<String, u32> = HashMap::new();
        for (_, file) in &files {
            *of_task.entry(file.turn.clone()).or_default() += unpacked(&file.lines).len() as u32;
        }
        files.iter_mut().for_each(|(_, file)| file.of = of_task[&file.turn]);
        Some(files)
    }

    /// Leaves out what Git is told to ignore, and what the project itself marks as generated. Without Git nothing tells.
    async fn without_ignored(&self, mut files: Vec<(PathBuf, i64, Written)>, trees: &HashMap<PathBuf, Option<Checkout>>) -> Vec<(i64, Written)> {
        for (project, tree) in trees {
            let paths: HashSet<&str> = files.iter().filter(|(of, ..)| of == project).map(|(.., file)| file.path.as_str()).collect();
            let Some(tree) = tree.as_ref().filter(|tree| !paths.is_empty() && !tree.common.is_empty()) else { continue };
            let input = paths.into_iter().flat_map(|path| [path, "\0"]).collect::<String>().into_bytes();
            let marked = self.git(&tree.top, &["check-attr", "-z", "--stdin", "linguist-generated"], Some(input.clone())).await;
            // A file that Git has is not ignored, but of a large project the list of these takes long to read. Without it no file is
            // told to be a submodule's.
            let named = if tree.submodules { Some(input) } else { self.git(&tree.top, &["check-ignore", "--no-index", "-z", "--stdin"], Some(input)).await };
            let ignored = match named {
                Some(named) if !named.is_empty() => self.git(&tree.top, &["check-ignore", "-z", "--stdin"], Some(named)).await,
                none => none,
            };
            let (Some(ignored), Some(marked)) = (ignored, marked) else {
                files.retain(|(of, ..)| of != project);
                continue;
            };
            let (ignored, marked) = (String::from_utf8_lossy(&ignored).into_owned(), String::from_utf8_lossy(&marked).into_owned());
            let marked: Vec<&str> = marked.split('\0').collect();
            let mut out: HashSet<&str> = ignored.split('\0').collect();
            out.extend(marked.as_chunks::<3>().0.iter().filter(|[_, _, value]| ["set", "true"].contains(value)).map(|[path, ..]| *path));
            files.retain(|(of, _, file)| of != project || !out.contains(file.path.as_str()));
        }
        files.into_iter().map(|(_, day, file)| (day, file)).collect()
    }

    /// What stands of each of `files` now, in its work tree or where its branch is or went; where a time is given, what was
    /// committed there by then. None of one that cannot be measured.
    pub async fn standing(&self, files: Vec<(Written, Option<i64>)>) -> Vec<Option<Standing>> {
        let mut standing: Vec<Option<Standing>> = files.iter().map(|_| None).collect();
        let mut projects: BTreeMap<String, Vec<Looked>> = BTreeMap::new();
        for (number, (file, at)) in files.into_iter().enumerate() {
            projects.entry(file.project().to_owned()).or_default().push(Looked { number, file, at });
        }
        for files in projects.into_values() {
            for (number, stood) in self.standing_in(&files).await.unwrap_or_default() {
                standing[number] = Some(stood);
            }
        }
        standing
    }

    async fn standing_in(&self, files: &[Looked]) -> Option<Vec<(usize, Standing)>> {
        let repo = &files.first()?.file.repo;
        let committed = if repo.is_empty() { HashMap::new() } else { self.committed(Path::new(repo), files).await? };
        // Its own path, and the one it was moved to.
        let paths = |looked: &Looked| {
            let moved = match committed.get(&looked.number) {
                Some(Committed::Holds { path, .. }) if *path != looked.file.path => Some(path.clone()),
                _ => None,
            };
            std::iter::once(looked.file.path.clone()).chain(moved)
        };
        let mut asked: BTreeMap<Tree, BTreeSet<String>> = BTreeMap::new();
        for looked in files.iter().filter(|looked| looked.at.is_none()) {
            if let Some(tree) = looked.tree() {
                asked.entry(tree).or_default().extend(paths(looked));
            }
        }
        let trees = self.trees(asked).await?;
        let stands = |looked: &Looked| {
            let Looked { number, file, at } = looked;
            let committed = committed.get(number);
            let (mut there, mut known) = match committed {
                Some(Committed::Holds { lines, says, .. }) => (lines.clone(), *says),
                _ => (HashSet::new(), false),
            };
            if at.is_none()
                && let Some(files) = looked.tree().and_then(|tree| trees.get(&tree))
            {
                for path in paths(looked) {
                    match files.get(&path)? {
                        OnDisk::Unread => return None,
                        OnDisk::Gone => known |= !matches!(committed, Some(Committed::Lost)),
                        OnDisk::Lines(lines) => {
                            known = true;
                            there.extend(lines);
                        }
                    }
                }
            }
            let lines = unpacked(&file.lines);
            let (written, kept) = (lines.len() as u32, lines.iter().filter(|line| there.contains(*line)).count() as u32);
            let standing = Standing { turn: file.turn.clone(), path: file.path.clone(), written, kept, of: file.of, measure: MEASURE };
            known.then_some((*number, standing))
        };
        Some(files.iter().filter_map(stands).collect())
    }

    /// The work trees that still stand so, each with the files at the paths that are `asked` for.
    async fn trees(&self, asked: BTreeMap<Tree, BTreeSet<String>>) -> Option<HashMap<Tree, HashMap<String, OnDisk>>> {
        if asked.is_empty() {
            return Some(HashMap::new());
        }
        let (stop, mut left) = (self.stop(), self.max_blobs);
        let read = move || {
            let mut trees = HashMap::new();
            for (tree, paths) in asked.into_iter().filter(|(tree, _)| tree.stands()) {
                let mut files = HashMap::new();
                for path in paths {
                    if stop.is_cancelled() {
                        return None;
                    }
                    mixdog_rt::job_progress();
                    let file = on_disk(&tree.top, &path, &mut left);
                    files.insert(path, file);
                }
                trees.insert(tree, files);
            }
            Some(trees)
        };
        self.on_lane(read).await?
    }

    /// The commits `HEAD`, the default branch of `origin` and the `branches` are at.
    async fn tips(&self, repo: &Path, branches: Vec<String>) -> Option<Refs> {
        let mut refs = ["HEAD", ORIGIN_HEAD].map(|name| format!("{name}^{{commit}}")).to_vec();
        refs.extend(branches.iter().map(|branch| format!("refs/heads/{branch}^{{commit}}")));
        let folder = repo.to_path_buf();
        let tips = self
            .on_lane(move || repo::resolve_refs(&repo::RepoIdentity { work_tree: None, git_dir: folder.clone(), common_dir: folder }, &refs).ok())
            .await??;
        let mut tips = tips.into_iter().map(|oid| oid.map(|oid| oid.0));
        let (head, origin) = (tips.next().flatten(), tips.next().flatten());
        Some(Refs { head, origin, branches: branches.into_iter().zip(tips).filter_map(|(branch, oid)| Some((branch, oid?))).collect() })
    }

    /// Git's logs of `HEAD`, the default branch of `origin` and the `branches`; it deletes that of a branch with it.
    #[allow(clippy::disallowed_methods, reason = "small files, in a job of the maintenance lane")]
    async fn logs(&self, repo: &Path, branches: Vec<String>) -> Option<Refs> {
        let (folder, origin) = (repo.join("logs"), repo.join(ORIGIN_HEAD));
        let read = move || {
            let log = |name: &str| std::fs::read(folder.join(name)).ok().map(|log| String::from_utf8_lossy(&log).into_owned());
            let branches = branches.into_iter().filter_map(|branch| Some((log(&format!("refs/heads/{branch}"))?, branch))).map(|(log, branch)| (branch, log));
            let origin = std::fs::read_to_string(origin).ok().and_then(|head| log(head.trim().strip_prefix("ref: ")?));
            Refs { head: log("HEAD"), origin, branches: branches.collect() }
        };
        self.on_lane(read).await
    }

    /// What the commits of `repo` say of the `files`, by their numbers.
    async fn committed(&self, repo: &Path, files: &[Looked]) -> Option<HashMap<usize, Committed>> {
        if !on_this_pc(repo) {
            return None;
        }
        let branches: HashSet<&String> = files.iter().map(|looked| &looked.file.branch).filter(|branch| !branch.is_empty()).collect();
        let branches: Vec<String> = branches.into_iter().cloned().collect();
        let tips = if files.iter().any(|looked| looked.at.is_none()) { self.tips(repo, branches.clone()).await? } else { Refs::default() };
        let logs = if files.iter().any(|looked| looked.at.is_some()) { self.logs(repo, branches).await? } else { Refs::default() };
        let ways = |Looked { file, at, .. }: &Looked| {
            let refs = if at.is_some() { &logs } else { &tips };
            let commit = |of: Option<&String>| at.map_or_else(|| of.cloned(), |at| stood_at(of?, at));
            let branch = commit(refs.branches.get(&file.branch));
            let origin = refs.origin.as_ref().filter(|_| branch.is_none() && !file.branch.is_empty());
            let into = [refs.head.as_ref(), origin].into_iter().filter_map(commit).collect();
            Ways { into, has_branch: branch.is_some(), tip: branch.unwrap_or_else(|| file.base.clone()) }
        };
        let files: Vec<_> = files.iter().map(|looked| (ways(looked), looked)).collect();
        let commits: HashSet<&String> = files.iter().flat_map(|(ways, looked)| [&ways.tip, &looked.file.base]).filter(|commit| !commit.is_empty()).collect();
        if commits.is_empty() {
            // Git takes `HEAD` where it is asked for none, and fails without a first commit.
            return Some(HashMap::new());
        }
        let asked = commits.iter().map(|commit| format!("{commit}\n")).collect::<String>().into_bytes();
        let times = self.git(repo, &["log", "--no-walk", "--ignore-missing", "--format=%H %ct", "--stdin"], Some(asked)).await?;
        let times = String::from_utf8_lossy(&times).into_owned();
        let times: HashMap<&str, i64> = times.lines().filter_map(|line| line.split_once(' ')).filter_map(|(oid, at)| Some((oid, at.parse().ok()?))).collect();
        let mut forks: HashMap<(String, String), Option<String>> = HashMap::new();
        let mut placed = Vec::new();
        for (Ways { into, has_branch, tip }, Looked { number, file, .. }) in files {
            // With no commit on it since, it says nothing of the lines.
            let committed = times.get(tip.as_str()).is_some_and(|committed| *committed >= file.at / 1000);
            let gone = !has_branch && !file.branch.is_empty();
            let mut places = Vec::new();
            for state in into {
                if tip.is_empty() || !(committed || gone) {
                    break;
                }
                let way = (tip.clone(), state);
                if !forks.contains_key(&way) {
                    let fork = if way.0 == way.1 { Some(way.0.clone()) } else { self.merge_base(repo, &way.0, &way.1).await };
                    forks.insert(way.clone(), fork);
                }
                let Some(fork) = forks[&way].clone() else { continue };
                if committed && fork == way.0 {
                    places.push(Place { state: way.1, fork: None });
                    break;
                }
                if gone {
                    places.push(Place { state: way.1, fork: Some(fork) });
                }
            }
            // What went into one of them goes on there. A branch that is gone otherwise took its lines with it, whatever HEAD has.
            if places.is_empty() && has_branch && committed {
                places.push(Place { state: tip, fork: None });
            }
            if !places.is_empty() {
                let before = times.get(file.base.as_str()).is_none_or(|committed| *committed < file.at / 1000);
                placed.push(Placed { number: *number, file: file.clone(), before, places });
            }
        }
        self.held(repo, &placed).await
    }

    async fn merge_base(&self, repo: &Path, one: &str, other: &str) -> Option<String> {
        let common = self.git(repo, &["merge-base", one, other], None).await?;
        Some(String::from_utf8_lossy(&common).trim().to_owned()).filter(|common| !common.is_empty())
    }

    /// What the first of its places that has it holds of each file. A branch that is gone arrived in a state that has more of the
    /// lines of one of its files than their fork has, whichever way it was merged. What several of them have in common is read once.
    async fn held(&self, repo: &Path, placed: &[Placed]) -> Option<HashMap<usize, Committed>> {
        let places = || placed.iter().flat_map(|of| of.places.iter().map(move |place| (&of.file, place)));
        let mut asked = HashSet::new();
        for (file, place) in places() {
            asked.extend([Some(&place.state), place.fork.as_ref()].into_iter().flatten().map(|state| (state.clone(), file.path.clone())));
        }
        asked.extend(placed.iter().filter(|of| !of.file.base.is_empty()).map(|of| (of.file.base.clone(), of.file.path.clone())));
        let mut blobs = self.blobs(repo, asked).await?;
        let mut missing: BTreeMap<(&str, &str), BTreeSet<&str>> = BTreeMap::new();
        for (file, place) in places() {
            if !blobs.contains_key(&(place.state.clone(), file.path.clone())) {
                missing.entry((&file.base, &place.state)).or_default().insert(&file.path);
            }
        }
        let mut moved: HashMap<(&str, &str, &str), Went> = HashMap::new();
        for ((base, state), paths) in missing {
            let mut now = self.moved(repo, base, state, &paths).await;
            let mut went = |path: &str| now.as_mut().map_or(Went::Unknown, |now| now.remove(path).map_or(Went::Nowhere, Went::To));
            moved.extend(paths.into_iter().map(|path| ((base, state, path), went(path))));
        }
        let there = moved.iter().filter_map(|((_, state, old), went)| match went {
            Went::To(path) if path != old => Some(((*state).to_owned(), path.clone())),
            _ => None,
        });
        blobs.extend(self.blobs(repo, there.collect()).await?);

        let blob = |state: &str, path: &str| blobs.get(&(state.to_owned(), path.to_owned()));
        let at_state = |file: &Written, place: &Place| match moved.get(&(file.base.as_str(), place.state.as_str(), file.path.as_str())) {
            Some(Went::To(path)) => blob(&place.state, path),
            _ => blob(&place.state, &file.path),
        };
        let at_fork = |file: &Written, place: &Place| blob(place.fork.as_ref()?, &file.path);
        let changed = |(file, place): &(&Written, &Place)| at_state(file, place).is_some_and(|there| at_fork(file, place) != Some(there));

        let sure = places().filter(|(_, place)| place.fork.is_none());
        let mut read: HashSet<(String, u64)> = sure.filter_map(|(file, place)| at_state(file, place).cloned()).collect();
        let mut gone: BTreeMap<(&str, &str), Vec<(&Written, &Place)>> = BTreeMap::new();
        for (file, place) in places().filter(|(_, place)| place.fork.is_some()) {
            gone.entry((&file.branch, &place.state)).or_default().push((file, place));
        }
        gone.retain(|_, files| {
            if !files.iter().any(changed) {
                return false;
            }
            let states = files.iter().filter_map(|(file, place)| at_state(file, place));
            let forks = files.iter().filter(|of| changed(of)).filter_map(|(file, place)| at_fork(file, place));
            let more: HashSet<(String, u64)> = states.chain(forks).filter(|blob| !read.contains(*blob)).cloned().collect();
            let fits = read.iter().chain(&more).map(|(_, size)| size).sum::<u64>() <= self.max_blobs;
            if fits {
                read.extend(more);
            }
            fits
        });
        let lines = self.lines(repo, read).await?;
        let kept = |file: &Written, blob: Option<&(String, u64)>| -> HashSet<Line> {
            let there = blob.and_then(|(blob, _)| lines.get(blob));
            there.map_or_else(HashSet::new, |there| unpacked(&file.lines).into_iter().filter(|line| there.contains(line)).collect())
        };
        let more = |of: &(&Written, &Place)| changed(of) && kept(of.0, at_state(of.0, of.1)).len() > kept(of.0, at_fork(of.0, of.1)).len();
        let arrived: HashSet<(&str, &str)> = gone.iter().filter(|(_, files)| files.iter().any(more)).map(|(way, _)| *way).collect();
        let held = placed.iter().filter_map(|Placed { number, file, before, places }| {
            let has_it = |place: &&Place| place.fork.is_none() || arrived.contains(&(file.branch.as_str(), place.state.as_str()));
            let place = places.iter().find(has_it)?;
            let went = moved.get(&(file.base.as_str(), place.state.as_str(), file.path.as_str()));
            let path = match went {
                Some(Went::Unknown) => return Some((*number, Committed::Lost)),
                Some(Went::To(path)) => path.clone(),
                _ => file.path.clone(),
            };
            let there = at_state(file, place);
            let mut lines = kept(file, there);
            // As it was when it was noted, whatever its name, or never there: they may stand uncommitted. A line of theirs that it had
            // before the task is another's.
            let same = if there.is_some() { there == blob(&file.base, &file.path) } else { !matches!(went, Some(Went::To(_))) };
            let says = !same || !(*before || lines.is_empty());
            if !says {
                lines.clear();
            }
            Some((*number, Committed::Holds { lines, path, says }))
        });
        Some(held.collect())
    }

    /// Where those of the `paths` a state lacks went that a commit since `base` took away, each that was not renamed as it is; `None`
    /// when the way between them is not known any more. Renames are looked for in the commits alone that took one of them away.
    async fn moved(&self, repo: &Path, base: &str, state: &str, paths: &BTreeSet<&str>) -> Option<HashMap<String, String>> {
        let since = if base.is_empty() { String::new() } else { format!("^{base}\n") };
        let mut names: BTreeSet<String> = paths.iter().map(|path| (*path).to_owned()).collect();
        loop {
            let mut now: HashMap<String, String> = paths.iter().map(|path| ((*path).to_owned(), (*path).to_owned())).collect();
            let asked = names.iter().map(|name| format!(":(literal){name}\n")).collect::<String>();
            let asked = format!("{state}\n{since}--\n{asked}").into_bytes();
            let took = ["log", "--stdin", "--full-history", "--reverse", "--no-renames", "--diff-filter=D", "--format=%H"];
            let took = self.git(repo, &took, Some(asked)).await?;
            if took.is_empty() {
                return Some(HashMap::new());
            }
            let taken = ["diff-tree", "--stdin", "-r", "-M", "-z", "--diff-filter=RD", "--name-status", "--no-commit-id"];
            let taken = self.git(repo, &taken, Some(took)).await?;
            let taken = String::from_utf8_lossy(&taken).into_owned();
            // `R<how alike>`, the old name and the new one, or `D` and the name.
            let mut fields = taken.split('\0');
            let (known, mut went) = (names.len(), HashSet::new());
            while let (Some(how), Some(old)) = (fields.next(), fields.next()) {
                let Some(new) = (if how.starts_with('R') { fields.next() } else { Some(old) }) else { break };
                for (path, now) in now.iter_mut().filter(|(_, now)| *now == old) {
                    new.clone_into(now);
                    names.insert(new.to_owned());
                    went.insert(path.clone());
                }
            }
            // A name that is new may have been taken away as well.
            if names.len() == known {
                now.retain(|path, _| went.contains(path));
                return Some(now);
            }
        }
    }

    /// The blob, and its size, at each of the paths of a state that has a file there.
    async fn blobs(&self, repo: &Path, paths: HashSet<(String, String)>) -> Option<HashMap<(String, String), (String, u64)>> {
        if paths.is_empty() {
            return Some(HashMap::new());
        }
        let paths: Vec<(String, String)> = paths.into_iter().collect();
        let input = paths.iter().map(|(state, path)| format!("{state}:{path}\n")).collect::<String>().into_bytes();
        let out = self.git(repo, &["cat-file", "--batch-check"], Some(input)).await?;
        let out = String::from_utf8_lossy(&out).into_owned();
        // `<oid> <type> <size>`, or `<what was asked> missing`.
        let blob = |line: &str| {
            let mut fields = line.rsplitn(3, ' ');
            let size = fields.next()?.parse().ok()?;
            (fields.next() == Some("blob")).then_some((fields.next()?.to_owned(), size))
        };
        Some(paths.into_iter().zip(out.lines()).filter_map(|(path, line)| Some((path, blob(line)?))).collect())
    }

    /// The lines of each of the `blobs`; none where they are too large together.
    async fn lines(&self, repo: &Path, blobs: HashSet<(String, u64)>) -> Option<HashMap<String, HashSet<Line>>> {
        if blobs.is_empty() {
            return Some(HashMap::new());
        }
        let size: u64 = blobs.iter().map(|(_, size)| size).sum();
        if size > self.max_blobs {
            return None;
        }
        let input = blobs.iter().map(|(blob, _)| format!("{blob}\n")).collect::<String>().into_bytes();
        // A line of its own is before each.
        let most = size + 100 * blobs.len() as u64;
        let out = self.git_within(repo, &["cat-file", "--batch"], Some(input), most).await.ok().flatten()?;
        let read = move || {
            let (mut out, mut lines) = (out.as_slice(), HashMap::new());
            for (blob, size) in blobs {
                mixdog_rt::job_progress();
                let text = out.iter().position(|byte| *byte == b'\n')? + 1;
                let end = text + size as usize;
                lines.insert(blob, String::from_utf8_lossy(out.get(text..end)?).lines().filter_map(hash).collect());
                out = out.get(end + 1..)?;
            }
            Some(lines)
        };
        self.on_lane(read).await?
    }
}
