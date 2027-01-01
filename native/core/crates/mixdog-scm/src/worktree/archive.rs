//! How the cleanup takes a checkout with uncommitted changes or unmerged commits from a conversation that is kept: all of it is
//! saved in a commit at a ref of its own, written once into a private checkout and compared file by file, and only then does the
//! folder go. What git would not bring back exactly as it was keeps the checkout.
//!
//! The order is what makes a stop at any point harmless. The journal (`archived.json`) is written before the folder moves; the
//! folder first moves beside its place, under a name no sweep knows, and is read again there, where nobody finds it by its path; once
//! that holds the worktree is retired, and only what was retired is deleted. Until then a stop leaves the folder at its place or
//! beside it, and whoever comes next puts it back ([`Worktrees::settle_archiving`]). The files of a retired one
//! that is not deleted at once are compared again before it is; where they differ it is set apart in the trash, under a name no sweep
//! takes, and the archive ends as if it had been deleted.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use std::collections::BTreeMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;

use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;
use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;
use crate::git::RunOptions;
use crate::git::nul_records;
use crate::repo::hex;
use crate::repo::on_lane;
use crate::worktree::carry;
use crate::worktree::carry::Snap;
use crate::worktree::errors;
use crate::worktree::housekeeping;
use crate::worktree::housekeeping::repo_cwd;
use crate::worktree::idle::Survey;
use crate::worktree::idle::writer_inside;
use crate::worktree::include;
use crate::worktree::manager::Worktrees;
use crate::worktree::names;
use crate::worktree::no_index_refresh;
use crate::worktree::ownership::Lease;
use crate::worktree::path_lock::PathLock;
use crate::worktree::reconcile::describe;
use crate::worktree::registry::ARCHIVING;
use crate::worktree::registry::Archive;
use crate::worktree::registry::Left;
use crate::worktree::registry::Phase;
use crate::worktree::registry::Retired;
use crate::worktree::registry::STORE_DIR;
use crate::worktree::registry::Saved;
use crate::worktree::registry::WorktreeRecord;
use crate::worktree::removal::Auto;
use crate::worktree::removal::AutoOptions;
use crate::worktree::removal::Deletion;
use crate::worktree::removal::FULL_STATUS;
use crate::worktree::removal::Idle;
use crate::worktree::removal::JUDGED;
use crate::worktree::removal::KeepReason;
use crate::worktree::removal::Kept;
use crate::worktree::removal::Local;
use crate::worktree::removal::MIXDOG_LOCK_PREFIX;
use crate::worktree::removal::ignored_keep;
use crate::worktree::removal::kept;
use crate::worktree::removal::lock_reason_is_ours;
use crate::worktree::removal::split_status;
use crate::worktree::restore::new_attempt;
use crate::worktree::trash;

/// Where the saved states are: `<this><worktree id>/<token>`.
pub const ARCHIVE_REFS: &str = "refs/mixdog/archives/";

/// One file or link of a checkout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Seen {
    /// Its kind, whether it can be run and its bytes, or where it leads; empty where it was not read.
    what: String,
    mode: u32,
    bytes: u64,
    /// What tells a write without reading it.
    stamp: String,
}

pub(crate) type Look = BTreeMap<String, Seen>;

fn nanos(at: std::io::Result<std::time::SystemTime>) -> u128 {
    at.ok().and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |at| at.as_nanos())
}

fn mode_and_stamp(meta: &std::fs::Metadata) -> (u32, String) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (meta.mode() & 0o7777, format!("{} {} {}.{}", nanos(meta.modified()), meta.ino(), meta.ctime(), meta.ctime_nsec()))
    }
    #[cfg(not(unix))]
    {
        (u32::from(meta.permissions().readonly()), format!("{} {}", nanos(meta.modified()), nanos(meta.created())))
    }
}

/// How many names the file has.
fn names_of(file: &std::fs::File) -> std::io::Result<u64> {
    #[cfg(unix)]
    {
        Ok(std::os::unix::fs::MetadataExt::nlink(&file.metadata()?))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION;
        use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle;
        let mut told = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the handle is the open file's and the struct is filled by the call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut told) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(u64::from(told.nNumberOfLinks))
    }
}

/// What stands for the bytes of a file. `None`: it has another name, which git would not give back.
fn digest_of(path: &Path) -> std::io::Result<Option<String>> {
    use std::io::Read;
    let (mut file, mut hash, mut part) = (std::fs::File::open(path)?, Sha256::new(), vec![0u8; 64 * 1024]);
    if names_of(&file)? > 1 {
        return Ok(None);
    }
    loop {
        mixdog_rt::job_progress();
        match file.read(&mut part)? {
            0 => return Ok(Some(hex(&hash.finalize()))),
            read => hash.update(&part[..read]),
        }
    }
}

