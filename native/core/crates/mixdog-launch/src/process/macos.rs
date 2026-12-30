//! macOS: `proc_pidinfo(PROC_PIDTBSDINFO)` for state and start time, and
//! `PROC_PIDLISTFDS` + `PROC_PIDFDSOCKETINFO` for the process's LISTEN sockets.

use std::ffi::c_int;
use std::ffi::c_void;
use std::io;
use std::mem::size_of;
use std::net::IpAddr;
use std::net::Ipv4Addr;
use std::net::SocketAddr;
use std::path::PathBuf;

use super::Holders;
use super::ProcessIdentity;
use super::ProcessInfo;
use super::TcpRow;

const PROC_PIDFDSOCKETINFO: c_int = 3;
const SOCKINFO_TCP: i32 = 2;
const TSI_S_LISTEN: i32 = 1;
const INI_IPV4: u8 = 0x1;
const INI_IPV6: u8 = 0x2;

// `<sys/proc_info.h>` socket structures; libc does not provide them.
#[repr(C)]
#[derive(Clone, Copy)]
struct ProcFileInfo {
    fi_openflags: u32,
    fi_status: u32,
    fi_offset: i64,
    fi_type: i32,
    fi_guardflags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct VinfoStat {
    vst_dev: u32,
    vst_mode: u16,
    vst_nlink: u16,
    vst_ino: u64,
    vst_uid: u32,
    vst_gid: u32,
    vst_times: [i64; 8],
    vst_size: i64,
    vst_blocks: i64,
    vst_blksize: i32,
    vst_flags: u32,
    vst_gen: u32,
    vst_rdev: u32,
    vst_qspare: [i64; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SockbufInfo {
    sbi_cc: u32,
    sbi_hiwat: u32,
    sbi_mbcnt: u32,
    sbi_mbmax: u32,
    sbi_lowat: u32,
    sbi_flags: i16,
    sbi_timeo: i16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct In4In6Addr {
    i46a_pad32: [u32; 3],
    i46a_addr4: [u8; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
union InAddr46 {
    ina_46: In4In6Addr,
    ina_6: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct InSockInfoV6 {
    in6_hlim: u8,
    in6_cksum: i32,
    in6_ifindex: u16,
    in6_hops: i16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct InSockInfo {
    insi_fport: i32,
    insi_lport: i32,
    insi_gencnt: u64,
    insi_flags: u32,
    insi_flow: u32,
    insi_vflag: u8,
    insi_ip_ttl: u8,
    rfu_1: u32,
    insi_faddr: InAddr46,
    insi_laddr: InAddr46,
    insi_v4_tos: u8,
    insi_v6: InSockInfoV6,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TcpSockInfo {
    tcpsi_ini: InSockInfo,
    tcpsi_state: i32,
    tcpsi_timer: [i32; 4],
    tcpsi_mss: i32,
    tcpsi_flags: u32,
    rfu_1: u32,
    tcpsi_tp: u64,
}

/// The largest member is `un_sockinfo` (2 × u64 + 2 × 255-byte addresses).
#[repr(C)]
#[derive(Clone, Copy)]
union SoiProto {
    pri_tcp: TcpSockInfo,
    _largest: [u64; 66],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SocketInfo {
    soi_stat: VinfoStat,
    soi_so: u64,
    soi_pcb: u64,
    soi_type: i32,
    soi_protocol: i32,
    soi_family: i32,
    soi_options: i16,
    soi_linger: i16,
    soi_state: i16,
    soi_qlen: i16,
    soi_incqlen: i16,
    soi_qlimit: i16,
    soi_timeo: i16,
    soi_error: u16,
    soi_oobmark: u32,
    soi_rcv: SockbufInfo,
    soi_snd: SockbufInfo,
    soi_kind: i32,
    rfu_1: u32,
    soi_proto: SoiProto,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SocketFdInfo {
    pfi: ProcFileInfo,
    psi: SocketInfo,
}

fn bsd_info(pid: u32) -> io::Result<Option<libc::proc_bsdinfo>> {
    // SAFETY: zeroed proc_bsdinfo is a valid out-buffer.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = size_of::<libc::proc_bsdinfo>() as c_int;
    // SAFETY: the buffer is `size` bytes.
    let ret = unsafe { libc::proc_pidinfo(pid as c_int, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast::<c_void>(), size) };
    if ret == size {
        return Ok(Some(info));
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ESRCH) => Ok(None),
        _ => Err(error),
    }
}

fn image(pid: u32) -> Option<PathBuf> {
    let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is its length in bytes.
    let len = unsafe { libc::proc_pidpath(pid as c_int, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    (len > 0).then(|| PathBuf::from(String::from_utf8_lossy(&buffer[..len as usize]).into_owned()))
}

/// The path `pid` was executed by, and its arguments with its own name first. `proc_pidpath` may name another hard link of the
/// same file. From `KERN_PROCARGS2`: argc, the exec path, padding NULs, then argv.
pub fn program_args(pid: u32) -> Option<(PathBuf, Vec<String>)> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as c_int];
    let mut size: libc::size_t = 0;
    // SAFETY: size query with a null buffer.
    if unsafe { libc::sysctl(mib.as_mut_ptr(), 3, std::ptr::null_mut(), &mut size, std::ptr::null_mut(), 0) } != 0 {
        return None;
    }
    let mut buffer = vec![0u8; size];
    // SAFETY: the buffer is `size` bytes.
    if unsafe { libc::sysctl(mib.as_mut_ptr(), 3, buffer.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) } != 0 {
        return None;
    }
    buffer.truncate(size);
    let argc = i32::from_ne_bytes(buffer.get(..4)?.try_into().ok()?) as usize;
    let mut rest = &buffer[4..];
    let exec_end = rest.iter().position(|b| *b == 0)?;
    let executable = PathBuf::from(String::from_utf8_lossy(&rest[..exec_end]).into_owned());
    rest = &rest[exec_end..];
    let args_start = rest.iter().position(|b| *b != 0)?;
    let args = rest[args_start..].split(|b| *b == 0).take(argc).map(|arg| String::from_utf8_lossy(arg).into_owned()).collect();
    Some((executable, args))
}

fn command_line(pid: u32) -> Option<String> {
    program_args(pid).map(|(_, args)| args.join(" "))
}

pub(super) fn query(pid: u32) -> io::Result<Option<ProcessInfo>> {
    let info = match bsd_info(pid) {
        Ok(Some(info)) => info,
        Ok(None) => return Ok(None),
        // Another user's process: it exists; its details are not ours to read.
        Err(error) if error.raw_os_error() == Some(libc::EPERM) => {
            return Ok(Some(ProcessInfo { identity: ProcessIdentity { pid, start_ms: 0 }, image: None, command_line: None }));
        }
        Err(error) => return Err(error),
    };
    if info.pbi_status == libc::SZOMB {
        return Ok(None);
    }
    let start_ms = info.pbi_start_tvsec * 1000 + info.pbi_start_tvusec / 1000;
    Ok(Some(ProcessInfo { identity: ProcessIdentity { pid, start_ms }, image: image(pid), command_line: command_line(pid) }))
}

/// The start as the kernel noted it at the fork: a clock set later leaves it. `proc_pidinfo` tells it of one's own processes only,
/// `KERN_PROC_PID` of all: a `kinfo_proc`, 648 bytes that begin with the seconds and, in the low half of the next word, the
/// microseconds.
pub(super) fn start_mark(pid: u32) -> io::Result<Option<String>> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, pid as c_int];
    let mut info = [0i64; 128];
    let mut size = size_of::<[i64; 128]>();
    // SAFETY: the buffer is `size` bytes.
    if unsafe { libc::sysctl(mib.as_mut_ptr(), 4, info.as_mut_ptr().cast(), &mut size, std::ptr::null_mut(), 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if size == 0 {
        return Err(io::Error::other(format!("the kernel shows no process {pid}")));
    }
    Ok(Some(format!("{}.{:06}", info[0], info[1] as i32)))
}

pub(super) fn listens(pid: u32, port: u16) -> io::Result<bool> {
    let loopback = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    Ok(tcp_rows(pid)?.iter().any(|row| row.remote.is_none() && row.local == loopback))
}

/// A connection that no process has accepted yet is nowhere to be read, and neither are the sockets of other users.
pub(super) fn holders(theirs: SocketAddr, ours: SocketAddr, likely: Option<u32>) -> io::Result<Holders> {
    let named = |pids: &[u32]| Ok(pids.iter().map(|pid| (*pid, *pid)).collect());
    if let Some(pid) = likely {
        let found = super::holding(&tcp_rows(pid)?, theirs, ours, named)?;
        // It may only listen, and another process have accepted.
        if matches!(&found, Holders::Known(pids) if !pids.is_empty()) {
            return Ok(found);
        }
    }
    // What a process does not let read is as if it were not there: it is never named for another.
    let rows: Vec<_> = pids()?.into_iter().flat_map(|pid| tcp_rows(pid).unwrap_or_default()).collect();
    super::holding(&rows, theirs, ours, named)
}

fn pids() -> io::Result<Vec<u32>> {
    // SAFETY: size query with a null buffer; it answers a number of processes.
    let needed = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if needed <= 0 {
        return Err(io::Error::last_os_error());
    }
    // Room for the ones that start in between.
    let mut pids = vec![0 as libc::pid_t; needed as usize + 64];
    // SAFETY: the buffer is the size given in bytes.
    let got = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), (pids.len() * size_of::<libc::pid_t>()) as c_int) };
    if got <= 0 {
        return Err(io::Error::last_os_error());
    }
    pids.truncate(got as usize);
    Ok(pids.into_iter().filter_map(|pid| u32::try_from(pid).ok().filter(|pid| *pid > 0)).collect())
}

/// The TCP sockets `pid` has open; none of a process that is gone or another user's.
fn tcp_rows(pid: u32) -> io::Result<Vec<TcpRow<u32>>> {
    // It answers 0 both for a process with nothing open and for a failure, and only a failure sets the error.
    // SAFETY: this thread's own `errno`.
    unsafe { *libc::__error() = 0 };
    // SAFETY: size query with a null buffer.
    let needed = unsafe { libc::proc_pidinfo(pid as c_int, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    if needed <= 0 {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(0 | libc::ESRCH | libc::EPERM) => Ok(Vec::new()),
            _ => Err(error),
        };
    }
    let count = needed as usize / size_of::<libc::proc_fdinfo>() + 16;
    // SAFETY: zeroed proc_fdinfo values are valid.
    let mut fds: Vec<libc::proc_fdinfo> = vec![unsafe { std::mem::zeroed() }; count];
    // SAFETY: the buffer holds `count` entries.
    let got = unsafe { libc::proc_pidinfo(pid as c_int, libc::PROC_PIDLISTFDS, 0, fds.as_mut_ptr().cast(), (count * size_of::<libc::proc_fdinfo>()) as c_int) };
    if got <= 0 {
        return Ok(Vec::new());
    }
    fds.truncate(got as usize / size_of::<libc::proc_fdinfo>());
    let mut rows = Vec::new();
    for fd in fds.iter().filter(|fd| fd.proc_fdtype == libc::PROX_FDTYPE_SOCKET as u32) {
        // SAFETY: zeroed SocketFdInfo is a valid out-buffer.
        let mut info: SocketFdInfo = unsafe { std::mem::zeroed() };
        let size = size_of::<SocketFdInfo>() as c_int;
        // SAFETY: the buffer is `size` bytes.
        let ret = unsafe { libc::proc_pidfdinfo(pid as c_int, fd.proc_fd, PROC_PIDFDSOCKETINFO, (&raw mut info).cast(), size) };
        if ret <= 0 || info.psi.soi_kind != SOCKINFO_TCP {
            continue;
        }
        // SAFETY: `soi_kind == SOCKINFO_TCP` selects the tcp member.
        let tcp = unsafe { info.psi.soi_proto.pri_tcp };
        let ends = tcp.tcpsi_ini;
        rows.push(TcpRow {
            local: end(ends.insi_vflag, ends.insi_laddr, ends.insi_lport),
            remote: (tcp.tcpsi_state != TSI_S_LISTEN).then(|| end(ends.insi_vflag, ends.insi_faddr, ends.insi_fport)),
            owner: Some(pid),
        });
    }
    Ok(rows)
}

fn end(flags: u8, addr: InAddr46, port: i32) -> SocketAddr {
    // SAFETY: both members are plain bytes.
    let (v4, v6) = unsafe { (addr.ina_46.i46a_addr4, addr.ina_6) };
    // A socket of both families may keep both flags: an IPv4 address then has zeros before it, which `::` and `::1` have too.
    let is_v4 = flags & INI_IPV6 == 0 || (flags & INI_IPV4 != 0 && v6[..12] == [0; 12] && v4[0] != 0);
    let ip = if is_v4 { IpAddr::from(v4) } else { IpAddr::from(v6) };
    SocketAddr::new(ip, u16::from_be(port as u16))
}
