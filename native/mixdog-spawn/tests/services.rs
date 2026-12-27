//! The `process`, `terminal` and `system` domain services over real processes, a mock scoped-feed
//! factory and a mock section publisher.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::call::Reply;
use mixdog_core_api::domain::process::ProcessEvent;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::mock::MockLimits;
use mixdog_core_api::mock::MockScopedFeeds;
use mixdog_core_api::mock::MockStatePublisher;
use mixdog_core_api::service::DomainService;
use mixdog_core_api::state::SectionChange;
use mixdog_core_api::state::StatePublisher;
use mixdog_protocol::Origin;
use mixdog_protocol::ProcessHandle;
use mixdog_protocol::SectionName;
use mixdog_spawn::LocalProcessManager;
use mixdog_spawn::service::ProcessFeeds;
use mixdog_spawn::service::ProcessService;
use mixdog_spawn::service::TerminalService;
use mixdog_spawn::service::TerminalServiceConfig;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

fn request(method: &'static str, mut params: Value, connection: u64) -> CoreRequest {
    // Mutating methods carry an op id in their params; the other methods ignore it.
    if let Some(map) = params.as_object_mut().filter(|m| !m.is_empty()) {
        map.entry("opId").or_insert_with(|| json!(format!("op-{method}")));
    }
    CoreRequest { method: Method(method), params, op: None, ctx: CallContext::connection(ConnectionId(connection), Origin::Local, CancellationToken::new()) }
}

fn scoped() -> Arc<MockScopedFeeds> {
    Arc::new(MockScopedFeeds::new(MockLimits::default()))
}

/// How long a wait for an event of the product may take before it is a failure that names what was awaited.
const EVENT_DEADLINE: Duration = Duration::from_secs(60);

type Published = Vec<(SectionName, Option<String>, SectionChange)>;

/// The section publisher the terminal tests read: every publication wakes the waiters, so a test
/// waits for the publication its assertion reads, never for a count of ticks.
#[derive(Default)]
struct SectionLog {
    inner: MockStatePublisher,
    pushed: tokio::sync::Notify,
    /// A test's hold on the next activity publication: the publisher announces it has the publication in hand and does not publish it
    /// until the gate opens (the section worker is blocked meanwhile, as a slow publisher would block it).
    hold: std::sync::Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
}

impl SectionLog {
    /// Holds the next activity publication. Returns the receiver that says the publication is in hand and the sender that opens the gate.
    fn hold_next_activity(&self) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (open_tx, open_rx) = std::sync::mpsc::channel();
        *self.hold.lock().unwrap() = Some((held_tx, open_rx));
        (held_rx, open_tx)
    }

    fn published(&self) -> Published {
        self.inner.published()
    }

    /// Returns once `ready` holds for what has been published. The deadline only turns a missing
    /// publication into a failure that names it.
    async fn wait_for(&self, what: &str, ready: impl Fn(&Published) -> bool) {
        let waited = tokio::time::timeout(EVENT_DEADLINE, async {
            loop {
                let pushed = self.pushed.notified();
                tokio::pin!(pushed);
                // Registered before the check, so a publication between check and await still wakes it.
                pushed.as_mut().enable();
                if ready(&self.published()) {
                    return;
                }
                pushed.await;
            }
        })
        .await;
        assert!(waited.is_ok(), "never published: {what}");
    }
}

