//! Values the desktop host owns and hands over at launch, so both sides read
//! one definition instead of keeping copies in step.

use std::collections::HashSet;
use std::path::PathBuf;

pub struct Config {
    /// Actions that read state and never send input.
    pub read_actions: HashSet<String>,
    /// Actions after which the session's element refs stay valid.
    pub retain_ref_actions: HashSet<String>,
    pub sequence_settle_ms: u64,
    pub max_foreground_text: usize,
    pub input_marker: i64,
}

/// The variables the desktop host sets for this process (`computer_env.rs` and `helper.rs` in the core), which a program it
/// opens for the person must not see.
#[cfg_attr(target_os = "macos", allow(dead_code, reason = "Launch Services starts programs with its own environment"))]
pub const HOST_VARIABLES: [&str; 9] = [
    "MIXDOG_COMPUTER_READ_ACTIONS",
    "MIXDOG_COMPUTER_RETAIN_REF_ACTIONS",
    "MIXDOG_COMPUTER_SEQUENCE_SETTLE_MS",
    "MIXDOG_COMPUTER_MAX_FOREGROUND_TEXT",
    "MIXDOG_COMPUTER_INPUT_MARKER",
    "MIXDOG_COMPUTER_INACTIVE_LEDGER",
    "MIXDOG_COMPUTER_RECEIPT_FILE",
    "MIXDOG_COMPUTER_HOST_FOREGROUND_LOCK",
    "MIXDOG_COMPUTER_DESKTOP_BOUNDS",
];

fn list(name: &str) -> HashSet<String> {
    std::env::var(name).unwrap_or_default().split(',').map(|item| item.trim().to_string()).filter(|item| !item.is_empty()).collect()
}

fn number(name: &str, fallback: u64) -> u64 {
    std::env::var(name).ok().and_then(|value| value.trim().parse().ok()).unwrap_or(fallback)
}

/// The marker the desktop host named, if it named a usable one.
pub fn host_input_marker() -> Option<i64> {
    std::env::var("MIXDOG_COMPUTER_INPUT_MARKER")
        .ok()
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|value| *value > 0 && *value <= i32::MAX as i64)
}

pub fn input_marker() -> i64 {
    host_input_marker().unwrap_or_else(|| {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|elapsed| elapsed.as_nanos() as i64).unwrap_or(1);
        ((seed ^ (std::process::id() as i64)) & 0x7fff_ffff).max(1)
    })
}

/// Whether the desktop host offers its foreground-lock lease on stdio
/// (MixForegroundLockHost.FromEnvironment, MixForegroundLock.cs:349-353).
#[cfg_attr(not(windows), allow(dead_code, reason = "only Windows leases the foreground lock"))]
pub fn host_foreground_lock() -> bool {
    std::env::var("MIXDOG_COMPUTER_HOST_FOREGROUND_LOCK").is_ok_and(|value| value == "1")
}

/// The file every no-activate hold is recorded in before its style is
/// written, so a fresh process can undo what a killed host left
/// (MixWin32InactiveLedger.cs); None when the desktop gave none.
#[cfg_attr(not(windows), allow(dead_code, reason = "only Windows holds windows inactive"))]
pub fn inactive_ledger() -> Option<PathBuf> {
    std::env::var_os("MIXDOG_COMPUTER_INACTIVE_LEDGER").filter(|path| !path.is_empty()).map(PathBuf::from)
}

impl Config {
    pub fn from_env() -> Config {
        Config {
            read_actions: list("MIXDOG_COMPUTER_READ_ACTIONS"),
            retain_ref_actions: list("MIXDOG_COMPUTER_RETAIN_REF_ACTIONS"),
            sequence_settle_ms: number("MIXDOG_COMPUTER_SEQUENCE_SETTLE_MS", 350),
            max_foreground_text: number("MIXDOG_COMPUTER_MAX_FOREGROUND_TEXT", 4000) as usize,
            input_marker: input_marker(),
        }
    }
    pub fn is_read(&self, action: &str) -> bool {
        self.read_actions.contains(action)
    }
}
