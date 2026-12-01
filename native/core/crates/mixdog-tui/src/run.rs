//! The run loop of the terminal UI: the boot sequence, the event loop and the teardown.
//!
//! Boot: refuse without a TTY on stdin (two lines, exit 1); install the stderr guard; enter the alternate screen
//! and the modes at once; paint the boot splash; connect the session store (ensure the core, start or resume the thread with the
//! CLI options); apply the theme and write the terminal background before the first frame; touch the project (best effort);
//! resolve the onboarding verdict; mount; turn mouse tracking on unless `MIXDOG_TUI_MOUSE` says no; run.
//!
//! The terminal's reads are decoded on an input thread, which also runs the decoder's lone-ESC wait. The loop waits on one
//! channel that carries the decoded input, the resizes and the store's events, and on the next deadline of any timer (the
//! application's panel timers, the resize settle, the frame pacer, the store tick). A frame is drawn at most once per
//! [`TUI_FRAME_MS`]; every flushed frame is the render acknowledgement the store's frame-batched publication waits for.
//!
//! It ends through the application's exit flow (`/exit`, `/quit`), a signal, a dead stdio or a panic. The normal teardown: the
//! reader stops, the store is disposed within `MIXDOG_TUI_EXIT_WAIT_MS` (2500 ms by default), the terminal is
//! restored, the stderr guard is released, and the hard-exit timer is armed. `MIXDOG_BOOT_PROFILE` (1, true, yes or on) writes a
//! line per boot phase to the stderr log.

use std::io::{IsTerminal, Write, stdin, stdout};
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use mixdog_launch::ensure_core::{EnsureOptions, client_error_line, ensure_core};
use mixdog_session_view::store::{SessionStore, StoreError, StoreEvent, StoreOptions};
use mixdog_term::console::{RawConsole, terminal_size};
use mixdog_term::frame::{FrameWriter, PacedFrames, TUI_FRAME_MS};
use mixdog_term::guard::{
    CleanupConfig, ExitSettings, SignalCleanup, StderrGuard, StdioEvent, StdioSource, TerminalGuard, TerminalRestorer, install_panic_hook, schedule_hard_exit,
};
use mixdog_term::modes::{BRACKETED_PASTE_ON, ModeEnv, TerminalModes, screen_entry_sequence};
use mixdog_term::reader::{ReaderHandle, TermEvent, spawn_reader};
use mixdog_term::{Decoder, InputEvent};
use mixdog_tui_style::color::Styler;
use mixdog_tui_style::color_level::ColorEnvironment;
use mixdog_tui_style::theme::{current_palette, set_theme, terminal_background_sequence};
use serde_json::{Value, json};
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::sync::broadcast::error::RecvError;

use crate::app::clock::Clock;
use crate::app::store::{AppStore, SessionStoreIo};
use crate::app::{AppOptions, AppState};
use crate::handlers::exit::{EXIT_RESTORE_SEQUENCE, ExitStep};
use crate::view::welcome::{boot_splash, windows_like_terminal};

/// How the terminal UI is started (the CLI options of `mixdog`).
#[derive(Clone, Debug, Default)]
pub struct TuiOptions {
    pub cwd: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub fast: bool,
    pub web_search: bool,
    /// `toolMode` of the session options.
    pub tool_mode: Option<String>,
    /// The core is another machine's.
    pub remote: bool,
    /// `--onboarding`: the first-run wizard runs again.
    pub force_onboarding: bool,
    /// `--worktree [name]` / `--no-worktree`; none follows the worktree settings default (`{ mode: 'default' }`).
    pub worktree: Option<Value>,
    /// A stored session to resume.
    pub resume: Option<String>,
    /// The footer's renderer (`initialStatusLine` and the hook of `StatusLine`); none paints no statusline text.
    pub statusline: Option<crate::footer::StatuslineRenderer>,
}

/// The two lines printed when stdin is not a terminal.
pub const NO_TTY_MESSAGE: &str = "mixdog: the TUI needs an interactive terminal (TTY).\nRun it directly in a terminal, or use --plain for the readline REPL.\n";

/// How long the loop sleeps at most while the session is idle: the store publishes only when asked (once per frame) and does not
/// say when it changed.
const STORE_POLL_IDLE_MS: u64 = 33;

/// `/^(1|true|yes|on)$/i`.
fn is_on_word(value: &str) -> bool {
    ["1", "true", "yes", "on"].iter().any(|word| value.eq_ignore_ascii_case(word))
}

