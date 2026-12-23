//! Pool behaviour against scripted workers and browsers (`src/bin/ext_fake_worker.rs`, `src/bin/ext_fake_browser.rs`).
//! Waits are on facts (a frame, a status change); the only timeouts are test watchdogs.

#![allow(clippy::disallowed_methods, reason = "a test driver: it reads and removes the pid file its scripted worker wrote")]

use std::future::Future;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::common::EventSource;
use mixdog_core_api::domain::conformance::check_ext_pool;
use mixdog_core_api::domain::ext::BrowserEndpoint;
use mixdog_core_api::domain::ext::ExtCall;
use mixdog_core_api::domain::ext::ExtError;
use mixdog_core_api::domain::ext::ExtExit;
use mixdog_core_api::domain::ext::ExtFrame;
use mixdog_core_api::domain::ext::ExtPool;
use mixdog_core_api::domain::ext::ExtWorkerId;
use mixdog_core_api::domain::ext::ExtWorkerState;
use mixdog_exthost::ExtHostConfig;
use mixdog_exthost::ExtHostPool;
use mixdog_exthost::RenderBrowserConfig;
use mixdog_exthost::worker_count;
use mixdog_protocol::ThreadId;
use serde_json::Value;
use serde_json::json;

type Stream = Box<dyn EventSource<ExtFrame>>;

fn call(thread: &str, method: &str, params: Value) -> ExtCall {
    ExtCall { thread: ThreadId::from(thread), method: method.into(), params, paths: Vec::new() }
}

async fn within<T>(fut: impl Future<Output = T>) -> T {
    fut.await
}

/// Everything a call produces: its chunk bytes and its outcome.
async fn finish(stream: &mut Stream) -> (Vec<u8>, Result<Value, ExtError>) {
    let mut bytes = Vec::new();
    loop {
        match within(stream.next()).await.expect("stream ended without Done") {
            ExtFrame::Chunk(chunk) => bytes.extend(chunk),
            ExtFrame::Done(outcome) => {
                assert!(stream.next().await.is_none(), "nothing follows Done");
                return (bytes, outcome);
            }
        }
    }
}

async fn run(pool: &ExtHostPool, call: ExtCall) -> Value {
    let mut stream = pool.call(call).expect("accepted");
    finish(&mut stream).await.1.expect("call succeeds")
}

fn busy(status: &[mixdog_core_api::domain::ext::ExtWorkerStatus]) -> usize {
    status.iter().filter(|s| matches!(s.state, ExtWorkerState::Busy { .. })).count()
}

/// Whether `pid` is a live process. One that has died, or can no longer run (SIGKILL pending), counts as gone while it is
/// still unreaped: a helper is the worker's child, not the pool's, so once its worker is reaped init reaps it, on init's schedule.
async fn alive(pid: u32) -> bool {
    process_exists(pid)
}

#[cfg(target_os = "linux")]
fn process_exists(pid: u32) -> bool {
    const PF_EXITING: u64 = 0x4;
    const SIGKILL_BIT: u64 = 1 << (libc::SIGKILL - 1);
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    // `pid (comm) state ppid pgrp session tty_nr tpgid flags ...`; `comm` may hold spaces and parentheses.
    let mut fields = stat[stat.rfind(')').expect("stat has a comm") + 1..].split_whitespace();
    let state = fields.next().expect("stat has a state");
    let flags: u64 = fields.nth(5).expect("stat has flags").parse().expect("flags are a number");
    if matches!(state, "Z" | "X" | "x") || flags & PF_EXITING != 0 {
        return false;
    }
    let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) else {
        return false;
    };
    !status
        .lines()
        .filter_map(|line| line.strip_prefix("SigPnd:").or_else(|| line.strip_prefix("ShdPnd:")))
        .any(|mask| u64::from_str_radix(mask.trim(), 16).expect("a hex signal mask") & SIGKILL_BIT != 0)
}

