//! The handoff of a deleted session to the memory service, which holds entries of the conversation: a file per session under
//! `<data>/deleted-conversations`, there before the purge takes the delete mark away and removed by the memory service once it
//! holds nothing of the conversation.

use std::io;
use std::path::Path;

use mixdog_rt::InLane;

use crate::fsio::Access;
use crate::fsio::IoError;
use crate::fsio::WriteLane;
use crate::fsio::create_new_file;
use crate::fsio::sync_dir;

/// Directory under `<data>` holding one `<session id>.json` per deleted conversation the memory service has not settled.
pub const DIR: &str = "deleted-conversations";

/// Names `session` in [`DIR`], durably. A record that is there already stays as it is: the delete's own lists the transcripts.
pub(crate) fn hand_off<L: WriteLane>(_lane: &InLane<L>, data: &Path, session: &str) -> Result<(), IoError> {
    let dir = data.join(DIR);
    match create_new_file(&dir.join(format!("{session}.json")), Access::Inherit) {
        Err(error) if error.source.kind() != io::ErrorKind::AlreadyExists => Err(error),
        _ => sync_dir(&dir),
    }
}
