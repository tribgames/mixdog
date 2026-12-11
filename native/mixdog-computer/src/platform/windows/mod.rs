//! The Windows desktop: Win32 windows and `SendInput` for foreground input,
//! window messages for background input, UI Automation for the accessibility
//! tree, the shell for launching, and Windows OCR.

mod activation_guard;
mod activation_restore;
mod background;
mod bounded;
mod capture_budget;
mod cursor_theme;
mod edit;
pub mod elevated;
mod encode;
mod foreground_lock;
pub(crate) use foreground_lock::lease_now_ms;
pub(crate) mod input;
mod layout;
mod ledger;
mod msaa;
mod msaa_element;
pub(crate) mod native;
mod native_state;
mod observe;
mod process;
mod saved_login;
mod screen_input;
mod shell;
mod uia;
mod wgc;

use super::{
    AppEntry, Background, Button, CaptureFailure, Desktop, Integrity, Launched, SavedLoginReads, Surface, UNKNOWN_CAPTURE_BACKEND, Wid, WinState, WindowInfo,
};
use crate::a11y::Accessibility;
use crate::keys::{Key, Mod};
use crate::lease_api::ForegroundLease;
use crate::observer::Shared;
use crate::port::Scope;
use crate::port::windows::WinPort;
use crate::protocol::{Obj, Req};
use serde_json::Value;
use std::cell::RefCell;
use std::sync::Arc;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};

pub fn release_owned_input() -> Result<(), String> {
    input::release_owned(crate::config::input_marker())
}

pub fn recover_inactive_ledger() -> Result<(), String> {
    ledger::replay()
}

pub fn cursor_watchdog(parent_pid: &str) -> i32 {
    cursor_theme::watchdog::run(parent_pid)
}

/// The remote screen's input process (crate::screen_input); the exit code.
pub fn screen_input() -> i32 {
    screen_input::run()
}

pub fn parent_pid(pid: i64) -> i64 {
    if pid <= 0 || pid > u32::MAX as i64 {
        return 0;
    }
    native::parent_pid(pid as u32) as i64
}

pub struct WinDesktop {
    /// The executor's effect port: every input and change this desktop makes goes through it.
    port: Arc<WinPort>,
    sender: input::Sender,
    background: background::WinBackground,
    accessibility: Option<uia::Uia>,
    saved: saved_login::Reads,
    observer: Arc<Shared>,
    /// What each browser frame was seen drawing its page with.
    pages: RefCell<native::Pages>,
}

impl WinDesktop {
    pub fn new(observer: Arc<Shared>, marker: i64, scope: &Scope) -> WinDesktop {
        // SAFETY: process-wide setup on the thread that serves every request.
        // UI Automation hit-tests and the pointer move in physical pixels, so
        // the host must be per-monitor aware for both sides to agree on a point.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let port = WinPort::new(scope, marker);
        observe::start(observer.clone(), marker);
        WinDesktop {
            sender: input::Sender::new(port.clone()),
            background: background::WinBackground::new(observer.clone(), port.clone()),
            accessibility: uia::Uia::new(observer.clone(), port.clone()).ok(),
            saved: saved_login::Reads(port.clone()),
            observer,
            port,
            pages: RefCell::default(),
        }
    }
}

