//! Windows and processes over Win32: enumeration, geometry, activation,
//! integrity, and the window's own rendering.

use crate::platform::{Integrity, Surface, Wid, WindowInfo};
use crate::port::windows::{Posted, Refusal, WinPort};
use std::collections::HashMap;
use std::ffi::c_void;
use std::time::Duration;
use windows::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
};
use windows::Win32::Security::{GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_BASIC_INFORMATION, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ChildWindowFromPointEx, EnumChildWindows, EnumWindows, GA_ROOT, GUITHREADINFO, GW_OWNER, GWL_EXSTYLE, GetAncestor, GetClassNameW, GetClientRect,
    GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetWindow, GetWindowLongW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsHungAppWindow,
    IsIconic, IsWindow, IsWindowVisible, IsZoomed, WS_EX_LAYERED, WS_EX_TRANSPARENT, WindowFromPoint,
};
use windows::core::{BOOL, PWSTR};

pub fn hwnd(handle: Wid) -> HWND {
    HWND(handle as usize as *mut c_void)
}

pub fn wid(handle: HWND) -> Wid {
    handle.0 as usize as Wid
}

pub fn is_window(handle: Wid) -> bool {
    handle != 0 && unsafe { IsWindow(Some(hwnd(handle))) }.as_bool()
}

pub fn pid_thread(handle: Wid) -> (u32, u32) {
    let mut pid = 0u32;
    // SAFETY: pid is a valid out pointer; a stale handle yields zeros.
    let thread = unsafe { GetWindowThreadProcessId(hwnd(handle), Some(&mut pid)) };
    (pid, thread)
}

pub fn pid_of(handle: Wid) -> u32 {
    pid_thread(handle).0
}

pub fn title(handle: Wid) -> String {
    let mut buffer = [0u16; 1024];
    // SAFETY: the slice is the buffer's whole length.
    let length = unsafe { GetWindowTextW(hwnd(handle), &mut buffer) };
    String::from_utf16_lossy(&buffer[..length.max(0) as usize])
}

pub fn class_name(handle: Wid) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: the slice is the buffer's whole length.
    let length = unsafe { GetClassNameW(hwnd(handle), &mut buffer) };
    String::from_utf16_lossy(&buffer[..length.max(0) as usize])
}

pub fn rect(handle: Wid) -> Option<RECT> {
    let mut rect = RECT::default();
    // SAFETY: rect is a valid out pointer.
    unsafe { GetWindowRect(hwnd(handle), &mut rect) }.ok().map(|_| rect)
}

pub fn is_visible(handle: Wid) -> bool {
    // SAFETY: a stale handle answers false.
    unsafe { IsWindowVisible(hwnd(handle)) }.as_bool()
}

pub fn is_iconic(handle: Wid) -> bool {
    unsafe { IsIconic(hwnd(handle)) }.as_bool()
}

pub fn is_zoomed(handle: Wid) -> bool {
    unsafe { IsZoomed(hwnd(handle)) }.as_bool()
}

pub fn foreground() -> Wid {
    wid(unsafe { GetForegroundWindow() })
}

pub fn root_of(handle: Wid) -> Wid {
    wid(unsafe { GetAncestor(hwnd(handle), GA_ROOT) })
}

pub fn owner_of(handle: Wid) -> Wid {
    wid(unsafe { GetWindow(hwnd(handle), GW_OWNER) }.unwrap_or_default())
}

pub fn cursor() -> (i32, i32) {
    let mut point = POINT::default();
    // SAFETY: point is a valid out pointer.
    let _ = unsafe { GetCursorPos(&mut point) };
    (point.x, point.y)
}

/// The window under the point as WindowFromPoint answers it, a child
/// window included; 0 for none.
pub fn window_from_point(x: i32, y: i32) -> Wid {
    // SAFETY: plain value argument.
    wid(unsafe { WindowFromPoint(POINT { x, y }) })
}

pub fn window_at_point(x: i32, y: i32) -> Wid {
    match window_from_point(x, y) {
        0 => 0,
        // SAFETY: plain value argument.
        hit => wid(unsafe { GetAncestor(hwnd(hit), GA_ROOT) }),
    }
}

/// DWM cloaks windows on other virtual desktops and those of suspended
/// packaged apps: they pass `IsWindowVisible` yet nobody sees them.
pub fn is_cloaked(handle: Wid) -> bool {
    let mut cloaked = 0i32;
    // SAFETY: the out pointer and size describe one i32.
    unsafe { DwmGetWindowAttribute(hwnd(handle), DWMWA_CLOAKED, &mut cloaked as *mut i32 as *mut c_void, 4) }.is_ok() && cloaked != 0
}