impl StatePublisher for SectionLog {
    fn publish(&self, section: SectionName, key: Option<String>, change: SectionChange) {
        if section == SectionName::TerminalActivity {
            let hold = self.hold.lock().unwrap().take();
            if let Some((held, open)) = hold {
                held.send(()).expect("the test waits for the held publication");
                open.recv_timeout(EVENT_DEADLINE).expect("the test never opened the gate on the held activity publication");
            }
        }
        self.inner.publish(section, key, change);
        self.pushed.notify_waiters();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn process_spawn_streams_on_a_feed_and_kill_ends_it() {
    let manager = manager();
    let feeds = ProcessFeeds::new(manager.clone(), scoped());
    let service = ProcessService::new(manager.clone(), feeds);
    let name = handle("svc-spawn");
    let long = if cfg!(windows) { json!(["ping", "-n", "60", "127.0.0.1"]) } else { json!(["sleep", "60"]) };
    let params = json!({
        "processHandle": name,
        "argv": long,
        "cwd": temp_dir().as_path().to_string_lossy(),
        "owner": { "kind": "internal" },
    });
    let Reply::Subscribe(sub) = service.call(request("process/spawn", params, 1)).await.unwrap() else {
        panic!("process/spawn answers with a subscription");
    };
    assert_eq!(sub.feed.feed_id().to_string(), format!("process:{name}"));
    let pid = sub.result["pid"].as_u64().expect("the reply carries the pid") as u32;
    assert!(pid_alive(pid));

    // A second spawn under the live handle is refused, not a second process.
    let again = json!({ "processHandle": name, "argv": ["x"], "cwd": temp_dir().as_path().to_string_lossy(), "owner": "internal" });
    assert!(service.call(request("process/spawn", again, 1)).await.is_err());

    // The process's end is its exit event, which the manager publishes once it has reaped the process.
    let mut events = manager.subscribe(&ProcessHandle::from(name.as_str()), None).expect("the running process has events");
    service.call(request("process/kill", json!({ "processHandle": name }), 1)).await.unwrap();
    tokio::time::timeout(EVENT_DEADLINE, async {
        while let Some(event) = events.next().await {
            if matches!(event, ProcessEvent::Exited { .. }) {
                return;
            }
        }
        panic!("the killed process's events ended without its exit");
    })
    .await
    .unwrap_or_else(|_| panic!("the killed process did not exit within {EVENT_DEADLINE:?}"));
    assert!(!pid_alive(pid), "the process reported its exit but is alive");
    // A malformed request is a typed error, never a panic.
    assert!(service.call(request("process/spawn", json!({}), 1)).await.is_err());
    assert!(service.call(request("process/nope", json!({}), 1)).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn process_stdin_input_and_pty_resize_reach_the_process() {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    let manager = manager();
    let feeds = ProcessFeeds::new(manager.clone(), scoped());
    let service = ProcessService::new(manager.clone(), feeds);
    let cwd = temp_dir().as_path().to_string_lossy().into_owned();

    // `sort` reads stdin to its end: one chunk by `process/input`, one by `process/writeStdin`
    // that also closes stdin; the sorted result proves both arrived.
    let sorter = handle("svc-stdin");
    let params = json!({ "processHandle": sorter, "argv": ["sort"], "cwd": cwd, "owner": "internal" });
    service.call(request("process/spawn", params, 1)).await.unwrap();
    service.notify(Method("process/input"), json!({ "processHandle": sorter, "bytesB64": STANDARD.encode("b\r\n") }), ConnectionId(1));
    let write = json!({ "processHandle": sorter, "bytesB64": STANDARD.encode("a\r\n"), "closeStdin": true });
    service.call(request("process/writeStdin", write, 1)).await.unwrap();
    let (output, _) = collect(&manager, &sorter).await;
    let lines: Vec<String> = text(&output).lines().map(str::to_owned).collect();
    assert_eq!(lines, ["a", "b"]);
    // A pipe has no size to change.
    let resize = json!({ "processHandle": sorter, "cols": 90, "rows": 30 });
    assert!(service.call(request("process/resizePty", resize, 1)).await.is_err());

    // A PTY process takes the new size.
    let long = if cfg!(windows) { json!(["ping", "-n", "60", "127.0.0.1"]) } else { json!(["sleep", "60"]) };
    let tty = handle("svc-pty");
    let params = json!({ "processHandle": tty, "argv": long, "cwd": cwd, "owner": "internal", "pty": { "cols": 80, "rows": 24 } });
    service.call(request("process/spawn", params, 1)).await.unwrap();
    let resize = json!({ "processHandle": tty, "cols": 120, "rows": 40 });
    service.call(request("process/resizePty", resize, 1)).await.unwrap();
    service.call(request("process/kill", json!({ "processHandle": tty }), 1)).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn terminal_size_is_owned_by_the_claiming_connection_and_output_can_pause() {
    let manager = manager();
    let feeds = ProcessFeeds::new(manager.clone(), scoped());
    let publisher = Arc::new(SectionLog::default());
    let service = TerminalService::new(manager, feeds, publisher.clone(), TerminalServiceConfig::default());
    let cwd = temp_dir().as_path().to_string_lossy().into_owned();
    let Reply::Value(ensured) = service.call(request("terminal/ensure", json!({ "tabId": "term_own", "options": { "cwd": cwd } }), 1)).await.unwrap() else {
        panic!("terminal/ensure answers with a value");
    };
    let id = ensured["id"].as_str().unwrap().to_owned();
    // The sizes of a tab's claims: the first claim of a tab (`own`, its size) and the claim released by a non-positive size.
    let (claimed, released) = (json!({ "cols": 90, "rows": 28, "own": true }), json!({ "cols": 0, "rows": 0, "own": false }));
    let attach = |connection: u64| {
        let service = Arc::clone(&service);
        let id = id.clone();
        async move {
            let Reply::Subscribe(sub) = service.call(request("terminal/attach", json!({ "tabId": id }), connection)).await.unwrap() else {
                panic!("terminal/attach answers with a subscription");
            };
            sub.result["sizeOwner"].clone()
        }
    };
    assert_eq!(attach(1).await, Value::Null, "nobody has claimed yet");

    // Focus is not a claim.
    service.call(request("terminal/focus", json!({ "tabId": id, "focused": true }), 1)).await.unwrap();
    assert_eq!(attach(1).await, Value::Null);

    // A claim (Node's `phoneOwner`) owns; it is told `own`, every other connection is not. The reply
    // names the connection (`client`) so a phone can tell its own claim in the tabs section.
    service.notify(Method("terminal/resize"), json!({ "tabId": id, "cols": claimed["cols"], "rows": claimed["rows"], "claim": true }), ConnectionId(1));
    let mine = attach(1).await;
    assert_eq!((mine["own"].clone(), mine["cols"].clone(), mine["rows"].clone()), (claimed["own"].clone(), claimed["cols"].clone(), claimed["rows"].clone()));
    assert_eq!(attach(2).await["own"], json!(false));
    let client_of = |connection: u64| {
        let service = Arc::clone(&service);
        let id = id.clone();
        async move {
            let Reply::Subscribe(sub) = service.call(request("terminal/attach", json!({ "tabId": id }), connection)).await.unwrap() else {
                panic!("terminal/attach answers with a subscription");
            };
            sub.result["client"].as_str().map(str::to_owned)
        }
    };
    let (first, second) = (client_of(1).await, client_of(2).await);
    assert!(first.as_deref().is_some_and(|c| !c.is_empty()) && first != second, "each connection is named: {first:?} / {second:?}");
    assert_eq!(ensured["client"].as_str().map(str::to_owned), first, "ensure names the asking connection as attach does");
    // The tab list section carries the owner by that name: the phone's `termSizeOwner` events are its changes.
    let owner_in_section = || -> Option<(String, u64, u64)> {
        let (_, _, change) = publisher.published().into_iter().rev().find(|(s, _, _)| *s == SectionName::TerminalTabs)?;
        let SectionChange::Set(bytes) = change else { return None };
        let tabs: Value = serde_json::from_slice(&bytes).ok()?;
        let owner = tabs.as_array()?.iter().find(|tab| tab["id"] == json!(id))?["sizeOwner"].clone();
        Some((owner["owner"].as_str()?.to_owned(), owner["cols"].as_u64()?, owner["rows"].as_u64()?))
    };
    publisher.wait_for("the owner in the tab list section", |_| owner_in_section().is_some()).await;
    assert_eq!(owner_in_section(), first.clone().map(|c| (c, claimed["cols"].as_u64().unwrap(), claimed["rows"].as_u64().unwrap())));

    // A resize that is not a claim is ignored while one stands.
    service.notify(Method("terminal/resize"), json!({ "tabId": id, "cols": 70, "rows": 20 }), ConnectionId(2));
    assert_eq!(attach(1).await["cols"], claimed["cols"]);

    // The owner's connection closing releases nothing: its lease does.
    service.connection_closed(ConnectionId(1));
    assert_eq!(attach(2).await["cols"], claimed["cols"]);
    service.notify(Method("terminal/resize"), json!({ "tabId": id, "cols": released["cols"], "rows": released["rows"], "claim": true }), ConnectionId(1));
    assert_eq!(attach(2).await, Value::Null);
    service.call(request("terminal/dispose", json!({ "tabId": id }), 2)).await.unwrap();
}

/// A terminal service whose shells get the marker integration: bash and zsh need a directory for their startup files (the core
/// gives it one, `compose_flip.rs`); without it only PowerShell would report activity.
fn integrated_service(manager: LocalProcessManager, feeds: Arc<ProcessFeeds>, publisher: Arc<SectionLog>, name: &str) -> Arc<TerminalService> {
    let config = TerminalServiceConfig { shell_integration_dir: Some(scratch_dir(&format!("{name}-integration"))) };
    TerminalService::new(manager, feeds, publisher, config)
}

/// A shell with the marker integration (only such a shell reports activity); the test picks one itself, so it does not depend on which
/// shell the machine defaults to.
async fn integrated_profile(service: &TerminalService) -> String {
    let Reply::Value(profiles) = service.call(request("terminal/profiles", json!({}), 1)).await.unwrap() else {
        panic!("terminal/profiles answers with a value");
    };
    let mut listed = Vec::new();
    for profile in profiles.as_array().unwrap() {
        let id = profile["id"].as_str().unwrap().to_owned();
        let spawn = service.tabs().resolve_profile(&id).await.expect("a listed profile resolves");
        listed.push((id, spawn));
    }
    listed.into_iter().find(|(_, spawn)| reports_activity(spawn)).expect("this machine has a shell with terminal integration (PowerShell, bash, zsh or cmd)").0
}

/// One poll of a future, on the spot: what the future does before its first wait has been done when this returns.
async fn poll_once<F: std::future::Future + Unpin>(future: &mut F) -> std::task::Poll<F::Output> {
    std::future::poll_fn(|cx| std::task::Poll::Ready(std::pin::Pin::new(&mut *future).poll(cx))).await
}

/// Node forwards a disposed tab's end (`state: null`) before it answers the dispose (terminal-manager.ts:541, remote-relay-push-lanes.ts:150,
/// remote-methods.ts:1284), so a phone has the activity event ahead of the reply. The publication of the tab's end is held at the
/// publisher: the dispose's first poll runs everything it does before its first wait, so it is pending exactly when the reply waits
/// for the held publication, and it is ready (the reply sent with the event still held) when it does not.
#[tokio::test(flavor = "multi_thread")]
async fn a_dispose_is_answered_after_the_activity_it_ended_is_published() {
    let manager = manager();
    let feeds = ProcessFeeds::new(manager.clone(), scoped());
    let publisher = Arc::new(SectionLog::default());
    let service = integrated_service(manager, feeds, publisher.clone(), "dispose-published");
    let cwd = temp_dir().as_path().to_string_lossy().into_owned();
    let integrated = integrated_profile(&service).await;
    service.call(request("terminal/ensure", json!({ "tabId": "term_end", "options": { "cwd": cwd, "profile": integrated } }), 1)).await.unwrap();
    let keys = || -> Vec<String> {
        publisher
            .published()
            .iter()
            .rev()
            .find_map(|(s, _, change)| match (s, change) {
                (SectionName::TerminalActivity, SectionChange::Set(bytes)) => {
                    Some(serde_json::from_slice::<Value>(bytes).unwrap().as_object().unwrap().keys().cloned().collect())
                }
                _ => None,
            })
            .unwrap_or_default()
    };
    publisher.wait_for("the tab has a known activity", |_| keys() == ["term_end"]).await;
    let (held, open) = publisher.hold_next_activity();
    let mut reply = Box::pin(service.call(request("terminal/dispose", json!({ "tabId": "term_end" }), 1)));
    assert!(poll_once(&mut reply).await.is_pending(), "the dispose was answered while the tab's end was still held back from the phone");
    held.recv_timeout(EVENT_DEADLINE).expect("the tab's end never reached the publisher");
    assert!(poll_once(&mut reply).await.is_pending(), "the dispose was answered while the tab's end was still held back from the phone");
    assert_eq!(keys(), ["term_end"], "the tab's end is held, so the phone still sees the tab");
    open.send(()).unwrap();
    tokio::time::timeout(EVENT_DEADLINE, reply).await.expect("the dispose was never answered after the tab's end was published").unwrap();
    assert!(keys().is_empty(), "the tab's end was not published before the reply: {:?}", keys());
}
/// No process of a disposed tab's tree is left after the grace, counted by ownership: the tab's own containment (its job, or its process
/// group) is empty. The shell runs a child that would outlive it; the disposal closes the terminal, and once the shell has ended (or the
/// grace has passed) the captured process's tree is ended with everything in it.
#[tokio::test(flavor = "multi_thread")]
async fn a_disposed_tabs_tree_is_empty_after_the_grace() {
    let manager = manager();
    let feeds = ProcessFeeds::new(manager.clone(), scoped());
    let publisher = Arc::new(SectionLog::default());
    let service = TerminalService::new(manager.clone(), feeds, publisher, TerminalServiceConfig::default());
    let cwd = temp_dir().as_path().to_string_lossy().into_owned();
    service.call(request("terminal/ensure", json!({ "tabId": "term_tree", "options": { "cwd": cwd } }), 1)).await.unwrap();
    let handle = ProcessHandle::from("term_tree");
    let mut events = manager.subscribe(&handle, Some(0)).unwrap();
    let child = if cfg!(windows) { "ping -n 120 127.0.0.1\r" } else { "sleep 120\r" };
    manager.write_input(&handle, child.as_bytes().to_vec()).unwrap();
    // The child is running once the shell has echoed its command line and (on Windows) ping has written its first line, which names the
    // address again (the line's wording is the system's language).
    let (started, times) = if cfg!(windows) { ("127.0.0.1", 2) } else { ("sleep 120", 1) };
    let mut seen = String::new();
    tokio::time::timeout(WAIT, async {
        while seen.matches(started).count() < times {
            match events.next().await {
                Some(ProcessEvent::Output { bytes, .. }) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                other => panic!("the shell ended before its child ran: {other:?}"),
            }
        }
    })
    .await
    .expect("the child started within the deadline");
    service.call(request("terminal/dispose", json!({ "tabId": "term_tree" }), 1)).await.unwrap();
    let survivors = mixdog_spawn::survivors::ProcessSurvivors::new(manager.clone());
    // The grace is 5 s; the deadline is past it.
    assert!(tokio::time::timeout(WAIT, survivors.wait_gone(&handle, &CancellationToken::new())).await.expect("within the deadline"), "the tab's tree emptied");
    assert!(survivors.survivors(&handle).is_none(), "nothing of the tab's tree is left");
}

/// A core that stops ends its terminals but lists none of them as closed: a device would drop the tabs it reopens on the next core.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopping_core_lists_no_terminal_as_closed() {
    let manager = manager();
    let feeds = ProcessFeeds::new(manager.clone(), scoped());
    let publisher = Arc::new(SectionLog::default());
    let service = TerminalService::new(manager, feeds, publisher.clone(), TerminalServiceConfig::default());
    let cwd = temp_dir().as_path().to_string_lossy().into_owned();
    service.call(request("terminal/ensure", json!({ "tabId": "term_stop", "options": { "cwd": cwd } }), 1)).await.unwrap();
    let last_list = |log: &Published| -> Vec<Value> {
        log.iter()
            .rev()
            .find_map(|(section, _, change)| match (section, change) {
                (SectionName::TerminalTabs, SectionChange::Set(bytes)) => serde_json::from_slice(bytes).ok(),
                _ => None,
            })
            .unwrap_or_default()
    };
    publisher.wait_for("the tab", |log| last_list(log).len() == 1).await;
    service.tabs().dispose_all();
    // Answered once every change before it is published.
    service.call(request("terminal/dispose", json!({ "tabId": "term_stop" }), 1)).await.unwrap();
    assert_eq!(last_list(&publisher.published()).len(), 1);
}

/// The text of the output frames a tap has seen, in order.
fn output_text(frames: &[Value]) -> String {
    use base64::Engine;
    frames
        .iter()
        .filter(|frame| frame["method"] == "process/outputDelta")
        .map(|frame| {
            let bytes = base64::engine::general_purpose::STANDARD.decode(frame["params"]["bytesB64"].as_str().expect("output carries bytes")).unwrap();
            String::from_utf8_lossy(&bytes).into_owned()
        })
        .collect()
}

/// A phone reading the terminal lane gets the first output of a tab another connection opens (Node's relay lane pushed every tab's output
/// to every phone reading the lane: remote-relay-push-lanes.ts:85-100). The phone subscribed
/// before the tab existed and does nothing about the tab; the desktop (connection 1) opens it and types into it.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_reading_the_lane_gets_the_first_output_of_a_tab_another_connection_opens() {
    use mixdog_core_api::ids::FeedId;
    use mixdog_core_api::mock::FeedTap;

    let manager = manager();
    let made = scoped();
    let feeds = ProcessFeeds::new(manager.clone(), made.clone());
    let service = TerminalService::new(manager, feeds, Arc::new(SectionLog::default()), TerminalServiceConfig::default());
    let phone = FeedTap::attach_as(&made.find(&FeedId::from("process:relay")).expect("the terminal lane exists"), 2);
    let cwd = temp_dir().as_path().to_string_lossy().into_owned();
    let tab = "term_first";
    let ensure = request("terminal/ensure", json!({ "tabId": tab, "options": { "cwd": cwd } }), 1);
    let after = ensure.ctx.after_answer.clone();
    service.call(ensure).await.unwrap();
    let raw = FeedTap::attach(&made.find(&FeedId::from(format!("process:{tab}"))).expect("the raw feed exists"));
    after.release();
    let taken =
        tokio::time::timeout(EVENT_DEADLINE, raw.notifications_until(|frames| !output_text(frames).is_empty())).await.expect("the shell wrote no output");
    let first = output_text(&taken);
    let mark = "mixdog_first_output_mark";
    let _ = service.notify(Method("terminal/input"), json!({ "tabId": tab, "data": format!("echo {mark}\r") }), ConnectionId(1));
    let got = tokio::time::timeout(EVENT_DEADLINE, phone.notifications_until(|frames| output_text(frames).contains(mark)))
        .await
        .expect("the phone never got the echoed mark");
    let named = got.iter().filter(|frame| frame["method"] == "process/outputDelta").all(|frame| frame["params"]["processHandle"] == json!(tab));
    assert!(named, "every output frame names its tab: {got:?}");
    let text = output_text(&got);
    assert!(text.starts_with(&first), "the phone's output does not start with the shell's first output {first:?}: {text:?}");
    service.tabs().dispose_all();
}

#[tokio::test(flavor = "multi_thread")]
async fn terminal_ensure_names_a_fresh_tab_and_attach_answers_replay_or_not_running() {
    let manager = manager();
    let feeds = ProcessFeeds::new(manager.clone(), scoped());
    let publisher = Arc::new(SectionLog::default());
    let service = TerminalService::new(manager, feeds, publisher.clone(), TerminalServiceConfig::default());
    let cwd = temp_dir().as_path().to_string_lossy().into_owned();
    // No tab id: the core spawns a new terminal and answers the id it generated.
    let ensure = |connection: u64| request("terminal/ensure", json!({ "options": { "cwd": cwd } }), connection);
    let Reply::Value(first) = service.call(ensure(1)).await.unwrap() else {
        panic!("terminal/ensure answers with a value");
    };
    let Reply::Value(second) = service.call(ensure(1)).await.unwrap() else {
        panic!("terminal/ensure answers with a value");
    };
    let (first, second) = (first["id"].as_str().unwrap().to_owned(), second["id"].as_str().unwrap().to_owned());
    assert_ne!(first, second, "each ensure without an id is a new terminal");

    // attach to a running tab answers Node's `{id, replay, sizeOwner}`.
    let Reply::Subscribe(sub) = service.call(request("terminal/attach", json!({ "tabId": first }), 1)).await.unwrap() else {
        panic!("terminal/attach answers with a subscription");
    };
    assert_eq!(sub.result["id"], json!(first));
    assert!(sub.result["replay"].is_string());

    // The claim stays after the view leaves the tab (`focused: false`).
    service.notify(Method("terminal/resize"), json!({ "tabId": first, "cols": 90, "rows": 25, "claim": true }), ConnectionId(1));
    // Node answers a focus with null, and an attach of an id that is not running with null (`termFocus`, `termAttach`).
    let Reply::Value(focused) = service.call(request("terminal/focus", json!({ "tabId": first, "focused": false }), 1)).await.unwrap() else {
        panic!("terminal/focus answers with a value");
    };
    assert_eq!(focused, json!({}));
    assert_eq!(service.tabs().size_owner(&first).map(|o| o.owner), Some("1".to_owned()));

    // A tab that is not running is Node's `null`, and nothing is spawned.
    let Reply::Value(none) = service.call(request("terminal/attach", json!({ "tabId": "term_never" }), 1)).await.unwrap() else {
        panic!("an unknown tab answers with a value");
    };
    assert_eq!(none, Value::Null, "the answer for an id that is not running");
    service.tabs().dispose_all();
}

/// A phone tells the terminals of one tab id apart by the `terminal` the core names them with: the ensure and attach answers, the tab's
/// row of the tab list and its exit on the terminal lane name the same one. A later terminal of the id (here after a dispose) has a later
/// incarnation of the same core, and another run of the tab layer (a restarted core) names its terminals with another core.
#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_is_named_alike_by_its_answers_its_row_and_its_exit_and_apart_from_the_ids_next_one_and_another_cores() {
    use mixdog_core_api::ids::FeedId;
    use mixdog_core_api::mock::FeedTap;

    let manager = manager();
    let made = scoped();
    let feeds = ProcessFeeds::new(manager.clone(), made.clone());
    let publisher = Arc::new(SectionLog::default());
    let service = TerminalService::new(manager.clone(), feeds, publisher.clone(), TerminalServiceConfig::default());
    let phone = FeedTap::attach_as(&made.find(&FeedId::from("process:relay")).expect("the terminal lane exists"), 2);
    let tab = "term_named";
    let cwd = temp_dir().as_path().to_string_lossy().into_owned();
    let ensure = || request("terminal/ensure", json!({ "tabId": tab, "options": { "cwd": cwd } }), 1);
    let listed = || -> Option<Value> {
        let (_, _, change) = publisher.published().into_iter().rev().find(|(s, _, _)| *s == SectionName::TerminalTabs)?;
        let SectionChange::Set(bytes) = change else { return None };
        let tabs: Value = serde_json::from_slice(&bytes).ok()?;
        Some(tabs.as_array()?.iter().find(|row| row["id"] == tab)?["terminal"].clone())
    };

    let Reply::Value(ensured) = service.call(ensure()).await.unwrap() else {
        panic!("terminal/ensure answers with a value");
    };
    let first = ensured["terminal"].clone();
    assert!(first["core"].as_str().is_some_and(|core| !core.is_empty()) && first["incarnation"].is_u64(), "an ensure names its terminal: {first}");
    publisher.wait_for("the tab listed with the terminal its ensure named", |_| listed().as_ref() == Some(&first)).await;
    let Reply::Subscribe(sub) = service.call(request("terminal/attach", json!({ "tabId": tab }), 2)).await.unwrap() else {
        panic!("terminal/attach answers with a subscription");
    };
    assert_eq!(sub.result["terminal"], first, "an attach names the terminal it attached");

    service.call(request("terminal/dispose", json!({ "tabId": tab }), 1)).await.unwrap();
    let frames = tokio::time::timeout(
        EVENT_DEADLINE,
        phone.notifications_until(|frames| frames.iter().any(|frame| frame["method"] == "process/exited" && frame["params"]["processHandle"] == tab)),
    )
    .await
    .expect("the terminal lane never carried the disposed terminal's exit");
    let exit = frames.iter().find(|frame| frame["method"] == "process/exited").expect("the exit");
    assert_eq!(exit["params"]["terminal"], first, "the exit names the terminal that ended");

    let Reply::Value(ensured) = service.call(ensure()).await.unwrap() else {
        panic!("terminal/ensure answers with a value");
    };
    let second = ensured["terminal"].clone();
    assert_eq!(second["core"], first["core"], "one run names its terminals with one core");
    assert!(second["incarnation"].as_u64() > first["incarnation"].as_u64(), "the id's next terminal is a later one: {first}, then {second}");
    publisher.wait_for("the id's next terminal listed", |_| listed().as_ref() == Some(&second)).await;
    service.tabs().dispose_all();

    let feeds = ProcessFeeds::new(manager.clone(), scoped());
    let restarted = TerminalService::new(manager, feeds, Arc::new(SectionLog::default()), TerminalServiceConfig::default());
    let Reply::Value(ensured) = restarted.call(ensure()).await.unwrap() else {
        panic!("terminal/ensure answers with a value");
    };
    assert_ne!(ensured["terminal"]["core"], first["core"], "another run names its terminals with another core");
    restarted.tabs().dispose_all();
}

#[tokio::test(flavor = "multi_thread")]
async fn terminal_service_ensures_publishes_tabs_and_disposes() {
    let manager = manager();
    let made = scoped();
    let feeds = ProcessFeeds::new(manager.clone(), made.clone());
    let publisher = Arc::new(SectionLog::default());
    let service = TerminalService::new(manager, feeds, publisher.clone(), TerminalServiceConfig::default());
    let holding = |method: &'static str, params: Value| {
        let asked = request(method, params, 1);
        let after = asked.ctx.after_answer.clone();
        (asked, after)
    };
    // The ensure's hold on the new tab's feed (the shell's first output waits behind the answer) and the dispose's (the killed shell's
    // last output and exit line) stand when the call returns, and end once the server has queued the answer.
    let held_until_released = |method: &str, after: mixdog_core_api::call::AfterAnswer| {
        assert_eq!(format!("{after:?}"), "AfterAnswer(1)", "{method}: the feed hold outlives the call until the answer is queued");
        after.release();
        assert_eq!(format!("{after:?}"), "AfterAnswer(0)", "{method}");
    };

    let Reply::Value(profiles) = service.call(request("terminal/profiles", json!({}), 1)).await.unwrap() else {
        panic!("terminal/profiles answers with a value");
    };
    let defaults: Vec<&Value> = profiles.as_array().unwrap().iter().filter(|p| p["default"] == json!(true)).collect();
    assert_eq!(defaults.len(), 1);

    let ensure = json!({ "tabId": "term_svc", "options": { "cwd": temp_dir().as_path().to_string_lossy() } });
    let (ensuring, after_ensure) = holding("terminal/ensure", ensure);
    let Reply::Value(ensured) = service.call(ensuring).await.unwrap() else {
        panic!("terminal/ensure answers with a value");
    };
    held_until_released("terminal/ensure", after_ensure);
    let id = ensured["id"].as_str().unwrap().to_owned();
    assert_eq!(id, "term_svc", "an ensure answers with the id it was given");
    // An ensure that names no profile spawns the shell `terminal/profiles` marks as the default.
    let shells: Vec<String> = service.tabs().list_tabs().into_iter().map(|tab| tab.shell).collect();
    assert_eq!(shells, [defaults[0]["id"].as_str().unwrap()]);
    // The terminal lane (every phone reading it) and the tab's raw feed, live from the ensure without an attach.
    let ids: Vec<String> = made.ids().iter().map(ToString::to_string).collect();
    assert_eq!(ids, ["process:relay", "process:term_svc"], "the ids, in the mock's sorted order");

    let Reply::Subscribe(sub) = service.call(request("terminal/attach", json!({ "tabId": id }), 1)).await.unwrap() else {
        panic!("terminal/attach answers with a subscription");
    };
    assert_eq!(sub.feed.feed_id().to_string(), format!("process:{id}"));
    publisher.wait_for("the tab list section", |sections| sections.iter().any(|(s, _, _)| *s == SectionName::TerminalTabs)).await;

    let (disposing, after_dispose) = holding("terminal/dispose", json!({ "tabId": id }));
    service.call(disposing).await.unwrap();
    held_until_released("terminal/dispose", after_dispose);
    // A tab that is not running is Node's `null` (termAttach), not an error.
    let Reply::Value(gone) = service.call(request("terminal/attach", json!({ "tabId": id }), 1)).await.unwrap() else {
        panic!("a disposed tab answers with a value");
    };
    assert_eq!(gone, Value::Null);
}
