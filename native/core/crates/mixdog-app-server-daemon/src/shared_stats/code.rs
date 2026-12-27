//! The code agents wrote and what still stands of it a week later. What was written is read from the change records of the
//! turns (`mixdog-core-review`), which hold the patches of the agents' own file tools and nothing a shell command or the person
//! changed; what stands, from the blobs of those files at the committed state. Of a line only a short hash is kept.
//!
//! All of it runs in the background, at a quiet moment where one comes in time. A project's files are never read, and a repository
//! on a network drive is left alone.

use std::collections::BTreeMap;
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
use mixdog_workspace::pathguard::lexical;
use serde_json::Value;
use sha2::Digest;
use sha2::Sha256;
use tokio_util::sync::CancellationToken;

/// Shorter lines (a lone brace) stand everywhere and say nothing.
const MIN_CHARS: usize = 4;
type Line = [u8; 6];
/// More of one file in one task are a tool's.
const FILE_LINES: usize = 5000;
/// What is noted of one day at the most, less than a megabyte. The server takes no more of a row either.
const DAY_LINES: usize = 100_000;
/// The blobs read of one repository for one day; one with more is not measured.
const MAX_BLOBS: u64 = 64 * 1024 * 1024;

pub struct Code {
    records: Arc<dyn Fn() -> Store + Send + Sync>,
    git: Git,
    lane: MaintenanceIo,
    /// Ends the round under way ([`Code::begin`]).
    stop: Mutex<CancellationToken>,
    /// [`MAX_BLOBS`], which a test lowers.
    pub(super) max_blobs: u64,
}

type Record = serde_json::Map<String, Value>;

/// What a turn changed in a work tree.
pub struct Change {
    /// The turn's first and last request of the open days.
    since: i64,
    last: i64,
    turn: String,
    record: Record,
    /// It was made before anybody noted what was checked out in the work tree.
    past: bool,
}

impl Change {
    /// One of the time before the person took part.
    pub fn past(turn: String, since: i64, last: i64, record: Record) -> Self {
        Self { since, last, turn, record, past: true }
    }
}

/// Where a work tree is of, and what was checked out in it.
struct Checkout {
    top: PathBuf,
    common: String,
    branch: String,
    base: String,
    /// Git's log of what `HEAD` was, where a past change asks for it.
    log: String,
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
    let identity = repo::discover(root).ok()?;
    let head = std::fs::read_to_string(identity.git_dir.join("HEAD")).ok()?;
    let log = if past { std::fs::read(identity.git_dir.join("logs/HEAD")).unwrap_or_default() } else { Vec::new() };
    Some(Checkout {
        top: identity.work_tree.clone()?,
        // A linked work tree's Git folder names its common one by steps up.
        common: lexical(&identity.common_dir).to_str()?.to_owned(),
        branch: head.trim().strip_prefix("ref: refs/heads/").unwrap_or_default().to_owned(),
        base: repo::head_oid(&identity).ok()?.map(|oid| oid.0).unwrap_or_default(),
        log: String::from_utf8_lossy(&log).into_owned(),
    })
}

/// The path of a record below the top of its work tree.
fn below(top: &Path, root: &Path, path: &str) -> Option<String> {
    let path = lexical(&root.join(path));
    let below = path.strip_prefix(lexical(top)).ok()?.to_str()?.replace('\\', "/");
    (!below.is_empty() && !below.contains('\n')).then_some(below)
}

