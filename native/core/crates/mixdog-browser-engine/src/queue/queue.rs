//! What may run at the same time. Gestures on one page serialize behind each other, named background
//! pages get their own queue so independent research runs in parallel, and observations overlap freely: a write still waits
//! for the reads already in flight, so it never lands mid-observation.
//!
//! A command's own ceiling ([`Deadline`]) stands still while it has a [`UserWait`] open (an approval card) and stops it with
//! a timeout otherwise; a person's input on its page ([`UserHold`]) aborts it once dispatched, and otherwise makes it wait
//! until the host lets go of the page. The ceiling counts that wait too.

use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use mixdog_rt::CancelSource;
use mixdog_rt::CancelView;

use super::barrier::Ledger;
use super::key::QueueKey;
use super::user_hold::HoldBinding;
use super::user_hold::LOCAL_INPUT_TAKEOVER;
use super::user_hold::PAGE_CLOSED_WAITING;
use super::user_hold::Refused;
use super::user_hold::USER_STILL_USING;
use super::user_hold::UserHold;
use super::user_wait::UserWait;
use super::user_wait::bounded;
use crate::limits::COMMAND_TIMEOUT;

/// Whether a command only observes the page (reads overlap) or may change it (a write is alone on its page).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Read,
    Write,
}

impl Kind {
    /// `Read` for the pure observations ([`crate::limits::is_read_only_action`]); everything else is a write.
    pub fn of_action(action: &str) -> Self {
        if crate::limits::is_read_only_action(&action.trim().to_lowercase()) { Self::Read } else { Self::Write }
    }
}

/// Why a queued command ended without a result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueError {
    /// The caller cancelled it (or a deadline cancelled it), with the reason it gave.
    Cancelled { reason: Option<Arc<str>> },
    /// It ran past its ceiling, in running time (not counting time the person was asked).
    TimedOut { label: String, millis: u128 },
    /// A person's input on the page interrupted it after it was dispatched.
    LocalInput,
    /// The page it waited for the person on closed; nothing was sent.
    PageClosed,
    /// Its ceiling passed while the person held its page; nothing was sent.
    StillHeld,
}

impl QueueError {
    /// The error a cancelled command reports: the takeover text means a person, the closed-page text a page that went away
    /// while the command waited, anything else the caller's own reason.
    pub fn from_reason(reason: Option<Arc<str>>) -> Self {
        match reason {
            Some(text) if &*text == LOCAL_INPUT_TAKEOVER => Self::LocalInput,
            Some(text) if &*text == PAGE_CLOSED_WAITING => Self::PageClosed,
            reason => Self::Cancelled { reason },
        }
    }
}

impl fmt::Display for QueueError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled { reason: Some(reason) } => out.write_str(reason),
            Self::Cancelled { reason: None } => out.write_str("browser command cancelled"),
            Self::TimedOut { label, millis } => write!(out, "{label} timed out after {millis}ms"),
            Self::LocalInput => out.write_str(LOCAL_INPUT_TAKEOVER),
            Self::PageClosed => out.write_str(PAGE_CLOSED_WAITING),
            Self::StillHeld => out.write_str(USER_STILL_USING),
        }
    }
}

/// The ceiling of one command and how its timeout reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deadline {
    pub label: String,
    pub ceiling: Duration,
}

impl Deadline {
    /// The whole-command ceiling ([`COMMAND_TIMEOUT`]) of `browser <action>`.
    pub fn command(action: &str) -> Self {
        let action = action.trim();
        Self { label: format!("browser {}", if action.is_empty() { "command" } else { action }), ceiling: COMMAND_TIMEOUT }
    }
}

/// What a running command is handed: its cancellation and the clock its waits on the person are recorded on.
pub struct RunContext {
    /// Fires when the caller cancels, a person takes the page over, or the ceiling passes; carries the reason.
    pub cancel: CancelView,
    /// Open a wait around anything the command waits on the person for, so the ceiling does not count that time.
    pub user_wait: UserWait,
    /// Whether the person held the command's page before it was dispatched, and the page it acts on once resolved.
    pub hold: HoldBinding,
}

/// The command queue of the engine: one lane per [`QueueKey`], shared by every clone.
#[derive(Clone, Default)]
pub struct CommandQueue {
    ledger: Ledger,
    hold: Arc<UserHold>,
}

impl CommandQueue {
    pub fn new(hold: Arc<UserHold>) -> Self {
        Self { ledger: Ledger::new(), hold }
    }

