//! Who the app a core ends with is (`serve --owner-stdin`, `/mgmt/handoff`, `/mgmt/adopt`): a process by its pid and the creation time
//! the OS keeps for it, read while that process provably runs, so the exit wait on that identity is that very process's.

use std::io;
use std::net::SocketAddr;

use crate::verdict::ProcessIdentity;

/// The process `pid` names, by the identity the OS reports its exit on; `None` when no process has the number.
#[cfg(any(windows, test))]
pub(super) fn identity(pid: u32) -> io::Result<Option<ProcessIdentity>> {
    use crate::verdict::OsProcessTable;
    use crate::verdict::ProcessTable;
    match OsProcessTable.query(u64::from(pid))? {
        // The OS hid its start time: no wait could tell it from a later process with its number.
        Some(info) if info.identity.start_ms == 0 => {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("the start time of process {pid} is not readable")))
        }
        found => Ok(found.map(|info| info.identity)),
    }
}

/// The launcher of this core: the process that created its stdin pipe and holds the other end. Its identity is read while that end is
/// open, so the number still named it; `None` once it closed (the launcher ended).
#[cfg(windows)]
pub fn launcher() -> io::Result<Option<ProcessIdentity>> {
    use mixdog_launch::process::windows::pipe_open;
    use mixdog_launch::process::windows::pipe_server;
    let stdin = std::io::stdin();
    let found = identity(pipe_server(&stdin)?)?;
    Ok(if pipe_open(&stdin)? { found } else { None })
}

#[cfg(not(windows))]
pub fn launcher() -> io::Result<Option<ProcessIdentity>> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "an owning launcher is read from its stdin pipe on Windows only"))
}

/// The process at the far end of the loopback connection from `peer` to `local` that this core accepted. The OS TCP table names the
/// process that owns that connection; read again after its start time, it still names it, and a process that ended takes its
/// connections with it, so the identity is that live process's. `None` when no process holds the connection.
#[cfg(windows)]
pub fn caller(peer: SocketAddr, local: SocketAddr) -> io::Result<Option<ProcessIdentity>> {
    let (SocketAddr::V4(peer), SocketAddr::V4(local)) = (peer, local) else {
        return Ok(None);
    };
    let owner = || mixdog_launch::process::windows::connection_owner(peer, local);
    let Some(pid) = owner()? else {
        return Ok(None);
    };
    let found = identity(pid)?;
    Ok(if owner()? == Some(pid) { found } else { None })
}

#[cfg(not(windows))]
pub fn caller(_peer: SocketAddr, _local: SocketAddr) -> io::Result<Option<ProcessIdentity>> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "a loopback caller is identified on Windows only"))
}
