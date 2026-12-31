//! The console host a root leaves behind. Windows gives the hidden console a contained command runs in a console host
//! (`conhost.exe`), a member of the command's job that ends only after its last console client has. When the root ends on
//! its own the host is still exiting for a moment: it is no survivor (Node's `CONSOLE_HOST`, never a worker), so the tree
//! is judged once the hosts have signalled their own exit, not after a fixed wait.

use std::io;
use std::time::Duration;

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER;
use windows_sys::Win32::Foundation::ERROR_MORE_DATA;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::System::JobObjects::IsProcessInJob;
use windows_sys::Win32::System::JobObjects::JOBOBJECT_BASIC_PROCESS_ID_LIST;
use windows_sys::Win32::System::JobObjects::JobObjectBasicProcessIdList;
use windows_sys::Win32::System::JobObjects::QueryInformationJobObject;
use windows_sys::Win32::System::Threading::OpenProcess;
use windows_sys::Win32::System::Threading::PROCESS_NAME_WIN32;
use windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;
use windows_sys::Win32::System::Threading::PROCESS_SYNCHRONIZE;
use windows_sys::Win32::System::Threading::QueryFullProcessImageNameW;
use windows_sys::Win32::System::Threading::WaitForMultipleObjects;
use windows_sys::Win32::System::Threading::WaitForSingleObject;

/// `MAXIMUM_WAIT_OBJECTS` (winnt.h): the most handles one `WaitForMultipleObjects` takes.
const MAXIMUM_WAIT_OBJECTS: usize = 64;

/// How long the console hosts of a finished root are given to signal their exit and leave its job. A host outlives it only while a console
/// client is left, and every client is a member the job shows beside it, so this bounds a host that hangs.
pub(crate) const SETTLE_DEADLINE: Duration = Duration::from_secs(5);

/// An open process of a job: its pid names it until the handle closes.
pub(crate) struct Member(HANDLE);

unsafe impl Send for Member {}
unsafe impl Sync for Member {}

impl Member {
    /// Whether it has signalled its exit.
    pub(crate) fn exited(&self) -> bool {
        (unsafe { WaitForSingleObject(self.0, 0) }) == WAIT_OBJECT_0
    }

    /// The path of its image; `None` when it can no longer be read, which Windows answers for a process already tearing
    /// down (access denied, or a device error once its image is unmapped).
    fn path(&self) -> Option<String> {
        let mut path = [0u16; 1024];
        let mut len = path.len() as u32;
        if unsafe { QueryFullProcessImageNameW(self.0, PROCESS_NAME_WIN32, path.as_mut_ptr(), &mut len) } == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&path[..len as usize]))
    }

    /// The file name of [`Self::path`].
    fn image(&self) -> Option<String> {
        self.path()?.rsplit('\\').next().map(str::to_owned)
    }

    /// Ends it. Its open handle keeps its pid from naming another process meanwhile.
    #[cfg(feature = "core")]
    pub(crate) fn terminate(&self, code: u32) {
        use windows_sys::Win32::System::Threading::GetProcessId;
        use windows_sys::Win32::System::Threading::PROCESS_TERMINATE;
        use windows_sys::Win32::System::Threading::TerminateProcess;
        unsafe {
            let process = OpenProcess(PROCESS_TERMINATE, 0, GetProcessId(self.0));
            if !process.is_null() {
                TerminateProcess(process, code);
                CloseHandle(process);
            }
        }
    }

    /// Whether it may be a console host on its way out: its image is `conhost.exe`, or cannot be read ([`Self::image`]).
    /// Either is waited on with the hosts; one that is in fact a survivor is still in the job at the deadline.
    fn may_be_exiting_host(&self) -> bool {
        self.image().is_none_or(|name| is_console_host(&name))
    }
}

