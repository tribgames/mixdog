//! The code agents wrote and what still stands of it a week later. What was written is read from the change records of the
//! turns (`mixdog-core-review`), which hold the patches of the agents' own file tools and nothing a shell command or the person
//! changed; what stands, from the blobs of those files at the committed state. Of a line only a short hash is kept.
//!
//! All of it runs at quiet moments. A project's files are never read, and a repository on a network drive is left alone.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_review::turn_review::LaneDisk;
use mixdog_core_review::turn_review::Store;
use mixdog_ledger::share::Written;
use mixdog_rt::LaneTokens;
use mixdog_rt::MaintenanceIo;
use mixdog_scm::exec::Exec;
use mixdog_scm::git::Git;
use mixdog_scm::git::RunOptions;
use mixdog_scm::repo;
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
/// The blobs of one repository; one with more is not measured.
const MAX_BLOBS: u64 = 64 * 1024 * 1024;

pub struct Code {
    records: Arc<dyn Fn() -> Store + Send + Sync>,
    git: Git,
    lane: MaintenanceIo,
}

/// How many of the lines written into a file still stand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Standing {
    pub turn: String,
    pub path: String,
    pub written: u32,
    pub kept: u32,
}

/// What a turn changed in a work tree.
pub struct Change {
    /// The turn had its first request of the open days, and its last one before this change was recorded.
    since: i64,
    last: i64,
    turn: String,
    record: serde_json::Map<String, Value>,
}

/// Where a work tree is of, and what was checked out in it.
struct Checkout {
    top: PathBuf,
    common: String,
    branch: String,
    base: String,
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
        let Some(Component::Prefix(prefix)) = path.components().next() else { return false };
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

/// `path` without the steps up a linked work tree's Git folder names its common one by.
fn plain(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                plain.pop();
            }
            Component::CurDir => {}
            part => plain.push(part),
        }
    }
    plain
}

#[allow(clippy::disallowed_methods, reason = "one small file, in a job of the maintenance lane")]
fn checkout(root: &Path) -> Option<Checkout> {
    let identity = repo::discover(root).ok()?;
    let head = std::fs::read_to_string(identity.git_dir.join("HEAD")).ok()?;
    Some(Checkout {
        top: identity.work_tree.clone()?,
        common: plain(&identity.common_dir).to_str()?.to_owned(),
        branch: head.trim().strip_prefix("ref: refs/heads/").unwrap_or_default().to_owned(),
        base: repo::head_oid(&identity).ok()?.map(|oid| oid.0).unwrap_or_default(),
    })
}

/// The path of a record below the top of its work tree.
fn below(top: &Path, root: &Path, path: &str) -> Option<String> {
    let path = plain(&root.join(path));
    let below = path.strip_prefix(plain(top)).ok()?.to_str()?.replace('\\', "/");
    (!below.is_empty() && !below.contains('\n')).then_some(below)
}

impl Code {
    /// `data` holds the change records of the turns.
    pub fn new(processes: Arc<dyn ProcessManager>, tokens: LaneTokens, data: &Path) -> Self {
        let lane = tokens.maintenance_io;
        let data = data.to_owned();
        // One of its own each time: it keeps an index of what it has read in memory.
        let records = Arc::new(move || Store::new(Arc::new(LaneDisk::new(tokens)), &data));
        Self { records, git: Git::new(Arc::new(Exec::new(processes)), lane), lane }
    }