/// Whether the shell keeps `handle` on a virtual desktop other than the
/// current one; false when it cannot tell.
fn on_other_desktop(handle: Wid) -> bool {
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
    use windows::Win32::UI::Shell::{IVirtualDesktopManager, VirtualDesktopManager};
    // SAFETY: a plain COM activation; failure (no apartment on this thread) is "cannot tell".
    let Ok(manager) = (unsafe { CoCreateInstance::<_, IVirtualDesktopManager>(&VirtualDesktopManager, None, CLSCTX_ALL) }) else {
        return false;
    };
    // SAFETY: a stale handle is an error, read as "cannot tell".
    unsafe { manager.IsWindowOnCurrentVirtualDesktop(hwnd(handle)) }.is_ok_and(|current| !current.as_bool())
}

/// Why a cloaked window has no surface, naming another virtual desktop when that is where it is.
fn cloaked_reason(other_desktop: bool) -> &'static str {
    if other_desktop {
        "native window is on another virtual desktop and has no surface here; capture leaves it there"
    } else {
        "native window is cloaked and has no available surface"
    }
}

/// Every child window of `handle`, at any depth.
fn children(handle: Wid) -> Vec<Wid> {
    unsafe extern "system" fn each(child: HWND, state: LPARAM) -> BOOL {
        (*(state.0 as *mut Vec<Wid>)).push(wid(child));
        BOOL(1)
    }
    let mut found: Vec<Wid> = Vec::new();
    // SAFETY: the callback only runs during this call and pushes into `found`.
    let _ = unsafe { EnumChildWindows(Some(hwnd(handle)), Some(each), LPARAM(&mut found as *mut Vec<Wid> as isize)) };
    found
}

const CHROMIUM_FRAME: &str = "Chrome_WidgetWin_1";
const CHROMIUM_HOLDER: &str = "Chrome_WidgetWin_0";
const CHROMIUM_RENDERER: &str = "Chrome_RenderWidgetHostHWND";

/// What each Chromium frame was last seen drawing its page with, and
/// whether that page was found parked since.
#[derive(Default)]
pub struct Pages(HashMap<Wid, Page>);

struct Page {
    renderers: Vec<Wid>,
    parked: bool,
}

impl Pages {
    /// A frame's page is drawn while a renderer of its own is shown in it,
    /// and parked once it is judged so while other windows cover all of the
    /// frame; a parked page stays parked until a renderer is shown in the
    /// frame again. `parked` says whether a renderer sits parked out of its
    /// frame; `process_parked` whether any renderer of the frame's process
    /// does.
    fn judge(&mut self, frame: Wid, shown: Vec<Wid>, covered: bool, parked: impl Fn(Wid) -> bool, process_parked: impl FnOnce() -> bool) -> Option<bool> {
        if !shown.is_empty() {
            self.0.insert(frame, Page { renderers: shown, parked: false });
            return Some(false);
        }
        let page = self.0.entry(frame).or_insert(Page { renderers: Vec::new(), parked: false });
        // A frame seen drawing its page is judged by the renderers it drew
        // with. A frame never seen so (covered before this helper first
        // looked, or since it started) has only its process to go by, whose
        // parked renderer may be another window's or a background tab's: a
        // covered window just opened, with no renderer yet, is then warned
        // wrongly and recovers by a focus, where missing a parked page would
        // hand its old pixels out as current.
        page.parked |= covered && if page.renderers.is_empty() { process_parked() } else { page.renderers.iter().copied().any(parked) };
        page.parked.then_some(true)
    }
}

/// Whether a live window is a top-level Chromium frame.
pub fn is_chromium_frame(handle: Wid) -> bool {
    class_name(handle) == CHROMIUM_FRAME && owner_of(handle) == 0
}

/// Whether this Chromium frame stopped drawing its own page. While other
/// windows cover all of a frame, Chromium takes the page's renderer window
/// out of it and parks it, hidden, under a hidden holder window of the same
/// process, beside the renderers of background tabs and other windows.
/// Judged only for a frame shown on this desktop (a minimized or cloaked one
/// is reported as such elsewhere); `None` for any other window and wherever
/// nothing shows the page parked.
pub fn chromium_content_parked(handle: Wid, pages: &mut Pages) -> Option<bool> {
    if !is_chromium_frame(handle) || !is_visible(handle) || is_iconic(handle) || is_cloaked(handle) {
        return None;
    }
    pages.0.retain(|frame, _| is_window(*frame));
    let is_renderer = |window: Wid| class_name(window) == CHROMIUM_RENDERER;
    let shown: Vec<Wid> = children(handle).into_iter().filter(|child| is_renderer(*child) && is_visible(*child)).collect();
    let frame = visible_rect(handle)?;
    let pid = pid_of(handle);
    let (mut above, mut reached, mut holders) = (Vec::new(), false, Vec::new());
    enumerate(|top| {
        if top == handle {
            reached = true;
        } else if !is_visible(top) {
            if class_name(top) == CHROMIUM_HOLDER && pid_of(top) == pid {
                holders.push(top);
            }
        } else if !reached && covers(top) {
            above.extend(visible_rect(top));
        }
    });
    let parked = |renderer: Wid| {
        let holder = root_of(renderer);
        is_renderer(renderer) && !is_visible(renderer) && holders.contains(&holder)
    };
    let process_parked = || holders.iter().any(|holder| children(*holder).into_iter().any(|child| is_renderer(child) && !is_visible(child)));
    pages.judge(handle, shown, reached && fully_covered(&frame, &above), parked, process_parked)
}