/// Every file and link below `root` but its `.git` and what is in `skipped`, with its bytes when it is `read`. An error where git
/// could not keep one: a name it cannot tell, a repository, a device, a second name of a file, what is mounted from elsewhere.
pub(crate) fn look(root: &Path, skipped: &HashSet<String>, read: bool) -> Result<Look, ScmFailure> {
    // The verbatim form reaches the names the plain one cannot.
    let root = std::fs::canonicalize(root)?;
    let mounts = trash::Mounts::below(&root).ok_or_else(|| ScmFailure::git(format!("{} cannot be looked at.", root.display())))?;
    let (mut found, mut due) = (Look::new(), vec![(root, String::new())]);
    while let Some((folder, rel)) = due.pop() {
        for entry in std::fs::read_dir(&folder)? {
            mixdog_rt::job_progress();
            let (path, name) = entry.map(|entry| (entry.path(), entry.file_name()))?;
            let strange = |why: &str| ScmFailure::git(format!("{}: {why}", path.display()));
            let name = name.to_str().filter(|name| !name.contains('\u{fffd}')).ok_or_else(|| strange("its name cannot be told"))?;
            if name.eq_ignore_ascii_case(".git") {
                if rel.is_empty() {
                    continue;
                }
                return Err(strange("a repository of its own"));
            }
            let rel = if rel.is_empty() { name.to_owned() } else { format!("{rel}/{name}") };
            let meta = std::fs::symlink_metadata(&path)?;
            if !meta.file_type().is_symlink() && (include::is_junction(&meta) || mounts.holds(&path, &meta)) {
                return Err(strange("mounted from elsewhere"));
            }
            if skipped.contains(&rel) {
                continue;
            }
            let (mode, stamp) = mode_and_stamp(&meta);
            let seen = if meta.file_type().is_symlink() {
                let target = std::fs::read_link(&path)?;
                let target = target.to_str().ok_or_else(|| strange("where it leads cannot be told"))?;
                Seen { what: format!("link {} {target}", include::link_kind(&path)), mode: 0, bytes: 0, stamp }
            } else if meta.is_dir() {
                due.push((path, rel));
                continue;
            } else if meta.is_file() {
                let runs = if cfg!(unix) && mode & 0o100 != 0 { "program" } else { "file" };
                let what = if read {
                    let bytes = digest_of(&path)?.ok_or_else(|| strange("a file with another name"))?;
                    format!("{runs} {bytes}")
                } else {
                    String::new()
                };
                Seen { what, mode, bytes: meta.len(), stamp: format!("{} {stamp}", meta.len()) }
            } else {
                return Err(strange("neither a file nor a folder nor a link"));
            };
            found.insert(rel, seen);
        }
    }
    Ok(found)
}

/// Whether both hold the same files with the same bytes.
fn same_files(one: &Look, other: &Look) -> bool {
    one.len() == other.len()
        && one.iter().zip(other).all(|((a, one), (b, other))| a == b && !one.what.is_empty() && one.what == other.what && one.mode == other.mode)
}

/// Whether nothing was written between the two looks at one folder, as far as the files' times tell.
fn same_stamps(one: &Look, other: &Look) -> bool {
    one.len() == other.len() && one.iter().zip(other).all(|((a, one), (b, other))| a == b && one.stamp == other.stamp && one.mode == other.mode)
}

/// All git keeps of a checkout in `admin`, its folder of the repository, but what Mixdog and git's file watcher write there themselves.
fn look_at_registration(admin: &Path) -> Result<Look, ScmFailure> {
    let mut skipped = HashSet::from(["locked".to_owned(), "gitdir".to_owned()]);
    for entry in std::fs::read_dir(admin)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if name.starts_with("fsmonitor--daemon") {
            skipped.insert(name);
        }
    }
    look(admin, &skipped, true)
}

/// Stands for the names, kinds and bytes of `files`.
pub(crate) fn fingerprint(files: &Look) -> String {
    let mut hash = Sha256::new();
    for (rel, seen) in files {
        hash.update(format!("{rel}\0{}\0", seen.what));
    }
    hex(&hash.finalize())
}

/// [`fingerprint`] with the modes.
fn exact_fingerprint(files: &Look) -> String {
    let mut hash = Sha256::new();
    for (rel, seen) in files {
        hash.update(format!("{rel}\0{}\0{:o}\0", seen.what, seen.mode));
    }
    hex(&hash.finalize())
}

/// Whether something is at `path`; an error where that cannot be told.
fn stands(mark: &Path, path: &Path) -> Result<bool, ScmFailure> {
    if std::fs::symlink_metadata(path).is_ok() {
        return Ok(true);
    }
    if housekeeping::is_gone_from(mark, path) { Ok(false) } else { Err(ScmFailure::git(format!("{} cannot be looked at.", path.display()))) }
}

/// A checkout git can keep all of, as one look found it.
#[derive(Debug, PartialEq)]
pub(crate) struct Fit {
    branch: String,
    head: String,
    /// The session's identity file, which is made anew.
    identity: Option<String>,
    /// Untracked include items that are as they were put there: made again with the checkout.
    includes: Vec<String>,
    /// All that is not saved: these and what git ignores.
    skipped: HashSet<String>,
    rested: Option<Survey>,
}

/// What was saved of a checkout, and the files it was compared with.
struct Copy {
    saved: Saved,
    snap: Snap,
    files: Look,
    /// Git's folder of the checkout, which holds its index, and what was in it before anything was saved.
    admin: PathBuf,
    registration: Look,
}

/// Why git's registration of a checkout is locked while its folder is moved: none of Mixdog's own, so every version, this one's other
/// cores and git itself leave alone what it is of.
const MOVING_LOCK: &str = "archiving, Mixdog ";

/// Writes `reason` as the lock of the registration at `admin`, whole or not at all.
fn lock_registration(admin: &Path, reason: &str) -> std::io::Result<()> {
    let written = admin.join("locked.mixdog");
    std::fs::write(&written, reason)?;
    std::fs::rename(written, admin.join("locked"))
}

impl Worktrees {
    /// What happens at a step of an archive, for the tests: a write of somebody else's, or the end of the process.
    #[cfg(test)]
    fn reached(&self, step: &str) {
        let act = self.steps.lock().unwrap().clone();
        if let Some(act) = act {
            act(step);
        }
    }

    #[cfg(not(test))]
    fn reached(&self, _: &str) {}

    /// Where the folder of `record` lies in the data folder, and where the archive `token` puts it meanwhile.
    fn places(&self, record: &WorktreeRecord, token: &str) -> (PathBuf, PathBuf) {
        let folder = names::managed_path(self.data_dir(), Path::new(&record.repo_common_dir), &record.id);
        let aside = folder.with_file_name(format!(".{token}"));
        (folder, aside)
    }

    async fn looked_at(&self, root: &Path, skipped: &HashSet<String>, read: bool, cancel: &CancellationToken) -> Result<Look, ScmFailure> {
        let (root, skipped) = (root.to_path_buf(), skipped.clone());
        on_lane(self.scm().lane, cancel, move || look(&root, &skipped, read)).await?
    }