    async fn on_lane<T: Send + 'static>(&self, job: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        repo::admit(self.lane, &CancellationToken::new(), job).ok()?.await.ok()
    }

    async fn git(&self, folder: &Path, args: &[&str], input: Option<Vec<u8>>) -> Option<Vec<u8>> {
        // A blob a partial clone lacks is not fetched for this.
        let extra_env = vec![("GIT_NO_LAZY_FETCH".to_owned(), "1".to_owned())];
        let options = RunOptions { input, extra_env, max_output: Some(MAX_BLOBS), ..RunOptions::read() };
        let output = self.git.outcome(&CancellationToken::new(), folder, args, &options).await.ok()?;
        // `check-ignore` and `merge-base --is-ancestor` say "none" and "no" with 1.
        matches!(output.code, Some(0 | 1))
            .then_some(output)
            .filter(|output| output.success() || output.stderr.is_empty())
            .map(|output| if output.success() { output.stdout } else { Vec::new() })
    }

    /// What `turns` (when a request of it was counted, its session, the turn) changed in the time between `from` and `to`.
    pub async fn changes(&self, turns: &[(i64, String, String)], (from, to): (i64, i64)) -> Vec<Change> {
        let mut sessions: BTreeMap<&str, Vec<(i64, &str)>> = BTreeMap::new();
        for (ts, session, turn) in turns {
            sessions.entry(session).or_default().push((*ts, turn));
        }
        let records = (self.records)();
        let mut changes = Vec::new();
        for (session, turns) in sessions {
            for record in records.load_turn_change_records_since(session, from as f64).await {
                let at = record.get("createdAt").and_then(Value::as_f64).unwrap_or_default() as i64;
                // A turn's record is made when the turn ends, after its last request.
                if at < to
                    && let Some((last, turn)) = turns.iter().rev().find(|(ts, _)| *ts <= at)
                {
                    let since = turns.iter().find(|(_, one)| one == turn).map_or(*last, |(ts, _)| *ts);
                    changes.push((at, Change { since, last: *last, turn: (*turn).to_owned(), record }));
                }
            }
        }
        // Whoever wrote a line first has it: an agent before the one that called it.
        changes.sort_by_key(|(at, _)| *at);
        changes.into_iter().map(|(_, change)| change).collect()
    }

    /// The lines of `changes`, by the day (`day_of`) of the turn's last request. A line `known` to be somebody's stays theirs.
    pub async fn written(&self, changes: Vec<Change>, known: Vec<(i64, Written)>, day_of: impl Fn(i64) -> i64) -> Vec<(i64, Written)> {
        let mut a_day: HashMap<i64, usize> = HashMap::new();
        let mut somebodys: HashMap<(String, String), HashSet<Line>> = HashMap::new();
        for (day, file) in known {
            let lines = unpacked(&file.lines);
            *a_day.entry(day).or_default() += lines.len();
            somebodys.entry((file.repo, file.path)).or_default().extend(lines);
        }
        let mut checkouts: HashMap<PathBuf, Option<Checkout>> = HashMap::new();
        let mut files = Vec::new();
        for Change { since, last, turn, record } in changes {
            let day = day_of(last);
            let text = |key: &str| record.get(key).and_then(Value::as_str).unwrap_or_default();
            let root = PathBuf::from(text("root"));
            if !on_this_pc(&root) {
                continue;
            }
            if !checkouts.contains_key(&root) {
                let folder = root.clone();
                checkouts.insert(root.clone(), self.on_lane(move || checkout(&folder)).await.flatten());
            }
            let Some(Some(tree)) = checkouts.get(&root) else { continue };
            for file in record.get("files").and_then(Value::as_array).into_iter().flatten() {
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
                let (repo, branch, base) = (tree.common.clone(), tree.branch.clone(), tree.base.clone());
                files.push((root.clone(), day, Written { turn: turn.clone(), at: since, repo, branch, base, path, lines: packed(&lines) }));
            }
        }
        self.without_ignored(files, &checkouts).await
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
        let mut names = vec!["HEAD".to_owned()];
        names.extend(files.iter().map(|file| file.branch.clone()).filter(|branch| !branch.is_empty()).collect::<HashSet<_>>());
        let refs: Vec<String> =
            names.iter().map(|name| if name == "HEAD" { "HEAD^{commit}".to_owned() } else { format!("refs/heads/{name}^{{commit}}") }).collect();
        let folder = repo.to_path_buf();
        let tips = self
            .on_lane(move || repo::resolve_refs(&repo::RepoIdentity { work_tree: None, git_dir: folder.clone(), common_dir: folder }, &refs).ok())
            .await??;
        let tips: HashMap<String, String> = names.into_iter().zip(tips).filter_map(|(name, oid)| Some((name, oid?.0))).collect();
        let head = tips.get("HEAD").cloned();
        // The branch it was written on, or what that was merged into.
        let mut states: BTreeMap<String, Vec<Written>> = BTreeMap::new();
        let mut merged: HashMap<String, bool> = HashMap::new();
        let mut gone = Vec::new();
        for file in files {
            match (tips.get(&file.branch), &head) {
                (Some(tip), Some(head)) if tip != head => {
                    if !merged.contains_key(tip) {
                        let options = RunOptions::read();
                        let answer = self.git.outcome(&CancellationToken::new(), repo, &["merge-base", "--is-ancestor", tip, head], &options).await;
                        merged.insert(tip.clone(), answer.is_ok_and(|answer| answer.success()));
                    }
                    let state = if merged[tip] { head } else { tip };
                    states.entry(state.clone()).or_default().push(file);
                }
                (Some(tip), _) => states.entry(tip.clone()).or_default().push(file),
                (None, Some(_)) => gone.push(file),
                (None, None) => {}
            }
        }
        // Without its branch, only the files HEAD has a commit of since can have been merged; the others went with it.
        if let Some((since, head)) = gone.iter().map(|file| file.at).min().zip(head) {
            let since = format!("--since=@{}", since / 1000);
            let touched = self.git(repo, &["log", "-z", "--format=", "--name-only", &since, &head], None).await?;
            let touched = String::from_utf8_lossy(&touched).into_owned();
            let touched: HashSet<&str> = touched.split('\0').map(str::trim).collect();
            gone.retain(|file| touched.contains(file.path.as_str()));
            states.entry(head).or_default().extend(gone);
        }
        let mut standing = Vec::new();
        for (state, files) in states {
            standing.extend(self.standing_at(repo, &state, files).await.unwrap_or_default());
        }
        Some(standing)
    }

    async fn standing_at(&self, repo: &Path, state: &str, mut files: Vec<Written>) -> Option<Vec<Standing>> {
        let committed = self.git(repo, &["log", "-1", "--format=%ct", state], None).await?;
        let committed: i64 = String::from_utf8_lossy(&committed).trim().parse().ok()?;
        // With no commit since, nobody has said yet whether the lines stay.
        files.retain(|file| committed >= file.at / 1000);
        let mut blobs = self.blobs(repo, state, files.iter().map(|file| file.path.clone()).collect()).await?;
        let missing: Vec<&Written> = files.iter().filter(|file| !blobs.contains_key(&file.path)).collect();
        let mut renamed: HashMap<(String, String), String> = HashMap::new();
        for base in missing.iter().map(|file| file.base.as_str()).filter(|base| !base.is_empty()).collect::<HashSet<_>>() {
            let Some(names) = self.git(repo, &["diff", "-z", "-M", "--name-status", "--diff-filter=R", base, state], None).await else { continue };
            let names = String::from_utf8_lossy(&names).into_owned();
            let names: Vec<&str> = names.split('\0').collect();
            renamed.extend(names.as_chunks::<3>().0.iter().map(|[_, old, new]| ((base.to_owned(), (*old).to_owned()), (*new).to_owned())));
        }
        if !renamed.is_empty() {
            let new: HashSet<String> = missing.iter().filter_map(|file| renamed.get(&(file.base.clone(), file.path.clone())).cloned()).collect();
            blobs.extend(self.blobs(repo, state, new).await?);
        }
        let lines_of = |file: &Written| blobs.get(&file.path).or_else(|| blobs.get(renamed.get(&(file.base.clone(), file.path.clone()))?));
        let standing = files.iter().map(|file| {
            let written = unpacked(&file.lines);
            let kept = lines_of(file).map_or(0, |lines| written.iter().filter(|line| lines.contains(*line)).count());
            Standing { turn: file.turn.clone(), path: file.path.clone(), written: written.len() as u32, kept: kept as u32 }
        });
        Some(standing.collect())
    }

    /// The lines of each of `paths` that `state` has.
    async fn blobs(&self, repo: &Path, state: &str, paths: HashSet<String>) -> Option<HashMap<String, HashSet<Line>>> {
        if paths.is_empty() {
            return Some(HashMap::new());
        }
        let paths: Vec<String> = paths.into_iter().collect();
        let input = paths.iter().map(|path| format!("{state}:{path}\n")).collect::<String>().into_bytes();
        let out = self.git(repo, &["cat-file", "--batch"], Some(input)).await?;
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
