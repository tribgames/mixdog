//! DS-PROC-2, 3 and 8 and the terminal golden corpus: the Node twin's recorded behavior
//! (`fixtures/terminal-pipeline.json`, `fixtures/terminal-bridge.json`, the shared
//! `fixtures/terminal-corpus.json`) replayed against the Rust tab layer, and live
//! tabs over real shells.

mod common;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Condvar;
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use common::*;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::domain::process::PtySize;
use mixdog_spawn::LocalProcessManager;
use mixdog_spawn::terminal::*;
use serde_json::Value;
use serde_json::json;

// ----- the output pipeline, against the Node twin ----------------------------------------------

fn fnv(units: &[u16]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in units {
        hash ^= u32::from(*unit & 0xff);
        hash = hash.wrapping_mul(0x0100_0193);
        hash ^= u32::from(*unit >> 8);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
}

fn state_json(state: Option<ActivityState>) -> Value {
    state.map_or(Value::Null, |s| json!(s.as_str()))
}

struct Pipeline {
    scanner: Option<MarkerScanner>,
    decoder: Utf8Decoder,
    buffer: ReplayBuffer,
    activity: ActivityTracker,
    transitions: Vec<Value>,
}

impl Pipeline {
    fn new(integrated: bool, infer_start: bool, start: u64, limit: usize) -> Self {
        Self {
            scanner: integrated.then(MarkerScanner::default),
            decoder: Utf8Decoder::default(),
            buffer: ReplayBuffer::new(limit, start),
            activity: ActivityTracker::new(infer_start),
            transitions: Vec::new(),
        }
    }

    fn note(&mut self, change: Option<Option<ActivityState>>) {
        if let Some(state) = change {
            self.transitions.push(state_json(state));
        }
    }

    fn data(&mut self, bytes: &[u8]) {
        let decoded = self.decoder.push(bytes);
        let (text, markers) = match self.scanner.as_mut() {
            Some(scanner) => scanner.scan(&decoded),
            None => (decoded, Vec::new()),
        };
        self.buffer.append(&text);
        for marker in markers {
            let change = self.activity.marker(marker);
            self.note(change);
        }
    }

    fn apply(&mut self, op: &Value) {
        if let Some(data) = op.get("data") {
            self.data(&hex(data.as_str().unwrap()));
        } else if let Some(focus) = op.get("focus") {
            let change = self.activity.set_focus(focus[0].as_str().unwrap(), focus[1].as_bool().unwrap());
            self.note(change);
        } else if let Some(input) = op.get("input") {
            if self.scanner.is_some() {
                let change = self.activity.input(input.as_str().unwrap());
                self.note(change);
            }
        } else if op.get("exit").is_some() {
            self.finish_stream();
            let change = self.activity.exit();
            self.note(change);
        } else if op.get("flush").is_some() {
            self.finish_stream();
        }
    }

    fn finish_stream(&mut self) {
        if let Some(scanner) = self.scanner.as_mut() {
            let held = scanner.flush();
            self.buffer.append(&held);
        }
    }
}

/// The deterministic 5 MB burst both sides generate.
fn burst() -> Vec<u8> {
    let mut out = String::new();
    let mut i = 0u32;
    while out.len() < 5 * 1024 * 1024 {
        out.push_str(&format!("burst line {i:08} é世 \r\n"));
        i += 1;
    }
    out.into_bytes()
}

fn assert_replay_matches(name: &str, pipe: Pipeline, expect: &Value) {
    let replay = pipe.buffer.read();
    let units: Vec<u16> = replay.encode_utf16().collect();
    assert_eq!(pipe.buffer.cursor(), expect["cursor"].as_u64().unwrap(), "{name}: cursor");
    assert_eq!(pipe.buffer.trimmed(), expect["trimmed"].as_bool().unwrap(), "{name}: trimmed");
    assert_eq!(units.len() as u64, expect["length"].as_u64().unwrap(), "{name}: length");
    assert_eq!(u64::from(fnv(&units)), expect["fnv"].as_u64().unwrap(), "{name}: replay text");
    assert_eq!(String::from_utf16_lossy(&units[..units.len().min(80)]), expect["head"].as_str().unwrap(), "{name}: head");
    assert_eq!(String::from_utf16_lossy(&units[units.len().saturating_sub(80)..]), expect["tail"].as_str().unwrap(), "{name}: tail");
    if let Some(full) = expect["replay"].as_str() {
        assert_eq!(replay, full, "{name}: replay");
    }
    assert_eq!(Value::Array(pipe.transitions), expect["transitions"], "{name}: activity transitions");
}

#[test]
fn output_pipeline_matches_terminal_manager() {
    let recorded = fixture("tests/fixtures/terminal-pipeline.json");
    let start = recorded["startOffset"].as_u64().unwrap();
    let limit = recorded["limit"].as_u64().unwrap() as usize;
    let mut count = 0;
    for scenario in recorded["scenarios"].as_array().unwrap() {
        let name = scenario["name"].as_str().unwrap();
        let options = &scenario["options"];
        let mut pipe = Pipeline::new(options["integrated"] != json!(false), options["inferStart"] == json!(true), start, limit);
        if scenario.get("burst").is_some() {
            let bytes = burst();
            assert_eq!(bytes.len() as u64, scenario["burst"]["bytes"].as_u64().unwrap());
            for chunk in bytes.chunks(scenario["burst"]["chunk"].as_u64().unwrap() as usize) {
                pipe.data(chunk);
            }
        }
        for op in scenario["ops"].as_array().unwrap() {
            pipe.apply(op);
        }
        assert_replay_matches(name, pipe, &scenario["expect"]);
        count += 1;
    }
    assert_eq!(count, 24);
}

#[test]
fn replay_window_keeps_cursors_stable_across_trimming() {
    let mut buffer = ReplayBuffer::new(10, 100);
    buffer.append("abcdefghij");
    buffer.append("klm");
    assert_eq!(buffer.read(), "defghijklm");
    assert_eq!(buffer.cursor(), 113);
    assert!(buffer.trimmed());
    let kept = buffer.read_since(110);
    assert_eq!((kept.text.as_str(), kept.cursor, kept.reset), ("klm", 113, false));
    assert!(buffer.read_since(100).reset, "a cursor below the window resets");
    assert!(buffer.read_since(114).reset, "a cursor from the future resets");
    assert_eq!(buffer.read_since(113).text, "");
    // An astral character counts as two positions, as in the Node twin.
    let mut wide = ReplayBuffer::new(100, 0);
    wide.append("a😀b");
    assert_eq!(wide.cursor(), 4);
    assert_eq!(cursor_epoch(1_700_000_000_000), 1_700_000_000_000_000);
}

/// The replay says which grid each part of it was written at, counted in the units of the window it reads. Every resize a live view went
/// through is named, those with no output between included (a narrower grid clamps the cursor and rewraps), a repeat of the same grid is
/// not, and a grid whose output has been trimmed away is no longer named.
#[test]
fn replay_window_names_the_grid_each_part_was_written_at() {
    let grid = |at, cols, rows| ReplayGrid { at, cols, rows };
    let mut buffer = ReplayBuffer::new(10, 100);
    assert_eq!(buffer.window_grids(), vec![]);
    buffer.set_grid(80, 24);
    buffer.set_grid(47, 15);
    buffer.append("abcd");
    buffer.set_grid(47, 15);
    buffer.set_grid(120, 30);
    buffer.append("efg");
    // Nothing in the window was written at 80x24: the window starts at 47x15.
    assert_eq!(buffer.window_grids(), vec![grid(0, 47, 15), grid(4, 120, 30)]);
    // Narrow and back with no output between: both resizes stay.
    buffer.set_grid(60, 20);
    buffer.set_grid(120, 30);
    assert_eq!(buffer.window_grids(), vec![grid(0, 47, 15), grid(4, 120, 30), grid(7, 60, 20), grid(7, 120, 30)]);
    buffer.set_grid(60, 20);
    buffer.append("hij");
    assert_eq!(buffer.read(), "abcdefghij");
    assert_eq!(buffer.window_grids(), vec![grid(0, 47, 15), grid(4, 120, 30), grid(7, 60, 20), grid(7, 120, 30), grid(7, 60, 20)]);
    // "abc" trimmed: the window starts inside the 47x15 part.
    buffer.append("klm");
    assert_eq!(buffer.read(), "defghijklm");
    assert_eq!(buffer.window_grids(), vec![grid(0, 47, 15), grid(1, 120, 30), grid(4, 60, 20), grid(4, 120, 30), grid(4, 60, 20)]);
    // "defg" trimmed too: the window starts where the last of the three resizes was in force.
    buffer.append("nopq");
    assert_eq!(buffer.read(), "hijklmnopq");
    assert_eq!(buffer.window_grids(), vec![grid(0, 60, 20)]);
}

#[test]
fn shell_integration_plans_match_the_node_twin() {
    let recorded = fixture("tests/fixtures/terminal-pipeline.json");
    let root = scratch_dir("plans");
    for case in recorded["plans"].as_array().unwrap() {
        let spawn = &case["spawn"];
        let profile = SpawnProfile {
            id: None,
            path: spawn["path"].as_str().unwrap().to_owned(),
            args: spawn["args"].as_array().map_or_else(Vec::new, |a| a.iter().map(|v| v.as_str().unwrap().to_owned()).collect()),
            env: spawn["env"].as_object().map_or_else(Vec::new, |o| o.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned())).collect()),
        };
        let windows = case["platform"] == "win32";
        let plan = plan_shell_integration(&profile, (!case["noRoot"].as_bool().unwrap()).then_some(root.as_path()), &|_| None, windows);
        let expect = &case["plan"];
        assert_eq!(plan.path, expect["path"].as_str().unwrap());
        let args: Vec<&str> = plan.args.iter().map(String::as_str).collect();
        let want_args: Vec<&str> = expect["args"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        assert_eq!(args, want_args, "{spawn}");
        let env: HashMap<&str, &str> = plan.env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let want_env: HashMap<&str, &str> = expect["env"].as_object().unwrap().iter().map(|(k, v)| (k.as_str(), v.as_str().unwrap())).collect();
        assert_eq!(env, want_env, "{spawn}");
        let integration = plan.integration.map(|i| format!("{i:?}").to_lowercase());
        assert_eq!(integration.as_deref(), expect["integration"].as_str(), "{spawn}");
    }
}

