//! The final-answer watcher over fakes, for both of its users (this PC's session notifier and a server's): the tracker that finds
//! the turn that just ended, and the reads of its answer. Each test names the test of the TypeScript watcher it replaces
//! (`final-answer-watcher.test.mjs` = FAW, `push-turn-events.test.mjs` = PTE, `desktop-turn-notifier.test.mjs` = DTN).

use std::collections::VecDeque;
use std::sync::Mutex;

use serde_json::json;

use super::*;

fn done(text: &str) -> FinalAnswer {
    FinalAnswer { id: json!("turn"), at: i64::MAX, status: FinalAnswerStatus::Done, text: text.into(), reacted: false, requester: Requester::User }
}

fn facts(working: bool) -> TurnFacts {
    TurnFacts { working, lead_busy: working, silent: false }
}

fn nothing_pending() -> HashSet<String> {
    HashSet::new()
}

// the tracker (PTE)

/// PTE "the first roster only establishes a baseline", "a session that never started working is not announced", "a repeated
/// idle roster does not announce the same finish twice".
#[test]
fn a_session_is_announced_once_when_it_stops_working_and_never_before_it_worked() {
    let mut tracker = TurnTracker::default();
    assert_eq!(tracker.observe("a", &facts(false), 10, &nothing_pending()), None);
    assert_eq!(tracker.observe("a", &facts(false), 11, &nothing_pending()), None);
    assert_eq!(tracker.observe("a", &facts(true), 20, &nothing_pending()), None);
    assert!(!tracker.is_idle("a"));
    assert_eq!(tracker.observe("a", &facts(false), 30, &nothing_pending()), Some(TurnEnd { started_at: 20, lead_finished: true }));
    assert!(tracker.is_idle("a"));
    assert_eq!(tracker.observe("a", &facts(false), 40, &nothing_pending()), None, "a repeated idle roster is not a second finish");
}

// the reads

/// What a read answers, in order; `hang` never answers.
struct Scripted {
    replies: Mutex<VecDeque<Result<Option<FinalAnswer>, AnswerReadError>>>,
    reads: Mutex<Vec<String>>,
    hang: bool,
}

impl Scripted {
    fn new(replies: Vec<Result<Option<FinalAnswer>, AnswerReadError>>, hang: bool) -> Arc<Self> {
        Arc::new(Self { replies: Mutex::new(replies.into()), reads: Mutex::default(), hang })
    }
}

#[async_trait]
impl FinalAnswers for Scripted {
    async fn read(&self, session_id: &str, _started_at: i64) -> Result<Option<FinalAnswer>, AnswerReadError> {
        self.reads.lock().unwrap().push(session_id.to_owned());
        if self.hang {
            std::future::pending::<()>().await;
        }
        self.replies.lock().unwrap().pop_front().unwrap_or(Ok(None))
    }
}

struct Rig {
    watch: AnswerWatch<&'static str>,
    wakes: mpsc::UnboundedReceiver<WatchWake>,
    answers: Arc<Scripted>,
}

fn rig(answers: Arc<Scripted>) -> Rig {
    let (tx, wakes) = mpsc::unbounded_channel();
    let watch = AnswerWatch::new(
        answers.clone(),
        Arc::new(move |wake| {
            let _ = tx.send(wake);
        }),
        Arc::new(|| true),
        Arc::new(|_, _, _| {}),
    );
    Rig { watch, wakes, answers }
}

async fn settle() {
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
}

impl Rig {
    /// The turn of `id` runs and ends; its answer is then read.
    fn finish(&mut self, id: &str, detail: &'static str) {
        assert_eq!(self.watch.observe(id, &facts(true), 1_000, &nothing_pending()), None);
        let end = self.watch.observe(id, &facts(false), 1_001, &nothing_pending()).expect("the turn ended");
        self.watch.begin(id, end, detail);
    }

    /// Hands the watcher every wake that has arrived (and those they set going); what settled.
    async fn drain(&mut self) -> Vec<Settled<&'static str>> {
        let mut settled = Vec::new();
        settle().await;
        while let Ok(wake) = self.wakes.try_recv() {
            settled.extend(self.watch.on_wake(wake));
            settle().await;
        }
        settled
    }

    async fn advance(&mut self, ms: u64) -> Vec<Settled<&'static str>> {
        settle().await;
        tokio::time::advance(Duration::from_millis(ms)).await;
        self.drain().await
    }
}