    /// Whether git can keep all of the checkout `record`, whose files `local` are, and what stays if not. Nothing in it may have been
    /// used after `before`, where that is asked. With it the last use its files show.
    pub(crate) async fn archivable(
        &self,
        record: &WorktreeRecord,
        local: &Local,
        before: Option<i64>,
        cancel: &CancellationToken,
    ) -> Result<(i64, Result<Fit, Kept>), ScmFailure> {
        let mut used = 0;
        match self.fit(record, local, before, &mut used, cancel).await {
            Err(error) if error.is_unanswered() => Err(error),
            Err(error) => {
                tracing::debug!(id = %record.id, "worktree archive: {error}");
                Ok((used, Err(kept(KeepReason::Unreadable))))
            }
            Ok(fit) => Ok((used, fit)),
        }
    }

    async fn fit(
        &self,
        record: &WorktreeRecord,
        local: &Local,
        before: Option<i64>,
        used: &mut i64,
        cancel: &CancellationToken,
    ) -> Result<Result<Fit, Kept>, ScmFailure> {
        let (path, git) = (PathBuf::from(&record.path), &self.scm().git);
        let quiet = no_index_refresh();
        if !local.only_here.is_empty() {
            return Ok(Err(ignored_keep(&local.only_here)));
        }
        if !self.modified_include_copies(record, cancel).await?.is_empty() {
            return Ok(Err(kept(KeepReason::Dirty)));
        }
        let named = git.outcome(cancel, &path, &["symbolic-ref", "--quiet", "HEAD"], &quiet).await?;
        let name = named.stdout_text();
        let its_own = |branch: &&str| named.success() && Some(*branch) == record.branch.as_deref() && Some(*branch) != record.merge_target.as_deref();
        let Some(branch) = name.trim().strip_prefix("refs/heads/").filter(its_own) else { return Ok(Err(kept(KeepReason::Unmerged))) };
        let Some(head) = self.branch_commit(&path, branch, cancel).await? else { return Ok(Err(kept(KeepReason::Unmerged))) };
        let settings = self.scm().open(&path, cancel).await?.identity.git_dir.join("config.worktree");
        if on_lane(self.scm().lane, cancel, move || std::fs::metadata(settings).is_ok_and(|meta| meta.len() > 0)).await? {
            return Ok(Err(kept(KeepReason::WorktreeConfig)));
        }
        let index = git.text(cancel, &path, &["ls-files", "-s", "-z"], &quiet).await?;
        let tree = git.text(cancel, &path, &["ls-tree", "-r", "-z", "--full-tree", &head], &quiet).await?;
        if nul_records(&index).chain(nul_records(&tree)).any(|row| row.starts_with("160000 ")) {
            return Ok(Err(kept(KeepReason::Dirty)));
        }
        let subdir = record.extra.get("projectSubdir").and_then(Value::as_str).unwrap_or_default();
        let checkout = match self.check_carryable_with_limits(&path, subdir, carry::UNTRACKED_MAX_FILES, carry::UNTRACKED_MAX_BYTES, cancel).await {
            Err(ScmFailure::Coded { .. }) => return Ok(Err(kept(KeepReason::Dirty))),
            checked => checked?,
        };
        let mut all: Vec<String> = nul_records(&index).filter_map(|row| row.split_once('\t')).map(|(_, rel)| rel.to_owned()).collect();
        all.extend(checkout.untracked.iter().cloned());
        if all.iter().any(|rel| rel.contains('\u{fffd}')) || !self.filtered_paths(&path, &all, cancel).await?.is_empty() {
            return Ok(Err(kept(KeepReason::Dirty)));
        }
        let roots = self.intact_include_roots(record, cancel).await?;
        let includes: Vec<String> = checkout.untracked.iter().filter(|rel| include::covered_by_includes(&roots, rel)).cloned().collect();
        let (_, ignored) = split_status(&git.text(cancel, &path, &FULL_STATUS, &quiet).await?);
        let ignored = ignored.iter().map(|rel| rel.trim_end_matches('/').to_owned());
        let skipped = ignored.chain(includes.iter().cloned()).chain(checkout.identity.clone()).collect();
        // Last: one that was only used lately is told from one that can never go.
        let mut rested = None;
        if let Some(before) = before {
            let found = self.survey_checkout(record, before, cancel).await?;
            *used = found.newest;
            if found.newest > before {
                return Ok(Err(kept(KeepReason::Active)));
            }
            if found.nested.is_some() || found.unreadable.is_some() {
                return Ok(Err(kept(KeepReason::Unreadable)));
            }
            rested = Some(found);
        }
        Ok(Ok(Fit { branch: branch.to_owned(), head, identity: checkout.identity, includes, skipped, rested }))
    }

    async fn snapshot_fit(&self, path: &Path, fit: &Fit, cancel: &CancellationToken) -> Result<Snap, ScmFailure> {
        let includes: Vec<&str> = fit.includes.iter().map(String::as_str).collect();
        self.checkout_snapshot_with_hints(path, fit.identity.as_deref(), &includes, None, None, cancel).await
    }

    /// Saves the whole state of the checkout and proves that git gives it back. `None`: it does not, and nothing is left of the try.
    async fn save(&self, record: &WorktreeRecord, fit: &Fit, counts: (u64, u64), cancel: &CancellationToken) -> Result<Option<Copy>, ScmFailure> {
        let path = PathBuf::from(&record.path);
        let (common, folder) = (PathBuf::from(&record.repo_common_dir), path.clone());
        let (admin, registration) = on_lane(self.scm().lane, cancel, move || {
            let admin = housekeeping::registration_of(&common, &folder).ok_or_else(|| ScmFailure::git("Git knows no such checkout, or several."))?;
            let found = look_at_registration(&admin)?;
            Ok::<_, ScmFailure>((admin, found))
        })
        .await??;
        let files = self.looked_at(&path, &fit.skipped, true, cancel).await?;
        let root = names::managed_root(self.data_dir(), Path::new(&record.repo_common_dir));
        self.assert_checkout_fits(&path, &fit.head, files.values().map(|file| file.bytes).sum(), &root, 0, true, cancel).await?;
        self.reached("looked at");
        let snap = self.snapshot_fit(&path, fit, cancel).await?;
        if snap.head != fit.head {
            return Ok(None);
        }
        let commit = self.state_commit(&path, &snap, &format!("saved from worktree {}", record.id), cancel).await?;
        let token = new_attempt('a');
        let reference = format!("{ARCHIVE_REFS}{}/{token}", record.id);
        let message = format!("mixdog: worktree {} archived", record.id);
        self.scm().git.run(cancel, &repo_cwd(record), &["-c", "core.fsync=all", "update-ref", "-m", &message, &reference, &commit, ""]).await?;
        let proven = self.prove(record, &reference, &commit, (&snap, &files), cancel).await;
        if !matches!(proven, Ok(true)) {
            self.drop_reference(record, &reference, &commit).await?;
            return proven.map(|_| None);
        }
        self.reached("proven");
        let saved = Saved { token, reference, commit, fingerprint: fingerprint(&files), dirty: counts.0, unmerged: counts.1 };
        Ok(Some(Copy { saved, snap, files, admin, registration }))
    }