#[test]
fn shell_startup_files_match_the_node_twin() {
    let recorded = fixture("tests/fixtures/terminal-pipeline.json");
    let shell = &recorded["shellFiles"];
    let files_root = scratch_dir("plans-files");
    let bash = plan_shell_integration(
        &SpawnProfile { id: None, path: "/bin/bash".into(), args: vec!["-i".into()], env: vec![] },
        Some(files_root.as_path()),
        &|_| None,
        false,
    );
    assert_eq!(bash.integration, Some(Integration::Bash));
    let shape: Vec<&str> = bash.args.iter().enumerate().map(|(i, a)| if i == 1 { "<script>" } else { a.as_str() }).collect();
    let want: Vec<&str> = shell["bashArgsShape"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(shape, want);
    assert!(bash.args[1].ends_with("/bash/mixdog.bash"), "{:?}", bash.args);
    let zsh = plan_shell_integration(
        &SpawnProfile { id: None, path: "/bin/zsh".into(), args: vec![], env: vec![] },
        Some(files_root.as_path()),
        &|name| (name == "HOME").then(|| "/home/u".to_owned()),
        false,
    );
    let mut keys: Vec<&str> = zsh.env.iter().map(|(k, _)| k.as_str()).collect();
    keys.sort();
    let want_keys: Vec<&str> = shell["zshEnvKeys"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(keys, want_keys);
    let zsh_env: HashMap<&str, &str> = zsh.env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    assert_eq!(zsh_env["MIXDOG_USER_ZDOTDIR"], shell["zshUserZdotdir"].as_str().unwrap());
    assert_eq!(zsh_env["MIXDOG_ZDOTDIR_UNSET"], shell["zshUnsetFlag"].as_str().unwrap());
    let login = plan_shell_integration(
        &SpawnProfile { id: None, path: "/bin/bash".into(), args: vec!["--login".into()], env: vec![("PROMPT_COMMAND".into(), "inherited".into())] },
        Some(files_root.as_path()),
        &|_| None,
        false,
    );
    let prompt = &login.env.iter().find(|(k, _)| k == "PROMPT_COMMAND").unwrap().1;
    assert_eq!(prompt.ends_with("; inherited"), shell["loginPromptCommandSuffix"].as_bool().unwrap());
    assert!(prompt.starts_with(shell["loginPromptCommandPrefix"].as_str().unwrap()));
    let version_dir = std::fs::read_dir(&files_root).unwrap().next().unwrap().unwrap().path();
    let written = shell["files"].as_object().unwrap();
    for (relative, content) in written {
        let actual = std::fs::read_to_string(version_dir.join(relative)).unwrap_or_else(|e| panic!("{relative}: {e}"));
        assert_eq!(actual, content.as_str().unwrap().replace("\r\n", "\n"), "{relative}");
    }
}

#[test]
fn terminal_command_input_normalizes_line_endings() {
    assert_eq!(terminal_command_input("echo hi"), "echo hi\r");
    assert_eq!(terminal_command_input("echo a\r\necho b\r\n"), "echo a\recho b\r");
    assert_eq!(terminal_command_input("echo a\necho b\n\n"), "echo a\recho b\r");
    assert_eq!(terminal_command_input("echo a\recho b\r"), "echo a\recho b\r");
}

// ----- live tabs -------------------------------------------------------------------------------

#[derive(Clone, PartialEq, Debug)]
enum Ev {
    Activity(String, Option<ActivityState>),
    Owner(SizeOwnerChange),
    Forgotten(String),
}

#[derive(Default)]
struct Events {
    log: Mutex<Vec<Ev>>,
    changed: Condvar,
    /// Woken by each event, for the waits that run on a runtime thread (`announced`).
    logged: tokio::sync::Notify,
    /// A test's hold on the next announcement that a disposed tab's claims were forgotten: the announcement says it is in hand and
    /// returns once the gate opens, as a slow consumer would.
    hold_forgotten: Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
    /// The same for the next size-owner announcement (made under the id's claim gate).
    hold_owner: Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
    /// The ids whose claim gate a caller found taken and waited for (`TerminalConfig::gate_waiting`), in order.
    gate_waits: Mutex<Vec<String>>,
    gate_waited: Condvar,
}

/// How long a wait for an event of the product may take before it is a failure that names what was awaited.
const EVENT_DEADLINE: Duration = Duration::from_secs(60);

impl Events {
    fn all(&self) -> Vec<Ev> {
        self.log.lock().unwrap().clone()
    }

    fn activity(&self, id: &str) -> Vec<Option<ActivityState>> {
        self.all()
            .into_iter()
            .filter_map(|e| match e {
                Ev::Activity(i, s) if i == id => Some(s),
                _ => None,
            })
            .collect()
    }

    fn owners(&self, id: &str) -> Vec<SizeOwnerChange> {
        self.all()
            .into_iter()
            .filter_map(|e| match e {
                Ev::Owner(c) if c.id == id => Some(c),
                _ => None,
            })
            .collect()
    }

    fn wait_for(&self, what: &str, predicate: impl Fn(&[Ev]) -> bool) {
        let started = std::time::Instant::now();
        let mut log = self.log.lock().unwrap();
        while !predicate(&log) {
            let left = EVENT_DEADLINE.checked_sub(started.elapsed()).unwrap_or_else(|| panic!("no event within {EVENT_DEADLINE:?} for: {what}"));
            let (next, timeout) = self.changed.wait_timeout(log, left).unwrap();
            log = next;
            assert!(!timeout.timed_out() || predicate(&log), "no event within {EVENT_DEADLINE:?} for: {what}");
        }
    }

    /// Returns once `ready` holds for the events logged, woken by each event (no polling). The deadline fails a wait that never ends.
    async fn announced(&self, what: &str, ready: impl Fn(&[Ev]) -> bool) {
        let waited = tokio::time::timeout(EVENT_DEADLINE, async {
            loop {
                let logged = self.logged.notified();
                tokio::pin!(logged);
                // Registered before the check, so an event between check and await still wakes it.
                logged.as_mut().enable();
                if ready(&self.log.lock().unwrap()) {
                    return;
                }
                logged.await;
            }
        })
        .await;
        assert!(waited.is_ok(), "no event within {EVENT_DEADLINE:?} for: {what}");
    }

    /// Holds the next forgotten-claims announcement. Returns the receiver that says it is in hand and the sender that opens the gate.
    fn hold_next_forgotten(&self) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (open_tx, open_rx) = std::sync::mpsc::channel();
        *self.hold_forgotten.lock().unwrap() = Some((held_tx, open_rx));
        (held_rx, open_tx)
    }

    /// Holds the next size-owner announcement, as [`Self::hold_next_forgotten`] does.
    fn hold_next_owner(&self) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (open_tx, open_rx) = std::sync::mpsc::channel();
        *self.hold_owner.lock().unwrap() = Some((held_tx, open_rx));
        (held_rx, open_tx)
    }

    fn gate_waited(&self, id: &str) {
        self.gate_waits.lock().unwrap().push(id.to_owned());
        self.gate_waited.notify_all();
    }

    /// Returns once a caller waits for the claim gate of `id` (the product's own signal, given just before it blocks).
    fn wait_gate(&self, id: &str, what: &str) {
        let waits = self.gate_waits.lock().unwrap();
        let (waits, timeout) = self.gate_waited.wait_timeout_while(waits, EVENT_DEADLINE, |waits| !waits.iter().any(|w| w == id)).unwrap();
        drop(waits);
        assert!(!timeout.timed_out(), "{what}: nothing waited for the claim gate of {id} within {EVENT_DEADLINE:?}");
    }
}

