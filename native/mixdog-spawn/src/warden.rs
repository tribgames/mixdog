//! What this process starts ends when it ends, however it ends: a panic (`panic = "abort"`), a signal, an exit. Windows
//! has the kill-on-close job; POSIX has no such object, so a warden process does it. The process that starts children
//! installs one ([`install`]) and alone holds the write end of its input. A child it ties leads a session of its own and
//! names itself there before it execs ([`enter_session`]). When the input ends, its one writer gone, the warden kills every
//! process of each named session, then exits; a session named to end by an interrupt ([`End::Interrupt`]) has its leader
//! sent SIGINT first, and is killed once the leader has ended or its wait is over.
//!
//! A session is followed by its leader's pid and start token. While the leader runs, the token tells it from a later
//! process at its pid. Once the leader has ended, a process with the session's id is a member: a POSIX kernel gives no new
//! process a pid that is still the id of a session with a member, so the id can pass to another session only once the last
//! member has ended and the pid allocator has come round to it again (Linux and macOS hand pids out in rising order,
//! wrapping at the top). The warden looks at what it follows every second (`LOOK_EVERY`) and lets go of a session whose
//! leader's pid holds another process or that has nothing left, so an id it follows has not been free for longer than that.
//! What leaves the session is not reached: a descendant that leads a session of its own (`setsid`, a daemon), as a
//! process that breaks away from a Windows job, unless its starter names it ([`tie`]).

use std::io;
use std::sync::atomic::AtomicI32;
use std::sync::atomic::Ordering;

/// The write end of the warden's input, or -1 while none is installed.
static TIE: AtomicI32 = AtomicI32::new(-1);

/// For a pre-exec hook: makes the child the leader of a session of its own and names it to the warden, when one is
/// installed. Only async-signal-safe calls, nothing allocated. A warden that is gone fails the start: the child would
/// outlive this process.
pub fn enter_session() -> io::Result<()> {
    // SAFETY: setsid has no memory preconditions.
    if unsafe { libc::setsid() } < 0 {
        return Err(io::Error::last_os_error());
    }
    #[cfg(target_os = "macos")]
    mark_extra_fds_cloexec();
    let fd = TIE.load(Ordering::Acquire);
    if fd < 0 {
        return Ok(());
    }
    let mut line = [0u8; NAME_MAX];
    let len = name_line(std::process::id(), None, &mut line);
    // std resets SIGPIPE to its default before the hooks run: ignored around the write, an input that has no reader fails
    // the start instead of killing the child.
    // SAFETY: signal is async-signal-safe.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
    let written = write_name(fd, &line[..len]);
    // SAFETY: as above.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    written
}

/// Marks every open descriptor above stderr (`fd >= 3`) close-on-exec in the forked child before `exec`.
///
/// On macOS, `std` lacks `pipe2` and sets `FD_CLOEXEC` after `pipe()` (`rust-lang/rust#95584`), so a concurrent
/// `fork()` in that gap can inherit another spawn's exec-error pipe write end without `FD_CLOEXEC` and block that
/// sibling's `Command::spawn()` in `read()` until this child exits. Setting `FD_CLOEXEC` (never `close`) keeps this
/// child's own exec-error pipe alive until `exec` succeeds and skips descriptors that already carry `FD_CLOEXEC`
/// (including guarded fds). Async-signal-safe: stack buffer and raw syscalls only.
#[cfg(target_os = "macos")]
pub(crate) fn mark_extra_fds_cloexec() {
    /// `PROC_PIDLISTFDS` of `sys/proc_info.h`.
    const PROC_PIDLISTFDS: libc::c_int = 1;
    /// `struct proc_fdinfo` of `sys/proc_info.h`.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ProcFdInfo {
        proc_fd: i32,
        _proc_fdtype: u32,
    }

    // 2048 entries = 16 KiB on the stack: covers normal processes in one syscall without touching the heap.
    const STACK_FDS: usize = 2048;
    let mut buf = [std::mem::MaybeUninit::<ProcFdInfo>::uninit(); STACK_FDS];
    let buf_bytes = (STACK_FDS * std::mem::size_of::<ProcFdInfo>()) as libc::c_int;
    // SAFETY: `getpid` and `proc_pidinfo` (a thin `__proc_info` syscall wrapper on Darwin) perform no heap allocation
    // or locking; `buf` is valid for `buf_bytes` bytes.
    let got = unsafe { libc::proc_pidinfo(libc::getpid(), PROC_PIDLISTFDS, 0, buf.as_mut_ptr().cast(), buf_bytes) };
    if got > 0 {
        let count = ((got as usize) / std::mem::size_of::<ProcFdInfo>()).min(STACK_FDS);
        let mut max_seen: libc::c_int = 2;
        for slot in &buf[..count] {
            // SAFETY: the kernel initialized the first `count` `ProcFdInfo` entries.
            let fd = unsafe { slot.assume_init_ref().proc_fd };
            if fd > max_seen {
                max_seen = fd;
            }
            if fd >= 3 {
                set_cloexec_if_missing(fd);
            }
        }
        if count < STACK_FDS {
            return;
        }
        sweep_cloexec_from(max_seen.saturating_add(1));
        return;
    }
    sweep_cloexec_from(3);
}