    /// Whether the state saved at `reference`, written into a checkout of its own, is what was taken, to the byte.
    async fn prove(
        &self,
        record: &WorktreeRecord,
        reference: &str,
        commit: &str,
        (snap, files): (&Snap, &Look),
        cancel: &CancellationToken,
    ) -> Result<bool, ScmFailure> {
        self.make_durable(record, commit, &snap.head, cancel).await?;
        let store = self.data_dir().join(STORE_DIR);
        let root = names::managed_root(self.data_dir(), Path::new(&record.repo_common_dir));
        // In the trash: what a stop leaves of it is swept there.
        let private = trash::name_in_trash(&root, "p");
        let (base, place) = (store.clone(), private.clone());
        on_lane(self.scm().lane, cancel, move || mixdog_statefile::last_check(&mixdog_fsio::Unlaned, &base, &place, JUDGED)).await?.map_err(ScmFailure::git)?;
        let same = async {
            let kept = self.snap_at(&repo_cwd(record), reference, cancel).await?;
            let place = private.to_string_lossy();
            self.scm().git.run(cancel, &repo_cwd(record), &["worktree", "add", "--detach", "--no-checkout", &place, &kept.head]).await?;
            self.write_snapshot(&private, &kept, None, true, cancel).await?;
            if kept != *snap || self.checkout_snapshot(&private, None, cancel).await? != *snap {
                return Ok(false);
            }
            Ok(same_files(&self.looked_at(&private, &HashSet::new(), true, cancel).await?, files))
        }
        .await;
        let (mark, common) = (housekeeping::store_mark(self.data_dir()), PathBuf::from(&record.repo_common_dir));
        on_lane(self.scm().lane, &CancellationToken::new(), move || {
            let _ = trash::remove_tree(&store, &private, JUDGED);
            housekeeping::prune_registration(&mark, &common, &private, true);
        })
        .await?;
        same
    }

    /// Writes what `commit` has and `head` does not into a pack: unlike the single objects `git add` leaves, git has that on the disk
    /// before it answers.
    async fn make_durable(&self, record: &WorktreeRecord, commit: &str, head: &str, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let (git, cwd) = (&self.scm().git, repo_cwd(record));
        let packs = git.run(cancel, &cwd, &["rev-parse", "--path-format=absolute", "--git-path", "objects/pack"]).await?;
        let options = RunOptions { input: Some(format!("{commit}\n^{head}\n").into_bytes()), ..RunOptions::default() };
        let name = format!("{}/pack", packs.trim());
        git.text(cancel, &cwd, &["-c", "core.fsync=all", "pack-objects", "-q", "--revs", "--window=0", &name], &options).await.map(|_| ())
    }

    /// Deletes `reference` while it names `commit`.
    async fn drop_reference(&self, record: &WorktreeRecord, reference: &str, commit: &str) -> Result<(), ScmFailure> {
        let (git, cwd, decided) = (&self.scm().git, repo_cwd(record), CancellationToken::new());
        if git.succeeds(&decided, &cwd, &["rev-parse", "--verify", "--quiet", reference]).await? {
            git.run(&decided, &cwd, &["update-ref", "-d", reference, commit]).await?;
        }
        Ok(())
    }

    /// Takes the checkout `record`, which `why` kept from a plain removal, with all its work saved; as it was looked at with `token`
    /// and `lease`. The caller holds no lock.
    pub(crate) async fn archive(
        &self,
        record: &WorktreeRecord,
        (token, lease): (&str, Option<&Lease>),
        (options, idle): (&AutoOptions, &Idle),
        why: Kept,
        cancel: &CancellationToken,
    ) -> Result<Auto, ScmFailure> {
        let local = self.automatic_keep_paths(record, false, cancel).await?;
        let fit = match self.archivable(record, &local, Some(idle.before), cancel).await?.1 {
            Ok(fit) => fit,
            Err(keep) if keep.reason == KeepReason::Active => return Ok(Auto::Kept(keep)),
            Err(_) => return Ok(Auto::Kept(why)),
        };
        let folder = PathBuf::from(&record.path);
        if let Some(user) = on_lane(self.scm().lane, cancel, move || writer_inside(&folder)).await? {
            tracing::debug!(id = %record.id, "worktree archive: {user} may use it");
            return Ok(Auto::Kept(kept(KeepReason::InUse)));
        }
        let unmerged = self.unmerged_commits(record, Some(&fit.head), cancel).await?.len() as u64;
        let copy = match self.save(record, &fit, (local.dirty.len() as u64, unmerged), cancel).await {
            Err(error) if error.is_unanswered() => return Err(error),
            Ok(Some(copy)) => copy,
            other => {
                tracing::info!(id = %record.id, "worktree archive: git does not give it back as it is: {:?}", other.err());
                // Not tried again every hour while nothing changes in it.
                self.looked().keeps(record);
                return Ok(Auto::Kept(why));
            }
        };
        let taken = async {
            let opened = self.scm().open(&repo_cwd(record), cancel).await?;
            let _lock = opened.lock_repository().await?;
            let mut hold = match self.take_folder(record, lease, options, cancel).await? {
                Ok(hold) => hold,
                Err(verdict) => return Ok(Auto::Kept(verdict)),
            };
            let taken = self.archive_under_hold(record, (options, idle), token, (&fit, &copy), local.artefacts, cancel).await;
            self.release_folder(hold.grant.take()).await;
            taken
        }
        .await;
        if !matches!(taken, Ok(Auto::Removed(_))) {
            // Of a checkout that stands. While it may not, the journal names what was saved.
            let token = copy.saved.token.clone();
            let journaled = self.with_registry(&CancellationToken::new(), move |registry| registry.archives()).await;
            if journaled.is_ok_and(|archives| archives.iter().all(|archive| archive.saved.token != token)) {
                self.drop_reference(record, &copy.saved.reference, &copy.saved.commit).await?;
            }
        }
        taken
    }

