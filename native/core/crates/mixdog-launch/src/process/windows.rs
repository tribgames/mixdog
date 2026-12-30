//! Windows: `OpenProcess` (`ERROR_INVALID_PARAMETER` = no such process),
//! `GetProcessTimes` for the identity, `GetExtendedTcpTable` for socket owners.

use std::io;
use std::net::Ipv4Addr;
use std::net::Ipv6Addr;
use std::net::SocketAddr;
use std::net::SocketAddrV4;
use std::os::windows::io::AsRawHandle;
use std::os::windows::io::FromRawHandle;
use std::os::windows::io::OwnedHandle;
use std::path::PathBuf;

use windows_sys::Wdk::System::Threading::NtQueryInformationProcess;
use windows_sys::Wdk::System::Threading::ProcessCommandLineInformation;
use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows_sys::Win32::Foundation::ERROR_BROKEN_PIPE;
use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Foundation::NO_ERROR;
use windows_sys::Win32::Foundation::STILL_ACTIVE;
use windows_sys::Win32::Foundation::UNICODE_STRING;
use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
use windows_sys::Win32::NetworkManagement::IpHelper::GetExtendedTcpTable;
use windows_sys::Win32::NetworkManagement::IpHelper::MIB_TCP_STATE_LISTEN;
use windows_sys::Win32::NetworkManagement::IpHelper::MIB_TCP6TABLE_OWNER_PID;
use windows_sys::Win32::NetworkManagement::IpHelper::MIB_TCPROW_OWNER_PID;
use windows_sys::Win32::NetworkManagement::IpHelper::MIB_TCPTABLE_OWNER_PID;
use windows_sys::Win32::NetworkManagement::IpHelper::TCP_TABLE_CLASS;
use windows_sys::Win32::NetworkManagement::IpHelper::TCP_TABLE_OWNER_PID_ALL;
use windows_sys::Win32::NetworkManagement::IpHelper::TCP_TABLE_OWNER_PID_CONNECTIONS;
use windows_sys::Win32::NetworkManagement::IpHelper::TCP_TABLE_OWNER_PID_LISTENER;
use windows_sys::Win32::Networking::WinSock::AF_INET;
use windows_sys::Win32::Networking::WinSock::AF_INET6;
use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
use windows_sys::Win32::System::Pipes::PeekNamedPipe;
use windows_sys::Win32::System::Threading::GetExitCodeProcess;
use windows_sys::Win32::System::Threading::GetProcessTimes;
use windows_sys::Win32::System::Threading::OpenProcess;
use windows_sys::Win32::System::Threading::PROCESS_ACCESS_RIGHTS;
use windows_sys::Win32::System::Threading::PROCESS_NAME_WIN32;
use windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;
use windows_sys::Win32::System::Threading::PROCESS_SYNCHRONIZE;
use windows_sys::Win32::System::Threading::QueryFullProcessImageNameW;
use windows_sys::Win32::System::Threading::WaitForSingleObject;

use super::Holders;
use super::ProcessIdentity;
use super::ProcessInfo;
use super::TcpRow;

/// 100 ns intervals between 1601-01-01 and 1970-01-01.
const UNIX_EPOCH_FILETIME: u64 = 116_444_736_000_000_000;

pub enum Opened {
    /// Runs, or is ending: until the system has ended it, it holds the files it had open.
    Running(OwnedHandle),
    /// The process exists but this user may not open it.
    Denied,
    Gone,
}

