//! Linux: `/proc/<pid>/stat` (state and start time), and LISTEN sockets matched
//! by inode between `/proc/net/tcp` and `/proc/<pid>/fd`.

#![allow(clippy::disallowed_methods, reason = "procfs reads back the synchronous process table, queried by the startup gate and the exit wait")]

use std::fs;
use std::io;
use std::net::IpAddr;
use std::net::SocketAddr;

use super::Holders;
use super::ProcessIdentity;
use super::ProcessInfo;
use super::TcpRow;

fn boot_ms() -> io::Result<u64> {
    let stat = fs::read_to_string("/proc/stat")?;
    stat.lines()
        .find_map(|line| line.strip_prefix("btime "))
        .and_then(|secs| secs.trim().parse::<u64>().ok())
        .map(|secs| secs * 1000)
        .ok_or_else(|| io::Error::other("/proc/stat has no btime"))
}

fn clock_ticks() -> io::Result<u64> {
    // SAFETY: sysconf has no preconditions.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if ticks > 0 { Ok(ticks as u64) } else { Err(io::Error::last_os_error()) }
}

pub(super) fn query(pid: u32) -> io::Result<Option<ProcessInfo>> {
    let stat = match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error) if matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ESRCH)) => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    // Fields after the parenthesised command name start at field 3 (state);
    // field 22 is the start time in clock ticks since boot.
    let rest = stat.rfind(')').map(|close| &stat[close + 1..]).unwrap_or_default();
    let fields: Vec<&str> = rest.split_whitespace().collect();
    if matches!(fields.first(), Some(&("Z" | "X" | "x"))) {
        return Ok(None);
    }
    let ticks = fields.get(19).and_then(|value| value.parse::<u64>().ok()).ok_or_else(|| io::Error::other(format!("unparseable /proc/{pid}/stat")))?;
    let start_ms = boot_ms()? + ticks * 1000 / clock_ticks()?;
    let image = fs::read_link(format!("/proc/{pid}/exe")).ok();
    let command_line = fs::read(format!("/proc/{pid}/cmdline"))
        .ok()
        .filter(|bytes| !bytes.is_empty())
        .map(|bytes| bytes.split(|b| *b == 0).filter(|arg| !arg.is_empty()).map(|arg| String::from_utf8_lossy(arg).into_owned()).collect::<Vec<_>>().join(" "));
    Ok(Some(ProcessInfo { identity: ProcessIdentity { pid, start_ms }, image, command_line }))
}

/// The start in ticks since the boot of that id.
pub(super) fn start_mark(pid: u32) -> io::Result<Option<String>> {
    // One that is not there may only be hidden from this user.
    let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let ticks = stat.rfind(')').and_then(|close| stat[close + 1..].split_whitespace().nth(19));
    let ticks = ticks.ok_or_else(|| io::Error::other(format!("unparseable /proc/{pid}/stat")))?;
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    Ok(Some(format!("{}:{ticks}", boot.trim())))
}

/// Inodes of LISTEN sockets bound to 127.0.0.1:`port`.
fn listen_inodes(port: u16) -> io::Result<Vec<u64>> {
    let table = fs::read_to_string("/proc/net/tcp")?;
    Ok(table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let (addr, local_port) = fields.get(1)?.split_once(':')?;
            // The address is the raw network-order word printed as a host u32.
            let addr = u32::from_str_radix(addr, 16).ok()?.to_ne_bytes();
            let listening = fields.get(3) == Some(&"0A");
            (listening && addr == [127, 0, 0, 1] && u16::from_str_radix(local_port, 16).ok()? == port).then(|| fields.get(9)?.parse().ok()).flatten()
        })
        .collect())
}

pub(super) fn listens(pid: u32, port: u16) -> io::Result<bool> {
    let inodes = listen_inodes(port)?;
    if inodes.is_empty() {
        return Ok(false);
    }
    Ok(!held(pid, &inodes)?.is_empty())
}

