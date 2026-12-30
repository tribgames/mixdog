//! Process and socket facts from the OS tables (LR §3.1): whether a pid names
//! a running process, its identity (pid, start time) and whether it owns a
//! LISTEN socket on a loopback port. Nothing here probes a port or times out.
//! The core's verdicts read them (`mixdog_app_server_daemon::verdict`), and so
//! does a launcher, which holds no core.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod windows;

use std::io;
use std::net::IpAddr;
use std::net::SocketAddr;
use std::path::PathBuf;

#[cfg(target_os = "linux")]
use linux as sys;
#[cfg(target_os = "macos")]
use macos as sys;
#[cfg(windows)]
use windows as sys;

/// A process by (pid, start time): the pid alone may name another process once it is reused.
/// `start_ms` is the OS start time in Unix ms; 0 when the OS denies it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ProcessIdentity {
    pub pid: u32,
    pub start_ms: u64,
}

/// What the user is shown for a blocked verdict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessInfo {
    pub identity: ProcessIdentity,
    pub image: Option<PathBuf>,
    pub command_line: Option<String>,
}

pub trait ProcessTable: Send + Sync {
    /// The running process `pid` names; `None` when there is none (never
    /// existed, exited, a zombie, or not a valid pid on this OS).
    fn query(&self, pid: u64) -> io::Result<Option<ProcessInfo>>;
    /// Whether `pid` owns a LISTEN socket on 127.0.0.1:`port`.
    fn listens(&self, pid: u32, port: u16) -> io::Result<bool>;
}

/// The OS process and socket tables.
pub struct OsProcessTable;

/// Valid pids: Windows uses the full `u32` range, Unix `pid_t` is a positive `i32`.
fn os_pid(pid: u64) -> Option<u32> {
    #[cfg(windows)]
    let max = u64::from(u32::MAX);
    #[cfg(unix)]
    let max = i32::MAX as u64;
    (pid > 0 && pid <= max).then_some(pid as u32)
}

impl ProcessTable for OsProcessTable {
    fn query(&self, pid: u64) -> io::Result<Option<ProcessInfo>> {
        match os_pid(pid) {
            Some(pid) => sys::query(pid),
            None => Ok(None),
        }
    }

    fn listens(&self, pid: u32, port: u16) -> io::Result<bool> {
        sys::listens(pid, port)
    }
}

/// Who has the other end of a connection.
#[derive(Debug, PartialEq, Eq)]
pub enum Holders {
    /// The processes that hold it, or, where the system tells which connections wait to be accepted, those it waits for. Empty
    /// when that is not known for certain.
    Known(Vec<u32>),
    /// No process has accepted it that can be seen, so another than the ones named, which listen where it waits, may have got it.
    Waiting(Vec<u32>),
}

/// The processes at the end `theirs` of the loopback connection whose other end, `ours`, this process has. `likely` is looked at
/// first, and alone named when it holds the end: finding a holder anew reads every process on macOS and Linux.
pub fn holders(theirs: SocketAddr, ours: SocketAddr, likely: Option<u32>) -> io::Result<Holders> {
    sys::holders(theirs, ours, likely)
}

/// A TCP socket of the system's tables: its own end, the other one, and what names its owner.
struct TcpRow<O> {
    local: SocketAddr,
    /// None while it listens.
    remote: Option<SocketAddr>,
    /// None where the system does not say.
    owner: Option<O>,
}

/// [`holders`] by the system's sockets `rows`. The connection's own end tells. While the system names no owner of that, the
/// listeners the connection can wait at do; at which of several it waits is not told, so each has to be known. `processes` finds
/// those that hold the sockets it is given, each with the one it holds.
fn holding<O: Copy + PartialEq>(
    rows: &[TcpRow<O>],
    theirs: SocketAddr,
    ours: SocketAddr,
    processes: impl FnOnce(&[O]) -> io::Result<Vec<(u32, O)>>,
) -> io::Result<Holders> {
    // An IPv4 connection to a socket of both families shows as either.
    let plain = |end: SocketAddr| (end.ip().to_canonical(), end.port());
    let ends: Vec<_> = rows.iter().filter(|row| plain(row.local) == plain(theirs) && row.remote.map(plain) == Some(plain(ours))).collect();
    let mut sockets: Vec<Option<O>> = ends.iter().map(|row| row.owner).filter(Option::is_some).collect();
    if sockets.is_empty() {
        let listen = |wanted: &dyn Fn(IpAddr) -> bool| {
            let at = |row: &&TcpRow<O>| row.remote.is_none() && row.local.port() == theirs.port() && wanted(row.local.ip().to_canonical());
            rows.iter().filter(at).map(|row| row.owner).collect::<Vec<_>>()
        };
        sockets = listen(&|ip| ip == theirs.ip().to_canonical());
        if sockets.is_empty() {
            sockets = listen(&|ip| ip.is_unspecified() && (ip.is_ipv6() || theirs.is_ipv4()));
        }
    }
    let Some(sockets) = sockets.into_iter().collect::<Option<Vec<O>>>().filter(|sockets| !sockets.is_empty()) else { return Ok(Holders::Known(Vec::new())) };
    let held = processes(&sockets)?;
    if !sockets.iter().all(|socket| held.iter().any(|(_, held)| held == socket)) {
        return Ok(Holders::Known(Vec::new()));
    }
    let mut pids: Vec<u32> = held.into_iter().map(|(pid, _)| pid).collect();
    pids.sort_unstable();
    pids.dedup();
    Ok(if ends.is_empty() { Holders::Waiting(pids) } else { Holders::Known(pids) })
}

