//! The daemon boots the real executors (`boot_executors`, what `mixdogd serve` calls), not the inline test backend: lane
//! jobs run on their lane's threads, a blocked lane never holds the control runtime, and the stall monitor sees a wedged lane.
//! Own test binary: it installs the process-wide executors.

use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::mpsc;

use mixdog_app_server_daemon::boot_executors;
use mixdog_app_server_daemon::lifecycle::CorePort;
use mixdog_app_server_daemon::lifecycle::DiscoveryState;
use mixdog_app_server_daemon::lifecycle::DrainNotice;
use mixdog_app_server_daemon::lifecycle::Exiter;
use mixdog_app_server_daemon::lifecycle::Publication;
use mixdog_app_server_daemon::lifecycle::Running;
use mixdog_rt::Backend;
use mixdog_rt::CancellationToken;
use mixdog_rt::LaneToken;
use mixdog_rt::LaneTokens;
use mixdog_rt::TaskClass;
use mixdog_rt::exec::Executors;

fn rt() -> &'static (Arc<Executors>, LaneTokens) {
    static BOOT: OnceLock<(Arc<Executors>, LaneTokens)> = OnceLock::new();
    BOOT.get_or_init(|| boot_executors().expect("the executors boot"))
}

fn block_on<F: std::future::Future>(fut: F) -> F::Output {
    rt().0.handle(TaskClass::Work).block_on(fut)
}

#[test]
fn a_blocked_lane_job_runs_off_the_caller_and_leaves_the_control_runtime_answering() {
    let tokens = rt().1;
    let caller = std::thread::current().id();
    let ran_on = block_on(tokens.durability_io.submit(&CancellationToken::new(), |_| std::thread::current().id()).expect("the lane takes the job"))
        .expect("the job ran");
    assert_ne!(ran_on, caller, "a lane job runs on a thread of its lane, not on the thread that submitted it");

    let (started, running) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let held = tokens
        .durability_io
        .submit(&CancellationToken::new(), move |_| {
            started.send(()).expect("the test waits for the start");
            released.recv().expect("the test releases the job");
        })
        .expect("the lane takes the holding job");
    running.recv().expect("the holding job started");
    let answered = block_on(mixdog_rt::spawn("control-probe", TaskClass::Control, async { 7 })).expect("the control task ran");
    assert_eq!(answered, 7, "RT-C runs a task while a durability job holds a lane thread");
    release.send(()).expect("the holding job still waits");
    block_on(held).expect("the holding job finished");
}

/// The ports of a lifecycle whose core records the lanes the stall monitor reports.
struct Probe(mpsc::Sender<(String, usize)>);

impl CorePort for Probe {
    fn drain_notice(&self, _: &DrainNotice) {}
    fn health(&self, _: u64) {}
    fn lane_health(&self, lane: &str, wedged: usize) {
        self.0.send((lane.to_owned(), wedged)).expect("the test listens");
    }
    fn cancel_running(&self, _: &[Running]) {}
    fn cut_new_tasks(&self) {}
    fn release_decision(&self, _: u32) {}
    fn final_barriers(&self) {}
    fn close_connections(&self) {}
    fn close_ext_host(&self) {}
    fn close_data_handles(&self, _: &mixdog_app_server_daemon::lifecycle::ManagedDrain) {}
}

impl Publication for Probe {
    fn publish(&self, _: &DiscoveryState) {}
    fn withdraw(&self) {}
}

impl Exiter for Probe {
    fn exit(&self, _: i32) {}
}