impl Drop for Member {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn is_console_host(image: &str) -> bool {
    image.eq_ignore_ascii_case("conhost.exe")
}

/// The pid and image name of each process running in `job`, console hosts and those that cannot be read left out.
#[cfg(feature = "core")]
pub(crate) fn named(job: HANDLE) -> Vec<(u32, String)> {
    let name = |pid: usize| {
        let member = open_member(job, pid).ok().flatten().filter(|member| !member.exited())?;
        Some((pid as u32, member.image().filter(|name| !is_console_host(name))?))
    };
    list_pids(job).unwrap_or_default().into_iter().filter_map(name).collect()
}

/// The processes running in `job` whose image `of` takes.
#[cfg(feature = "core")]
pub(crate) fn running_from(job: HANDLE, of: impl Fn(&std::path::Path) -> bool) -> Vec<Member> {
    let own = |member: &Member| !member.exited() && member.path().is_some_and(|path| of(std::path::Path::new(&path)));
    snapshot_members(job).0.into_iter().filter(own).collect()
}

fn list_pids(job: HANDLE) -> Option<Vec<usize>> {
    let mut room = 32usize;
    loop {
        // The list's header (two u32s) takes one usize on 64-bit, then one usize per process.
        let mut buffer = vec![0usize; 1 + room];
        let ok = unsafe {
            QueryInformationJobObject(
                job,
                JobObjectBasicProcessIdList,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * std::mem::size_of::<usize>()) as u32,
                std::ptr::null_mut(),
            )
        };
        let error = io::Error::last_os_error();
        let list = unsafe { &*buffer.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>() };
        if ok != 0 && list.NumberOfProcessIdsInList == list.NumberOfAssignedProcesses {
            return Some(buffer[1..1 + list.NumberOfProcessIdsInList as usize].to_vec());
        }
        if ok == 0 && error.raw_os_error() != Some(ERROR_MORE_DATA as i32) {
            return None;
        }
        room = (list.NumberOfAssignedProcesses as usize).max(room * 2);
    }
}

/// `pid` opened and confirmed a member of `job`: `Ok(None)` when it ended between the list and the open, or its pid was
/// freed and taken by a process outside the job; `Err` when it could not be opened or asked for another reason.
fn open_member(job: HANDLE, pid: usize) -> Result<Option<Member>, ()> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid as u32) };
    if handle.is_null() {
        return if io::Error::last_os_error().raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) { Ok(None) } else { Err(()) };
    }
    let member = Member(handle);
    let mut inside = 0;
    if unsafe { IsProcessInJob(handle, job, &mut inside) } == 0 {
        return Err(());
    }
    Ok((inside != 0).then_some(member))
}

/// `job`'s processes as one look found them, each opened and confirmed a member; `None` when the job could not be
/// listed or a listed process could not be opened for a reason other than having ended.
fn members(job: HANDLE) -> Option<Vec<Member>> {
    list_pids(job)?.into_iter().filter_map(|pid| open_member(job, pid).transpose()).collect::<Result<Vec<_>, ()>>().ok()
}

/// Best-effort snapshot of openable `job` members captured before `TerminateJobObject` so teardown can wait on their
/// kernel exit signals without discarding handles if one unrelated member fails to open. The second element is `true`
/// only when the job's PID list was read and every live member (excluding processes that already exited with
/// `ERROR_INVALID_PARAMETER`) was opened and verified.
pub(crate) fn snapshot_members(job: HANDLE) -> (Vec<Member>, bool) {
    let Some(ids) = list_pids(job) else {
        return (Vec::new(), false);
    };
    let mut complete = true;
    let mut members = Vec::with_capacity(ids.len());
    for pid in ids {
        match open_member(job, pid) {
            Ok(Some(member)) => members.push(member),
            Ok(None) => {}
            Err(()) => complete = false,
        }
    }
    (members, complete)
}

/// After a root that ended on its own: a job left holding nothing but console hosts and processes already exiting is
/// waited on until every one has exited, or for `deadline` at most; a job holding anything else has survivors and is not
/// waited on. `before_wait` runs
/// once it is known there are hosts to wait for. True when the job held nothing but processes on their way out, whether
/// waited for here or already signalled: the job may count them a moment longer.
pub(crate) fn settle(job: HANDLE, deadline: Duration, before_wait: impl FnOnce()) -> bool {
    let Some(mut members) = members(job) else {
        return false;
    };
    // A member that already signalled its exit is leaving the job and is no survivor.
    members.retain(|member| !member.exited());
    if members.len() > MAXIMUM_WAIT_OBJECTS || !members.iter().all(Member::may_be_exiting_host) {
        return false;
    }
    if !members.is_empty() {
        before_wait();
        wait_all(&members, deadline);
    }
    true
}

/// Waits until every process in `members` has signalled its exit (after the kernel closes its handle table and file
/// locks), or until `deadline` elapses, chunking into `MAXIMUM_WAIT_OBJECTS` batches.
pub(crate) fn wait_all<M: std::borrow::Borrow<Member>>(members: &[M], deadline: Duration) {
    let start = std::time::Instant::now();
    for chunk in members.chunks(MAXIMUM_WAIT_OBJECTS) {
        let handles: Vec<HANDLE> = chunk.iter().map(std::borrow::Borrow::borrow).filter(|m| !m.exited()).map(|m| m.0).collect();
        if handles.is_empty() {
            continue;
        }
        let left = deadline.saturating_sub(start.elapsed());
        if left.is_zero() {
            return;
        }
        let ms = left.as_millis().min(u32::MAX as u128) as u32;
        unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 1, ms) };
    }
}
