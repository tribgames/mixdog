//! The sweep of what a core that died left behind: the window ledgers and input receipts its helpers held, replayed by a cleanup
//! run, and the files of the retired PowerShell host.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use mixdog_scm::worktree::ownership::pid_alive_or_unknown;

use super::ProcessComputerBackend;
use super::computer_env;
use super::helper::run_to_exit;
use super::locked;

/// The helper's environment variable naming the file its input receipt is backed by: the keys and buttons a helper holds are
/// recorded there, so they outlive a core that died and the next start releases them.
pub(super) const RECEIPT_FILE_ENV: &str = "MIXDOG_COMPUTER_RECEIPT_FILE";

/// `<session>-<marker>.receipt`, beside the ledger of the same run.
pub(super) fn receipt_path(ledger: &Path) -> PathBuf {
    ledger.with_extension("receipt")
}

#[allow(clippy::disallowed_methods, reason = "Only called from an awaited recovery InteractiveIo job after cleanup confirmed")]
fn remove_recovered_file(path: &Path) {
    let _ = std::fs::remove_file(path);
}

/// Whether no process has `path` open: a receipt a live helper keeps open is not a leftover.
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "Production caller is the awaited sweep_leftover_ledgers InteractiveIo filesystem job")]
fn unclaimed(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).share_mode(0).open(path).is_ok()
    }
    #[cfg(not(windows))]
    {
        path.is_file()
    }
}

/// The receipts in `folder` that a dead core left holding something, with the input marker their name carries. A receipt that
/// holds nothing (its header words, state and count, are zero) is removed here; one still open somewhere is left alone.
#[allow(clippy::disallowed_methods, reason = "Production caller is the awaited sweep_leftover_ledgers InteractiveIo filesystem job")]
fn leftover_receipts(folder: &Path) -> Vec<(PathBuf, Option<u32>)> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut found = Vec::new();
    for path in entries.filter_map(Result::ok).map(|entry| entry.path()) {
        let Some(stem) = path.file_name().and_then(|name| name.to_str()).and_then(|name| name.strip_suffix(".receipt")).map(str::to_owned) else { continue };
        if !path.is_file() || !unclaimed(&path) {
            continue;
        }
        let clean = std::fs::read(&path).is_ok_and(|bytes| bytes.len() < 8 || bytes[..8].iter().all(|byte| *byte == 0));
        if clean {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        let marker = stem.rsplit_once('-').and_then(|(_, tail)| tail.parse::<u32>().ok()).filter(|marker| (1..=i32::MAX as u32).contains(marker));
        found.push((path, marker));
    }
    found.sort();
    found
}

/// The caller holds the sweep permit. A queued/rejected/dropped scan must not
/// mark this data directory swept: no recovery has run yet. After a scan finishes,
/// claim before the first replay await, preserving the old replay-cancellation rule.
pub(super) async fn scan_before_claim<T>(
    paths: &Mutex<std::collections::HashSet<PathBuf>>,
    path: &Path,
    scan: impl std::future::Future<Output = Result<T, String>>,
) -> Option<T> {
    if locked(paths).contains(path) {
        return None;
    }
    let scanned = scan.await.ok()?;
    locked(paths).insert(path.to_path_buf());
    Some(scanned)
}

/// The process id in the name of a script an older build published for its PowerShell host (`computer-host-<pid>-<hex>.ps1`).
pub(super) fn retired_script_pid(name: &str) -> Option<u32> {
    let (pid, tail) = name.strip_prefix("computer-host-")?.strip_suffix(".ps1")?.split_once('-')?;
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let hex = !tail.is_empty() && tail.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    (digits(pid) && hex).then(|| pid.parse().ok()).flatten()
}

