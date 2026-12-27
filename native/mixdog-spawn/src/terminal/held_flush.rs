use super::*;
use crate::manager::OutputFilter;
use crate::manager::ProcessConfig;

struct Quiet;

impl TerminalEvents for Quiet {
    fn activity(&self, _: &str, _: Option<ActivityState>) {}
    fn size_owner(&self, _: &SizeOwnerChange) {}
    fn size_claims_forgotten(&self, _: &str) {}
}

fn tab() -> Arc<Tab> {
    let manager = LocalProcessManager::new(mixdog_rt::testing::tokens().spawn_io, ProcessConfig::default());
    Arc::new(Tab {
        id: "term_held".to_owned(),
        seq: 1,
        incarnation: 1,
        handle: ProcessHandle::from("term_held"),
        output: std::sync::OnceLock::new(),
        shell: "pwsh".to_owned(),
        cwd: None,
        state: Mutex::new(TabState {
            buffer: ReplayBuffer::new(REPLAY_BUFFER_LIMIT, 0),
            scanner: Some(MarkerScanner::default()),
            decoder: Utf8Decoder::default(),
            activity: ActivityTracker::new(false),
            line: None,
            exited: false,
            paused_by: BTreeSet::new(),
            size: (80, 24),
            emitted: 0,
            order: None,
            held_gen: 0,
            held_timer: None,
            flushing: false,
        }),
        pty_gate: Mutex::new(()),
        flushed: Condvar::new(),
        output_tx: watch::channel((0, false)).0,
        events: Arc::new(Quiet),
        manager,
    })
}

fn take(filter: &mut TabFilter, chunk: &[u8]) -> Vec<u8> {
    let out = filter.filter(chunk);
    filter.admitted();
    out
}

/// A chunk ending in the start of a marker prefix is held back; with no chunk after it, the flush after 50 ms puts it into the feed
/// and the replay window (Node's `flushHeld`): without the flush it stays invisible until the next chunk or the shell's end.
#[test]
fn a_lone_trailing_escape_is_released_when_no_chunk_follows() {
    let tab = tab();
    let feed = Feed::new(1 << 20);
    let mut filter = TabFilter::new(Arc::clone(&tab));
    assert_eq!(take(&mut filter, b"PS> \x1b"), b"PS> ");
    let held_gen = tab.lock().held_gen;
    assert!(tab.lock().scanner.as_ref().unwrap().is_holding());
    tab.flush_held(&feed, held_gen);
    assert_eq!(feed.pushed(), 1);
    let state = tab.lock();
    // The window and the count hold the admitted `PS> ` and, after it, the released escape.
    assert_eq!(state.buffer.read(), "PS> \x1b");
    assert_eq!(state.emitted, 5);
    assert!(!state.scanner.as_ref().unwrap().is_holding());
    assert!(!state.flushing);
}

#[tokio::test(start_paused = true)]
async fn finish_cancels_the_real_armed_tail_and_a_dequeued_stale_callback_is_refused() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let tab = tab();
    let ticker = mixdog_rt::Ticker::start();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut filter = TabFilter::new(tab.clone());
    filter.filter(b"\x1b");
    let count = calls.clone();
    filter.admitted_with(Some(&ticker), move |_, _| {
        count.fetch_add(1, Ordering::SeqCst);
    });
    let old = tab.lock().held_gen;
    assert!(tab.flush_ready(old));
    assert_eq!(filter.finish(), b"\x1b");
    assert!(!tab.flush_ready(old));
    assert!(tab.lock().held_timer.is_none());
    tokio::task::yield_now().await;
    tokio::time::advance(HELD_FLUSH + std::time::Duration::from_millis(1)).await;
    for _ in 0..4 {
        tokio::task::yield_now().await;
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}
