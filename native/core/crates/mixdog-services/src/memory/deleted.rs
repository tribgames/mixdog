//! Deleted conversations whose recall entries still have to go. A delete records the conversation in a file of its own
//! before it removes anything, the store names it there before its delete mark goes, and the record goes once the transcripts and the entries are gone
//! ([`MemoryStack::forget_deleted_conversations`](super::boot::MemoryStack::forget_deleted_conversations)), so a delete made
//! while the database was closed, or one that failed, is made up for at the next memory start or the next delete.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use mixdog_fsio::{ReadProof, WriteProof};
use mixdog_rt::MaintenanceIo;
use mixdog_store::deleted_conversations::DIR;
use serde_json::{Value, json};

use crate::memory::error::Result;
use crate::memory::ingest::SessionIngest;
use crate::memory::pg::db::Db;
use crate::memory::schema::{get_meta, set_meta};
use crate::memory::session_search::ingest::StoredSessions;

/// The conversations [`sweep_earlier`] left because a file is named after them: judged once.
const SWEPT_KEY: &str = "recall.deleted_conversations_swept";

pub(crate) struct Deleted {
    pub id: String,
    /// `None`: the store named the conversation alone, and its transcripts are looked for ([`transcripts_in`]).
    pub transcripts: Option<Vec<PathBuf>>,
}

/// Records conversation `id` as deleted, with the transcript files it may have left.
pub fn record<P: WriteProof>(lane: &P, data_dir: &Path, id: &str, transcripts: &[PathBuf]) -> io::Result<()> {
    let dir = data_dir.join(DIR);
    mixdog_statefile::create_dir_all(lane, &dir)?;
    let paths: Vec<String> = transcripts.iter().map(|path| path.to_string_lossy().into_owned()).collect();
    let body = json!({ "transcripts": paths }).to_string();
    mixdog_statefile::write_file(lane, &dir.join(format!("{id}.json")), body.as_bytes(), &mixdog_statefile::Opts::default()).map_err(io::Error::other)?;
    Ok(())
}

/// The conversations recorded and not settled. A record that does not read back names its conversation alone.
pub(crate) fn outstanding<P: ReadProof>(lane: &P, data_dir: &Path) -> io::Result<Vec<Deleted>> {
    let dir = data_dir.join(DIR);
    let names = match mixdog_statefile::list_dir(lane, &dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        names => names?,
    };
    Ok(names
        .iter()
        .filter_map(|name| name.strip_suffix(".json"))
        .map(|id| {
            let body = mixdog_fsio::read(lane, &dir.join(format!("{id}.json"))).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
            let paths = body.as_ref().and_then(|body| body["transcripts"].as_array());
            let transcripts = paths.map(|paths| paths.iter().filter_map(Value::as_str).map(PathBuf::from).collect());
            Deleted { id: id.to_owned(), transcripts }
        })
        .collect())
}

/// Where a transcript of conversation `id` may lie: in each project folder.
pub(crate) fn transcripts_in<P: ReadProof>(lane: &P, projects: &Path, id: &str) -> io::Result<Vec<PathBuf>> {
    let names = match mixdog_statefile::list_dir(lane, projects) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        names => names?,
    };
    let folders = names.iter().map(|name| projects.join(name)).filter(|path| mixdog_statefile::metadata(lane, path).is_ok_and(|meta| meta.is_dir()));
    Ok(folders.map(|folder| folder.join(format!("{id}.jsonl"))).collect())
}

pub(crate) fn settled<P: WriteProof>(lane: &P, data_dir: &Path, id: &str) -> io::Result<()> {
    removed(lane, &data_dir.join(DIR).join(format!("{id}.json")))
}

/// `path` is gone, whether this call removed it or it was not there.
pub(crate) fn removed<P: WriteProof>(lane: &P, path: &Path) -> io::Result<()> {
    match mixdog_statefile::remove_file(lane, path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        outcome => outcome,
    }
}

/// The names in the sessions folder that are not a session's own folder (an earlier version's files of one it did not convert),
/// and every transcript, each by the conversation it is named after.
fn named_on_disk<P: ReadProof>(lane: &P, sessions: &Path, projects: &Path) -> io::Result<HashSet<String>> {
    let list = |dir: &Path| match mixdog_statefile::list_dir(lane, dir) {
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Ok(Vec::new()),
        names => names,
    };
    let mut names: HashSet<String> = list(sessions)?.iter().filter_map(|name| Some(name.split_once('.')?.0.to_owned())).collect();
    for project in list(projects)? {
        mixdog_rt::job_progress();
        names.extend(list(&projects.join(project))?.iter().filter_map(|name| Some(name.split_once(".jsonl")?.0.to_owned())));
    }
    Ok(names)
}

/// The entries of each conversation that is neither stored nor has a transcript left, as a delete by an earlier version leaves
/// it: that one names nothing in [`DIR`]. The files are listed only for a conversation not judged before, and one is judged only
/// when the stored sessions and the transcripts could all be listed; else the next start tries again.
pub(crate) async fn sweep_earlier(
    db: &Db,
    sessions: &SessionIngest,
    stored: &dyn StoredSessions,
    lane: MaintenanceIo,
    data_dir: &Path,
    projects: &Path,
) -> Result<usize> {
    // Read before the listings: a conversation begun meanwhile is not judged.
    let held = db
        .query(
            "SELECT DISTINCT session_id FROM entries
             WHERE session_id LIKE 'sess\\_%' AND (source_ref LIKE 'transcript:%' OR source_ref LIKE 'session:%')",
            &[],
        )
        .await?;
    let present: HashSet<String> = stored.session_ids().await?.into_iter().collect();
    let left = get_meta(db, SWEPT_KEY).await?;
    let mut left: Vec<String> = left.as_ref().and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    let unjudged: Vec<String> = held.iter().map(|row| row.get::<_, String>(0)).filter(|id| !present.contains(id) && !left.contains(id)).collect();
    if unjudged.is_empty() {
        return Ok(0);
    }
    let (folder, projects) = (data_dir.join("sessions"), projects.to_owned());
    let on_disk = crate::lane::io_in_lane(lane, move |lane| named_on_disk(lane, &folder, &projects)).await?;
    let mut swept = 0;
    for id in unjudged {
        if on_disk.contains(&id) {
            left.push(id);
        } else {
            sessions.delete_session(&id).await?;
            swept += 1;
        }
    }
    set_meta(db, SWEPT_KEY, &json!(left)).await?;
    Ok(swept)
}