/// This process's identity (discovery `processStartTime`).
pub fn current_identity() -> io::Result<ProcessIdentity> {
    sys::query(std::process::id())?.map(|info| info.identity).ok_or_else(|| io::Error::other("own process not in the process table"))
}

/// The start time of the process `pid` currently names, if it runs.
#[cfg(unix)]
pub fn start_ms(pid: u32) -> io::Result<Option<u64>> {
    Ok(sys::query(pid)?.map(|info| info.identity.start_ms))
}

/// What the system keeps of the start of the process `pid` names, whichever user's it is: the same for the process's whole life,
/// however the clock is set, and another for a later process of the same id. `None` for one known to have ended; an error where the
/// system does not tell.
pub fn start_mark(pid: u32) -> io::Result<Option<String>> {
    sys::start_mark(pid)
}

/// Whether `pid` may still be running (`isPidAlive`): only a table that answers "no such process" proves it gone. A table that
/// cannot answer proves nothing, so the process counts as alive and its files are kept. A recycled pid is told apart from its
/// old holder by nothing: it reads as alive, which keeps a dead writer's temp, never removes a live one's.
pub fn pid_alive(table: &dyn ProcessTable, pid: u32) -> bool {
    table.query(u64::from(pid)).map_or(true, |info| info.is_some())
}

#[cfg(test)]
mod tests {
    use super::Holders::Known;
    use super::Holders::Waiting;
    use super::*;

    #[test]
    fn every_users_process_has_a_start_mark_of_its_own() {
        let own = start_mark(std::process::id()).unwrap();
        assert_eq!(start_mark(std::process::id()).unwrap(), own);
        // The system's own first process, which this user may not open.
        let first = start_mark(if cfg!(windows) { 4 } else { 1 }).unwrap();
        assert!(own.is_some() && first.is_some() && first != own);
    }

    /// Sockets by number, each held by the process of ten times that number; the ones above 9 by none that can be seen.
    #[test]
    fn a_connection_is_of_the_process_at_its_own_end_or_of_no_known_one() {
        let end = |text: &str| text.parse::<SocketAddr>().unwrap();
        let row = |local: &str, remote: Option<&str>, owner: Option<u32>| TcpRow { local: end(local), remote: remote.map(end), owner };
        let listens = |local: &str, owner: u32| row(local, None, Some(owner));
        let (v4, v6) = (["127.0.0.1:80", "127.0.0.1:5000"], ["[::1]:80", "[::1]:5000"]);
        let accepted = |[theirs, ours]: [&str; 2], owner: u32| row(theirs, Some(ours), Some(owner));
        let waits = |[theirs, ours]: [&str; 2]| row(theirs, Some(ours), None);
        let hidden = |local: &str| row(local, None, None);
        for (what, rows, [theirs, ours], expected) in [
            ("accepted beside a wildcard of another", vec![listens("0.0.0.0:80", 1), listens("127.0.0.1:80", 2), accepted(v4, 2)], v4, Known(vec![20])),
            ("accepted by one who is not seen", vec![listens("0.0.0.0:80", 1), accepted(v4, 11)], v4, Known(vec![])),
            ("accepted by one whose sockets are hidden, or not yet", vec![listens("0.0.0.0:80", 1), accepted(v6, 1)], v4, Waiting(vec![10])),
            ("the same beside the visible one at the very address", vec![listens("0.0.0.0:80", 1), listens("127.0.0.1:80", 2)], v4, Waiting(vec![20])),
            ("the same where all that can be seen is of IPv4", vec![listens("0.0.0.0:80", 1)], v6, Known(vec![])),
            (
                "the IPv6 socket's own end, told as IPv4 mapped",
                vec![listens("[::]:80", 1), row("[::ffff:127.0.0.1]:80", Some("[::ffff:127.0.0.1]:5000"), Some(1))],
                v4,
                Known(vec![10]),
            ),
            ("waiting at the very address", vec![listens("0.0.0.0:80", 1), listens("127.0.0.1:80", 2), waits(v4)], v4, Known(vec![20])),
            ("waiting there at one not seen", vec![listens("0.0.0.0:80", 1), listens("127.0.0.1:80", 11), waits(v4)], v4, Known(vec![])),
            ("waiting there at one without an owner", vec![listens("0.0.0.0:80", 1), hidden("127.0.0.1:80"), waits(v4)], v4, Known(vec![])),
            ("waiting at a wildcard or one of IPv6 alone", vec![listens("0.0.0.0:80", 1), listens("[::]:80", 2), waits(v4)], v4, Known(vec![10, 20])),
            ("one of those not seen", vec![listens("0.0.0.0:80", 1), listens("[::]:80", 11), waits(v4)], v4, Known(vec![])),
            ("an IPv6 connection never waits at one of IPv4", vec![listens("0.0.0.0:80", 11), listens("[::]:80", 2), waits(v6)], v6, Known(vec![20])),
            ("waiting at one of two that share the port", vec![listens("127.0.0.1:80", 1), listens("127.0.0.1:80", 2), waits(v4)], v4, Known(vec![10, 20])),
            ("one of the two not seen", vec![listens("127.0.0.1:80", 1), listens("127.0.0.1:80", 11), waits(v4)], v4, Known(vec![])),
            ("nothing listens any more", vec![listens("127.0.0.1:81", 1), waits(v4)], v4, Known(vec![])),
        ] {
            let processes = |sockets: &[u32]| Ok(sockets.iter().filter(|socket| **socket < 10).map(|socket| (socket * 10, *socket)).collect());
            assert_eq!(holding(&rows, end(theirs), end(ours), processes).unwrap(), expected, "{what}");
        }
    }
}