/// Opens `pid` with `access` (plus limited query rights); a handle to a process
/// that already exited is reported `Gone`.
pub fn open(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> io::Result<Opened> {
    // SAFETY: plain FFI call.
    let raw = unsafe { OpenProcess(access | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(code) if code == ERROR_INVALID_PARAMETER as i32 => Ok(Opened::Gone),
            Some(code) if code == ERROR_ACCESS_DENIED as i32 => Ok(Opened::Denied),
            _ => Err(error),
        };
    }
    // SAFETY: `raw` is a valid process handle owned from here on.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut code = 0u32;
    // SAFETY: valid handle and out-pointer.
    if unsafe { GetExitCodeProcess(handle.as_raw_handle() as HANDLE, &mut code) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(if code == STILL_ACTIVE as u32 || is_ending(pid) { Opened::Running(handle) } else { Opened::Gone })
}

/// Whether the process `pid`, which has an exit code, is still being ended: the code is set when the end begins, and the process
/// is signalled once its files are closed and its memory is given back. The caller holds a handle, so the pid is still its own.
fn is_ending(pid: u32) -> bool {
    // SAFETY: plain FFI call.
    let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if raw.is_null() {
        return false;
    }
    // SAFETY: `raw` is a valid process handle owned from here on.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    // SAFETY: valid handle; a wait of zero length only reads its state.
    unsafe { WaitForSingleObject(handle.as_raw_handle() as HANDLE, 0) == WAIT_TIMEOUT }
}

pub fn start_ms(handle: &OwnedHandle) -> io::Result<u64> {
    Ok(created(handle)?.saturating_sub(UNIX_EPOCH_FILETIME) / 10_000)
}

/// When the process of `handle` was made, as the system noted it then.
fn created(handle: &OwnedHandle) -> io::Result<u64> {
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: valid handle and out-pointers.
    let ok = unsafe { GetProcessTimes(handle.as_raw_handle() as HANDLE, &mut created, &mut exited, &mut kernel, &mut user) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: i32, information: *mut std::ffi::c_void, length: u32, needed: *mut u32) -> i32;
}

/// [`created`] of a process this user may not open, from the list of all of them.
fn created_as_listed(pid: u32) -> io::Result<Option<u64>> {
    const SYSTEM_PROCESS_INFORMATION: i32 = 5;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
    // Where an entry (`SYSTEM_PROCESS_INFORMATION`) has its creation time and its id, in 64-bit words; the first word's low half is
    // how many bytes on the next entry begins.
    const CREATED: usize = 4;
    const ID: usize = 10;
    let mut list = vec![0u64; 64 * 1024];
    loop {
        let mut needed = 0u32;
        // SAFETY: the buffer is the size given in bytes, aligned as its entries are.
        let status = unsafe { NtQuerySystemInformation(SYSTEM_PROCESS_INFORMATION, list.as_mut_ptr().cast(), (list.len() * 8) as u32, &mut needed) };
        match status {
            // Room for the ones that start in between.
            STATUS_INFO_LENGTH_MISMATCH => list = vec![0u64; (needed as usize / 8).max(list.len()) + 8 * 1024],
            0.. => break,
            _ => return Err(io::Error::other(format!("the list of processes: NTSTATUS {status:#x}"))),
        }
    }
    let mut at = 0;
    loop {
        if list[at + ID] == u64::from(pid) {
            return Ok(Some(list[at + CREATED]));
        }
        match list[at] as u32 {
            0 => return Ok(None),
            next => at += next as usize / 8,
        }
    }
}

/// The creation time: a clock set later leaves it.
pub(super) fn start_mark(pid: u32) -> io::Result<Option<String>> {
    let created = match open(pid, 0)? {
        Opened::Running(handle) => Some(created(&handle)?),
        Opened::Denied => created_as_listed(pid)?,
        Opened::Gone => None,
    };
    Ok(created.map(|created| created.to_string()))
}

fn image(handle: &OwnedHandle) -> Option<PathBuf> {
    let mut buffer = vec![0u16; 32_768];
    let mut len = buffer.len() as u32;
    // SAFETY: valid handle; `len` is the buffer capacity in characters.
    let ok = unsafe { QueryFullProcessImageNameW(handle.as_raw_handle() as HANDLE, PROCESS_NAME_WIN32, buffer.as_mut_ptr(), &mut len) };
    (ok != 0).then(|| PathBuf::from(String::from_utf16_lossy(&buffer[..len as usize])))
}

/// A process with an empty command line reports `Length == 0` with a null `Buffer`, which `from_raw_parts` forbids.
///
/// # Safety
/// `ptr` is null, or valid for reads of `len` `u16`s for the returned lifetime.
unsafe fn wide_text<'a>(ptr: *const u16, len: usize) -> &'a [u16] {
    if ptr.is_null() {
        return &[];
    }
    // SAFETY: non-null and valid per the caller.
    unsafe { std::slice::from_raw_parts(ptr, len) }
}
fn command_line(handle: &OwnedHandle) -> Option<String> {
    let mut buffer = vec![0u64; 512];
    loop {
        let size = (buffer.len() * 8) as u32;
        let mut needed = 0u32;
        // SAFETY: valid handle; the buffer is `size` bytes, 8-byte aligned.
        let status = unsafe {
            NtQueryInformationProcess(handle.as_raw_handle() as HANDLE, ProcessCommandLineInformation, buffer.as_mut_ptr().cast(), size, &mut needed)
        };
        if status >= 0 {
            break;
        }
        if needed <= size {
            return None;
        }
        buffer = vec![0u64; (needed as usize).div_ceil(8)];
    }
    // SAFETY: on success the buffer starts with a UNICODE_STRING whose Buffer
    // points into the same allocation.
    let text = unsafe {
        let string = &*(buffer.as_ptr() as *const UNICODE_STRING);
        wide_text(string.Buffer, usize::from(string.Length) / 2)
    };
    Some(String::from_utf16_lossy(text))
}

pub(super) fn query(pid: u32) -> io::Result<Option<ProcessInfo>> {
    Ok(match open(pid, 0)? {
        Opened::Gone => None,
        Opened::Denied => Some(ProcessInfo { identity: ProcessIdentity { pid, start_ms: 0 }, image: None, command_line: None }),
        Opened::Running(handle) => {
            Some(ProcessInfo { identity: ProcessIdentity { pid, start_ms: start_ms(&handle)? }, image: image(&handle), command_line: command_line(&handle) })
        }
    })
}

/// The TCP table of `family` and `class`, as the system fills it in.
fn tcp_table(family: u16, class: TCP_TABLE_CLASS) -> io::Result<Vec<u32>> {
    let mut buffer = vec![0u32; 1024];
    loop {
        let mut size = (buffer.len() * 4) as u32;
        // SAFETY: the buffer is `size` bytes, 4-byte aligned.
        let rc = unsafe { GetExtendedTcpTable(buffer.as_mut_ptr().cast(), &mut size, 0, u32::from(family), class, 0) };
        if rc == ERROR_INSUFFICIENT_BUFFER {
            buffer = vec![0u32; (size as usize).div_ceil(4)];
            continue;
        }
        if rc != NO_ERROR {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
        return Ok(buffer);
    }
}

/// The IPv4 TCP table of `class`, each socket with the pid that owns it.
fn tcp_rows(class: TCP_TABLE_CLASS) -> io::Result<Vec<MIB_TCPROW_OWNER_PID>> {
    let buffer = tcp_table(AF_INET, class)?;
    // SAFETY: the buffer holds a MIB_TCPTABLE_OWNER_PID with `dwNumEntries` rows.
    let rows = unsafe {
        let table = &*(buffer.as_ptr() as *const MIB_TCPTABLE_OWNER_PID);
        std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize)
    };
    Ok(rows.to_vec())
}

/// Every TCP socket of both families with the pid that owns it: none once its process has let go of it.
fn tcp_sockets() -> io::Result<Vec<TcpRow<u32>>> {
    let owner = |pid: u32| (pid != 0).then_some(pid);
    let mut sockets: Vec<TcpRow<u32>> = tcp_rows(TCP_TABLE_OWNER_PID_ALL)?
        .iter()
        .map(|row| TcpRow {
            local: endpoint(row.dwLocalAddr, row.dwLocalPort).into(),
            remote: (row.dwState != MIB_TCP_STATE_LISTEN as u32).then(|| endpoint(row.dwRemoteAddr, row.dwRemotePort).into()),
            owner: owner(row.dwOwningPid),
        })
        .collect();
    let buffer = tcp_table(AF_INET6, TCP_TABLE_OWNER_PID_ALL)?;
    // SAFETY: the buffer holds a MIB_TCP6TABLE_OWNER_PID with `dwNumEntries` rows.
    let rows = unsafe {
        let table = &*(buffer.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID);
        std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize)
    };
    let end = |addr: [u8; 16], port: u32| SocketAddr::from((Ipv6Addr::from(addr), u16::from_be(port as u16)));
    sockets.extend(rows.iter().map(|row| TcpRow {
        local: end(row.ucLocalAddr, row.dwLocalPort),
        remote: (row.dwState != MIB_TCP_STATE_LISTEN as u32).then(|| end(row.ucRemoteAddr, row.dwRemotePort)),
        owner: owner(row.dwOwningPid),
    }));
    Ok(sockets)
}

pub(super) fn holders(theirs: SocketAddr, ours: SocketAddr, _likely: Option<u32>) -> io::Result<Holders> {
    super::holding(&tcp_sockets()?, theirs, ours, |pids| Ok(pids.iter().map(|pid| (*pid, *pid)).collect()))
}

fn endpoint(addr: u32, port: u32) -> SocketAddrV4 {
    SocketAddrV4::new(Ipv4Addr::from(addr.to_ne_bytes()), u16::from_be(port as u16))
}

pub(super) fn listens(pid: u32, port: u16) -> io::Result<bool> {
    let loopback = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    Ok(tcp_rows(TCP_TABLE_OWNER_PID_LISTENER)?.iter().any(|row| row.dwOwningPid == pid && endpoint(row.dwLocalAddr, row.dwLocalPort) == loopback))
}

/// The process that owns the TCP connection whose own end is `local` and whose other end is `remote`: on loopback, the
/// process at the far end of a connection this process accepted. `None` when no process holds that connection.
pub fn connection_owner(local: SocketAddrV4, remote: SocketAddrV4) -> io::Result<Option<u32>> {
    Ok(tcp_rows(TCP_TABLE_OWNER_PID_CONNECTIONS)?
        .iter()
        .find(|row| row.dwOwningPid != 0 && endpoint(row.dwLocalAddr, row.dwLocalPort) == local && endpoint(row.dwRemoteAddr, row.dwRemotePort) == remote)
        .map(|row| row.dwOwningPid))
}

/// The process that created the named pipe `pipe` (holds its server end), as the parent of a stdio pipe does. The number
/// names that process only while [`pipe_open`] says its end is open.
pub fn pipe_server(pipe: &impl AsRawHandle) -> io::Result<u32> {
    let mut pid = 0u32;
    // SAFETY: valid pipe handle and out-pointer.
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle() as HANDLE, &mut pid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(pid)
}

/// Whether the other end of the pipe `pipe` is still open.
pub fn pipe_open(pipe: &impl AsRawHandle) -> io::Result<bool> {
    let handle = pipe.as_raw_handle() as HANDLE;
    // SAFETY: valid pipe handle; nothing is read, only the pipe's state.
    if unsafe { PeekNamedPipe(handle, std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) } != 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) { Ok(false) } else { Err(error) }
}