/// The new lines of `changes`, each with its day and root, those `known` to be somebody's left out.
fn fresh(changes: Vec<(i64, PathBuf, Change)>, known: Vec<(i64, Written)>, trees: &HashMap<PathBuf, Option<Checkout>>) -> Vec<(PathBuf, i64, Written)> {
    let mut a_day: HashMap<i64, usize> = HashMap::new();
    let mut somebodys: HashMap<(String, String), HashSet<Line>> = HashMap::new();
    for (day, file) in known {
        mixdog_rt::job_progress();
        let lines = unpacked(&file.lines);
        *a_day.entry(day).or_default() += lines.len();
        somebodys.entry((file.repo, file.path)).or_default().extend(lines);
    }
    let mut files = Vec::new();
    for (day, root, Change { since, last, turn, record, past }) in changes {
        let Some(Some(tree)) = trees.get(&root) else { continue };
        let stood = if past { tree.stood(last) } else { Some((tree.branch.clone(), tree.base.clone())) };
        let Some((branch, base)) = stood else { continue };
        for file in record.get("files").and_then(Value::as_array).into_iter().flatten() {
            mixdog_rt::job_progress();
            let text = |key: &str| file.get(key).and_then(Value::as_str).unwrap_or_default();
            if text("patchEncoding") != "utf8" {
                continue;
            }
            let Some(path) = below(&tree.top, &root, text("path")).filter(|path| !is_generated(path)) else { continue };
            let mut lines = new_lines(text("patch"));
            if lines.len() > FILE_LINES {
                continue;
            }
            let theirs = somebodys.entry((tree.common.clone(), path.clone())).or_default();
            lines.retain(|line| theirs.insert(*line));
            let count = a_day.entry(day).or_default();
            if lines.is_empty() || *count + lines.len() > DAY_LINES {
                continue;
            }
            *count += lines.len();
            let (repo, branch, base) = (tree.common.clone(), branch.clone(), base.clone());
            files.push((root.clone(), day, Written { turn: turn.clone(), at: since, repo, branch, base, path, lines: packed(&lines) }));
        }
    }
    files
}

impl Code {
    /// `data` holds the change records of the turns.
    pub fn new(processes: Arc<dyn ProcessManager>, tokens: LaneTokens, data: &Path) -> Self {
        let lane = tokens.maintenance_io;
        let data = data.to_owned();
        // One of its own each time: it keeps an index of what it has read in memory.
        let records = Arc::new(move || Store::new(Arc::new(LaneDisk::in_background(tokens)), &data));
        Self { records, git: Git::new(Arc::new(Exec::in_background(processes)), lane), lane, stop: Mutex::default(), max_blobs: MAX_BLOBS }
    }