    /// The person's holds this queue waits by.
    pub fn hold(&self) -> &Arc<UserHold> {
        &self.hold
    }

    /// Runs `work` on `key` once the work ahead of it is done: a `Read` behind the writes ahead, a `Write` also behind the
    /// reads in flight. While a person holds the page it waits outside the lane until the host lets go, then takes its place in
    /// the order it came; a takeover before dispatch sends it back to wait, one after aborts it. The ceiling counts the time the
    /// person held the page: past it the command ends unsent ([`QueueError::StillHeld`]). `parent` is the caller's
    /// cancellation. The work is dropped, so its host calls are abandoned, when the command is cancelled or reaches its
    /// ceiling; the key stays represented by what ran before it.
    pub async fn run<T, F, Fut>(&self, key: &QueueKey, kind: Kind, deadline: &Deadline, parent: &CancelSource, work: F) -> Result<T, QueueError>
    where
        F: FnOnce(RunContext) -> Fut,
        Fut: Future<Output = T>,
    {
        let source = parent.child();
        let signal = source.view();
        let agent = self.hold.enter(key, &source, &self.ledger, kind == Kind::Read);
        let (_admission, held_for) = match agent.dispatch(&signal, deadline.ceiling).await {
            Ok(placed) => placed,
            Err(Refused::StillHeld) => return Err(QueueError::StillHeld),
            Err(Refused::Cancelled) => return Err(QueueError::from_reason(signal.reason())),
        };
        if signal.is_cancelled() {
            return Err(QueueError::from_reason(signal.reason()));
        }
        let user_wait = UserWait::new();
        let running = work(RunContext { cancel: signal.clone(), user_wait: user_wait.clone(), hold: agent.binding() });
        let outcome = bounded(running, deadline.ceiling.saturating_sub(held_for), &deadline.label, &signal, Some(&user_wait)).await;
        if let Err(QueueError::TimedOut { .. }) = &outcome {
            let millis = deadline.ceiling.as_millis();
            source.cancel(format!("browser command exceeded {millis}ms"));
            return Err(QueueError::TimedOut { label: deadline.label.clone(), millis });
        }
        outcome
    }

    /// Whether `key`'s lane has work in flight or ahead of it.
    pub fn is_busy(&self, key: &QueueKey) -> bool {
        self.ledger.is_busy(key.lane())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::user_hold::UserInputParams;
    use mixdog_app_protocol_host::v2::browser_engine::BrowserUserInputReason;
    use mixdog_rt::CancellationToken;
    use mixdog_rt::time;
    use std::sync::Mutex;
    use tokio::task::yield_now;

    fn lane(name: &str, page: Option<&str>) -> QueueKey {
        QueueKey::new(name, page.map(str::to_string))
    }

    fn deadline() -> Deadline {
        Deadline::command("test")
    }

    async fn settle() {
        for _ in 0..30 {
            yield_now().await;
        }
    }

    fn input(page: &str, held: bool) -> UserInputParams {
        UserInputParams { page_id: page.into(), seq: 1, held, until: None, reason: BrowserUserInputReason::Pointer }
    }

    fn log() -> Arc<Mutex<Vec<String>>> {
        Arc::default()
    }

    fn push(log: &Arc<Mutex<Vec<String>>>, entry: &str) {
        log.lock().expect("log").push(entry.to_string());
    }

    fn entries(log: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
        log.lock().expect("log").clone()
    }

    #[tokio::test]
    async fn writes_serialize_on_their_page_without_delaying_independent_pages() {
        let queue = CommandQueue::default();
        let started = log();
        let gate = CancellationToken::new();
        let command = |lane_name: &'static str, name: &'static str| {
            let (queue, started, gate) = (queue.clone(), started.clone(), gate.clone());
            async move {
                queue
                    .run(&lane(lane_name, None), Kind::Write, &deadline(), &CancelSource::new(), |_| async move {
                        push(&started, name);
                        if name == "a:first" {
                            gate.cancelled().await;
                        }
                    })
                    .await
            }
        };
        let driver = async {
            settle().await;
            assert_eq!(entries(&started), ["a:first", "b:independent"]);
            gate.cancel();
        };
        let (first, second, independent, ()) = tokio::join!(command("a", "a:first"), command("a", "a:second"), command("b", "b:independent"), driver);
        assert!(first.is_ok() && second.is_ok() && independent.is_ok());
        assert_eq!(entries(&started), ["a:first", "b:independent", "a:second"]);
    }

    #[tokio::test]
    async fn reads_overlap_and_a_write_waits_for_the_reads_in_flight() {
        let queue = CommandQueue::default();
        let events = log();
        let gate = CancellationToken::new();
        let command = |kind: Kind, name: &'static str| {
            let (queue, events, gate) = (queue.clone(), events.clone(), gate.clone());
            async move {
                queue
                    .run(&lane("foreground", None), kind, &deadline(), &CancelSource::new(), |_| async move {
                        push(&events, &format!("start {name}"));
                        if name != "write" {
                            gate.cancelled().await;
                        }
                        push(&events, &format!("end {name}"));
                    })
                    .await
            }
        };
        let driver = async {
            settle().await;
            assert_eq!(entries(&events), ["start read 1", "start read 2"], "the write is behind both reads");
            gate.cancel();
        };
        let (a, b, c, ()) = tokio::join!(command(Kind::Read, "read 1"), command(Kind::Read, "read 2"), command(Kind::Write, "write"), driver);
        assert!(a.is_ok() && b.is_ok() && c.is_ok());
        let all = entries(&events);
        assert_eq!(all[all.len() - 2..], ["start write", "end write"]);
    }