    /// Whether the checkout is still what was saved, looked at again under its hold.
    async fn still_as_saved(
        &self,
        record: &WorktreeRecord,
        idle: &Idle,
        token: &str,
        (fit, copy): (&Fit, &Copy),
        cancel: &CancellationToken,
    ) -> Result<bool, ScmFailure> {
        if self.checkout_token(record, cancel).await? != token {
            return Ok(false);
        }
        let local = self.automatic_keep_paths(record, false, cancel).await?;
        let Ok(again) = self.archivable(record, &local, Some(idle.before), cancel).await?.1 else { return Ok(false) };
        let path = PathBuf::from(&record.path);
        let commit = self.scm().git.read(cancel, &repo_cwd(record), &["rev-parse", "--verify", &copy.saved.reference]).await?;
        Ok(again == *fit
            && commit.trim() == copy.saved.commit
            && self.snapshot_fit(&path, fit, cancel).await? == copy.snap
            && same_stamps(&self.looked_at(&path, &fit.skipped, false, cancel).await?, &copy.files))
    }

    async fn archive_under_hold(
        &self,
        record: &WorktreeRecord,
        (options, idle): (&AutoOptions, &Idle),
        token: &str,
        (fit, copy): (&Fit, &Copy),
        artefacts: Vec<String>,
        cancel: &CancellationToken,
    ) -> Result<Auto, ScmFailure> {
        match mixdog_rt::time::timeout(options.final_check_timeout, self.still_as_saved(record, idle, token, (fit, copy), cancel)).await {
            Ok(Ok(true)) => {}
            Ok(Ok(false)) => return Ok(Auto::Kept(kept(KeepReason::Changed))),
            Ok(Err(error)) if error.is_unanswered() => return Err(error),
            Err(_) | Ok(Err(_)) => return Ok(Auto::Kept(kept(KeepReason::Busy))),
        }
        self.assert_recovery_stores_clear(record, cancel).await?;
        self.assert_managed_path(record, cancel).await?;
        let registered = self.registration_for(record, cancel).await?;
        if registered.is_none_or(|row| row.locked.is_some_and(|reason| !lock_reason_is_ours(&reason))) {
            return Ok(Auto::Kept(kept(KeepReason::InUse)));
        }
        let mut decided = record.clone();
        decided.extra.insert("deleting".into(), json!({ "retire": self.retirement(record, &fit.branch, &fit.head, artefacts, cancel).await? }));
        let entry = Self::retired_entry(&decided).ok_or_else(|| ScmFailure::git("The worktree cannot be retired."))?;
        let left = Left {
            skipped: fit.skipped.iter().cloned().collect(),
            files: exact_fingerprint(&copy.files),
            bytes: fit.rested.as_ref().map_or(0, |rested| rested.bytes),
            before: idle.before,
        };
        let archive = Archive { phase: Phase::Moving, entry, saved: copy.saved.clone(), left: Some(left) };
        self.reached("decided");
        let (begun, checked) = (archive.clone(), record.clone());
        if !self.with_registry(cancel, move |registry| registry.begin_archive(begun, &checked)).await? {
            return Ok(Auto::Kept(kept(KeepReason::Changed)));
        }
        self.reached("journaled");
        // From here a stop of the pass no longer leaves it half done.
        let whole = CancellationToken::new();
        for (name, error) in self.run_root_cleanups(record, |cleanup| !cleanup.only_when_given_up()).await {
            tracing::warn!(id = %record.id, "worktree cleanup {name}: {error}");
        }
        if let Err(error) = self.stop_file_watcher(Path::new(&record.path), &whole).await {
            tracing::warn!(id = %record.id, "worktree archive: git's file watcher was not stopped: {error}");
        }
        let (folder, aside) = self.places(record, &copy.saved.token);
        let (store, from, to) = (self.data_dir().join(STORE_DIR), folder, aside.clone());
        let (admin, reason) = (copy.admin.clone(), format!("{MOVING_LOCK}{}", copy.saved.token));
        let moved = on_lane(self.scm().lane, &whole, move || {
            if let Some(user) = writer_inside(&from) {
                return Err(user);
            }
            lock_registration(&admin, &reason).map_err(|error| error.to_string())?;
            trash::move_within(&store, &from, &to, JUDGED)
        });
        if let Err(blocker) = moved.await? {
            tracing::info!(id = %record.id, "worktree archive: kept: {blocker}");
            self.put_back(&archive).await?;
            return Ok(Auto::Kept(kept(KeepReason::InUse)));
        }
        self.reached("moved");
        let sound = self.sound(record, &aside, idle, (fit, copy), &whole).await;
        if !matches!(sound, Ok(true)) {
            tracing::info!(id = %record.id, "worktree archive: something came into it as it was moved: {:?}", sound.err());
            self.put_back(&archive).await?;
            return Ok(Auto::Kept(kept(KeepReason::Changed)));
        }
        self.reached("verified");
        let token = copy.saved.token.clone();
        if let Err(error) = self.with_registry(&whole, move |registry| registry.commit_archive(&token)).await {
            self.put_back(&archive).await?;
            return Err(error);
        }
        self.reached("retired");
        if let Err(error) = self.finish_archive(&archive).await {
            tracing::warn!(id = %record.id, "worktree archive: the folder is deleted later: {error}");
        }
        Ok(Auto::Removed(Deletion { removed: true, ..Deletion::default() }))
    }