    /// Begins a round: its token ends it, after which nothing more is read or started, and nothing found is whole.
    pub fn begin(&self) -> CancellationToken {
        let stop = CancellationToken::new();
        *self.stop.lock().unwrap_or_else(PoisonError::into_inner) = stop.clone();
        stop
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
        let store = (self.records)();
        let mut records = Vec::new();
        for session in sessions {
            if self.stopped() {
                break;
            }
            for record in store.load_turn_change_records_since(session, from as f64).await {
                let at = record.get("createdAt").and_then(Value::as_f64).unwrap_or_default() as i64;
                if at < to {
                    records.push((session.to_owned(), at, record));
                }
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
            Some(Change { since: first.at, last: last.at, turn: last.turn.clone(), record, past: false })
        };
        self.records(sessions.keys().copied(), time).await.into_iter().filter_map(change).collect()
    }

    /// The lines of `changes`, by the day (`day_of`) of the turn's last request. A line `known` to be somebody's stays theirs.
    /// `None` when they could not be looked at.
    pub async fn written(&self, changes: Vec<Change>, known: Vec<(i64, Written)>, day_of: impl Fn(i64) -> i64) -> Option<Vec<(i64, Written)>> {
        let mut trees: HashMap<PathBuf, Option<Checkout>> = HashMap::new();
        let mut found = Vec::new();
        for change in changes {
            let root = PathBuf::from(change.record.get("root").and_then(Value::as_str).unwrap_or_default());
            if !on_this_pc(&root) {
                continue;
            }
            if !trees.contains_key(&root) {
                let (folder, past) = (root.clone(), change.past);
                trees.insert(root.clone(), self.on_lane(move || checkout(&folder, past)).await.flatten());
            }
            found.push((day_of(change.last), root, change));
        }
        if found.is_empty() {
            return Some(Vec::new());
        }
        let trees = Arc::new(trees);
        let of = trees.clone();
        let files = self.on_lane(move || fresh(found, known, &of)).await?;
        Some(self.without_ignored(files, &trees).await)
    }

    /// Leaves out what Git is told to ignore, and what the project itself marks as generated.
    async fn without_ignored(&self, mut files: Vec<(PathBuf, i64, Written)>, trees: &HashMap<PathBuf, Option<Checkout>>) -> Vec<(i64, Written)> {
        for (root, tree) in trees {
            let paths: HashSet<&str> = files.iter().filter(|(of, ..)| of == root).map(|(.., file)| file.path.as_str()).collect();
            let Some(tree) = tree.as_ref().filter(|_| !paths.is_empty()) else { continue };
            let input = paths.into_iter().flat_map(|path| [path, "\0"]).collect::<String>().into_bytes();
            let ignored = self.git(&tree.top, &["check-ignore", "-z", "--stdin"], Some(input.clone())).await;
            let marked = self.git(&tree.top, &["check-attr", "-z", "--stdin", "linguist-generated"], Some(input)).await;
            let (Some(ignored), Some(marked)) = (ignored, marked) else {
                files.retain(|(of, ..)| of != root);
                continue;
            };
            let (ignored, marked) = (String::from_utf8_lossy(&ignored).into_owned(), String::from_utf8_lossy(&marked).into_owned());
            let marked: Vec<&str> = marked.split('\0').collect();
            let mut out: HashSet<&str> = ignored.split('\0').collect();
            out.extend(marked.as_chunks::<3>().0.iter().filter(|[_, _, value]| ["set", "true"].contains(value)).map(|[path, ..]| *path));
            files.retain(|(of, _, file)| of != root || !out.contains(file.path.as_str()));
        }
        files.into_iter().map(|(_, day, file)| (day, file)).collect()
    }

    /// What stands of `files`; one that cannot be measured is left out.
    pub async fn standing(&self, files: Vec<Written>) -> Vec<Standing> {
        let mut repos: BTreeMap<String, Vec<Written>> = BTreeMap::new();
        for file in files {
            repos.entry(file.repo.clone()).or_default().push(file);
        }
        let mut standing = Vec::new();
        for (repo, files) in repos {
            standing.extend(self.standing_in(Path::new(&repo), files).await.unwrap_or_default());
        }
        standing
    }

    async fn standing_in(&self, repo: &Path, files: Vec<Written>) -> Option<Vec<Standing>> {
        if !on_this_pc(repo) {
            return None;
        }
        let branches: HashSet<String> = files.iter().map(|file| file.branch.clone()).filter(|branch| !branch.is_empty()).collect();
        let mut refs = vec!["HEAD^{commit}".to_owned()];
        refs.extend(branches.iter().map(|branch| format!("refs/heads/{branch}^{{commit}}")));
        let folder = repo.to_path_buf();
        let tips = self
            .on_lane(move || repo::resolve_refs(&repo::RepoIdentity { work_tree: None, git_dir: folder.clone(), common_dir: folder }, &refs).ok())
            .await??;
        let mut tips = tips.into_iter();
        let head = tips.next().flatten().map(|oid| oid.0);
        let tips: HashMap<String, String> = branches.into_iter().zip(tips).filter_map(|(branch, oid)| Some((branch, oid?.0))).collect();
        // Where its branch is, or, without one, where the work tree stood when the file was noted.
        let tip = |file: &Written| tips.get(&file.branch).unwrap_or(&file.base).clone();
        let commits: HashSet<String> = files.iter().map(tip).filter(|tip| !tip.is_empty()).collect();
        let asked = commits.iter().map(|commit| format!("{commit}\n")).collect::<String>().into_bytes();
        let times = self.git(repo, &["log", "--no-walk", "--ignore-missing", "--format=%H %ct", "--stdin"], Some(asked)).await?;
        let times = String::from_utf8_lossy(&times).into_owned();
        let times: HashMap<&str, i64> = times.lines().filter_map(|line| line.split_once(' ')).filter_map(|(oid, at)| Some((oid, at.parse().ok()?))).collect();
        let mut merged: HashMap<String, bool> = HashMap::new();
        let mut states: BTreeMap<String, Vec<Written>> = BTreeMap::new();
        for file in files {
            let tip = tip(&file);
            // With no commit on it since, nobody has said yet whether the lines stay.
            if times.get(tip.as_str()).is_none_or(|committed| *committed < file.at / 1000) {
                continue;
            }
            if let Some(head) = &head
                && !merged.contains_key(&tip)
            {
                let common = if tip == *head { None } else { self.git(repo, &["merge-base", &tip, head], None).await };
                merged.insert(tip.clone(), tip == *head || common.is_some_and(|common| String::from_utf8_lossy(&common).trim() == tip));
            }
            // What went into HEAD goes on there. A branch that is gone otherwise took its lines with it, whatever HEAD has.
            let state = match &head {
                Some(head) if merged[&tip] => head.clone(),
                _ if tips.contains_key(&file.branch) => tip,
                _ => continue,
            };
            states.entry(state).or_default().push(file);
        }
        let (mut standing, mut left) = (Vec::new(), Some(self.max_blobs));
        for (state, files) in states {
            standing.extend(self.standing_at(repo, &state, files, &mut left).await.unwrap_or_default());
            // Over the limit it is left out whole.
            left?;
        }
        Some(standing)
    }

    async fn standing_at(&self, repo: &Path, state: &str, files: Vec<Written>, left: &mut Option<u64>) -> Option<Vec<Standing>> {
        let mut blobs = self.blobs(repo, state, files.iter().map(|file| file.path.clone()).collect(), left).await?;
        let mut renames: HashMap<&str, Option<Vec<(String, String)>>> = HashMap::new();
        let mut moved: HashMap<(&str, &str), Option<String>> = HashMap::new();
        for file in files.iter().filter(|file| !blobs.contains_key(&file.path)) {
            if !renames.contains_key(file.base.as_str()) {
                renames.insert(&file.base, self.renames(repo, &file.base, state).await);
            }
            let follow = |path: String, (old, new): &(String, String)| if *old == path { new.clone() } else { path };
            let now = renames[file.base.as_str()].as_ref().map(|renames| renames.iter().fold(file.path.clone(), follow));
            moved.insert((&file.base, &file.path), now);
        }
        blobs.extend(self.blobs(repo, state, moved.values().flatten().cloned().collect(), left).await?);
        let standing = files.iter().filter_map(|file| {
            let path = match moved.get(&(file.base.as_str(), file.path.as_str())) {
                Some(moved) => moved.as_ref()?,
                None => &file.path,
            };
            let written = unpacked(&file.lines);
            let kept = blobs.get(path).map_or(0, |lines| written.iter().filter(|line| lines.contains(*line)).count());
            Some(Standing { turn: file.turn.clone(), path: file.path.clone(), written: written.len() as u32, kept: kept as u32 })
        });
        Some(standing.collect())
    }

    /// The renames from `base` to `state`, in their order; `None` when the way between them is not known any more.
    async fn renames(&self, repo: &Path, base: &str, state: &str) -> Option<Vec<(String, String)>> {
        let way = if base.is_empty() { state.to_owned() } else { format!("{base}..{state}") };
        let names = self.git(repo, &["log", "-z", "--reverse", "-M", "--format=", "--name-status", "--diff-filter=R", &way], None).await?;
        let names = String::from_utf8_lossy(&names).into_owned();
        let mut names = names.split('\0').map(|name| name.trim_start_matches('\n')).filter(|name| !name.is_empty());
        let mut renames = Vec::new();
        while let (Some(_), Some(old), Some(new)) = (names.next(), names.next(), names.next()) {
            renames.push((old.to_owned(), new.to_owned()));
        }
        Some(renames)
    }

    /// The lines of each of `paths` that `state` has. `left` is what the repository may still take; `None` once it would take more.
    async fn blobs(&self, repo: &Path, state: &str, paths: HashSet<String>, left: &mut Option<u64>) -> Option<HashMap<String, HashSet<Line>>> {
        if paths.is_empty() {
            return Some(HashMap::new());
        }
        let paths: Vec<String> = paths.into_iter().collect();
        let input = paths.iter().map(|path| format!("{state}:{path}\n")).collect::<String>().into_bytes();
        let room = (*left)?;
        let out = match self.git_within(repo, &["cat-file", "--batch"], Some(input), room).await {
            Err(ScmFailure::OutputTooLarge { .. }) => {
                *left = None;
                return None;
            }
            out => out.ok().flatten()?,
        };
        *left = Some(room.saturating_sub(out.len() as u64));
        let read = move || {
            let (mut out, mut blobs) = (out.as_slice(), HashMap::new());
            for path in paths {
                let end = out.iter().position(|byte| *byte == b'\n')?;
                let (head, rest) = (String::from_utf8_lossy(&out[..end]).into_owned(), &out[end + 1..]);
                out = rest;
                // `<oid> <type> <size>`, or `<what was asked> missing`.
                let mut fields = head.rsplitn(3, ' ');
                let Some(size) = fields.next().and_then(|size| size.parse::<usize>().ok()) else { continue };
                if fields.next() == Some("blob") {
                    blobs.insert(path, String::from_utf8_lossy(rest.get(..size)?).lines().filter_map(hash).collect());
                }
                out = rest.get(size + 1..)?;
            }
            Some(blobs)
        };
        self.on_lane(read).await?
    }
}