/// Whether a shown window above another hides what lies under it: a
/// minimized, cloaked, click-through or layered window may let it show.
fn covers(handle: Wid) -> bool {
    // SAFETY: a stale handle reads as no style.
    let style = unsafe { GetWindowLongW(hwnd(handle), GWL_EXSTYLE) } as u32;
    !is_iconic(handle) && !is_cloaked(handle) && style & (WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0) == 0
}

/// Whether `covers` together leave no part of `target` showing.
fn fully_covered(target: &RECT, covers: &[RECT]) -> bool {
    let mut showing = vec![*target];
    for cut in covers {
        showing = showing.into_iter().flat_map(|piece| without(piece, cut)).collect();
        if showing.is_empty() {
            return true;
        }
    }
    false
}

/// What of `piece` lies outside `cut`, as up to four rectangles.
fn without(piece: RECT, cut: &RECT) -> Vec<RECT> {
    let inner = RECT { left: piece.left.max(cut.left), top: piece.top.max(cut.top), right: piece.right.min(cut.right), bottom: piece.bottom.min(cut.bottom) };
    if !has_area(&inner) {
        return vec![piece];
    }
    [
        RECT { bottom: inner.top, ..piece },
        RECT { top: inner.bottom, ..piece },
        RECT { top: inner.top, right: inner.left, bottom: inner.bottom, ..piece },
        RECT { left: inner.right, top: inner.top, bottom: inner.bottom, ..piece },
    ]
    .into_iter()
    .filter(has_area)
    .collect()
}

pub struct Process(pub HANDLE);

impl Process {
    pub fn open(pid: u32, access: u32) -> Option<Process> {
        if pid == 0 {
            return None;
        }
        // SAFETY: a plain open; failure is a None.
        unsafe { OpenProcess(windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS(access), false, pid) }.ok().map(Process)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by this value.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

pub fn process_name(pid: u32) -> String {
    let Some(process) = Process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION.0) else {
        return String::new();
    };
    let mut buffer = [0u16; 1024];
    let mut size = buffer.len() as u32;
    // SAFETY: buffer and size describe the same allocation.
    let ok = unsafe { QueryFullProcessImageNameW(process.0, PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut size) }.is_ok();
    if !ok {
        return String::new();
    }
    let path = String::from_utf16_lossy(&buffer[..size as usize]);
    std::path::Path::new(&path).file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn parent_pid(pid: u32) -> u32 {
    let Some(process) = Process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION.0) else {
        return 0;
    };
    let mut information = PROCESS_BASIC_INFORMATION::default();
    let mut returned = 0u32;
    // SAFETY: the buffer is a PROCESS_BASIC_INFORMATION of the stated size.
    let status = unsafe {
        NtQueryInformationProcess(
            process.0,
            ProcessBasicInformation,
            &mut information as *mut _ as *mut c_void,
            std::mem::size_of::<PROCESS_BASIC_INFORMATION>() as u32,
            &mut returned,
        )
    };
    if status.0 == 0 { information.InheritedFromUniqueProcessId as u32 } else { 0 }
}

/// Ends `pid` through the port, then waits for its exit holding nothing.
pub fn terminate(port: &WinPort, pid: u32) -> Result<(), String> {
    // Opened before the kill, so the wait is on this process and not on a successor that reused the id.
    let process = Process::open(pid, PROCESS_SYNCHRONIZE.0);
    port.terminate(pid)?;
    if let Some(process) = process {
        // SAFETY: the handle carries SYNCHRONIZE.
        unsafe { WaitForSingleObject(process.0, 2000) };
    }
    Ok(())
}

fn rid_of(process: HANDLE) -> i32 {
    let mut token = HANDLE::default();
    // SAFETY: token is a valid out pointer.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.is_err() {
        return 0;
    }
    let owned = Process(token);
    let mut required = 0u32;
    // SAFETY: a size probe with no buffer.
    let _ = unsafe { GetTokenInformation(owned.0, TokenIntegrityLevel, None, 0, &mut required) };
    if required == 0 {
        return 0;
    }
    let mut buffer = vec![0u8; required as usize];
    // SAFETY: the buffer is `required` bytes.
    let read = unsafe { GetTokenInformation(owned.0, TokenIntegrityLevel, Some(buffer.as_mut_ptr() as *mut c_void), required, &mut required) };
    if read.is_err() {
        return 0;
    }
    // SAFETY: the call filled a TOKEN_MANDATORY_LABEL whose SID points into the buffer.
    unsafe {
        let label = &*(buffer.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        let count = GetSidSubAuthorityCount(label.Label.Sid);
        if count.is_null() || *count == 0 {
            return 0;
        }
        let rid = GetSidSubAuthority(label.Label.Sid, (*count - 1) as u32);
        if rid.is_null() { 0 } else { *rid as i32 }
    }
}

fn integrity_name(rid: i32) -> &'static str {
    match rid {
        r if r >= 0x4000 => "System",
        r if r >= 0x3000 => "High",
        r if r >= 0x2100 => "Medium+",
        r if r >= 0x2000 => "Medium",
        r if r >= 0x1000 => "Low",
        r if r > 0 => "Untrusted",
        _ => "Unknown",
    }
}