    /// Whether the folder moved to `aside` holds what was saved, byte for byte, nothing else, and nobody, and git what it had of it.
    /// Nobody can come into it any more once nobody is in it, so what was read first is only looked at again after that.
    async fn sound(
        &self,
        record: &WorktreeRecord,
        aside: &Path,
        idle: &Idle,
        (fit, copy): (&Fit, &Copy),
        cancel: &CancellationToken,
    ) -> Result<bool, ScmFailure> {
        let files = self.looked_at(aside, &fit.skipped, true, cancel).await?;
        if !same_files(&files, &copy.files) {
            return Ok(false);
        }
        self.reached("compared");
        let folder = aside.to_path_buf();
        if let Some(user) = on_lane(self.scm().lane, cancel, move || writer_inside(&folder)).await? {
            return Err(ScmFailure::git(format!("{user} uses it")));
        }
        let last = self.looked_at(aside, &fit.skipped, false, cancel).await?;
        // What came into an ignored folder is told by this alone.
        let found = self.survey_folder(aside.to_path_buf(), idle.before, cancel).await?;
        let rested = Survey { newest: 0, ..found.clone() };
        if !same_stamps(&last, &files)
            || found.newest > idle.before
            || fit.rested.as_ref().is_none_or(|before| rested != Survey { newest: 0, ..before.clone() })
            || self.branch_commit(&repo_cwd(record), &fit.branch, cancel).await?.as_deref() != Some(&fit.head)
        {
            return Ok(false);
        }
        let admin = copy.admin.clone();
        Ok(on_lane(self.scm().lane, cancel, move || look_at_registration(&admin)).await?? == copy.registration)
    }

    /// Puts the folder of an archive that is not retired back where it was, if it was moved, and with that it is none. The caller holds the
    /// repository's and the folder's locks.
    async fn put_back(&self, archive: &Archive) -> Result<(), ScmFailure> {
        let whole = CancellationToken::new();
        let record = &archive.entry.record;
        let (folder, aside) = self.places(record, &archive.saved.token);
        let (store, mark) = (self.data_dir().join(STORE_DIR), housekeeping::store_mark(self.data_dir()));
        let (common, path) = (PathBuf::from(&record.repo_common_dir), PathBuf::from(&record.path));
        let reason = format!("{MIXDOG_LOCK_PREFIX}{}", record.owner_session_id.as_deref().unwrap_or("undefined"));
        on_lane(self.scm().lane, &whole, move || {
            let admin = housekeeping::registration_of(&common, &path);
            if stands(&mark, &aside)? {
                if admin.is_none() {
                    // Without it the folder is no checkout, and its index is gone.
                    return Err(ScmFailure::git(format!("Git's registration of the worktree is gone. Its files are at {}.", aside.display())));
                }
                trash::move_within(&store, &aside, &folder, JUDGED).map_err(ScmFailure::git)?;
            } else if !stands(&mark, &folder)? {
                return Err(ScmFailure::git("Neither the worktree's folder nor what it was moved to is there."));
            }
            if let Some(admin) = admin
                && std::fs::read_to_string(admin.join("locked")).is_ok_and(|now| now.starts_with(MOVING_LOCK))
            {
                lock_registration(&admin, &reason)?;
            }
            Ok(())
        })
        .await??;
        let archive = archive.clone();
        self.with_registry(&whole, move |registry| registry.abort_archive(&archive)).await
    }

    /// Whether the files an archive that was not deleted at once left beside its place are still what was saved, as [`Self::sound`]
    /// compares them, or there are none. What cannot be compared is not.
    async fn left_as_saved(&self, archive: &Archive) -> Result<bool, ScmFailure> {
        let (whole, record) = (CancellationToken::new(), &archive.entry.record);
        let (_, aside) = self.places(record, &archive.saved.token);
        let (mark, folder) = (housekeeping::store_mark(self.data_dir()), aside.clone());
        if !on_lane(self.scm().lane, &whole, move || stands(&mark, &folder)).await?? {
            return Ok(true);
        }
        let Some(left) = &archive.left else { return Ok(false) };
        let same = async {
            let skipped: HashSet<String> = left.skipped.iter().cloned().collect();
            let files = self.looked_at(&aside, &skipped, true, &whole).await?;
            if exact_fingerprint(&files) != left.files {
                return Ok(false);
            }
            let folder = aside.clone();
            if let Some(user) = on_lane(self.scm().lane, &whole, move || writer_inside(&folder)).await? {
                return Err(ScmFailure::git(format!("{user} uses it")));
            }
            let last = self.looked_at(&aside, &skipped, false, &whole).await?;
            let found = self.survey_folder(aside.clone(), left.before, &whole).await?;
            Ok(same_stamps(&last, &files) && found.newest <= left.before && found == Survey { newest: found.newest, bytes: left.bytes, ..Survey::default() })
        };
        match same.await {
            Err(error) if !error.is_unanswered() => {
                tracing::info!(id = %record.id, "worktree archive: the folder left aside cannot be compared: {error}");
                Ok(false)
            }
            told => told,
        }
    }

    /// Where the folder of the archive `saved` is set apart.
    fn apart(&self, record: &WorktreeRecord, saved: &Saved) -> PathBuf {
        trash::name_apart(&names::managed_root(self.data_dir(), Path::new(&record.repo_common_dir)), &format!("{}-{}", record.id, saved.token))
    }