impl TerminalEvents for Events {
    fn activity(&self, id: &str, state: Option<ActivityState>) {
        self.log.lock().unwrap().push(Ev::Activity(id.to_owned(), state));
        self.changed.notify_all();
        self.logged.notify_waiters();
    }

    fn size_owner(&self, change: &SizeOwnerChange) {
        let hold = self.hold_owner.lock().unwrap().take();
        if let Some((held, open)) = hold {
            held.send(()).expect("the test waits for the held announcement");
            open.recv_timeout(EVENT_DEADLINE).expect("the test never opened the gate on the held owner announcement");
        }
        self.log.lock().unwrap().push(Ev::Owner(change.clone()));
        self.changed.notify_all();
        self.logged.notify_waiters();
    }

    fn size_claims_forgotten(&self, id: &str) {
        let hold = self.hold_forgotten.lock().unwrap().take();
        if let Some((held, open)) = hold {
            held.send(()).expect("the test waits for the held announcement");
            open.recv_timeout(EVENT_DEADLINE).expect("the test never opened the gate on the held announcement");
        }
        self.log.lock().unwrap().push(Ev::Forgotten(id.to_owned()));
        self.changed.notify_all();
        self.logged.notify_waiters();
    }
}

struct Rig {
    tabs: Arc<TerminalTabs>,
    manager: LocalProcessManager,
    events: Arc<Events>,
    clock_reads: Arc<AtomicUsize>,
    profile: SpawnProfile,
    dir: std::path::PathBuf,
}

async fn rig(name: &str) -> Rig {
    rig_with(name, |_| {}).await
}

/// A shell of this machine that reports activity ([`reports_activity`]); the default one may not (macOS's /bin/bash).
async fn reporting_profile(tabs: &TerminalTabs) -> SpawnProfile {
    let mut listed = Vec::new();
    for profile in tabs.profiles().await {
        listed.push(tabs.resolve_profile(&profile.id).await.expect("a listed profile resolves"));
    }
    listed.into_iter().find(reports_activity).expect("this machine has a shell with terminal integration (PowerShell, bash, zsh or cmd)")
}

async fn rig_with(name: &str, set: impl FnOnce(&mut TerminalConfig)) -> Rig {
    let manager = manager();
    let events = Arc::new(Events::default());
    let clock_reads = Arc::new(AtomicUsize::new(0));
    let mut config = TerminalConfig::new(events.clone());
    let reads = Arc::clone(&clock_reads);
    config.now_ms = Arc::new(move || {
        reads.fetch_add(1, Ordering::SeqCst);
        1_700_000_000_000
    });
    config.shell_integration_dir = Some(scratch_dir(&format!("{name}-integration")));
    let waits = Arc::clone(&events);
    config.gate_waiting = Some(Arc::new(move |id: &str| waits.gate_waited(id)));
    set(&mut config);
    let tabs = Arc::new(TerminalTabs::new(manager.clone(), config));
    let profile = tabs.resolve_profile("").await.expect("this machine has a shell");
    Rig { tabs, manager, events, clock_reads, profile, dir: scratch_dir(name) }
}

impl Rig {
    fn request(&self) -> EnsureRequest {
        EnsureRequest { cwd: Some(self.dir.display().to_string()), profile: Some(self.profile.clone()), cols: Some(100), rows: Some(30) }
    }

    fn pty(&self, id: &str) -> Option<PtySize> {
        self.manager.info(&mixdog_protocol::ProcessHandle::from(id)).unwrap().pty
    }

    /// Returns once the tab's output feed has carried `needle` (its exit line included: the exit hook's bytes are the feed's last output).
    /// The replay window is appended before the feed publishes, so the replay then holds it too. The deadline fails a text that never comes.
    async fn wait_text(&self, id: &str, needle: &str) {
        use mixdog_core_api::domain::process::ProcessEvent;
        let mut events = self.manager.subscribe(&mixdog_protocol::ProcessHandle::from(id), Some(0)).expect("subscribe");
        let mut bytes = Vec::new();
        let seen = tokio::time::timeout(EVENT_DEADLINE, async {
            while let Some(event) = events.next().await {
                if let ProcessEvent::Output { bytes: chunk, .. } = event {
                    bytes.extend_from_slice(&chunk);
                    if bytes.windows(needle.len()).any(|w| w == needle.as_bytes()) {
                        return true;
                    }
                }
            }
            false
        })
        .await
        .unwrap_or_else(|_| panic!("{id}: {needle:?} never reached the output feed within {EVENT_DEADLINE:?}"));
        assert!(seen, "{id}: the output feed ended without {needle:?}");
        assert!(self.tabs.snapshot(id, None).is_some_and(|s| s.text.contains(needle)), "{id}: {needle:?} was fed but is not in the replay");
    }
}

/// A real PowerShell of this machine behind a prompt of 62 cells, started 40 columns wide. Ctrl+G reports, in the window's title, what
/// PSReadLine holds and the cursor's column; Ctrl+U clears the line, Ctrl+P steps back through the history and Ctrl+B
/// selects a word back, each with a report, because a key a resize overtakes can get lost in the console. Its first line keeps the test out of the user's own history (and, naming a "key", is kept out
/// itself).
#[cfg(windows)]
struct ReadLine {
    rig: Rig,
    id: &'static str,
    reports: usize,
}

#[cfg(windows)]
impl ReadLine {
    const REPORT: &str = "function report { $line = $null; $at = 0; \
        [Microsoft.PowerShell.PSConsoleReadLine]::GetBufferState([ref]$line, [ref]$at); \
        [Console]::Title = \"REPORT$((++$global:reports))=$line@$([Console]::CursorLeft)\" + 'END' }; \
        Set-PSReadLineKeyHandler -Chord Ctrl+g -ScriptBlock { report }; \
        Set-PSReadLineKeyHandler -Chord Ctrl+p -ScriptBlock { [Microsoft.PowerShell.PSConsoleReadLine]::PreviousHistory(); report }; \
        Set-PSReadLineKeyHandler -Chord Ctrl+b -ScriptBlock { [Microsoft.PowerShell.PSConsoleReadLine]::SelectBackwardWord(); report }; \
        Set-PSReadLineKeyHandler -Chord Ctrl+u -ScriptBlock { [Microsoft.PowerShell.PSConsoleReadLine]::RevertLine(); report }";
    async fn open(shell: &str, id: &'static str) -> Option<Self> {
        let mut rig = rig(id).await;
        rig.tabs.profiles().await.iter().find(|profile| profile.id == shell)?;
        rig.profile = rig.tabs.resolve_profile(shell).await.expect("a listed profile resolves");
        rig.tabs.ensure(Some(id), EnsureRequest { cols: Some(40), ..rig.request() }).await.unwrap();
        let mut line = Self { rig, id, reports: 0 };
        line.type_in(&format!("Set-PSReadLineOption -HistorySaveStyle SaveNothing; $global:__mixdogUserPrompt = {{ 'q' * 60 + '> ' }}; {}\r", Self::REPORT));
        line.rig.wait_text(id, &"q".repeat(40)).await;
        assert_eq!(line.report().await, "@22");
        Some(line)
    }

    fn type_in(&self, data: &str) {
        assert!(self.rig.tabs.write(self.id, data).is_none(), "the terminal's input has room");
    }

    fn resize(&self, cols: u32) {
        self.rig.tabs.resize(self.id, cols, 30, "");
    }

    /// The line and the cursor's column once all input typed so far is handled.
    async fn report(&mut self) -> String {
        self.press("\x07").await
    }

