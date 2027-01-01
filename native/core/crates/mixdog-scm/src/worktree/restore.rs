//! Making a checkout again that the idle cleanup took from a conversation that goes on: at the same
//! path, from the branch the cleanup left, with the local files, links and dependency setup a new
//! worktree starts with. Anything that would make it another checkout than the one removed (the
//! branch gone or moved, the repository missing, something else at the path) refuses with
//! `WORKTREE_MISSING`; the conversation is never moved to another folder.
//!
//! An attempt builds in a folder of its own beside the path, named by a token the retired entry
//! holds, signs the finished checkout with that token inside its git folder and only then renames it
//! into place. So whatever stands at the path without the signature is somebody else's (another core,
//! an earlier version, a person) and is left alone, and what carries it is whole: its record is
//! written then, by whoever comes next if need be.
//!
//! One that was archived with its work gets that back first and is compared with what was saved before it is signed. What was saved goes
//! only once the checkout is in the registry; whatever fails before leaves it where it is and says where that is.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;

use mixdog_protocol::DomainErrorDetail;
use mixdog_statefile::Last;
use mixdog_workspace::pathguard::canonical_path;
use mixdog_workspace::pathguard::is_within;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;
use crate::error::answered;
use crate::repo::on_lane;
use crate::worktree::archive::Look;
use crate::worktree::archive::fingerprint;
use crate::worktree::archive::look;
use crate::worktree::errors;
use crate::worktree::housekeeping;
use crate::worktree::housekeeping::repo_cwd;
use crate::worktree::include;
use crate::worktree::include::IncludeItem;
use crate::worktree::maintenance::CleanupOptions;
use crate::worktree::manager::Worktrees;
use crate::worktree::manager::is_pinned;
use crate::worktree::names;
use crate::worktree::now_ms;
use crate::worktree::ownership::Owner;
use crate::worktree::ownership::pid_alive_or_unknown;
use crate::worktree::path_lock::PathLock;
use crate::worktree::registry::ARCHIVING;
use crate::worktree::registry::Retired;
use crate::worktree::registry::RetiredLink;
use crate::worktree::registry::STORE_DIR;
use crate::worktree::registry::Saved;
use crate::worktree::registry::WorktreeRecord;
use crate::worktree::removal::below;
use crate::worktree::settings::WorktreeSettings;
use crate::worktree::setup_claim::ask_reinstall;
use crate::worktree::setup_claim::session_root;
use crate::worktree::trash;

/// What a turn finds at its working folder.
#[derive(Clone, Debug, PartialEq)]
pub enum Checkout {
    /// No managed worktree's folder, or one whose state is not the turn's to judge.
    Unmanaged,
    Ready,
    /// It was gone and has been made again.
    Restored(Box<WorktreeRecord>),
}

/// The signature of a finished checkout, a file in its git folder: the attempt that made it and the record it ends in.
const SIGNATURE: &str = "mixdog-restored";

#[derive(Serialize, Deserialize)]
struct Signature {
    attempt: String,
    record: WorktreeRecord,
}

fn gone(record: &WorktreeRecord, why: String) -> ScmFailure {
    let detail = DomainErrorDetail::WorktreeMissing { entry_id: Some(record.id.clone()), worktree_id: None, path: Some(record.path.clone()) };
    ScmFailure::coded_with_message(errors::WORKTREE_MISSING, detail, why)
}

fn occupied(record: &WorktreeRecord) -> ScmFailure {
    gone(record, "Something else is at the worktree's folder.".into())
}

/// Whether `path` is `folder` or inside it, either spelled through a link.
fn lies_in(folder: &Path, path: &Path) -> bool {
    is_within(folder, path) || is_within(&canonical_path(folder), &canonical_path(path))
}

