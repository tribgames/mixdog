//! Whether the data folder was a new one when a core first took it. Only the first start can tell, so it is noted then, under the
//! lock and before the core writes anything else: every core that ever served a folder left more in it than [`NOT_OF_A_CORE`].

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "one small file, read and written at startup or inside the caller's lane job")]

use std::fs::File;
use std::io;
use std::path::Path;

use super::DataDir;
use super::LOCK_FILE;

const NOTE_FILE: &str = "first-start.json";
const NOTE_STAGING_FILE: &str = "first-start.json.staging";

/// What may lie in a folder no core has served: the npm package's programs, what a launcher writes before it starts the core
/// (its crash capture, process record and the terminal app's presence), and what a start that ended before its note left.
const NOT_OF_A_CORE: [&str; 6] = ["runtime", "daemon-crash", "diagnostics", "live-sessions", LOCK_FILE, NOTE_STAGING_FILE];

/// The note names the lock file, which is never replaced, by its file index: in a copy of the folder that is another file. The
/// volume is left out, as Unix may number it anew at every boot.
fn note(data_dir: &Path) -> io::Result<String> {
    let lock = mixdog_workspace::ident::file_id(&File::open(data_dir.join(LOCK_FILE))?)?;
    Ok(format!("{{\"newInstallation\":true,\"lockFile\":\"{}\"}}\n", lock.index))
}

/// Notes a new folder as one. The caller holds the lock.
pub(super) fn keep(dir: &DataDir) -> io::Result<()> {
    for entry in std::fs::read_dir(dir.path())? {
        if !NOT_OF_A_CORE.iter().any(|name| entry.as_ref().is_ok_and(|entry| entry.file_name() == *name)) {
            return entry.map(drop);
        }
    }
    dir.remove_if_exists(NOTE_STAGING_FILE)?;
    dir.create_new(NOTE_STAGING_FILE, note(dir.path())?.as_bytes())?;
    dir.rename(NOTE_STAGING_FILE, NOTE_FILE)?;
    dir.sync()
}

/// Whether nothing of an earlier version was in the data folder when a core first took it. A folder without a note, or with that
/// of the folder it was copied from, was in use before.
pub fn is_new_installation(data_dir: &Path) -> bool {
    std::fs::read_to_string(data_dir.join(NOTE_FILE)).is_ok_and(|kept| note(data_dir).is_ok_and(|own| own == kept))
}