impl Desktop for WinDesktop {
    fn name(&self) -> &'static str {
        "windows"
    }

    fn element_source(&self) -> &'static str {
        "uia"
    }

    fn windows(&self) -> Result<Vec<WindowInfo>, String> {
        Ok(native::shown_windows(true))
    }

    fn info(&self, handle: Wid) -> Option<WindowInfo> {
        native::info(handle, true)
    }

    fn foreground(&self) -> Wid {
        native::foreground()
    }

    fn focus(&self, handle: Wid) -> bool {
        native::focus(&self.port, handle)
    }

    fn window_at_point(&self, x: i32, y: i32) -> Wid {
        native::window_at_point(x, y)
    }

    fn related_windows(&self, handle: Wid) -> Vec<Wid> {
        native::related_windows(handle)
    }

    fn is_owned_by(&self, candidate: Wid, owner: Wid) -> bool {
        native::is_owned_by(candidate, owner)
    }

    fn is_visible_focus_home(&self, handle: Wid) -> bool {
        native::is_visible(handle) && !native::is_cloaked(handle) && !native::is_iconic(handle)
    }

    fn is_contained(&self, candidate: Wid, surface: Wid) -> bool {
        candidate != 0 && (candidate == surface || native::is_contained_same_process(candidate, surface))
    }

    fn integrity(&self, handle: Wid) -> Option<Integrity> {
        Some(native::integrity(handle))
    }

    fn content_parked(&self, handle: Wid) -> Option<bool> {
        native::chromium_content_parked(handle, &mut self.pages.borrow_mut())
    }

    fn browser_frame(&self, handle: Wid) -> Option<bool> {
        native::is_window(handle).then(|| native::is_chromium_frame(handle))
    }

    fn window_surface(&self, handle: Wid) -> Result<Surface, String> {
        native::window_surface(handle)
    }

    fn move_window(&self, handle: Wid, x: i32, y: i32, width: i32, height: i32) -> Result<(), String> {
        if self.port.move_window(handle, x, y, width, height)? { Ok(()) } else { Err(format!("could not move window: {}", super::window_id(handle))) }
    }

    fn set_window_state(&self, handle: Wid, state: WinState) -> Result<(), String> {
        self.port.show(handle, state)
    }

    fn close_window(&self, handle: Wid) -> Result<bool, String> {
        native::close(&self.port, handle)
    }

    fn terminate(&self, pid: i64) -> Result<(), String> {
        if pid <= 0 || pid > u32::MAX as i64 {
            return Err(format!("invalid pid {pid}"));
        }
        native::terminate(&self.port, pid as u32)
    }

    fn is_responding(&self, handle: Wid) -> bool {
        native::is_responding(handle)
    }

    fn cursor(&self) -> (i32, i32) {
        native::cursor()
    }

    fn move_pointer(&self, x: i32, y: i32) -> Result<(), String> {
        self.sender.move_to(x, y)
    }

    fn button(&self, button: Button, down: bool, _x: i32, _y: i32, _clicks: u32) -> Result<(), String> {
        self.sender.button(button, down)
    }

    fn drag_move(&self, x: i32, y: i32) -> Result<(), String> {
        self.sender.move_to(x, y)
    }

    fn wheel(&self, x: i32, y: i32, clicks: i32, horizontal: bool) -> Result<(), String> {
        self.sender.move_to(x, y)?;
        self.sender.wheel(clicks, horizontal)
    }

    fn key(&self, key: Key, down: bool) -> Result<(), String> {
        self.sender.key(key, down)
    }

    fn text(&self, text: &str) -> Result<(), String> {
        self.sender.text(text)
    }

    fn input_held(&self) -> bool {
        input::any_held()
    }

    fn desktop_ready(&self) -> bool {
        input::desktop_ready()
    }

    fn pid_of(&self, handle: Wid) -> u32 {
        native::pid_of(handle)
    }

    fn window_owner_identity(&self, handle: Wid) -> String {
        match native::pid_thread(handle) {
            (pid, thread) if native::is_window(handle) && pid != 0 && thread != 0 => format!("{pid}:{thread}"),
            _ => String::new(),
        }
    }

    fn background(&self) -> Option<&dyn Background> {
        Some(&self.background)
    }

    fn accessibility(&self) -> Option<&dyn Accessibility> {
        self.accessibility.as_ref().map(|uia| uia as &dyn Accessibility)
    }

    fn clipboard_read(&self) -> Result<String, String> {
        shell::clipboard_read()
    }

    fn clipboard_write(&self, text: &str) -> Result<bool, String> {
        shell::clipboard_write(&self.port, text)
    }

    fn launch(&self, target: &str, app: Option<&AppEntry>) -> Result<Launched, String> {
        shell::launch(&self.port, target, app)
    }

    fn installed_apps(&self) -> Result<Vec<AppEntry>, String> {
        shell::installed_apps()
    }

    fn ocr(&self, image: &[u8], language: &str, max_words: usize) -> Result<Value, String> {
        shell::ocr(image, language, max_words)
    }

    fn ocr_status(&self, language: &str) -> Value {
        shell::ocr_status(language)
    }

    fn encode_image(&self, rgba: &[u8], width: u32, height: u32, quality: Option<u8>) -> Option<(&'static str, Vec<u8>)> {
        match quality {
            Some(quality) => encode::encode(rgba, width, height, quality),
            None => encode::png(rgba, width, height).ok().map(|bytes| ("image/png", bytes)),
        }
    }

    fn resolve_glyph(&self, glyph: char) -> Option<(u16, Vec<Mod>)> {
        layout::resolve_glyph(glyph)
    }

    /// The cursor must land exactly where it was sent
    /// (AssertCursorPosition, MixWin32Foreground.cs:160-168).
    fn cursor_tolerance(&self) -> i32 {
        0
    }

    fn window_surface_backend(&self, handle: Wid, backend: &str, work_ms: u32) -> Result<Surface, CaptureFailure> {
        match backend {
            "print_window" => self.window_surface(handle).map_err(CaptureFailure::from),
            "wgc" => wgc::window_surface(handle, work_ms),
            _ => Err(UNKNOWN_CAPTURE_BACKEND.to_string().into()),
        }
    }

    fn guard_semantic(
        &self,
        target: Wid,
        request_id: i64,
        lease: &dyn ForegroundLease,
        op: &mut dyn FnMut() -> Result<Obj, String>,
    ) -> (Result<Obj, String>, Option<Value>) {
        activation_guard::guard(&self.observer, &self.port, target, request_id, lease, op)
    }

    fn process_fate(&self, pid: &str, created: &str) -> Value {
        process::fate(pid, created)
    }

    fn saved_login(&self) -> Option<&dyn SavedLoginReads> {
        Some(&self.saved)
    }

    fn elevated_run(&self, req: &Req) -> Option<Result<Obj, String>> {
        elevated::run(self.port.scope(), req)
    }

    fn cursor_theme_reserve(&self) -> Result<bool, String> {
        cursor_theme::reserve()
    }

    fn cursor_theme_begin(&self, decorate: bool) -> Result<bool, String> {
        cursor_theme::begin(decorate)
    }

    fn cursor_theme_end(&self) -> Result<bool, String> {
        cursor_theme::end()
    }

    fn release_process_holds(&self) {
        let _ = foreground_lock::process().release();
    }
}
