//! `mixdogd ctl wait-exit --pid <pid> --start-time <t> [--control-port <port>]`: returns when that process exits.
//!
//! The updater and fast deploy wait for the old core with this instead of polling
//! `kill(pid, 0)`: the OS reports the exit through a process handle opened on the identity
//! (pid and the discovery `processStartTime`, or its control port where the clock was set since,
//! `discovery::running_core`), so a reused pid is never waited on.

use crate::verdict::ProcessIdentity;

/// Returns once the process is gone (at once when it already is).
pub fn wait_exit(pid: u32, start_time: u64, control_port: Option<u16>) -> std::io::Result<()> {
    let identity = match control_port {
        Some(port) => crate::discovery::running_core(pid, &start_time.to_string(), port)?,
        None => Some(ProcessIdentity { pid, start_ms: start_time }),
    };
    identity.map_or(Ok(()), crate::verdict::wait_for_exit)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test fixture spawns a real process")]
pub(crate) mod tests {
    use std::io::Read;
    use std::process::Child;
    use std::process::Command;
    use std::process::Stdio;
    use std::sync::mpsc;

    use super::*;
    use crate::verdict::OsProcessTable;
    use crate::verdict::ProcessTable;

    /// A helper process that runs until its stdin is closed; dropped, it is killed.
    pub(crate) struct ChildGuard(pub(crate) Option<Child>);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    #[test]
    #[ignore = "private helper for returns_when_the_process_exits_and_at_once_for_a_reused_pid"]
    fn wait_exit_helper() {
        let mut buf = Vec::new();
        let _ = std::io::stdin().read_to_end(&mut buf);
    }

    pub(crate) fn held_child() -> Child {
        let mut command = Command::new(std::env::current_exe().expect("test exe"));
        command
            .args(["--exact", "control::wait_exit::tests::wait_exit_helper", "--ignored", "--nocapture", "--test-threads=1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        command.spawn().unwrap()
    }

    #[test]
    fn returns_when_the_process_exits_and_at_once_for_a_reused_pid() {
        let mut guard = ChildGuard(Some(held_child()));
        let child = guard.0.as_mut().unwrap();
        let stdin = child.stdin.take().unwrap();
        let identity = OsProcessTable.query(u64::from(child.id())).unwrap().unwrap().identity;
        // A start time that is not this process's: the pid names someone else.
        wait_exit(identity.pid, identity.start_ms + 1, None).unwrap();
        assert!(child.try_wait().unwrap().is_none(), "a different identity is not waited on");
        let (started_tx, started_rx) = mpsc::channel();
        let waiter = std::thread::spawn(move || {
            let _ = started_tx.send(());
            wait_exit(identity.pid, identity.start_ms, None)
        });
        started_rx.recv().unwrap();
        drop(stdin);
        guard.0.take().unwrap().wait().unwrap();
        waiter.join().unwrap().unwrap();
        wait_exit(identity.pid, identity.start_ms, None).unwrap();
    }
}