/// The boot-phase lines of `MIXDOG_BOOT_PROFILE`: `[mixdog-boot] +<ms>ms tui:<event> key=value ...`.
#[derive(Clone, Copy, Debug)]
pub struct BootProfile {
    enabled: bool,
    start: Instant,
}

impl BootProfile {
    pub fn new(enabled: bool, start: Instant) -> Self {
        Self { enabled, start }
    }

    pub fn from_vars(var: impl Fn(&str) -> Option<String>, start: Instant) -> Self {
        Self::new(var("MIXDOG_BOOT_PROFILE").is_some_and(|value| is_on_word(&value)), start)
    }

    /// The line of a phase, `None` when profiling is off; a field with no value is left out and white space in a value is `_`.
    pub fn line(&self, event: &str, fields: &[(&str, Option<String>)], now: Instant) -> Option<String> {
        if !self.enabled {
            return None;
        }
        let elapsed = now.saturating_duration_since(self.start).as_secs_f64() * 1000.0;
        let mut line = format!("[mixdog-boot] +{elapsed:.1}ms tui:{event}");
        for (key, value) in fields {
            if let Some(value) = value.as_deref().filter(|value| !value.is_empty()) {
                let compact = value.split_whitespace().collect::<Vec<_>>().join("_");
                line.push_str(&format!(" {key}={compact}"));
            }
        }
        Some(line)
    }

    /// Writes the line to stderr (the stderr guard sends it to the log).
    pub fn log(&self, event: &str, fields: &[(&str, Option<String>)]) {
        if let Some(line) = self.line(event, fields, Instant::now()) {
            eprintln!("{line}");
        }
    }
}

/// What the loop waits on.
enum LoopEvent {
    /// A decoded terminal input.
    Input(InputEvent),
    /// The terminal's new size as `(columns, rows)`.
    Resize(u16, u16),
    /// The terminal input is gone ([`TermEvent::Closed`]).
    InputClosed,
    Store(StoreEvent),
    /// The store's disposal finished (in time or not).
    Disposed,
    /// A worker finished a read the application waits for (a paste); the turn after it takes the answer.
    Wake,
}

/// The store and the runtime that serves it, for the thread a signal runs the cleanup on.
type SharedStore = Arc<Mutex<Option<(Arc<SessionStore>, Handle)>>>;

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The signal and stdio-death cleanup: the terminal is restored first, then the session is disposed within the exit wait.
fn install_cleanup(settings: &ExitSettings, restorer: &TerminalRestorer, shared: &SharedStore) -> SignalCleanup {
    let mut config = CleanupConfig::new("mixdog-tui");
    config.timeout = settings.cleanup_timeout();
    config.before_cleanup = Some(restorer.hook());
    config.restore_terminal = Some(restorer.hook());
    config.after_cleanup = Some(restorer.hook());
    let slot = Arc::clone(shared);
    config.cleanup = Some(Arc::new(move |reason: &str| {
        let taken = held(&slot).take();
        if let Some((store, handle)) = taken {
            handle.block_on(store.dispose(reason));
        }
    }));
    SignalCleanup::install(config)
}

/// The text a failed boot prints: the protocol's line for a refused connection, else `mixdog: <message>`.
fn boot_error_line(error: &StoreError) -> String {
    match error {
        StoreError::Client(client) => client_error_line(client),
        other => format!("mixdog: {other}"),
    }
}

/// `Date`-free elapsed milliseconds with one decimal, as the boot profile prints them.
fn elapsed_ms(since: Instant) -> Option<String> {
    Some(format!("{:.1}", since.elapsed().as_secs_f64() * 1000.0))
}

/// Forwards the store's events into the loop's channel.
fn spawn_store_forwarder(runtime: &Runtime, store: &Arc<SessionStore>, tx: Sender<LoopEvent>) {
    let mut events = store.subscribe();
    runtime.spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => {
                    if tx.send(LoopEvent::Store(event)).is_err() {
                        break;
                    }
                }
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            }
        }
    });
}

/// Starts the terminal reader and the input thread that decodes its events into the loop's channel.
fn start_reader(tx: Sender<LoopEvent>) -> ReaderHandle {
    let (term_tx, term_rx) = mpsc::channel::<TermEvent>();
    let handle = spawn_reader(term_tx);
    // The input thread ends when the reader's sender is dropped with the reader.
    let _ = std::thread::Builder::new().name("mixdog-tui-input".to_owned()).spawn(move || forward_input(&term_rx, &tx, Instant::now));
    handle
}