#[cfg(target_os = "macos")]
fn process_exists(pid: u32) -> bool {
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: `proc_bsdinfo` is plain data of `size` bytes that `proc_pidinfo` fills; a zombie is reported too, with `SZOMB`.
    let (filled, info) = unsafe {
        let mut info: libc::proc_bsdinfo = std::mem::zeroed();
        (libc::proc_pidinfo(pid as libc::c_int, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size), info)
    };
    if filled != size {
        // A process of another user exists too.
        return std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
    }
    info.pbi_status != libc::SZOMB
}

#[cfg(windows)]
fn process_exists(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::GetExitCodeProcess;
    use windows_sys::Win32::System::Threading::OpenProcess;
    use windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;

    /// The exit code of a process that has not exited.
    const STILL_ACTIVE: u32 = 259;
    const ACCESS_DENIED: i32 = 5;

    // SAFETY: plain Win32 calls on a handle opened here and closed before returning.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            // A process this one may not open exists too.
            return std::io::Error::last_os_error().raw_os_error() == Some(ACCESS_DENIED);
        }
        let mut code = 0;
        let queried = GetExitCodeProcess(process, &mut code);
        CloseHandle(process);
        queried == 0 || code == STILL_ACTIVE
    }
}

#[test]
fn worker_count_follows_the_cores_and_the_setting() {
    assert_eq!(worker_count(None, 1), 1);
    assert_eq!(worker_count(None, 8), 2);
    assert_eq!(worker_count(None, 64), 4);
    assert_eq!(worker_count(Some(0), 8), 1);
    assert_eq!(worker_count(Some(99), 8), 8);
    assert_eq!(worker_count(Some(3), 8), 3);
}

