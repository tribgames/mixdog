//! Deleted conversations whose recall entries still have to go. A delete records the conversation in a file of its own
//! before it removes anything, the store names it there before its delete mark goes, and the record goes once the transcripts
//! and the entries are gone
//! ([`MemoryStack::forget_deleted_conversations`](super::boot::MemoryStack::forget_deleted_conversations)), so a delete made
//! while the database was closed, or one that failed, is made up for at the next memory start or the next delete. The record
//! is the only proof of a delete: a conversation that is merely not found keeps its entries.

use std::io;
use std::path::{Path, PathBuf};

use mixdog_fsio::{ReadProof, WriteProof};
use mixdog_store::deleted_conversations::DIR;
use serde_json::{Value, json};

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

/// The names in the folder `dir`: none where there is no such folder.
pub(crate) fn names_in<P: ReadProof>(lane: &P, dir: &Path) -> io::Result<Vec<String>> {
    match mixdog_statefile::list_dir(lane, dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        names => names,
    }
}

/// The conversations recorded and not settled. A record that does not read back names its conversation alone.
pub(crate) fn outstanding<P: ReadProof>(lane: &P, data_dir: &Path) -> io::Result<Vec<Deleted>> {
    let dir = data_dir.join(DIR);
    Ok(names_in(lane, &dir)?
        .iter()
        .filter_map(|name| name.strip_suffix(".json"))
        .map(|id| {
            let body = mixdog_fsio::read(lane, dir.join(format!("{id}.json"))).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
            let paths = body.as_ref().and_then(|body| body["transcripts"].as_array());
            let transcripts = paths.map(|paths| paths.iter().filter_map(Value::as_str).map(PathBuf::from).collect());
            Deleted { id: id.to_owned(), transcripts }
        })
        .collect())
}

/// Where a transcript of conversation `id` may lie: in each project folder.
pub(crate) fn transcripts_in<P: ReadProof>(lane: &P, projects: &Path, id: &str) -> io::Result<Vec<PathBuf>> {
    let names = names_in(lane, projects)?;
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