/// Those of the sockets `inodes` that `pid` has open.
fn held(pid: u32, inodes: &[u64]) -> io::Result<Vec<u64>> {
    let entries = match fs::read_dir(format!("/proc/{pid}/fd")) {
        Ok(entries) => entries,
        // Exited; or another user's process, whose sockets are not ours to read.
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied) => {
            return Ok(Vec::new());
        }
        Err(error) => return Err(error),
    };
    let sockets = entries.flatten().filter_map(|entry| {
        let target = fs::read_link(entry.path()).ok()?;
        target.to_str()?.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok()
    });
    Ok(sockets.filter(|inode| inodes.contains(inode)).collect())
}

/// `<address>:<port>` of `/proc/net/tcp` and `tcp6`: the address in 32-bit words of the machine's order, the port in hexadecimal.
fn endpoint(text: &str) -> Option<SocketAddr> {
    let (addr, port) = text.split_once(':')?;
    let words = (0..addr.len() / 8).map(|word| u32::from_str_radix(addr.get(word * 8..word * 8 + 8)?, 16).ok().map(u32::to_ne_bytes));
    let bytes = words.collect::<Option<Vec<_>>>()?.concat();
    let ip = <[u8; 4]>::try_from(bytes.as_slice()).map(IpAddr::from).or_else(|_| <[u8; 16]>::try_from(bytes.as_slice()).map(IpAddr::from)).ok()?;
    Some(SocketAddr::new(ip, u16::from_str_radix(port, 16).ok()?))
}

/// The sockets of a `/proc/net/tcp` or `tcp6` text, each with its inode: none for a connection no process has accepted yet.
fn tcp_sockets(table: &str) -> Vec<TcpRow<u64>> {
    let row = |line: &str| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let remote = (*fields.get(3)? != "0A").then(|| endpoint(fields[2]));
        let inode = fields.get(9)?.parse().ok()?;
        Some(TcpRow { local: endpoint(fields[1])?, remote: remote.flatten(), owner: (inode != 0).then_some(inode) })
    };
    table.lines().skip(1).filter_map(row).collect()
}

pub(super) fn holders(theirs: SocketAddr, ours: SocketAddr, likely: Option<u32>) -> io::Result<Holders> {
    let mut sockets = tcp_sockets(&fs::read_to_string("/proc/net/tcp")?);
    match fs::read_to_string("/proc/net/tcp6") {
        Ok(table) => sockets.extend(tcp_sockets(&table)),
        // A system without IPv6 has no such table.
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    super::holding(&sockets, theirs, ours, |inodes| {
        if let Some(pid) = likely {
            let its = held(pid, inodes)?;
            if inodes.iter().all(|inode| its.contains(inode)) {
                return Ok(its.into_iter().map(|inode| (pid, inode)).collect());
            }
        }
        let mut holders = Vec::new();
        for entry in fs::read_dir("/proc")?.flatten() {
            let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse().ok()) else { continue };
            holders.extend(held(pid, inodes)?.into_iter().map(|inode| (pid, inode)));
        }
        Ok(holders)
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_socket_tables_are_read_in_both_families() {
        let v4 = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   0: 0100007F:1435 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 11 1\n   1: 0100007F:1435 0100007F:C350 01 00000000:00000000 00:00000000 00000000     0        0 0 1\n";
        let v6 = "head\n   0: 00000000000000000000000001000000:1435 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 12 1\n";
        let row = |row: &super::TcpRow<u64>| (row.local.to_string(), row.remote.map(|end| end.to_string()), row.owner);
        let rows: Vec<_> = super::tcp_sockets(v4).iter().chain(&super::tcp_sockets(v6)).map(row).collect();
        assert_eq!(
            rows,
            [
                ("127.0.0.1:5173".to_owned(), None, Some(11)),
                ("127.0.0.1:5173".to_owned(), Some("127.0.0.1:50000".to_owned()), None),
                ("[::1]:5173".to_owned(), None, Some(12)),
            ]
        );
    }
}
