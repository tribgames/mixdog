//! Local user input on a page outranks the agent: a takeover aborts the agent commands already dispatched on that page; the
//! ones not dispatched yet, and new ones, wait until the host lets go of the page and then take their place on their lane in the
//! order they came. The host lets go (`host/browser/userInput` with `held: false`) once the person has been quiet for a moment,
//! so that notice is where the wait ends. Serializing the person's own input stays in the host.
//!
//! A command that waited was aimed from an observation older than the person's input (no agent command completes on a held
//! page), so the runner lets only observations go on after a wait ([`HoldBinding::bind`] tells it). The same holds for input
//! that ended before the command came: a page the person touched stays changed until an observation of it succeeds
//! ([`HoldBinding::observed`]).

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::HashSet;
use std::mem;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::time::Duration;
use std::time::Instant;

use mixdog_rt::CancelSource;
use mixdog_rt::CancelView;
use mixdog_rt::CancellationToken;
use mixdog_rt::time;

pub use mixdog_app_protocol_host::v2::browser_engine::HostBrowserUserInputParams as UserInputParams;

use super::barrier::Admission;
use super::barrier::Either;
use super::barrier::Ledger;
use super::barrier::race;
use super::key::QueueKey;

/// The text an interrupted agent command fails with, and the cancel reason that makes the queue report it.
pub const LOCAL_INPUT_TAKEOVER: &str = "Browser command interrupted by local user input. An earlier action may have completed; do not replay it. Wait until the user is idle, then observe the page again.";
/// The page a waiting command was aimed at closed before it could run; also the cancel reason that makes the queue report it.
pub const PAGE_CLOSED_WAITING: &str = "Browser page closed while the command waited for the user; nothing was sent. Call list_tabs to see what is open.";
/// The command's ceiling passed while the person still held its page.
pub const USER_STILL_USING: &str =
    "The user was still using the browser page when the command's time ran out; nothing was sent. Try again once the user is done.";
/// A state-changing command for a page the person's input reached after the agent last observed it: the page may no longer
/// be the one it was aimed at.
pub const USER_CHANGED_PAGE: &str =
    "The user used the browser page after it was last observed, so the command was not sent; nothing was done. Observe the page again before acting.";

/// Where an agent command stands on its page.
enum Place {
    /// The person holds the page: the command has no place on its lane yet.
    Waiting,
    /// A place on its lane, behind the work ahead of it; `generation` tells this place from a later one.
    Placed { admission: Admission, generation: u64 },
    /// Its work started: a takeover aborts it, since its effect may already have happened.
    Dispatched,
}

struct Agent {
    /// The hold key it is entered under: the page it acts on once known, else its lane.
    key: String,
    /// The page it was aimed at, when known.
    page: Option<String>,
    source: CancelSource,
    ledger: Ledger,
    lane: String,
    read_only: bool,
    place: Place,
    /// [`State::mark`] when it came.
    arrived: u64,
    /// [`State::mark`] when it was bound to the page it acts on.
    bound: Option<u64>,
    /// The person held its page at some point before it was dispatched.
    waited: bool,
    /// Fires, and is replaced, whenever `place` changes under the command.
    changed: CancellationToken,
}

impl Agent {
    fn changed(&mut self) -> CancellationToken {
        mem::replace(&mut self.changed, CancellationToken::new())
    }
}

/// What the person did to a page since a command came, or since the agent last observed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen {
    /// Nothing.
    Unchanged,
    /// They held it and have let go.
    Changed,
    /// They hold it now.
    Held,
}

#[derive(Default)]
struct State {
    next_id: u64,
    /// Rises with every change of a hold, so a command can tell what happened to a page after it came.
    mark: u64,
    /// The pages a person holds.
    held: HashSet<String>,
    /// The mark at which the person last let go of each page.
    released: HashMap<String, u64>,
    /// The pages the person's input reached since an observation of them last succeeded, with the mark of the last input.
    touched: HashMap<String, u64>,
    /// The agent commands, in the order they came.
    agents: BTreeMap<u64, Agent>,
}

/// What a change of the holds leaves to do once the lock is let go.
#[derive(Default)]
struct Outcome {
    aborted: Vec<CancelSource>,
    closed: Vec<CancelSource>,
    changed: Vec<CancellationToken>,
    given_back: Vec<Admission>,
}

