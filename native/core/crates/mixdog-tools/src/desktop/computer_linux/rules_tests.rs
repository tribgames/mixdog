//! The Linux readiness rules, written from the rules themselves: which session and desktop an environment is, what is probed and in what
//! order, what each missing piece reports, which capabilities a command needs, the capture fallback, the probe cache, the real probes
//! over a scripted process runner, and the backend refusing before it dispatches.

use mixdog_core_api::domain::common::EventSource;
use mixdog_core_api::domain::computer::ComputerAction;
use mixdog_core_api::domain::computer::ComputerBackend;
use mixdog_core_api::domain::computer::ComputerError;
use mixdog_core_api::domain::computer::ComputerRequest;
use mixdog_core_api::domain::process::ProcessError;
use mixdog_core_api::domain::process::ProcessExit;
use mixdog_core_api::domain::process::ProcessInfo;
use mixdog_core_api::domain::process::PtySize;
use mixdog_core_api::domain::process::SpawnedProcess;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::desktop::computer_backend::ComputerConfig;
use crate::desktop::computer_backend::ProcessComputerBackend;

fn env(pairs: &[(&str, &str)]) -> Env {
    pairs.iter().map(|(key, value)| ((*key).to_owned(), (*value).to_owned())).collect()
}

fn command(value: Value) -> Map<String, Value> {
    value.as_object().expect("a command is an object").clone()
}

fn cap(state: State) -> Cap {
    Cap { state, fix: None, package: None, optional: false }
}

fn needs(fix: &str, package: Option<&str>, optional: bool) -> Cap {
    Cap { state: State::NeedsSetup, fix: Some(fix.to_owned()), package: package.map(str::to_owned), optional }
}

/// The probe cache is the process's: tests that read it run one at a time, each from a cleared cache.
async fn serial() -> tokio::sync::MutexGuard<'static, ()> {
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let held = ONE.lock().await;
    reset_probe();
    held
}

/// A session whose answers are fixed and whose questions are written down in the order they were asked.
#[derive(Default)]
struct Stub {
    commands: Vec<&'static str>,
    writable: bool,
    bus: bool,
    helper_version: Option<u32>,
    installed: bool,
    enabled: bool,
    a11y: bool,
    asked: Mutex<Vec<String>>,
}