/// Decodes the reader's events into the loop's channel until either side is gone, on the clock `now`. Whether an escape
/// sequence split across reads is joined or flushed as typed is decided by when its reads came; a frame that holds the loop up
/// past the decoder's wait cannot turn an in-time continuation into text.
fn forward_input(term_rx: &Receiver<TermEvent>, tx: &Sender<LoopEvent>, now: impl Fn() -> Instant) {
    let mut decoder = Decoder::new();
    loop {
        let received = match decoder.next_deadline() {
            Some(due) => term_rx.recv_timeout(due.saturating_duration_since(now())),
            None => term_rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let events: Vec<LoopEvent> = match received {
            Ok(TermEvent::Bytes(bytes)) => decoder.feed(&bytes, now()).into_iter().map(LoopEvent::Input).collect(),
            Ok(TermEvent::Resize(columns, rows)) => vec![LoopEvent::Resize(columns, rows)],
            Ok(TermEvent::Closed) => vec![LoopEvent::InputClosed],
            Err(RecvTimeoutError::Timeout) => decoder.flush_due(now()).into_iter().map(LoopEvent::Input).collect(),
            Err(RecvTimeoutError::Disconnected) => return,
        };
        for event in events {
            if tx.send(event).is_err() {
                return;
            }
        }
    }
}

/// Where the background store disposal is in its lifecycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DisposeState {
    Idle,
    Running,
    Done,
}

/// Owns the background `SessionStore::dispose` lifecycle shared between the event loop and `Driver::shutdown`.
struct StoreDispose {
    store: Arc<SessionStore>,
    runtime: Handle,
    tx: Sender<LoopEvent>,
    state: DisposeState,
}

impl StoreDispose {
    fn new(store: Arc<SessionStore>, runtime: Handle, tx: Sender<LoopEvent>) -> Self {
        Self { store, runtime, tx, state: DisposeState::Idle }
    }

    /// Starts the store's disposal off the loop, once.
    fn start(&mut self) {
        if self.state != DisposeState::Idle {
            return;
        }
        self.state = DisposeState::Running;
        let store = Arc::clone(&self.store);
        let handle = self.runtime.clone();
        let tx = self.tx.clone();
        let _ = std::thread::Builder::new().name("mixdog-tui-dispose".to_owned()).spawn(move || {
            handle.block_on(store.dispose("cli-react-exit"));
            let _ = tx.send(LoopEvent::Disposed);
        });
    }

    /// Records that the main loop already consumed `LoopEvent::Disposed`.
    fn settled(&mut self) {
        self.state = DisposeState::Done;
    }

    /// Ensures disposal has started and waits for it to finish within `wait_timeout`.
    fn finish(&mut self, rx: &Receiver<LoopEvent>, wait_timeout: Duration) {
        if self.state == DisposeState::Idle {
            self.start();
        }
        if self.state == DisposeState::Done {
            return;
        }
        let limit = Instant::now() + wait_timeout;
        loop {
            match rx.recv_timeout(limit.saturating_duration_since(Instant::now())) {
                Ok(LoopEvent::Disposed) => {
                    self.state = DisposeState::Done;
                    break;
                }
                Ok(_) => {}
                Err(_) => {
                    eprintln!("mixdog-tui dispose timed out after {}ms", wait_timeout.as_millis());
                    break;
                }
            }
        }
    }
}

/// The event loop's state.
struct Driver {
    app: AppState,
    clock: Clock,
    start: Instant,
    env: ModeEnv,
    restorer: TerminalRestorer,
    store: Arc<SessionStore>,
    dispose: StoreDispose,
    frames: PacedFrames<std::io::Stdout>,
    size: (u16, u16),
    dirty: bool,
    frame_due: Option<u64>,
    turns: u8,
    cleanup: SignalCleanup,
    was_busy: bool,
}

