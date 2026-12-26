#![allow(clippy::disallowed_methods, reason = "test setup: replaces data-dir entries under the owner")]

use std::sync::Arc;

#[cfg(unix)]
use mixdog_core_api::domain::ownership::FenceReason;
use mixdog_core_api::domain::ownership::Ownership;

use super::*;
use crate::barrier::CLAIM_LOCK_FILE;
use crate::verdict::GateStep;
use crate::verdict::tests::FakeTable;
use crate::verdict::tests::TempData;

/// The lock between processes. The contenders are this test binary run again on `contender_child_process`; each ends when the test
/// kills it, when its stdin closes (the parent is gone) or by itself.
#[allow(clippy::disallowed_types, reason = "the contenders are real child processes")]
mod across_processes {
    use std::io::BufRead as _;
    use std::io::BufReader;
    use std::io::Read as _;
    use std::path::Path;
    use std::process::Child;
    use std::process::Command;
    use std::process::Stdio;
    use std::sync::mpsc;
    use std::time::Duration;

    use serde_json::Value;
    use serde_json::json;

    use super::*;

    const CHILD_DIR: &str = "MIXDOG_OWNER_LOCK_CONTENDER_DATA_DIR";

    /// The other process: tries the lock, says whether it got it and keeps whatever it got until stdin closes. Without
    /// `CHILD_DIR` (every normal run) it does nothing.
    #[test]
    fn contender_child_process() {
        let Some(dir) = std::env::var_os(CHILD_DIR) else { return };
        let owned = acquire(Path::new(&dir));
        println!("VERDICT {}", json!({ "held": owned.is_ok() }));
        std::io::stdin().read_to_end(&mut Vec::new()).unwrap();
    }

    /// Failure deadline of every wait on a contender: nothing in a passing run waits for it.
    const DEADLINE: Duration = Duration::from_secs(60);

    struct Contender {
        child: Child,
        /// Each line the contender printed; `None` once its stdout closed, which is how its exit is seen.
        lines: mpsc::Receiver<Option<String>>,
    }

    impl Contender {
        fn start(data: &Path) -> Self {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", "ownership::tests::across_processes::contender_child_process", "--nocapture"])
                .env(CHILD_DIR, data)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            #[cfg(windows)]
            std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // CREATE_NO_WINDOW
            let mut child = command.spawn().unwrap();
            let out = BufReader::new(child.stdout.take().unwrap());
            let (send, lines) = mpsc::channel();
            std::thread::spawn(move || {
                for line in out.lines().map_while(Result::ok) {
                    if send.send(Some(line)).is_err() {
                        return;
                    }
                }
                let _ = send.send(None);
            });
            Self { child, lines }
        }

        /// What the contender answered: `{"held": bool}`.
        fn verdict(&mut self) -> Value {
            loop {
                let line = self
                    .lines
                    .recv_timeout(DEADLINE)
                    .unwrap_or_else(|_| panic!("a contender gave no VERDICT line within {DEADLINE:?}"))
                    .expect("a contender ended before it answered");
                if let Some(answer) = line.strip_prefix("VERDICT ") {
                    return serde_json::from_str(answer).unwrap();
                }
            }
        }

        /// SIGKILL (`TerminateProcess` on Windows), the way the recording ended its holders.
        fn kill(mut self) {
            self.child.kill().unwrap();
            while let Some(_line) =
                self.lines.recv_timeout(DEADLINE).unwrap_or_else(|_| panic!("a killed contender's stdout did not close within {DEADLINE:?}"))
            {}
            self.child.wait().unwrap();
        }
    }

    impl Drop for Contender {
        fn drop(&mut self) {
            // Reaped only once the kernel was told to end it: a wait on a contender that could not be killed has no
            // end, and this runs while a failed deadline unwinds.
            if self.child.kill().is_ok() {
                let _ = self.child.wait();
            }
        }
    }

    fn held(owned: &Result<CoreOwnership, AcquireError>) -> Value {
        json!({ "held": owned.is_ok() })
    }

    fn held_count(contenders: &mut [Contender]) -> usize {
        contenders.iter_mut().map(|c| c.verdict()["held"] == true).filter(|held| *held).count()
    }