    #[tokio::test]
    async fn a_takeover_aborts_the_dispatched_command_and_the_queued_one_runs_once_the_host_lets_go_without_delaying_other_pages() {
        let queue = CommandQueue::default();
        let key = lane("session:owner:foreground", Some("p1"));
        let started = CancellationToken::new();
        let events = log();
        let (active_deadline, active_parent) = (deadline(), CancelSource::new());
        let active = queue.run(&key, Kind::Write, &active_deadline, &active_parent, |context| {
            let (started, events) = (started.clone(), events.clone());
            async move {
                push(&events, "wait");
                started.cancel();
                context.cancel.cancelled().await;
                context.cancel.reason()
            }
        });
        let queued = async {
            started.cancelled().await;
            queue.run(&key, Kind::Write, &deadline(), &CancelSource::new(), |_| async { push(&events, "click") }).await
        };
        let person = async {
            settle().await;
            queue.hold().on_user_input(input("p1", true));
            settle().await;
            // An independent background page and another session's page run while p1 is held.
            let other = lane("session:owner:background:research", Some("p2"));
            assert_eq!(queue.run(&other, Kind::Write, &deadline(), &CancelSource::new(), |_| async { 1 }).await, Ok(1));
            let session = lane("session:other:foreground", Some("p7"));
            assert_eq!(queue.run(&session, Kind::Write, &deadline(), &CancelSource::new(), |_| async { 2 }).await, Ok(2));
            assert_eq!(entries(&events), ["wait"], "the queued command waits for the host to let go");
            queue.hold().on_user_input(input("p1", false));
        };
        let (active, queued, ()) = tokio::join!(active, queued, person);
        // The running command saw the takeover as its cancel reason and is not run again; the queued one ran once, after.
        assert_eq!(active.expect("the running command returned").as_deref(), Some(LOCAL_INPUT_TAKEOVER));
        assert_eq!(queued, Ok(()));
        assert_eq!(entries(&events), ["wait", "click"]);
        assert!(!queue.is_busy(&key));
    }

    #[tokio::test]
    async fn an_in_flight_command_is_aborted_with_the_takeover_error_and_never_run_again() {
        let queue = CommandQueue::default();
        let key = lane("foreground", Some("p1"));
        let runs = log();
        let person = async {
            settle().await;
            queue.hold().on_user_input(input("p1", true));
            settle().await;
            queue.hold().on_user_input(input("p1", false));
        };
        let (deadline, parent) = (deadline(), CancelSource::new());
        let running = queue.run(&key, Kind::Write, &deadline, &parent, |_| {
            let runs = runs.clone();
            async move {
                push(&runs, "click");
                std::future::pending::<()>().await;
            }
        });
        let (outcome, ()) = tokio::join!(running, person);
        assert_eq!(outcome, Err(QueueError::LocalInput));
        settle().await;
        assert_eq!(entries(&runs), ["click"]);
    }

    #[tokio::test]
    async fn a_command_that_arrives_while_the_page_is_held_runs_once_after_the_host_lets_go() {
        let queue = CommandQueue::default();
        let key = lane("foreground", Some("p1"));
        let runs = log();
        queue.hold().on_user_input(input("p1", true));
        let (deadline, parent) = (deadline(), CancelSource::new());
        let waiting = queue.run(&key, Kind::Write, &deadline, &parent, |_| async { push(&runs, "click") });
        let person = async {
            settle().await;
            assert!(entries(&runs).is_empty(), "nothing runs while the page is held");
            queue.hold().on_user_input(input("p1", false));
        };
        let (outcome, ()) = tokio::join!(waiting, person);
        assert_eq!(outcome, Ok(()));
        assert_eq!(entries(&runs), ["click"]);
    }