    /// The same once `key`, one that reports, is handled.
    async fn press(&mut self, key: &str) -> String {
        self.reports += 1;
        self.type_in(key);
        let report = format!("REPORT{}=", self.reports);
        self.rig.wait_text(self.id, &report).await;
        let text = self.rig.tabs.snapshot(self.id, None).unwrap().text;
        text.rsplit(&report).next().unwrap().split("END").next().unwrap().to_owned()
    }
}
/// The console wraps a prompt anew at a new width and PSReadLine forgets how long it was: the line typed next must still stand behind the
/// whole prompt, not over it. A changed edit mode drops the key PSReadLine is told of the width by.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_line_typed_at_a_new_width_stands_behind_a_prompt_that_was_wrapped() {
    for (shell, id) in [("pwsh", "term_width_7"), ("windows-powershell", "term_width_5")] {
        let Some(mut line) = ReadLine::open(shell, id).await else { continue };
        line.resize(100);
        line.type_in("ab");
        assert_eq!(line.report().await, "ab@64", "{shell}: two characters behind a prompt of 62");

        line.press("\x15").await;
        line.type_in(&format!("Set-PSReadLineOption -EditMode Emacs; {}\r", ReadLine::REPORT));
        assert_eq!(line.report().await, "@62", "{shell}");
        line.resize(40);
        line.type_in("a");
        assert_eq!(line.report().await, "a@23", "{shell}: in another edit mode");
        line.resize(100);
        line.type_in("b");
        assert_eq!(line.report().await, "ab@64", "{shell}: in another edit mode");
    }
}

/// PSReadLine ends a selection and a step through the history with the next key that does not go on with it: a new width must not be one.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_width_leaves_a_selection_and_a_step_through_the_history() {
    for (shell, id) in [("pwsh", "term_steps_7"), ("windows-powershell", "term_steps_5")] {
        let Some(mut line) = ReadLine::open(shell, id).await else { continue };
        line.resize(100);
        for command in ["'one'\r", "'two'\r", "'three'\r"] {
            line.type_in(command);
            line.report().await;
        }
        for (width, wraps) in [(80, "fits"), (40, "wraps")] {
            line.resize(100);
            assert_eq!(line.press("\x15").await, "@62", "{shell}: an empty line");
            line.press("\x10").await;
            let second_last = line.press("\x10").await;
            assert!(second_last.starts_with("'two'@"), "{shell}: {second_last}");
            line.resize(width);
            let report = line.press("\x10").await;
            assert!(report.starts_with("'one'@"), "{shell}: a step back from the second last command where the prompt {wraps}: {report}");

            line.resize(100);
            assert_eq!(line.press("\x15").await, "@62", "{shell}: an empty line");
            line.type_in("hello world");
            line.press("\x02").await;
            line.resize(width);
            line.type_in("X");
            let report = line.report().await;
            assert!(report.starts_with("hello X@"), "{shell}: a character replaces the selection where the prompt {wraps}: {report}");
        }
    }
}
/// Node's size-owner claim model (`terminal-manager.ts` `resize`): a phone's claim sets the size and the
/// newest claim owns, a claim of zero size releases it, a resize without a claim is ignored while any
/// claim stands, and a connection closing releases nothing (the lease does).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn size_owner_follows_claims_not_focus() {
    let rig = rig("size-owner").await;
    let attached = rig.tabs.ensure(Some("term_sizeowner"), rig.request()).await.unwrap();
    let id = attached.id.as_str();
    assert_eq!(id, "term_sizeowner");
    assert_eq!(attached.size_owner, None);
    assert_eq!(rig.pty(id), Some(PtySize { cols: 100, rows: 30 }));
    // The only reading of the clock is the cursor epoch of the spawn.
    assert_eq!(rig.clock_reads.load(Ordering::SeqCst), 1);

    // No claim stands: a view without a claim fits the PTY.
    rig.tabs.resize(id, 110, 31, "");
    assert_eq!(rig.pty(id), Some(PtySize { cols: 110, rows: 31 }));
    assert_eq!(rig.tabs.size_owner(id), None);

    // Focus is activity only; it claims nothing.
    rig.tabs.focus(id, "A", true);
    assert_eq!(rig.tabs.size_owner(id), None);

    rig.tabs.resize(id, 50, 20, "A");
    assert_eq!(rig.tabs.size_owner(id), Some(SizeOwner { cols: 50, rows: 20, owner: "A".into() }));
    assert_eq!(rig.pty(id), Some(PtySize { cols: 50, rows: 20 }));
    rig.tabs.resize(id, 90, 40, "");
    assert_eq!(rig.pty(id), Some(PtySize { cols: 50, rows: 20 }), "a resize without a claim is ignored while one stands");

    // The newest claim owns; a renewal by the older claimant keeps its place.
    rig.tabs.resize(id, 60, 25, "B");
    assert_eq!(rig.pty(id), Some(PtySize { cols: 60, rows: 25 }));
    rig.tabs.resize(id, 70, 26, "A");
    assert_eq!(rig.tabs.size_owner(id), Some(SizeOwner { cols: 60, rows: 25, owner: "B".into() }));
    assert_eq!(rig.pty(id), Some(PtySize { cols: 60, rows: 25 }));

    // The owner releases: the next claimant still holding one owns, at the size it last claimed.
    rig.tabs.resize(id, 0, 0, "B");
    assert_eq!(rig.tabs.size_owner(id), Some(SizeOwner { cols: 70, rows: 26, owner: "A".into() }));
    assert_eq!(rig.pty(id), Some(PtySize { cols: 70, rows: 26 }));

    // A closing connection releases nothing.
    rig.tabs.connection_closed("A");
    assert_eq!(rig.tabs.size_owner(id), Some(SizeOwner { cols: 70, rows: 26, owner: "A".into() }));

    // Sizes clamp to 2..500 x 2..200.
    rig.tabs.resize(id, 1, 900, "A");
    assert_eq!(rig.tabs.size_owner(id), Some(SizeOwner { cols: 2, rows: 200, owner: "A".into() }));
    rig.tabs.resize(id, 0, 0, "A");
    assert_eq!(rig.tabs.size_owner(id), None);

    // A reattaching view learns the owner's size.
    rig.tabs.resize(id, 90, 40, "A");
    let again = rig.tabs.attach(id).await.unwrap();
    assert_eq!(again.size_owner, Some(SizeOwner { cols: 90, rows: 40, owner: "A".into() }));

    let owners: Vec<(String, u16, u16)> = rig.events.owners(id).into_iter().map(|c| (c.owner, c.cols, c.rows)).collect();
    assert_eq!(
        owners,
        vec![
            ("A".to_owned(), 50, 20),
            ("B".to_owned(), 60, 25),
            ("A".to_owned(), 70, 26),
            ("A".to_owned(), 2, 200),
            (String::new(), 0, 0),
            ("A".to_owned(), 90, 40),
        ]
    );

    rig.tabs.dispose_all();
}

/// A disposal kills the shell and announces no owner change: the claims go with the tab, and its consumer is told once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disposing_a_tab_forgets_its_claims_without_an_owner_event() {
    let rig = rig("dispose-claims").await;
    let attached = rig.tabs.ensure(Some("term_dispclaims"), rig.request()).await.unwrap();
    let id = attached.id.as_str();
    rig.tabs.resize(id, 50, 20, "A");
    let owners: Vec<(String, u16, u16)> = rig.events.owners(id).into_iter().map(|c| (c.owner, c.cols, c.rows)).collect();
    assert_eq!(owners, vec![("A".to_owned(), 50, 20)]);

    rig.tabs.dispose(id);
    let (_, exit) = collect(&rig.manager, &mixdog_protocol::ProcessHandle::from(id)).await;
    // On Windows the disposal closes the shell's terminal and the shell ends itself (its code is its own answer, which the replay
    // compares with Node's exit lines); elsewhere the tree is killed.
    if !cfg!(windows) {
        assert!(exit.killed.is_some(), "the shell ended because the tab was disposed");
    }
    assert_eq!(rig.tabs.size_owner(id), None);
    let after: Vec<(String, u16, u16)> = rig.events.owners(id).into_iter().map(|c| (c.owner, c.cols, c.rows)).collect();
    assert_eq!(after, owners, "a disposal announces no owner change");
    // The shell's end follows when node-pty would have raised it (after the disposal), so the forgetting need not be the last event.
    assert_eq!(rig.events.all().iter().filter(|ev| **ev == Ev::Forgotten(id.to_owned())).count(), 1, "and tells its consumer the claims are forgotten, once");
    assert_eq!(rig.clock_reads.load(Ordering::SeqCst), 1);
}