impl Stub {
    fn note(&self, question: impl Into<String>) {
        self.asked.lock().unwrap().push(question.into());
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait]
impl Probes for Stub {
    async fn can_write(&self, file: &str) -> bool {
        self.note(format!("write:{file}"));
        self.writable
    }
    async fn has_command(&self, name: &str) -> bool {
        self.note(format!("command:{name}"));
        self.commands.contains(&name)
    }
    async fn has_session_bus(&self) -> bool {
        self.note("bus");
        self.bus
    }
    async fn window_helper_version(&self) -> Option<u32> {
        self.note("helper-version");
        self.helper_version
    }
    async fn window_helper_status(&self) -> HelperStatus {
        self.note("helper-status");
        HelperStatus { installed: self.installed, enabled: self.enabled }
    }
    async fn accessibility_reachable(&self) -> bool {
        self.note("a11y");
        self.a11y
    }
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

// --- the session and the desktop an environment is ---

#[test]
fn a_session_is_wayland_only_when_a_wayland_display_is_set_and_the_session_type_does_not_say_otherwise() {
    for (pairs, want) in [
        (vec![("WAYLAND_DISPLAY", "wayland-0")], "wayland"),
        (vec![("WAYLAND_DISPLAY", "wayland-0"), ("XDG_SESSION_TYPE", "wayland")], "wayland"),
        (vec![("WAYLAND_DISPLAY", "wayland-0"), ("XDG_SESSION_TYPE", "x11")], "x11"),
        (vec![("XDG_SESSION_TYPE", "wayland")], "x11"),
        (vec![("DISPLAY", ":0")], "x11"),
        (vec![], "x11"),
    ] {
        assert_eq!(detect_session(&env(&pairs)), want, "{pairs:?}");
    }
}

// --- what is probed, and what it makes of each capability ---

#[tokio::test(start_paused = true)]
async fn an_x11_display_needs_no_window_or_input_probe_and_asks_the_bus_then_tesseract() {
    let stub = Stub::default();
    let ready = check_readiness(&env(&[("DISPLAY", ":0")]), &stub).await;
    assert_eq!(stub.asked(), strings(&["bus", "command:tesseract"]));
    let caps = &ready.capabilities;
    assert_eq!((&caps.capture, &caps.windows, &caps.pointer, &caps.keyboard), (&cap(State::Ready), &cap(State::Ready), &cap(State::Ready), &cap(State::Ready)));
    // What cannot be probed is unknown, and semantic actions are exactly as ready as accessibility once windows are.
    assert_eq!((&caps.accessibility, &caps.semantic_actions), (&cap(State::Unknown), &cap(State::Unknown)));
    assert_eq!(caps.clipboard, Cap { optional: true, ..cap(State::Ready) });
    assert_eq!(caps.ocr, needs("install_package", Some("tesseract-ocr"), true));
}

#[tokio::test(start_paused = true)]
async fn accessibility_is_asked_only_once_the_bus_and_gdbus_are_there_and_is_missing_when_the_bus_does_not_answer() {
    let stub = Stub { commands: vec!["gdbus", "tesseract"], bus: true, a11y: true, ..Stub::default() };
    let ready = check_readiness(&env(&[("DISPLAY", ":0")]), &stub).await;
    assert_eq!(stub.asked(), strings(&["bus", "command:gdbus", "a11y", "command:tesseract"]));
    assert_eq!((&ready.capabilities.accessibility, &ready.capabilities.semantic_actions), (&cap(State::Ready), &cap(State::Ready)));
    assert_eq!(ready.capabilities.ocr, Cap { optional: true, ..cap(State::Ready) });

    let stub = Stub { commands: vec!["gdbus"], bus: true, ..Stub::default() };
    let ready = check_readiness(&env(&[("DISPLAY", ":0")]), &stub).await;
    assert_eq!(ready.capabilities.accessibility, needs("install_package", Some("at-spi2-core"), false));
    assert_eq!(ready.capabilities.semantic_actions, needs("install_package", Some("at-spi2-core"), false));

    let stub = Stub { bus: true, ..Stub::default() };
    check_readiness(&env(&[("DISPLAY", ":0")]), &stub).await;
    assert_eq!(stub.asked(), strings(&["bus", "command:gdbus", "command:tesseract"]), "without gdbus the bus is not asked");
}

#[tokio::test(start_paused = true)]
async fn a_sway_session_without_its_tools_is_asked_for_each_and_reports_what_to_install_or_allow() {
    let stub = Stub::default();
    let sway = env(&[("WAYLAND_DISPLAY", "wayland-0"), ("SWAYSOCK", "/s")]);
    let ready = check_readiness(&sway, &stub).await;
    assert_eq!(ready.desktop, "sway");
    assert_eq!(stub.asked(), strings(&["command:swaymsg", "bus", "write:/dev/uinput", "command:wl-copy", "command:tesseract"]));
    let caps = &ready.capabilities;
    assert_eq!(caps.windows, needs("install_package", Some("sway"), false));
    // Pixels on a desktop other than GNOME come through the portal, which cannot be probed without prompting.
    assert_eq!(caps.capture, cap(State::Unknown));
    assert_eq!(caps.semantic_actions, caps.windows, "semantic actions wait for window control first");
    assert_eq!((&caps.pointer, &caps.keyboard), (&needs("allow_input", None, false), &needs("allow_input", None, false)));
    assert_eq!(caps.clipboard, needs("install_package", Some("wl-clipboard"), true));
    assert_eq!(caps.ocr, needs("install_package", Some("tesseract-ocr"), true));

    let stub = Stub { commands: vec!["swaymsg", "wl-copy", "wl-paste", "tesseract"], writable: true, ..Stub::default() };
    let ready = check_readiness(&sway, &stub).await;
    assert_eq!(stub.asked(), strings(&["command:swaymsg", "bus", "write:/dev/uinput", "command:wl-copy", "command:wl-paste", "command:tesseract"]));
    let caps = &ready.capabilities;
    assert_eq!((&caps.windows, &caps.pointer, &caps.keyboard), (&cap(State::Ready), &cap(State::Ready), &cap(State::Ready)));
    assert_eq!((&caps.accessibility, &caps.semantic_actions), (&cap(State::Unknown), &cap(State::Unknown)));
    assert_eq!(caps.clipboard, Cap { optional: true, ..cap(State::Ready) });
}

#[tokio::test(start_paused = true)]
async fn a_hyprland_session_is_asked_for_hyprctl_and_names_hyprland_when_it_is_missing() {
    let hypr = env(&[("WAYLAND_DISPLAY", "wayland-0"), ("HYPRLAND_INSTANCE_SIGNATURE", "sig")]);
    let stub = Stub::default();
    let ready = check_readiness(&hypr, &stub).await;
    assert_eq!(stub.asked().first().map(String::as_str), Some("command:hyprctl"));
    assert_eq!(ready.capabilities.windows, needs("install_package", Some("hyprland"), false));
    let stub = Stub { commands: vec!["hyprctl"], ..Stub::default() };
    assert_eq!(check_readiness(&hypr, &stub).await.capabilities.windows, cap(State::Ready));
}

#[tokio::test(start_paused = true)]
async fn gnome_on_wayland_is_ready_only_when_the_shell_runs_a_new_enough_window_helper() {
    let gnome = env(&[("WAYLAND_DISPLAY", "wayland-0"), ("XDG_CURRENT_DESKTOP", "GNOME")]);
    let windows = |stub: Stub| {
        let gnome = gnome.clone();
        async move {
            let ready = check_readiness(&gnome, &stub).await;
            // Pixels come from the same extension, so capture is ready exactly when the helper is.
            assert_eq!(ready.capabilities.capture, ready.capabilities.windows);
            (ready.capabilities.windows, stub.asked().into_iter().take_while(|q| q != "bus").collect::<Vec<_>>())
        }
    };
    // Without gdbus nothing can be asked: unknown, not missing.
    assert_eq!(windows(Stub::default()).await, (cap(State::Unknown), strings(&["command:gdbus"])));
    let with_gdbus = |version, installed, enabled| Stub { commands: vec!["gdbus"], helper_version: version, installed, enabled, ..Stub::default() };
    assert_eq!(windows(with_gdbus(Some(2), true, true)).await, (needs("relogin", None, false), strings(&["command:gdbus", "helper-version"])));
    assert_eq!(windows(with_gdbus(Some(MIN_WINDOW_HELPER_VERSION), false, false)).await, (cap(State::Ready), strings(&["command:gdbus", "helper-version"])));
    assert_eq!(windows(with_gdbus(Some(MIN_WINDOW_HELPER_VERSION + 1), false, false)).await.0, cap(State::Ready));
    // The shell does not answer: a sign-in fixes an extension that is installed and enabled; otherwise it has to be enabled first.
    assert_eq!(windows(with_gdbus(None, true, true)).await, (needs("relogin", None, false), strings(&["command:gdbus", "helper-version", "helper-status"])));
    assert_eq!(windows(with_gdbus(None, true, false)).await.0, needs("enable_window_helper", None, false));
    assert_eq!(windows(with_gdbus(None, false, true)).await.0, needs("enable_window_helper", None, false));
}

// --- which capabilities a command needs ---

// --- what a missing piece reports to the user ---

async fn refusal(session: &Env, stub: Stub, input: Value) -> Option<Refusal> {
    let (session, stub) = (session.clone(), Arc::new(stub));
    preflight(&command(input), move || async move { check_readiness(&session, &*stub).await }.boxed()).await
}

fn sway() -> Env {
    env(&[("WAYLAND_DISPLAY", "wayland-0"), ("SWAYSOCK", "/s")])
}

#[tokio::test(start_paused = true)]
async fn a_missing_window_tool_is_refused_with_what_to_install_before_anything_runs() {
    let _one = serial().await;
    let refused = refusal(&sway(), Stub::default(), json!({"action": "list_windows"})).await.expect("refused");
    assert_eq!(refused.code, "computer_capability_unavailable");
    assert_eq!(refused.capabilities(), vec!["windows"]);
    assert_eq!(
        refused.missing,
        vec![json!({
            "capability": "windows",
            "state": "needs_setup",
            "fix": "install_package",
            "package": "sway",
            "code": "wayland_window_control_unavailable",
            "message": "wayland_window_control_unavailable: the sway window tool is missing from PATH; install sway",
        })]
    );
    assert_eq!(
        refused.message,
        "computer_capability_unavailable: Computer Use cannot run this action on this Linux session (windows) — nothing was executed.\n- wayland_window_control_unavailable: the sway window tool is missing from PATH; install sway [windows]"
    );
}

#[tokio::test(start_paused = true)]
async fn input_that_cannot_be_written_is_refused_once_for_every_device_with_the_group_security_note() {
    let _one = serial().await;
    let ready_windows = || Stub { commands: vec!["swaymsg"], ..Stub::default() };
    let refused = refusal(&sway(), ready_windows(), json!({"action": "click"})).await.expect("refused");
    assert_eq!(
        refused.missing,
        vec![json!({
            "capability": "pointer",
            "state": "needs_setup",
            "fix": "allow_input",
            "code": "input_unavailable",
            "message": format!("{UINPUT_HINT}. {INPUT_GROUP_SECURITY_NOTE}"),
        })]
    );
    reset_probe();
    let sequence = json!({"action": "sequence", "window_id": "w", "steps": [{"action": "click"}, {"action": "type", "text": "x"}]});
    let refused = refusal(&sway(), ready_windows(), sequence).await.expect("refused");
    assert_eq!(refused.capabilities(), vec!["pointer", "keyboard"]);
    assert_eq!(
        refused.message,
        format!(
            "computer_capability_unavailable: Computer Use cannot run this action on this Linux session (pointer, keyboard) — nothing was executed.\n- {UINPUT_HINT}. {INPUT_GROUP_SECURITY_NOTE} [pointer, keyboard]"
        )
    );
}

#[tokio::test(start_paused = true)]
async fn a_session_with_no_display_refuses_everything_as_one_display_problem() {
    let _one = serial().await;
    let none = env(&[("XDG_SESSION_TYPE", "x11")]);
    let refused = refusal(&none, Stub::default(), json!({"action": "list_windows"})).await.expect("refused");
    assert_eq!(refused.missing, vec![json!({"capability": "windows", "state": "unsupported", "code": "display_unavailable", "message": DISPLAY_HINT})]);
    reset_probe();
    let refused = refusal(&none, Stub::default(), json!({"action": "capture"})).await.expect("refused");
    assert_eq!(
        refused.message,
        format!(
            "computer_capability_unavailable: Computer Use cannot run this action on this Linux session (capture, windows) — nothing was executed.\n- {DISPLAY_HINT} [capture, windows]"
        )
    );
}

// --- the capture fallback and the probe cache ---

async fn fallback(session: &Env, stub: Stub, input: Value) -> Option<Fallback> {
    let (session, stub) = (session.clone(), Arc::new(stub));
    capture_fallback(&command(input), move || async move { check_readiness(&session, &*stub).await }.boxed()).await
}

#[tokio::test(start_paused = true)]
async fn a_default_capture_without_window_control_becomes_a_screen_zero_capture_keeping_its_session_and_ocr() {
    let _one = serial().await;
    let got = fallback(&sway(), Stub::default(), json!({"action": "capture", "session_id": "s1", "include_ocr": true, "mode": "ax", "other": 1})).await;
    let got = got.expect("a fallback");
    assert_eq!(got.note, CAPTURE_FALLBACK_NOTE);
    assert_eq!(Value::Object(got.command), json!({"action": "capture", "mode": "vision", "screen": 0, "session_id": "s1", "include_ocr": true}));
    reset_probe();
    let got = fallback(&sway(), Stub::default(), json!({"action": "capture", "include_ocr": false})).await.expect("a fallback");
    assert_eq!(Value::Object(got.command), json!({"action": "capture", "mode": "vision", "screen": 0}));
}

// --- the real probes, over a scripted process runner ---

struct Feed(UnboundedReceiver<ProcessEvent>);

#[async_trait]
impl EventSource<ProcessEvent> for Feed {
    async fn next(&mut self) -> Option<ProcessEvent> {
        self.0.recv().await
    }
}

type Answer = Box<dyn Fn(&str, &[String]) -> (i32, String) + Send + Sync>;

/// Runs nothing: each program is answered with an exit code and stdout by `answer`, and written down as `[program, args…]`.
struct Script {
    answer: Answer,
    calls: Mutex<Vec<Vec<String>>>,
    feeds: Mutex<HashMap<String, UnboundedReceiver<ProcessEvent>>>,
}

impl Script {
    fn new(answer: impl Fn(&str, &[String]) -> (i32, String) + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self { answer: Box::new(answer), calls: Mutex::default(), feeds: Mutex::default() })
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl ProcessManager for Script {
    async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
        let CommandSpec::Argv { program, args } = &request.command else { panic!("the probes start argv commands") };
        self.calls.lock().unwrap().push(std::iter::once(program.clone()).chain(args.iter().cloned()).collect());
        let (code, out) = (self.answer)(program, args);
        let (send, receive) = tokio::sync::mpsc::unbounded_channel();
        if !out.is_empty() {
            let _ = send.send(ProcessEvent::Output { seq: 0, stream: OutputStream::Stdout, bytes: out.into_bytes() });
        }
        let _ = send.send(ProcessEvent::Exited { seq: 1, exit: ProcessExit { status: ExitStatus::Code(code), killed: None } });
        self.feeds.lock().unwrap().insert(request.handle.0.clone(), receive);
        Ok(SpawnedProcess { handle: request.handle, pid: 1 })
    }