    #[test]
    fn a_held_lock_refuses_every_other_process_and_a_killed_holder_frees_it_at_once() {
        let temp = TempData::new();
        let mut holder = Contender::start(&temp.data());
        assert_eq!(holder.verdict(), json!({ "held": true }));
        assert_eq!(held(&acquire(&temp.data())), json!({ "held": false }));
        let mut second = Contender::start(&temp.data());
        assert_eq!(second.verdict(), json!({ "held": false }));
        holder.kill();
        // No stale period and no probe: the kernel released the lock with the process.
        assert_eq!(held(&acquire(&temp.data())), json!({ "held": true }));
    }

    #[test]
    fn the_holder_reading_its_own_lock_file_keeps_the_lock() {
        let temp = TempData::new();
        let owned = acquire(&temp.data());
        assert_eq!(held(&owned), json!({ "held": true }));
        let owned = owned.unwrap();
        // A hosted Read tool opens, reads and closes any file of the data dir.
        std::fs::read(temp.data().join(LOCK_FILE)).expect("a held lock file can be read");
        drop(std::fs::OpenOptions::new().read(true).write(true).open(temp.data().join(LOCK_FILE)).unwrap());
        assert_eq!(Contender::start(&temp.data()).verdict(), json!({ "held": false }));
        assert!(owned.revalidate().is_ok());
    }

    #[test]
    fn simultaneous_acquisitions_leave_exactly_one_holder() {
        let temp = TempData::new();
        let mut racers: Vec<Contender> = (0..4).map(|_| Contender::start(&temp.data())).collect();
        assert_eq!(held_count(&mut racers), 1);
    }

    #[test]
    fn racing_acquisitions_on_an_existing_lock_file_leave_exactly_one_holder() {
        let temp = TempData::new();
        std::fs::create_dir_all(temp.data()).unwrap();
        std::fs::write(temp.data().join(LOCK_FILE), "").unwrap();
        let mut racers: Vec<Contender> = (0..4).map(|_| Contender::start(&temp.data())).collect();
        assert_eq!(held_count(&mut racers), 1);
    }

    #[test]
    fn data_dirs_whose_lock_files_hold_equal_bytes_are_locked_independently() {
        for seed in ["empty", "copied"] {
            let (first, second) = (TempData::new(), TempData::new());
            if seed == "empty" {
                for temp in [&first, &second] {
                    std::fs::create_dir_all(temp.data()).unwrap();
                    std::fs::write(temp.data().join(LOCK_FILE), "").unwrap();
                }
            }
            let mut holder = Contender::start(&first.data());
            assert_eq!(holder.verdict(), json!({ "held": true }), "{seed}");
            if seed == "copied" {
                std::fs::create_dir_all(second.data()).unwrap();
                std::fs::copy(first.data().join(LOCK_FILE), second.data().join(LOCK_FILE)).unwrap();
            }
            assert_eq!(held(&acquire(&second.data())), json!({ "held": true }), "{seed}: the other data dir's holder does not block this one");
        }
    }
}

#[test]
fn one_core_per_data_dir() {
    let temp = TempData::new();
    let first = acquire(&temp.data()).expect("first core");
    assert!(matches!(acquire(&temp.data()), Err(AcquireError::AlreadyOwned)));
    assert_eq!(first.revalidate(), Ok(()));
    drop(first);
    let second = acquire(&temp.data()).expect("released with the handle");
    assert_ne!(second.instance_id(), "");
    assert!(temp.data().join(LOCK_FILE).is_file(), "the lock file is never deleted");
}

/// Once `before` is in the data folder: what this start tells, and what one tells after the core has worked there.
fn told(temp: &TempData, before: &[&str]) -> [bool; 2] {
    for name in before {
        let path = temp.data().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }
    drop(acquire(&temp.data()).unwrap());
    let first = is_new_installation(&temp.data());
    temp.write("mixdog-config.json", b"{}");
    drop(acquire(&temp.data()).unwrap());
    [first, is_new_installation(&temp.data())]
}

#[test]
fn a_new_data_folder_stays_known_as_one() {
    let started = ["daemon-crash/daemon-1.json", "diagnostics/process-lifecycle.jsonl", "live-sessions/7.pid", "runtime/1.6.0/x/.ready.json"];
    let cut_short = [LOCK_FILE, "first-start.json.staging"];
    for before in [&[][..], &started, &cut_short] {
        assert_eq!(told(&TempData::new(), before), [true, true], "{before:?}");
    }
}

