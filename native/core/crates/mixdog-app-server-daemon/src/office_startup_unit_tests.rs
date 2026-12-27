//! The sweep's own rules (none without a journal to look at, one at a time, a bound on an unanswered host, none after one that did not
//! finish), against a stand-in host.

use std::sync::atomic::AtomicUsize;

use async_trait::async_trait;
use mixdog_core_api::domain::common::EventSource;
use mixdog_core_api::domain::ext::ExtError;
use mixdog_core_api::domain::ext::ExtWorkerId;
use mixdog_core_api::domain::ext::ExtWorkerStatus;
use mixdog_fsio::Unlaned;
use tokio::sync::mpsc;

use super::*;

/// The failure path of every wait below; no passing run comes near it.
const WAIT: Duration = Duration::from_secs(30);

/// A call the host took: it answers what the test sends, and reports when the core lets go of it.
struct Taken {
    frames: mpsc::UnboundedReceiver<ExtFrame>,
    dropped: mpsc::UnboundedSender<()>,
}

#[async_trait]
impl EventSource<ExtFrame> for Taken {
    async fn next(&mut self) -> Option<ExtFrame> {
        self.frames.recv().await
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        let _ = self.dropped.send(());
    }
}

struct Host {
    /// `None` for a host that cannot start.
    taken: Option<mpsc::UnboundedSender<mpsc::UnboundedSender<ExtFrame>>>,
    asked: mpsc::UnboundedSender<()>,
    dropped: mpsc::UnboundedSender<()>,
    count: AtomicUsize,
}

impl ExtPool for Host {
    fn call(&self, _: ExtCall) -> Result<Box<dyn EventSource<ExtFrame>>, ExtError> {
        self.count.fetch_add(1, Ordering::AcqRel);
        let _ = self.asked.send(());
        let Some(taken) = &self.taken else {
            return Err(ExtError::Unavailable { reason: "no host on this machine".to_owned() });
        };
        let (answer, frames) = mpsc::unbounded_channel();
        let _ = taken.send(answer);
        Ok(Box::new(Taken { frames, dropped: self.dropped.clone() }))
    }

    fn status(&self) -> Vec<ExtWorkerStatus> {
        Vec::new()
    }

    fn stop_worker(&self, _: ExtWorkerId) -> Result<(), ExtError> {
        Ok(())
    }
}

struct Rig {
    hooks: OfficeStartup,
    host: Arc<Host>,
    taken: mpsc::UnboundedReceiver<mpsc::UnboundedSender<ExtFrame>>,
    asked: mpsc::UnboundedReceiver<()>,
    dropped: mpsc::UnboundedReceiver<()>,
    data: tempfile::TempDir,
}

impl Rig {
    fn folder(&self) -> PathBuf {
        self.data.path().join(mixdog_office_base::data_dir::JOURNAL_FOLDER)
    }

    fn leave_a_journal(&self) {
        mixdog_fsio::create_dir_all(&Unlaned, self.folder()).unwrap();
        mixdog_fsio::write(&Unlaned, self.folder().join("office_tx_1.json"), "{}").unwrap();
    }
}

fn thread(name: &str) -> ThreadId {
    ThreadId::from(name)
}

/// A start that arrives while a sweep is failing must not begin one in the gap between its failure and its end.
#[test]
fn a_start_cannot_begin_between_a_sweeps_failure_and_its_end() {
    let sweeps = Sweeps::default();
    assert!(sweeps.begin());
    assert!(!sweeps.begin(), "a second sweep began while one ran");
    sweeps.end(false);
    assert!(!sweeps.begin(), "a sweep began after one that did not finish");

    let sweeps = Sweeps::default();
    assert!(sweeps.begin());
    sweeps.end(true);
    assert!(sweeps.begin(), "no sweep began after one that finished");
}

/// A rig whose data directory holds nothing.
fn empty_rig(host_starts: bool) -> Rig {
    let lane = mixdog_rt::testing::tokens().maintenance_io;
    let (taken_tx, taken) = mpsc::unbounded_channel();
    let (asked_tx, asked) = mpsc::unbounded_channel();
    let (dropped_tx, dropped) = mpsc::unbounded_channel();
    let host = Arc::new(Host { taken: host_starts.then_some(taken_tx), asked: asked_tx, dropped: dropped_tx, count: AtomicUsize::new(0) });
    let data = tempfile::tempdir().unwrap();
    let hooks = OfficeStartup::new(host.clone(), lane, data.path().to_owned());
    Rig { hooks, host, taken, asked, dropped, data }
}

fn rig(host_starts: bool) -> Rig {
    let rig = empty_rig(host_starts);
    rig.leave_a_journal();
    rig
}

#[tokio::test]
async fn a_sweep_the_host_never_answers_is_let_go_at_its_limit_and_no_other_is_started() {
    let mut rig = rig(true);
    rig.hooks.started(&thread("a"));
    let _unanswered = mixdog_rt::time::timeout(WAIT, rig.taken.recv()).await.expect("the session start asked the host for no sweep within 30 s").unwrap();
    // Paused only now: a paused clock runs ahead while the runtime waits for the lane's thread. The sweep began at most `WAIT` ago.
    tokio::time::pause();
    tokio::time::advance(SWEEP_LIMIT - WAIT).await;
    assert!(rig.dropped.try_recv().is_err(), "the call was let go before its limit");
    tokio::time::advance(WAIT).await;
    mixdog_rt::time::timeout(WAIT, rig.dropped.recv()).await.expect("the unanswered call was not let go at its limit").unwrap();

    rig.hooks.started(&thread("b"));
    assert_eq!(rig.hooks.sweeps.0.load(Ordering::Acquire), GIVEN_UP, "a session start after a sweep that did not finish began another");
    assert_eq!(rig.host.count.load(Ordering::Acquire), 1);
}
