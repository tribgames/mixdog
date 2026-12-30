#![cfg(windows)]

use mixdog_rt::Backend;
use mixdog_rt::CancellationToken;
use mixdog_rt::LaneToken;
use mixdog_rt::TaskClass;
use mixdog_rt::ThreadToken;
use mixdog_rt::exec::RtConfig;
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::Win32::System::Threading::GetCurrentThread;
use windows_sys::Win32::System::Threading::GetPriorityClass;
use windows_sys::Win32::System::Threading::GetThreadPriority;
use windows_sys::Win32::System::Threading::SetThreadPriority;
use windows_sys::Win32::System::Threading::THREAD_PRIORITY_HIGHEST;

fn level() -> i32 {
    // SAFETY: the calling thread's pseudo handle.
    unsafe { GetThreadPriority(GetCurrentThread()) }
}

fn class() -> u32 {
    // SAFETY: the calling process's pseudo handle.
    unsafe { GetPriorityClass(GetCurrentProcess()) }
}

/// The highest level Windows gives a thread here: 2, or 0 in a job object with a priority class of its own, which refuses a
/// raise without an error.
fn ceiling() -> i32 {
    let raised = std::thread::spawn(|| {
        // SAFETY: the calling thread's pseudo handle.
        assert_ne!(unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) }, 0);
        level()
    });
    raised.join().expect("the raised thread ends")
}

#[test]
fn a_foreground_boot_raises_the_window_threads_and_neither_the_bulk_lanes_nor_the_class() {
    // A runner's service or a job object may have started this process below normal.
    let given = class();
    let ceiling = ceiling();
    let (executors, tokens) = mixdog_rt::exec::boot(RtConfig { foreground: true, ..RtConfig::for_cores(2) }).expect("boot");
    let work = executors.handle(TaskClass::Work);
    let cancel = CancellationToken::new();
    let levels = work.block_on(async {
        [
            mixdog_rt::spawn("foreground-test-c", TaskClass::Control, async { level() }).await.expect("control task"),
            mixdog_rt::spawn("foreground-test-w", TaskClass::Work, async { level() }).await.expect("work task"),
            tokens.cpu_interactive.submit(&cancel, |_| level()).expect("lane").await.expect("job"),
            tokens.cpu_bulk.submit(&cancel, |_| level()).expect("lane").await.expect("job"),
            tokens.maintenance_io.submit(&cancel, |_| level()).expect("lane").await.expect("job"),
            tokens.spawn_io.submit(&cancel, |_| level()).expect("lane").await.expect("job"),
        ]
    });
    // Relative to the process's class; in a normal one, base 10, 9, 10, 7, 7, 8.
    assert_eq!(levels, [2, 1, 2, -1, -1, 0].map(|wanted: i32| wanted.min(ceiling)));
    let writer = tokens.sqlite_writer_thread;
    let threads = [
        writer.spawn_thread("foreground-test-writer", |_| level()).expect("writer").join().expect("writer ends"),
        writer.spawn_repair_thread("foreground-test-repair", level).expect("repair").join().expect("repair ends"),
    ];
    assert_eq!(threads, [1, 0].map(|wanted: i32| wanted.min(ceiling)));
    // A raised class would reach the bulk lanes and every other thread.
    assert_eq!(class(), given);
}