/// Removes what the retired PowerShell host left in the data folder (`host-script.ts` `removeOrphanedScripts` and its cache
/// pruning, which no longer run): scripts whose process is gone, and the compiled-assembly cache `host-cache`. A script of a
/// process that still lives, and a file something still holds, stay.
#[allow(clippy::disallowed_methods, reason = "Production caller is the awaited sweep_leftover_ledgers InteractiveIo filesystem job")]
pub(super) fn sweep_retired_host_files(data: &Path) {
    for entry in std::fs::read_dir(data).into_iter().flatten().filter_map(Result::ok) {
        let name = entry.file_name();
        let dead = name.to_str().and_then(retired_script_pid).is_some_and(|pid| !pid_alive_or_unknown(Some(pid)));
        if dead {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let _ = std::fs::remove_dir_all(data.join("host-cache"));
}

impl ProcessComputerBackend {
    pub(super) async fn sweep_leftover_ledgers(&self) {
        struct Sweeps {
            paths: Mutex<std::collections::HashSet<PathBuf>>,
            turn: Arc<tokio::sync::Semaphore>,
        }
        static SWEPT: std::sync::OnceLock<Sweeps> = std::sync::OnceLock::new();
        let Some(data) = self.config.data_dir.as_deref() else { return };
        let swept = SWEPT.get_or_init(|| Sweeps { paths: Mutex::default(), turn: Arc::new(tokio::sync::Semaphore::new(1)) });
        let turn = Arc::new(swept.turn.clone().acquire_owned().await.expect("the private sweep gate is never closed"));
        let scan_turn = turn.clone();
        let path = data.to_path_buf();
        let data = path.clone();
        let Some((mut receipts, ledgers)) = scan_before_claim(
            &swept.paths,
            &path,
            super::computer_io::run(self.io, move || {
                // A dropped scan future cannot release serialization while its file
                // job is still running; the next sweep waits for these operations.
                let _turn = scan_turn;
                sweep_retired_host_files(&data);
                let folder = computer_env::ledger_folder(&data);
                (leftover_receipts(&folder), computer_env::leftover_ledgers(&folder))
            }),
        )
        .await
        else {
            return;
        };
        for (path, marker) in ledgers {
            let mut abort = vec![("MIXDOG_ABORT_LEDGERS".to_owned(), path.to_string_lossy().into_owned())];
            let receipt = receipt_path(&path);
            let kept = receipts.iter().position(|(found, _)| *found == receipt).map(|at| receipts.remove(at).0);
            if let Some(receipt) = &kept {
                abort.push((RECEIPT_FILE_ENV.to_owned(), receipt.to_string_lossy().into_owned()));
            }
            if self.replay(abort, marker).await {
                let _ = super::computer_io::run(self.io, move || {
                    remove_recovered_file(&path);
                    if let Some(receipt) = kept {
                        remove_recovered_file(&receipt);
                    }
                })
                .await;
            }
        }
        // What a core that died with a key held left, whose window ledger is gone or never was.
        for (path, marker) in receipts {
            if self.replay(vec![(RECEIPT_FILE_ENV.to_owned(), path.to_string_lossy().into_owned())], marker).await {
                let _ = super::computer_io::run(self.io, move || remove_recovered_file(&path)).await;
            }
        }
    }

    /// One `--abort-cleanup` run of the sweep with the recovery env `abort` and the input marker of the dead run's name; true
    /// when it confirmed.
    async fn replay(&self, abort: Vec<(String, String)>, marker: Option<u32>) -> bool {
        let Ok(request) = self.request_for(vec!["--abort-cleanup".to_owned()], false, abort, marker.unwrap_or(self.marker), None) else { return false };
        run_to_exit(&*self.manager, request).await
    }

    /// Runs the sweep of the ledgers a dead core left (`sweep_leftover_ledgers`) now, at the core's start, instead of before the
    /// first helper: windows a crashed daemon left without activation are restored before anyone uses `computer` again.
    pub async fn sweep_ledgers(&self) {
        self.sweep_leftover_ledgers().await;
    }
}