    fn subscribe_holding(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        self.subscribe(handle, from_seq)
    }
    fn subscribe(&self, handle: &ProcessHandle, _from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        let receive = self.feeds.lock().unwrap().remove(&handle.0).ok_or(ProcessError::UnknownHandle)?;
        Ok(Box::new(Feed(receive)))
    }

    async fn write_stdin(&self, _: &ProcessHandle, _: Vec<u8>) -> Result<(), ProcessError> {
        Err(ProcessError::StdinClosed)
    }

    fn close_stdin(&self, _: &ProcessHandle) -> Result<(), ProcessError> {
        Err(ProcessError::StdinClosed)
    }

    fn resize_pty(&self, _: &ProcessHandle, _: PtySize) -> Result<(), ProcessError> {
        Err(ProcessError::NotPty)
    }

    fn kill(&self, _: &ProcessHandle) -> Result<(), ProcessError> {
        Ok(())
    }

    fn list(&self) -> Vec<ProcessInfo> {
        Vec::new()
    }
}

const SH: &str = "/bin/sh";
const COMMAND_V: &str = "command -v \"$1\" >/dev/null 2>&1";

fn call(items: &[&str]) -> Vec<String> {
    strings(items)
}

// --- the backend refuses on a Linux session before it dispatches anything ---

async fn run_on(manager: Arc<Script>, session: Env, input: Value) -> Result<Vec<mixdog_core_api::domain::tool::ToolPart>, ComputerError> {
    let backend = ProcessComputerBackend::new(ComputerConfig::new("helper", "s1"), manager).with_linux_session(session);
    backend.run(ComputerRequest { action: ComputerAction::List, input }, CancellationToken::new()).await
}

#[tokio::test(start_paused = true)]
async fn the_backend_refuses_a_command_on_a_session_with_no_display_without_asking_the_machine_anything() {
    let _one = serial().await;
    let manager = Script::new(|_, _| (0, String::new()));
    let Err(ComputerError::Failed { code, message }) = run_on(manager.clone(), env(&[("XDG_SESSION_TYPE", "x11")]), json!({"kind": "windows"})).await else {
        panic!("the call is refused")
    };
    assert_eq!(code, "computer_capability_unavailable");
    assert!(message.contains(&format!("- {DISPLAY_HINT} [windows]")), "{message}");
    assert!(manager.calls().is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_backend_probes_the_window_tool_of_the_compositor_and_refuses_when_it_is_missing() {
    let _one = serial().await;
    let manager = Script::new(|_, _| (1, String::new()));
    let Err(ComputerError::Failed { code, message }) = run_on(manager.clone(), sway(), json!({"kind": "windows"})).await else { panic!("the call is refused") };
    assert_eq!(code, "computer_capability_unavailable");
    assert!(message.contains("install sway [windows]"), "{message}");
    assert_eq!(manager.calls().first(), Some(&call(&[SH, "-c", COMMAND_V, "sh", "swaymsg"])), "the first thing asked is the window tool");
}