impl Driver {
    #[allow(clippy::too_many_arguments)]
    fn new(
        app: AppState,
        clock: Clock,
        env: &ModeEnv,
        restorer: TerminalRestorer,
        store: Arc<SessionStore>,
        runtime: Handle,
        tx: Sender<LoopEvent>,
        size: (u16, u16),
        cleanup: SignalCleanup,
    ) -> Self {
        // Windows builds that run this program all pass colour-support's truecolor threshold; the release string stands for that.
        let release = cfg!(windows).then(|| "10.0.19041".to_owned());
        let level = ColorEnvironment::from_process(stdout().is_terminal(), release).level();
        let ack_store = Arc::clone(&store);
        // The render acknowledgement: a flushed frame is the store's next publication boundary.
        let frames = PacedFrames::new(FrameWriter::new(stdout(), level), move |_ack| {
            ack_store.tick();
        });
        let dispose = StoreDispose::new(Arc::clone(&store), runtime, tx);
        Self {
            app,
            clock,
            start: Instant::now(),
            env: *env,
            restorer,
            store,
            dispose,
            frames,
            size,
            dirty: true,
            frame_due: None,
            turns: 0,
            cleanup,
            was_busy: false,
        }
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// The loop; the process exit code.
    fn run(&mut self, rx: &Receiver<LoopEvent>) -> i32 {
        if let Some(sequence) = self.app.chrome.extended_keys_once(true, &self.env) {
            let _ = self.restorer.write(&sequence);
        }
        loop {
            let now = self.now_ms();
            self.clock.set(now);
            let wait = self.wait_ms(now);
            let mut next = match rx.recv_timeout(Duration::from_millis(wait)) {
                Ok(event) => Some(event),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return 0,
            };
            self.clock.set(self.now_ms());
            // Everything already waiting is handled before the next frame.
            while let Some(event) = next.take().or_else(|| rx.try_recv().ok()) {
                if let Some(code) = self.handle(event) {
                    return code;
                }
            }
            if let Some(code) = self.turn() {
                return code;
            }
        }
    }

    /// How long the loop may sleep: until the nearest deadline, never past the store poll.
    fn wait_ms(&self, now: u64) -> u64 {
        let mut wait = if self.store_busy() { TUI_FRAME_MS } else { STORE_POLL_IDLE_MS };
        let mut consider = |due: Option<u64>| {
            if let Some(due) = due {
                wait = wait.min(due.saturating_sub(now));
            }
        };
        consider(self.app.next_deadline());
        consider(self.app.mouse_deadline());
        consider(self.app.statusline_wake_in_ms().map(|wait| now + wait.ceil() as u64));
        consider(self.frame_due);
        consider(self.app.chrome.next_due().map(|due| due.max(0.0) as u64));
        wait.max(1)
    }

    fn store_busy(&self) -> bool {
        let state = self.store.state();
        state.get("busy") == Some(&Value::Bool(true)) || state.get("commandBusy") == Some(&Value::Bool(true))
    }

    /// One event; `Some(code)` ends the loop.
    fn handle(&mut self, event: LoopEvent) -> Option<i32> {
        match event {
            LoopEvent::Input(input) => {
                self.input(input);
                self.dirty = true;
            }
            LoopEvent::Resize(columns, rows) => {
                self.size = (columns, rows);
                if self.app.chrome.on_resize_event(self.now_ms() as f64) {
                    self.apply_size();
                }
            }
            LoopEvent::InputClosed => {
                // The input is gone: the teardown a signal runs, with code 1 (it ends the process).
                self.cleanup.stdio_dead(StdioSource::Stdin, StdioEvent::Ended);
                return Some(1);
            }
            LoopEvent::Store(event) => {
                self.app.on_store_event(&event);
                self.dirty = true;
            }
            LoopEvent::Disposed => {
                self.dispose.settled();
                self.app.dispose_settled();
            }
            LoopEvent::Wake => {}
        }
        None
    }

    fn apply_size(&mut self) {
        if self.app.chrome.update(usize::from(self.size.0), usize::from(self.size.1)) {
            self.frames.writer_mut().resize();
            self.dirty = true;
        }
    }

    /// One decoded input: a key goes through the global handler, the picker on screen, the tool approval and the prompt; the mouse
    /// and a bracketed paste to their handlers.
    fn input(&mut self, input: InputEvent) {
        match input {
            InputEvent::Key { input, key } => self.app.on_key(&input, &key),
            InputEvent::Mouse(report) => self.app.on_mouse(&report),
            InputEvent::Paste(text) => self.app.prompt_paste(&text),
            InputEvent::Focus(_) => {}
        }
    }

    /// The work after the events of one wake-up: the timers, one item of background work, the store's publication, the exit
    /// flow and the frame. `Some(code)` ends the loop.
    fn turn(&mut self) -> Option<i32> {
        let now = self.now_ms();
        self.clock.set(now);
        if self.app.chrome.poll(now as f64) {
            self.apply_size();
        }
        self.app.on_timers();
        self.app.on_mouse_timers();
        self.app.apply_published_override();
        let busy = self.store_busy();
        if busy != self.was_busy {
            self.was_busy = busy;
            self.app.on_busy_flip();
        }
        if self.app.take_frame_request() {
            self.dirty = true;
        }
        if self.app.statusline_turn(usize::from(self.size.0), usize::from(self.size.1)) {
            self.dirty = true;
        }
        if self.app.background_pending() {
            self.app.run_background();
            self.dirty = true;
        }
        if self.store.tick() {
            self.app.on_state_published();
            self.dirty = true;
        }
        match self.app.exit_step() {
            ExitStep::Wait => {}
            ExitStep::Dispose => self.dispose.start(),
            ExitStep::Exit => {
                self.draw();
                return Some(0);
            }
            ExitStep::HardExit => {
                let _ = self.restorer.write(EXIT_RESTORE_SEQUENCE);
                self.restorer.restore();
                std::process::exit(0);
            }
        }
        if self.dirty || self.frame_due.is_some() {
            self.draw();
        }
        if self.turns < 2 {
            self.turns += 1;
            if self.turns == 1 {
                // One poll of the loop has passed: the keys the OS buffered during setup were read while the prompt was disabled.
                self.app.chrome.tick_after_mount();
                self.dirty = true;
            }
        }
        None
    }

    /// Draws a frame when the pacer allows, else remembers when.
    fn draw(&mut self) {
        let now = self.now_ms();
        let size = self.app.chrome.resize_state();
        let (columns, rows) = (u16::try_from(size.columns).unwrap_or(80), u16::try_from(size.rows).unwrap_or(24));
        if self.app.take_repaint_request() {
            let _ = self.frames.force_full_repaint(now);
        }
        let wait = if self.dirty {
            let (grid, cursor) = self.app.render_frame(columns, rows);
            self.dirty = false;
            self.frames.draw(grid, cursor, now)
        } else {
            self.frames.poll(now)
        };
        // A terminal that does not take the frame is gone: the same teardown a dead stdio runs (a would-block is ignored).
        if let Err(error) = &wait {
            self.cleanup.stdio_dead(StdioSource::Stdout, StdioEvent::Error(error));
        }
        self.frame_due = wait.ok().flatten().map(|wait| now + wait);
    }

    /// The end of a normal run: the final frame is flushed, and the store is released within the exit wait.
    fn shutdown(&mut self, rx: &Receiver<LoopEvent>, settings: &ExitSettings) {
        let _ = self.frames.flush(self.now_ms());
        self.dispose.finish(rx, settings.wait_timeout);
        let _ = self.frames.writer_mut().finish();
        let _ = stdout().flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_boot_profile_names_phases_with_the_node_prefix_and_leaves_empty_fields_out() {
        let start = Instant::now();
        let profile = BootProfile::from_vars(|name| (name == "MIXDOG_BOOT_PROFILE").then(|| "On".to_owned()), start);
        let line = profile
            .line("run:start", &[("provider", Some("open ai".to_owned())), ("model", None), ("remote", Some(String::new()))], start)
            .expect("profiling is on");
        assert_eq!(line, "[mixdog-boot] +0.0ms tui:run:start provider=open_ai");
        let off = BootProfile::from_vars(|_| None, start);
        assert!(off.line("run:start", &[], start).is_none());
        let word_off = BootProfile::from_vars(|_| Some("0".to_owned()), start);
        assert!(word_off.line("run:start", &[], start).is_none());
    }

    #[test]
    fn a_wheel_report_split_across_two_reads_reaches_the_loop_as_one_report() {
        let (term_tx, term_rx) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        // The wheel-down report `ESC [ < 65 ; 40 ; 12 M`, cut four units in.
        term_tx.send(TermEvent::Bytes(b"\x1b[<6".to_vec())).expect("queued");
        term_tx.send(TermEvent::Bytes(b"5;40;12M".to_vec())).expect("queued");
        drop(term_tx);
        let read_at = Instant::now();
        forward_input(&term_rx, &tx, move || read_at);
        let inputs: Vec<InputEvent> = rx.try_iter().filter_map(|event| if let LoopEvent::Input(input) = event { Some(input) } else { None }).collect();
        let [InputEvent::Mouse(report)] = inputs.as_slice() else { panic!("one wheel report and nothing typed: {inputs:?}") };
        assert_eq!((report.kind, report.col, report.row), (mixdog_term::MouseKind::WheelDown, 39, 11));
    }

    #[test]
    fn the_refusal_without_a_terminal_is_the_two_lines_of_node() {
        assert_eq!(NO_TTY_MESSAGE.lines().count(), 2);
        assert!(NO_TTY_MESSAGE.starts_with("mixdog: the TUI needs an interactive terminal (TTY).\n"));
        assert!(NO_TTY_MESSAGE.ends_with("use --plain for the readline REPL.\n"));
    }

    fn open_test_store() -> (Arc<SessionStore>, mixdog_app_server_client::mock::MockConn, Runtime) {
        use mixdog_app_server_client::connect;
        use mixdog_app_server_client::mock::{MockConn, MockNetwork};
        use mixdog_session_view::connect::connect_options;

        const CLIENT_OPTIONS: &str = include_str!("../../../../../packages/protocol-client/conformance/options.json");

        async fn request_of(conn: &MockConn) -> Value {
            serde_json::from_str(&conn.next_sent().await).expect("JSON request")
        }

        fn reply(conn: &MockConn, req: &Value, result: Value) {
            conn.server_send(&json!({ "id": req["id"], "result": result }));
        }

        let runtime = Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("runtime");
        let (store, conn) = runtime.block_on(async {
            let net = Arc::new(MockNetwork::default());
            let feed = SessionStore::new_feed();
            let connect_with = connect_options(net.clone(), &feed);
            let opening = tokio::spawn(async move {
                let client = connect(connect_with).await.expect("connected");
                SessionStore::open(Arc::new(client), feed, StoreOptions::default()).await.expect("opened")
            });
            let conn = net.accept().await;
            let init = request_of(&conn).await;
            let options: Value = serde_json::from_str(CLIENT_OPTIONS).expect("options.json");
            let mut init_result = options["initializeResult"].clone();
            init_result["serverInstanceId"] = json!("s1");
            reply(&conn, &init, init_result);
            let _initialized = request_of(&conn).await;
            let app_sub = request_of(&conn).await;
            reply(&conn, &app_sub, json!({ "subscription": { "id": "sub-app", "mode": "snapshot", "epoch": "a1", "startSeq": 1 } }));
            let summary =
                json!({ "id": "lead", "preview": "", "title": "T", "updatedAt": 1, "messageCount": 0, "cwd": "/w", "classification": {}, "projectPath": null });
            let start = request_of(&conn).await;
            reply(&conn, &start, json!({ "thread": summary }));
            let resume = request_of(&conn).await;
            reply(&conn, &resume, json!({ "thread": summary, "subscription": { "id": "sub-lead", "mode": "snapshot", "epoch": "e1", "startSeq": 1 } }));
            conn.server_send(&json!({
                "method": "thread/snapshot",
                "params": { "thread": { "id": "lead" }, "items": [], "state": {}, "hasOlder": false },
                "feed": { "id": "lead", "epoch": "e1", "seq": 1 },
            }));
            (Arc::new(opening.await.expect("opening task")), conn)
        });
        (store, conn, runtime)
    }

    #[test]
    fn store_dispose_covers_finished_running_and_not_yet_started_shutdown() {
        // 1. Finished: main loop already consumed the only LoopEvent::Disposed, so finish must not read rx again.
        {
            let (store, conn, runtime) = open_test_store();
            let (tx, rx) = mpsc::channel();
            let mut dispose = StoreDispose::new(store, runtime.handle().clone(), tx.clone());
            dispose.start();
            runtime.block_on(async {
                let unsub: Value = serde_json::from_str(&conn.next_sent().await).expect("JSON");
                assert_eq!(unsub["method"], "thread/unsubscribe");
                conn.server_send(&json!({ "id": unsub["id"], "result": {} }));
            });
            let event = rx.recv_timeout(Duration::from_secs(5)).expect("background dispose sent Disposed");
            assert!(matches!(event, LoopEvent::Disposed));
            dispose.settled();
            // A sentinel event left in rx proves finish returned without re-entering the receive loop.
            tx.send(LoopEvent::Wake).expect("queued");
            dispose.finish(&rx, Duration::ZERO);
            assert!(matches!(rx.try_recv(), Ok(LoopEvent::Wake)), "already-settled dispose must not wait on rx again");
            assert_eq!(conn.client_close(), Some(1000));
            drop(dispose);
        }

        // 2. Running: thread/unsubscribe is still held unanswered when shutdown enters finish.
        {
            let (store, conn, runtime) = open_test_store();
            let (tx, rx) = mpsc::channel();
            let mut dispose = StoreDispose::new(store, runtime.handle().clone(), tx);
            dispose.start();
            let unsub: Value = runtime.block_on(async { serde_json::from_str(&conn.next_sent().await).expect("JSON") });
            assert_eq!(unsub["method"], "thread/unsubscribe");
            dispose.finish(&rx, Duration::ZERO);
            assert_eq!(dispose.state, DisposeState::Running, "in-flight dispose must not be marked Done before unsubscribe completes");
            assert_eq!(conn.client_close(), None);
            let dispose_ref = &mut dispose;
            let rx = std::thread::scope(|scope| {
                let finish = scope.spawn(move || {
                    dispose_ref.finish(&rx, Duration::from_secs(5));
                    rx
                });
                conn.server_send(&json!({ "id": unsub["id"], "result": {} }));
                finish.join().expect("finish joined")
            });
            assert_eq!(dispose.state, DisposeState::Done);
            assert!(rx.try_recv().is_err());
            assert_eq!(conn.queued(), 0);
            assert_eq!(conn.client_close(), Some(1000));
            drop(dispose);
        }

        // 3. Not yet started: shutdown kicks off dispose itself and waits until the release completes.
        {
            let (store, conn, runtime) = open_test_store();
            let (tx, rx) = mpsc::channel();
            let mut dispose = StoreDispose::new(store, runtime.handle().clone(), tx.clone());
            let (seen_tx, seen_rx) = mpsc::channel();
            let server = runtime.spawn(async move {
                let unsub: Value = serde_json::from_str(&conn.next_sent().await).expect("JSON");
                let method = unsub["method"].as_str().unwrap_or_default().to_owned();
                conn.server_send(&json!({ "id": unsub["id"], "result": {} }));
                let _ = seen_tx.send(method);
                conn
            });
            dispose.finish(&rx, Duration::from_secs(5));
            assert_eq!(seen_rx.recv_timeout(Duration::from_secs(5)).expect("unsubscribe sent"), "thread/unsubscribe");
            let conn = runtime.block_on(server).expect("server task");
            assert_eq!(dispose.state, DisposeState::Done);
            assert_eq!(conn.client_close(), Some(1000));
            tx.send(LoopEvent::Wake).expect("queued");
            dispose.finish(&rx, Duration::ZERO);
            assert!(matches!(rx.try_recv(), Ok(LoopEvent::Wake)));
            drop(dispose);
        }
    }
}

/// Runs the terminal UI until it exits and returns the process exit code.
pub fn run_tui(options: TuiOptions) -> ExitCode {
    let start = Instant::now();
    let profile = BootProfile::from_vars(|name| std::env::var(name).ok(), start);
    profile
        .log("run:start", &[("provider", options.provider.clone()), ("model", options.model.clone()), ("remote", options.remote.then(|| "true".to_owned()))]);
    if !stdin().is_terminal() {
        eprint!("{NO_TTY_MESSAGE}");
        return ExitCode::from(1);
    }
    let settings = ExitSettings::from_process();
    let mut stderr_guard = StderrGuard::install();
    let env = ModeEnv::from_process();
    let modes = TerminalModes::new(env);
    let raw = match RawConsole::enable() {
        Ok(raw) => raw,
        Err(error) => {
            stderr_guard.restore();
            eprintln!("mixdog: {error}");
            return ExitCode::from(1);
        }
    };
    let guard = TerminalGuard::new(Arc::clone(&modes), Some(raw));
    let restorer = guard.restorer();
    install_panic_hook(restorer.clone());
    // The alternate screen and the modes come first: no stale shell rows show while the session boots.
    let _ = restorer.write(&format!("{}{BRACKETED_PASTE_ON}", screen_entry_sequence()));

    let shared: SharedStore = Arc::new(Mutex::new(None));
    let cleanup = install_cleanup(&settings, &restorer, &shared);
    let code = match Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => run_session(&options, &profile, &settings, &env, &restorer, &cleanup, &shared, &runtime),
        Err(error) => {
            restorer.restore();
            eprintln!("mixdog: {error}");
            1
        }
    };
    cleanup.uninstall();
    restorer.restore();
    drop(guard);
    stderr_guard.restore();
    if code == 0 {
        schedule_hard_exit(&settings, 0);
    }
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
#[allow(clippy::too_many_arguments)]
fn run_session(
    options: &TuiOptions,
    profile: &BootProfile,
    settings: &ExitSettings,
    env: &ModeEnv,
    restorer: &TerminalRestorer,
    cleanup: &SignalCleanup,
    shared: &SharedStore,
    runtime: &Runtime,
) -> i32 {
    let started = Instant::now();
    let (columns, rows) = terminal_size().unwrap_or((80, 24));
    let cwd =
        options.cwd.clone().filter(|cwd| !cwd.is_empty()).unwrap_or_else(|| std::env::current_dir().map(|dir| dir.display().to_string()).unwrap_or_default());
    let version = env!("CARGO_PKG_VERSION");
    // The splash keeps the seconds between the alternate screen and the first frame from being a blank void; the first frame
    // overprints it in place.
    let windows_like = windows_like_terminal(|name| std::env::var(name).ok());
    let _ = restorer.write(&boot_splash(usize::from(columns), windows_like, &cwd, version, Styler::process()));

    let store_options = StoreOptions {
        provider: options.provider.clone(),
        model: options.model.clone(),
        tool_mode: options.tool_mode.clone(),
        remote: options.remote,
        worktree: Some(options.worktree.clone().unwrap_or_else(|| json!({ "mode": "default" }))),
        cwd: Some(cwd.clone()),
        resume: options.resume.clone(),
    };
    let connecting = runtime.spawn(async move {
        ensure_core(EnsureOptions::default()).await.map_err(|error| format!("mixdog: {error}"))?;
        SessionStore::connect(store_options).await.map_err(|error| boot_error_line(&error))
    });
    let store = match runtime.block_on(connecting) {
        Ok(Ok(store)) => Arc::new(store),
        Ok(Err(line)) => {
            restorer.restore();
            eprintln!("{line}");
            return 1;
        }
        Err(error) => {
            restorer.restore();
            eprintln!("mixdog: {error}");
            return 1;
        }
    };
    *held(shared) = Some((Arc::clone(&store), runtime.handle().clone()));
    let mut io = SessionStoreIo::new(Arc::clone(&store), runtime.handle().clone());
    // The persisted theme is applied before the first frame, and the terminal's background follows the palette.
    if let Ok(Value::String(id)) = io.call("getTheme", &[]) {
        set_theme(&id);
    }
    let _ = restorer.write(&terminal_background_sequence(&current_palette()));
    // Launching inside a registered folder is an "open" too: best-effort recency.
    let _ = io.call("touchProjectSelected", &[json!(cwd)]);
    if let Some(effort) = &options.effort {
        let _ = io.call("setEffort", &[json!(effort)]);
    }
    profile.log("store:ready", &[("ms", elapsed_ms(started))]);
    // The verdict is read once, here: an unreadable status counts as completed.
    let onboarding_completed = io.onboarding_completed();

    let clock = Clock::new(0);
    let mut app = AppState::new(
        Box::new(io),
        clock.clone(),
        AppOptions { cwd, version: version.to_owned(), force_onboarding: options.force_onboarding, onboarding_completed: Some(onboarding_completed) },
    );
    let (tx, rx) = mpsc::channel::<LoopEvent>();
    spawn_store_forwarder(runtime, &store, tx.clone());
    let reader = start_reader(tx.clone());
    app.chrome.update(usize::from(columns), usize::from(rows));
    app.set_terminal(restorer.clone());
    let wake_tx = tx.clone();
    app.set_wake(Arc::new(move || {
        let _ = wake_tx.send(LoopEvent::Wake);
    }));
    app.mount();
    if let Some(renderer) = options.statusline.clone() {
        app.set_statusline(renderer, None);
    }
    profile.log("render:mounted", &[("ms", elapsed_ms(started))]);

    let mut driver = Driver::new(app, clock, env, restorer.clone(), Arc::clone(&store), runtime.handle().clone(), tx, (columns, rows), cleanup.clone());
    // Mouse tracking comes on once the session is ready, unless the environment turned it off.
    let _ = restorer.write(&env.mouse_on());
    let code = driver.run(&rx);

    // Teardown: the reader stops, the store is released within the exit wait, then the terminal and stderr are given back.
    drop(reader);
    driver.shutdown(&rx, settings);
    code
}
