//! What the scratch folders hold, told part by part, and the clearing of a chosen part: the sweeps' own steps, under their
//! lock, without their ages and limits.

use std::collections::HashMap;

use super::*;

/// A session folder younger than this may be of a session that is not stored yet.
const ORPHAN_MIN_AGE: Duration = HOUR;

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
    /// The names in it with their times and sizes.
    pub stamp: String,
    pub changed: SystemTime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClearRefusal {
    /// Something of the session may use it now.
    Running,
    Recent,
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

fn millis(at: SystemTime) -> u128 {
    at.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis()
}

/// The part made of `names` of `dir`; `None` when there are none.
fn part_of(lane: &InLane<MaintenanceIo>, dir: &Path, names: &[OsString]) -> Option<(Vec<PathBuf>, String, SystemTime)> {
    let mut names = names.to_vec();
    names.sort();
    let (mut paths, mut stamp, mut changed) = (Vec::new(), String::new(), SystemTime::UNIX_EPOCH);
    for name in names {
        let path = dir.join(&name);
        let Ok(meta) = mixdog_fsio::symlink_metadata(lane, &path) else { continue };
        let at = changed_at(&meta);
        stamp.push_str(&format!("{}|{}|{}\n", name.to_string_lossy(), millis(at), if meta.is_file() { meta.len() } else { 0 }));
        changed = changed.max(at);
        paths.push(path);
    }
    (!paths.is_empty()).then_some((paths, stamp, changed))
}

fn names_in(lane: &InLane<MaintenanceIo>, dir: &Path) -> Vec<OsString> {
    mixdog_fsio::read_dir(lane, dir).map(|listed| listed.flatten().map(|entry| entry.file_name()).collect()).unwrap_or_default()
}

/// The parts of the scratch folder `name`, `session` being the one it is known to belong to. None of a folder reached
/// through a link.
fn parts(lane: &InLane<MaintenanceIo>, data: &Path, name: &str, session: Option<&str>) -> Vec<Scratch> {
    let folder = data.join("scratch").join(name);
    if mixdog_statefile::link_below(lane, data, &folder).is_some() || !mixdog_fsio::is_dir(lane, &folder) {
        return Vec::new();
    }
    let told = |part, found: Option<(Vec<PathBuf>, String, SystemTime)>| {
        found.map(|(paths, stamp, changed)| Scratch { folder: name.to_owned(), part, session: session.map(str::to_owned), paths, stamp, changed })
    };
    let all = names_in(lane, &folder);
    if session.is_none() {
        let part = if crate::sweep_store::ScratchReaper::is_session_folder(name) { ScratchPart::Orphan } else { ScratchPart::Unnamed };
        let changed = |dir: &Path| mixdog_fsio::symlink_metadata(lane, dir).map_or(SystemTime::UNIX_EPOCH, |meta| changed_at(&meta));
        // What the session's commands write goes into the folder below, which leaves this one's time as it was.
        let used = changed(&folder).max(CommandTemp::of(lane, &folder).map_or(SystemTime::UNIX_EPOCH, |temp| changed(&temp.dir())));
        let stamp = part_of(lane, &folder, &all).map(|(_, stamp, _)| stamp).unwrap_or_default();
        return told(part, Some((vec![folder.clone()], stamp, used))).into_iter().collect();
    }
    let temp = CommandTemp::of(lane, &folder);
    let own: Vec<OsString> = temp.iter().flat_map(|temp| [temp.dir(), temp.taken_out()]).filter_map(|dir| dir.file_name().map(OsString::from)).collect();
    let beside: Vec<OsString> =
        all.into_iter().filter(|name| !own.contains(name) && !name.to_string_lossy().starts_with(mixdog_tools::exec::TEMP_RECORD)).collect();
    let temp = temp.filter(|temp| mixdog_statefile::link_below(lane, data, &temp.dir()).is_none());
    let in_temp = temp.and_then(|temp| part_of(lane, &temp.dir(), &names_in(lane, &temp.dir())));
    [told(ScratchPart::Temp, in_temp), told(ScratchPart::SetAside, part_of(lane, &folder, &beside))].into_iter().flatten().collect()
}

impl TempSweeper {
    async fn sessions_by_folder(&self) -> Result<HashMap<String, String>, String> {
        let folder = |id: &String| Some(session_scratch_dir(&self.data_dir, id)?.file_name()?.to_string_lossy().into_owned());
        Ok(self.sessions.known_ids().await?.into_iter().filter_map(|id| folder(&id).map(|name| (name, id))).collect())
    }

    /// What `<data>/scratch` holds, part by part; `None` when whose it is cannot be told now.
    pub async fn scratch(&self, cancel: &CancellationToken) -> Option<Vec<Scratch>> {
        let owners = self.sessions_by_folder().await.ok()?;
        let data = self.data_dir.clone();
        let look = move |lane: &InLane<MaintenanceIo>| {
            let names = names_in(lane, &data.join("scratch"));
            names
                .iter()
                .flat_map(|name| {
                    mixdog_rt::job_progress();
                    let name = name.to_string_lossy();
                    parts(lane, &data, &name, owners.get(name.as_ref()).map(String::as_str))
                })
                .collect()
        };
        on_lane(self.lane, cancel, look).await.ok()
    }

    /// Why `scratch` cannot be cleared now, and whether a sweep would clear it by itself once it is old enough.
    pub async fn judge(&self, scratch: &Scratch) -> Result<bool, ClearRefusal> {
        let rested = |least: Duration| mixdog_rt::wall_clock!().duration_since(scratch.changed).unwrap_or_default() >= least;
        let id = match (scratch.part, &scratch.session) {
            (ScratchPart::Unnamed, _) => return Err(ClearRefusal::Kept),
            (ScratchPart::Orphan, _) | (_, None) => return if rested(ORPHAN_MIN_AGE) { Ok(true) } else { Err(ClearRefusal::Recent) },
            (_, Some(id)) => id,
        };
        if self.sessions.in_use(id).await {
            return Err(ClearRefusal::Running);
        }
        match self.sessions.standing(id).await {
            Err(_) => Err(ClearRefusal::Unknown),
            Ok(Standing::Agent { heard: false, .. }) => Err(ClearRefusal::Unread),
            Ok(Standing::Agent { .. }) => Ok(scratch.part == ScratchPart::Temp),
            Ok(Standing::Conversation) => Ok(scratch.part == ScratchPart::Temp && rested(STANDING.quota_rest)),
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
        let pass = Pass { freed: freed.clone(), ..Pass::new(FOR_SPACE, cancel) };
        let cleared = match (part, session, watch) {
            (ScratchPart::Orphan, ..) => self.remove_orphan(folder, pass).await,
            (ScratchPart::Temp, Some(id), Some(watch)) => {
                let names = found.paths.iter().filter_map(|path| path.file_name().map(OsString::from)).collect();
                self.free(&id, &self.data_dir.join("scratch").join(folder), watch, names, &pass).await
            }
            (ScratchPart::SetAside, Some(id), Some(watch)) => self.free_aside(&id, folder, &found, watch, &pass).await,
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
        let (data, ownership, cancel) = (self.data_dir.clone(), self.ownership.clone(), pass.cancel.clone());
        let dir = data.join("scratch").join(folder);
        let job = move |lane: &InLane<MaintenanceIo>| ownership.revalidate().is_ok() && remove_folder(lane, &data, &dir, &pass.cancel, &pass.freed);
        on_lane(self.lane, &cancel, job).await.unwrap_or(false)
    }

    /// [`Self::free`] of what lies beside TEMP.
    async fn free_aside(&self, id: &str, folder: &str, found: &Scratch, watch: Arc<dyn UnusedTemp>, pass: &Pass) -> bool {
        if self.sessions.in_use(id).await {
            return false;
        }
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
            remove_folder(lane, &data, &temp.taken_out(), &pass.cancel, &pass.freed);
            true
        };
        on_lane(self.lane, &cancel, job).await.unwrap_or(false)
    }
}