impl Outcome {
    fn apply(self) {
        drop(self.given_back);
        for token in self.changed {
            token.cancel();
        }
        for source in self.aborted {
            source.cancel(LOCAL_INPUT_TAKEOVER);
        }
        for source in self.closed {
            source.cancel(PAGE_CLOSED_WAITING);
        }
    }
}

impl State {
    /// The person let go of `key`: its waiting commands take their places on their lanes, in the order they came.
    fn let_go(&mut self, key: &str, outcome: &mut Outcome) {
        self.mark += 1;
        if self.held.remove(key) {
            self.released.insert(key.to_owned(), self.mark);
        }
        let Self { next_id, agents, .. } = self;
        for agent in agents.values_mut().filter(|agent| agent.key == key) {
            if matches!(agent.place, Place::Waiting) {
                *next_id += 1;
                agent.place = Place::Placed { admission: agent.ledger.admit(&agent.lane, agent.read_only), generation: *next_id };
                outcome.changed.push(agent.changed());
            }
        }
    }

    /// The person took `key`: the dispatched commands are aborted, the placed ones give their places back and wait.
    fn take(&mut self, key: &str, outcome: &mut Outcome) {
        self.mark += 1;
        self.held.insert(key.to_owned());
        self.touched.insert(key.to_owned(), self.mark);
        for agent in self.agents.values_mut().filter(|agent| agent.key == key) {
            match mem::replace(&mut agent.place, Place::Waiting) {
                Place::Dispatched => {
                    agent.place = Place::Dispatched;
                    outcome.aborted.push(agent.source.clone());
                }
                Place::Placed { admission, .. } => {
                    agent.waited = true;
                    outcome.given_back.push(admission);
                    outcome.changed.push(agent.changed());
                }
                Place::Waiting => agent.waited = true,
            }
        }
    }

    fn seen(&self, page: &str, since: u64) -> Seen {
        if self.held.contains(page) {
            Seen::Held
        } else if self.touched.contains_key(page) || self.released.get(page).is_some_and(|&at| at > since) {
            Seen::Changed
        } else {
            Seen::Unchanged
        }
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The pages a person holds, and the agent commands on them.
#[derive(Default)]
pub struct UserHold {
    state: Arc<Mutex<State>>,
}

/// An agent command entered with [`UserHold::enter`]; dropping it takes it out again, its place on its lane included.
#[must_use]
pub struct AgentGuard {
    binding: HoldBinding,
}

/// What a running command asks of its entry: whether it waited for the person, and the page it acts on.
#[derive(Clone)]
pub struct HoldBinding {
    state: Arc<Mutex<State>>,
    id: u64,
}

/// Why a command never got its place on its lane.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    /// Its cancellation fired, whose reason the view carries.
    Cancelled,
    /// Its ceiling passed while the person held its page.
    StillHeld,
}

impl UserHold {
    pub fn new() -> Self {
        Self::default()
    }

    /// `host/browser/userInput`: the person holds the page (`held`; every input renews the host's quiet period), or the host
    /// let go of it once they were quiet. Taking the page aborts the agent commands dispatched on it with
    /// [`LOCAL_INPUT_TAKEOVER`] and sends the others back to wait; letting go starts the waiting ones in the order they came.
    pub fn on_user_input(&self, params: UserInputParams) {
        let mut outcome = Outcome::default();
        {
            let mut state = lock(&self.state);
            if params.held {
                state.take(&params.page_id, &mut outcome);
            } else {
                state.let_go(&params.page_id, &mut outcome);
            }
        }
        outcome.apply();
    }

    /// The host's claim ended: no page is held any more, and the commands waiting on one go on to meet the lane without a host.
    pub fn host_gone(&self) {
        let mut outcome = Outcome::default();
        {
            let mut state = lock(&self.state);
            let keys: Vec<String> = state.held.iter().cloned().collect();
            for key in keys {
                state.let_go(&key, &mut outcome);
            }
        }
        outcome.apply();
    }