/// Node forgets a disposed tab's claims synchronously (terminal-manager.ts:549) and announces nothing. Here the announcement that the
/// claims are forgotten is made under the claims lock, so a claim that arrives meanwhile is queued behind it and its owner event follows
/// the forgetting; made after the lock, the claim's event came first and the forgetting wiped the owner it had just announced.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_claim_made_while_a_disposal_is_announced_is_not_undone_by_it() {
    let rig = rig("forget-gate").await;
    rig.tabs.ensure(Some("term_gate"), rig.request()).await.unwrap();
    rig.tabs.resize("term_gate", 50, 20, "A");
    let (held, open) = rig.events.hold_next_forgotten();
    let tabs = Arc::clone(&rig.tabs);
    let disposing = std::thread::spawn(move || tabs.dispose("term_gate"));
    held.recv_timeout(EVENT_DEADLINE).expect("the disposal never announced the forgetting of the claims");
    let tabs = Arc::clone(&rig.tabs);
    let (claimed, claim_done) = std::sync::mpsc::channel();
    let claiming = std::thread::spawn(move || {
        tabs.resize("term_gate", 60, 25, "B");
        claimed.send(()).unwrap();
    });
    // The claim reaches the gate the held disposal holds and waits there (the product's signal, given just before it blocks).
    rig.events.wait_gate("term_gate", "the claim made while the disposal's announcement is held");
    assert!(claim_done.try_recv().is_err(), "a claim was applied while the disposal's announcement was held: it is not ordered behind it");
    open.send(()).unwrap();
    disposing.join().unwrap();
    claim_done.recv_timeout(EVENT_DEADLINE).expect("the claim was never applied after the announcement was let go");
    claiming.join().unwrap();
    let ours: Vec<Ev> = rig
        .events
        .all()
        .into_iter()
        .filter(|e| matches!(e, Ev::Forgotten(id) if id == "term_gate") || matches!(e, Ev::Owner(c) if c.id == "term_gate"))
        .collect();
    let owner = |owner: &str, cols, rows| Ev::Owner(SizeOwnerChange { id: "term_gate".into(), cols, rows, owner: owner.into() });
    assert_eq!(ours, vec![owner("A", 50, 20), Ev::Forgotten("term_gate".into()), owner("B", 60, 25)], "the claim follows the forgetting");
    rig.tabs.dispose_all();
}

/// Node runs a claim and a dispose of one id one after the other (terminal-manager.ts:455, :536; recorded in golden.json,
/// trace.claims.order: the owner pushed, then the tab's end and the dispose's answer). A dispose that comes while a claim of the same
/// id is announcing its owner waits for it: the owner, then the tab's end, then its claims forgotten. Without the gate around the whole
/// disposal the tab's end came between the claim's change and its announcement, and the forgetting wiped the owner just announced.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dispose_during_a_claims_announcement_waits_for_it() {
    let mut rig = rig("dispose-gate").await;
    // The tab's end is an activity change only for a shell that reported one.
    rig.profile = reporting_profile(&rig.tabs).await;
    rig.tabs.ensure(Some("term_dgate"), rig.request()).await.unwrap();
    rig.events.wait_for("the tab's first prompt", |log| log.iter().any(|e| matches!(e, Ev::Activity(id, Some(_)) if id == "term_dgate")));
    let (held, open) = rig.events.hold_next_owner();
    let tabs = Arc::clone(&rig.tabs);
    let claiming = std::thread::spawn(move || tabs.resize("term_dgate", 50, 20, "A"));
    held.recv_timeout(EVENT_DEADLINE).expect("the claim never announced its owner");
    let tabs = Arc::clone(&rig.tabs);
    let disposing = std::thread::spawn(move || tabs.dispose("term_dgate"));
    rig.events.wait_gate("term_dgate", "the dispose made during the claim's announcement");
    open.send(()).unwrap();
    claiming.join().unwrap();
    disposing.join().unwrap();
    let ours: Vec<Ev> = rig
        .events
        .all()
        .into_iter()
        .filter(|e| match e {
            Ev::Activity(id, None) | Ev::Forgotten(id) => id == "term_dgate",
            Ev::Owner(c) => c.id == "term_dgate",
            Ev::Activity(..) => false,
        })
        .collect();
    let owner = Ev::Owner(SizeOwnerChange { id: "term_dgate".into(), cols: 50, rows: 20, owner: "A".into() });
    assert_eq!(ours, vec![owner, Ev::Activity("term_dgate".into(), None), Ev::Forgotten("term_dgate".into())], "the dispose ran wholly after the claim");
}

/// An attach made while a claim is announcing its owner waits for the announcement (the owner is read under the id's gate): it never
/// shows an owner whose PTY fit and announcement are still to come, which Node, one thread, never could.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_attach_during_a_claims_announcement_waits_for_it() {
    let rig = rig("attach-gate").await;
    rig.tabs.ensure(Some("term_agate"), rig.request()).await.unwrap();
    let (held, open) = rig.events.hold_next_owner();
    let tabs = Arc::clone(&rig.tabs);
    let claiming = std::thread::spawn(move || tabs.resize("term_agate", 50, 20, "A"));
    held.recv_timeout(EVENT_DEADLINE).expect("the claim never announced its owner");
    let tabs = Arc::clone(&rig.tabs);
    let attaching = tokio::spawn(async move { tabs.attach("term_agate").await });
    rig.events.wait_gate("term_agate", "the attach made during the claim's announcement");
    // The waiter is the attach: it has not answered while the announcement is held (a lapse 30 s on would wait for the gate too).
    assert!(!attaching.is_finished(), "the attach answered while the claim's announcement was still held");
    open.send(()).unwrap();
    claiming.join().unwrap();
    let attached = attaching.await.unwrap().expect("the tab runs");
    assert_eq!(attached.size_owner, Some(SizeOwner { cols: 50, rows: 20, owner: "A".into() }));
    rig.tabs.dispose("term_agate");
}

/// One connection holds claims on at most 256 ids at once; a claim on one more id is ignored (no owner, no announcement), while a
/// renewal of a held claim still works. Node bounded nothing (`sizeClaims`, terminal-manager.ts:455).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_holds_claims_on_a_bounded_number_of_ids() {
    let rig = rig("claim-cap").await;
    for n in 0..256 {
        rig.tabs.resize(&format!("term_cap_{n}"), 50, 20, "A");
    }
    rig.tabs.resize("term_cap_over", 50, 20, "A");
    assert_eq!(rig.tabs.size_owner("term_cap_over"), None, "the claim beyond the bound is ignored");
    assert!(rig.events.owners("term_cap_over").is_empty());
    rig.tabs.resize("term_cap_over", 50, 20, "B");
    assert!(rig.tabs.size_owner("term_cap_over").is_some(), "another connection still claims");
    rig.tabs.resize("term_cap_0", 60, 21, "A");
    assert_eq!(rig.tabs.size_owner("term_cap_0"), Some(SizeOwner { cols: 60, rows: 21, owner: "A".into() }), "a renewal is not a new claim");
}