pub fn integrity(handle: Wid) -> Integrity {
    // SAFETY: the pseudo-handle needs no close.
    let own_rid = rid_of(unsafe { GetCurrentProcess() });
    let target_rid = Process::open(pid_of(handle), PROCESS_QUERY_LIMITED_INFORMATION.0).map_or(0, |process| rid_of(process.0));
    Integrity { own_rid, target_rid, own_name: integrity_name(own_rid), target_name: integrity_name(target_rid) }
}

/// The packaged app's content process hosted in an `ApplicationFrameWindow`.
fn content_pid(handle: Wid, host_pid: u32, class: &str) -> i64 {
    if class != "ApplicationFrameWindow" {
        return 0;
    }
    struct Search {
        host: u32,
        found: u32,
    }
    unsafe extern "system" fn visit(child: HWND, state: LPARAM) -> BOOL {
        let search = &mut *(state.0 as *mut Search);
        if class_name(wid(child)) != "Windows.UI.Core.CoreWindow" {
            return BOOL(1);
        }
        let pid = pid_of(wid(child));
        if pid == 0 || pid == search.host {
            return BOOL(1);
        }
        search.found = pid;
        BOOL(0)
    }
    let mut search = Search { host: host_pid, found: 0 };
    // SAFETY: the callback only runs during this call and reads `search`.
    let _ = unsafe { EnumChildWindows(Some(hwnd(handle)), Some(visit), LPARAM(&mut search as *mut Search as isize)) };
    search.found as i64
}

pub fn info(handle: Wid, with_app: bool) -> Option<WindowInfo> {
    if !is_window(handle) {
        return None;
    }
    let (pid, thread) = pid_thread(handle);
    let frame = rect(handle).unwrap_or_default();
    let mut client = RECT::default();
    let mut origin = POINT::default();
    // SAFETY: both are valid out pointers.
    let has_client = unsafe { GetClientRect(hwnd(handle), &mut client) }.is_ok()
        && unsafe { windows::Win32::Graphics::Gdi::ClientToScreen(hwnd(handle), &mut origin) }.as_bool();
    let class = class_name(handle);
    let mut owner = owner_of(handle);
    // A native popup menu can have no owner; the GUI thread's menu owner is it.
    if owner == 0 && class == "#32768" {
        let mut gui = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        // SAFETY: gui is initialised with its size.
        if unsafe { GetGUIThreadInfo(thread, &mut gui) }.is_ok() {
            let menu_owner = wid(gui.hwndMenuOwner);
            if menu_owner != handle && is_window(menu_owner) && pid_of(menu_owner) == pid {
                owner = menu_owner;
            }
        }
    }
    let width = (frame.right - frame.left).max(0);
    let height = (frame.bottom - frame.top).max(0);
    Some(WindowInfo {
        handle,
        title: title(handle),
        content_pid: content_pid(handle, pid, &class),
        class_name: class,
        app: if with_app { process_name(pid) } else { String::new() },
        pid: pid as i64,
        parent_pid: parent_pid(pid) as i64,
        owner,
        focused: foreground() == handle,
        minimized: is_iconic(handle),
        maximized: is_zoomed(handle),
        x: frame.left,
        y: frame.top,
        width,
        height,
        client: if has_client {
            (origin.x, origin.y, (client.right - client.left).max(0), (client.bottom - client.top).max(0))
        } else {
            (frame.left, frame.top, width, height)
        },
    })
}