    /// Takes away what an archive that was not deleted at once left beside its place: deleted where it is still what was saved, set apart
    /// otherwise.
    async fn clear_left(&self, archive: &Archive) -> Result<(), ScmFailure> {
        if self.left_as_saved(archive).await? {
            return self.trash_aside(archive).await;
        }
        let record = &archive.entry.record;
        let ((_, aside), apart) = (self.places(record, &archive.saved.token), self.apart(record, &archive.saved));
        let (store, from, to) = (self.data_dir().join(STORE_DIR), aside.clone(), apart.clone());
        let moved = on_lane(self.scm().lane, &CancellationToken::new(), move || trash::move_within(&store, &from, &to, JUDGED)).await?;
        let Err(blocker) = moved else {
            tracing::warn!(id = %record.id, "worktree archive: the folder changed after it was saved and is kept at {}", apart.display());
            return Ok(());
        };
        if archive.left.is_some() {
            // Without it nobody compares it again: what differed once is only to be moved.
            let token = archive.saved.token.clone();
            self.with_registry(&CancellationToken::new(), move |registry| registry.change_archive(&token, |archive| archive.left = None)).await?;
        }
        Err(ScmFailure::git(format!("it changed after it was saved and could not be set apart: {blocker}")))
    }

    /// Where the folder of the archive `saved` still is, set apart or beside its place.
    pub(crate) async fn left_at(&self, record: &WorktreeRecord, saved: &Saved) -> Result<Option<PathBuf>, ScmFailure> {
        let (apart, (_, aside)) = (self.apart(record, saved), self.places(record, &saved.token));
        on_lane(self.scm().lane, &CancellationToken::new(), move || [apart, aside].into_iter().find(|folder| std::fs::symlink_metadata(folder).is_ok())).await
    }

    /// Has the folder a retired archive left beside its place deleted.
    async fn trash_aside(&self, archive: &Archive) -> Result<(), ScmFailure> {
        let record = &archive.entry.record;
        let (_, aside) = self.places(record, &archive.saved.token);
        let (store, mark) = (self.data_dir().join(STORE_DIR), housekeeping::store_mark(self.data_dir()));
        let (root, id) = (names::managed_root(self.data_dir(), Path::new(&record.repo_common_dir)), record.id.clone());
        let trash = on_lane(self.scm().lane, &CancellationToken::new(), move || {
            if stands(&mark, &aside)? { trash::into_trash(&store, &aside, &root, &id, JUDGED).map(Some).map_err(ScmFailure::git) } else { Ok(None) }
        })
        .await??;
        self.dispose(trash);
        Ok(())
    }

    /// What follows the retirement at once: the folder goes, and with it git's registration and the lease. The caller holds the
    /// repository's lock.
    async fn finish_archive(&self, archive: &Archive) -> Result<(), ScmFailure> {
        self.trash_aside(archive).await?;
        self.end_entry(archive).await
    }

    /// [`Self::finish_archive`] for one that was not finished at once: its folder may have changed since.
    async fn finish_left(&self, archive: &Archive) -> Result<(), ScmFailure> {
        self.clear_left(archive).await?;
        self.end_entry(archive).await
    }

    async fn end_entry(&self, archive: &Archive) -> Result<(), ScmFailure> {
        let (whole, record) = (CancellationToken::new(), &archive.entry.record);
        self.reached("trashed");
        self.prune_registration(record, true, &whole).await?;
        self.remove_owner_lease(record, &whole).await?;
        self.sizes().forget(Path::new(&record.path));
        let token = archive.saved.token.clone();
        self.with_registry(&whole, move |registry| {
            registry.change_archive(&token, |archive| {
                archive.phase = Phase::Done;
                archive.left = None;
            })
        })
        .await?;
        self.prune_empty_repo_root(&record.repo_common_dir, &whole).await
    }

    /// [`Self::finish_left`] for a restore of `saved`, whose caller holds the locks. A folder that cannot go yet keeps nothing from it: it is
    /// no longer at the place.
    pub(crate) async fn end_retired(&self, saved: &Saved) -> Result<(), ScmFailure> {
        let (whole, token) = (CancellationToken::new(), saved.token.clone());
        let retired = move |archive: &Archive| archive.saved.token == token && archive.phase == Phase::Retired;
        let Some(archive) = self.with_registry(&whole, move |registry| Ok(registry.archives()?.into_iter().find(retired))).await? else { return Ok(()) };
        if let Err(error) = self.finish_left(&archive).await {
            tracing::warn!(id = %archive.entry.record.id, "worktree archive: the folder goes later: {error}");
            self.prune_registration(&archive.entry.record, true, &whole).await?;
        }
        Ok(())
    }

    /// Ends the archive of the worktree `id` another run left half way, for a caller that holds the repository lock: its folder is put
    /// back. Where both places are empty what was saved is all there is, and the worktree is retired with it. The record as it is then.
    /// `held`: the folder's lock, where the caller has it.
    pub(crate) async fn settle_archiving(&self, id: &str, held: Option<PathLock>, cancel: &CancellationToken) -> Result<Option<WorktreeRecord>, ScmFailure> {
        let wanted = id.to_owned();
        let (record, archive) = self
            .with_registry(cancel, move |registry| {
                let archive = registry.archives()?.into_iter().find(|archive| archive.phase == Phase::Moving && archive.entry.record.id == wanted);
                Ok((registry.get(&wanted)?, archive))
            })
            .await?;
        let archive = match (archive, &record) {
            (Some(archive), _) => archive,
            // The journal was lost; the record still tells where the folder is.
            (None, Some(record)) if record.state == ARCHIVING => {
                let token = record.extra.get("archiving").and_then(Value::as_str).unwrap_or_default().to_owned();
                let mut ready = record.clone();
                ready.state = "ready".into();
                ready.extra.shift_remove("archiving");
                let entry = Retired {
                    branch: record.branch.clone().unwrap_or_default(),
                    record: ready,
                    head: String::new(),
                    retired_at: 0,
                    installed: Vec::new(),
                    links: Vec::new(),
                    attempt: None,
                    saved: None,
                };
                let saved = Saved { token, reference: String::new(), commit: String::new(), fingerprint: String::new(), dirty: 0, unmerged: 0 };
                Archive { phase: Phase::Moving, entry, saved, left: None }
            }
            _ => return Ok(record),
        };
        let _held = match held {
            Some(held) => held,
            None => PathLock::acquire(self.scm().lane, Path::new(&archive.entry.record.path), cancel).await?,
        };
        // As it is under the lock: who held it may have ended the archive.
        let (known, token) = (id.to_owned(), archive.saved.token.clone());
        let marked = move |record: &WorktreeRecord| record.extra.get("archiving").and_then(Value::as_str) == Some(&token);
        let now = self.with_registry(cancel, move |registry| registry.get(&known)).await?;
        if now.as_ref() != record.as_ref() && !now.as_ref().is_some_and(marked) {
            return Ok(now);
        }
        let (folder, aside) = self.places(&archive.entry.record, &archive.saved.token);
        let mark = housekeeping::store_mark(self.data_dir());
        let there = on_lane(self.scm().lane, cancel, move || Ok::<_, ScmFailure>((stands(&mark, &folder)?, stands(&mark, &aside)?))).await??;
        match there {
            (true, true) => {
                return Err(ScmFailure::git(format!("The worktree {id} was moved aside and something else is at its place; both stay.")));
            }
            (false, false) if !archive.saved.commit.is_empty() => {
                let token = archive.saved.token.clone();
                self.with_registry(cancel, move |registry| registry.commit_archive(&token)).await?;
                self.finish_archive(&archive).await?;
            }
            _ => self.put_back(&archive).await?,
        }
        self.record(cancel, id).await
    }