/// The fake browser started in `mode` (`endpoint`, `silent` or `stderr-closed`), the last two recording their pid in `pid_file`.
fn fake_browser(mode: &str, pid_file: Option<&Path>) -> (PathBuf, Vec<std::ffi::OsString>) {
    let mut args = vec![mode.into()];
    args.extend(pid_file.map(|file| file.as_os_str().to_owned()));
    (mixdog_testkit::bin_exe!("ext_fake_browser").into(), args)
}
fn config(workers: usize, extra: &[&str]) -> ExtHostConfig {
    ExtHostConfig {
        program: mixdog_testkit::bin_exe!("ext_fake_worker").into(),
        args: extra.iter().map(Into::into).collect(),
        workers,
        pending_cap: 64,
        spawn_io: mixdog_rt::testing::tokens().spawn_io,
        render_browser: RenderBrowserConfig {
            command: Some(fake_browser("endpoint", None)),
            profile_root: std::env::temp_dir().join("mixdog-exthost-tests"),
            no_sandbox: false,
        },
    }
}
async fn until(pool: &ExtHostPool, what: &str, ready: impl Fn(&[mixdog_core_api::domain::ext::ExtWorkerStatus]) -> bool) {
    within(async {
        while !ready(&pool.status()) {
            mixdog_rt::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    let _ = what;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn satisfies_the_pool_contract() {
    let mut config = config(2, &[]);
    config.pending_cap = 4;
    let pool = ExtHostPool::new(config).unwrap();
    within(check_ext_pool(&pool, call("t", "echo", json!({"x": 1})), 4)).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn echoes_params_and_approved_paths() {
    let pool = ExtHostPool::new(config(1, &[])).unwrap();
    assert_eq!(run(&pool, call("t", "echo", json!({"a": [1, "two", null]}))).await, json!({"a": [1, "two", null]}));
    let dir = AbsPath::new(std::env::temp_dir()).unwrap();
    let mut with_paths = call("t", "approved", json!(null));
    with_paths.paths = vec![dir.clone()];
    assert_eq!(run(&pool, with_paths).await, json!([dir.as_path().to_string_lossy()]));
    let mut unknown = pool.call(call("t", "no-such-method", json!(null))).unwrap();
    let (_, outcome) = finish(&mut unknown).await;
    assert!(matches!(outcome, Err(ExtError::Failed { code, .. }) if code == "unknown_method"));
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_full_chunk_window_stalls_only_its_own_call() {
    let pool = ExtHostPool::new(config(2, &[])).unwrap();
    let size = 3 * 1024 * 1024;
    let mut big = pool.call(call("a", "chunks", json!({"bytes": size, "fill": 9}))).unwrap();
    // Another call completes while the big call's window is exhausted and unread.
    assert_eq!(run(&pool, call("b", "echo", json!(42))).await, json!(42));
    // Status is published after the dispatcher sees b finish.
    until(&pool, "b released", |s| busy(s) == 1).await;
    let (bytes, outcome) = finish(&mut big).await;
    assert_eq!(bytes.len(), size);
    assert!(bytes.iter().all(|b| *b == 9));
    assert_eq!(outcome.unwrap(), json!({"sent": size}));
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_thread_cannot_take_more_than_its_share_and_cancel_releases_the_worker() {
    // W = 2 gives a per-thread cap of 1.
    let pool = ExtHostPool::new(config(2, &[])).unwrap();
    let first = pool.call(call("a", "hold", json!(null))).unwrap();
    until(&pool, "first holds a worker", |s| busy(s) == 1).await;
    let mut second = pool.call(call("a", "echo", json!("second"))).unwrap();
    // Thread b is served meanwhile.
    assert_eq!(run(&pool, call("b", "echo", json!("b"))).await, json!("b"));
    assert!(mixdog_rt::time::timeout(Duration::from_millis(200), second.next()).await.is_err(), "a's second call waits behind its first");
    drop(first); // cancel: the worker answers, its slot frees
    let (_, outcome) = finish(&mut second).await;
    assert_eq!(outcome.unwrap(), json!("second"));
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_worker_stuck_in_sync_code_keeps_its_slot_until_stopped() {
    // Only the stop may end the worker here: the product's 5 s grace could end it first on a busy machine.
    let endless: mixdog_exthost::GraceWait = std::sync::Arc::new(|| Box::pin(std::future::pending::<()>()));
    let pool = ExtHostPool::with_grace(config(1, &[]), endless).unwrap();
    let spinning = pool.call(call("a", "spin", json!(null))).unwrap();
    until(&pool, "spin starts", |s| busy(s) == 1).await;
    let worker = pool.status()[0].id;
    drop(spinning); // the caller walks away; cancel is sent but the worker cannot see it
    let mut waiting = pool.call(call("b", "echo", json!("after"))).unwrap();
    assert!(
        mixdog_rt::time::timeout(Duration::from_millis(300), waiting.next()).await.is_err(),
        "the slot is held until the cancel's grace has passed (a_parser_that_ignores_the_cancel_is_ended_after_the_grace)"
    );
    assert_eq!(busy(&pool.status()), 1);
    pool.stop_worker(worker).unwrap();
    // A replacement worker serves the call that was waiting.
    assert_eq!(finish(&mut waiting).await.1.unwrap(), json!("after"));
    assert!(matches!(pool.stop_worker(ExtWorkerId(999)), Err(ExtError::UnknownWorker)));
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_parser_that_ignores_the_cancel_is_ended_after_the_grace() {
    let asked = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let (release, released) = tokio::sync::watch::channel(false);
    let grace: mixdog_exthost::GraceWait = {
        let asked = asked.clone();
        std::sync::Arc::new(move || {
            asked.add_permits(1);
            let mut released = released.clone();
            Box::pin(async move {
                let _ = released.wait_for(|r| *r).await;
            })
        })
    };
    let pool = ExtHostPool::with_grace(config(1, &[]), grace).unwrap();
    let pid_file = pid_file("ignores-cancel");
    let spinning = pool.call(call("a", "spinWithPid", json!({"pidFile": pid_file}))).unwrap();
    let parser = helper_pid(&pid_file).await;
    let _ = std::fs::remove_file(&pid_file);
    drop(spinning);
    let mut waiting = pool.call(call("b", "echo", json!("after"))).unwrap();
    // The pool has asked for the grace of the dropped call: the cancel is sent and the end of the grace is awaited.
    asked.acquire().await.expect("the pool asks for the grace").forget();
    assert!(alive(parser).await, "the parser is still running before its grace has ended");
    assert!(tokio::time::timeout(Duration::ZERO, waiting.next()).await.is_err(), "the slot is held until the grace has ended");
    release.send(true).unwrap();
    let (_, outcome) = finish(&mut waiting).await;
    assert_eq!(outcome.unwrap(), json!("after"), "a fresh worker serves the next call");
    assert!(!alive(parser).await, "the parser process is gone");
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopping_a_worker_ends_its_call_as_stopped() {
    let pool = ExtHostPool::new(config(2, &[])).unwrap();
    let mut spinning = pool.call(call("a", "spin", json!(null))).unwrap();
    until(&pool, "spin starts", |s| busy(s) == 1).await;
    let worker = pool.status()[0].id;
    // The other worker keeps serving while the first is stuck.
    assert_eq!(run(&pool, call("b", "echo", json!(7))).await, json!(7));
    pool.stop_worker(worker).unwrap();
    let (_, outcome) = finish(&mut spinning).await;
    assert!(matches!(outcome, Err(ExtError::HostExited { exit: ExtExit::Stopped })));
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_ends_only_its_own_call() {
    let pool = ExtHostPool::new(config(2, &[])).unwrap();
    let other = pool.call(call("b", "hold", json!(null))).unwrap();
    until(&pool, "hold starts", |s| busy(s) == 1).await;
    let mut crashing = pool.call(call("a", "crash", json!(null))).unwrap();
    let (_, outcome) = finish(&mut crashing).await;
    assert!(matches!(outcome, Err(ExtError::HostExited { exit: ExtExit::Code(3) })));
    assert_eq!(run(&pool, call("a", "echo", json!(1))).await, json!(1));
    drop(other);
}
/// Reads the helper pid a scripted worker recorded, and waits for that process to be gone: the
/// exit is observed before the group is killed, so it may need a moment to go.
async fn helper_is_gone(pid_file: &Path) {
    let helper: u32 = std::fs::read_to_string(pid_file).unwrap().parse().unwrap();
    let _ = std::fs::remove_file(pid_file);
    within(async {
        while alive(helper).await {
            mixdog_rt::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
}
/// Where a scripted process writes its pid; nothing is there yet, so a pid read from it is this run's.
fn pid_file(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("exthost-helper-{label}-{}.pid", std::process::id()));
    let _ = std::fs::remove_file(&path);
    path
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crashed_worker_takes_its_helper_processes_with_it() {
    let pool = ExtHostPool::new(config(1, &[])).unwrap();
    let pid_file = pid_file("crash");
    let mut crashing = pool.call(call("a", "crashWithHelper", json!({"pidFile": pid_file}))).unwrap();
    let (_, outcome) = finish(&mut crashing).await;
    assert!(matches!(outcome, Err(ExtError::HostExited { exit: ExtExit::Code(3) })), "{outcome:?}");
    helper_is_gone(&pid_file).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_worker_that_exits_normally_takes_its_lingering_helper_with_it() {
    let pool = ExtHostPool::new(config(1, &[])).unwrap();
    let pid_file = pid_file("normal");
    assert_eq!(run(&pool, call("a", "exitWithHelper", json!({"pidFile": pid_file}))).await, json!("answered"));
    // The worker exits on its own after answering; its slot goes and the helper goes with it.
    until(&pool, "worker exited", |s| s.is_empty()).await;
    helper_is_gone(&pid_file).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_chunk_beyond_the_window_terminates_the_worker() {
    let pool = ExtHostPool::new(config(1, &["overrun"])).unwrap();
    let mut greedy = pool.call(call("a", "chunks", json!({"bytes": 3 * 1024 * 1024}))).unwrap();
    assert_eq!(run(&pool, call("b", "echo", json!(42))).await, json!(42));
    let (_, outcome) = finish(&mut greedy).await;
    assert!(matches!(outcome, Err(ExtError::HostExited { .. })), "{outcome:?}");
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_thread_that_reports_state_stays_on_its_worker() {
    let pool = ExtHostPool::new(config(2, &[])).unwrap();
    let holder = pool.call(call("z", "hold", json!(null))).unwrap();
    until(&pool, "worker 0 busy", |s| busy(s) == 1).await;
    // Worker 0 is busy, so thread t lands on a second worker and pins itself there.
    let pid = run(&pool, call("t", "whoami", json!({"pin": true}))).await;
    drop(holder);
    until(&pool, "both idle", |s| s.len() == 2 && busy(s) == 0).await;
    for _ in 0..3 {
        // Worker 0 is idle and has the lower id, yet t keeps returning to its own worker.
        assert_eq!(run(&pool, call("t", "whoami", json!({"pin": true}))).await, pid);
    }
    assert_eq!(run(&pool, call("t", "whoami", json!({"pin": false}))).await, pid);
    assert_ne!(run(&pool, call("t", "whoami", json!({"pin": false}))).await, pid, "released: back to the lowest idle worker");
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workers_share_one_render_browser() {
    let pool = ExtHostPool::new(config(2, &[])).unwrap();
    let mut a = pool.call(call("a", "browser", json!(null))).unwrap();
    let mut b = pool.call(call("b", "browser", json!(null))).unwrap();
    let a = finish(&mut a).await.1.unwrap();
    let b = finish(&mut b).await.1.unwrap();
    let ws = a.as_str().unwrap();
    assert!(ws.starts_with("ws://127.0.0.1:9222/devtools/browser/fake-"), "{ws}");
    assert_eq!(a, b, "one browser, one endpoint");
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_missing_worker_program_answers_unavailable() {
    let mut config = config(1, &[]);
    config.program = "mixdog-no-such-worker".into();
    let pool = ExtHostPool::new(config).unwrap();
    let mut stream = pool.call(call("a", "echo", json!(1))).unwrap();
    let (_, outcome) = finish(&mut stream).await;
    assert!(matches!(outcome, Err(ExtError::Unavailable { .. })));
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn close_ends_every_worker() {
    let pool = ExtHostPool::new(config(2, &[])).unwrap();
    assert_eq!(run(&pool, call("a", "echo", json!(1))).await, json!(1));
    assert!(!pool.status().is_empty());
    within(pool.close()).await;
    assert!(pool.status().is_empty());
    // The event loop may still hold its receiver for an instant after `close` returns, so a call
    // is refused at once or its stream ends `Unavailable`; either way it is never served.
    match pool.call(call("a", "echo", json!(1))) {
        Err(error) => assert!(matches!(error, ExtError::Unavailable { .. })),
        Ok(mut stream) => assert!(matches!(finish(&mut stream).await.1, Err(ExtError::Unavailable { .. }))),
    }
}
/// `pid_file`'s helper pid, once the scripted worker has written it. The wait is on the wall clock and ends the test by name: a
/// script that never starts (a missing file, no runtime) would otherwise leave it waiting for ever.
async fn helper_pid(pid_file: &Path) -> u32 {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        if let Ok(text) = std::fs::read_to_string(pid_file)
            && let Ok(pid) = text.parse()
        {
            return pid;
        }
        assert!(std::time::Instant::now() < deadline, "{} was not written within 60 s: the scripted process did not start", pid_file.display());
        mixdog_rt::time::sleep(Duration::from_millis(10)).await;
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn close_with_busy_workers_leaves_no_process_behind() {
    let pool = ExtHostPool::new(config(2, &[])).unwrap();
    // The shared browser runs (its pid is in the fake's endpoint), then both workers go busy, each
    // with a helper that would outlive it.
    let ws = run(&pool, call("a", "browser", json!(null))).await;
    let browser: u32 = ws.as_str().unwrap().rsplit('-').next().unwrap().parse().unwrap();
    let files = [pid_file("close-a"), pid_file("close-b")];
    let mut busy_calls = Vec::new();
    for (thread, file) in ["a", "b"].into_iter().zip(&files) {
        busy_calls.push(pool.call(call(thread, "holdWithHelper", json!({"pidFile": file}))).unwrap());
    }
    let mut helpers = Vec::new();
    for file in &files {
        helpers.push(helper_pid(file).await);
        let _ = std::fs::remove_file(file);
    }
    until(&pool, "both workers busy", |s| busy(s) == 2).await;
    assert!(alive(browser).await);
    for helper in &helpers {
        assert!(alive(*helper).await);
    }

    within(pool.close()).await;

    // No waiting: `close` returns only after every owner has signalled and reaped.
    assert!(!alive(browser).await, "the render browser is gone");
    for helper in &helpers {
        assert!(!alive(*helper).await, "helper {helper} is gone");
    }
    assert!(pool.status().is_empty());
    // Each worker left on the close's `BYE` (its own exit 0, not the kill), its helper ended with its group all the same.
    for call in &mut busy_calls {
        let (_, outcome) = finish(call).await;
        assert!(matches!(outcome, Err(ExtError::HostExited { exit: ExtExit::Code(0) })), "{outcome:?}");
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn close_ends_a_browser_that_never_publishes_its_endpoint() {
    let pid_file = pid_file("silent-browser");
    let mut config = config(1, &[]);
    config.render_browser.command = Some(fake_browser("silent", Some(&pid_file)));
    let pool = ExtHostPool::new(config).unwrap();
    // The worker asks for the browser and waits; the browser lives but never answers.
    let mut waiting = pool.call(call("a", "browser", json!(null))).unwrap();
    let browser = helper_pid(&pid_file).await;
    let _ = std::fs::remove_file(&pid_file);
    assert!(alive(browser).await);

    within(pool.close()).await;

    assert!(!alive(browser).await, "the stalled browser is gone when close returns");
    let (_, outcome) = finish(&mut waiting).await;
    assert!(matches!(outcome, Err(ExtError::HostExited { .. })), "{outcome:?}");
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn close_racing_a_failed_endpoint_channel_still_waits_for_the_browser() {
    // The browser closes its stderr (the endpoint channel fails) and stays alive, while `close`
    // arrives: whichever wins, `close` returns only once the process is gone.
    for round in 0..5 {
        let pid_file = pid_file(&format!("stderr-closed-{round}"));
        let mut config = config(1, &[]);
        config.render_browser.command = Some(fake_browser("stderr-closed", Some(&pid_file)));
        let pool = ExtHostPool::new(config).unwrap();
        let _waiting = pool.call(call("a", "browser", json!(null))).unwrap();
        let browser = helper_pid(&pid_file).await;
        let _ = std::fs::remove_file(&pid_file);

        within(pool.close()).await;

        assert!(!alive(browser).await, "round {round}: the browser is gone when close returns");
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_render_browser_serves_the_endpoint_trait_object_the_web_renderer_holds() {
    let pool = ExtHostPool::new(config(1, &[])).unwrap();
    let endpoint: std::sync::Arc<dyn BrowserEndpoint> = std::sync::Arc::new(pool.render_browser());
    let (first, _hold) = endpoint.lease().await.unwrap();
    assert!(first.starts_with("ws://127.0.0.1:9222/devtools/browser/fake-"), "{first}");
    assert_eq!(endpoint.lease().await.unwrap().0, first, "one browser while it is in use");
    assert_eq!(run(&pool, call("a", "browser", json!(null))).await, json!(first), "the workers share it");
    assert_eq!(pool.browser_launches(), 1);
    within(pool.close()).await;
    assert!(endpoint.lease().await.is_err());
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_public_render_browser_is_the_one_the_workers_use() {
    let pool = ExtHostPool::new(config(1, &[])).unwrap();
    let from_worker = run(&pool, call("a", "browser", json!(null))).await;
    let handle = pool.render_browser();
    assert_eq!(handle.endpoint().await.unwrap(), from_worker.as_str().unwrap());
    assert_eq!(pool.browser_launches(), 1);
    within(pool.close()).await;
    assert!(handle.endpoint().await.is_err(), "after close no browser is launched");
}