#[cfg(target_os = "macos")]
fn set_cloexec_if_missing(fd: libc::c_int) {
    // SAFETY: `fcntl(F_GETFD/F_SETFD)` is async-signal-safe and returns `EBADF` for closed descriptors.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        if flags >= 0 && (flags & libc::FD_CLOEXEC) == 0 {
            let _ = libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
        }
    }
}

#[cfg(target_os = "macos")]
fn sweep_cloexec_from(start: libc::c_int) {
    /// macOS `OPEN_MAX` default when `getrlimit` fails.
    const FALLBACK_LIMIT: libc::c_int = 10_240;
    /// Upper bound on the fallback scan so `RLIM_INFINITY` cannot stall a spawn.
    const MAX_SWEEP_FD: libc::rlim_t = 65_536;
    let mut rlim = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: `rlim` is a valid out-parameter and `getrlimit` is async-signal-safe.
    let limit = if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut rlim) } == 0 { rlim.rlim_cur.min(MAX_SWEEP_FD) as libc::c_int } else { FALLBACK_LIMIT };
    for fd in start.max(3)..limit {
        set_cloexec_if_missing(fd);
    }
}

/// How the warden ends a session named to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// Every process of the session is killed at once.
    Kill,
    /// The leader is sent SIGINT, and the session is killed once the leader has ended or this long after the signal: for a
    /// server whose SIGINT is its clean stop. The other sessions are killed meanwhile.
    Interrupt(std::time::Duration),
}

/// Names to the warden, from the process that installed it, the session `pid` leads, to be ended as `end` says: a child
/// that left the session it was started in for one of its own (a server that detaches with `setsid`) then ends with this
/// process too. Nothing is named while no warden is installed.
pub fn tie(pid: u32, end: End) -> io::Result<()> {
    let fd = TIE.load(Ordering::Acquire);
    if fd < 0 {
        return Ok(());
    }
    let wait_ms = match end {
        End::Kill => None,
        End::Interrupt(wait) => Some(u32::try_from(wait.as_millis()).unwrap_or(u32::MAX)),
    };
    let mut line = [0u8; NAME_MAX];
    let len = name_line(pid, wait_ms, &mut line);
    write_name(fd, &line[..len])
}

/// Lets go of the session `pid` leads: it goes on when this process ends. `token` is its leader's start token, where it is
/// known: a session at that pid whose leader is known to be another process stays tied.
pub(crate) fn untie(pid: u32, token: Option<&str>) -> io::Result<()> {
    let fd = TIE.load(Ordering::Acquire);
    if fd < 0 {
        return Ok(());
    }
    write_name(fd, format!("-{pid} {}\n", token.unwrap_or_default()).as_bytes())
}

