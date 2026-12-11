//! `runtime/last-exit.json` (LR §5.3 step 4, §6.1 terminate).

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "the release record is written once, by the exiting thread, with no runtime left")]

use std::io::Write;
use std::path::Path;

use serde::Deserialize;
use serde::Serialize;

pub const LAST_EXIT_FILE: &str = "last-exit.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastExit {
    pub reason: String,
    pub instance_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stalled_ms: Option<u64>,
    /// The release step that was still running at its budget and was abandoned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stuck_step: Option<String>,
}

/// The stall watchdog's end of a core, kept apart from `last-exit.json` (which every exit replaces) until the next core has put
/// it on the work that end interrupted.
pub const WATCHDOG_EXIT_FILE: &str = "watchdog-exit.json";

/// How many of the stuck tasks the record keeps, longest first.
pub const WATCHDOG_STUCK_KEPT: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchdogExit {
    /// The ended process: its worker rows name it as their runtime.
    pub pid: u32,
    pub stalled_ms: u64,
    /// The tasks holding the stalled runtime's workers, longest first, as `<task>[<wait>] <seconds> s` (no `[<wait>]` when the poll named none).
    pub stuck: Vec<String>,
}

impl WatchdogExit {
    /// What the work it interrupted is told.
    pub fn describe(&self) -> String {
        format!("the stall watchdog ended the daemon after {} s without an answer", self.stalled_ms / 1000)
    }

    /// The tasks that held the stalled runtime, for the log.
    pub fn stuck_detail(&self) -> String {
        self.stuck.join(", ")
    }
}

/// Atomic replace, file fsync, then (where the platform allows it) directory fsync.
pub fn write_last_exit(runtime_root: &Path, record: &LastExit) -> std::io::Result<()> {
    write_record(runtime_root, LAST_EXIT_FILE, record)
}

/// [`write_last_exit`] for the watchdog's record.
pub fn write_watchdog_exit(runtime_root: &Path, record: &WatchdogExit) -> std::io::Result<()> {
    write_record(runtime_root, WATCHDOG_EXIT_FILE, record)
}

/// The watchdog's record of the previous core, when there is one to tell. `Err`: there is one that could not be read.
/// One whose bytes are not a record can never be told, so it goes with the error; one that could not be opened stays
/// for the next start.
pub fn read_watchdog_exit(runtime_root: &Path) -> std::io::Result<Option<WatchdogExit>> {
    match std::fs::read(runtime_root.join(WATCHDOG_EXIT_FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|error| {
            let _ = clear_watchdog_exit(runtime_root);
            std::io::Error::other(error)
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The watchdog's record is on the work it interrupted: it goes.
pub fn clear_watchdog_exit(runtime_root: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(runtime_root.join(WATCHDOG_EXIT_FILE)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn write_record(runtime_root: &Path, name: &str, record: &impl Serialize) -> std::io::Result<()> {
    std::fs::create_dir_all(runtime_root)?;
    let target = runtime_root.join(name);
    let staged = runtime_root.join(format!("{name}.tmp"));
    let mut file = std::fs::File::create(&staged)?;
    file.write_all(&serde_json::to_vec(record).map_err(std::io::Error::other)?)?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&staged, &target)?;
    #[cfg(unix)]
    std::fs::File::open(runtime_root)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let record = |reason: &str, stalled| LastExit { reason: reason.into(), instance_id: "i".into(), stalled_ms: stalled, stuck_step: None };
        write_last_exit(dir.path(), &record("update", None)).unwrap();
        write_last_exit(dir.path(), &record("userTerminated", Some(7))).unwrap();
        let text = std::fs::read_to_string(dir.path().join(LAST_EXIT_FILE)).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["reason"], "userTerminated");
        assert_eq!(json["instanceId"], "i");
        assert_eq!(json["stalledMs"], 7);
        assert!(!dir.path().join("last-exit.json.tmp").exists());
    }

    /// A watchdog record whose bytes are no record is reported once, not taken for none, and does not come back on
    /// every later start.
    #[test]
    fn a_malformed_watchdog_record_is_reported_once_and_gone() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_watchdog_exit(dir.path()).unwrap().is_none());
        std::fs::write(dir.path().join(WATCHDOG_EXIT_FILE), b"{\"pid\":").unwrap();
        assert!(read_watchdog_exit(dir.path()).is_err());
        assert!(read_watchdog_exit(dir.path()).unwrap().is_none());
    }
}