    /// `releaseLocal`: the page is gone (closed, or its session released), so its hold ends at once and the commands still
    /// waiting on it end with [`PAGE_CLOSED_WAITING`], never to run on whatever page comes next.
    pub fn release_page(&self, page_id: &str) {
        let mut outcome = Outcome::default();
        {
            let mut state = lock(&self.state);
            state.mark += 1;
            state.held.remove(page_id);
            state.released.remove(page_id);
            state.touched.remove(page_id);
            for agent in state.agents.values().filter(|agent| agent.key == page_id && matches!(agent.place, Place::Waiting)) {
                outcome.closed.push(agent.source.clone());
            }
        }
        outcome.apply();
    }

    /// Whether a person holds the page of `key` now.
    pub fn holds(&self, key: &QueueKey) -> bool {
        lock(&self.state).held.contains(key.hold_key())
    }

    /// Enters an agent command on its key: it takes its place on `key`'s lane of `ledger` now, or, while the person holds the
    /// page, once the host lets go. `source` is what a takeover aborts it by once it is dispatched.
    pub(crate) fn enter(&self, key: &QueueKey, source: &CancelSource, ledger: &Ledger, read_only: bool) -> AgentGuard {
        let mut state = lock(&self.state);
        state.next_id += 1;
        let id = state.next_id;
        let hold_key = key.hold_key().to_owned();
        let waited = state.held.contains(&hold_key);
        let place = if waited { Place::Waiting } else { Place::Placed { admission: ledger.admit(key.lane(), read_only), generation: id } };
        let agent = Agent {
            key: hold_key,
            page: key.page().map(str::to_owned),
            source: source.clone(),
            ledger: ledger.clone(),
            lane: key.lane().to_owned(),
            read_only,
            place,
            arrived: state.mark,
            bound: None,
            waited,
            changed: CancellationToken::new(),
        };
        state.agents.insert(id, agent);
        AgentGuard { binding: HoldBinding { state: self.state.clone(), id } }
    }
}

impl HoldBinding {
    fn with_agent<T>(&self, read: impl FnOnce(&mut Agent) -> T) -> Option<T> {
        lock(&self.state).agents.get_mut(&self.id).map(read)
    }

    /// The page the command was aimed at when it came, if the person held that page before the command was dispatched.
    pub fn waited_on(&self) -> Option<String> {
        self.with_agent(|agent| agent.page.clone().filter(|_| agent.waited)).flatten()
    }

    /// Whether the person held the command's page before it was dispatched.
    pub fn waited(&self) -> bool {
        self.with_agent(|agent| agent.waited).unwrap_or(false)
    }

    /// The command acts on `page_id`: from now a takeover of that page aborts it, whatever it was entered under. Says what the
    /// person did to the page since the command came or since the agent last observed it.
    pub fn bind(&self, page_id: &str) -> Seen {
        let mut state = lock(&self.state);
        let Some(arrived) = state.agents.get(&self.id).map(|agent| agent.arrived) else {
            return Seen::Unchanged;
        };
        let seen = state.seen(page_id, arrived);
        let mark = state.mark;
        if let Some(agent) = state.agents.get_mut(&self.id) {
            agent.key = page_id.to_owned();
            agent.page = Some(page_id.to_owned());
            agent.bound = Some(mark);
        }
        seen
    }

    /// The command observed the page it was bound to and succeeded: the person's input there up to the binding is seen. Input
    /// that came after the binding is not.
    pub fn observed(&self) {
        let mut state = lock(&self.state);
        let Some((page, bound)) = state.agents.get(&self.id).and_then(|agent| Some((agent.page.clone()?, agent.bound?))) else {
            return;
        };
        if state.touched.get(&page).is_some_and(|&at| at <= bound) {
            state.touched.remove(&page);
        }
    }
}

impl AgentGuard {
    /// What the running command asks of its entry.
    pub fn binding(&self) -> HoldBinding {
        self.binding.clone()
    }