    /// Ends what earlier runs left of their archives; what cannot be ended stays for later. The folders of those that were to go and did
    /// not, with why.
    pub(crate) async fn settle_archives(&self, cancel: &CancellationToken) -> Result<Vec<(PathBuf, String)>, ScmFailure> {
        let mut left = Vec::new();
        for archive in self.with_registry(cancel, |registry| registry.archives()).await? {
            if archive.phase == Phase::Done {
                continue;
            }
            let id = &archive.entry.record.id;
            let settled = async {
                let opened = self.scm().open(&repo_cwd(&archive.entry.record), cancel).await?;
                let _lock = opened.lock_repository().await?;
                // As it is under the lock: who held it may have ended it.
                let token = archive.saved.token.clone();
                let now = self.with_registry(cancel, move |registry| Ok(registry.archives()?.into_iter().find(|known| known.saved.token == token))).await?;
                match now {
                    Some(now) if now.phase == Phase::Moving => self.settle_archiving(id, None, cancel).await.map(|_| ()),
                    Some(now) if now.phase == Phase::Retired => self.finish_left(&now).await,
                    Some(now) if now.phase == Phase::Restored => self.end_restored(&now).await,
                    _ => Ok(()),
                }
            };
            match settled.await {
                Err(error) if error.is_unanswered() => return Err(error),
                Err(error) => {
                    tracing::warn!(%id, "a worktree archive was not ended: {error}");
                    if archive.phase != Phase::Moving
                        && let Some(folder) = self.left_at(&archive.entry.record, &archive.saved).await?
                    {
                        left.push((folder, describe(&error)));
                    }
                }
                Ok(()) => {}
            }
        }
        Ok(left)
    }

    /// The checkout stands again, compared with what was saved and in the registry: what was saved goes.
    async fn end_restored(&self, archive: &Archive) -> Result<(), ScmFailure> {
        self.clear_left(archive).await?;
        self.drop_reference(&archive.entry.record, &archive.saved.reference, &archive.saved.commit).await?;
        let token = archive.saved.token.clone();
        self.with_registry(&CancellationToken::new(), move |registry| registry.drop_archive(&token)).await
    }

    /// [`Self::end_restored`] for the restore that just registered `saved`.
    pub(crate) async fn end_saved(&self, saved: &Saved) -> Result<(), ScmFailure> {
        let token = saved.token.clone();
        let restored = move |archive: &Archive| archive.saved.token == token && archive.phase == Phase::Restored;
        match self.with_registry(&CancellationToken::new(), move |registry| Ok(registry.archives()?.into_iter().find(restored))).await? {
            Some(archive) => self.end_restored(&archive).await,
            None => Ok(()),
        }
    }

    /// The conversation of `entry` is gone, or gave it up: its work stays in git under a recovered ref, and it is made again no more.
    /// `false`: it was made again meanwhile.
    pub(crate) async fn give_up_saved(&self, entry: &Retired, saved: &Saved, cancel: &CancellationToken) -> Result<bool, ScmFailure> {
        let opened = self.scm().open(&repo_cwd(&entry.record), cancel).await?;
        let _lock = opened.lock_repository().await?;
        let _path = PathLock::acquire(self.scm().lane, Path::new(&entry.record.path), cancel).await?;
        let token = saved.token.clone();
        let archive = self.with_registry(cancel, move |registry| Ok(registry.archives()?.into_iter().find(|known| known.saved.token == token))).await?;
        let Some(archive) = archive.filter(|archive| matches!(archive.phase, Phase::Retired | Phase::Done)) else { return Ok(false) };
        if archive.phase == Phase::Retired {
            self.finish_left(&archive).await?;
        }
        let kept = self.keep_commit(&entry.record, &saved.commit, cancel).await?;
        tracing::info!(id = %entry.record.id, "worktree cleanup: the uncommitted work of a worktree that is given up is kept at {kept}");
        let forgotten = entry.clone();
        self.with_registry(cancel, move |registry| registry.forget_retired(&forgotten)).await?;
        self.drop_reference(&entry.record, &saved.reference, &saved.commit).await?;
        Ok(true)
    }

    /// Refuses, as a removal does of a checkout that stands, to give up a retired worktree whose changes were saved with it unless the
    /// loss was confirmed (`force`).
    pub fn assert_given_up(entry: &Retired, force: bool) -> Result<(), ScmFailure> {
        match &entry.saved {
            Some(saved) if !force && saved.dirty > 0 => Err(errors::dirty(Some(entry.record.id.clone()), None, None, None)),
            Some(saved) if !force && saved.unmerged > 0 => Err(errors::unmerged(Some(entry.record.id.clone()), None, None, None)),
            _ => Ok(()),
        }
    }
}