fn is_shown(info: &WindowInfo, handle: Wid) -> bool {
    unsafe { IsWindowVisible(hwnd(handle)) }.as_bool() && !is_cloaked(handle) && info.width > 0 && info.height > 0
}

fn enumerate(mut visit: impl FnMut(Wid)) {
    unsafe extern "system" fn each(handle: HWND, state: LPARAM) -> BOOL {
        let visit = &mut *(state.0 as *mut &mut dyn FnMut(Wid));
        visit(wid(handle));
        BOOL(1)
    }
    let mut dynamic: &mut dyn FnMut(Wid) = &mut visit;
    // SAFETY: the callback only runs during this call.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut dynamic as *mut &mut dyn FnMut(Wid) as isize)) };
}

/// Every window a person could see, with process names looked up once per process.
pub fn shown_windows(with_app: bool) -> Vec<WindowInfo> {
    let mut handles = Vec::new();
    enumerate(|handle| handles.push(handle));
    let mut apps: std::collections::HashMap<i64, String> = std::collections::HashMap::new();
    let mut shown = Vec::new();
    for handle in handles {
        let Some(mut window) = info(handle, false) else {
            continue;
        };
        if !is_shown(&window, handle) {
            continue;
        }
        if with_app {
            window.app = apps.entry(window.pid).or_insert_with(|| process_name(window.pid as u32)).clone();
        }
        shown.push(window);
    }
    shown
}

/// Whether `candidate` is reached from `owner` along the owner chain.
pub fn is_owned_by(candidate: Wid, owner: Wid) -> bool {
    if !is_window(candidate) || !is_window(owner) || candidate == owner {
        return false;
    }
    let mut seen = std::collections::HashSet::new();
    let mut current = candidate;
    while current != 0 && seen.insert(current) {
        current = owner_of(current);
        if current == owner {
            return true;
        }
    }
    false
}

pub fn related_windows(target: Wid) -> Vec<Wid> {
    if !is_window(target) {
        return Vec::new();
    }
    let mut related = Vec::new();
    enumerate(|handle| {
        if handle != target && unsafe { IsWindowVisible(hwnd(handle)) }.as_bool() && !is_cloaked(handle) && is_owned_by(handle, target) {
            related.push(handle);
        }
    });
    related
}

pub fn shares_process(first: Wid, second: Wid) -> bool {
    if !is_window(first) || !is_window(second) {
        return false;
    }
    let pid = pid_of(first);
    pid != 0 && pid == pid_of(second)
}

/// Same process, and drawn entirely inside the surface's frame.
pub fn is_contained_same_process(candidate: Wid, surface: Wid) -> bool {
    if !shares_process(candidate, surface) {
        return false;
    }
    let (Some(inner), Some(outer)) = (rect(candidate), rect(surface)) else {
        return false;
    };
    inner.right > inner.left
        && inner.bottom > inner.top
        && inner.left >= outer.left
        && inner.top >= outer.top
        && inner.right <= outer.right
        && inner.bottom <= outer.bottom
}

pub fn is_responding(handle: Wid) -> bool {
    is_window(handle) && !unsafe { IsHungAppWindow(hwnd(handle)) }.as_bool()
}

/// Queues the close request; the caller observes closure separately, since a
/// save dialog can hold the real close for a long time.
pub fn close(port: &WinPort, handle: Wid) -> Result<bool, String> {
    if !is_window(handle) {
        return Ok(false);
    }
    match port.post(handle, Posted::Close) {
        Ok(()) => Ok(true),
        Err(Refusal::Revoked) => Err(crate::port::REVOKED.into()),
        Err(Refusal::Isolated) => Err("background_blocked_uipi|Windows integrity isolation blocked the close request".into()),
        Err(refusal) => Err(format!("background_message_rejected|close request failed: {refusal:?}")),
    }
}

fn in_front(handle: Wid, foreground: Wid) -> bool {
    foreground == handle && !is_iconic(handle)
}