    /// Resolves with the command's place, and how long the person held its page meanwhile, once the host has let go of the page
    /// and the work ahead of it on its lane is done; the command then counts as dispatched. A takeover before then sends it back
    /// to wait. `Err` when `cancel` fires first, or when the person holds the page for longer than `budget` in all.
    pub(crate) async fn dispatch(&self, cancel: &CancelView, budget: Duration) -> Result<(Admission, Duration), Refused> {
        let mut held_for = Duration::ZERO;
        loop {
            let Some((ahead, changed)) = self.binding.with_agent(|agent| {
                let ahead = match &agent.place {
                    Place::Placed { admission, generation } => Some((*generation, admission.ahead())),
                    Place::Waiting | Place::Dispatched => None,
                };
                (ahead, agent.changed.clone())
            }) else {
                return Err(Refused::Cancelled);
            };
            let generation = ahead.as_ref().map(|(generation, _)| *generation);
            let waiting = ahead.is_none();
            let left = budget.saturating_sub(held_for);
            let since = Instant::now();
            let ready = async move {
                match ahead {
                    Some((_, ahead)) => ahead.await,
                    None => time::sleep(left).await,
                }
            };
            match race(cancel.cancelled(), race(changed.cancelled(), ready)).await {
                Either::Left(()) => return Err(Refused::Cancelled),
                Either::Right(Either::Left(())) => {
                    if waiting {
                        held_for += since.elapsed();
                    }
                }
                Either::Right(Either::Right(())) if waiting => return Err(Refused::StillHeld),
                Either::Right(Either::Right(())) => {
                    // The place it waited behind is still its own: a takeover in between sent it back to wait.
                    let dispatched = self.binding.with_agent(|agent| {
                        let current = matches!(&agent.place, Place::Placed { generation: now, .. } if Some(*now) == generation);
                        if !current {
                            return None;
                        }
                        match mem::replace(&mut agent.place, Place::Dispatched) {
                            Place::Placed { admission, .. } => Some(admission),
                            Place::Waiting | Place::Dispatched => None,
                        }
                    });
                    if let Some(admission) = dispatched.flatten() {
                        return Ok((admission, held_for));
                    }
                }
            }
        }
    }
}

impl Drop for AgentGuard {
    fn drop(&mut self) {
        let removed = lock(&self.binding.state).agents.remove(&self.binding.id);
        drop(removed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mixdog_app_protocol_host::v2::browser_engine::BrowserUserInputReason;

    fn input(page: &str, held: bool) -> UserInputParams {
        UserInputParams { page_id: page.into(), seq: 1, held, until: None, reason: BrowserUserInputReason::Pointer }
    }

    /// A page on a lane of its own, so commands on two pages never queue behind each other.
    fn page(id: &str) -> QueueKey {
        QueueKey::new(format!("lane:{id}"), Some(id.into()))
    }

    const BUDGET: Duration = Duration::from_secs(30);

    #[tokio::test]
    async fn an_input_aborts_the_dispatched_agents_of_that_page_only() {
        let (hold, ledger) = (UserHold::new(), Ledger::new());
        let (here, other) = (CancelSource::new(), CancelSource::new());
        let a = hold.enter(&page("p1"), &here, &ledger, false);
        let _a_place = a.dispatch(&here.view(), BUDGET).await.expect("p1 is free");
        let b = hold.enter(&page("p2"), &other, &ledger, false);
        let _b_place = b.dispatch(&other.view(), BUDGET).await.expect("p2 is free");
        hold.on_user_input(input("p1", true));
        assert_eq!(here.reason().as_deref(), Some(LOCAL_INPUT_TAKEOVER));
        assert!(!other.view().is_cancelled());
    }

    #[test]
    fn an_entry_ends_with_its_guard() {
        let (hold, ledger) = (UserHold::new(), Ledger::new());
        let source = CancelSource::new();
        drop(hold.enter(&page("p1"), &source, &ledger, false));
        assert!(lock(&hold.state).agents.is_empty());
        assert!(!ledger.is_busy("lane:p1"), "its place on the lane went with it");
        hold.on_user_input(input("p1", true));
        assert!(!source.view().is_cancelled());
    }

    #[tokio::test]
    async fn a_command_bound_to_the_page_it_acts_on_is_aborted_by_a_takeover_of_that_page() {
        let (hold, ledger) = (UserHold::new(), Ledger::new());
        let source = CancelSource::new();
        // Entered before its page was known: the lane is all it is held by.
        let agent = hold.enter(&QueueKey::new("foreground", None), &source, &ledger, false);
        let _place = agent.dispatch(&source.view(), BUDGET).await.expect("free");
        assert_eq!(agent.binding().bind("p3"), Seen::Unchanged);
        hold.on_user_input(input("p3", true));
        assert_eq!(source.reason().as_deref(), Some(LOCAL_INPUT_TAKEOVER));
    }

    #[test]
    fn a_command_is_told_whether_the_person_held_its_page_after_it_came() {
        let (hold, ledger) = (UserHold::new(), Ledger::new());
        let source = CancelSource::new();
        let before = hold.enter(&QueueKey::new("other", None), &source, &ledger, false);
        hold.on_user_input(input("p2", true));
        assert_eq!(before.binding().bind("p2"), Seen::Held);
        let earlier = hold.enter(&QueueKey::new("fourth", None), &source, &ledger, false);
        hold.on_user_input(input("p2", false));
        assert_eq!(earlier.binding().bind("p2"), Seen::Changed);
        let fresh = hold.enter(&QueueKey::new("fifth", None), &source, &ledger, false);
        assert_eq!(fresh.binding().bind("p3"), Seen::Unchanged, "a page the person never touched");
    }

    /// Binds a new command to `page`, as the runner does once the page is resolved.
    fn bound(hold: &UserHold, ledger: &Ledger, page: &str) -> (AgentGuard, Seen) {
        let agent = hold.enter(&QueueKey::new(format!("lane:{page}"), None), &CancelSource::new(), ledger, false);
        let seen = agent.binding().bind(page);
        (agent, seen)
    }

    #[test]
    fn input_that_ended_before_a_command_came_counts_until_an_observation_of_that_page() {
        let (hold, ledger) = (UserHold::new(), Ledger::new());
        hold.on_user_input(input("p1", true));
        hold.on_user_input(input("p1", false));
        assert_eq!(bound(&hold, &ledger, "p1").1, Seen::Changed, "the hold ended before the command came");
        let (elsewhere, _) = bound(&hold, &ledger, "p2");
        elsewhere.binding().observed();
        assert_eq!(bound(&hold, &ledger, "p1").1, Seen::Changed, "observing another page sees nothing of p1");
        let (looked, seen) = bound(&hold, &ledger, "p1");
        assert_eq!(seen, Seen::Changed);
        looked.binding().observed();
        assert_eq!(bound(&hold, &ledger, "p1").1, Seen::Unchanged);
    }

    #[test]
    fn input_after_an_observation_was_bound_is_not_seen_by_it() {
        let (hold, ledger) = (UserHold::new(), Ledger::new());
        let (looked, _) = bound(&hold, &ledger, "p1");
        hold.on_user_input(input("p1", true));
        hold.on_user_input(input("p1", false));
        looked.binding().observed();
        assert_eq!(bound(&hold, &ledger, "p1").1, Seen::Changed);
    }

    #[test]
    fn closing_a_page_ends_the_commands_waiting_on_it_unsent() {
        let (hold, ledger) = (UserHold::new(), Ledger::new());
        hold.on_user_input(input("p1", true));
        let (waiting, other) = (CancelSource::new(), CancelSource::new());
        let _waiting = hold.enter(&page("p1"), &waiting, &ledger, false);
        let _other = hold.enter(&page("p2"), &other, &ledger, false);
        hold.release_page("p1");
        assert_eq!(waiting.reason().as_deref(), Some(PAGE_CLOSED_WAITING));
        assert!(!other.view().is_cancelled());
        assert!(!ledger.is_busy("lane:p1"), "it never took a place on its lane");
    }

    #[tokio::test]
    async fn a_hold_that_outlasts_the_budget_refuses_the_command() {
        let (hold, ledger) = (UserHold::new(), Ledger::new());
        hold.on_user_input(input("p1", true));
        let source = CancelSource::new();
        let agent = hold.enter(&page("p1"), &source, &ledger, false);
        assert_eq!(agent.dispatch(&source.view(), Duration::from_millis(30)).await.err(), Some(Refused::StillHeld));
    }

    #[test]
    fn a_page_is_held_until_the_host_lets_go_or_goes_away() {
        let hold = UserHold::new();
        assert!(!hold.holds(&page("p1")));
        hold.on_user_input(input("p1", true));
        hold.on_user_input(input("p1", true));
        assert!(hold.holds(&page("p1")), "more input keeps the page held");
        assert!(!hold.holds(&page("p2")), "another page is not held");
        hold.on_user_input(input("p1", false));
        assert!(!hold.holds(&page("p1")));
        hold.on_user_input(input("p1", true));
        hold.host_gone();
        assert!(!hold.holds(&page("p1")));
    }
}
