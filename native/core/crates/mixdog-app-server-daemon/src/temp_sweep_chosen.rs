//! What the scratch folders hold, told part by part, and the clearing of a chosen part: the sweeps' own steps, under their
//! lock, without their ages and limits.

use std::collections::HashMap;

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScratchPart {
    /// The TEMP of the session's commands.
    Temp,
    /// What lies beside it.
    SetAside,
    /// The whole folder of a session that is gone.
    Orphan,
    /// A folder no session is known by: the shell's, or one an agent named itself.
    Unnamed,
}

/// One part of one folder of `<data>/scratch`, as it was looked at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scratch {
    /// The folder's name.
    pub folder: String,
    pub part: ScratchPart,
    pub session: Option<String>,
    /// What the part is made of.
    pub paths: Vec<PathBuf>,
    /// Of the names, times and sizes of all it holds, however deep.
    pub stamp: String,
    /// The latest change of any of it.
    pub changed: SystemTime,
    /// Some of it cannot be read: what it is like is not known.
    pub unread: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClearRefusal {
    /// Something of the session may use it now.
    Running,
    /// The report of the agent it belongs to is not read yet.
    Unread,
    Changed,
    Unknown,
    /// The system did not let go of all of it.
    Held,
    /// No sweep removes it.
    Kept,
    Cancelled,
}

/// What a part is made of, and what it is like.
struct Looked {
    paths: Vec<PathBuf>,
    stamp: String,
    changed: SystemTime,
    unread: bool,
}