#[test]
fn a_data_folder_that_was_in_use_is_not_new() {
    for before in [&[LOCK_FILE, "daemon-owner.json", "sessions/s1/log.000000"][..], &["sessions/s1.json"], &["mixdog-config.json"]] {
        assert_eq!(told(&TempData::new(), before), [false, false], "{before:?}");
    }
}

#[test]
fn a_copy_of_a_new_data_folder_is_not_new() {
    let (here, there) = (TempData::new(), TempData::new());
    assert_eq!(told(&here, &[]), [true, true]);
    std::fs::create_dir_all(there.data()).unwrap();
    for entry in std::fs::read_dir(here.data()).unwrap().map(Result::unwrap) {
        std::fs::copy(entry.path(), there.data().join(entry.file_name())).unwrap();
    }
    assert_eq!(told(&there, &[]), [false, false]);
}

/// Holds the data dir with the barrier installed and pinned.
#[cfg(unix)]
fn installed(temp: &TempData) -> Arc<CoreOwnership> {
    let (own, mut gate) = temp.gate(Box::new(FakeTable::default()));
    assert!(matches!(gate.step().unwrap(), GateStep::Clear));
    own
}

#[cfg(windows)]
#[test]
fn gate_8_windows_pins_the_lock_barrier_dir_and_ancestors() {
    let temp = TempData::new();
    let nested = temp.root.path().join("a").join("b");
    std::fs::create_dir_all(&nested).unwrap();
    let data = nested.join("data");
    let own = Arc::new(acquire(&data).unwrap());
    let mut gate = crate::verdict::tests::LaneGate::from(
        crate::verdict::Gate::with_table(own.clone(), temp.runtime().join("daemon.json"), crate::verdict::tests::record(), Box::new(FakeTable::default()))
            .unwrap(),
    );
    assert!(matches!(gate.step().unwrap(), GateStep::Clear));

    let elsewhere = temp.root.path().join("moved");
    for path in [data.clone(), nested.clone(), temp.root.path().join("a")] {
        assert!(std::fs::rename(&path, &elsewhere).is_err(), "rename of {} must fail", path.display());
    }
    for name in [LOCK_FILE, CLAIM_LOCK_FILE] {
        assert!(std::fs::remove_file(data.join(name)).is_err(), "delete of {name} must fail");
        assert!(std::fs::rename(data.join(name), data.join("x")).is_err(), "rename of {name} must fail");
    }
    assert_eq!(own.revalidate(), Ok(()));
}

#[cfg(unix)]
#[test]
fn conformance_lock_file_replaced() {
    let temp = TempData::new();
    let own = installed(&temp);
    mixdog_core_api::domain::conformance::check_ownership(&*own, || {
        std::fs::remove_file(temp.data().join(LOCK_FILE)).unwrap();
    });
    assert_eq!(own.revalidate(), Err(FenceReason::LockFileReplaced));
}

#[cfg(unix)]
#[test]
fn gate_8_unix_barrier_removed_fences() {
    let temp = TempData::new();
    let own = installed(&temp);
    std::fs::remove_file(temp.data().join(CLAIM_LOCK_FILE)).unwrap();
    assert_eq!(own.revalidate(), Err(FenceReason::BarrierRemoved));
    std::fs::write(temp.data().join(CLAIM_LOCK_FILE), b"restored\n").unwrap();
    assert_eq!(own.revalidate(), Err(FenceReason::BarrierRemoved), "fencing is sticky");
}

#[cfg(unix)]
#[test]
fn gate_8_unix_renamed_data_dir_fences_and_new_core_works_in_a_new_inode() {
    use std::os::unix::fs::MetadataExt;
    let temp = TempData::new();
    let old = installed(&temp);
    let moved = temp.root.path().join("moved");
    std::fs::rename(temp.data(), &moved).unwrap();

    // A new core at the old path works in a different directory.
    let new = installed(&temp);
    assert_ne!(std::fs::metadata(temp.data()).unwrap().ino(), std::fs::metadata(&moved).unwrap().ino());
    assert_eq!(new.revalidate(), Ok(()));
    // The old core's writes land only in the orphaned directory, and it fences.
    old.data_dir().create_new("old-core-write", b"x").unwrap();
    assert!(moved.join("old-core-write").is_file());
    assert!(!temp.data().join("old-core-write").exists());
    assert_eq!(old.revalidate(), Err(FenceReason::DataDirReplaced));
}