/// The foreground lock refuses a plain `SetForegroundWindow` to a process
/// without recent input: one no-name key from this process, sent with this
/// host's input marker, lifts that. Each of the bounded tries is a submission
/// of its own.
pub fn focus(port: &WinPort, handle: Wid) -> bool {
    if !is_window(handle) {
        return false;
    }
    if in_front(handle, foreground()) {
        return true;
    }
    if port.restore(handle).is_err() || port.set_foreground(handle).is_err() {
        return false;
    }
    if foreground() == handle || port.focus_try(handle) {
        return true;
    }
    if port.grant_foreground().is_err() {
        return false;
    }
    for _ in 0..3 {
        if port.focus_try(handle) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    false
}
/// The child window at a screen point inside `top`, descending only while the
/// child belongs to the same process as `top`.
pub fn child_at(parent: Wid, x: i32, y: i32) -> Option<Wid> {
    let mut point = POINT { x, y };
    // SAFETY: point is a valid in/out pointer.
    if !unsafe { windows::Win32::Graphics::Gdi::ScreenToClient(hwnd(parent), &mut point) }.as_bool() {
        return None;
    }
    // CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT
    let child = unsafe { ChildWindowFromPointEx(hwnd(parent), point, windows::Win32::UI::WindowsAndMessaging::CWP_FLAGS(0x7)) };
    let child = wid(child);
    (child != 0 && child != parent).then_some(child)
}

// --- the window's own rendering ------------------------------------------

fn capture_failure(code: &str, message: &str) -> String {
    format!("{code}|{message}")
}

/// The most pixels one capture may hold (EncodePixels,
/// WindowGraphicsCapture.cs:62; BeginWindowCapture).
pub(super) const PIXEL_BUDGET: i64 = 16_777_216;

/// One window as a capture found it (WindowCaptureTarget, MixWin32Window.cs:236-246).
#[derive(Debug, PartialEq)]
pub(super) struct Target {
    pub pid: u32,
    pub thread: u32,
    pub composited: bool,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

fn has_area(rect: &RECT) -> bool {
    rect.right > rect.left && rect.bottom > rect.top
}

/// The rectangle DWM draws the window in, without the invisible resize
/// border, or the window rect when DWM reports none (TryVisibleWindowBounds,
/// MixWin32Window.cs:136-147).
fn visible_rect(handle: Wid) -> Option<RECT> {
    let mut extended = RECT::default();
    // SAFETY: the out pointer and size describe one RECT.
    let read = unsafe {
        DwmGetWindowAttribute(hwnd(handle), DWMWA_EXTENDED_FRAME_BOUNDS, &mut extended as *mut RECT as *mut c_void, std::mem::size_of::<RECT>() as u32)
    };
    if read.is_ok() && has_area(&extended) { Some(extended) } else { rect(handle) }
}

/// The part of a window-rect frame (top-left at `window`) that lies inside
/// the visible `frame`: the frame's rectangle in screen coordinates, or None
/// when it is the whole frame or reaches outside it.
fn visible_crop(window: &Target, frame: &RECT) -> Option<RECT> {
    let inside = frame.left >= window.x && frame.top >= window.y && frame.right <= window.x + window.width && frame.bottom <= window.y + window.height;
    let whole = frame.left == window.x && frame.top == window.y && frame.right == window.x + window.width && frame.bottom == window.y + window.height;
    (inside && has_area(frame) && !whole).then_some(*frame)
}

/// The rows and columns of a BGRA frame `width` wide that `crop` (in the
/// frame's own pixels, inside it) keeps.
fn crop_pixels(bgra: &[u8], width: usize, crop: &RECT) -> Vec<u8> {
    let (left, right) = (crop.left as usize * 4, crop.right as usize * 4);
    let mut kept = Vec::with_capacity((right - left) * (crop.bottom - crop.top) as usize);
    for row in crop.top as usize..crop.bottom as usize {
        kept.extend_from_slice(&bgra[row * width * 4 + left..row * width * 4 + right]);
    }
    kept
}

/// BeginWindowCapture (MixWin32Window.cs:247-287): `composited` measures the
/// visible frame a compositor capture covers.
pub(super) fn begin_capture(handle: Wid, composited: bool) -> Result<Target, String> {
    if !is_window(handle) {
        return Err(capture_failure("capture_source_unavailable", "exact native window is stale or invalid"));
    }
    if is_iconic(handle) {
        return Err(capture_failure("capture_minimized", "minimized native window has no rendered surface"));
    }
    if is_cloaked(handle) {
        return Err(capture_failure("capture_cloaked", cloaked_reason(on_other_desktop(handle))));
    }
    let bounds = if composited { visible_rect(handle) } else { rect(handle) }
        .ok_or_else(|| capture_failure("capture_source_unavailable", "could not read exact native window bounds"))?;
    let width = bounds.right - bounds.left;
    let height = bounds.bottom - bounds.top;
    if width <= 0 || height <= 0 || (width as i64) * (height as i64) > PIXEL_BUDGET {
        return Err(capture_failure("capture_source_unavailable", "exact native window bounds exceed the capture budget"));
    }
    let (pid, thread) = pid_thread(handle);
    if pid == 0 || thread == 0 {
        return Err(capture_failure("capture_source_unavailable", "native window identity is unavailable"));
    }
    Ok(Target { pid, thread, composited, x: bounds.left, y: bounds.top, width, height })
}

/// AssertWindowCaptureStable (MixWin32Window.cs:288-297).
pub(super) fn assert_capture_stable(handle: Wid, before: &Target) -> Result<(), String> {
    if begin_capture(handle, before.composited)? == *before {
        Ok(())
    } else {
        Err(capture_failure("capture_geometry_changed", "native window changed during capture"))
    }
}

/// Straight RGBA as a PNG.
pub(super) fn encode_png(rgba: &[u8], width: i32, height: i32) -> Result<Vec<u8>, String> {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, width as u32, height as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(rgba))
        .map_err(|error| capture_failure("capture_source_unavailable", &format!("png encoding failed: {error}")))?;
    Ok(png)
}

/// At least 99.5% of up to 4096 sampled pixels with every channel at or below 4.
fn is_blank_black(bgra: &[u8], width: usize, height: usize) -> bool {
    let total = width * height;
    let stride = (total / 4096).max(1);
    let (mut sampled, mut black) = (0usize, 0usize);
    let mut pixel = 0;
    while pixel < total {
        let offset = pixel * 4;
        sampled += 1;
        if bgra[offset] <= 4 && bgra[offset + 1] <= 4 && bgra[offset + 2] <= 4 {
            black += 1;
        }
        pixel += stride;
    }
    black as f64 >= sampled as f64 * 0.995
}

/// Asks the window to render into our bitmap; never reads a desktop DC for pixels.
pub fn window_surface(handle: Wid) -> Result<Surface, String> {
    let before = begin_capture(handle, false)?;
    // PrintWindow blocks on a window that never answers; a hung one is
    // recoverable, so the plan moves on to the compositor capture.
    if !is_responding(handle) {
        return Err(capture_failure("capture_timeout", "window is not responding"));
    }
    let (mut bgra, flags) = print_window_pixels(handle, &before)?;
    assert_capture_stable(handle, &before)?;
    let width = before.width as usize;
    // PrintWindow draws the whole window rect, the invisible resize
    // border a black margin: keep the frame DWM shows.
    let (mut x, mut y, mut width_px, mut height_px) = (before.x, before.y, before.width, before.height);
    if let Some(frame) = visible_rect(handle).and_then(|frame| visible_crop(&before, &frame)) {
        let crop = RECT { left: frame.left - before.x, top: frame.top - before.y, right: frame.right - before.x, bottom: frame.bottom - before.y };
        bgra = crop_pixels(&bgra, width, &crop);
        (x, y) = (frame.left, frame.top);
        (width_px, height_px) = (frame.right - frame.left, frame.bottom - frame.top);
    }
    for pixel in bgra.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    let png = encode_png(&bgra, width_px, height_px)?;
    Ok(Surface { png, x, y, width: width_px, height: height_px, print_window_flags: Some(flags) })
}

/// The window's BGRA pixels as it renders itself into a bitmap of `before`'s size, and the PrintWindow flags that produced them.
fn print_window_pixels(handle: Wid, before: &Target) -> Result<(Vec<u8>, &'static str), String> {
    let (width, height) = (before.width as usize, before.height as usize);
    let header = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: before.width,
        biHeight: -before.height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let info = BITMAPINFO { bmiHeader: header, ..Default::default() };
    // SAFETY: every GDI object created here is released before returning.
    unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0);
        let outcome = (|| -> Result<(Vec<u8>, &'static str), String> {
            let bitmap = bitmap.map_err(|_| capture_failure("capture_source_unavailable", "window bitmap is unavailable"))?;
            let previous = SelectObject(dc, bitmap.into());
            let pixels = std::slice::from_raw_parts_mut(bits as *mut u8, width * height * 4);
            // PW_RENDERFULLCONTENT reads the composed surface; a window never
            // composed renders black that way but still paints on request.
            let mut flags = "2";
            let mut rendered = PrintWindow(hwnd(handle), dc, PRINT_WINDOW_FLAGS(0x2)).as_bool();
            if !rendered || is_blank_black(pixels, width, height) {
                flags = "2,0";
                pixels.fill(0);
                rendered = PrintWindow(hwnd(handle), dc, PRINT_WINDOW_FLAGS(0)).as_bool();
            }
            let copy = pixels.to_vec();
            SelectObject(dc, previous);
            let _ = DeleteObject(bitmap.into());
            if !rendered {
                return Err(capture_failure("capture_source_unavailable", "window-owned rendering is unavailable"));
            }
            Ok((copy, flags))
        })();
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_frame_with_area_replaces_the_window_rect() {
        let frame = |left, top, right, bottom| RECT { left, top, right, bottom };
        assert!(has_area(&frame(-7, 0, 1913, 1040)));
        assert!(!has_area(&RECT::default()));
        assert!(!has_area(&frame(10, 10, 10, 50)));
        assert!(!has_area(&frame(10, 50, 90, 50)));
        assert!(!has_area(&frame(90, 10, 10, 50)));
    }

    #[test]
    fn a_frame_is_cropped_to_the_visible_bounds_inside_the_window_rect() {
        let window = Target { pid: 1, thread: 1, composited: false, x: 100, y: 50, width: 4, height: 3 };
        let frame = |left, top, right, bottom| RECT { left, top, right, bottom };
        assert_eq!(visible_crop(&window, &frame(101, 50, 103, 52)), Some(frame(101, 50, 103, 52)));
        assert_eq!(visible_crop(&window, &frame(100, 50, 104, 53)), None);
        assert_eq!(visible_crop(&window, &frame(99, 50, 104, 53)), None);
        assert_eq!(visible_crop(&window, &frame(101, 51, 101, 53)), None);
        // 4x3 pixels numbered 0..12 in the blue channel; keep columns 1..3, rows 0..2.
        let bgra: Vec<u8> = (0..12u8).flat_map(|n| [n, 0, 0, 0]).collect();
        let kept = crop_pixels(&bgra, 4, &frame(1, 0, 3, 2));
        let blues: Vec<u8> = kept.chunks_exact(4).map(|pixel| pixel[0]).collect();
        assert_eq!(blues, [1, 2, 5, 6]);
    }

    #[test]
    fn a_window_on_another_virtual_desktop_is_named_so() {
        assert!(cloaked_reason(true).contains("another virtual desktop"), "{}", cloaked_reason(true));
        assert!(!cloaked_reason(false).contains("virtual desktop"));
    }

    /// A frame seen drawing its page is judged by its own renderers: another parked renderer of its process (a sibling window's, a
    /// background tab's) does not mark it, and a page found parked stays so until its frame shows a renderer.
    #[test]
    fn a_frame_seen_drawing_is_judged_by_its_own_renderers() {
        let (frame, own, other) = (1, 10, 20);
        let both_parked = |renderer: Wid| renderer == own || renderer == other;
        let mut pages = Pages::default();
        assert_eq!(pages.judge(frame, vec![own], false, both_parked, || true), Some(false));
        assert_eq!(pages.judge(frame, Vec::new(), false, both_parked, || true), None, "in sight between two tabs");
        assert_eq!(pages.judge(frame, Vec::new(), true, |renderer| renderer == other, || true), None, "covered, its own renderer not parked");
        assert_eq!(pages.judge(frame, Vec::new(), true, both_parked, || true), Some(true));
        assert_eq!(pages.judge(frame, Vec::new(), false, both_parked, || true), Some(true), "brought forward before its renderer is back");
        assert_eq!(pages.judge(frame, vec![own], false, both_parked, || true), Some(false));
        assert_eq!(pages.judge(frame, Vec::new(), false, both_parked, || true), None);
    }

    /// A frame never seen drawing its page (covered before the helper first looked) is judged by its process: covered while a
    /// renderer of its process sits parked, it is parked, and stays so until it shows a renderer. A covered window just opened
    /// is warned the same way, which a focus ends; a frame in sight, or a process with nothing parked, is not.
    #[test]
    fn a_frame_never_seen_drawing_is_judged_by_its_process() {
        let none_of_its_own = |_: Wid| false;
        let mut pages = Pages::default();
        assert_eq!(pages.judge(1, Vec::new(), true, none_of_its_own, || true), Some(true), "covered before the helper started");
        assert_eq!(pages.judge(1, Vec::new(), false, none_of_its_own, || false), Some(true), "focused before its renderer is back");
        assert_eq!(pages.judge(1, vec![10], false, none_of_its_own, || true), Some(false));
        assert_eq!(pages.judge(2, Vec::new(), true, none_of_its_own, || false), None, "nothing of its process parked");
        assert_eq!(pages.judge(3, Vec::new(), false, none_of_its_own, || panic!("a frame in sight asks nothing of its process")), None);
        assert_eq!(pages.judge(4, Vec::new(), true, none_of_its_own, || true), Some(true), "just opened and covered: warned");
        assert_eq!(pages.judge(4, vec![40], false, none_of_its_own, || true), Some(false), "its focus shows its page");
    }

    #[test]
    fn only_windows_covering_all_of_a_frame_cover_it() {
        let rect = |left, top, right, bottom| RECT { left, top, right, bottom };
        let frame = rect(0, 0, 100, 100);
        assert!(fully_covered(&frame, &[rect(-10, -10, 110, 110)]));
        assert!(fully_covered(&frame, &[rect(0, 0, 60, 100), rect(50, 0, 100, 100)]));
        assert!(!fully_covered(&frame, &[rect(0, 0, 100, 99)]), "one row still shows");
        assert!(!fully_covered(&frame, &[rect(0, 0, 60, 100), rect(61, 0, 100, 100)]));
        assert!(!fully_covered(&frame, &[]));
    }
}