/// The part made of `names` of `dir` and all below them, links not followed; `None` when there are none.
fn part_of(lane: &InLane<MaintenanceIo>, dir: &Path, names: &[OsString]) -> Option<Looked> {
    // The real path, which on Windows reaches below the path limit.
    let real = mixdog_fsio::canonicalize(lane, dir).unwrap_or_else(|_| dir.to_path_buf());
    let mut names = names.to_vec();
    names.sort();
    let (mut paths, mut due, mut changed, mut unread) = (Vec::new(), Vec::new(), SystemTime::UNIX_EPOCH, false);
    for name in names {
        match mixdog_fsio::symlink_metadata(lane, real.join(&name)) {
            Ok(meta) => due.push((real.join(&name), meta)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => unread = true,
        }
        paths.push(dir.join(&name));
    }
    let mut stamp = sha2::Sha256::default();
    while let Some((path, meta)) = due.pop() {
        mixdog_rt::job_progress();
        let at = changed_at(&meta);
        let below = path.strip_prefix(&real).unwrap_or(&path).to_string_lossy();
        sha2::Digest::update(&mut stamp, format!("{below}|{}|{}\n", mixdog_rt::time::epoch_ms(at), if meta.is_file() { meta.len() } else { 0 }));
        changed = changed.max(at);
        if meta.is_dir() {
            // Asked of each itself: what a Windows folder tells of its entries lags behind them.
            let look = |entry: std::io::Result<mixdog_fsio::DirEntry>| {
                let path = entry?.path();
                mixdog_fsio::symlink_metadata(lane, &path).map(|meta| (path, meta))
            };
            let held = mixdog_fsio::read_dir(lane, &path).and_then(|listed| listed.map(look).collect::<std::io::Result<Vec<_>>>());
            match held {
                Ok(mut held) => {
                    held.sort_by(|(a, _), (b, _)| a.cmp(b));
                    due.append(&mut held);
                }
                Err(_) => unread = true,
            }
        }
    }
    let stamp = sha2::Digest::finalize(stamp).iter().map(|byte| format!("{byte:02x}")).collect();
    (!paths.is_empty()).then_some(Looked { paths, stamp, changed, unread })
}

/// The names in `dir`, none where it is not there; `None` when they cannot be read.
fn names_in(lane: &InLane<MaintenanceIo>, dir: &Path) -> Option<Vec<OsString>> {
    match mixdog_fsio::read_dir(lane, dir) {
        Ok(listed) => listed.map(|entry| Some(entry.ok()?.file_name())).collect(),
        Err(error) => (error.kind() == std::io::ErrorKind::NotFound).then(Vec::new),
    }
}

/// The parts of the scratch folder `name`, `session` being the one it is known to belong to. None of a folder reached
/// through a link.
fn parts(lane: &InLane<MaintenanceIo>, data: &Path, name: &str, session: Option<&str>) -> Vec<Scratch> {
    let folder = data.join("scratch").join(name);
    if mixdog_statefile::link_below(lane, data, &folder).is_some() || !mixdog_fsio::is_dir(lane, &folder) {
        return Vec::new();
    }
    let told = |part, found: Option<Looked>| {
        let Looked { paths, stamp, changed, unread } = found?;
        Some(Scratch { folder: name.to_owned(), part, session: session.map(str::to_owned), paths, stamp, changed, unread })
    };
    let unseen = |dir: &Path| Looked { paths: vec![dir.to_path_buf()], stamp: String::new(), changed: SystemTime::UNIX_EPOCH, unread: true };
    let all = names_in(lane, &folder);
    if session.is_none() {
        let part = if crate::sweep_store::ScratchReaper::is_session_folder(name) { ScratchPart::Orphan } else { ScratchPart::Unnamed };
        let own = mixdog_fsio::symlink_metadata(lane, &folder).map_or(SystemTime::UNIX_EPOCH, |meta| changed_at(&meta));
        let held = match &all {
            Some(all) => part_of(lane, &folder, all).unwrap_or_else(|| Looked { unread: false, ..unseen(&folder) }),
            None => unseen(&folder),
        };
        return told(part, Some(Looked { paths: vec![folder.clone()], changed: held.changed.max(own), ..held })).into_iter().collect();
    }
    let temp = CommandTemp::of(lane, &folder);
    let own: Vec<OsString> = temp.iter().flat_map(|temp| [temp.dir(), temp.taken_out()]).filter_map(|dir| dir.file_name().map(OsString::from)).collect();
    let beside = all.map(|all| {
        let mine = |name: &OsString| own.contains(name) || name.to_string_lossy().starts_with(mixdog_tools::exec::TEMP_RECORD);
        all.into_iter().filter(|name| !mine(name)).collect::<Vec<_>>()
    });
    let beside = beside.map_or_else(|| Some(unseen(&folder)), |beside| part_of(lane, &folder, &beside));
    let temp = temp.filter(|temp| mixdog_statefile::link_below(lane, data, &temp.dir()).is_none());
    let in_temp = temp.and_then(|temp| names_in(lane, &temp.dir()).map_or_else(|| Some(unseen(&temp.dir())), |names| part_of(lane, &temp.dir(), &names)));
    [told(ScratchPart::Temp, in_temp), told(ScratchPart::SetAside, beside)].into_iter().flatten().collect()
}

impl TempSweeper {
    async fn sessions_by_folder(&self) -> Result<HashMap<String, String>, String> {
        let folder = |id: &String| Some(session_scratch_dir(&self.data_dir, id)?.file_name()?.to_string_lossy().into_owned());
        Ok(self.sessions.known_ids().await?.into_iter().filter_map(|id| folder(&id).map(|name| (name, id))).collect())
    }

    /// What `<data>/scratch` holds, part by part; `None` when whose it is cannot be told now.
    pub async fn scratch(&self, cancel: &CancellationToken) -> Option<Vec<Scratch>> {
        let data = self.data_dir.clone();
        let names = move |lane: &InLane<MaintenanceIo>| {
            let scratch = data.join("scratch");
            if mixdog_statefile::link_below(lane, &data, &scratch).is_some() { Some(Vec::new()) } else { names_in(lane, &scratch) }
        };
        let names = on_lane(self.lane, cancel, names).await.ok()??;
        let owners = self.sessions_by_folder().await.ok()?;
        let mut found = Vec::new();
        // A job for each: other maintenance gets its turn between two.
        for name in names {
            let (data, name) = (self.data_dir.clone(), name.to_string_lossy().into_owned());
            let owner = owners.get(&name).cloned();
            found.extend(on_lane(self.lane, cancel, move |lane| parts(lane, &data, &name, owner.as_deref())).await.ok()?);
        }
        Some(found)
    }

    /// Why `scratch` cannot be cleared now, and whether a sweep would clear it by itself once it is old enough.
    pub async fn judge(&self, scratch: &Scratch) -> Result<bool, ClearRefusal> {
        if scratch.unread {
            return Err(ClearRefusal::Unknown);
        }
        let id = match (scratch.part, &scratch.session) {
            (ScratchPart::Unnamed, _) => return Err(ClearRefusal::Kept),
            (ScratchPart::Orphan, _) | (_, None) => return Ok(true),
            (_, Some(id)) => id,
        };
        if self.sessions.in_use(id).await {
            return Err(ClearRefusal::Running);
        }
        match self.sessions.standing(id).await {
            Err(_) => Err(ClearRefusal::Unknown),
            Ok(Standing::Agent { heard: false }) => Err(ClearRefusal::Unread),
            Ok(Standing::Agent { .. }) => Ok(scratch.part == ScratchPart::Temp),
            Ok(Standing::Conversation) => {
                let rested = mixdog_rt::wall_clock!().duration_since(scratch.changed).unwrap_or_default() >= STANDING.quota_rest;
                Ok(scratch.part == ScratchPart::Temp && rested)
            }
        }
    }

    /// Clears `part` of the scratch folder `folder` while it is as `stamp` says and nothing may use it; the bytes that went are
    /// added to `freed`, those of a clearing cut short too. A folder that is gone is cleared.
    pub async fn clear(
        &self,
        folder: &str,
        part: ScratchPart,
        stamp: impl Fn(&Scratch) -> bool,
        cancel: &CancellationToken,
        freed: &Arc<AtomicU64>,
    ) -> Result<(), ClearRefusal> {
        let _one = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(ClearRefusal::Cancelled),
            one = self.sweeping.lock() => one,
        };
        let session = self.sessions_by_folder().await.map_err(|_| ClearRefusal::Unknown)?.remove(folder);
        // The watch comes before every question: what runs or ends after an answer is seen by it.
        let watch = session.as_ref().map(|id| self.sessions.watch(id));
        let Some(found) = self.look(folder, part, session.clone(), cancel).await? else { return Ok(()) };
        if !stamp(&found) {
            return Err(ClearRefusal::Changed);
        }
        self.judge(&found).await?;
        let pass = Pass { freed: freed.clone(), ..Pass::new(STANDING, cancel) };
        let cleared = match (part, session, watch) {
            (ScratchPart::Orphan, ..) => {
                // Looking took a while: a session may have come that the folder is.
                if self.sessions_by_folder().await.map_err(|_| ClearRefusal::Unknown)?.contains_key(folder) {
                    return Err(ClearRefusal::Changed);
                }
                self.remove_orphan(folder, pass).await
            }
            (ScratchPart::Temp, Some(id), Some(watch)) => {
                let names = found.paths.iter().filter_map(|path| path.file_name().map(OsString::from)).collect();
                self.free(&id, &self.data_dir.join("scratch").join(folder), watch, names, &pass).await
            }
            (ScratchPart::SetAside, Some(_), Some(watch)) => self.free_aside(folder, &found, watch, &pass).await,
            _ => return Err(ClearRefusal::Kept),
        };
        let paths = found.paths;
        let is_left = move |lane: &InLane<MaintenanceIo>| paths.iter().any(|path| mixdog_fsio::symlink_metadata(lane, path).is_ok());
        if !on_lane(self.lane, &CancellationToken::new(), is_left).await.unwrap_or(true) {
            Ok(())
        } else if cancel.is_cancelled() {
            Err(ClearRefusal::Cancelled)
        } else if !cleared && part != ScratchPart::Orphan {
            Err(ClearRefusal::Running)
        } else {
            Err(ClearRefusal::Held)
        }
    }

    async fn look(&self, folder: &str, part: ScratchPart, session: Option<String>, cancel: &CancellationToken) -> Result<Option<Scratch>, ClearRefusal> {
        let (data, name, ownership) = (self.data_dir.clone(), folder.to_owned(), self.ownership.clone());
        let look = move |lane: &InLane<MaintenanceIo>| {
            if ownership.revalidate().is_err() {
                return Err(ClearRefusal::Unknown);
            }
            let parts = parts(lane, &data, &name, session.as_deref());
            // A session took the folder up again, or is gone.
            if !parts.is_empty() && (part == ScratchPart::Orphan) != session.is_none() {
                return Err(ClearRefusal::Changed);
            }
            Ok(parts.into_iter().find(|found| found.part == part))
        };
        on_lane(self.lane, cancel, look).await.map_err(|_| ClearRefusal::Unknown)?
    }

    async fn remove_orphan(&self, folder: &str, pass: Pass) -> bool {
        let (data, cancel) = (self.data_dir.clone(), pass.cancel.clone());
        let dir = data.join("scratch").join(folder);
        let job = move |lane: &InLane<MaintenanceIo>| {
            let last = Last { unused: true, unchanged: true, allowed: true };
            remove_folder(lane, &data, &dir, last, &pass.cancel, &pass.freed)
        };
        on_lane(self.lane, &cancel, job).await.unwrap_or(false)
    }

    /// [`Self::free`] of what lies beside TEMP.
    async fn free_aside(&self, folder: &str, found: &Scratch, watch: Arc<dyn UnusedTemp>, pass: &Pass) -> bool {
        let names: Vec<OsString> = found.paths.iter().filter_map(|path| path.file_name().map(OsString::from)).collect();
        let (data, dir, ownership, pass) = (self.data_dir.clone(), self.data_dir.join("scratch").join(folder), self.ownership.clone(), pass.clone());
        let cancel = pass.cancel.clone();
        let job = move |lane: &InLane<MaintenanceIo>| {
            if ownership.revalidate().is_err() {
                return false;
            }
            let Some(temp) = CommandTemp::ensure(lane, &dir) else { return false };
            if !watch.while_unused(&mut || take_out(lane, &data, &dir, &temp.taken_out(), &names)) {
                return false;
            }
            remove_taken_out(lane, &data, &temp, &pass);
            true
        };
        on_lane(self.lane, &cancel, job).await.unwrap_or(false)
    }
}