pub(crate) fn new_attempt(kind: char) -> String {
    use sha2::Digest;
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let seed = format!("{}:{nanos}:{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    format!("{kind}{}", &crate::repo::hex(&sha2::Sha256::digest(seed.as_bytes()))[..10])
}

/// Where `attempt` builds the checkout of `record`: short, as the checkout's paths must fit there too, and at the same depth.
fn building(record: &WorktreeRecord, attempt: &str) -> PathBuf {
    Path::new(&record.path).with_file_name(format!(".{attempt}"))
}

/// The git folder of the linked checkout at `folder`.
fn git_folder(folder: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(folder.join(".git")).ok()?;
    Some(folder.join(text.lines().next()?.strip_prefix("gitdir:")?.trim()))
}

fn signature_in(git_folder: &Path, attempt: &str) -> Option<Signature> {
    let bytes = std::fs::read(git_folder.join(SIGNATURE)).ok()?;
    serde_json::from_slice::<Signature>(&bytes).ok().filter(|signature| signature.attempt == attempt)
}

/// The record of the checkout at the path of `entry`, when it is the finished work of `attempt`.
fn finished(entry: &Retired, attempt: &str) -> Option<WorktreeRecord> {
    signature_in(&git_folder(Path::new(&entry.record.path))?, attempt).map(|signature| signature.record).filter(|record| record.id == entry.record.id)
}

/// Puts the finished checkout at `built` in place: signed, git's registration naming the path it goes to, then one rename.
fn put_in_place(built: &Path, signature: &Signature) -> Result<(), ScmFailure> {
    let target = Path::new(&signature.record.path);
    let unusable = || ScmFailure::git("The checkout made again has no git folder.");
    let folder = git_folder(built).ok_or_else(unusable)?;
    std::fs::write(folder.join(SIGNATURE), serde_json::to_vec(signature).map_err(|error| ScmFailure::git(error.to_string()))?)?;
    let name = |path: &Path| format!("{}/.git", path.file_name().unwrap_or_default().to_string_lossy());
    let registered = std::fs::read_to_string(folder.join("gitdir"))?;
    let parent = registered.trim_end().strip_suffix(&name(built)).ok_or_else(unusable)?;
    std::fs::write(folder.join("gitdir"), format!("{parent}{}\n", name(target)))?;
    Ok(trash::move_to_free(built, target)?)
}

/// Deletes what the unfinished `attempt` made in the data folder `data` and nothing else: its folder and git's registration of
/// it. What still blocks it.
fn discard(data: &Path, entry: &Retired, attempt: &str) -> Option<String> {
    let common = Path::new(&entry.record.repo_common_dir);
    let folder = building(&entry.record, attempt);
    let stored = names::managed_root(data, common).join(folder.file_name().unwrap_or_default());
    // Named by the attempt's own token and held by the caller's locks: nobody else was ever given it.
    if let Some(blocker) =
        trash::remove_tree(&data.join(crate::worktree::registry::STORE_DIR), &stored, Last { unused: true, unchanged: true, allowed: true }).blocker()
    {
        return Some(blocker);
    }
    housekeeping::prune_registration(&housekeeping::store_mark(data), common, &folder, true);
    for registration in housekeeping::admin_registrations(common) {
        if signature_in(&registration.admin, attempt).is_some() {
            let _ = std::fs::remove_dir_all(&registration.admin);
        }
    }
    None
}

/// Links in the checkout built at `base` what the one removed linked itself; `home` is where it goes. One that cannot be made is
/// only reported.
fn relink(base: &Path, home: &Path, links: &[RetiredLink]) -> Vec<String> {
    let mut failed = Vec::new();
    for link in links {
        let path = below(base, &link.rel);
        if std::fs::symlink_metadata(&path).is_ok() {
            continue;
        }
        let full = below(home, &link.rel).parent().unwrap_or(home).join(&link.target);
        let now = full.strip_prefix(home).map_or_else(|_| full.clone(), |rel| base.join(rel));
        // An earlier version did not write down which kind it was.
        let kind = link.kind.as_deref().unwrap_or(if now.is_file() { "file" } else { "directory" });
        // A junction names a full path only.
        let target = if cfg!(windows) { full } else { PathBuf::from(&link.target) };
        if let Err(error) = std::fs::create_dir_all(path.parent().unwrap_or(base)).and_then(|()| include::make_link(kind, &target, &path)) {
            failed.push(format!("{} ({error})", link.rel));
        }
    }
    failed
}

/// The local files, links and session folder of the checkout being built at `base`: what was left out of the plan, and the
/// ledger as it reads once the checkout is in place.
fn furnish(base: &Path, entry: &Retired, plan: &include::IncludePlan) -> Result<(Vec<String>, Vec<IncludeItem>), ScmFailure> {
    let home = Path::new(&entry.record.path);
    let at = |root: &Path, item: IncludeItem| IncludeItem { path: below(root, &item.rel).to_string_lossy().into_owned(), ..item };
    let mut ledger = Vec::new();
    let mut skipped = plan.warnings.clone();
    skipped.extend(include::apply_includes(plan, base, &mut |item| {
        if item.status == "created" {
            ledger.push(item.clone());
        }
        Ok(())
    })?);
    if let Ok(rel) = session_root(&entry.record).strip_prefix(home) {
        std::fs::create_dir_all(base.join(rel))?;
    }
    let recorded: Vec<IncludeItem> = include::ledger_of(&entry.record)
        .into_iter()
        .filter(|item| item.mode == "link" && item.status == "created" && !item.dependency && !ledger.iter().any(|made| made.rel == item.rel))
        .map(|item| at(base, item))
        .collect();
    let failed = include::restore_include_links(&recorded).into_iter().map(|(path, error)| format!("{path} ({error})"));
    for link in failed.chain(relink(base, home, &entry.links)) {
        tracing::warn!("worktree {}: a link was not made again: {link}", entry.record.id);
    }
    ledger.extend(recorded.into_iter().filter(|item| std::fs::symlink_metadata(&item.path).is_ok()));
    Ok((skipped, ledger.into_iter().map(|item| at(home, item)).collect()))
}

impl Worktrees {
    /// The checkout a turn of `owner` is about to run in, at `cwd`: ready, or made again when the idle cleanup took it.
    /// `WORKTREE_MISSING` when a managed folder is gone and cannot come back as it was. The caller keeps cleanups of this
    /// process out of the folder; the owner's lease, written here, keeps those of another out.
    pub async fn checkout_for_turn(&self, cwd: &Path, owner: &Owner, cancel: &CancellationToken) -> Result<Checkout, ScmFailure> {
        let (store, wanted) = (self.data_dir().join(STORE_DIR), cwd.to_path_buf());
        if !on_lane(self.scm().lane, cancel, move || lies_in(&store, &wanted)).await? {
            return Ok(Checkout::Unmanaged);
        }
        if let Some(record) = self.record_containing(cwd, cancel).await? {
            let mut current = record;
            if Self::is_automatic(&current) || current.state == ARCHIVING {
                let opened = self.scm().open(&repo_cwd(&current), cancel).await?;
                let (_lock, held) = PathLock::acquire_with_repository(&opened, self.scm().lane, Path::new(&current.path), cancel).await?;
                // As it is under the locks; an archive that stopped half way is ended.
                if let Some(read) = self.settle_archiving(&current.id, Some(held), cancel).await? {
                    current = read;
                }
                if Self::is_automatic(&current) && self.settle_automatic(&mut current, cancel).await?.is_none() {
                    return Err(errors::busy_with("folder-in-use", None, Some(current.id), None));
                }
            }
            let session = owner.session_id.as_str();
            let its_own = current.owner_session_id.as_deref() == Some(session) || current.shared_session_ids.iter().any(|id| id == session);
            // The path is another conversation's now: this one's own checkout decides, and is refused while that one stands.
            if !its_own && let Some(entry) = self.retired_containing(cwd, Some(session), cancel).await? {
                return Ok(Checkout::Restored(Box::new(self.restore(entry, owner, cancel).await?)));
            }
            if Path::new(&current.path).exists() {
                if current.state == "ready" && current.owner_session_id.as_deref() == Some(session) {
                    self.hold_lease(&current, owner, cancel).await?;
                }
                // Asked again: another process may have taken it before the lease stood.
                if Path::new(&current.path).exists() {
                    return Ok(if current.state == "ready" { Checkout::Ready } else { Checkout::Unmanaged });
                }
            }
        }
        let taken = match self.retired_containing(cwd, Some(&owner.session_id), cancel).await? {
            Some(entry) => Some(entry),
            None => self.retired_containing(cwd, None, cancel).await?,
        };
        if let Some(entry) = taken {
            return Ok(Checkout::Restored(Box::new(self.restore(entry, owner, cancel).await?)));
        }
        if cwd.exists() {
            return Ok(Checkout::Unmanaged);
        }
        Err(match self.record_containing(cwd, cancel).await? {
            // The session's own folder inside a checkout that stands is the session layer's to judge.
            Some(record) if Path::new(&record.path).exists() => return Ok(Checkout::Ready),
            Some(record) => gone(&record, "The worktree's folder was deleted outside Mixdog.".into()),
            None => errors::missing(None, None, Some(cwd.to_string_lossy().into_owned())),
        })
    }

    /// Whether a sub-agent may go on at `cwd`, where it worked or was put at `since`: `WORKTREE_MISSING` when the managed folder is
    /// gone, which no agent makes again, or belongs to a worktree made later at the same place.
    pub async fn checkout_for_agent(&self, cwd: &Path, since: i64, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let (store, wanted) = (self.data_dir().join(STORE_DIR), cwd.to_path_buf());
        let (managed, there) = on_lane(self.scm().lane, cancel, move || (lies_in(&store, &wanted), wanted.is_dir())).await?;
        if !managed {
            return Ok(());
        }
        let record = self.record_containing(cwd, cancel).await?;
        let its_own = record.as_ref().is_none_or(|record| record.state == "ready" && record.created_at <= since);
        if there && its_own { Ok(()) } else { Err(errors::missing(None, record.map(|record| record.id), Some(cwd.to_string_lossy().into_owned()))) }
    }

    /// Makes the retired worktree of the owner's session again, if it has one.
    pub async fn restore_session_worktree(&self, owner: &Owner, cancel: &CancellationToken) -> Result<Option<WorktreeRecord>, ScmFailure> {
        match self.retired_of_session(&owner.session_id, cancel).await? {
            Some(entry) => self.restore(entry, owner, cancel).await.map(Some),
            None => Ok(None),
        }
    }

    /// Makes the retired worktree `entry_id` again now, for whenever its conversation goes on.
    pub async fn restore_worktree(&self, entry_id: &str, cancel: &CancellationToken) -> Result<WorktreeRecord, ScmFailure> {
        let entry = self.retired_entry_of(entry_id, cancel).await?.ok_or_else(|| errors::missing(Some(entry_id.to_owned()), None, None))?;
        // No runtime works in it yet: the conversation's next turn takes the lease.
        let owner = Owner { session_id: entry.record.owner_session_id.clone().unwrap_or_default(), runtime_token: String::new(), pid: None };
        self.restore(entry, &owner, cancel).await
    }

    pub async fn retired_entry_of(&self, entry_id: &str, cancel: &CancellationToken) -> Result<Option<Retired>, ScmFailure> {
        let all = self.with_registry(cancel, |registry| registry.retired()).await?;
        Ok(all.into_iter().filter(|entry| entry.record.id == entry_id).max_by_key(|entry| entry.retired_at))
    }

    /// The archived worktree of the repository at `common_dir` that comes back on `branch`.
    pub async fn archived_on(&self, common_dir: &Path, branch: &str, cancel: &CancellationToken) -> Result<Option<Retired>, ScmFailure> {
        self.scm().archived_on(common_dir, branch, cancel).await
    }

    /// The conversations work was saved of with their worktree, or is being saved.
    pub async fn archived_owners(&self, cancel: &CancellationToken) -> Result<HashSet<String>, ScmFailure> {
        self.with_registry(cancel, |registry| {
            let moving = registry.read()?.into_values().filter(|record| record.state == ARCHIVING);
            let saved = registry.retired()?.into_iter().filter(|entry| entry.saved.is_some()).map(|entry| entry.record);
            Ok(moving.chain(saved).filter_map(|record| record.owner_session_id).collect())
        })
        .await
    }

    /// The worktree the idle cleanup last took from the session.
    pub async fn retired_of_session(&self, session_id: &str, cancel: &CancellationToken) -> Result<Option<Retired>, ScmFailure> {
        let all = self.with_registry(cancel, |registry| registry.retired()).await?;
        Ok(all.into_iter().filter(|entry| entry.record.owner_session_id.as_deref() == Some(session_id)).max_by_key(|entry| entry.retired_at))
    }

    async fn record_containing(&self, cwd: &Path, cancel: &CancellationToken) -> Result<Option<WorktreeRecord>, ScmFailure> {
        let wanted = cwd.to_path_buf();
        self.with_registry(cancel, move |registry| Ok(registry.read()?.into_values().find(|record| lies_in(Path::new(&record.path), &wanted)))).await
    }

    /// The retired worktree `cwd` lay in, of `session` or of any.
    async fn retired_containing(&self, cwd: &Path, session: Option<&str>, cancel: &CancellationToken) -> Result<Option<Retired>, ScmFailure> {
        let (wanted, session) = (cwd.to_path_buf(), session.map(str::to_owned));
        self.with_registry(cancel, move |registry| {
            let of_session = |entry: &Retired| session.is_none() || entry.record.owner_session_id == session;
            Ok(registry.retired()?.into_iter().rfind(|entry| of_session(entry) && lies_in(Path::new(&entry.record.path), &wanted)))
        })
        .await
    }

    /// Writes the owner's lease when no live runtime holds one, under the lock another core's removal takes first.
    async fn hold_lease(&self, record: &WorktreeRecord, owner: &Owner, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let held = |lease: Option<crate::worktree::ownership::Lease>| lease.is_some_and(|lease| pid_alive_or_unknown(lease.owner.pid));
        if owner.runtime_token.trim().is_empty() || held(self.read_owner_lease(record, cancel).await?) {
            return Ok(());
        }
        let _path = PathLock::acquire_patiently(self.scm().lane, Path::new(&record.path), cancel).await?;
        if Path::new(&record.path).exists() && !held(self.read_owner_lease(record, cancel).await?) {
            self.write_owner_lease(record, owner, cancel).await?;
        }
        Ok(())
    }

    async fn restore(&self, entry: Retired, owner: &Owner, cancel: &CancellationToken) -> Result<WorktreeRecord, ScmFailure> {
        let (record, branch, saved) = (entry.record.clone(), entry.branch.clone(), entry.saved.clone());
        match (self.restore_entry(entry, owner, cancel).await, saved) {
            (Err(error), Some(saved)) if !error.is_unanswered() => {
                let why = crate::worktree::reconcile::describe(&error);
                let folder = self.left_at(&record, &saved).await.ok().flatten();
                let folder = folder.map_or_else(String::new, |folder| format!(" Its folder as it was last is at {}.", folder.display()));
                Err(gone(&record, format!("{why}{folder} Its uncommitted changes are kept in git, branch {branch}: {}", saved.reference)))
            }
            (made, _) => made,
        }
    }

    async fn restore_entry(&self, entry: Retired, owner: &Owner, cancel: &CancellationToken) -> Result<WorktreeRecord, ScmFailure> {
        let record = &entry.record;
        if !Path::new(&record.repo_common_dir).exists() {
            return Err(gone(record, "The worktree's repository no longer exists.".into()));
        }
        let (_, top_level, _, repo) = match self.open_checkout_repo(Path::new(&record.project_path), cancel).await {
            Ok(opened) => opened,
            Err(error) if error.is_unanswered() => return Err(error),
            Err(error) => {
                return Err(gone(record, format!("The worktree's project folder cannot be opened: {}", crate::worktree::reconcile::describe(&error))));
            }
        };
        let (_lock, _path) = PathLock::acquire_with_repository(&repo, self.scm().lane, Path::new(&record.path), cancel).await?;
        // Read again under the locks: another turn or core may have made it meanwhile.
        let (id, session) = (record.id.clone(), record.owner_session_id.clone());
        let (standing, entry) = self
            .with_registry(cancel, move |registry| {
                let entry = registry.retired()?.into_iter().find(|entry| entry.record.id == id && entry.record.owner_session_id == session);
                Ok((registry.get(&id)?, entry))
            })
            .await?;
        let Some(entry) = entry else {
            let made = standing.filter(|now| now.state == "ready" && now.owner_session_id == record.owner_session_id);
            return made.ok_or_else(|| gone(record, "The worktree no longer exists.".into()));
        };
        if standing.is_some() {
            return Err(occupied(&entry.record));
        }
        if let Some(saved) = &entry.saved {
            self.end_retired(saved).await?;
        }
        let record = match self.settle_attempt_held(&entry).await? {
            Some(record) => record,
            None => self.build(&entry, &top_level, cancel).await?,
        };
        if !owner.runtime_token.trim().is_empty() && record.owner_session_id.as_deref() == Some(owner.session_id.as_str()) {
            self.write_owner_lease(&record, owner, &CancellationToken::new()).await?;
        }
        if let Some(saved) = &entry.saved
            && let Err(error) = self.end_saved(saved).await
        {
            tracing::warn!(id = %record.id, "what was saved of a restored worktree is given up later: {error}");
        }
        repo.touched();
        self.sizes().forget(Path::new(&record.path));
        Ok(record)
    }

    /// One attempt, from the checks to the record: made whole, or taken back.
    async fn build(&self, entry: &Retired, top_level: &Path, cancel: &CancellationToken) -> Result<WorktreeRecord, ScmFailure> {
        let path = PathBuf::from(&entry.record.path);
        let mark = housekeeping::store_mark(self.data_dir());
        if !on_lane(self.scm().lane, cancel, move || housekeeping::is_gone_from(&mark, &path)).await? {
            return Err(occupied(&entry.record));
        }
        self.assert_branch_as_left(entry, cancel).await?;
        if let Some(saved) = &entry.saved {
            let now = self.scm().git.outcome(cancel, top_level, &["rev-parse", "--verify", "--quiet", &saved.reference], &Default::default()).await?;
            if now.stdout_text().trim() != saved.commit {
                return Err(gone(&entry.record, "What was saved of the worktree is not there any more.".into()));
            }
        }
        let settings = self.current_settings().await;
        let entries = self.read_include_entries(top_level, cancel).await?;
        let env_files = self.untracked_env_files(top_level, cancel).await?;
        let plan = self.plan_includes(top_level, &entries, env_files, cancel).await?;
        let root = Path::new(&entry.record.path).parent().map(Path::to_path_buf).unwrap_or_default();
        let whole_state = entry.saved.as_ref().map_or(&entry.head, |saved| &saved.commit);
        self.assert_checkout_fits(top_level, whole_state, plan.copy_bytes, &root, settings.size_warn_bytes, true, cancel).await?;
        // From here an attempt is made whole or taken back: a turn stopped meanwhile leaves neither half.
        let whole = CancellationToken::new();
        let attempt = new_attempt('r');
        self.name_attempt(entry, Some(attempt.clone())).await?;
        let made = match self.make_again(entry, &attempt, top_level, plan, &whole).await {
            Ok(record) => self.register(entry, &attempt, record).await,
            Err(failure) => Err(failure),
        };
        if made.is_err()
            && let Err(error) = self.take_back(entry, &attempt).await
        {
            tracing::warn!(id = %entry.record.id, "a failed worktree restore was not taken back: {error}");
        }
        made
    }

    async fn name_attempt(&self, entry: &Retired, attempt: Option<String>) -> Result<(), ScmFailure> {
        let known = entry.clone();
        let named = self.with_registry(&CancellationToken::new(), move |registry| registry.change_retired(&known, |entry| entry.attempt = attempt)).await?;
        if named { Ok(()) } else { Err(gone(&entry.record, "The worktree no longer exists.".into())) }
    }

    /// Deletes what the attempt that did not finish made; the checkout it had put in place first goes back to where it was built.
    async fn take_back(&self, entry: &Retired, attempt: &str) -> Result<(), ScmFailure> {
        let (doomed, token) = (entry.clone(), attempt.to_owned());
        let data = self.data_dir().to_path_buf();
        let blocker = on_lane(self.scm().lane, &CancellationToken::new(), move || {
            if finished(&doomed, &token).is_some()
                && let Err(error) = trash::move_to_free(Path::new(&doomed.record.path), &building(&doomed.record, &token))
            {
                return Some(error.to_string());
            }
            discard(&data, &doomed, &token)
        })
        .await?;
        if let Some(blocker) = blocker {
            return Err(gone(&entry.record, format!("An unfinished checkout could not be deleted: {blocker}.")));
        }
        self.name_attempt(entry, None).await
    }

    /// Ends an attempt that was interrupted, for a caller that holds the locks: the checkout it had put in place gets its record,
    /// what it had only begun is deleted.
    async fn settle_attempt_held(&self, entry: &Retired) -> Result<Option<WorktreeRecord>, ScmFailure> {
        let Some(attempt) = entry.attempt.clone() else { return Ok(None) };
        let (asked, token) = (entry.clone(), attempt.clone());
        match on_lane(self.scm().lane, &CancellationToken::new(), move || finished(&asked, &token)).await? {
            Some(record) => self.register(entry, &attempt, record).await.map(Some),
            None => self.take_back(entry, &attempt).await.map(|()| None),
        }
    }

    /// [`Self::settle_attempt_held`] for the cleanup: `true` when the worktree is back in the registry.
    async fn settle_attempt(&self, entry: &Retired, cancel: &CancellationToken) -> Result<bool, ScmFailure> {
        if entry.attempt.is_none() {
            return Ok(false);
        }
        let opened = self.scm().open(&repo_cwd(&entry.record), cancel).await?;
        let _lock = opened.lock_repository().await?;
        let _path = PathLock::acquire(self.scm().lane, Path::new(&entry.record.path), cancel).await?;
        let (id, session) = (entry.record.id.clone(), entry.record.owner_session_id.clone());
        let (standing, current) = self
            .with_registry(cancel, move |registry| {
                let entry = registry.retired()?.into_iter().find(|entry| entry.record.id == id && entry.record.owner_session_id == session);
                Ok((registry.get(&id)?.is_some(), entry))
            })
            .await?;
        match current {
            Some(current) if !standing => Ok(self.settle_attempt_held(&current).await?.is_some()),
            _ => Ok(false),
        }
    }

    /// Ends every interrupted attempt; one another core still works on, or that cannot be ended, is left for later.
    pub(crate) async fn settle_attempts(&self, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        for entry in self.with_registry(cancel, |registry| registry.retired()).await? {
            match self.settle_attempt(&entry, cancel).await {
                Err(error) if error.is_unanswered() => return Err(error),
                Err(error) => tracing::warn!(id = %entry.record.id, "an interrupted worktree restore was not ended: {error}"),
                Ok(_) => {}
            }
        }
        Ok(())
    }

    /// The branch still stands where the cleanup left it, checked out nowhere else.
    async fn assert_branch_as_left(&self, entry: &Retired, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let cwd = repo_cwd(&entry.record);
        let branch = &entry.branch;
        match self.branch_commit(&cwd, branch, cancel).await? {
            None => return Err(gone(&entry.record, format!("The worktree's branch {branch} no longer exists."))),
            Some(tip) if tip != entry.head => return Err(gone(&entry.record, format!("The worktree's branch {branch} was moved to another commit."))),
            Some(_) => {}
        }
        let elsewhere = self.list_git_worktrees(&cwd, cancel).await?.into_iter().find(|row| row.branch.as_deref() == Some(branch) && !row.prunable);
        match elsewhere {
            Some(row) => Err(gone(&entry.record, format!("The worktree's branch {branch} is checked out at {}.", row.path))),
            None => Ok(()),
        }
    }

    /// Builds the checkout in the attempt's own folder and puts it in place; the record it ends in.
    async fn make_again(
        &self,
        entry: &Retired,
        attempt: &str,
        top_level: &Path,
        plan: include::IncludePlan,
        cancel: &CancellationToken,
    ) -> Result<WorktreeRecord, ScmFailure> {
        let built = building(&entry.record, attempt);
        let folder = built.clone();
        on_lane(self.scm().lane, cancel, move || {
            std::fs::create_dir_all(folder.parent().unwrap_or(&folder))?;
            std::fs::create_dir(&folder)
        })
        .await??;
        // A registration whose folder is gone would still claim the path.
        self.prune_registration(&entry.record, true, cancel).await?;
        let there = WorktreeRecord { path: built.to_string_lossy().into_owned(), ..entry.record.clone() };
        // What was saved is written by itself: no hook of the repository adds to it or changes it.
        let add: &[&str] = if entry.saved.is_some() { &["worktree", "add", "--no-checkout"] } else { &["worktree", "add"] };
        self.scm().git.run(cancel, top_level, &[add, &[there.path.as_str(), entry.branch.as_str()]].concat()).await?;
        if self.checkout_head_commit(&there, cancel).await?.as_deref() != Some(entry.head.as_str()) {
            return Err(gone(&entry.record, format!("The worktree's branch {} was moved to another commit.", entry.branch)));
        }
        let replayed = match &entry.saved {
            Some(saved) => Some(self.replay(entry, saved, &built, cancel).await?),
            None => None,
        };
        let reason = format!("mixdog session={}", entry.record.owner_session_id.as_deref().unwrap_or("undefined"));
        self.scm().git.run(cancel, top_level, &["worktree", "lock", "--reason", &reason, &there.path]).await?;
        let (retired, base) = (entry.clone(), built.clone());
        let (skipped, ledger) = on_lane(self.scm().lane, cancel, move || furnish(&base, &retired, &plan)).await??;
        if let Some(replayed) = replayed {
            let base = built.clone();
            let as_saved = move || {
                let mut now = look(&base, &HashSet::new(), true)?;
                now.retain(|rel, _| replayed.contains_key(rel));
                Ok::<_, ScmFailure>(fingerprint(&now) == fingerprint(&replayed))
            };
            if !on_lane(self.scm().lane, cancel, as_saved).await?? {
                return Err(gone(&entry.record, "Its local files would have replaced what was saved of it.".into()));
            }
        }

        let mut record = entry.record.clone();
        let made = |mode: &str| ledger.iter().filter(|item| item.status == "created" && item.mode == mode).map(|item| item.rel.clone()).collect::<Vec<_>>();
        let prepared = json!({ "root": top_level.to_string_lossy(), "copied": made("copy"), "linked": made("link"), "skipped": skipped });
        record.state = "ready".into();
        record.extra.insert("resources".into(), json!({ "worktree": "created", "lock": "created", "owner": "created", "includes": ledger }));
        record.extra.insert("setup".into(), json!({ "pending": true, "prepared": prepared, "restored": true }));
        ask_reinstall(&mut record, &entry.installed);
        record.extra.insert("disposable".into(), json!(false));
        record.extra.shift_remove("disposableReason");
        record.extra.shift_remove("archivedAt");
        record.extra.insert("restoredAt".into(), json!(now_ms()));
        if let Some(saved) = &entry.saved {
            record.extra.insert("restoredArchive".into(), json!(saved.token));
        }
        // A file watcher git started there would hold the folder (Windows).
        self.stop_file_watcher(&built, cancel).await?;
        let signature = Signature { attempt: attempt.to_owned(), record: record.clone() };
        if let Err(failure) = on_lane(self.scm().lane, cancel, move || put_in_place(&built, &signature)).await? {
            return Err(if Path::new(&record.path).exists() { occupied(&record) } else { failure });
        }
        Ok(record)
    }

    /// Writes what was saved into the new checkout at `built` and compares it: its files.
    async fn replay(&self, entry: &Retired, saved: &Saved, built: &Path, cancel: &CancellationToken) -> Result<Look, ScmFailure> {
        let snap = self.snap_at(built, &saved.commit, cancel).await?;
        self.write_snapshot(built, &snap, None, true, cancel).await?;
        let folder = built.to_path_buf();
        let files = on_lane(self.scm().lane, cancel, move || look(&folder, &HashSet::new(), true)).await??;
        if snap.head != entry.head || self.checkout_snapshot(built, None, cancel).await? != snap || fingerprint(&files) != saved.fingerprint {
            return Err(gone(&entry.record, "The worktree did not come back as it was saved.".into()));
        }
        Ok(files)
    }

    /// Enters the checkout that stands in the registry, unless its id is another's by now.
    async fn register(&self, entry: &Retired, attempt: &str, record: WorktreeRecord) -> Result<WorktreeRecord, ScmFailure> {
        let kept = record.clone();
        if !self.with_registry(&CancellationToken::new(), move |registry| registry.unretire(kept)).await? {
            return Err(occupied(&entry.record));
        }
        let token = attempt.to_owned();
        let path = PathBuf::from(&record.path);
        // Registered: from here nothing may report the restore as failed.
        let _ = on_lane(self.scm().lane, &CancellationToken::new(), move || {
            if let Some(folder) = git_folder(&path).filter(|folder| signature_in(folder, &token).is_some()) {
                let _ = std::fs::remove_file(folder.join(SIGNATURE));
            }
        })
        .await;
        Ok(record)
    }

    // ----- conversations that ended ------------------------------------------------------

    /// Drops what the idle cleanup kept for conversations the store no longer holds.
    pub(crate) async fn forget_retired_of_deleted(
        &self,
        retained: &HashSet<String>,
        options: &CleanupOptions,
        settings: &WorktreeSettings,
        cancel: &CancellationToken,
    ) -> Result<(), ScmFailure> {
        for entry in self.with_registry(cancel, |registry| registry.retired()).await? {
            if is_pinned(&entry.record) || entry.record.owner_session_id.as_ref().is_some_and(|id| retained.contains(id) || options.live.contains(id)) {
                continue;
            }
            match self.forget_retired(&entry, settings.auto_cleanup && settings.delete_branch, cancel).await {
                Err(error) if error.is_unanswered() => return Err(error),
                Err(error) => tracing::warn!(id = %entry.record.id, "the removed worktree of a deleted conversation was not given up: {error}"),
                Ok(_) => {}
            }
        }
        Ok(())
    }

    /// The conversation was deleted, or its worktree given up: its checkout is not made again.
    pub async fn forget_retired_of_session(&self, session_id: &str, delete_branch: bool, cancel: &CancellationToken) -> Result<bool, ScmFailure> {
        let mut found = false;
        while let Some(entry) = self.retired_of_session(session_id, cancel).await? {
            found |= self.forget_retired(&entry, delete_branch, cancel).await?;
        }
        Ok(found)
    }

    /// `false`: nothing was given up, as it is an ordinary worktree again.
    pub async fn forget_retired(&self, entry: &Retired, delete_branch: bool, cancel: &CancellationToken) -> Result<bool, ScmFailure> {
        let record = &entry.record;
        if self.settle_attempt(entry, cancel).await? {
            return Ok(false);
        }
        if let Some(saved) = &entry.saved
            && !self.give_up_saved(entry, saved, cancel).await?
        {
            return Ok(false);
        }
        let created = record.extra.get("existingBranch").and_then(Value::as_bool) == Some(false);
        if delete_branch
            && created
            && let Some(branch) = &record.branch
            && let Some(opened) = answered(self.scm().open(&repo_cwd(record), cancel).await)?
        {
            let _lock = opened.lock_repository().await?;
            // As an automatic removal does: only a branch measured as merged goes, and commits no ref reaches then are kept.
            let mut measured = record.clone();
            measured.extra.insert("deleting".into(), json!({ "automatic": true, "headCommit": entry.head }));
            match self.delete_created_branch(&measured, branch, cancel).await {
                Err(error) if error.is_unanswered() => return Err(error),
                Err(error) => tracing::warn!(id = %record.id, "worktree cleanup: the branch {branch} was kept: {error}"),
                Ok(fate) => {
                    let refs = self.keep_unreachable_commits(&measured, fate.head, cancel).await?;
                    tracing::info!(id = %record.id, deleted = fate.deleted, recovery = ?refs, "worktree cleanup: the conversation of a removed worktree is gone");
                }
            }
        }
        for (name, error) in self.run_root_cleanups(record, |cleanup| cleanup.only_when_given_up()).await {
            tracing::warn!(id = %record.id, "worktree cleanup {name}: {error}");
        }
        let forgotten = entry.clone();
        let found = self.with_registry(cancel, move |registry| registry.forget_retired(&forgotten)).await?;
        Ok(found || entry.saved.is_some())
    }
}