/// A claim that is not renewed lapses after `SIZE_OWNER_LEASE` (30 s) and the PTY is fitted to the
/// next claimant; a renewal restarts the lease. Time is the paused tokio clock the core ticker follows.
#[tokio::test(start_paused = true)]
async fn a_size_claim_lapses_after_its_lease_unless_renewed() {
    let rig = rig("size-lease").await;
    let attached = rig.tabs.ensure(Some("term_sizelease"), rig.request()).await.unwrap();
    let id = attached.id.as_str();
    rig.tabs.resize(id, 50, 20, "A");
    rig.tabs.resize(id, 60, 25, "B");
    let held = |tabs: &TerminalTabs| tabs.size_owner(id).map(|o| (o.owner, o.cols, o.rows));
    tokio::time::advance(std::time::Duration::from_secs(20)).await;
    rig.tabs.resize(id, 61, 26, "B");
    tokio::time::advance(std::time::Duration::from_secs(20)).await;
    // A's lease ended at 30 s, B renewed at 20 s: B still owns and A is gone.
    assert_eq!(held(&rig.tabs), Some(("B".to_owned(), 61, 26)));
    tokio::time::advance(std::time::Duration::from_secs(11)).await;
    // The ticker's callback only hands the lapse to a task it spawns, so `advance` returning does not say the lapse has run: the
    // release event the task announces does. The wait is on that event; with the clock paused, a task that never announces leaves the
    // runtime idle, the clock then jumps to the wait's deadline, and the test fails naming the event instead of hanging.
    rig.events
        .announced("the 30 s lease lapsed and announced the release", |log| {
            log.iter().any(|e| matches!(e, Ev::Owner(c) if c.id == id && c.owner.is_empty() && c.cols == 0))
        })
        .await;
    assert_eq!(held(&rig.tabs), None, "B's lease ended 30 s after its renewal");
    let owners: Vec<(String, u16, u16)> = rig.events.owners(id).into_iter().map(|c| (c.owner, c.cols, c.rows)).collect();
    assert_eq!(owners, vec![("A".into(), 50, 20), ("B".into(), 60, 25), ("B".into(), 61, 26), (String::new(), 0, 0)]);
    rig.tabs.dispose(id);
}
/// A rig on the manual lease clock (its own directory and secret, given in the rig's config, not the process environment) and an id to
/// claim; a lapse ends claims, which need no tab. The tests step the clock through the socket the core publishes in that directory, as the
/// replay does.
#[cfg(feature = "lease-clock")]
async fn manual_lease_rig(name: &str) -> (Rig, String, LeaseClock) {
    manual_lease_rig_with(name, |_| {}).await
}
#[cfg(feature = "lease-clock")]
async fn manual_lease_rig_with(name: &str, adjust: impl FnOnce(&mut mixdog_spawn::terminal::LeaseClockSetting)) -> (Rig, String, LeaseClock) {
    let clock_dir = std::env::temp_dir().join(format!("mixdog-lease-clock-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&clock_dir).unwrap();
    let mut setting = mixdog_spawn::terminal::LeaseClockSetting::new(clock_dir, Some(LEASE_CLOCK_SECRET.to_owned()));
    adjust(&mut setting);
    let rig = rig_with(name, |config| config.lease_clock = Some(setting)).await;
    let clock = LeaseClock::admitted(lease_clock_port(name));
    (rig, "term_manual".to_owned(), clock)
}
/// The run's secret this test process gives its core; a connection that does not send it moves nothing.
#[cfg(feature = "lease-clock")]
const LEASE_CLOCK_SECRET: &str = "terminal-test-secret";
/// The port the core published in the rig's clock directory: the seam as the replay uses it.
#[cfg(feature = "lease-clock")]
fn lease_clock_port(name: &str) -> u16 {
    let dir = std::env::temp_dir().join(format!("mixdog-lease-clock-{}-{name}", std::process::id()));
    std::fs::read_to_string(dir.join("port")).unwrap().parse().unwrap()
}
#[cfg(feature = "lease-clock")]
fn lease_clock_stream(port: u16) -> std::net::TcpStream {
    let stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    // A clock that never answers fails the test by its message instead of blocking it.
    stream.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
    stream
}
/// The replay's end of the manual lease clock: a command line out, the core's answer line back (a blocking read).
#[cfg(feature = "lease-clock")]
struct LeaseClock {
    reader: std::io::BufReader<std::net::TcpStream>,
}
#[cfg(feature = "lease-clock")]
impl LeaseClock {
    /// A connection that has sent the run's secret.
    fn admitted(port: u16) -> Self {
        let mut clock = LeaseClock { reader: std::io::BufReader::new(lease_clock_stream(port)) };
        assert_eq!(clock.send(&format!("secret {LEASE_CLOCK_SECRET}")), "admitted");
        clock
    }
    fn send(&mut self, line: &str) -> String {
        use std::io::{BufRead, Write};
        writeln!(self.reader.get_mut(), "{line}").unwrap();
        let mut answer = String::new();
        self.reader.read_line(&mut answer).unwrap_or_else(|error| panic!("the lease clock did not answer `{line}` within 30 s: {error}"));
        answer.trim_end().to_owned()
    }
    fn advance(&mut self, ms: u64) -> String {
        self.send(&format!("advance {ms}"))
    }
}
/// A claim renewed at 10 s holds until 40 s and lapses at that edge, to the instant.
#[cfg(feature = "lease-clock")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_manual_lease_clock_moves_the_edge_with_a_renewal() {
    let (rig, id, mut clock) = manual_lease_rig("manual-renewal").await;
    rig.tabs.resize(&id, 50, 20, "A");
    assert_eq!(clock.advance(10_000), "lapsed 0");
    rig.tabs.resize(&id, 50, 20, "A");
    assert_eq!(clock.advance(29_999), "lapsed 0", "a renewal at 10 s holds until 40 s");
    assert!(rig.tabs.size_owner(&id).is_some());
    assert_eq!(clock.advance(1), "lapsed 1", "the renewed lease lapses at 40 s, to the instant");
    assert_eq!(rig.tabs.size_owner(&id), None);
}
/// An unrenewed claim holds until its 30 s edge, not a millisecond before, and lapses there.
#[cfg(feature = "lease-clock")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_manual_lease_clock_lapses_an_unrenewed_claim_at_exactly_30_seconds() {
    let (rig, id, mut clock) = manual_lease_rig("manual-edge").await;
    rig.tabs.resize(&id, 50, 20, "A");
    assert_eq!(clock.advance(29_999), "lapsed 0", "an unrenewed claim holds until its 30 s edge");
    assert_eq!(clock.advance(1), "lapsed 1", "and lapses at the 30 s edge");
    assert_eq!(rig.tabs.size_owner(&id), None);
}
/// A line that is not `advance <ms>` is refused and moves nothing; the clock answers the next command on the same connection.
#[cfg(feature = "lease-clock")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_manual_lease_clock_refuses_what_is_not_an_advance() {
    let (rig, id, mut clock) = manual_lease_rig("manual-refuse").await;
    rig.tabs.resize(&id, 50, 20, "A");
    assert_eq!(clock.send("advance soon"), "refused");
    assert_eq!(clock.send("rewind 1"), "refused");
    assert_eq!(clock.advance(29_999), "lapsed 0", "the refused lines moved no time");
    assert_eq!(clock.advance(1), "lapsed 1");
}
/// A local process that does not know the run's secret moves nothing: its first line is refused and its connection closed.
#[cfg(feature = "lease-clock")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_manual_lease_clock_refuses_a_client_without_the_secret() {
    use std::io::BufRead;
    let (rig, id, mut clock) = manual_lease_rig("manual-secret").await;
    rig.tabs.resize(&id, 50, 20, "A");
    let mut stranger = LeaseClock { reader: std::io::BufReader::new(lease_clock_stream(lease_clock_port("manual-secret"))) };
    assert_eq!(stranger.send("advance 30000"), "refused: the first line must be `secret <the run's secret>`");
    let mut rest = String::new();
    assert_eq!(stranger.reader.read_line(&mut rest).unwrap(), 0, "the stranger's connection is closed");
    assert_eq!(clock.advance(29_999), "lapsed 0", "the stranger moved no time");
}
/// A control connection that leaves a line unfinished must not stop another connection's dvance from being answered.
#[cfg(feature = "lease-clock")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_clock_connection_does_not_block_another() {
    use std::io::Write;
    let (rig, id, _first) = manual_lease_rig("manual-stalled").await;
    let port = lease_clock_port("manual-stalled");
    let mut stalled = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stalled.write_all(b"advance 1").unwrap();
    let mut late = LeaseClock::admitted(port);
    rig.tabs.resize(&id, 50, 20, "A");
    assert_eq!(late.advance(30_000), "lapsed 1", "a connection after a stalled one is still served");
}
/// The control connection has deadlines: a line left unfinished is answered with what was awaited, and the connection is closed (its
/// thread and socket are released), not held for ever.
#[cfg(feature = "lease-clock")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_that_leaves_a_line_unfinished_is_refused_and_closed() {
    use std::io::{BufRead, Write};
    let (_rig, _, _first) = manual_lease_rig_with("manual-unfinished", |setting| setting.line_deadline = std::time::Duration::from_millis(300)).await;
    let port = lease_clock_port("manual-unfinished");
    let mut stalled = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    // The test's own guard, longer than the core's line deadline: a core without one fails here by its message instead of hanging.
    stalled.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
    stalled.write_all(b"advance 1").unwrap();
    let mut reader = std::io::BufReader::new(stalled);
    let mut told = String::new();
    reader.read_line(&mut told).unwrap_or_else(|e| panic!("the core never answered a line left unfinished: {e}"));
    assert_eq!(told, "refused: the `advance <ms>` command was not finished with a newline within 0.3 s\n");
    let mut rest = String::new();
    assert_eq!(reader.read_line(&mut rest).unwrap(), 0, "the connection is closed after the refusal");
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn activity_follows_the_shell_markers_and_focus() {
    let rig = rig("activity").await;
    let attached = rig.tabs.ensure(Some("term_activity"), rig.request()).await.unwrap();
    let id = attached.id.clone();
    if !rig.profile.path.to_lowercase().contains("pwsh") && !rig.profile.path.to_lowercase().contains("powershell") {
        eprintln!("skipping: the default shell has no integration here");
        return;
    }
    // The prompt appears: idle. No marker text ever reaches the replay.
    rig.events.wait_for("the first prompt", |log| log.iter().any(|e| matches!(e, Ev::Activity(_, Some(ActivityState::Idle)))));
    assert_eq!(rig.tabs.activity_snapshot(), vec![(id.clone(), ActivityState::Idle)]);
    let _ = rig.tabs.write(&id, "Start-Sleep -Milliseconds 600; Write-Output MIXDOG_DONE_$((1+1))\r");
    rig.events.wait_for("running then finished", |log| {
        let states: Vec<_> = log.iter().filter_map(|e| if let Ev::Activity(_, s) = e { Some(*s) } else { None }).collect();
        states.ends_with(&[Some(ActivityState::Running), Some(ActivityState::Finished)])
    });
    rig.wait_text(&id, "MIXDOG_DONE_2").await;
    let snapshot = rig.tabs.snapshot(&id, None).unwrap();
    assert!(!snapshot.text.contains("]697;"), "marker text leaked into the replay: {:?}", snapshot.text);
    // Focusing the finished tab clears it.
    rig.tabs.focus(&id, "view-1", true);
    assert_eq!(rig.events.activity(&id).last(), Some(&Some(ActivityState::Idle)));
    // With a view focused, a finished command goes straight back to idle.
    let _ = rig.tabs.write(&id, "Write-Output MIXDOG_SECOND\r");
    rig.wait_text(&id, "MIXDOG_SECOND").await;
    rig.events.wait_for("second command cycle", |log| log.iter().filter(|e| matches!(e, Ev::Activity(_, Some(ActivityState::Running)))).count() >= 2);
    rig.tabs.connection_closed("view-1");
    rig.tabs.dispose(&id);
    assert_eq!(rig.events.activity(&id).last(), Some(&None), "disposing ends the activity");
    assert!(rig.tabs.activity_snapshot().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tabs_reuse_ids_share_one_spawn_and_report_exit() {
    let rig = rig("lifecycle").await;
    // Concurrent ensures for one id share one spawn.
    let (a, b) = tokio::join!(rig.tabs.ensure(Some("term_shared"), rig.request()), rig.tabs.ensure(Some("term_shared"), rig.request()));
    assert_eq!(a.unwrap().id, "term_shared");
    assert_eq!(b.unwrap().id, "term_shared");
    let running = |rig: &Rig| ProcessManager::list(&rig.manager).iter().filter(|p| p.exit.is_none()).count();
    assert_eq!(running(&rig), 1);
    // An id that is not requestable gets a generated one.
    let generated = rig.tabs.ensure(Some("not a valid id"), rig.request()).await.unwrap();
    assert!(generated.id.starts_with("term_"), "{}", generated.id);
    assert_ne!(generated.id, "not a valid id");
    // A tab's number is any 32-bit one; past that the id is not requestable.
    let drawn = rig.tabs.ensure(Some("session-terminal:drawn:4294967295"), rig.request()).await.unwrap();
    assert_eq!(drawn.id, "session-terminal:drawn:4294967295");
    assert_eq!(rig.tabs.session_tabs("drawn").iter().map(|tab| tab.tab).collect::<Vec<_>>(), [u32::MAX]);
    let past = rig.tabs.ensure(Some("session-terminal:drawn:4294967296"), rig.request()).await.unwrap();
    assert!(past.id.starts_with("term_"), "{}", past.id);

    let _ = rig.tabs.write("term_shared", "exit 3\r");
    rig.wait_text("term_shared", "[process exited with code 3]").await;
    assert_eq!(rig.tabs.attach("term_shared").await, None, "an exited tab is not running");
    let before = rig.tabs.snapshot("term_shared", None).unwrap();
    // Ensuring an exited tab starts a new process whose cursors begin above the old ones.
    let restarted = rig.tabs.ensure(Some("term_shared"), rig.request()).await.unwrap();
    assert_eq!(restarted.replay, "");
    let after = rig.tabs.snapshot("term_shared", None).unwrap();
    assert!(after.cursor > before.cursor);
    assert!(rig.tabs.snapshot("term_shared", Some(before.cursor)).unwrap().reset, "a stale cursor resets");

    // Dispose kills the tree and frees the id at once.
    rig.tabs.dispose("term_shared");
    assert_eq!(rig.tabs.snapshot("term_shared", None), None);
    let again = rig.tabs.ensure(Some("term_shared"), rig.request()).await.unwrap();
    assert_eq!(again.replay, "");
    rig.tabs.dispose_all();
    assert!(rig.tabs.session_tabs("x").is_empty());
    assert!(matches!(rig.tabs.ensure(Some("term_after"), rig.request()).await, Err(TerminalError::Disposed)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tabs_under_a_removed_worktree_are_disposed() {
    let rig = rig("worktree").await;
    let inner = rig.dir.join("wt");
    std::fs::create_dir_all(&inner).unwrap();
    let mut request = rig.request();
    request.cwd = Some(inner.display().to_string());
    rig.tabs.ensure(Some("term_inside"), request).await.unwrap();
    rig.tabs.ensure(Some("term_outside"), rig.request()).await.unwrap();
    let removed = rig.tabs.dispose_under(&inner.display().to_string());
    assert_eq!(removed, vec!["term_inside".to_owned()]);
    assert!(rig.tabs.snapshot("term_outside", None).is_some());
    // Case-folded where the file system is case-insensitive by default.
    assert!(is_path_under_root("C:\\Work\\Tree", "c:/work/tree/sub") == cfg!(any(windows, target_os = "macos")));
    rig.tabs.dispose_all();
}

// ----- the corpus ------------------------------------------------------------------------------

async fn assert_profile_list_has_the_recorded_shape(rig: &Rig, expect: &Value) {
    let profiles = rig.tabs.profiles().await;
    let got: Vec<Value> = profiles
        .iter()
        .map(|p| {
            let mut v = json!({ "id": p.id, "label": p.label, "path": p.path });
            if p.default {
                v["default"] = json!(true);
            }
            v
        })
        .collect();
    assert_eq!(got.iter().filter(|p| p["default"] == json!(true)).count(), 1, "one default profile");
    // The recorded corpus is the shape of the list, not one machine's shells.
    assert_eq!(expect["defaultCount"], json!(1));
    assert_eq!(expect["nonEmpty"], json!(!got.is_empty()));
    let allowed: Vec<&str> = expect["entryKeys"].as_array().unwrap().iter().map(|k| k.as_str().unwrap()).collect();
    for p in &got {
        assert!(std::path::Path::new(p["path"].as_str().unwrap()).is_absolute());
        for key in p.as_object().unwrap().keys() {
            assert!(allowed.contains(&key.as_str()), "unexpected key {key}");
        }
    }
    assert_eq!(expect["pathsAbsolute"], json!(true));
}

/// The terminal corpus of the Node twin, replayed operation by operation on a real tab.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn terminal_corpus_replays_on_a_real_tab() {
    let corpus = fixture("tests/fixtures/terminal-corpus.json");
    assert_eq!(corpus["domain"], "terminal");
    let rig = rig("corpus").await;
    let mut id = String::new();
    let mut seen = 0;
    for entry in corpus["entries"].as_array().unwrap() {
        let op = entry["op"].as_str().unwrap();
        let args = entry["args"].as_array();
        let expect = &entry["result"];
        match op {
            "termProfiles" => assert_profile_list_has_the_recorded_shape(&rig, expect).await,
            "termEnsure" => {
                let attached = rig.tabs.ensure(None, rig.request()).await.unwrap();
                id = attached.id.clone();
                assert!(id.starts_with("term_"));
                let got = json!({ "id": "<id>", "replayType": "string", "sizeOwner": attached.size_owner.as_ref().map(|o| o.owner.clone()) });
                assert_eq!(&got, expect);
            }
            "termActivity" => {
                let states = rig.tabs.activity_snapshot();
                assert_eq!(json!(states.len()), json!(expect.as_array().unwrap().len()));
            }
            "termWrite" => {
                let target = if args.unwrap()[0] == "<id>" { id.as_str() } else { args.unwrap()[0].as_str().unwrap() };
                // The recorded line has a literal backslash-r: typed, echoed, never submitted.
                let _ = rig.tabs.write(target, args.unwrap()[1].as_str().unwrap());
                assert_eq!(expect, &Value::Null);
            }
            "termSnapshot" => {
                rig.wait_text(&id, "MIXDOG_FIXTURE_MARKER").await;
                let snapshot = rig.tabs.snapshot(&id, None).unwrap();
                // `containsMarker` is when the recorder looked, not behaviour: the Node recorder
                // snapshots right after the write, and the two recordings of this corpus
                // disagree (true, then false). The test waits for the echo, so it is true here.
                assert!(snapshot.text.contains("MIXDOG_FIXTURE_MARKER"));
                let got = json!({
                    "cursorType": "number",
                    "keys": ["cursor", "reset", "text"],
                });
                let mut recorded = expect.clone();
                recorded.as_object_mut().unwrap().remove("containsMarker");
                assert_eq!(got, recorded);
            }
            "termResize" => {
                let a = args.unwrap();
                rig.tabs.resize(&id, a[1].as_u64().unwrap() as u32, a[2].as_u64().unwrap() as u32, a[3].as_str().unwrap());
                assert_eq!(rig.pty(&id), Some(PtySize { cols: 100, rows: 30 }));
            }
            "termFocus" => {
                let a = args.unwrap();
                rig.tabs.focus(&id, a[1].as_str().unwrap(), a[2].as_bool().unwrap());
                assert_eq!(rig.tabs.size_owner(&id).map(|o| o.owner), Some("client-a".to_owned()));
            }
            "termPause" => rig.tabs.pause_output(&id, "client-a"),
            "termResume" => rig.tabs.resume_output(&id, "client-a"),
            "termAttach" => {
                let attached = rig.tabs.attach(&id).await.unwrap();
                let got = json!({ "hasReplay": !attached.replay.is_empty(), "id": "<id>" });
                assert_eq!(&got, expect);
            }
            "termSessionTabs" => {
                assert_eq!(json!(rig.tabs.session_tabs(args.unwrap()[0].as_str().unwrap()).len()), json!(expect.as_array().unwrap().len()));
            }
            "termDispose" => rig.tabs.dispose(&id),
            "termAttach(after dispose)" => {
                assert_eq!(rig.tabs.attach(&id).await, None);
                assert_eq!(expect, &Value::Null);
            }
            "<emitted event kinds>" => {
                // The data events became the process feed (`process:<tabId>`), which the other
                // tests read; the count of the old listener events has no counterpart.
                assert_eq!(entry["emitted"], json!(true));
                continue;
            }
            other => panic!("unknown corpus op {other}"),
        }
        seen += 1;
    }
    assert_eq!(seen, 14);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn subscribe_output_notifies_on_output_and_exit() {
    let rig = rig("subscribe-output").await;
    let id = "session-terminal:sub-test";
    rig.tabs.ensure(Some(id), EnsureRequest { cwd: Some(rig.dir.display().to_string()), ..Default::default() }).await.unwrap();
    let mut rx = rig.tabs.subscribe_output(id).expect("live tab subscription");
    let before = rx.borrow_and_update().0;
    if let Some(pending) = rig.tabs.write(id, &terminal_command_input("echo sub-marker-99")) {
        pending.finish().await;
    }
    let advanced = tokio::time::timeout(EVENT_DEADLINE, async {
        loop {
            rx.changed().await.expect("sender stays alive");
            let (cursor, _exited) = *rx.borrow_and_update();
            if cursor > before {
                return cursor;
            }
        }
    })
    .await
    .expect("cursor advances on output");
    assert!(advanced > before);
    if let Some(pending) = rig.tabs.write(id, &terminal_command_input("exit")) {
        pending.finish().await;
    }
    let exited = tokio::time::timeout(EVENT_DEADLINE, async {
        loop {
            let (_, exited) = *rx.borrow_and_update();
            if exited {
                return true;
            }
            if rx.changed().await.is_err() {
                return false;
            }
        }
    })
    .await
    .expect("exit notification");
    assert!(exited);
    rig.tabs.dispose_all();
}

// ----- the terminal operations' failure paths, against the Node recording -----------------------

/// The window a late reader gets is the replay buffer at its boundary: 200,000 UTF-16 units, so two-byte characters count as one and a
/// non-BMP character on the cut loses its first unit. The lone low surrogate left first is carried as `replayLeadUnit` before `replay`
/// (which a Rust string can hold), and the units of the two together are the window, unit for unit.
#[test]
fn the_replay_window_holds_200000_units_at_its_boundary() {
    const EMOJI: &str = "\u{1F600}";
    // (case, chunks as (text, repeat), units in the window, its first and last four units, cursor, whether it was trimmed)
    let cases: [(&str, Vec<Vec<(&str, usize)>>, usize, [u64; 4], [u64; 4], u64, bool); 6] = [
        ("exactly full", vec![vec![("a", 199_999)], vec![("b", 1)]], 200_000, [97, 97, 97, 97], [97, 97, 97, 98], 200_000, false),
        ("one unit over", vec![vec![("a", 200_000)], vec![("b", 1)]], 200_000, [97, 97, 97, 97], [97, 97, 97, 98], 200_001, true),
        ("cut inside a non-BMP character, one chunk", vec![vec![(EMOJI, 1), ("a", 199_999)]], 200_000, [0xDE00, 97, 97, 97], [97, 97, 97, 97], 200_001, true),
        (
            "cut inside a non-BMP character, its own chunk",
            vec![vec![(EMOJI, 1)], vec![("a", 199_999)]],
            200_000,
            [0xDE00, 97, 97, 97],
            [97, 97, 97, 97],
            200_001,
            true,
        ),
        (
            "non-BMP character wholly inside",
            vec![vec![("a", 1)], vec![(EMOJI, 1), ("b", 199_997)], vec![("c", 1)]],
            200_000,
            [0xD83D, 0xDE00, 98, 98],
            [98, 98, 98, 99],
            200_001,
            true,
        ),
        ("two-byte characters count as one unit", vec![vec![("\u{e9}", 200_001)]], 200_000, [233; 4], [233; 4], 200_001, true),
    ];
    for (name, chunks, length, head, tail, cursor, trimmed) in cases {
        let mut buffer = ReplayBuffer::new(REPLAY_BUFFER_LIMIT, 0);
        for chunk in chunks {
            let text: String = chunk.iter().map(|(part, times)| part.repeat(*times)).collect();
            buffer.append(&text);
        }
        let (replay_lead, replay) = buffer.read_window();
        let terminal = TerminalId { core: "core".into(), incarnation: 1 };
        let attached = Attached { id: "term_window".into(), replay, replay_lead, terminal, size_owner: None, replay_grids: Vec::new(), spawned: false };
        let reply = mixdog_spawn::service::attached_reply(&attached, "");
        let units: Vec<u64> = reply
            .get("replayLeadUnit")
            .map(|lead| lead.as_u64().unwrap())
            .into_iter()
            .chain(reply["replay"].as_str().unwrap().encode_utf16().map(u64::from))
            .collect();
        assert_eq!(units.len(), length, "{name}: length in units");
        assert_eq!(buffer.cursor(), cursor, "{name}: cursor");
        assert_eq!(buffer.trimmed(), trimmed, "{name}: trimmed");
        assert_eq!(&units[..4], head.as_slice(), "{name}: first units");
        assert_eq!(&units[units.len() - 4..], tail.as_slice(), "{name}: last units");
    }
}

/// Node is one thread, so a claim's change, its PTY fit and its announcement are one step. Here they are one step per id (a gate), and the claims
/// map's own lock is held only to change the map: an announcement held for one tab does not hold back the claims of another.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_announcement_does_not_hold_back_another_tabs_claims() {
    let rig = rig("gate-other").await;
    rig.tabs.ensure(Some("term_held"), rig.request()).await.unwrap();
    rig.tabs.ensure(Some("term_free"), rig.request()).await.unwrap();
    rig.tabs.resize("term_held", 50, 20, "A");
    let (held, open) = rig.events.hold_next_forgotten();
    let tabs = Arc::clone(&rig.tabs);
    let disposing = std::thread::spawn(move || tabs.dispose("term_held"));
    held.recv_timeout(EVENT_DEADLINE).expect("the disposal never announced the forgetting of the claims");
    let tabs = Arc::clone(&rig.tabs);
    let (claimed, claim_done) = std::sync::mpsc::channel();
    let claiming = std::thread::spawn(move || {
        tabs.resize("term_free", 60, 25, "B");
        claimed.send(()).unwrap();
    });
    claim_done.recv_timeout(EVENT_DEADLINE).expect("a claim on another tab waited for the announcement held for this one");
    open.send(()).unwrap();
    disposing.join().unwrap();
    claiming.join().unwrap();
    rig.tabs.dispose_all();
}
