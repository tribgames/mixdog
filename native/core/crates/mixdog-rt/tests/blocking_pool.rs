//! The blocking pool while the OS refuses another thread for want of memory. A release build carries no way to refuse one
//! (native/core/vendor/tokio/MIXDOG.md).
#![cfg(debug_assertions)]
#![allow(clippy::disallowed_methods, reason = "the subject is tokio's blocking pool itself")]

use std::sync::Arc;
use std::sync::Barrier;
use std::sync::mpsc;
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use mixdog_rt::Backend;
use mixdog_rt::TaskClass;
use mixdog_rt::exec::Executors;
use mixdog_rt::exec::RtConfig;
use tokio::runtime::Handle;

const WAIT: Duration = Duration::from_secs(60);

/// ERROR_COMMITMENT_LIMIT (the paging file is too small), ERROR_NOT_ENOUGH_MEMORY, ERROR_NO_SYSTEM_RESOURCES.
#[cfg(windows)]
const NO_RESOURCES: [i32; 3] = [1455, 8, 1450];
#[cfg(unix)]
const NO_RESOURCES: [i32; 2] = [libc::EAGAIN, libc::ENOMEM];

/// The OS refuses the pool threads this thread asks for while this lives.
struct Refusing;

impl Refusing {
    fn with(os_error: i32) -> Self {
        Handle::refuse_thread_starts(Some(os_error));
        Self
    }
}

impl Drop for Refusing {
    fn drop(&mut self) {
        Handle::refuse_thread_starts(None);
    }
}

#[test]
fn a_task_whose_thread_the_os_refuses_runs_on_the_thread_kept_since_boot() {
    let executors = Executors::start(RtConfig::for_cores(1)).unwrap();
    for class in [TaskClass::Control, TaskClass::Work] {
        let handle = executors.handle(class);
        for code in NO_RESOURCES {
            let _refusing = Refusing::with(code);
            let (release, released) = mpsc::channel::<()>();
            let holding = handle.spawn_blocking(move || released.recv());
            let queued = handle.spawn_blocking(|| 7);
            assert!(!queued.is_finished(), "error {code}: the only pool thread is held");
            release.send(()).unwrap();
            let ran = handle.block_on(async {
                holding.await.unwrap().unwrap();
                tokio::time::timeout(WAIT, queued).await
            });
            assert_eq!(ran.expect("the queued task runs once the thread is free").unwrap(), 7, "error {code}");
        }
    }
}

#[test]
fn idle_pool_threads_end_except_the_last_which_serves_when_no_other_can_start() {
    let (ended_tx, ended) = mpsc::channel();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .thread_keep_alive(Duration::from_millis(1))
        .on_thread_stop(move || {
            let _ = ended_tx.send(());
        })
        .build()
        .unwrap();
    let both = Arc::new(Barrier::new(2));
    let tasks = [Arc::clone(&both), both].map(|both| runtime.spawn_blocking(move || both.wait()));
    runtime.block_on(async {
        for task in tasks {
            task.await.unwrap();
        }
    });
    ended.recv_timeout(WAIT).expect("an idle thread beyond the last ends after the keep-alive");
    assert_eq!(ended.recv_timeout(Duration::from_millis(200)), Err(RecvTimeoutError::Timeout), "the last idle thread stays");

    let _refusing = Refusing::with(NO_RESOURCES[0]);
    let served = runtime.spawn_blocking(|| 7);
    let served = runtime.block_on(async { tokio::time::timeout(WAIT, served).await });
    assert_eq!(served.expect("the kept thread takes the task").unwrap(), 7);
}