    #[tokio::test]
    async fn waiting_commands_run_in_the_order_they_came_and_more_input_keeps_them_waiting() {
        let queue = CommandQueue::default();
        let key = lane("foreground", Some("p1"));
        let runs = log();
        queue.hold().on_user_input(input("p1", true));
        let command = |name: &'static str, kind: Kind| {
            let (queue, key, runs) = (queue.clone(), key.clone(), runs.clone());
            async move { queue.run(&key, kind, &deadline(), &CancelSource::new(), |_| async move { push(&runs, name) }).await }
        };
        let person = async {
            settle().await;
            queue.hold().on_user_input(input("p1", true));
            settle().await;
            assert!(entries(&runs).is_empty(), "more input keeps the page held");
            queue.hold().on_user_input(input("p1", false));
        };
        let (first, second, third, ()) = tokio::join!(command("first", Kind::Write), command("second", Kind::Read), command("third", Kind::Write), person);
        assert!(first.is_ok() && second.is_ok() && third.is_ok());
        assert_eq!(entries(&runs), ["first", "second", "third"]);
    }

    #[tokio::test]
    async fn cancelling_a_waiting_command_ends_it_with_the_callers_reason() {
        let queue = CommandQueue::default();
        let key = lane("foreground", Some("p1"));
        let runs = log();
        queue.hold().on_user_input(input("p1", true));
        let caller = CancelSource::new();
        let deadline = deadline();
        let waiting = queue.run(&key, Kind::Write, &deadline, &caller, |_| async { push(&runs, "click") });
        let cancelling = async {
            settle().await;
            caller.cancel("turn stopped");
        };
        let (outcome, ()) = tokio::join!(waiting, cancelling);
        assert_eq!(outcome, Err(QueueError::Cancelled { reason: Some("turn stopped".into()) }));
        queue.hold().on_user_input(input("p1", false));
        settle().await;
        assert!(entries(&runs).is_empty());
    }

    #[tokio::test]
    async fn a_page_closed_while_a_command_waits_ends_it_unsent() {
        let queue = CommandQueue::default();
        let key = lane("foreground", Some("p1"));
        let runs = log();
        queue.hold().on_user_input(input("p1", true));
        let (deadline, parent) = (deadline(), CancelSource::new());
        let waiting = queue.run(&key, Kind::Read, &deadline, &parent, |_| async { push(&runs, "read") });
        let releasing = async {
            settle().await;
            queue.hold().release_page("p1");
        };
        let (outcome, ()) = tokio::join!(waiting, releasing);
        assert_eq!(outcome, Err(QueueError::PageClosed));
        assert_eq!(outcome.unwrap_err().to_string(), PAGE_CLOSED_WAITING);
        assert!(entries(&runs).is_empty());
    }

    #[tokio::test]
    async fn the_ceiling_counts_the_wait_for_the_person_and_ends_the_command_unsent() {
        let queue = CommandQueue::default();
        let key = lane("foreground", Some("p1"));
        let runs = log();
        queue.hold().on_user_input(input("p1", true));
        let short = Deadline { label: "browser click".into(), ceiling: Duration::from_millis(40) };
        let outcome = queue.run(&key, Kind::Write, &short, &CancelSource::new(), |_| async { push(&runs, "click") }).await;
        assert_eq!(outcome, Err(QueueError::StillHeld));
        assert_eq!(outcome.unwrap_err().to_string(), USER_STILL_USING);
        queue.hold().on_user_input(input("p1", false));
        settle().await;
        assert!(entries(&runs).is_empty(), "it never runs later");
        assert!(!queue.is_busy(&key));
    }

    #[tokio::test]
    async fn a_command_knows_it_waited_for_the_person_and_one_that_did_not_does_not() {
        let queue = CommandQueue::default();
        let key = lane("foreground", Some("p1"));
        let free = queue.run(&key, Kind::Write, &deadline(), &CancelSource::new(), |context| async move { context.hold.waited_on() }).await;
        assert_eq!(free, Ok(None));
        queue.hold().on_user_input(input("p1", true));
        let (deadline, parent) = (deadline(), CancelSource::new());
        let waiting = queue.run(&key, Kind::Write, &deadline, &parent, |context| async move { (context.hold.waited_on(), context.hold.bind("p1")) });
        let person = async {
            settle().await;
            queue.hold().on_user_input(input("p1", false));
        };
        let (outcome, ()) = tokio::join!(waiting, person);
        assert_eq!(outcome, Ok((Some("p1".to_owned()), crate::queue::user_hold::Seen::Changed)));
    }

    #[tokio::test]
    async fn a_command_cancelled_before_dispatch_is_released_at_once_and_never_runs() {
        let queue = CommandQueue::default();
        let key = lane("foreground", None);
        let release = CancellationToken::new();
        let dispatches = log();
        let (previous_deadline, previous_parent) = (deadline(), CancelSource::new());
        let previous = queue.run(&key, Kind::Write, &previous_deadline, &previous_parent, |_| async {
            release.cancelled().await;
            push(&dispatches, "previous");
        });
        let caller = CancelSource::new();
        let cancelled = async {
            settle().await;
            let pending_deadline = deadline();
            let pending = queue.run(&key, Kind::Write, &pending_deadline, &caller, |_| async { push(&dispatches, "unexpected") });
            let cancelling = async {
                settle().await;
                caller.cancel("fixture cancelled");
            };
            let (outcome, ()) = tokio::join!(pending, cancelling);
            assert_eq!(outcome, Err(QueueError::Cancelled { reason: Some("fixture cancelled".into()) }));
            assert!(entries(&dispatches).is_empty(), "nothing dispatched while behind the previous one");
            let (next_deadline, next_parent) = (deadline(), CancelSource::new());
            let next = queue.run(&key, Kind::Write, &next_deadline, &next_parent, |_| async { push(&dispatches, "next") });
            let releasing = async {
                settle().await;
                assert!(entries(&dispatches).is_empty(), "the next one still waits for the previous");
                release.cancel();
            };
            let (next, ()) = tokio::join!(next, releasing);
            next
        };
        let (previous, next) = tokio::join!(previous, cancelled);
        assert!(previous.is_ok() && next.is_ok());
        assert_eq!(entries(&dispatches), ["previous", "next"]);
    }

    #[tokio::test]
    async fn the_timeout_cancels_the_work_it_was_waiting_on() {
        let queue = CommandQueue::default();
        let short = Deadline { label: "browser wait".into(), ceiling: Duration::from_millis(30) };
        let seen = Arc::new(Mutex::new(None));
        let recorded = seen.clone();
        let error = queue
            .run(&lane("foreground", None), Kind::Write, &short, &CancelSource::new(), |context| async move {
                *recorded.lock().expect("seen") = Some(context.cancel);
                std::future::pending::<()>().await;
            })
            .await;
        assert!(matches!(error, Err(QueueError::TimedOut { .. })));
        let cancel = seen.lock().expect("seen").take().expect("the work started");
        assert_eq!(cancel.reason().as_deref(), Some("browser command exceeded 30ms"));
    }

    #[test]
    fn the_kind_of_an_action_follows_the_read_only_set() {
        assert_eq!(Kind::of_action(" Read "), Kind::Read);
        assert_eq!(Kind::of_action("snapshot"), Kind::Write);
        assert_eq!(Kind::of_action("click"), Kind::Write);
        assert_eq!(Deadline::command("").label, "browser command");
        assert_eq!(Deadline::command("click").ceiling, COMMAND_TIMEOUT);
    }

    #[tokio::test]
    async fn the_ceiling_stops_at_its_limit_and_stands_still_while_the_person_is_asked() {
        let queue = CommandQueue::default();
        let key = lane("foreground", None);
        let short = Deadline { label: "browser click".into(), ceiling: Duration::from_millis(40) };
        let stuck = queue.run(&key, Kind::Write, &short, &CancelSource::new(), |_| std::future::pending::<()>()).await;
        assert_eq!(stuck, Err(QueueError::TimedOut { label: "browser click".into(), millis: 40 }));
        assert!(!queue.is_busy(&key), "the key is free once the command ended");
        let asked = queue
            .run(&key, Kind::Write, &short, &CancelSource::new(), |context| async move {
                let asking = context.user_wait.begin();
                time::sleep(Duration::from_millis(90)).await;
                drop(asking);
                "answered"
            })
            .await;
        assert_eq!(asked, Ok("answered"));
    }
}

impl std::error::Error for QueueError {}