/// One write of a name to the warden's input, again when interrupted. A name is at most PIPE_BUF bytes, so the write is whole
/// or fails, whatever other processes write at the same time. Async-signal-safe.
fn write_name(fd: i32, name: &[u8]) -> io::Result<()> {
    loop {
        // SAFETY: write is async-signal-safe; `name` outlives it.
        if unsafe { libc::write(fd, name.as_ptr().cast(), name.len()) } >= 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// The longest name: a pid, a space, a wait in milliseconds, a newline.
const NAME_MAX: usize = 22;

/// A name for the warden's input, into `out`: `pid` in decimal, then for a session ended by an interrupt a space and its
/// wait in milliseconds, then a newline; the length. Nothing is allocated.
fn name_line(pid: u32, wait_ms: Option<u32>, out: &mut [u8; NAME_MAX]) -> usize {
    let mut at = put_decimal(pid, out, 0);
    if let Some(wait_ms) = wait_ms {
        out[at] = b' ';
        at = put_decimal(wait_ms, out, at + 1);
    }
    out[at] = b'\n';
    at + 1
}

/// `n` in decimal into `out` from `at`; the position after it.
fn put_decimal(n: u32, out: &mut [u8], at: usize) -> usize {
    let mut digits = [0u8; 10];
    let (mut rest, mut count) = (n, 0);
    loop {
        digits[count] = b'0' + (rest % 10) as u8;
        rest /= 10;
        count += 1;
        if rest == 0 {
            break;
        }
    }
    for (offset, digit) in digits[..count].iter().rev().enumerate() {
        out[at + offset] = *digit;
    }
    at + count
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use watch::Followed;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use watch::install;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use watch::serve;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod watch {
    use std::collections::HashMap;
    use std::collections::HashSet;
    use std::io::Read;
    use std::io::Write;
    use std::os::fd::AsFd;
    use std::os::fd::AsRawFd;
    use std::os::fd::IntoRawFd;
    use std::os::unix::process::CommandExt;
    use std::time::Duration;
    use std::time::Instant;

    use super::*;
    use crate::osproc::OsReader;
    use crate::osproc::OsSignals;
    use crate::tree::Identity;
    use crate::tree::Reader;
    use crate::tree::Row;
    use crate::tree::Signals;
    use crate::tree::Table;

    /// How often the followed sessions are looked at. The leader's start token settles every case in which a process holds
    /// the session's id as its pid: it is the named leader, or another process, which means the session emptied and is let
    /// go, never killed. It cannot settle a session whose leader has ended and whose id only members hold: those may be of
    /// another session if this one emptied, the pid allocator came round to the id again (it hands pids out in rising order
    /// and skips those in use), and the new process there made a session of its own and ended before its members did.
    /// Looking every second lets an emptied session go within a second, so that takes about `pid_max` process starts in
    /// that second (32 768 is the kernel's default, about 33 000 starts; systemd raises it to 4 194 304 on 64-bit systems;
    /// macOS wraps at 99 999) and the owner ending before the next look. It is made unlikely, not impossible.
    const LOOK_EVERY: Duration = Duration::from_secs(1);

    /// How often a leader sent SIGINT is looked at while its end is waited for, as the core's own stop looks at the
    /// postmaster it stopped.
    const ENDED_POLL: Duration = Duration::from_millis(50);

    /// Starts the warden as `program args…`, a program that runs [`serve`], and ties to this process every child started
    /// after it through [`enter_session`]. Called once, before the first child.
    pub fn install(program: &std::path::Path, args: &[&str]) -> io::Result<()> {
        // Both ends close on exec: no child holds the write end, so the input ends when this process does.
        let (input, tie) = std::io::pipe()?;
        let mut command = std::process::Command::new(program);
        command.args(args).stdin(input).stdout(std::process::Stdio::null());
        // A session of its own: what a terminal sends this process's group does not end the warden first.
        // SAFETY: the hook only calls the async-signal-safe setsid.
        unsafe {
            command.pre_exec(|| if libc::setsid() < 0 { Err(io::Error::last_os_error()) } else { Ok(()) });
        }
        let mut warden = command.spawn()?;
        drop(command);
        TIE.store(tie.into_raw_fd(), Ordering::Release);
        std::thread::Builder::new().name("mixdog-warden".to_owned()).spawn(move || {
            let status = warden.wait();
            let _ = writeln!(
                std::io::stderr(),
                "[mixdog-spawn] the warden ended before its owner ({status:?}): a child started from now on fails to start, nothing would end it with this process"
            );
        })?;
        Ok(())
    }

    /// The warden's program: follows the sessions its owner's children name until its input ends, then ends them (the
    /// module's doc). Fails when the process table cannot be read at the end.
    pub fn serve() -> std::process::ExitCode {
        let ended = std::io::stdin().as_fd().try_clone_to_owned().and_then(|input| watch(std::fs::File::from(input)));
        match ended {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                let _ = writeln!(std::io::stderr(), "mixdogd warden: {error}");
                std::process::ExitCode::FAILURE
            }
        }
    }

    /// A session as it was named: its id, which is its leader's pid, the leader's start token if the leader could still be
    /// read then, and the wait of an [`End::Interrupt`].
    struct Session {
        sid: u32,
        token: Option<String>,
        interrupt: Option<Duration>,
    }

    /// Sessions followed by a process that ends none of them.
    pub(crate) struct Followed(Vec<Session>);

    impl Followed {
        /// Each by its id and its leader's start token, if that was read when it was recorded.
        pub(crate) fn of(sessions: impl Iterator<Item = (u32, Option<String>)>) -> Self {
            Self(sessions.map(|(sid, token)| Session { sid, token, interrupt: None }).collect())
        }

        /// Whether any still holds a process, looked at now.
        pub(crate) fn any_left(&mut self) -> bool {
            look(&mut self.0);
            !self.0.is_empty()
        }
    }

    pub(super) fn watch(mut input: impl Read + AsFd) -> io::Result<()> {
        let mut followed: Vec<Session> = Vec::new();
        let mut line: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut next_look = Instant::now();
        loop {
            // With nothing followed nothing needs looking at: the wait is for the next name or the end.
            let wait =
                if followed.is_empty() { -1 } else { i32::try_from(next_look.saturating_duration_since(Instant::now()).as_millis()).unwrap_or(i32::MAX) };
            let mut ready = libc::pollfd { fd: input.as_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // A wait that fails (an interrupt, a passing lack of memory) is waited again.
            // SAFETY: one pollfd, alive across the call.
            if unsafe { libc::poll(&mut ready, 1, wait) } > 0 {
                // A read that fails ends the following as the end of the input does: nothing more can be named.
                match input.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => named(&chunk[..read], &mut line, &mut followed),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            if Instant::now() >= next_look {
                look(&mut followed);
                next_look = Instant::now() + LOOK_EVERY;
            }
        }
        end(&followed)
    }

    /// Follows the session named by each line `bytes` ends, or lets go of the one a `-` stands before ([`untie`]); `line` holds
    /// what came of a line not ended yet.
    fn named(bytes: &[u8], line: &mut Vec<u8>, followed: &mut Vec<Session>) {
        for &byte in bytes {
            if byte != b'\n' {
                line.push(byte);
                continue;
            }
            let text = std::str::from_utf8(line).ok();
            if let Some((untied, token)) = text.and_then(|text| text.strip_prefix('-')?.split_once(' ')) {
                let same = |session: &Session| token.is_empty() || session.token.as_ref().is_none_or(|named| named == token);
                followed.retain(|session| untied.parse() != Ok(session.sid) || !same(session));
            }
            let parsed = text.and_then(|text| {
                let (pid, wait_ms) = match text.split_once(' ') {
                    Some((pid, wait_ms)) => (pid, Some(wait_ms.parse::<u64>().ok()?)),
                    None => (text, None),
                };
                Some((pid.parse::<u32>().ok()?, wait_ms.map(Duration::from_millis)))
            });
            if let Some((sid, interrupt)) = parsed {
                followed.push(Session { sid, token: OsReader::identity(sid), interrupt });
            }
            line.clear();
        }
    }

    /// Lets go of the sessions that have ended. The table is read only for a session whose leader is gone; a row or a table
    /// that cannot be read lets nothing go.
    fn look(followed: &mut Vec<Session>) {
        let mut members: Option<Option<HashMap<u32, Vec<Identity>>>> = None;
        followed.retain(|session| {
            let Ok(leader) = OsReader.row(session.sid) else { return true };
            held(session, leader, || {
                members
                    .get_or_insert_with(|| OsReader.table().ok().map(|table| sessions(&table)))
                    .as_ref()
                    .is_none_or(|members| members.contains_key(&session.sid))
            })
        });
    }

    /// Every readable process by its session id.
    fn sessions(table: &Table) -> HashMap<u32, Vec<Identity>> {
        let mut sessions: HashMap<u32, Vec<Identity>> = HashMap::new();
        for proc in table.procs() {
            // SAFETY: getsid has no memory preconditions.
            let sid = unsafe { libc::getsid(proc.pid as libc::pid_t) };
            if sid > 0 {
                sessions.entry(sid as u32).or_default().push(Identity { pid: proc.pid, token: proc.token.clone() });
            }
        }
        sessions
    }

    /// Whether `session` may still hold a process, from the row of its leader's pid: the leader is the process that was named,
    /// or is gone and something still has the session's id (`occupied`). Another process at the leader's pid means the session
    /// emptied first.
    fn held(session: &Session, leader: Row, occupied: impl FnOnce() -> bool) -> bool {
        match leader {
            Row::Readable(proc) => session.token.as_ref() == Some(&proc.token),
            Row::Absent | Row::Unreadable => occupied(),
        }
    }

    /// Ends the held sessions: the leader of each one named to end by an interrupt is sent SIGINT, every other session is
    /// killed, then each interrupted leader is waited for until it has ended or its wait is over, and its session is killed.
    /// A session whose leader is gone, or could not be signalled, is killed at once.
    fn end(followed: &[Session]) -> io::Result<()> {
        let table: Table = OsReader.table()?;
        let sessions = sessions(&table);
        let held: Vec<&Session> = followed.iter().filter(|session| held(session, table.row(session.sid), || sessions.contains_key(&session.sid))).collect();
        let interrupted: Vec<(&Session, Instant)> = held
            .iter()
            .filter_map(|session| {
                let wait = session.interrupt?;
                interrupt(session).then(|| (*session, Instant::now() + wait))
            })
            .collect();
        let at_once: HashSet<u32> = held.iter().map(|session| session.sid).filter(|sid| !interrupted.iter().any(|(session, _)| session.sid == *sid)).collect();
        kill_sessions(&at_once)?;
        for (session, until) in &interrupted {
            while leader_runs(session) {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                std::thread::sleep(ENDED_POLL.min(left));
            }
        }
        kill_sessions(&interrupted.iter().map(|(session, _)| session.sid).collect())
    }

    /// SIGINT to the session's leader, sent only once its row, read right before, shows the process that was named (as a
    /// kill by identity is checked); whether it was sent.
    fn interrupt(session: &Session) -> bool {
        matches!(OsReader.row(session.sid), Ok(Row::Readable(proc)) if session.token.as_ref() == Some(&proc.token))
            // SAFETY: a signal to the pid whose row just showed the named leader.
            && unsafe { libc::kill(session.sid as libc::pid_t, libc::SIGINT) } == 0
    }

    /// Whether the named leader still runs: its row shows its token, or cannot be read.
    fn leader_runs(session: &Session) -> bool {
        match OsReader.row(session.sid) {
            Ok(Row::Readable(proc)) => session.token.as_ref() == Some(&proc.token),
            Ok(Row::Absent) => false,
            Ok(Row::Unreadable) | Err(_) => true,
        }
    }

    /// Kills every process of the sessions `held`, round after round until a table shows none that was not signalled yet: a
    /// process forked by a member before the member's kill shows in the next round. One signalled that has not ended yet
    /// (in an uninterruptible wait, or not ours to signal) is not waited for.
    fn kill_sessions(held: &HashSet<u32>) -> io::Result<()> {
        if held.is_empty() {
            return Ok(());
        }
        let mut signalled: HashSet<Identity> = HashSet::new();
        loop {
            let sessions = sessions(&OsReader.table()?);
            let members: Vec<Identity> =
                held.iter().filter_map(|sid| sessions.get(sid)).flatten().filter(|member| !signalled.contains(*member)).cloned().collect();
            if members.is_empty() {
                return Ok(());
            }
            for member in members {
                OsSignals.kill_identified(&member);
                signalled.insert(member);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests that hold the warden's input, one at a time.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// The defect this catches: a server tied to stop on SIGINT (the memory's PostgreSQL) was killed at once when its owner
    /// ended, losing what its clean stop keeps.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn an_interrupted_session_gets_its_sigint_and_is_killed_only_after_its_wait() {
        use std::io::BufRead;
        use std::os::fd::IntoRawFd;
        use std::os::unix::process::CommandExt;
        use std::os::unix::process::ExitStatusExt;

        let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (input, tie_end) = std::io::pipe().unwrap();
        TIE.store(tie_end.into_raw_fd(), Ordering::Release);
        let warden = std::thread::spawn(move || watch::watch(input));
        let leader = |script: &str| {
            let mut shell = std::process::Command::new("sh");
            shell.args(["-c", script]).stdout(std::process::Stdio::piped());
            // SAFETY: the hook only calls the async-signal-safe setsid.
            unsafe { shell.pre_exec(|| if libc::setsid() < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }) };
            let mut shell = shell.spawn().unwrap();
            // A SIGINT that came before the trap would end the shell the default way.
            let mut set = String::new();
            std::io::BufReader::new(shell.stdout.take().unwrap()).read_line(&mut set).unwrap();
            assert_eq!(set, "set\n", "the shell set its trap");
            shell
        };
        let mut stops = leader("trap 'exit 7' INT; echo set; while :; do sleep 0.1; done");
        let mut ignores = leader("trap '' INT; echo set; while :; do sleep 0.1; done");
        tie(stops.id(), End::Interrupt(std::time::Duration::from_secs(30))).unwrap();
        tie(ignores.id(), End::Interrupt(std::time::Duration::from_millis(300))).unwrap();
        // The owner's end: the last writer of the warden's input closes.
        // SAFETY: the descriptor is the write end stored above, closed once.
        unsafe { libc::close(TIE.swap(-1, Ordering::AcqRel)) };
        warden.join().unwrap().unwrap();
        assert_eq!(stops.wait().unwrap().code(), Some(7), "the leader stopped on its SIGINT");
        assert_eq!(ignores.wait().unwrap().signal(), Some(libc::SIGKILL), "a leader still running after its wait was killed");
    }

    /// The defect this catches: a child of a process that aborted kept running, with the background job it started.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_tied_session_and_its_background_job_end_when_the_owner_is_gone() {
        use std::io::BufRead;
        use std::io::Read;
        use std::os::fd::IntoRawFd;
        use std::os::unix::process::CommandExt;
        use std::os::unix::process::ExitStatusExt;

        let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (input, tie) = std::io::pipe().unwrap();
        TIE.store(tie.into_raw_fd(), Ordering::Release);
        let warden = std::thread::spawn(move || watch::watch(input));
        let mut shell = std::process::Command::new("sh");
        // `exec` keeps the leader running even if the background job is killed first.
        shell.args(["-c", "sleep 600 & echo $!; exec sleep 600"]).stdout(std::process::Stdio::piped());
        // SAFETY: the hook is enter_session, async-signal-safe.
        unsafe { shell.pre_exec(enter_session) };
        let mut shell = shell.spawn().unwrap();
        let mut output = std::io::BufReader::new(shell.stdout.take().unwrap());
        let mut job = String::new();
        output.read_line(&mut job).unwrap();
        let job: libc::pid_t = job.trim().parse().unwrap();
        // The owner's end: the last writer of the warden's input closes.
        // SAFETY: the descriptor is the write end stored above, closed once.
        unsafe { libc::close(TIE.swap(-1, Ordering::AcqRel)) };
        warden.join().unwrap().unwrap();
        // The background job holds the shell's output too: the output ends when both have ended.
        let (done, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || drop(done.send(output.read_to_end(&mut Vec::new()))));
        if ended.recv_timeout(std::time::Duration::from_secs(10)).is_err() {
            // SAFETY: a signal to the job this test started.
            unsafe { libc::kill(job, libc::SIGKILL) };
            let _ = shell.kill();
            let _ = shell.wait();
            panic!("the tied session outlived its owner");
        }
        assert_eq!(shell.wait().unwrap().signal(), Some(libc::SIGKILL), "the session's leader was killed");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_session_let_go_of_goes_on_after_its_owner() {
        use std::os::fd::IntoRawFd;
        use std::os::unix::process::CommandExt;
        use std::os::unix::process::ExitStatusExt;

        let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (input, tie_end) = std::io::pipe().unwrap();
        TIE.store(tie_end.into_raw_fd(), Ordering::Release);
        let warden = std::thread::spawn(move || watch::watch(input));
        let start = || {
            let mut sleep = std::process::Command::new("sleep");
            // SAFETY: the hook is enter_session, async-signal-safe.
            unsafe { sleep.arg("600").pre_exec(enter_session) };
            sleep.spawn().unwrap()
        };
        let (mut left, mut tied) = (start(), start());
        let token = crate::osproc::OsReader::identity(left.id()).unwrap();
        untie(left.id(), Some(&token)).unwrap();
        // The pid of a session that ended, now this one's.
        untie(tied.id(), Some("another")).unwrap();
        // The owner's end: the last writer of the warden's input closes.
        // SAFETY: the descriptor is the write end stored above, closed once.
        unsafe { libc::close(TIE.swap(-1, Ordering::AcqRel)) };
        warden.join().unwrap().unwrap();
        assert_eq!(tied.wait().unwrap().signal(), Some(libc::SIGKILL));
        let running = left.try_wait().unwrap().is_none();
        let mut followed = watch::Followed::of(std::iter::once((left.id(), crate::osproc::OsReader::identity(left.id()))));
        let seen = followed.any_left();
        left.kill().unwrap();
        left.wait().unwrap();
        assert!(running && seen, "the session let go of still runs, and is followed");
        assert!(!followed.any_left(), "a session that ended is followed no longer");
    }

    /// What a command that ended by itself left is let go of once, after this program's own program among it has ended, and not at
    /// all while one may run.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn a_session_is_let_go_of_once_and_never_with_an_own_program_in_it() {
        use std::io::Read;
        use std::os::fd::IntoRawFd;
        use std::os::unix::process::CommandExt;
        use std::sync::Arc;

        let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let sleep = std::env::split_paths(&std::env::var_os("PATH").unwrap()).map(|dir| dir.join("sleep")).find(|path| path.is_file()).unwrap();
        let own = Arc::new(crate::left::OwnFolders(vec![sleep]));
        let nothing_own = Arc::new(crate::left::OwnFolders(Vec::new()));
        // The third starts its own program again whenever it ends.
        let cases = [("sleep 600 &", nothing_own, 1), ("sleep 600 & tail -f /dev/null &", own.clone(), 1), ("(while :; do sleep 600; done) &", own, 0)];
        for (script, own, untied) in cases {
            let (mut names, tie_end) = std::io::pipe().unwrap();
            TIE.store(tie_end.into_raw_fd(), Ordering::Release);
            let mut shell = std::process::Command::new("sh");
            shell.args(["-c", &format!("{script} command sleep 0.3")]);
            // SAFETY: the hook is enter_session, async-signal-safe.
            unsafe { shell.pre_exec(enter_session) };
            let mut shell = shell.spawn().unwrap();
            let containment = Arc::new(crate::Containment::create(false, false).unwrap());
            containment.adopt(shell.id());
            // SAFETY: a wait that leaves the child for its reaper; the out struct lives across the call.
            unsafe {
                let mut info: libc::siginfo_t = std::mem::zeroed();
                assert_eq!(libc::waitid(libc::P_PID, shell.id() as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT), 0);
            }
            containment.root_exited();
            containment.leave(&own);
            shell.wait().unwrap();
            containment.root_reaped();
            containment.clone().end_own(own, Vec::new()).await;
            // SAFETY: the group this test started, held by what is left of it; then the write end stored above, closed once.
            unsafe {
                libc::kill(-(shell.id() as libc::pid_t), libc::SIGKILL);
                libc::close(TIE.swap(-1, Ordering::AcqRel));
            }
            let mut told = String::new();
            names.read_to_string(&mut told).unwrap();
            assert_eq!(told.lines().filter(|line| line.starts_with('-')).count(), untied, "{script}: {told:?}");
        }
    }

    /// The defect this catches: on macOS (`pre_exec` disables `posix_spawn` and there is no `pipe2`), a sibling spawn's
    /// `pipe()` created a write end without `FD_CLOEXEC` before `fcntl` ran. A concurrent child forked in that gap
    /// inherited the write end across `exec`, blocking the sibling's `Command::spawn()` in `read()` until this child
    /// exited.
    #[cfg(target_os = "macos")]
    #[test]
    fn enter_session_marks_inherited_descriptors_close_on_exec() {
        use std::io::BufRead;
        use std::os::fd::AsRawFd;
        use std::os::fd::FromRawFd;
        use std::os::fd::OwnedFd;
        use std::os::unix::process::CommandExt;

        let _serial = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut fds: [libc::c_int; 2] = [0; 2];
        // SAFETY: `fds` is a valid 2-element out-array.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0, "pipe: {}", io::Error::last_os_error());
        // SAFETY: fresh descriptors owned only here; left without `FD_CLOEXEC` to model the `pipe()`/`fcntl()` gap.
        let (leak_rd, leak_wr) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        assert!(leak_wr.as_raw_fd() >= 3);

        let mut child_cmd = std::process::Command::new("sh");
        child_cmd
            .args(["-c", "printf 'ready\\n'; cat"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        // SAFETY: `enter_session` only performs async-signal-safe syscalls.
        unsafe {
            child_cmd.pre_exec(enter_session);
        }
        let mut child = child_cmd.spawn().expect("child spawns");
        drop(leak_wr);

        let mut ready = String::new();
        std::io::BufReader::new(child.stdout.take().expect("piped stdout")).read_line(&mut ready).expect("read ready");
        assert_eq!(ready, "ready\n");

        // SAFETY: `leak_rd` is open; `F_GETFL`/`F_SETFL` with `O_NONBLOCK` are standard descriptor operations.
        let rd_flags = unsafe { libc::fcntl(leak_rd.as_raw_fd(), libc::F_GETFL) };
        assert!(rd_flags >= 0, "fcntl F_GETFL: {}", io::Error::last_os_error());
        assert_eq!(unsafe { libc::fcntl(leak_rd.as_raw_fd(), libc::F_SETFL, rd_flags | libc::O_NONBLOCK) }, 0, "fcntl F_SETFL: {}", io::Error::last_os_error());
        let mut byte = 0u8;
        let read_result = loop {
            // SAFETY: `leak_rd` is open and `byte` is a live 1-byte buffer.
            let n = unsafe { libc::read(leak_rd.as_raw_fd(), std::ptr::from_mut(&mut byte).cast(), 1) };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                break Err(err);
            }
            break Ok(n);
        };

        drop(child.stdin.take());
        let _ = child.kill();
        let _ = child.wait();

        assert!(matches!(read_result, Ok(0)), "expected immediate EOF on sibling pipe after child exec, got {read_result:?} (child still held unflagged fd)");

        // `enter_session` must mark descriptors `FD_CLOEXEC` without closing `std`'s own exec-error pipe.
        let mut missing = std::process::Command::new("/nonexistent/mixdog-warden-exec-error-check");
        // SAFETY: `enter_session` only performs async-signal-safe syscalls.
        unsafe {
            missing.pre_exec(enter_session);
        }
        let err = missing.spawn().expect_err("missing binary must report exec error");
        assert_eq!(err.kind(), io::ErrorKind::NotFound, "exec error lost: {err:?}");
    }
}