#[cfg(test)]
mod tests {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn DebugActiveProcessStop(pid: u32) -> i32;
    }

    #[test]
    fn an_empty_command_line_with_a_null_buffer_is_empty_text() {
        // SAFETY: a null pointer is the case under test.
        assert!(unsafe { super::wide_text(std::ptr::null(), 0) }.is_empty());
    }

    #[test]
    #[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "a real process whose end the test holds up")]
    fn a_process_is_gone_once_the_system_has_ended_it_not_when_it_has_an_exit_code() {
        // The end of a debugged process waits for its debugger, this thread.
        const DEBUG_ONLY_THIS_PROCESS: u32 = 0x0000_0002;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut command = std::process::Command::new(r"C:\Windows\System32\ping.exe");
        std::os::windows::process::CommandExt::creation_flags(&mut command, DEBUG_ONLY_THIS_PROCESS | CREATE_NO_WINDOW);
        let mut child = command.args(["-n", "120", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        child.kill().unwrap();
        let code = child.try_wait().unwrap();
        let ending = super::query(child.id()).unwrap();
        // SAFETY: plain FFI call on a process this thread debugs.
        assert_ne!(unsafe { DebugActiveProcessStop(child.id()) }, 0);
        child.wait().unwrap();
        assert!(code.is_none(), "the system had not ended it");
        assert!(ending.is_some(), "it was still there");
        assert_eq!(super::query(child.id()).unwrap(), None);
    }
}
